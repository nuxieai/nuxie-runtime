use crate::mechanical_port::source::{
    core::CoreHandle,
    core_context::CoreContext,
    generated::animation::{
        interpolating_keyframe_base::InterpolatingKeyFrameBase,
        keyframe_interpolator_base::KeyFrameInterpolatorBase,
    },
    status_code::StatusCode,
};
pub trait KeyFrameValueContext {
    fn blend_accumulator(
        &self,
    ) -> Option<std::rc::Rc<std::cell::RefCell<super::blend_accumulator::BlendAccumulator>>> {
        None
    }
    fn bool_value(&self, keyframe: &CoreHandle) -> Option<bool>;
    fn string_value(&self, keyframe: &CoreHandle) -> Option<String>;
    fn color_value(&self, keyframe: &CoreHandle) -> Option<i32>;
    fn number_value(&self, keyframe: &CoreHandle) -> Option<f32>;
    fn stateful_interpolator_transform_value(
        &self,
        keyframe: &CoreHandle,
        shared: &CoreHandle,
        from: f32,
        to: f32,
        factor: f32,
    ) -> Option<f32>;
    fn stateful_interpolator_transform(
        &self,
        keyframe: &CoreHandle,
        shared: &CoreHandle,
        factor: f32,
    ) -> Option<f32>;
}
#[derive(Default)]
pub struct InterpolatingKeyFrame {
    pub base: InterpolatingKeyFrameBase,
    interpolator: Option<CoreHandle>,
}
impl InterpolatingKeyFrame {
    pub fn interpolator(&self) -> Option<CoreHandle> {
        self.interpolator.clone()
    }
    pub fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        if self.base.interpolator_id() != u32::MAX {
            let Some(value) = context.resolve(self.base.interpolator_id()) else {
                return StatusCode::MissingObject;
            };
            if !value.is_type_of(KeyFrameInterpolatorBase::TYPE_KEY) {
                return StatusCode::MissingObject;
            }
            self.interpolator = Some(value);
            self.base.base.cells().set_has_interpolator();
        }
        StatusCode::Ok
    }
    /// The value at `factor` of a segment from `from` to `to` that lasts
    /// `span` seconds (the gap to the next key). Only a curve that depends
    /// on the segment's length reads `span` (Nuxie's physics spring).
    pub fn transform_value(
        &self,
        context: Option<&dyn KeyFrameValueContext>,
        from: f32,
        to: f32,
        factor: f32,
        span: f32,
    ) -> Option<f32> {
        let shared = self.interpolator.as_ref()?;
        // A built-in interpolator answers under the same loan that classified
        // it; only a scripted one consults the context in between.
        let built_in = shared.with_mut(|interpolator| {
            if interpolator
                .keyframe_interpolator_is_scripted()
                .unwrap_or(false)
            {
                None
            } else if let Some(share) =
                interpolator.keyframe_interpolator_transform_over(factor, span)
            {
                Some(Some(from + (to - from) * share))
            } else {
                Some(interpolator.keyframe_interpolator_transform_value(from, to, factor))
            }
        })?;
        if let Some(value) = built_in {
            return value;
        }
        if let Some(value) = self.base.handle().and_then(|keyframe| {
            context.and_then(|context| {
                context.stateful_interpolator_transform_value(&keyframe, shared, from, to, factor)
            })
        }) {
            return Some(value);
        }
        // A scripted interpolator's script runs with no borrow of it.
        crate::mechanical_port::source::animation::keyframe_interpolator::transform_value_occurrence(
            shared, from, to, factor,
        )
    }

    /// The share of the way at `factor` of a segment that lasts `span`
    /// seconds, as [`Self::transform_value`].
    pub fn transform(
        &self,
        context: Option<&dyn KeyFrameValueContext>,
        factor: f32,
        span: f32,
    ) -> Option<f32> {
        let shared = self.interpolator.as_ref()?;
        let built_in = shared.with_mut(|interpolator| {
            if interpolator
                .keyframe_interpolator_is_scripted()
                .unwrap_or(false)
            {
                None
            } else if let Some(share) =
                interpolator.keyframe_interpolator_transform_over(factor, span)
            {
                Some(Some(share))
            } else {
                Some(interpolator.keyframe_interpolator_transform(factor))
            }
        })?;
        if let Some(value) = built_in {
            return value;
        }
        if let Some(value) = self.base.handle().and_then(|keyframe| {
            context.and_then(|context| {
                context.stateful_interpolator_transform(&keyframe, shared, factor)
            })
        }) {
            return Some(value);
        }
        // A scripted interpolator's script runs with no borrow of it.
        crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(
            shared, factor,
        )
    }
}
impl std::ops::Deref for InterpolatingKeyFrame {
    type Target = InterpolatingKeyFrameBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl std::ops::DerefMut for InterpolatingKeyFrame {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
impl crate::mechanical_port::source::generated::animation::keyframe_base::KeyFrameBaseCallbacks
    for InterpolatingKeyFrame
{
    fn notify_property_changed(&mut self, key: u16) {
        self.base.notify_property_changed(key);
    }
}
impl crate::mechanical_port::source::generated::animation::interpolating_keyframe_base::InterpolatingKeyFrameBaseCallbacks for InterpolatingKeyFrame { fn notify_property_changed(&mut self, key: u16) { self.base.notify_property_changed(key); } }
