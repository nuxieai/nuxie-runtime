use crate::mechanical_port::source::{component::Component, core::binary_reader::BinaryReader};

pub trait ConstraintBaseCallbacks:
    crate::mechanical_port::source::generated::component_base::ComponentBaseCallbacks
{
    fn notify_property_changed(&mut self, property_key: u16);
    fn strength_changed(&mut self) {}
    /// Our layer (UNIV-7695): a value this constraint reads when it
    /// constrains changed after load. The pin runs no callback for most of
    /// them (include/rive/generated/constraints/
    /// transform_component_constraint_base.hpp,
    /// transform_component_constraint_y_base.hpp,
    /// transform_space_constraint_base.hpp), since nothing writes them after
    /// load there; here a batch, a driver and an animation do. The
    /// constraint marks itself dirty, as a strength change does
    /// (src/constraints/constraint.cpp:31).
    fn constraint_value_changed(&mut self) {
        self.strength_changed();
    }
}

pub struct ConstraintBase {
    pub base: Component,
    strength: f32,
}

impl Default for ConstraintBase {
    fn default() -> Self {
        Self {
            base: Component::default(),
            strength: 1.0,
        }
    }
}

impl ConstraintBase {
    pub const TYPE_KEY: u16 = 79;
    pub const STRENGTH_PROPERTY_KEY: u16 = 172;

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
    pub fn strength(&self) -> f32 {
        self.strength
    }
    pub fn set_strength(&mut self, value: f32, callbacks: &mut impl ConstraintBaseCallbacks) {
        if !self.set_strength_value(value) {
            return;
        }
        callbacks.strength_changed();
        ConstraintBaseCallbacks::notify_property_changed(callbacks, Self::STRENGTH_PROPERTY_KEY);
    }

    pub(crate) fn set_strength_value(&mut self, value: f32) -> bool {
        if self.strength == value {
            return false;
        }
        self.strength = value;
        true
    }
    pub fn copy(&mut self, object: &Self, callbacks: &mut impl ConstraintBaseCallbacks) {
        self.strength = object.strength;
        self.base.copy(&object.base, callbacks);
    }
    pub fn deserialize(
        &mut self,
        property_key: u16,
        reader: &mut BinaryReader<'_>,
        callbacks: &mut impl ConstraintBaseCallbacks,
    ) -> bool {
        match property_key {
            Self::STRENGTH_PROPERTY_KEY => {
                self.strength = crate::mechanical_port::source::core::field_types::core_double_type::CoreDoubleType::deserialize(reader);
                true
            }
            _ => self.base.deserialize(property_key, reader, callbacks),
        }
    }
}

impl std::ops::Deref for ConstraintBase {
    type Target = Component;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for ConstraintBase {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
