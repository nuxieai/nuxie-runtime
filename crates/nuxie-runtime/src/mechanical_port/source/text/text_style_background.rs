//! Translation of text_style_background.hpp/.cpp at upstream d6107a91.

use crate::mechanical_port::source::{
    component::ComponentOccurrenceHandle,
    component_dirt::ComponentDirt,
    core::CoreHandle,
    core_context::CoreContext,
    generated::text::text_style_background_base::{
        TextStyleBackgroundBase, TextStyleBackgroundBaseCallbacks,
    },
    math::{aabb::Aabb, mat2d::Mat2D},
    shapes::{paint::shape_paint_path::ShapePaintPath, shape_paint_container::ShapePaintContainer},
    status_code::StatusCode,
    text::{text_selection_path::TextSelectionPath, text_style_paint::TextStylePaint},
};
use nuxie_render_api::{BlendMode, FillRule, Renderer};

pub struct TextStyleBackground {
    pub base: TextStyleBackgroundBase,
    pub paints: ShapePaintContainer,
    rects: Vec<Aabb>,
    path: TextSelectionPath,
}

impl Default for TextStyleBackground {
    fn default() -> Self {
        Self {
            base: TextStyleBackgroundBase::default(),
            paints: ShapePaintContainer::default(),
            rects: Vec::new(),
            // Outer contours are clockwise and holes counter-clockwise. Only
            // clockwise fills are feathered by the renderer.
            path: TextSelectionPath::new(true, FillRule::Clockwise),
        }
    }
}

impl TextStyleBackground {
    pub const TYPE_KEY: u16 = TextStyleBackgroundBase::TYPE_KEY;

    pub fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_dirty(context);
        if code == StatusCode::Ok {
            let (Some(parent), Some(this)) = (self.base.parent_handle(), self.base.handle()) else {
                return StatusCode::InvalidObject;
            };
            if parent
                .with_downcast_mut::<TextStylePaint, _>(|style| style.set_background(this))
                .is_none()
            {
                return StatusCode::InvalidObject;
            }
        }
        code
    }

    fn style(&self) -> CoreHandle {
        self.base
            .parent_handle()
            .expect("TextStyleBackground parent")
    }

    pub fn reset_path(&mut self) {
        self.rects.clear();
        self.path.path.rewind();
    }

    pub fn add_rect(&mut self, rect: Aabb) {
        self.rects.push(rect);
    }

    pub fn update_path(&mut self) {
        self.path.update(&self.rects, self.base.corner_radius());
        // Text has rebuilt our path. Feathers sort after us and must derive
        // their geometry again from this updated path.
        for paint in self.paints.shape_paints() {
            let feather = paint
                .with(|object| {
                    object
                        .as_shape_paint_behavior()
                        .and_then(|paint| paint.shape_paint().feather())
                })
                .flatten();
            if let Some(feather) = feather {
                ComponentOccurrenceHandle::Authored(feather).add_dirt(ComponentDirt::PATH, false);
            }
        }
    }

    pub fn build_dependencies(&mut self) {
        self.base.build_dependencies();
        // TextStylePaint depends on Text. This edge sorts the background after
        // text layout, and makes feathers below its paints reachable.
        if let (Some(parent), Some(this)) = (self.base.parent_handle(), self.base.handle()) {
            ComponentOccurrenceHandle::Authored(parent)
                .with_component_mut(|parent| parent.add_dependent(this));
        }
    }

    pub fn propagate_opacity(&mut self, opacity: f32) {
        self.paints.propagate_opacity(opacity);
    }

    /// Expand `accumulated` by the exact world-space ink drawn by this
    /// background's paints under `world`.
    pub(super) fn world_bounds(
        &self,
        world: &Mat2D,
        accumulated: &mut Aabb,
        trustworthy: &mut bool,
    ) {
        if self.rects.is_empty() {
            return;
        }
        super::text_style_paint::add_paint_bounds(
            &self.paints,
            self.path.path.raw_path(),
            world,
            accumulated,
            trustworthy,
        );
    }

    pub fn draw(
        &mut self,
        renderer: &mut dyn Renderer,
        world: &Mat2D,
        blend: BlendMode,
        additive_amount: u8,
    ) {
        if self.rects.is_empty() {
            return;
        }
        let text_parent = self.style().text_style_parent().is_some_and(|parent| {
            parent.is_type_of(crate::source::generated::text::text_base::TextBase::TYPE_KEY)
        });
        let base = &self.base;
        // Read through the actual Style parent and Text matrix fields only
        // when ShapePaint requests the container transform after callbacks.
        let container_transform = || {
            Self::style_world_transform(&base.parent_handle().expect("TextStyleBackground parent"))
        };
        for handle in self.paints.shape_paints().iter().cloned() {
            handle.with_mut(|object| {
                let Some(paint) = object.as_shape_paint_behavior_mut() else {
                    return;
                };
                if !paint.should_draw() {
                    return;
                }
                let fill_rule = paint.fill_rule();
                if text_parent {
                    paint.shape_paint_mut().blend_mode(blend, additive_amount);
                }
                paint.shape_paint_mut().draw_with_active_container(
                    renderer,
                    &mut self.path.path,
                    *world,
                    true,
                    None,
                    true,
                    fill_rule,
                    &container_transform,
                    None,
                );
            });
        }
    }

    pub fn shape_world_transform(&self) -> Mat2D {
        Self::style_world_transform(&self.style())
    }

    fn style_world_transform(style: &CoreHandle) -> Mat2D {
        let parent = style
            .text_style_parent()
            .expect("TextStyleBackground parent is TextStylePaint");
        super::text_style_paint::TextStylePaint::parent_world_transform(&parent)
    }

    pub fn path_builder(&self) -> CoreHandle {
        self.style()
            .text_style_parent()
            .expect("TextStyleBackground parent is TextStylePaint")
    }

    pub fn local_path(&mut self) -> &mut ShapePaintPath {
        &mut self.path.path
    }

    pub fn local_clockwise_path(&mut self) -> &mut ShapePaintPath {
        &mut self.path.path
    }

    pub fn corner_radius_changed(&mut self) {
        let text = self.base.parent_handle().and_then(|parent| {
            parent
                .with(|parent| {
                    parent
                        .as_component()
                        .and_then(|parent| parent.parent_handle())
                })
                .flatten()
        });
        if let Some(text) = text {
            text.with_mut(|text| {
                if let Some(text) = text.as_text_mut() {
                    text.mark_paint_dirty();
                }
            });
        }
    }

    pub fn set_corner_radius(&mut self, value: f32) {
        if self.base.set_corner_radius_value(value) {
            self.corner_radius_changed();
            TextStyleBackgroundBaseCallbacks::notify_property_changed(
                self,
                TextStyleBackgroundBase::CORNER_RADIUS_PROPERTY_KEY,
            );
        }
    }

    pub fn clone_value(&self) -> Box<Self> {
        Box::new(self.base.clone_into(&mut Self::default()))
    }
}

impl std::ops::Deref for TextStyleBackground {
    type Target = TextStyleBackgroundBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for TextStyleBackground {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
