//! Per-stacking-context paint order (`DrawOrder`) and direct renderer emission.
//!
//! Single source of truth — zero `draw_replay` cache, zero `CoreHandle`, zero
//! `Rc`/`RefCell`, zero full-scene rebuilds when only one stacking context
//! changed. Supports CSS `z-index` stacking contexts, `fadeOutside`/`aboveRank`
//! ordering, `ClippingShape`, `BoxShadow` spread, `Feather` offsets, and
//! `TrimPath`/`DashPath` per-paint effect paths.

use nux_kernels::css_layout::paint::{
    BorderStyle, add_overflow_clip, border_marks, box_border, inner_radii,
};
use nux_kernels::math::{aabb::Aabb, mat2d::Mat2D, raw_path::RawPath};
use nuxie_render_api::{
    BlendMode, Factory, FillRule, Mat2D as RenderMat2D, RenderPaint, RenderPaintStyle, RenderPath,
    Renderer,
};

use crate::flight::FlightTable;
use crate::id::{
    BoxId, FastMap, ImageId, NodeIdx, PaintId, ScriptId, ShapeId, StackingCtxId, TextId,
    TextInputId, TextStyleId, VideoId,
};
use crate::input::InputTable;
use crate::layout::LayoutTable;
use crate::media::MediaTable;
use crate::nxcb::BorrowedValue;
use crate::script::ScriptTable;
use crate::shape::{ShapeTable, color_modulate_opacity};
use crate::text::TextTable;
use crate::transform::TransformTable;
use crate::tree::{NodeFlags, NodeKind, TreeTable};
use crate::video::VideoTable;

/// Schema type/property keys for `ClippingShape` (42).
pub const TYPE_CLIPPING_SHAPE: u16 = 42;
pub const PROP_CLIP_SOURCE_ID: u16 = 92;
pub const PROP_CLIP_FILL_RULE: u16 = 93;
pub const PROP_CLIP_IS_VISIBLE: u16 = 94;

/// `ClippingShape` entry attached to a container node.
#[derive(Clone, Copy, Debug)]
pub struct ClipEntry {
    pub alive: bool,
    pub node: NodeIdx,
    pub owner_node: NodeIdx,
    pub source_node: Option<NodeIdx>,
    pub fill_rule: FillRule,
    pub is_visible: bool,
}

/// Compact draw operation stored inside a [`StackingCtx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawOp {
    /// Draw a CSS box's own background/border/shadow paints with its rounded border-box path.
    BoxPaint { node: NodeIdx, box_id: BoxId },
    /// Push a clip for a clipping `LayoutComponent` box (supports CSS elliptical radii).
    PushClipBox { node: NodeIdx, box_id: BoxId },
    /// Push a vector `ClippingShape` clip using its `source` shape geometry.
    PushShapeClip {
        source_node: NodeIdx,
        source_shape_id: ShapeId,
    },
    /// Pop the matching clip pushed by `PushClipBox` or `PushShapeClip`.
    PopClip,
    /// Draw a vector shape (`ShapeId` + owning `NodeIdx`).
    Shape { node: NodeIdx, shape_id: ShapeId },
    /// Draw a shaped rich text node (`TextId` + owning `NodeIdx`).
    Text { node: NodeIdx, text_id: TextId },
    /// Draw a single-line/multi-line interactive `TextInput` (selection, glyphs, caret).
    TextInput {
        node: NodeIdx,
        text_input_id: TextInputId,
    },
    /// Draw a bitmap/GPU image (`ImageId` + owning `NodeIdx`).
    Image { node: NodeIdx, image_id: ImageId },
    /// Draw a decoded video frame or poster (`VideoId` + owning `NodeIdx`).
    Video { node: NodeIdx, video_id: VideoId },
    /// Execute a Luau `ScriptedDrawable` / `ScriptedLayout` `draw(self, renderer)`.
    Scripted { node: NodeIdx, script_id: ScriptId },
    /// Recurse into a child stacking context.
    ChildCtx(StackingCtxId),
}

/// Flattened CSS paint-order stream entry for hosts that interleave external
/// layers (such as recording devices) with the engine's scene graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterleavedDrawOp {
    /// Entering a non-root `NodeKind::Box` container subtree (balanced with `LeaveContainer`).
    EnterContainer(NodeIdx),
    /// Concrete engine draw/clip operation.
    Op(DrawOp),
    /// Explicit CSS paint-order position for a requested marker node (emitted even if the node
    /// itself has no box paint or clip).
    Marker(NodeIdx),
    /// Leaving a non-root `NodeKind::Box` container subtree.
    LeaveContainer(NodeIdx),
}

struct StackingCtx {
    alive: bool,
    owner: NodeIdx,
    z_index: i32,
    fade_outside: u8,
    above_rank: f32,
    items: Vec<DrawOp>,
    dirty: bool,
}

/// Statistics returned by [`DrawOrder::draw`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawStats {
    pub ctxs_rebuilt: usize,
    pub boxes_drawn: usize,
    pub shapes_drawn: usize,
    pub texts_drawn: usize,
    pub images_drawn: usize,
    pub videos_drawn: usize,
    pub scripts_drawn: usize,
    pub clips_pushed: usize,
}

/// Incremental per-stacking-context paint order table.
pub struct DrawOrder {
    ctxs: Vec<StackingCtx>,
    free_ctxs: Vec<StackingCtxId>,
    dirty_ctxs: Vec<StackingCtxId>,
    clips: Vec<ClipEntry>,
    free_clips: Vec<u32>,
    owner_to_clips: FastMap<NodeIdx, Vec<u32>>,
    scratch_neg: Vec<(i32, usize, StackingCtxId)>,
    scratch_pos: Vec<(bool, i32, f32, usize, StackingCtxId)>,
    scratch_flow: Vec<DrawOp>,
    pressed_overlay_paint: Option<Box<dyn RenderPaint>>,
    flight_shadow_paint: Option<Box<dyn RenderPaint>>,
    border_paint: Option<Box<dyn RenderPaint>>,
    border_ring_rp: Option<Box<dyn RenderPath>>,
    border_aux_rp: Option<Box<dyn RenderPath>>,
    clip_box_rp: Option<Box<dyn RenderPath>>,
    text_input_rp: Option<Box<dyn RenderPath>>,
    shadow_spread_raw: RawPath,
    shadow_spread_rp: Option<Box<dyn RenderPath>>,
}

impl DrawOrder {
    pub fn new() -> Self {
        Self {
            ctxs: vec![StackingCtx {
                alive: true,
                owner: NodeIdx::ROOT,
                z_index: 0,
                fade_outside: 0,
                above_rank: 0.0,
                items: Vec::new(),
                dirty: true,
            }],
            free_ctxs: Vec::new(),
            dirty_ctxs: vec![StackingCtxId::ROOT],
            clips: Vec::new(),
            free_clips: Vec::new(),
            owner_to_clips: FastMap::default(),
            scratch_neg: Vec::new(),
            scratch_pos: Vec::new(),
            scratch_flow: Vec::new(),
            pressed_overlay_paint: None,
            flight_shadow_paint: None,
            border_paint: None,
            border_ring_rp: None,
            border_aux_rp: None,
            clip_box_rp: None,
            text_input_rp: None,
            shadow_spread_raw: RawPath::default(),
            shadow_spread_rp: None,
        }
    }

    #[inline]
    pub fn is_dirty(&self, ctx: StackingCtxId) -> bool {
        self.ctxs
            .get(ctx.as_usize())
            .is_some_and(|c| c.alive && c.dirty)
    }

    /// Allocate a dedicated stacking context for `owner` (e.g. CSS `z-index` or `fadeOutside`).
    pub fn alloc_ctx(
        &mut self,
        owner: NodeIdx,
        z_index: i32,
        fade_outside: u8,
        above_rank: f32,
    ) -> StackingCtxId {
        let id = if let Some(reused) = self.free_ctxs.pop() {
            if let Some(c) = self.ctxs.get_mut(reused.as_usize()) {
                c.alive = true;
                c.owner = owner;
                c.z_index = z_index;
                c.fade_outside = fade_outside;
                c.above_rank = above_rank;
                c.items.clear();
                c.dirty = false;
            }
            reused
        } else {
            let id = StackingCtxId(self.ctxs.len() as u32);
            self.ctxs.push(StackingCtx {
                alive: true,
                owner,
                z_index,
                fade_outside,
                above_rank,
                items: Vec::new(),
                dirty: false,
            });
            id
        };
        self.mark_dirty(id);
        id
    }

    /// Update z-index / fadeOutside / aboveRank ordering on an existing stacking context.
    pub fn set_ctx_order(
        &mut self,
        ctx: StackingCtxId,
        z_index: i32,
        fade_outside: u8,
        above_rank: f32,
    ) {
        if let Some(c) = self.ctxs.get_mut(ctx.as_usize())
            && c.alive
        {
            c.z_index = z_index;
            c.fade_outside = fade_outside;
            c.above_rank = above_rank;
        }
    }

    /// Retire a child stacking context when its owning node is dropped.
    pub fn retire_ctx(&mut self, ctx: StackingCtxId) {
        if ctx == StackingCtxId::ROOT {
            return;
        }
        if let Some(c) = self.ctxs.get_mut(ctx.as_usize())
            && c.alive
        {
            c.alive = false;
            c.items.clear();
            c.dirty = false;
            self.free_ctxs.push(ctx);
        }
    }

    /// Allocate a `ClippingShape` entry attached to `owner_node`.
    pub fn alloc_clip(&mut self, node: NodeIdx, owner_node: NodeIdx) -> u32 {
        let entry = ClipEntry {
            alive: true,
            node,
            owner_node,
            source_node: None,
            fill_rule: FillRule::NonZero,
            is_visible: true,
        };
        let id = if let Some(reused) = self.free_clips.pop() {
            if let Some(slot) = self.clips.get_mut(reused as usize) {
                *slot = entry;
            }
            reused
        } else {
            let id = self.clips.len() as u32;
            self.clips.push(entry);
            id
        };
        self.owner_to_clips.entry(owner_node).or_default().push(id);
        id
    }

    pub fn retire_clip(&mut self, id: u32) {
        if let Some(c) = self.clips.get_mut(id as usize)
            && c.alive
        {
            c.alive = false;
            if let Some(list) = self.owner_to_clips.get_mut(&c.owner_node) {
                list.retain(|&cid| cid != id);
                if list.is_empty() {
                    self.owner_to_clips.remove(&c.owner_node);
                }
            }
            self.free_clips.push(id);
        }
    }

    pub fn set_clip_property(
        &mut self,
        id: u32,
        property: u16,
        value: BorrowedValue<'_>,
        resolved_source: Option<NodeIdx>,
    ) -> bool {
        let Some(c) = self.clips.get_mut(id as usize) else {
            return false;
        };
        if !c.alive {
            return false;
        }
        match (property, value) {
            (PROP_CLIP_SOURCE_ID, _) => {
                if c.source_node != resolved_source {
                    c.source_node = resolved_source;
                    true
                } else {
                    false
                }
            }
            (PROP_CLIP_FILL_RULE, BorrowedValue::Unsigned(v)) => {
                let next = if v == 1 {
                    FillRule::EvenOdd
                } else {
                    FillRule::NonZero
                };
                if c.fill_rule != next {
                    c.fill_rule = next;
                    true
                } else {
                    false
                }
            }
            (PROP_CLIP_IS_VISIBLE, BorrowedValue::Bool(b)) => {
                if c.is_visible != b {
                    c.is_visible = b;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Mark a stacking context dirty in O(1) (deduped).
    pub fn mark_dirty(&mut self, ctx: StackingCtxId) {
        if let Some(entry) = self.ctxs.get_mut(ctx.as_usize())
            && entry.alive
            && !entry.dirty
        {
            entry.dirty = true;
            self.dirty_ctxs.push(ctx);
        }
    }

    /// Mark every alive stacking context dirty (used when surface flights begin
    /// or end so lifted subtrees move out of and back into ancestor clips).
    pub fn mark_all_dirty(&mut self) {
        for i in 0..self.ctxs.len() {
            let cid = StackingCtxId(i as u32);
            self.mark_dirty(cid);
        }
    }

    /// Rebuild only stacking contexts whose `dirty == true` by walking their
    /// local subtree down to child stacking-context boundaries, sorting child
    /// stacking contexts by `(fadeOutside == 3, z_index, above_rank)`.
    pub fn rebuild_dirty(
        &mut self,
        tree: &TreeTable,
        layout: &LayoutTable,
        flights: &FlightTable,
    ) -> usize {
        if self.dirty_ctxs.is_empty() {
            return 0;
        }
        let mut rebuilt = 0usize;
        let mut idx = 0usize;
        while idx < self.dirty_ctxs.len() {
            let Some(&ctx_id) = self.dirty_ctxs.get(idx) else {
                break;
            };
            idx = idx.saturating_add(1);
            let ci = ctx_id.as_usize();
            let owner = match self.ctxs.get_mut(ci) {
                Some(ctx) if ctx.alive && ctx.dirty => {
                    ctx.dirty = false;
                    ctx.items.clear();
                    ctx.owner
                }
                _ => continue,
            };
            if !tree.is_idx_alive(owner) {
                continue;
            }
            let mut items = match self.ctxs.get_mut(ci) {
                Some(ctx) => std::mem::take(&mut ctx.items),
                None => continue,
            };
            self.scratch_neg.clear();
            self.scratch_pos.clear();

            // If this stacking context is a non-root Box, emit its own BoxPaint / clip first.
            let mut pushed_owner_clip = false;
            if owner != NodeIdx::ROOT && tree.kind(owner) == NodeKind::Box {
                let box_id = BoxId(tree.payload(owner));
                let flags = tree.flags(owner);
                if flags.contains(NodeFlags::HAS_BOX_PAINT) {
                    items.push(DrawOp::BoxPaint {
                        node: owner,
                        box_id,
                    });
                }
                if flags.intersects(NodeFlags(NodeFlags::CLIPS.0 | NodeFlags::CLIPS_OVERFLOW.0)) {
                    items.push(DrawOp::PushClipBox {
                        node: owner,
                        box_id,
                    });
                    pushed_owner_clip = true;
                }
            }
            let owner_shape_clips = if self.owner_to_clips.is_empty() {
                0
            } else {
                push_node_shape_clips(&self.owner_to_clips, &self.clips, tree, owner, &mut items)
            };

            collect_subtree_ops(
                tree,
                layout,
                flights,
                &self.ctxs,
                &self.owner_to_clips,
                &self.clips,
                owner,
                ctx_id,
                &mut items,
                &mut self.scratch_neg,
                &mut self.scratch_pos,
            );

            for _ in 0..owner_shape_clips {
                items.push(DrawOp::PopClip);
            }
            if pushed_owner_clip {
                items.push(DrawOp::PopClip);
            }

            // Assemble CSS paint order: negative z-index -> in-flow/z:0 -> positive z-index / aboveRank.
            if !self.scratch_neg.is_empty() {
                self.scratch_neg
                    .sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
                self.scratch_flow.clear();
                self.scratch_flow
                    .reserve(self.scratch_neg.len().saturating_add(items.len()));
                for &(_, _, cid) in &self.scratch_neg {
                    self.scratch_flow.push(DrawOp::ChildCtx(cid));
                }
                self.scratch_flow.extend_from_slice(&items);
                std::mem::swap(&mut items, &mut self.scratch_flow);
            }
            if !self.scratch_pos.is_empty() {
                self.scratch_pos.sort_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then(a.1.cmp(&b.1))
                        .then(a.2.total_cmp(&b.2))
                        .then(a.3.cmp(&b.3))
                });
                items.reserve(self.scratch_pos.len());
                for &(_, _, _, _, cid) in &self.scratch_pos {
                    items.push(DrawOp::ChildCtx(cid));
                }
            }

            if let Some(ctx) = self.ctxs.get_mut(ci) {
                ctx.items = items;
            }
            rebuilt = rebuilt.saturating_add(1);
        }
        self.dirty_ctxs.clear();
        rebuilt
    }

    /// Collect a flattened CSS paint-order stream with explicit container brackets
    /// (`EnterContainer`/`LeaveContainer`) and `Marker` entries for `marker_nodes`.
    pub fn collect_interleaved_ops(
        &mut self,
        tree: &TreeTable,
        layout: &LayoutTable,
        flights: &FlightTable,
        marker_nodes: &[NodeIdx],
    ) -> Vec<InterleavedDrawOp> {
        let _ = self.rebuild_dirty(tree, layout, flights);
        let mut out = Vec::new();
        self.collect_interleaved_ctx(StackingCtxId::ROOT, tree, flights, marker_nodes, &mut out);
        out
    }

    /// Execute one single [`DrawOp`] into `renderer`.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_single_op(
        &mut self,
        op: DrawOp,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &mut LayoutTable,
        shapes: &mut ShapeTable,
        texts: &mut TextTable,
        media: &MediaTable,
        videos: &VideoTable,
        scripts: &mut ScriptTable,
        input: &InputTable,
        flights: &FlightTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
    ) {
        let mut stats = DrawStats::default();
        self.execute_op(
            op, tree, transforms, layout, shapes, texts, media, videos, scripts, input, flights,
            renderer, factory, &mut stats,
        );
    }

    fn collect_interleaved_ctx(
        &self,
        ctx_id: StackingCtxId,
        tree: &TreeTable,
        flights: &FlightTable,
        marker_nodes: &[NodeIdx],
        out: &mut Vec<InterleavedDrawOp>,
    ) {
        let Some(owner) = self
            .ctxs
            .get(ctx_id.as_usize())
            .filter(|c| c.alive)
            .map(|c| c.owner)
        else {
            return;
        };
        if !tree.is_idx_alive(owner) {
            return;
        }
        let mut neg_ctxs: Vec<(i32, usize, StackingCtxId)> = Vec::new();
        let mut pos_ctxs: Vec<(bool, i32, f32, usize, StackingCtxId)> = Vec::new();
        let mut flow: Vec<InterleavedDrawOp> = Vec::new();

        let is_non_root_box = owner != NodeIdx::ROOT && tree.kind(owner) == NodeKind::Box;
        if is_non_root_box {
            flow.push(InterleavedDrawOp::EnterContainer(owner));
        }
        let mut pushed_owner_clip = false;
        if is_non_root_box {
            let box_id = BoxId(tree.payload(owner));
            let flags = tree.flags(owner);
            if flags.contains(NodeFlags::HAS_BOX_PAINT) {
                flow.push(InterleavedDrawOp::Op(DrawOp::BoxPaint {
                    node: owner,
                    box_id,
                }));
            }
            if flags.intersects(NodeFlags(NodeFlags::CLIPS.0 | NodeFlags::CLIPS_OVERFLOW.0)) {
                flow.push(InterleavedDrawOp::Op(DrawOp::PushClipBox {
                    node: owner,
                    box_id,
                }));
                pushed_owner_clip = true;
            }
        }
        let mut owner_shape_clips = 0usize;
        if !self.owner_to_clips.is_empty() {
            let mut clip_ops = Vec::new();
            owner_shape_clips = push_node_shape_clips(
                &self.owner_to_clips,
                &self.clips,
                tree,
                owner,
                &mut clip_ops,
            );
            for op in clip_ops {
                flow.push(InterleavedDrawOp::Op(op));
            }
        }
        if marker_nodes.contains(&owner) {
            flow.push(InterleavedDrawOp::Marker(owner));
        }

        self.collect_interleaved_subtree(
            tree,
            flights,
            owner,
            ctx_id,
            marker_nodes,
            &mut flow,
            &mut neg_ctxs,
            &mut pos_ctxs,
        );

        for _ in 0..owner_shape_clips {
            flow.push(InterleavedDrawOp::Op(DrawOp::PopClip));
        }
        if pushed_owner_clip {
            flow.push(InterleavedDrawOp::Op(DrawOp::PopClip));
        }
        if is_non_root_box {
            flow.push(InterleavedDrawOp::LeaveContainer(owner));
        }

        // CSS stacking-context order: negative z-index -> in-flow / z:0 -> positive z-index / aboveRank.
        // Note: negative/positive child contexts are painted inside the owner's container bracket
        // (matching how isolated group opacity applies to the entire stacking context!).
        if !neg_ctxs.is_empty() {
            neg_ctxs.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        }
        if !pos_ctxs.is_empty() {
            pos_ctxs.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then(a.1.cmp(&b.1))
                    .then(a.2.total_cmp(&b.2))
                    .then(a.3.cmp(&b.3))
            });
        }
        if is_non_root_box {
            // Keep EnterContainer .. LeaveContainer wrapping negative & positive child contexts too.
            let enter = flow.first().copied();
            let leave = flow.last().copied();
            if let Some(e) = enter {
                out.push(e);
            }
            for &(_, _, cid) in &neg_ctxs {
                self.collect_interleaved_ctx(cid, tree, flights, marker_nodes, out);
            }
            if flow.len() >= 2 {
                out.extend_from_slice(&flow[1..flow.len() - 1]);
            }
            for &(_, _, _, _, cid) in &pos_ctxs {
                self.collect_interleaved_ctx(cid, tree, flights, marker_nodes, out);
            }
            if let Some(l) = leave {
                out.push(l);
            }
        } else {
            for &(_, _, cid) in &neg_ctxs {
                self.collect_interleaved_ctx(cid, tree, flights, marker_nodes, out);
            }
            out.extend_from_slice(&flow);
            for &(_, _, _, _, cid) in &pos_ctxs {
                self.collect_interleaved_ctx(cid, tree, flights, marker_nodes, out);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_interleaved_subtree(
        &self,
        tree: &TreeTable,
        flights: &FlightTable,
        parent: NodeIdx,
        current_ctx: StackingCtxId,
        marker_nodes: &[NodeIdx],
        out: &mut Vec<InterleavedDrawOp>,
        neg_ctxs: &mut Vec<(i32, usize, StackingCtxId)>,
        pos_ctxs: &mut Vec<(bool, i32, f32, usize, StackingCtxId)>,
    ) {
        let mut child = tree.first_child(parent);
        while child.is_some() {
            let flags = tree.flags(child);
            if !flags.intersects(NodeFlags::ASLEEP)
                && !flags.intersects(NodeFlags::COLLAPSED)
                && !flights.is_surface_lifted(child)
            {
                let child_ctx = tree.stacking_ctx(child);
                if flags.contains(NodeFlags::IS_STACKING_CTX) && child_ctx != current_ctx {
                    if let Some(c) = self.ctxs.get(child_ctx.as_usize()).filter(|c| c.alive) {
                        if c.fade_outside == 3 {
                            pos_ctxs.push((
                                true,
                                c.z_index,
                                c.above_rank,
                                pos_ctxs.len(),
                                child_ctx,
                            ));
                        } else if c.z_index < 0 {
                            neg_ctxs.push((c.z_index, neg_ctxs.len(), child_ctx));
                        } else if c.z_index > 0 {
                            pos_ctxs.push((
                                false,
                                c.z_index,
                                c.above_rank,
                                pos_ctxs.len(),
                                child_ctx,
                            ));
                        } else {
                            self.collect_interleaved_ctx(
                                child_ctx,
                                tree,
                                flights,
                                marker_nodes,
                                out,
                            );
                        }
                    }
                } else {
                    let kind = tree.kind(child);
                    let is_box = kind == NodeKind::Box;
                    if is_box {
                        out.push(InterleavedDrawOp::EnterContainer(child));
                    }
                    let pushed_clip = is_box
                        && flags.intersects(NodeFlags(
                            NodeFlags::CLIPS.0 | NodeFlags::CLIPS_OVERFLOW.0,
                        ));
                    if is_box && flags.contains(NodeFlags::HAS_BOX_PAINT) {
                        out.push(InterleavedDrawOp::Op(DrawOp::BoxPaint {
                            node: child,
                            box_id: BoxId(tree.payload(child)),
                        }));
                    }
                    if pushed_clip {
                        out.push(InterleavedDrawOp::Op(DrawOp::PushClipBox {
                            node: child,
                            box_id: BoxId(tree.payload(child)),
                        }));
                    }
                    let mut shape_clips = 0usize;
                    if !self.owner_to_clips.is_empty() {
                        let mut clip_ops = Vec::new();
                        shape_clips = push_node_shape_clips(
                            &self.owner_to_clips,
                            &self.clips,
                            tree,
                            child,
                            &mut clip_ops,
                        );
                        for op in clip_ops {
                            out.push(InterleavedDrawOp::Op(op));
                        }
                    }
                    if marker_nodes.contains(&child) {
                        out.push(InterleavedDrawOp::Marker(child));
                    }
                    match kind {
                        NodeKind::Shape => {
                            out.push(InterleavedDrawOp::Op(DrawOp::Shape {
                                node: child,
                                shape_id: ShapeId(tree.payload(child)),
                            }));
                        }
                        NodeKind::Text => {
                            out.push(InterleavedDrawOp::Op(DrawOp::Text {
                                node: child,
                                text_id: TextId(tree.payload(child)),
                            }));
                        }
                        NodeKind::TextInput => {
                            out.push(InterleavedDrawOp::Op(DrawOp::TextInput {
                                node: child,
                                text_input_id: TextInputId(tree.payload(child)),
                            }));
                        }
                        NodeKind::Image => {
                            out.push(InterleavedDrawOp::Op(DrawOp::Image {
                                node: child,
                                image_id: ImageId(tree.payload(child)),
                            }));
                        }
                        NodeKind::Video => {
                            out.push(InterleavedDrawOp::Op(DrawOp::Video {
                                node: child,
                                video_id: VideoId(tree.payload(child)),
                            }));
                        }
                        NodeKind::ScriptedDrawable | NodeKind::ScriptedLayout => {
                            out.push(InterleavedDrawOp::Op(DrawOp::Scripted {
                                node: child,
                                script_id: ScriptId(tree.payload(child)),
                            }));
                        }
                        _ => {}
                    }
                    if !matches!(
                        kind,
                        NodeKind::CssStyle
                            | NodeKind::LayoutStyle
                            | NodeKind::LayoutParticipant
                            | NodeKind::Path
                            | NodeKind::Paint
                            | NodeKind::PaintColor
                            | NodeKind::Gradient
                            | NodeKind::GradientStop
                            | NodeKind::Feather
                            | NodeKind::TrimPath
                            | NodeKind::DashPath
                            | NodeKind::Dash
                            | NodeKind::BoxBorder
                            | NodeKind::BoxShadow
                            | NodeKind::BoxGradient
                            | NodeKind::Clip
                            | NodeKind::Text
                            | NodeKind::TextInput
                            | NodeKind::TextInputText
                            | NodeKind::TextInputCursor
                            | NodeKind::TextInputSelection
                            | NodeKind::TextStyle
                            | NodeKind::TextRun
                            | NodeKind::TextStyleAxis
                            | NodeKind::TextStyleFeature
                            | NodeKind::TextDecoration
                            | NodeKind::TextCssText
                            | NodeKind::TextModifierGroup
                            | NodeKind::TextModifierRange
                            | NodeKind::Image
                            | NodeKind::Video
                            | NodeKind::ScrollConstraint
                            | NodeKind::ScrollPhysics
                            | NodeKind::DraggableConstraint
                            | NodeKind::SemanticData
                            | NodeKind::FocusData
                    ) {
                        self.collect_interleaved_subtree(
                            tree,
                            flights,
                            child,
                            current_ctx,
                            marker_nodes,
                            out,
                            neg_ctxs,
                            pos_ctxs,
                        );
                    }
                    for _ in 0..shape_clips {
                        out.push(InterleavedDrawOp::Op(DrawOp::PopClip));
                    }
                    if pushed_clip {
                        out.push(InterleavedDrawOp::Op(DrawOp::PopClip));
                    }
                    if is_box {
                        out.push(InterleavedDrawOp::LeaveContainer(child));
                    }
                }
            }
            child = tree.next_sibling(child);
        }
    }

    /// Rebuild dirty contexts and emit draw calls directly into `renderer`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &mut LayoutTable,
        shapes: &mut ShapeTable,
        texts: &mut TextTable,
        media: &MediaTable,
        videos: &VideoTable,
        scripts: &mut ScriptTable,
        input: &InputTable,
        flights: &FlightTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
    ) -> DrawStats {
        let ctxs_rebuilt = self.rebuild_dirty(tree, layout, flights);
        let mut stats = DrawStats {
            ctxs_rebuilt,
            ..DrawStats::default()
        };
        self.draw_ctx(
            StackingCtxId::ROOT,
            tree,
            transforms,
            layout,
            shapes,
            texts,
            media,
            videos,
            scripts,
            input,
            flights,
            renderer,
            factory,
            &mut stats,
        );
        // Emit lifted in-place surface flight subtrees on top at the root level,
        // escaping any ancestor `overflow="hidden"` / `ClippingShape` clips.
        if flights.has_active() {
            let lifted = flights.active_surface_lifted_nodes();
            for node in lifted {
                if !tree.is_idx_alive(node) {
                    continue;
                }
                let mut ops = Vec::new();
                collect_lifted_node_ops(
                    tree,
                    layout,
                    &self.owner_to_clips,
                    &self.clips,
                    node,
                    &mut ops,
                );
                self.execute_ops(
                    &ops, tree, transforms, layout, shapes, texts, media, videos, scripts, input,
                    flights, renderer, factory, &mut stats,
                );
            }
        }
        stats
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_ops(
        &mut self,
        ops: &[DrawOp],
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &mut LayoutTable,
        shapes: &mut ShapeTable,
        texts: &mut TextTable,
        media: &MediaTable,
        videos: &VideoTable,
        scripts: &mut ScriptTable,
        input: &InputTable,
        flights: &FlightTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
        stats: &mut DrawStats,
    ) {
        for &op in ops {
            self.execute_op(
                op, tree, transforms, layout, shapes, texts, media, videos, scripts, input,
                flights, renderer, factory, stats,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ctx(
        &mut self,
        ctx_id: StackingCtxId,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &mut LayoutTable,
        shapes: &mut ShapeTable,
        texts: &mut TextTable,
        media: &MediaTable,
        videos: &VideoTable,
        scripts: &mut ScriptTable,
        input: &InputTable,
        flights: &FlightTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
        stats: &mut DrawStats,
    ) {
        let len = self
            .ctxs
            .get(ctx_id.as_usize())
            .filter(|c| c.alive)
            .map_or(0, |c| c.items.len());
        for i in 0..len {
            let Some(op) = self
                .ctxs
                .get(ctx_id.as_usize())
                .and_then(|c| c.items.get(i).copied())
            else {
                break;
            };
            self.execute_op(
                op, tree, transforms, layout, shapes, texts, media, videos, scripts, input,
                flights, renderer, factory, stats,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_op(
        &mut self,
        op: DrawOp,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &mut LayoutTable,
        shapes: &mut ShapeTable,
        texts: &mut TextTable,
        media: &MediaTable,
        videos: &VideoTable,
        scripts: &mut ScriptTable,
        input: &InputTable,
        flights: &FlightTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
        stats: &mut DrawStats,
    ) {
        match op {
            DrawOp::BoxPaint { node, box_id } => {
                let flags = tree.flags(node);
                if flags.intersects(NodeFlags::ASLEEP)
                    || flags.intersects(NodeFlags::COLLAPSED)
                    || !tree.node_is_css_visible(node)
                {
                    return;
                }
                let press_amount = layout.press_amount(box_id);
                let press_opacity = if press_amount > 0.0
                    && let Some(po) = layout.press_opacity(box_id)
                {
                    (1.0 + (po - 1.0) * press_amount).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let flight_override = flights.render_override(node);
                let base_opacity = if let Some(fo) = flight_override.and_then(|o| o.opacity) {
                    fo
                } else if layout.fade_outside(box_id) >= 2 {
                    transforms
                        .opacity
                        .get(node.as_usize())
                        .copied()
                        .unwrap_or(1.0)
                } else {
                    transforms.render_opacity(node)
                };
                let flight_shadow = flight_override.and_then(|o| o.shadow);
                let opacity = base_opacity * press_opacity;
                if opacity <= 0.0 {
                    return;
                }
                let press_bg = if press_amount > 0.0 {
                    layout.press_bg_color(box_id)
                } else {
                    None
                };
                let paint_count = layout.box_paints(box_id).len();
                if paint_count == 0 && press_bg.is_none() {
                    return;
                }
                let rect = layout.solved_rect(box_id);
                let border_box = Aabb::new(0.0, 0.0, rect.width, rect.height);
                let border = layout.solved_border(box_id);
                let pad_box = layout.box_padding_box(box_id);
                for pi in 0..paint_count {
                    if let Some(&paint_id) = layout.box_paints(box_id).get(pi)
                        && shapes.paint(paint_id).is_some_and(|p| p.visible)
                    {
                        shapes.sync_box_gradient_size(paint_id, pad_box);
                        shapes.ensure_paint_opacity(paint_id, opacity, factory);
                    }
                }
                let mut world = transforms.world(node);
                if press_amount > 0.0
                    && let Some(ps) = layout.press_scale(box_id)
                {
                    let scale = 1.0 + (ps - 1.0) * press_amount;
                    if (scale - 1.0).abs() > 1e-6 {
                        let cx = rect.width * 0.5;
                        let cy = rect.height * 0.5;
                        let scale_about_center = Mat2D::new(
                            scale,
                            0.0,
                            0.0,
                            scale,
                            cx * (1.0 - scale),
                            cy * (1.0 - scale),
                        );
                        world = world * scale_about_center;
                    }
                }
                layout.ensure_box_render_path(box_id, factory);
                let has_solid_fill = press_bg.is_some()
                    && (0..paint_count).any(|pi| {
                        layout
                            .box_paints(box_id)
                            .get(pi)
                            .and_then(|&pid| shapes.paint(pid))
                            .is_some_and(|p| {
                                p.visible
                                    && matches!(p.kind, crate::shape::PaintKind::Fill { .. })
                                    && p.gradient.is_none()
                                    && p.feather.is_none()
                                    && p.shadow_spread.abs() <= 1e-4
                                    && !p.has_box_border
                            })
                    });
                let mut drew_fallback_press_bg = false;
                let mut drew_any = false;
                for pi in 0..paint_count {
                    let Some(&paint_id) = layout.box_paints(box_id).get(pi) else {
                        continue;
                    };
                    let Some(paint) = shapes.paint(paint_id) else {
                        continue;
                    };
                    if !paint.visible {
                        continue;
                    }
                    let is_outer_shadow =
                        paint.feather.is_some() || paint.shadow_spread.abs() > 1e-4;
                    if let Some(target_bg) = press_bg
                        && !has_solid_fill
                        && !drew_fallback_press_bg
                        && !is_outer_shadow
                        && let Some(render_path) = layout.box_render_path(box_id)
                    {
                        let blended =
                            premultiplied_color_lerp(0x0000_0000, target_bg, press_amount);
                        let overlay = self
                            .pressed_overlay_paint
                            .get_or_insert_with(|| factory.make_render_paint());
                        overlay.style(RenderPaintStyle::Fill);
                        overlay.color(color_modulate_opacity(blended, opacity));
                        overlay.blend_mode(BlendMode::SrcOver);
                        renderer.save();
                        renderer.transform(RenderMat2D(*world.values()));
                        renderer.draw_path(render_path, overlay.as_ref());
                        renderer.restore();
                        drew_fallback_press_bg = true;
                        drew_any = true;
                    }
                    if paint.has_box_border {
                        let sides = (paint.box_border_sides as u8) & 15;
                        let has_width = (0..4).any(|s| (sides & (1 << s)) != 0 && border[s] > 0.0);
                        if sides != 0 && has_width {
                            let radii = layout.box_radii(box_id);
                            let inner = inner_radii(radii, border);
                            let geom = box_border(border_box, radii, pad_box, inner, sides);
                            let border_color = color_modulate_opacity(paint.color, opacity);
                            let border_style = match paint.box_border_style {
                                1 => BorderStyle::Dashed,
                                2 => BorderStyle::Dotted,
                                _ => BorderStyle::Solid,
                            };
                            let ring_rp = self
                                .border_ring_rp
                                .get_or_insert_with(|| factory.make_empty_render_path());
                            ring_rp.rewind();
                            ring_rp.fill_rule(FillRule::EvenOdd);
                            ring_rp.add_raw_path(geom.path.outline.as_render_path_ref());
                            if !geom.path.holes.empty() {
                                ring_rp.add_raw_path(geom.path.holes.as_render_path_ref());
                            }
                            let marks =
                                border_marks(border_box, radii, border, sides, border_style);
                            let bp = self
                                .border_paint
                                .get_or_insert_with(|| factory.make_render_paint());
                            bp.color(border_color);
                            bp.blend_mode(paint.blend_mode);
                            if !marks.is_empty() {
                                renderer.save();
                                renderer.transform(RenderMat2D(*world.values()));
                                renderer.clip_path(ring_rp.as_ref());
                                for group in marks {
                                    renderer.save();
                                    if group.sides & 15 != 15 {
                                        let ggeom = box_border(
                                            border_box,
                                            radii,
                                            pad_box,
                                            inner,
                                            group.sides,
                                        );
                                        if let Some(clip) = ggeom.clip {
                                            let clip_rp =
                                                self.border_aux_rp.get_or_insert_with(|| {
                                                    factory.make_empty_render_path()
                                                });
                                            clip_rp.rewind();
                                            clip_rp.fill_rule(FillRule::NonZero);
                                            clip_rp.add_raw_path(clip.outline.as_render_path_ref());
                                            renderer.clip_path(clip_rp.as_ref());
                                        }
                                    }
                                    if !group.fills.empty() {
                                        bp.style(RenderPaintStyle::Fill);
                                        let frp = self.border_aux_rp.get_or_insert_with(|| {
                                            factory.make_empty_render_path()
                                        });
                                        frp.rewind();
                                        frp.fill_rule(FillRule::NonZero);
                                        frp.add_raw_path(group.fills.as_render_path_ref());
                                        renderer.draw_path(frp.as_ref(), bp.as_ref());
                                    }
                                    for (spath, thickness) in group.strokes {
                                        if !spath.empty() {
                                            bp.style(RenderPaintStyle::Stroke);
                                            bp.thickness(thickness);
                                            let srp = self.border_aux_rp.get_or_insert_with(|| {
                                                factory.make_empty_render_path()
                                            });
                                            srp.rewind();
                                            srp.fill_rule(FillRule::NonZero);
                                            srp.add_raw_path(spath.as_render_path_ref());
                                            renderer.draw_path(srp.as_ref(), bp.as_ref());
                                        }
                                    }
                                    renderer.restore();
                                }
                                renderer.restore();
                            } else {
                                bp.style(RenderPaintStyle::Fill);
                                renderer.save();
                                renderer.transform(RenderMat2D(*world.values()));
                                if let Some(clip) = geom.clip {
                                    let clip_rp = self
                                        .border_aux_rp
                                        .get_or_insert_with(|| factory.make_empty_render_path());
                                    clip_rp.rewind();
                                    clip_rp.fill_rule(FillRule::NonZero);
                                    clip_rp.add_raw_path(clip.outline.as_render_path_ref());
                                    renderer.clip_path(clip_rp.as_ref());
                                }
                                renderer.draw_path(ring_rp.as_ref(), bp.as_ref());
                                renderer.restore();
                            }
                            drew_any = true;
                        }
                        continue;
                    }
                    if let Some(target_bg) = press_bg
                        && matches!(paint.kind, crate::shape::PaintKind::Fill { .. })
                        && paint.gradient.is_none()
                        && !is_outer_shadow
                        && let Some(render_path) = layout.box_render_path(box_id)
                    {
                        let blended =
                            premultiplied_color_lerp(paint.color, target_bg, press_amount);
                        let overlay = self
                            .pressed_overlay_paint
                            .get_or_insert_with(|| factory.make_render_paint());
                        overlay.style(RenderPaintStyle::Fill);
                        overlay.color(color_modulate_opacity(blended, opacity));
                        overlay.blend_mode(paint.blend_mode);
                        renderer.save();
                        renderer.transform(RenderMat2D(*world.values()));
                        renderer.draw_path(render_path, overlay.as_ref());
                        renderer.restore();
                        drew_any = true;
                        continue;
                    }
                    let Some(render_paint) = paint.render_paint.as_deref() else {
                        continue;
                    };
                    if is_outer_shadow && let Some(fs) = flight_shadow {
                        let modulated = color_modulate_opacity(fs.color, opacity);
                        if (modulated >> 24) == 0 {
                            continue;
                        }
                        let fp = self
                            .flight_shadow_paint
                            .get_or_insert_with(|| factory.make_render_paint());
                        fp.style(RenderPaintStyle::Fill);
                        fp.color(modulated);
                        fp.blend_mode(BlendMode::SrcOver);
                        fp.feather(fs.blur);
                        let paint_world = if fs.offset_x != 0.0 || fs.offset_y != 0.0 {
                            world * Mat2D::from_translate(fs.offset_x, fs.offset_y)
                        } else {
                            world
                        };
                        let spread = paint.shadow_spread;
                        if spread.abs() > 1e-4 {
                            layout.build_box_path_with_spread(
                                box_id,
                                spread,
                                &mut self.shadow_spread_raw,
                            );
                            let srp = self
                                .shadow_spread_rp
                                .get_or_insert_with(|| factory.make_empty_render_path());
                            srp.rewind();
                            srp.fill_rule(FillRule::NonZero);
                            srp.add_raw_path(self.shadow_spread_raw.as_render_path_ref());
                            renderer.save();
                            renderer.transform(RenderMat2D(*paint_world.values()));
                            renderer.draw_path(srp.as_ref(), fp.as_ref());
                            renderer.restore();
                            drew_any = true;
                        } else if let Some(render_path) = layout.box_render_path(box_id) {
                            renderer.save();
                            renderer.transform(RenderMat2D(*paint_world.values()));
                            renderer.draw_path(render_path, fp.as_ref());
                            renderer.restore();
                            drew_any = true;
                        }
                        continue;
                    }
                    let paint_world = apply_feather_offset(world, paint.feather);
                    let spread = paint.shadow_spread;
                    if spread.abs() > 1e-4 {
                        layout.build_box_path_with_spread(
                            box_id,
                            spread,
                            &mut self.shadow_spread_raw,
                        );
                        let srp = self
                            .shadow_spread_rp
                            .get_or_insert_with(|| factory.make_empty_render_path());
                        srp.rewind();
                        srp.fill_rule(FillRule::NonZero);
                        srp.add_raw_path(self.shadow_spread_raw.as_render_path_ref());
                        renderer.save();
                        renderer.transform(RenderMat2D(*paint_world.values()));
                        renderer.draw_path(srp.as_ref(), render_paint);
                        renderer.restore();
                        drew_any = true;
                    } else if let Some(render_path) = layout.box_render_path(box_id) {
                        renderer.save();
                        renderer.transform(RenderMat2D(*paint_world.values()));
                        renderer.draw_path(render_path, render_paint);
                        renderer.restore();
                        drew_any = true;
                    }
                }
                if let Some(bg_color) = press_bg
                    && !has_solid_fill
                    && !drew_fallback_press_bg
                    && let Some(render_path) = layout.box_render_path(box_id)
                {
                    let blended = premultiplied_color_lerp(0x0000_0000, bg_color, press_amount);
                    let overlay = self
                        .pressed_overlay_paint
                        .get_or_insert_with(|| factory.make_render_paint());
                    overlay.style(RenderPaintStyle::Fill);
                    overlay.color(color_modulate_opacity(blended, opacity));
                    overlay.blend_mode(BlendMode::SrcOver);
                    renderer.save();
                    renderer.transform(RenderMat2D(*world.values()));
                    renderer.draw_path(render_path, overlay.as_ref());
                    renderer.restore();
                    drew_any = true;
                }
                if drew_any {
                    stats.boxes_drawn = stats.boxes_drawn.saturating_add(1);
                }
            }
            DrawOp::PushClipBox { node, box_id } => {
                renderer.save();
                let world = transforms.world(node);
                let clip_axes = layout.box_overflow_axes(box_id);
                let axes = if clip_axes.0 || clip_axes.1 {
                    clip_axes
                } else {
                    (true, true)
                };
                let border = layout.solved_border(box_id);
                let pad_box = layout.box_padding_box(box_id);
                let radii = layout.box_radii(box_id);
                let inner = inner_radii(radii, border);
                let mut raw = RawPath::default();
                if add_overflow_clip(&mut raw, pad_box, inner, axes) {
                    let clip_rp = self
                        .clip_box_rp
                        .get_or_insert_with(|| factory.make_empty_render_path());
                    clip_rp.rewind();
                    clip_rp.fill_rule(FillRule::NonZero);
                    clip_rp.add_raw_path(raw.as_render_path_ref());
                    renderer.transform(RenderMat2D(*world.values()));
                    renderer.clip_path(clip_rp.as_ref());
                    let mut inv = Mat2D::default();
                    if world.invert(&mut inv) {
                        renderer.transform(RenderMat2D(*inv.values()));
                    }
                }
                stats.clips_pushed = stats.clips_pushed.saturating_add(1);
            }
            DrawOp::PushShapeClip {
                source_node,
                source_shape_id,
            } => {
                renderer.save();
                if let Some(shape) = shapes.shape(source_shape_id)
                    && let Some(clip_rp) = shape.render_path.as_deref()
                {
                    let world = transforms.world(source_node);
                    renderer.transform(RenderMat2D(*world.values()));
                    renderer.clip_path(clip_rp);
                    let mut inv = Mat2D::default();
                    if world.invert(&mut inv) {
                        renderer.transform(RenderMat2D(*inv.values()));
                    }
                }
                stats.clips_pushed = stats.clips_pushed.saturating_add(1);
            }
            DrawOp::PopClip => {
                renderer.restore();
            }
            DrawOp::Shape { node, shape_id } => {
                let flags = tree.flags(node);
                if flags.intersects(NodeFlags::ASLEEP)
                    || flags.intersects(NodeFlags::COLLAPSED)
                    || !tree.node_is_css_visible(node)
                {
                    return;
                }
                let opacity = transforms.render_opacity(node);
                if opacity <= 0.0 {
                    return;
                }
                let paint_count = shapes.shape(shape_id).map_or(0, |s| s.paints.len());
                if paint_count == 0 {
                    return;
                }
                let world = transforms.world(node);

                for pi in 0..paint_count {
                    let Some(paint_id) = shapes
                        .shape(shape_id)
                        .and_then(|s| s.paints.get(pi).copied())
                    else {
                        continue;
                    };
                    if shapes.paint(paint_id).is_some_and(|p| p.visible) {
                        shapes.ensure_paint_opacity(paint_id, opacity, factory);
                    }
                }

                let Some(shape) = shapes.shape(shape_id) else {
                    return;
                };
                let Some(base_render_path) = shape.render_path.as_deref() else {
                    return;
                };
                let mut drew_any = false;
                for &paint_id in &shape.paints {
                    let Some(paint) = shapes.paint(paint_id) else {
                        continue;
                    };
                    if !paint.visible {
                        continue;
                    }
                    let Some(render_paint) = paint.render_paint.as_deref() else {
                        continue;
                    };
                    let rp = paint
                        .effect_render_path
                        .as_deref()
                        .unwrap_or(base_render_path);
                    let paint_world = apply_feather_offset(world, paint.feather);
                    renderer.save();
                    renderer.transform(RenderMat2D(*paint_world.values()));
                    renderer.draw_path(rp, render_paint);
                    renderer.restore();
                    drew_any = true;
                }
                if drew_any {
                    stats.shapes_drawn = stats.shapes_drawn.saturating_add(1);
                }
            }
            DrawOp::Text { node, text_id } => {
                let flags = tree.flags(node);
                if flags.intersects(NodeFlags::ASLEEP)
                    || flags.intersects(NodeFlags::COLLAPSED)
                    || !tree.node_is_css_visible(node)
                {
                    return;
                }
                let opacity = transforms.render_opacity(node);
                if opacity <= 0.0 {
                    return;
                }
                let Some(text) = texts.text(text_id) else {
                    return;
                };
                if text.render_styles.is_empty() {
                    return;
                }
                let world = transforms.world(node);
                let mut drew_any = false;
                for rs in &text.render_styles {
                    if !rs.has_glyphs {
                        continue;
                    }
                    let Some(render_path) = rs.render_path.as_deref() else {
                        continue;
                    };
                    let paints = texts.style_paints(rs.style_id);
                    let eff_opacity = (opacity * rs.opacity_mod).clamp(0.0, 1.0);
                    for &paint_id in paints {
                        if shapes.paint(paint_id).is_some_and(|p| p.visible) {
                            shapes.ensure_paint_opacity(paint_id, eff_opacity, factory);
                        }
                    }
                    for &paint_id in paints {
                        let Some(paint) = shapes.paint(paint_id) else {
                            continue;
                        };
                        if !paint.visible {
                            continue;
                        }
                        let Some(render_paint) = paint.render_paint.as_deref() else {
                            continue;
                        };
                        renderer.save();
                        renderer.transform(RenderMat2D(*world.values()));
                        renderer.draw_path(render_path, render_paint);
                        renderer.restore();
                        drew_any = true;
                    }
                }
                if drew_any {
                    stats.texts_drawn = stats.texts_drawn.saturating_add(1);
                }
            }
            DrawOp::TextInput {
                node,
                text_input_id,
            } => {
                let flags = tree.flags(node);
                if flags.intersects(NodeFlags::ASLEEP)
                    || flags.intersects(NodeFlags::COLLAPSED)
                    || !tree.node_is_css_visible(node)
                {
                    return;
                }
                let opacity = transforms.render_opacity(node);
                if opacity <= 0.0 {
                    return;
                }
                let Some(ti) = input.text_input(text_input_id) else {
                    return;
                };
                let style_id = tree.children(node).find_map(|c| {
                    (tree.kind(c) == NodeKind::TextStyle).then(|| TextStyleId(tree.payload(c)))
                });
                let find_drawable_paint = |drawable_kind: NodeKind| -> Option<PaintId> {
                    tree.children(node)
                        .filter(|&c| tree.kind(c) == drawable_kind)
                        .find_map(|drawable| {
                            tree.children(drawable).find_map(|p| {
                                (tree.kind(p) == NodeKind::Paint).then(|| PaintId(tree.payload(p)))
                            })
                        })
                };
                let text_paint_id = find_drawable_paint(NodeKind::TextInputText);
                let selection_paint_id = find_drawable_paint(NodeKind::TextInputSelection);
                let caret_paint_id = find_drawable_paint(NodeKind::TextInputCursor);

                let display_text = if ti.obscured {
                    "•".repeat(ti.text.chars().count())
                } else {
                    ti.text.clone()
                };
                let box_width = text_input_layout_width(tree, layout, transforms, node);
                let shaped = texts.shape_text_input_aligned(
                    style_id,
                    &display_text,
                    ti.align_value,
                    box_width,
                );
                let world = transforms.world(node);
                let is_focused = input.focused_node() == Some(node);
                let (sel_lo_byte, sel_hi_byte) = ti.selection_byte_range();
                let mut drew_any = false;

                // 1. Selection highlight behind text when focused and selection is non-empty.
                if is_focused
                    && sel_lo_byte < sel_hi_byte
                    && let Some(pid) = selection_paint_id
                    && shapes.paint(pid).is_some_and(|p| p.visible)
                {
                    let lo_char = ti.text[..sel_lo_byte].chars().count();
                    let hi_char = ti.text[..sel_hi_byte].chars().count();
                    let x0 = shaped.x_for_char(lo_char);
                    let x1 = shaped.x_for_char(hi_char);
                    if x1 > x0 && shaped.height > 0.0 {
                        shapes.ensure_paint_opacity(pid, opacity, factory);
                        if let Some(rp) = shapes.paint(pid).and_then(|p| p.render_paint.as_deref())
                        {
                            let mut raw = RawPath::default();
                            raw.move_to(x0, 0.0);
                            raw.line_to(x1, 0.0);
                            raw.line_to(x1, shaped.height);
                            raw.line_to(x0, shaped.height);
                            raw.close();
                            let path = self
                                .text_input_rp
                                .get_or_insert_with(|| factory.make_empty_render_path());
                            path.rewind();
                            path.fill_rule(FillRule::NonZero);
                            path.add_raw_path(raw.as_render_path_ref());
                            renderer.save();
                            renderer.transform(RenderMat2D(*world.values()));
                            renderer.draw_path(path.as_ref(), rp);
                            renderer.restore();
                            drew_any = true;
                        }
                    }
                }

                // 2. Text glyphs (if non-empty).
                if !display_text.is_empty()
                    && let Some(pid) = text_paint_id
                    && shapes.paint(pid).is_some_and(|p| p.visible)
                {
                    let mut raw = RawPath::default();
                    if shaped.build_glyph_path(&mut raw) {
                        shapes.ensure_paint_opacity(pid, opacity, factory);
                        if let Some(rp) = shapes.paint(pid).and_then(|p| p.render_paint.as_deref())
                        {
                            let path = self
                                .text_input_rp
                                .get_or_insert_with(|| factory.make_empty_render_path());
                            path.rewind();
                            path.fill_rule(FillRule::NonZero);
                            path.add_raw_path(raw.as_render_path_ref());
                            renderer.save();
                            renderer.transform(RenderMat2D(*world.values()));
                            renderer.draw_path(path.as_ref(), rp);
                            renderer.restore();
                            drew_any = true;
                        }
                    }
                }

                // 2b. Composition underline under `marked_range` (text paint color; heavier under selected clause).
                if is_focused
                    && let Some((m_lo_byte, m_hi_byte)) = ti.marked_range
                    && let Some(pid) = text_paint_id
                    && shapes.paint(pid).is_some_and(|p| p.visible)
                {
                    let m_lo_clamped = crate::input::clamp_char_boundary(&ti.text, m_lo_byte);
                    let m_hi_clamped = crate::input::clamp_char_boundary(&ti.text, m_hi_byte);
                    if m_lo_clamped < m_hi_clamped {
                        let m_lo_char = ti.text[..m_lo_clamped].chars().count();
                        let m_hi_char = ti.text[..m_hi_clamped].chars().count();
                        let mx0 = shaped.x_for_char(m_lo_char);
                        let mx1 = shaped.x_for_char(m_hi_char);
                        if mx1 > mx0 && shaped.height > 0.0 {
                            let uy = (shaped.baseline + 2.0).min((shaped.height - 2.0).max(0.0));
                            let mut raw = RawPath::default();
                            raw.move_to(mx0, uy);
                            raw.line_to(mx1, uy);
                            raw.line_to(mx1, uy + 1.0);
                            raw.line_to(mx0, uy + 1.0);
                            raw.close();
                            let clause_lo = sel_lo_byte.max(m_lo_clamped);
                            let clause_hi = sel_hi_byte.min(m_hi_clamped);
                            if clause_lo < clause_hi {
                                let cx0 = shaped.x_for_char(ti.text[..clause_lo].chars().count());
                                let cx1 = shaped.x_for_char(ti.text[..clause_hi].chars().count());
                                if cx1 > cx0 {
                                    raw.move_to(cx0, uy);
                                    raw.line_to(cx1, uy);
                                    raw.line_to(cx1, uy + 2.0);
                                    raw.line_to(cx0, uy + 2.0);
                                    raw.close();
                                }
                            }
                            shapes.ensure_paint_opacity(pid, opacity, factory);
                            if let Some(rp) =
                                shapes.paint(pid).and_then(|p| p.render_paint.as_deref())
                            {
                                let path = self
                                    .text_input_rp
                                    .get_or_insert_with(|| factory.make_empty_render_path());
                                path.rewind();
                                path.fill_rule(FillRule::NonZero);
                                path.add_raw_path(raw.as_render_path_ref());
                                renderer.save();
                                renderer.transform(RenderMat2D(*world.values()));
                                renderer.draw_path(path.as_ref(), rp);
                                renderer.restore();
                                drew_any = true;
                            }
                        }
                    }
                }

                // 3. Caret bar (1pt wide, full CSS line height) when focused, selection is empty, and blink phase is visible.
                if is_focused
                    && sel_lo_byte == sel_hi_byte
                    && ti.caret_visible()
                    && let Some(pid) = caret_paint_id
                    && shapes.paint(pid).is_some_and(|p| p.visible)
                {
                    let cursor_char = ti.text[..sel_lo_byte].chars().count();
                    let cx = shaped.x_for_char(cursor_char);
                    if shaped.height > 0.0 {
                        shapes.ensure_paint_opacity(pid, opacity, factory);
                        if let Some(rp) = shapes.paint(pid).and_then(|p| p.render_paint.as_deref())
                        {
                            let mut raw = RawPath::default();
                            raw.move_to(cx, 0.0);
                            raw.line_to(cx + 1.0, 0.0);
                            raw.line_to(cx + 1.0, shaped.height);
                            raw.line_to(cx, shaped.height);
                            raw.close();
                            let path = self
                                .text_input_rp
                                .get_or_insert_with(|| factory.make_empty_render_path());
                            path.rewind();
                            path.fill_rule(FillRule::NonZero);
                            path.add_raw_path(raw.as_render_path_ref());
                            renderer.save();
                            renderer.transform(RenderMat2D(*world.values()));
                            renderer.draw_path(path.as_ref(), rp);
                            renderer.restore();
                            drew_any = true;
                        }
                    }
                }

                if drew_any {
                    stats.texts_drawn = stats.texts_drawn.saturating_add(1);
                }
            }
            DrawOp::Image { node, image_id } => {
                let flags = tree.flags(node);
                if flags.intersects(NodeFlags::ASLEEP)
                    || flags.intersects(NodeFlags::COLLAPSED)
                    || !tree.node_is_css_visible(node)
                {
                    return;
                }
                let opacity = transforms.render_opacity(node);
                if opacity <= 0.0 {
                    return;
                }
                let Some(entry) = media.image(image_id) else {
                    return;
                };
                let world = transforms.world(node);
                let Some((render_image, xform)) = media.draw_transform(image_id, world) else {
                    return;
                };
                renderer.save();
                renderer.transform(RenderMat2D(*xform.values()));
                renderer.draw_image(Some(render_image), entry.sampler, entry.blend_mode, opacity);
                renderer.restore();
                stats.images_drawn = stats.images_drawn.saturating_add(1);
            }
            DrawOp::Video { node, video_id } => {
                let flags = tree.flags(node);
                if flags.intersects(NodeFlags::ASLEEP)
                    || flags.intersects(NodeFlags::COLLAPSED)
                    || !tree.node_is_css_visible(node)
                {
                    return;
                }
                let opacity = transforms.render_opacity(node);
                if opacity <= 0.0 {
                    return;
                }
                let Some(entry) = videos.video(video_id) else {
                    return;
                };
                let world = transforms.world(node);
                let Some((render_image, xform)) = videos.draw_transform(video_id, world) else {
                    return;
                };
                renderer.save();
                renderer.transform(RenderMat2D(*xform.values()));
                renderer.draw_image(Some(render_image), entry.sampler, entry.blend_mode, opacity);
                renderer.restore();
                stats.videos_drawn = stats.videos_drawn.saturating_add(1);
            }
            DrawOp::Scripted { node, script_id } => {
                let flags = tree.flags(node);
                if flags.intersects(NodeFlags::ASLEEP)
                    || flags.intersects(NodeFlags::COLLAPSED)
                    || !tree.node_is_css_visible(node)
                {
                    return;
                }
                let opacity = transforms.render_opacity(node);
                if opacity <= 0.0 {
                    return;
                }
                let world = transforms.world(node);
                let cmds = scripts.draw_script(script_id, world, opacity, renderer, factory);
                if cmds > 0 {
                    stats.scripts_drawn = stats.scripts_drawn.saturating_add(1);
                }
            }
            DrawOp::ChildCtx(child_ctx) => {
                self.draw_ctx(
                    child_ctx, tree, transforms, layout, shapes, texts, media, videos, scripts,
                    input, flights, renderer, factory, stats,
                );
            }
        }
    }
}

impl Default for DrawOrder {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn apply_feather_offset(world: Mat2D, feather: Option<crate::shape::FeatherSpec>) -> Mat2D {
    if let Some(f) = feather
        && f.enabled
        && (f.offset_x != 0.0 || f.offset_y != 0.0)
    {
        return world * Mat2D::from_translate(f.offset_x, f.offset_y);
    }
    world
}

#[inline]
fn push_node_shape_clips(
    owner_to_clips: &FastMap<NodeIdx, Vec<u32>>,
    clips: &[ClipEntry],
    tree: &TreeTable,
    node: NodeIdx,
    out: &mut Vec<DrawOp>,
) -> usize {
    if owner_to_clips.is_empty() {
        return 0;
    }
    let Some(list) = owner_to_clips.get(&node) else {
        return 0;
    };
    let mut pushed = 0usize;
    for &cid in list {
        let Some(c) = clips.get(cid as usize) else {
            continue;
        };
        if !c.alive || !c.is_visible {
            continue;
        }
        let Some(src) = c.source_node else {
            continue;
        };
        if !tree.is_idx_alive(src) {
            continue;
        }
        // Source may be a Shape directly, or a container whose first Shape child supplies the path.
        if tree.kind(src) == NodeKind::Shape {
            out.push(DrawOp::PushShapeClip {
                source_node: src,
                source_shape_id: ShapeId(tree.payload(src)),
            });
            pushed = pushed.saturating_add(1);
        } else {
            let mut sub = tree.first_child(src);
            while sub.is_some() {
                if tree.kind(sub) == NodeKind::Shape {
                    out.push(DrawOp::PushShapeClip {
                        source_node: sub,
                        source_shape_id: ShapeId(tree.payload(sub)),
                    });
                    pushed = pushed.saturating_add(1);
                    break;
                }
                sub = tree.next_sibling(sub);
            }
        }
    }
    pushed
}

#[allow(clippy::too_many_arguments)]
fn collect_subtree_ops(
    tree: &TreeTable,
    layout: &LayoutTable,
    flights: &FlightTable,
    ctxs: &[StackingCtx],
    owner_to_clips: &FastMap<NodeIdx, Vec<u32>>,
    clips: &[ClipEntry],
    parent: NodeIdx,
    current_ctx: StackingCtxId,
    out: &mut Vec<DrawOp>,
    neg_ctxs: &mut Vec<(i32, usize, StackingCtxId)>,
    pos_ctxs: &mut Vec<(bool, i32, f32, usize, StackingCtxId)>,
) {
    let mut child = tree.first_child(parent);
    while child.is_some() {
        let flags = tree.flags(child);
        if !flags.intersects(NodeFlags::ASLEEP)
            && !flags.intersects(NodeFlags::COLLAPSED)
            && !flights.is_surface_lifted(child)
        {
            let child_ctx = tree.stacking_ctx(child);
            if flags.contains(NodeFlags::IS_STACKING_CTX) && child_ctx != current_ctx {
                if let Some(c) = ctxs.get(child_ctx.as_usize()).filter(|c| c.alive) {
                    if c.fade_outside == 3 {
                        pos_ctxs.push((true, c.z_index, c.above_rank, pos_ctxs.len(), child_ctx));
                    } else if c.z_index < 0 {
                        neg_ctxs.push((c.z_index, neg_ctxs.len(), child_ctx));
                    } else if c.z_index > 0 {
                        pos_ctxs.push((false, c.z_index, c.above_rank, pos_ctxs.len(), child_ctx));
                    } else {
                        out.push(DrawOp::ChildCtx(child_ctx));
                    }
                }
            } else {
                let kind = tree.kind(child);
                let pushed_clip = kind == NodeKind::Box
                    && flags
                        .intersects(NodeFlags(NodeFlags::CLIPS.0 | NodeFlags::CLIPS_OVERFLOW.0));
                if kind == NodeKind::Box && flags.contains(NodeFlags::HAS_BOX_PAINT) {
                    out.push(DrawOp::BoxPaint {
                        node: child,
                        box_id: BoxId(tree.payload(child)),
                    });
                }
                if pushed_clip {
                    out.push(DrawOp::PushClipBox {
                        node: child,
                        box_id: BoxId(tree.payload(child)),
                    });
                }
                let shape_clips = if owner_to_clips.is_empty() {
                    0
                } else {
                    push_node_shape_clips(owner_to_clips, clips, tree, child, out)
                };
                match kind {
                    NodeKind::Shape => {
                        out.push(DrawOp::Shape {
                            node: child,
                            shape_id: ShapeId(tree.payload(child)),
                        });
                    }
                    NodeKind::Text => {
                        out.push(DrawOp::Text {
                            node: child,
                            text_id: TextId(tree.payload(child)),
                        });
                    }
                    NodeKind::TextInput => {
                        out.push(DrawOp::TextInput {
                            node: child,
                            text_input_id: TextInputId(tree.payload(child)),
                        });
                    }
                    NodeKind::Image => {
                        out.push(DrawOp::Image {
                            node: child,
                            image_id: ImageId(tree.payload(child)),
                        });
                    }
                    NodeKind::Video => {
                        out.push(DrawOp::Video {
                            node: child,
                            video_id: VideoId(tree.payload(child)),
                        });
                    }
                    NodeKind::ScriptedDrawable | NodeKind::ScriptedLayout => {
                        out.push(DrawOp::Scripted {
                            node: child,
                            script_id: ScriptId(tree.payload(child)),
                        });
                    }
                    _ => {}
                }
                // Skip leaf/metadata subtrees whose children don't emit independent draw ops.
                if !matches!(
                    kind,
                    NodeKind::CssStyle
                        | NodeKind::LayoutStyle
                        | NodeKind::LayoutParticipant
                        | NodeKind::Path
                        | NodeKind::Paint
                        | NodeKind::PaintColor
                        | NodeKind::Gradient
                        | NodeKind::GradientStop
                        | NodeKind::Feather
                        | NodeKind::TrimPath
                        | NodeKind::DashPath
                        | NodeKind::Dash
                        | NodeKind::BoxBorder
                        | NodeKind::BoxShadow
                        | NodeKind::BoxGradient
                        | NodeKind::Clip
                        | NodeKind::Text
                        | NodeKind::TextInput
                        | NodeKind::TextInputText
                        | NodeKind::TextInputCursor
                        | NodeKind::TextInputSelection
                        | NodeKind::TextStyle
                        | NodeKind::TextRun
                        | NodeKind::TextStyleAxis
                        | NodeKind::TextStyleFeature
                        | NodeKind::TextDecoration
                        | NodeKind::TextCssText
                        | NodeKind::TextModifierGroup
                        | NodeKind::TextModifierRange
                        | NodeKind::Image
                        | NodeKind::Video
                        | NodeKind::ScrollConstraint
                        | NodeKind::ScrollPhysics
                        | NodeKind::DraggableConstraint
                        | NodeKind::SemanticData
                        | NodeKind::FocusData
                        | NodeKind::ComponentOrigin
                        | NodeKind::ScriptInput
                        | NodeKind::PropertyTransition
                        | NodeKind::LiveStep
                        | NodeKind::LiveStepUnit
                        | NodeKind::LiveFlight
                        | NodeKind::Skin
                        | NodeKind::Tendon
                        | NodeKind::Weight
                        | NodeKind::Constraint
                        | NodeKind::PathVertex
                ) {
                    collect_subtree_ops(
                        tree,
                        layout,
                        flights,
                        ctxs,
                        owner_to_clips,
                        clips,
                        child,
                        current_ctx,
                        out,
                        neg_ctxs,
                        pos_ctxs,
                    );
                }
                for _ in 0..shape_clips {
                    out.push(DrawOp::PopClip);
                }
                if pushed_clip {
                    out.push(DrawOp::PopClip);
                }
            }
        }
        child = tree.next_sibling(child);
    }
}

fn collect_lifted_node_ops(
    tree: &TreeTable,
    layout: &LayoutTable,
    owner_to_clips: &FastMap<NodeIdx, Vec<u32>>,
    clips: &[ClipEntry],
    node: NodeIdx,
    out: &mut Vec<DrawOp>,
) {
    let flags = tree.flags(node);
    if flags.intersects(NodeFlags::ASLEEP) || flags.intersects(NodeFlags::COLLAPSED) {
        return;
    }
    let kind = tree.kind(node);
    let pushed_clip = kind == NodeKind::Box
        && (flags.contains(NodeFlags::CLIPS)
            || layout.box_clips_overflow(BoxId(tree.payload(node))));
    if kind == NodeKind::Box {
        let box_id = BoxId(tree.payload(node));
        if !layout.box_paints(box_id).is_empty() || layout.press_bg_color(box_id).is_some() {
            out.push(DrawOp::BoxPaint { node, box_id });
        }
    }
    if pushed_clip {
        out.push(DrawOp::PushClipBox {
            node,
            box_id: BoxId(tree.payload(node)),
        });
    }
    let shape_clips = push_node_shape_clips(owner_to_clips, clips, tree, node, out);
    match kind {
        NodeKind::Shape => {
            out.push(DrawOp::Shape {
                node,
                shape_id: ShapeId(tree.payload(node)),
            });
        }
        NodeKind::Text => {
            out.push(DrawOp::Text {
                node,
                text_id: TextId(tree.payload(node)),
            });
        }
        NodeKind::TextInput => {
            out.push(DrawOp::TextInput {
                node,
                text_input_id: TextInputId(tree.payload(node)),
            });
        }
        NodeKind::Image => {
            out.push(DrawOp::Image {
                node,
                image_id: ImageId(tree.payload(node)),
            });
        }
        NodeKind::Video => {
            out.push(DrawOp::Video {
                node,
                video_id: VideoId(tree.payload(node)),
            });
        }
        NodeKind::ScriptedDrawable | NodeKind::ScriptedLayout => {
            out.push(DrawOp::Scripted {
                node,
                script_id: ScriptId(tree.payload(node)),
            });
        }
        _ => {}
    }
    let mut child = tree.first_child(node);
    while child.is_some() {
        collect_lifted_node_ops(tree, layout, owner_to_clips, clips, child, out);
        child = tree.next_sibling(child);
    }
    for _ in 0..shape_clips {
        out.push(DrawOp::PopClip);
    }
    if pushed_clip {
        out.push(DrawOp::PopClip);
    }
}

/// Premultiplied sRGB ARGB color blend matching CSS Color 4 (`t` in `0.0..=1.0`).
fn premultiplied_color_lerp(from: u32, to: u32, t: f32) -> u32 {
    let f = t.clamp(0.0, 1.0);
    let unpack = |c: u32| -> (f32, f32, f32, f32) {
        let a = ((c >> 24) & 0xFF) as f32 / 255.0;
        let r = ((c >> 16) & 0xFF) as f32 / 255.0;
        let g = ((c >> 8) & 0xFF) as f32 / 255.0;
        let b = (c & 0xFF) as f32 / 255.0;
        (a, r * a, g * a, b * a)
    };
    let (a0, r0, g0, b0) = unpack(from);
    let (a1, r1, g1, b1) = unpack(to);
    let a = a0 + (a1 - a0) * f;
    let (r, g, b) = if a > 1e-6 {
        (
            (r0 + (r1 - r0) * f) / a,
            (g0 + (g1 - g0) * f) / a,
            (b0 + (b1 - b0) * f) / a,
        )
    } else {
        (0.0, 0.0, 0.0)
    };
    let pack = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (pack(a) << 24) | (pack(r) << 16) | (pack(g) << 8) | pack(b)
}

/// Effective horizontal layout width for aligning a `TextInput` node.
pub(crate) fn text_input_layout_width(
    tree: &TreeTable,
    layout: &LayoutTable,
    transforms: &TransformTable,
    node: NodeIdx,
) -> f32 {
    let leaf_w = layout.leaf_solved_rect(node).width;
    let parent = tree.parent(node);
    let parent_w =
        if parent.is_some() && parent != NodeIdx::ROOT && tree.kind(parent) == NodeKind::Box {
            layout
                .solved_content_rect(BoxId(tree.payload(parent)))
                .width
        } else {
            0.0
        };
    let fallback_w = transforms
        .width
        .get(node.as_usize())
        .copied()
        .unwrap_or(0.0);
    leaf_w.max(parent_w).max(fallback_w)
}
