//! Per-stacking-context paint order (`DrawOrder`) and direct renderer emission.
//!
//! Single source of truth — zero `draw_replay` cache, zero `CoreHandle`, zero
//! `Rc`/`RefCell`, zero full-scene rebuilds when only one stacking context
//! changed.

use nux_kernels::math::mat2d::Mat2D;
use nuxie_render_api::{
    BlendMode, Factory, Mat2D as RenderMat2D, RenderPaint, RenderPaintStyle, Renderer,
};

use crate::id::{BoxId, ImageId, NodeIdx, ShapeId, StackingCtxId, TextId};
use crate::input::InputTable;
use crate::layout::LayoutTable;
use crate::media::MediaTable;
use crate::shape::{ShapeTable, color_modulate_opacity};
use crate::text::TextTable;
use crate::transform::TransformTable;
use crate::tree::{NodeFlags, NodeKind, TreeTable};

/// Compact draw operation stored inside a [`StackingCtx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawOp {
    /// Draw a CSS box's own background/border paints with its rounded border-box path.
    BoxPaint { node: NodeIdx, box_id: BoxId },
    /// Push a clip for a clipping `LayoutComponent` box (supports CSS elliptical radii).
    PushClipBox { node: NodeIdx, box_id: BoxId },
    /// Pop the matching clip pushed by `PushClipBox`.
    PopClip,
    /// Draw a vector shape (`ShapeId` + owning `NodeIdx`).
    Shape { node: NodeIdx, shape_id: ShapeId },
    /// Draw a shaped rich text node (`TextId` + owning `NodeIdx`).
    Text { node: NodeIdx, text_id: TextId },
    /// Draw a bitmap/GPU image (`ImageId` + owning `NodeIdx`).
    Image { node: NodeIdx, image_id: ImageId },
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
    pub boxes_drawn: usize,
    pub shapes_drawn: usize,
    pub texts_drawn: usize,
    pub images_drawn: usize,
    pub clips_pushed: usize,
}

/// Incremental per-stacking-context paint order table.
pub struct DrawOrder {
    ctxs: Vec<StackingCtx>,
    dirty_ctxs: Vec<StackingCtxId>,
    pressed_overlay_paint: Option<Box<dyn RenderPaint>>,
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
            pressed_overlay_paint: None,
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
    pub fn rebuild_dirty(&mut self, tree: &TreeTable, layout: &LayoutTable) -> usize {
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
            collect_subtree_ops(tree, layout, owner, ctx_id, &mut items);
            if let Some(ctx) = self.ctxs.get_mut(ci) {
                ctx.items = items;
            }
            rebuilt = rebuilt.saturating_add(1);
        }
        self.dirty_ctxs.clear();
        rebuilt
    }

    /// Rebuild dirty contexts and emit draw calls directly into `renderer`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &mut LayoutTable,
        shapes: &mut ShapeTable,
        texts: &TextTable,
        media: &MediaTable,
        input: &InputTable,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
    ) -> DrawStats {
        let ctxs_rebuilt = self.rebuild_dirty(tree, layout);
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
            input,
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
        layout: &mut LayoutTable,
        shapes: &mut ShapeTable,
        texts: &TextTable,
        media: &MediaTable,
        input: &InputTable,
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
                DrawOp::BoxPaint { node, box_id } => {
                    let flags = tree.flags(node);
                    if flags.intersects(NodeFlags::ASLEEP)
                        || flags.intersects(NodeFlags::COLLAPSED)
                        || flags.intersects(NodeFlags::HIDDEN_IN_PLACE)
                    {
                        continue;
                    }
                    let pressed = input.pressed_node() == Some(node);
                    let press_opacity = if pressed {
                        layout.press_opacity(box_id).unwrap_or(1.0)
                    } else {
                        1.0
                    };
                    let opacity = transforms.render_opacity(node) * press_opacity;
                    if opacity <= 0.0 {
                        continue;
                    }
                    let press_bg = if pressed {
                        layout.press_bg_color(box_id)
                    } else {
                        None
                    };
                    let paint_count = layout.box_paints(box_id).len();
                    if paint_count == 0 && press_bg.is_none() {
                        continue;
                    }
                    for pi in 0..paint_count {
                        if let Some(&paint_id) = layout.box_paints(box_id).get(pi)
                            && shapes.paint(paint_id).is_some_and(|p| p.visible)
                        {
                            shapes.ensure_paint_opacity(paint_id, opacity, factory);
                        }
                    }
                    let mut world = transforms.world(node);
                    if pressed
                        && let Some(ps) = layout.press_scale(box_id)
                        && (ps - 1.0).abs() > 1e-6
                    {
                        let rect = layout.solved_rect(box_id);
                        let cx = rect.width * 0.5;
                        let cy = rect.height * 0.5;
                        let scale_about_center =
                            Mat2D::new(ps, 0.0, 0.0, ps, cx * (1.0 - ps), cy * (1.0 - ps));
                        world = world * scale_about_center;
                    }
                    layout.ensure_box_render_path(box_id, factory);
                    let Some(render_path) = layout.box_render_path(box_id) else {
                        continue;
                    };
                    let mut drew_any = false;
                    for &paint_id in layout.box_paints(box_id) {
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
                    if let Some(bg_color) = press_bg {
                        let overlay = self
                            .pressed_overlay_paint
                            .get_or_insert_with(|| factory.make_render_paint());
                        overlay.style(RenderPaintStyle::Fill);
                        overlay.color(color_modulate_opacity(bg_color, opacity));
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
                    layout.ensure_box_render_path(box_id, factory);
                    if let Some(clip_rp) = layout.box_render_path(box_id) {
                        renderer.transform(RenderMat2D(*world.values()));
                        renderer.clip_path(clip_rp);
                        let mut inv = nux_kernels::math::mat2d::Mat2D::default();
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
                DrawOp::Text { node, text_id } => {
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
                    let Some(text) = texts.text(text_id) else {
                        continue;
                    };
                    if text.render_styles.is_empty() {
                        continue;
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
                        for &paint_id in paints {
                            if shapes.paint(paint_id).is_some_and(|p| p.visible) {
                                shapes.ensure_paint_opacity(paint_id, opacity, factory);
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
                DrawOp::Image { node, image_id } => {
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
                    let Some(entry) = media.image(image_id) else {
                        continue;
                    };
                    let world = transforms.world(node);
                    let Some((render_image, xform)) = media.draw_transform(image_id, world) else {
                        continue;
                    };
                    renderer.save();
                    renderer.transform(RenderMat2D(*xform.values()));
                    renderer.draw_image(
                        Some(render_image),
                        entry.sampler,
                        entry.blend_mode,
                        opacity,
                    );
                    renderer.restore();
                    stats.images_drawn = stats.images_drawn.saturating_add(1);
                }
                DrawOp::ChildCtx(child_ctx) => {
                    self.draw_ctx(
                        child_ctx, tree, transforms, layout, shapes, texts, media, input, renderer,
                        factory, stats,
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
    layout: &LayoutTable,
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
                let pushed_clip = kind == NodeKind::Box
                    && (flags.contains(NodeFlags::CLIPS)
                        || layout.box_clips_overflow(BoxId(tree.payload(child))));
                if kind == NodeKind::Box {
                    let box_id = BoxId(tree.payload(child));
                    if !layout.box_paints(box_id).is_empty()
                        || layout.press_bg_color(box_id).is_some()
                    {
                        out.push(DrawOp::BoxPaint {
                            node: child,
                            box_id,
                        });
                    }
                }
                if pushed_clip {
                    out.push(DrawOp::PushClipBox {
                        node: child,
                        box_id: BoxId(tree.payload(child)),
                    });
                }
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
                    NodeKind::Image => {
                        out.push(DrawOp::Image {
                            node: child,
                            image_id: ImageId(tree.payload(child)),
                        });
                    }
                    _ => {}
                }
                // Skip leaf/metadata subtrees whose children don't emit independent draw ops.
                if !matches!(
                    kind,
                    NodeKind::CssStyle
                        | NodeKind::LayoutStyle
                        | NodeKind::Path
                        | NodeKind::Paint
                        | NodeKind::PaintColor
                        | NodeKind::Text
                        | NodeKind::TextStyle
                        | NodeKind::TextRun
                        | NodeKind::TextStyleAxis
                        | NodeKind::TextStyleFeature
                        | NodeKind::Image
                        | NodeKind::ScrollConstraint
                        | NodeKind::DraggableConstraint
                        | NodeKind::SemanticData
                        | NodeKind::Skin
                        | NodeKind::Tendon
                        | NodeKind::Weight
                        | NodeKind::Constraint
                        | NodeKind::PathVertex
                ) {
                    collect_subtree_ops(tree, layout, child, current_ctx, out);
                }
                if pushed_clip {
                    out.push(DrawOp::PopClip);
                }
            }
        }
        child = tree.next_sibling(child);
    }
}
