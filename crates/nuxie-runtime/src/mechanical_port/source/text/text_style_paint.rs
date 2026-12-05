use super::text_style_geometry::{Opacity, TextStyleGeometry};
use crate::mechanical_port::source::{
    core::CoreHandle,
    generated::text::text_style_paint_base::TextStylePaintBase,
    math::{aabb::Aabb, mat2d::Mat2D, raw_path::RawPath, vec2d::Vec2D},
    shapes::{
        paint::{
            color::ColorInt, effects_container::EffectsContainer, feather::Feather, fill::Fill,
            shape_paint::ShapePaintBehavior, shape_paint_path::ShapePaintPath,
            solid_color::SolidColor, stroke::Stroke, stroke_cap::StrokeCap,
            stroke_join::StrokeJoin,
        },
        shape_paint_container::ShapePaintContainer,
    },
    transform_space::TransformSpace,
};
use nuxie_render_api::Renderer;
pub struct TextStylePaint {
    pub base: TextStylePaintBase,
    pub paints: ShapePaintContainer,
    geometry: TextStyleGeometry,
    is_shared: bool,
    background: Option<CoreHandle>,
    /// Nuxie addition: the style's `TextStyleDecoration`, when it has one.
    decoration: Option<CoreHandle>,
    css_text: Option<CoreHandle>,
}
impl TextStylePaint {
    pub fn new() -> Self {
        Self {
            base: TextStylePaintBase::default(),
            paints: ShapePaintContainer::default(),
            geometry: TextStyleGeometry::default(),
            is_shared: false,
            background: None,
            decoration: None,
            css_text: None,
        }
    }
    pub fn rewind_path(&mut self) {
        self.geometry.rewind();
    }
    pub fn is_shared(&self) -> bool {
        self.is_shared
    }
    pub fn set_shared(&mut self, value: bool) {
        self.is_shared = value;
    }
    pub fn background(&self) -> Option<CoreHandle> {
        self.background.clone()
    }
    pub fn set_background(&mut self, background: CoreHandle) {
        self.background = Some(background);
    }
    pub fn decoration(&self) -> Option<CoreHandle> {
        self.decoration.clone()
    }
    pub fn set_decoration(&mut self, decoration: CoreHandle) {
        self.decoration = Some(decoration);
    }
    pub fn css_text(&self) -> Option<CoreHandle> {
        self.css_text.clone()
    }
    pub fn set_css_text(&mut self, record: CoreHandle) {
        self.css_text = Some(record);
    }
    pub fn add_path(&mut self, raw: &RawPath, opacity: f32, transform: Option<&Mat2D>) -> bool {
        self.geometry.add_path(raw, opacity, transform)
    }

    /// Expand `accumulated` by the exact world-space ink drawn by this style's
    /// owned geometry under `world`. Sets `*trustworthy = false` when any
    /// drawing paint uses path effects or has non-finite geometry.
    pub(super) fn world_bounds(
        &self,
        world: &Mat2D,
        accumulated: &mut Aabb,
        trustworthy: &mut bool,
    ) {
        self.geometry_world_bounds(&self.geometry, world, accumulated, trustworthy);
    }

    /// Expand `accumulated` by the exact world-space ink drawn by `geometry`
    /// with this style's paints under `world`.
    pub(super) fn geometry_world_bounds(
        &self,
        geometry: &TextStyleGeometry,
        world: &Mat2D,
        accumulated: &mut Aabb,
        trustworthy: &mut bool,
    ) {
        add_paint_bounds(
            &self.paints,
            geometry.path.raw_path(),
            world,
            accumulated,
            trustworthy,
        );
    }
    pub fn draw(
        &mut self,
        renderer: &mut dyn Renderer,
        world: &Mat2D,
        blend: nuxie_render_api::BlendMode,
        additive_amount: u8,
    ) {
        let mut geometry = std::mem::take(&mut self.geometry);
        self.draw_geometry(renderer, world, &mut geometry, 1.0, blend, additive_amount);
        self.geometry = geometry;
    }
    pub fn draw_geometry(
        &mut self,
        renderer: &mut dyn Renderer,
        world: &Mat2D,
        geometry: &mut TextStyleGeometry,
        opacity_modifier: f32,
        blend: nuxie_render_api::BlendMode,
        additive_amount: u8,
    ) {
        let owned = opacity_modifier == 1.0;
        let text_parent = self.base.parent_handle().is_some_and(|parent| {
            parent.is_type_of(crate::source::generated::text::text_base::TextBase::TYPE_KEY)
        });
        let base = &self.base;
        // Resolve the actual parent field at the source read site. The draw
        // argument is a distinct matrix and may not be used as a fallback.
        let container_transform = || {
            Self::parent_world_transform(
                &base.parent_handle().expect("TextStylePaint parent is Text"),
            )
        };
        // Every opacity drawn at full: no pooled paint needs the paint's own
        // applyTo, so a plain paint can draw from its cells.
        let only_full_opacity = owned && geometry.opacity_paths.all_opaque();
        // The paint list can't change while this style is borrowed.
        let paints = self.paints.cells().paints();
        for paint in paints.iter() {
            if only_full_opacity
                && paint.cells.is_plain()
                && paint.handle.is_occupied_settled()
                && let Some(mutator_visible) = paint.cells.settled_mutator_is_visible()
            {
                // ShapePaint::shouldDraw.
                if !(paint.cells.is_visible() && mutator_visible) {
                    continue;
                }
                if text_parent {
                    paint.cells.apply_blend_mode(blend, additive_amount);
                }
                if let Some(path) = geometry
                    .opacity_paths
                    .get_mut(Opacity(1.0))
                    .filter(|_| owned)
                {
                    let handle = &paint.handle;
                    // The glyph path's own fill rule: no paint fill rule.
                    paint
                        .cells
                        .draw_plain(renderer, path, *world, true, None, &|| {
                            // The factory the paint's own draw would read.
                            handle
                                .with(|object| {
                                    object
                                        .as_component()
                                        .and_then(|component| {
                                            component.with_artboard(|artboard| artboard.factory())
                                        })
                                        .flatten()
                                })
                                .flatten()
                                .expect("a drawing ShapePaint has its imported Artboard factory")
                        });
                }
                // The pool grows as the paint's own draw grows it.
                if geometry.paint_pool.len() < geometry.opacity_paths.len() {
                    let factory = self
                        .base
                        .with_artboard(|artboard| artboard.factory())
                        .flatten()
                        .expect("TextStylePaint requires its imported renderer factory");
                    while geometry.paint_pool.len() < geometry.opacity_paths.len() {
                        geometry
                            .paint_pool
                            .push(factory.with_factory_mut(|factory| factory.make_render_paint()));
                    }
                }
                continue;
            }
            let handle = &paint.handle;
            handle.with_mut(|object| {
                let Some(paint) = object.as_shape_paint_behavior_mut() else {
                    return;
                };
                if !paint.should_draw() {
                    return;
                }
                let fill_rule = paint.fill_rule();
                if owned && text_parent {
                    paint.shape_paint_mut().blend_mode(blend, additive_amount);
                }
                let draw_pooled = |paint: &mut dyn ShapePaintBehavior,
                                   renderer: &mut dyn Renderer,
                                   path: &mut ShapePaintPath,
                                   pooled: &mut dyn nuxie_render_api::RenderPaint,
                                   opacity: f32| {
                    paint.apply_to(pooled, opacity * opacity_modifier);
                    let strength = paint
                        .shape_paint()
                        .feather()
                        .and_then(|feather| {
                            feather.with_downcast::<Feather, _>(|feather| feather.base.strength())
                        })
                        .unwrap_or(0.0);
                    pooled.feather(strength);
                    if !owned {
                        let shape = paint.shape_paint();
                        let mode = if shape.inherits_blend_mode() {
                            nuxie_render_api::BlendMode::SrcOver
                        } else {
                            shape.authored_blend_mode()
                        };
                        pooled.blend_mode(mode);
                        pooled.additiveness(
                            crate::source::shapes::paint::blend_mode::additiveness_for(
                                mode,
                                shape.base.additive_amount(),
                            ),
                        );
                    }
                    paint.shape_paint_mut().draw_with_active_container(
                        renderer,
                        path,
                        *world,
                        true,
                        Some(pooled),
                        true,
                        fill_rule,
                        &container_transform,
                        None,
                    );
                };
                let provider = *paint.shape_paint().path_provider();
                if paint
                    .shape_paint_mut()
                    .last_effect_path(&provider)
                    .is_some()
                {
                    let Some(opacity) = geometry.opacity_paths.highest_opacity() else {
                        return;
                    };
                    if owned && opacity == 1.0 {
                        paint.shape_paint_mut().draw_with_active_container(
                            renderer,
                            &mut geometry.path,
                            *world,
                            true,
                            None,
                            true,
                            fill_rule,
                            &container_transform,
                            None,
                        );
                    } else {
                        let factory = self
                            .base
                            .with_artboard(|artboard| artboard.factory())
                            .flatten()
                            .expect("TextStylePaint requires its imported renderer factory");
                        geometry.reserve_paints(&factory);
                        draw_pooled(
                            paint,
                            renderer,
                            &mut geometry.path,
                            geometry.paint_pool[0].as_mut(),
                            opacity,
                        );
                    }
                    return;
                }
                if let Some(path) = geometry
                    .opacity_paths
                    .get_mut(Opacity(1.0))
                    .filter(|_| owned)
                {
                    paint.shape_paint_mut().draw_with_active_container(
                        renderer,
                        path,
                        *world,
                        true,
                        None,
                        true,
                        fill_rule,
                        &container_transform,
                        None,
                    );
                }
                if geometry.paint_pool.len() < geometry.opacity_paths.len() {
                    let factory = self
                        .base
                        .with_artboard(|artboard| artboard.factory())
                        .flatten()
                        .expect("TextStylePaint requires its imported renderer factory");
                    while geometry.paint_pool.len() < geometry.opacity_paths.len() {
                        geometry
                            .paint_pool
                            .push(factory.with_factory_mut(|factory| factory.make_render_paint()));
                    }
                }
                let mut index = 0;
                for (opacity, path) in geometry.opacity_paths.iter_mut() {
                    if owned && opacity.0 == 1.0 {
                        continue;
                    }
                    let pooled = geometry.paint_pool[index].as_mut();
                    index += 1;
                    draw_pooled(paint, renderer, path, pooled, opacity.0);
                }
            });
        }
    }
    pub fn foreground_color(&self) -> ColorInt {
        for paint in self.paints.shape_paints() {
            let color = paint
                .with_downcast::<Fill, _>(|fill| {
                    fill.base.paint().and_then(|mutator| {
                        mutator
                            .with_downcast::<SolidColor, _>(|color| color.base.color_value() as u32)
                    })
                })
                .flatten();
            if let Some(color) = color {
                return color;
            }
        }
        0xff000000
    }
    pub fn shape_world_transform(&self) -> Mat2D {
        Self::parent_world_transform(
            &self
                .base
                .parent_handle()
                .expect("TextStylePaint parent is Text"),
        )
    }
    pub(super) fn parent_world_transform(parent: &CoreHandle) -> Mat2D {
        if parent.is_type_of(crate::source::generated::text::text_base::TextBase::TYPE_KEY) {
            parent
                .text_shape_world_transform()
                .expect("TextStylePaint Text transform")
        } else {
            parent
                .with_downcast::<crate::source::artboard::Artboard, _>(
                    crate::source::artboard::Artboard::shape_world_transform,
                )
                .expect("global TextStylePaint parent Artboard")
        }
    }
    pub fn path_builder(&self) -> CoreHandle {
        self.base.parent_handle().expect("TextStylePaint parent")
    }
    pub fn local_path(&mut self) -> &mut ShapePaintPath {
        &mut self.geometry.path
    }
    pub fn local_clockwise_path(&mut self) -> &mut ShapePaintPath {
        &mut self.geometry.path
    }
    pub fn clone_value(&self) -> Box<Self> {
        Box::new(Self {
            base: TextStylePaintBase {
                base: *self.base.base.clone_value(),
            },
            ..Self::default()
        })
    }
}

impl Default for TextStylePaint {
    fn default() -> Self {
        Self::new()
    }
}
impl std::ops::Deref for TextStylePaint {
    type Target = TextStylePaintBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl std::ops::DerefMut for TextStylePaint {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

/// Expand `accumulated` by the exact world-space ink drawn when `raw` (a local
/// path transformed by `world`) is painted by every drawing paint in `paints`.
/// Sets `*trustworthy = false` when a drawing paint uses path effects or has
/// non-finite geometry.
pub(super) fn add_paint_bounds(
    paints: &ShapePaintContainer,
    raw: &RawPath,
    world: &Mat2D,
    accumulated: &mut Aabb,
    trustworthy: &mut bool,
) {
    if raw.empty() {
        return;
    }
    let base = raw.precise_bounds_with_transform(*world);
    if base.min_x > base.max_x || base.min_y > base.max_y {
        return;
    }
    let world_scale = world.find_max_scale();
    if !base.min_x.is_finite()
        || !base.min_y.is_finite()
        || !base.max_x.is_finite()
        || !base.max_y.is_finite()
        || !world_scale.is_finite()
    {
        *trustworthy = false;
        return;
    }
    for handle in paints.shape_paints() {
        let _ = handle.with(|object| {
            let Some(behavior) = object.as_shape_paint_behavior() else {
                return;
            };
            if !behavior.should_draw() {
                return;
            }
            let shape_paint = behavior.shape_paint();
            if shape_paint.effects_container.has_effects() {
                *trustworthy = false;
            }
            let stroke = object
                .as_registry_any()
                .downcast_ref::<Stroke>()
                .map(|stroke| nuxie_render_api::StrokeParams {
                    thickness: stroke.base.thickness(),
                    join: StrokeJoin::from(u32::from(stroke.base.join())).into(),
                    cap: StrokeCap::from(u32::from(stroke.base.cap())).into(),
                    position: stroke.stroke_position(),
                });
            let mut feather_strength = 0.0f32;
            let mut shift = Vec2D::new(0.0, 0.0);
            let mut is_inner_feather = false;
            let mut non_finite_feather = false;
            if let Some(feather) = shape_paint.feather() {
                // Skip retired feathers as ShapePaint::draw_with_context does
                // via live_feather(), and ask Feather::is_inner() (flag and
                // Fill parent) rather than the raw inner flag.
                feather.with_downcast::<Feather, _>(|f| {
                    if f.is_inner() {
                        is_inner_feather = true;
                    } else {
                        let raw_strength = f.base.strength();
                        if !raw_strength.is_finite() {
                            non_finite_feather = true;
                            return;
                        }
                        feather_strength = raw_strength.max(0.0);
                        let offset = Vec2D::new(f.base.offset_x(), f.base.offset_y());
                        shift = if f.space() == TransformSpace::World {
                            offset
                        } else {
                            Vec2D::transform_dir(offset, world)
                        };
                    }
                });
            }
            if non_finite_feather {
                *trustworthy = false;
                return;
            }
            // Inner feather clips to shape_paint_path itself (shape_paint.rs:676),
            // so neither feather radius nor stroke outset escapes `base`.
            // Text and background paths are always local (`is_local == true`),
            // so `world` always scales stroke thickness and outer feather radius.
            let world_outset = if is_inner_feather {
                0.0
            } else {
                nuxie_render_api::paint_outset::paint_bounds_outset(
                    stroke.as_ref(),
                    feather_strength,
                ) * world_scale
            };
            if !world_outset.is_finite() || !shift.x.is_finite() || !shift.y.is_finite() {
                *trustworthy = false;
                return;
            }
            let drawn = base
                .offset(shift.x, shift.y)
                .outset(world_outset, world_outset);
            if !drawn.is_empty_or_nan() {
                accumulated.expand(drawn);
            }
        });
    }
}
