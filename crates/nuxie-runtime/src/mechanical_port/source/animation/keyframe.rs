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

    /// The key frame's seconds at `rate` frames per second: the animation's
    /// one rate (`LinearAnimationCells::rate`), which its clock reads too.
    /// keyframe.cpp:10 divides by the animation's `uint32_t` fps passed as
    /// an `int` (keyed_property_importer.cpp:17), unchecked, while the clock
    /// divides by it as a `float` (linear_animation.cpp:177, :181). Our layer
    /// (UNIV-7604): one rate for both. A rate of 0 reads as 1, so the frames
    /// keep their order and no seconds are NaN or infinite (an animation at
    /// fps 0 holds its pose, so these seconds are never reached in time); a
    /// rate past `i32::MAX` stays positive, where the `int` would turn it
    /// negative and put every key frame before the clock's start.
    pub(crate) fn compute_seconds_at(&mut self, rate: f32) {
        self.cells.set_seconds(self.base.frame() as f32 / rate);
    }

    /// `compute_seconds_at` for a whole-number rate, as upstream's
    /// `computeSeconds(int)` takes it; a rate below 1 reads as 1, as
    /// `LinearAnimationCells::rate` reads a rate of 0.
    pub fn compute_seconds(&mut self, fps: i32) {
        self.compute_seconds_at(fps.max(1) as f32);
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
