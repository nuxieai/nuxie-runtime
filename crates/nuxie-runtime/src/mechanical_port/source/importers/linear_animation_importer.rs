use std::any::Any;

use crate::mechanical_port::source::{
    animation::linear_animation::LinearAnimation, core::CoreHandle,
};

use super::import_stack::ImportStackObject;

pub struct LinearAnimationImporter {
    animation: CoreHandle,
}

impl LinearAnimationImporter {
    pub fn new(animation: CoreHandle) -> Self {
        animation
            .with_downcast_mut::<LinearAnimation, _>(reset_keyed_callbacks)
            .expect("LinearAnimationImporter retains a LinearAnimation");
        Self { animation }
    }

    pub fn animation(&self) -> CoreHandle {
        self.animation.clone()
    }

    pub fn add_keyed_object(&mut self, object: CoreHandle) {
        self.animation
            .with_downcast_mut::<LinearAnimation, _>(|animation| animation.add_keyed_object(object))
            .expect("LinearAnimationImporter retains a LinearAnimation");
    }

    /// Add an importing KeyedObject along with its shared cells.
    pub(crate) fn add_keyed_object_with_cells(
        &mut self,
        object: CoreHandle,
        cells: std::rc::Rc<
            crate::mechanical_port::source::animation::keyframe_cells::KeyedObjectCells,
        >,
    ) {
        self.animation
            .with_downcast_mut::<LinearAnimation, _>(|animation| {
                animation.add_keyed_object_with_cells(object, Some(cells))
            })
            .expect("LinearAnimationImporter retains a LinearAnimation");
    }
}

/// Import's first step for an animation, shared with a batch that makes one:
/// it has no keyed callback until a keyed property says so.
pub(crate) fn reset_keyed_callbacks(animation: &mut LinearAnimation) {
    animation.set_has_keyed_callbacks(false);
}

/// Import's step for each keyed property of an animation, shared with a batch
/// that makes one: a callback property marks the animation as reporting.
pub(crate) fn note_keyed_property(animation: &mut LinearAnimation, property_key: u32) {
    if crate::mechanical_port::source::generated::core_registry::CoreRegistry::is_callback(
        property_key,
    ) {
        animation.set_has_keyed_callbacks(true);
    }
}

impl ImportStackObject for LinearAnimationImporter {
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
