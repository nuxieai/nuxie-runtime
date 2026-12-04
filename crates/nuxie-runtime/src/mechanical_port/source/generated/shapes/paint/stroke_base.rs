use crate::mechanical_port::source::{
    core::binary_reader::BinaryReader,
    shapes::paint::shape_paint::{ShapePaint, ShapePaintType},
    shapes::paint::stroke::Stroke,
};

pub trait StrokeBaseCallbacks:
    crate::mechanical_port::source::generated::shapes::paint::shape_paint_base::ShapePaintBaseCallbacks
{
    fn notify_property_changed(&mut self, property_key: u16);
    fn thickness_changed(&mut self) {}
    fn cap_changed(&mut self) {}
    fn join_changed(&mut self) {}
    fn position_changed(&mut self) {}
    /// Our layer (UNIV-7695): the pin's setter runs no callback
    /// (include/rive/generated/shapes/paint/stroke_base.hpp), since nothing
    /// writes the value after load there; here a batch, a driver and an
    /// animation do.
    fn transform_affects_stroke_changed(&mut self) {}
}

pub struct StrokeBase {
    pub base: ShapePaint,
    thickness: f32,
    cap: u8,
    join: u8,
    transform_affects_stroke: bool,
    position: u8,
}

impl Default for StrokeBase {
    fn default() -> Self {
        let mut stroke = Self {
            base: ShapePaint::new(ShapePaintType::Stroke),
            thickness: 1.0,
            cap: 0,
            join: 0,
            transform_affects_stroke: true,
            position: 1,
        };
        stroke.store_transform_affects_stroke(true);
        stroke.store_thickness(1.0);
        stroke
    }
}

impl StrokeBase {
    pub const TYPE_KEY: u16 = 24;
    pub const THICKNESS_PROPERTY_KEY: u16 = 47;
    pub const CAP_PROPERTY_KEY: u16 = 48;
    pub const JOIN_PROPERTY_KEY: u16 = 49;
    pub const TRANSFORM_AFFECTS_STROKE_PROPERTY_KEY: u16 = 50;
    pub const POSITION_PROPERTY_KEY: u16 = 470;

    pub fn is_type_of(type_key: u16) -> bool {
        Self::TYPE_KEY == type_key
            || crate::mechanical_port::source::generated::core_type_tree::has_ancestor(
                Self::TYPE_KEY,
                type_key,
            )
    }
    pub fn core_type(&self) -> u16 {
        Self::TYPE_KEY
    }
    pub fn thickness(&self) -> f32 {
        self.thickness
    }
    pub fn set_thickness(&mut self, value: f32, callbacks: &mut impl StrokeBaseCallbacks) {
        if !self.set_thickness_value(value) {
            return;
        }
        callbacks.thickness_changed();
        StrokeBaseCallbacks::notify_property_changed(callbacks, Self::THICKNESS_PROPERTY_KEY);
    }

    pub(crate) fn set_thickness_value(&mut self, value: f32) -> bool {
        if self.thickness == value {
            return false;
        }
        self.store_thickness(value);
        true
    }
    // Every write of the thickness keeps the paint's cells current.
    fn store_thickness(&mut self, value: f32) {
        self.thickness = value;
        self.base.cells().set_thickness(value);
    }
    pub fn cap(&self) -> u8 {
        self.cap
    }
    pub fn set_cap(&mut self, value: u8, callbacks: &mut impl StrokeBaseCallbacks) {
        if !self.set_cap_value(value) {
            return;
        }
        callbacks.cap_changed();
        StrokeBaseCallbacks::notify_property_changed(callbacks, Self::CAP_PROPERTY_KEY);
    }

    pub(crate) fn set_cap_value(&mut self, value: u8) -> bool {
        if self.cap == value {
            return false;
        }
        self.cap = value;
        true
    }
    pub fn join(&self) -> u8 {
        self.join
    }
    pub fn set_join(&mut self, value: u8, callbacks: &mut impl StrokeBaseCallbacks) {
        if !self.set_join_value(value) {
            return;
        }
        callbacks.join_changed();
        StrokeBaseCallbacks::notify_property_changed(callbacks, Self::JOIN_PROPERTY_KEY);
    }

    pub(crate) fn set_join_value(&mut self, value: u8) -> bool {
        if self.join == value {
            return false;
        }
        self.join = value;
        true
    }
    pub fn transform_affects_stroke(&self) -> bool {
        self.transform_affects_stroke
    }
    pub fn set_transform_affects_stroke(
        &mut self,
        value: bool,
        callbacks: &mut impl StrokeBaseCallbacks,
    ) {
        if !self.set_transform_affects_stroke_value(value) {
            return;
        }
        callbacks.transform_affects_stroke_changed();
        StrokeBaseCallbacks::notify_property_changed(
            callbacks,
            Self::TRANSFORM_AFFECTS_STROKE_PROPERTY_KEY,
        );
    }

    pub(crate) fn set_transform_affects_stroke_value(&mut self, value: bool) -> bool {
        if self.transform_affects_stroke == value {
            return false;
        }
        self.store_transform_affects_stroke(value);
        true
    }
    // Every write of transformAffectsStroke keeps the paint's path flags
    // current.
    fn store_transform_affects_stroke(&mut self, value: bool) {
        self.transform_affects_stroke = value;
        self.base.cells().set_transform_affects_stroke(value);
        self.base.cells().set_path_flags(
            crate::mechanical_port::source::shapes::paint::stroke::transform_affects_stroke_path_flags(value),
        );
    }
    pub fn position(&self) -> u8 {
        self.position
    }
    pub fn set_position(&mut self, value: u8, callbacks: &mut impl StrokeBaseCallbacks) {
        if !self.set_position_value(value) {
            return;
        }
        callbacks.position_changed();
        StrokeBaseCallbacks::notify_property_changed(callbacks, Self::POSITION_PROPERTY_KEY);
    }
    pub(crate) fn set_position_value(&mut self, value: u8) -> bool {
        if self.position == value {
            return false;
        }
        self.position = value;
        true
    }
    pub fn clone_into(&self, callbacks: &mut impl StrokeBaseCallbacks) -> Stroke {
        let mut cloned = Stroke::default();
        cloned.base.copy(self, callbacks);
        cloned
    }
    pub fn copy(&mut self, object: &Self, callbacks: &mut impl StrokeBaseCallbacks) {
        self.store_thickness(object.thickness);
        self.cap = object.cap;
        self.join = object.join;
        self.store_transform_affects_stroke(object.transform_affects_stroke);
        self.position = object.position;
        self.base.copy(&object.base, callbacks);
    }
    pub fn deserialize(
        &mut self,
        property_key: u16,
        reader: &mut BinaryReader<'_>,
        callbacks: &mut impl StrokeBaseCallbacks,
    ) -> bool {
        match property_key {
            Self::THICKNESS_PROPERTY_KEY => {
                self.store_thickness(crate::mechanical_port::source::core::field_types::core_double_type::CoreDoubleType::deserialize(reader));
                true
            }
            Self::CAP_PROPERTY_KEY => {
                self.cap = crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u8;
                true
            }
            Self::JOIN_PROPERTY_KEY => {
                self.join = crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u8;
                true
            }
            Self::TRANSFORM_AFFECTS_STROKE_PROPERTY_KEY => {
                self.store_transform_affects_stroke(crate::mechanical_port::source::core::field_types::core_bool_type::CoreBoolType::deserialize(reader));
                true
            }
            Self::POSITION_PROPERTY_KEY => {
                self.position = crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u8;
                true
            }
            _ => self.base.deserialize(property_key, reader, callbacks),
        }
    }
}

impl std::ops::Deref for StrokeBase {
    type Target = ShapePaint;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for StrokeBase {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
