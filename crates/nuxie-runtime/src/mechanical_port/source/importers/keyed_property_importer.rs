use std::any::Any;

use crate::mechanical_port::source::animation::{
    keyed_property::KeyedProperty, keyframe::KeyFrame, linear_animation::LinearAnimation,
};
use crate::mechanical_port::source::core::CoreHandle;

use super::import_stack::ImportStackObject;

pub struct KeyedPropertyImporter {
    animation: CoreHandle,
    keyed_property: CoreHandle,
}

impl KeyedPropertyImporter {
    pub fn new(animation: CoreHandle, keyed_property: CoreHandle) -> Self {
        Self {
            animation,
            keyed_property,
        }
    }

    pub fn add_key_frame(&mut self, owner: CoreHandle, key_frame: &mut KeyFrame) {
        let rate = self
            .animation
            .with_downcast::<LinearAnimation, _>(|animation| animation.base.cells().rate())
            .expect("KeyedPropertyImporter retains a LinearAnimation");
        add_key_frame_to(rate, &self.keyed_property, owner, key_frame);
    }
}

/// Import's step for one key frame, shared with a batch that makes one: its
/// seconds come from its frame and the animation's rate (the one its clock
/// reads, `LinearAnimationCells::rate`), then the property takes it.
/// `owner` is the frame's own handle.
pub(crate) fn add_key_frame_to(
    rate: f32,
    property: &CoreHandle,
    owner: CoreHandle,
    key_frame: &mut KeyFrame,
) {
    // KeyFrame::import already borrows this same occurrence. Use its actual
    // embedded base for computeSeconds before transferring its handle to
    // the property, matching upstream without borrowing the arena slot again.
    key_frame.compute_seconds_at(rate);
    let cells = std::rc::Rc::clone(key_frame.cells());
    property
        .with_downcast_mut::<KeyedProperty, _>(|property| {
            property.add_key_frame_with_cells(owner, cells)
        })
        .expect("a key frame's property is a KeyedProperty");
}

impl ImportStackObject for KeyedPropertyImporter {
    fn read_null_object(&mut self) -> bool {
        true
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
