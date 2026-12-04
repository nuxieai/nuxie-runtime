use crate::mechanical_port::source::{
    component_dirt::ComponentDirt,
    core::CoreHandle,
    generated::shapes::paint::fill_base::FillBase,
    shapes::{
        paint::{
            effects_container::{EffectsContainer, EffectsContainerState},
            shape_paint::{ShapePaint, ShapePaintBehavior, ShapePaintPathKind, ShapePaintType},
            shape_paint_mutator::ShapePaintMutator,
        },
        path_flags::PathFlags,
    },
};
use nuxie_render_api::{RenderPaint, RenderPaintStyle};

impl std::ops::Deref for Fill {
    type Target = FillBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for Fill {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl Fill {
    pub fn invalidate_rendering(&mut self) {
        ShapePaintBehavior::invalidate_rendering(self);
    }

    pub fn invalidate_effects_from(&mut self, effect: Option<&CoreHandle>) {
        ShapePaintBehavior::invalidate_effects_from(self, effect);
    }

    pub fn invalidate_effects(&mut self) {
        self.invalidate_effects_from(None);
    }

    pub const TYPE_KEY: u16 = FillBase::TYPE_KEY;
}

impl EffectsContainer for Fill {
    fn effects_state(&mut self) -> &mut EffectsContainerState {
        &mut self.base.base.effects_container
    }

    fn invalidate_effects(&mut self, effect: Option<&CoreHandle>) {
        ShapePaintBehavior::invalidate_effects_from(self, effect);
    }

    fn add_stroke_effect(
        &mut self,
        identity: CoreHandle,
        effect: &mut dyn crate::mechanical_port::source::shapes::paint::stroke_effect::StrokeEffect,
    ) {
        self.base.base.add_stroke_effect(identity, effect);
    }
}

#[derive(Default)]
pub struct Fill {
    pub base: FillBase,
}

impl Fill {
    pub fn update(&mut self, value: ComponentDirt) {
        let kind = self.pick_path_kind();
        self.base.base.update_with_path_kind(value, kind, None);
    }

    /// Pinned update at handle level, the component graph's handler: the
    /// path-effect pass runs with the fill only read (see
    /// ShapePaint::update_effects_occurrence).
    pub(crate) fn update_occurrence(
        fill: &crate::mechanical_port::source::core::CoreHandle,
        value: ComponentDirt,
    ) -> bool {
        let pass = fill
            .with_downcast_mut::<Self, _>(|fill| {
                let kind = fill.pick_path_kind();
                fill.base.base.begin_effect_pass(value, kind, None)
            })
            .flatten();
        if let Some(pass) = pass {
            crate::mechanical_port::source::shapes::paint::shape_paint::ShapePaint::update_effects_occurrence(fill, pass);
        }
        true
    }
    pub fn path_flags(&self) -> PathFlags {
        fill_rule_path_flags(self.base.fill_rule())
    }

    /// Our layer (UNIV-7695): the fill rule picks which of its shape's paths
    /// the fill draws, the clockwise one or not
    /// (`ShapePaint::path_choice_changed`); the pin has no change callback
    /// for it. Every change marks, so a set to clockwise finds the clockwise
    /// path built. The registry's setter runs
    /// `ShapePaint::path_choice_changed_occurrence` once it has released the
    /// fill.
    pub fn fill_rule_changed(&mut self) {
        self.base.base.path_choice_changed();
    }

    pub fn init_render_paint(
        &mut self,
        mutator: CoreHandle,
        factory: &crate::mechanical_port::source::factory::RuntimeFactoryHandle,
    ) -> bool {
        if !self.base.init_render_paint(mutator, factory) {
            return false;
        }
        self.base
            .with_render_paint_mut(|paint| paint.style(RenderPaintStyle::Fill));
        true
    }

    pub fn apply_to(&mut self, paint: &mut dyn RenderPaint, opacity: f32) {
        paint.style(RenderPaintStyle::Fill);
        paint.shader(None);
        let path_flags = self.path_flags();
        if let Some(mutator) = self.base.paint() {
            mutator.with_mut(|mutator| {
                if let Some(mutator) = mutator.as_shape_paint_mutator_mut() {
                    mutator.apply_to(paint, opacity, path_flags);
                }
            });
        }
    }

    pub fn build_dependencies(&mut self) {
        if self.base.effects_container.effects().is_empty() {
            return;
        }
        let (Some(parent), Some(this)) = (self.base.parent_handle(), self.base.handle()) else {
            return;
        };
        let builder = parent
            .with(|parent| parent.shape_paint_path_builder())
            .flatten();
        if let Some(builder) = builder {
            builder.with_component_mut(|component| component.add_dependent(this));
        }
    }
}

impl ShapePaintBehavior for Fill {
    fn is_visible(&self) -> bool {
        self.base.is_visible()
    }
    fn shape_paint(&self) -> &ShapePaint {
        &self.base.base
    }

    fn shape_paint_mut(&mut self) -> &mut ShapePaint {
        &mut self.base.base
    }

    fn path_flags(&self) -> PathFlags {
        Fill::path_flags(self)
    }

    fn paint_type(&self) -> ShapePaintType {
        ShapePaintType::Fill
    }

    fn pick_path_kind(&self) -> ShapePaintPathKind {
        if self.base.fill_rule() == nuxie_render_api::FillRule::Clockwise as u8 {
            ShapePaintPathKind::LocalClockwise
        } else {
            ShapePaintPathKind::Local
        }
    }

    fn fill_rule(&self) -> Option<u32> {
        Some(u32::from(self.base.fill_rule()))
    }

    fn initialize_render_paint(
        &mut self,
        mutator: CoreHandle,
        factory: &crate::mechanical_port::source::factory::RuntimeFactoryHandle,
    ) -> bool {
        self.init_render_paint(mutator, factory)
    }

    fn apply_to(&mut self, paint: &mut dyn RenderPaint, opacity: f32) {
        Fill::apply_to(self, paint, opacity);
    }
}

/// Fill::pathFlags() for a fill rule value.
pub(crate) fn fill_rule_path_flags(fill_rule: u8) -> PathFlags {
    if fill_rule == nuxie_render_api::FillRule::Clockwise as u8 {
        PathFlags::LOCAL_CLOCKWISE
    } else {
        PathFlags::LOCAL
    }
}
