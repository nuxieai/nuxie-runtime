//! Per-stacking-context paint order (`DrawOrder`) and direct renderer emission.
//!
//! Single source of truth — zero `draw_replay` cache, zero `CoreHandle`, zero
//! `Rc`/`RefCell`, zero full-scene rebuilds when only one stacking context
//! changed.

use nux_kernels::math::raw_path::RawPath;
use nuxie_render_api::{Factory, FillRule, Mat2D as RenderMat2D, RenderPath, Renderer};

use crate::id::{BoxId, NodeIdx, ShapeId, StackingCtxId};
use crate::layout::LayoutTable;
use crate::shape::ShapeTable;
use crate::transform::TransformTable;
use crate::tree::{NodeFlags, NodeKind, TreeTable};

/// Compact draw operation stored inside a [`StackingCtx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawOp {
    /// Push a rectangular clip for a clipping `LayoutComponent` box.
    PushClipBox { node: NodeIdx, box_id: BoxId },
    /// Pop the matching clip pushed by `PushClipBox`.
    PopClip,
    /// Draw a vector shape (`ShapeId` + owning `NodeIdx`).
    Shape { node: NodeIdx, shape_id: ShapeId },
    /// Recurse into a child stacking context.
    ChildCtx(StackingCtxId),
}

struct StackingCtx {
    owner: NodeIdx,
    items: Vec<DrawOp>,
    dirty: bool,
}

/// Statistics returned by [`DrawOrder::draw`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawStats {
    pub ctxs_rebuilt: usize,
    pub shapes_drawn: usize,
    pub clips_pushed: usize,
}

/// Incremental per-stacking-context paint order table.
pub struct DrawOrder {
    ctxs: Vec<StackingCtx>,
    dirty_ctxs: Vec<StackingCtxId>,
    clip_scratch_raw: RawPath,
    clip_scratch_render: Option<Box<dyn RenderPath>>,
}

impl DrawOrder {
    pub fn new() -> Self {
        Self {
            ctxs: vec![StackingCtx {
                owner: NodeIdx::ROOT,
                items: Vec::new(),
                dirty: true,
            }],
            dirty_ctxs: vec![StackingCtxId::ROOT],
            clip_scratch_raw: RawPath::default(),
            clip_scratch_render: None,
        }
    }

    #[inline]
    pub fn is_dirty(&self, ctx: StackingCtxId) -> bool {
        self.ctxs.get(ctx.as_usize()).is_some_and(|c| c.dirty)
    }

    /// Mark a stacking context dirty in O(1) (deduped).
    pub fn mark_dirty(&mut self, ctx: StackingCtxId) {
        if let Some(entry) = self.ctxs.get_mut(ctx.as_usize())
            && !entry.dirty
        {
            entry.dirty = true;
            self.dirty_ctxs.push(ctx);
        }
    }

    /// Rebuild only stacking contexts whose `dirty == true` by walking their
    /// local subtree down to child stacking-context boundaries.
    pub fn rebuild_dirty(&mut self, tree: &TreeTable) -> usize {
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
                Some(ctx) if ctx.dirty => {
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
            collect_subtree_ops(tree, owner, ctx_id, &mut items);
            if let Some(ctx) = self.ctxs.get_mut(ci) {
                ctx.items = items;
            }
            rebuilt = rebuilt.saturating_add(1);
        }
        self.dirty_ctxs.clear();
        rebuilt
    }

    /// Rebuild dirty contexts and emit draw calls directly into `renderer`.
    pub fn draw(
        &mut self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        shapes: &mut ShapeTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
    ) -> DrawStats {
        let ctxs_rebuilt = self.rebuild_dirty(tree);
        let mut stats = DrawStats {
            ctxs_rebuilt,
            shapes_drawn: 0,
            clips_pushed: 0,
        };
        self.draw_ctx(
            StackingCtxId::ROOT,
            tree,
            transforms,
            layout,
            shapes,
            renderer,
            factory,
            &mut stats,
        );
        stats
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ctx(
        &mut self,
        ctx_id: StackingCtxId,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        shapes: &mut ShapeTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
        stats: &mut DrawStats,
    ) {
        let len = self
            .ctxs
            .get(ctx_id.as_usize())
            .map_or(0, |c| c.items.len());
        for i in 0..len {
            let Some(op) = self
                .ctxs
                .get(ctx_id.as_usize())
                .and_then(|c| c.items.get(i).copied())
            else {
                break;
            };
            match op {
                DrawOp::PushClipBox { node, box_id } => {
                    renderer.save();
                    let rect = layout.solved_rect(box_id);
                    let world = transforms.world(node);
                    self.clip_scratch_raw.rewind();
                    self.clip_scratch_raw.move_to(0.0, 0.0);
                    self.clip_scratch_raw.line_to(rect.width, 0.0);
                    self.clip_scratch_raw.line_to(rect.width, rect.height);
                    self.clip_scratch_raw.line_to(0.0, rect.height);
                    self.clip_scratch_raw.close();
                    let clip_rp = self
                        .clip_scratch_render
                        .get_or_insert_with(|| factory.make_empty_render_path());
                    clip_rp.rewind();
                    clip_rp.fill_rule(FillRule::NonZero);
                    clip_rp.add_raw_path(self.clip_scratch_raw.as_render_path_ref());
                    renderer.transform(RenderMat2D(*world.values()));
                    renderer.clip_path(clip_rp.as_ref());
                    // Restore transform back to parent space? No: save/transform/clip_path
                    // keeps transform for clip only if we restore & re-save, or clip in world space.
                    // In Rive, clip paths are emitted in artboard space (transform applied directly).
                    // Undo the local transform so child shapes apply their own world transforms cleanly!
                    let mut inv = nux_kernels::math::mat2d::Mat2D::default();
                    if world.invert(&mut inv) {
                        renderer.transform(RenderMat2D(*inv.values()));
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
                        || flags.intersects(NodeFlags::HIDDEN_IN_PLACE)
                    {
                        continue;
                    }
                    let opacity = transforms.render_opacity(node);
                    if opacity <= 0.0 {
                        continue;
                    }
                    let paint_count = shapes.shape(shape_id).map_or(0, |s| s.paints.len());
                    if paint_count == 0 {
                        continue;
                    }
                    let world = transforms.world(node);

                    // Sync render_opacity on each visible paint before borrowing render_path.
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
                        continue;
                    };
                    let Some(render_path) = shape.render_path.as_deref() else {
                        continue;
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
                        renderer.save();
                        renderer.transform(RenderMat2D(*world.values()));
                        renderer.draw_path(render_path, render_paint);
                        renderer.restore();
                        drew_any = true;
                    }
                    if drew_any {
                        stats.shapes_drawn = stats.shapes_drawn.saturating_add(1);
                    }
                }
                DrawOp::ChildCtx(child_ctx) => {
                    self.draw_ctx(
                        child_ctx, tree, transforms, layout, shapes, renderer, factory, stats,
                    );
                }
            }
        }
    }
}

impl Default for DrawOrder {
    fn default() -> Self {
        Self::new()
    }
}

fn collect_subtree_ops(
    tree: &TreeTable,
    parent: NodeIdx,
    current_ctx: StackingCtxId,
    out: &mut Vec<DrawOp>,
) {
    let mut child = tree.first_child(parent);
    while child.is_some() {
        let flags = tree.flags(child);
        if !flags.intersects(NodeFlags::ASLEEP) && !flags.intersects(NodeFlags::COLLAPSED) {
            let child_ctx = tree.stacking_ctx(child);
            if flags.contains(NodeFlags::IS_STACKING_CTX) && child_ctx != current_ctx {
                out.push(DrawOp::ChildCtx(child_ctx));
            } else {
                let kind = tree.kind(child);
                let pushed_clip = kind == NodeKind::Box && flags.contains(NodeFlags::CLIPS);
                if pushed_clip {
                    out.push(DrawOp::PushClipBox {
                        node: child,
                        box_id: BoxId(tree.payload(child)),
                    });
                }
                if kind == NodeKind::Shape {
                    out.push(DrawOp::Shape {
                        node: child,
                        shape_id: ShapeId(tree.payload(child)),
                    });
                }
                // Recurse into containers (boxes, nodes, shapes don't need recursion for draw ops
                // except nested shapes/nodes under boxes/nodes).
                if !matches!(
                    kind,
                    NodeKind::CssStyle
                        | NodeKind::LayoutStyle
                        | NodeKind::Path
                        | NodeKind::Paint
                        | NodeKind::PaintColor
                ) {
                    collect_subtree_ops(tree, child, current_ctx, out);
                }
                if pushed_clip {
                    out.push(DrawOp::PopClip);
                }
            }
        }
        child = tree.next_sibling(child);
    }
}
