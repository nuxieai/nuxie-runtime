use std::rc::Rc;

use crate::mechanical_port::source::{
    animation::{keyed_property::KeyedProperty, keyframe_cells::KeyFrameCells},
    generated::animation::keyframe_base::KeyFrameBase,
    importers::{import_stack::ImportStack, keyed_property_importer::KeyedPropertyImporter},
    status_code::StatusCode,
};

pub struct KeyFrame {
    pub base: KeyFrameBase,
    // Seconds and interpolation type, shared with the owning KeyedProperty.
    cells: Rc<KeyFrameCells>,
}

impl Default for KeyFrame {
    fn default() -> Self {
        Self {
            base: KeyFrameBase::default(),
            cells: Rc::default(),
        }
    }
}

impl KeyFrame {
    pub fn seconds(&self) -> f32 {
        self.cells.seconds()
    }

    /// keyframe.cpp:10 divides by the rate unchecked. Our layer (UNIV-7604):
    /// a rate of 0 reads as 1 (`LinearAnimationCells::rate`), so the frames
    /// keep their order and no seconds are NaN or infinite; an animation at
    /// rate 0 holds its pose, so these seconds are never reached in time.
    pub fn compute_seconds(&mut self, fps: i32) {
        let rate = if fps == 0 { 1 } else { fps };
        self.cells
            .set_seconds(self.base.frame() as f32 / rate as f32);
    }

    pub(crate) fn cells(&self) -> &Rc<KeyFrameCells> {
        &self.cells
    }

    pub fn import(&mut self, import_stack: &mut ImportStack) -> StatusCode {
        let Some(importer) = import_stack.latest::<KeyedPropertyImporter>(crate::mechanical_port::source::generated::animation::keyed_property_base::KeyedPropertyBase::TYPE_KEY)
        else {
            return StatusCode::MissingObject;
        };
        let Some(this) = self.base.base.handle() else {
            return StatusCode::MissingObject;
        };
        importer.add_key_frame(this, self);
        self.base.base.import(import_stack)
    }
}
impl std::ops::Deref for KeyFrame {
    type Target = KeyFrameBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl std::ops::DerefMut for KeyFrame {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
impl crate::mechanical_port::source::generated::animation::keyframe_base::KeyFrameBaseCallbacks
    for KeyFrame
{
    fn notify_property_changed(&mut self, key: u16) {
        self.base.notify_property_changed(key);
    }
}
