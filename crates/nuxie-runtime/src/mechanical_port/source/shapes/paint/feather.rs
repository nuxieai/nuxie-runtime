use std::{cell::RefCell, rc::Rc};

use crate::mechanical_port::source::{
    component::{ComponentDirt, has_dirt},
    core_context::{CoreContext, StatusCode},
    generated::shapes::paint::{feather_base::FeatherBase, fill_base::FillBase},
    math::{mat2d::Mat2D, path_types::PathDirection, vec2d::Vec2D},
    shapes::paint::shape_paint_path::ShapePaintPath,
    transform_space::TransformSpace,
};
impl std::ops::Deref for Feather {
    type Target = FeatherBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for Feather {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl Feather {
    pub const TYPE_KEY: u16 = FeatherBase::TYPE_KEY;
}

/// A Feather's space, offsets and inner flag (FeatherBase's storage), shared
/// with the ShapePaint it feathers so drawing reads them without a loan.
pub(crate) struct FeatherCells {
    space_value: std::cell::Cell<u32>,
    offset_x: std::cell::Cell<f32>,
    offset_y: std::cell::Cell<f32>,
    inner: std::cell::Cell<bool>,
    // Feather::isInner's second condition, recorded when the feather joins
    // its paint: that paint is a Fill.
    paint_is_fill: std::cell::Cell<bool>,
}

impl Default for FeatherCells {
    fn default() -> Self {
        Self {
            space_value: std::cell::Cell::new(0),
            offset_x: std::cell::Cell::new(0.0),
            offset_y: std::cell::Cell::new(0.0),
            inner: std::cell::Cell::new(false),
            paint_is_fill: std::cell::Cell::new(false),
        }
    }
}

impl FeatherCells {
    #[inline]
    pub(crate) fn space_value(&self) -> u32 {
        self.space_value.get()
    }
    pub(crate) fn set_space_value(&self, value: u32) {
        self.space_value.set(value);
    }
    #[inline]
    pub(crate) fn offset_x(&self) -> f32 {
        self.offset_x.get()
    }
    pub(crate) fn set_offset_x(&self, value: f32) {
        self.offset_x.set(value);
    }
    #[inline]
    pub(crate) fn offset_y(&self) -> f32 {
        self.offset_y.get()
    }
    pub(crate) fn set_offset_y(&self, value: f32) {
        self.offset_y.set(value);
    }
    #[inline]
    pub(crate) fn inner(&self) -> bool {
        self.inner.get()
    }
    pub(crate) fn set_inner(&self, value: bool) {
        self.inner.set(value);
    }
    pub(crate) fn set_paint_is_fill(&self, value: bool) {
        self.paint_is_fill.set(value);
    }
    /// Feather::isInner for the feather of the paint these cells joined.
    #[inline]
    pub(crate) fn is_inner(&self) -> bool {
        self.inner.get() && self.paint_is_fill.get()
    }
    #[inline]
    pub(crate) fn space_is_world(&self) -> bool {
        TransformSpace::from(self.space_value.get()) == TransformSpace::World
    }
    #[inline]
    pub(crate) fn has_offset(&self) -> bool {
        self.offset_x.get() != 0.0 || self.offset_y.get() != 0.0
    }
}

pub struct Feather {
    pub base: FeatherBase,
    inner_path: Rc<RefCell<ShapePaintPath>>,
    effect_path_dirty: bool,
    #[cfg(test)]
    pub render_count: i32,
}

impl Default for Feather {
    fn default() -> Self {
        Self {
            base: FeatherBase::default(),
            inner_path: Rc::new(RefCell::new(ShapePaintPath::new(true))),
            effect_path_dirty: true,
            #[cfg(test)]
            render_count: 0,
        }
    }
}

impl Feather {
    pub fn validate(&mut self, context: &mut dyn CoreContext) -> bool {
        if !self.base.validate(context) {
            return false;
        }
        context
            .resolve(self.base.parent_id())
            .is_some_and(|object| {
                object
                    .with(|object| object.as_shape_paint().is_some())
                    .unwrap_or(false)
            })
    }
    pub fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_dirty(context);
        let (Some(this), Some(parent)) = (self.base.handle(), self.base.parent_handle()) else {
            return StatusCode::MissingObject;
        };
        let cells = Rc::clone(self.base.cells());
        let installed = parent
            .with_mut(|parent| {
                parent
                    .as_shape_paint_mut()
                    .map(|paint| paint.set_feather_with_cells(this, cells))
            })
            .is_some();
        if !installed {
            return StatusCode::InvalidObject;
        }
        code
    }
    pub fn space(&self) -> TransformSpace {
        TransformSpace::from(self.base.space_value())
    }
    pub fn is_inner(&self) -> bool {
        self.base.inner()
            && self
                .base
                .parent_handle()
                .is_some_and(|parent| parent.is_type_of(FillBase::TYPE_KEY))
    }
    pub fn update(&mut self, value: ComponentDirt) {
        if has_dirt(value, ComponentDirt::PAINT) {
            if let Some(parent) = self.base.parent_handle() {
                let strength = self.base.strength();
                parent.with_mut(|parent| {
                    if let Some(paint) = parent.as_shape_paint_mut() {
                        paint.with_render_paint_mut(|paint| paint.feather(strength));
                    }
                });
            }
        }
        if has_dirt(value, ComponentDirt::WORLD_TRANSFORM | ComponentDirt::PATH) && self.is_inner()
        {
            let paint = self.base.parent_handle().expect("Feather parent paint");
            let (container, kind) = paint
                .with(|paint| {
                    (
                        paint.component_parent_handle(),
                        paint
                            .as_shape_paint_behavior()
                            .expect("Feather ShapePaint parent")
                            .pick_path_kind(),
                    )
                })
                .expect("live Feather paint");
            if let Some(container) = container {
                let offset_in_artboard = self.space() == TransformSpace::World;
                let result = container
                    .with_mut(|container| {
                        let Some(transform) = container.shape_paint_world_transform() else {
                            return None;
                        };
                        Some(container.with_shape_paint_path_mut(kind, &mut |path| {
                            self.rebuild_inner_path(path, &transform, offset_in_artboard);
                        }))
                    })
                    .flatten();
                match result {
                    Some(true) => self.effect_path_dirty = true,
                    Some(false) => return,
                    None => {}
                }
            }
            #[cfg(test)]
            {
                self.render_count += 1;
            }
        }
    }
    pub fn rebuild_inner_path(
        &mut self,
        path: &ShapePaintPath,
        shape_transform: &Mat2D,
        offset_in_artboard: bool,
    ) {
        self.effect_path_dirty = false;
        // Upstream pads by strength * 1.5 (src/shapes/paint/feather.cpp:91)
        // through AABB::inset, whose assert that the rect does not flip is
        // compiled out of its release build. A negative strength that flips
        // an axis builds the same flipped rect here, where `Aabb::inset`'s
        // assert is always on, so a file draws what upstream release draws.
        let raw = path.raw_path().bounds();
        let pad = self.base.strength() * 1.5;
        let bounds = crate::mechanical_port::source::math::aabb::Aabb::new(
            raw.min_x - pad,
            raw.min_y - pad,
            raw.max_x + pad,
            raw.max_y + pad,
        );
        let mut offset = Vec2D::new(self.base.offset_x(), self.base.offset_y());
        if offset_in_artboard {
            offset = Vec2D::transform_dir(offset, &shape_transform.invert_or_identity());
        }
        let mut inner_path = self.inner_path.borrow_mut();
        inner_path.rewind();
        inner_path.add_rect(bounds, PathDirection::Clockwise);
        let transform = Mat2D::from_translation(offset);
        inner_path.add_path_backwards(path.raw_path(), Some(&transform));
    }
    pub fn build_dependencies(&mut self) {
        let (Some(this), Some(paint)) = (self.base.handle(), self.base.parent_handle()) else {
            return;
        };
        let container = paint
            .with(|paint| paint.component_parent_handle())
            .flatten();
        if let Some(container) = container {
            container.with_mut(|container| {
                if let Some(shape) = container.as_shape_mut() {
                    shape.path_composer_mut().add_dependent(this);
                } else if let Some(component) = container.as_component_mut() {
                    component.add_dependent(this);
                }
            });
        }
    }
    pub fn strength_changed(&mut self) {
        let inner = self.base.inner();
        self.base.add_dirt(
            if inner {
                ComponentDirt::PAINT | ComponentDirt::WORLD_TRANSFORM
            } else {
                ComponentDirt::PAINT
            },
            false,
        );
        self.css_shadow_changed();
    }
    /// Our layer: a CSS box shapes a shadow's paths from its feather's
    /// strength, offset and inner flag (docs/CSS_LAYOUT.md, 4.2).
    pub(crate) fn css_shadow_changed(&self) {
        if self
            .base
            .children()
            .iter()
            .any(|child| child.is_type_of(crate::css_layout::keys::BOX_SHADOW))
        {
            crate::css_layout::record::css_paint_changed(self.base.parent_handle());
        }
    }
    pub fn offset_x_changed(&mut self) {
        self.strength_changed();
    }
    pub fn offset_y_changed(&mut self) {
        self.strength_changed();
    }
    // The inner path is built only while inner; switching must rebuild an
    // empty path or one made stale by changes while outer.
    pub fn inner_changed(&mut self) {
        self.base
            .add_dirt(ComponentDirt::PAINT | ComponentDirt::WORLD_TRANSFORM, false);
    }
    pub fn inner_path(&self) -> Rc<RefCell<ShapePaintPath>> {
        self.inner_path.clone()
    }
    pub fn effect_path_dirty(&self) -> bool {
        self.effect_path_dirty
    }
    pub fn mark_effect_path_dirty(&mut self) {
        self.effect_path_dirty = true;
    }
}

#[cfg(test)]
#[path = "feather_tests.rs"]
mod tests;
