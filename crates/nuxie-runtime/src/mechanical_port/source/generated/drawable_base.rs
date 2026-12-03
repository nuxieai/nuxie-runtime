use crate::mechanical_port::source::{core::binary_reader::BinaryReader, node::Node};

pub trait DrawableBaseCallbacks:
    crate::mechanical_port::source::generated::node_base::NodeBaseCallbacks
{
    fn notify_property_changed(&mut self, property_key: u16);
    /// Our layer (UNIV-7695): the pin's setter has no change callback for
    /// blendModeValue (include/rive/generated/drawable_base.hpp:31-39),
    /// since nothing there writes it after load. A batch, a driver and an
    /// animation do here, so its paints take it as `additiveAmount`'s do.
    fn blend_mode_value_changed(&mut self) {}
    fn additive_amount_changed(&mut self) {}
}

pub struct DrawableBase {
    pub base: Node,
    blend_mode_value: u8,
    additive_amount: u8,
    // Shared with the drawable's DrawableCells, which the draw list reads.
    drawable_flags: std::rc::Rc<std::cell::Cell<u16>>,
}

impl Default for DrawableBase {
    fn default() -> Self {
        Self {
            base: Node::default(),
            blend_mode_value: 3,
            additive_amount: 255,
            drawable_flags: std::rc::Rc::new(std::cell::Cell::new(0)),
        }
    }
}

impl DrawableBase {
    pub const TYPE_KEY: u16 = 13;
    pub const BLEND_MODE_VALUE_PROPERTY_KEY: u16 = 23;
    pub const ADDITIVE_AMOUNT_PROPERTY_KEY: u16 = 450;
    pub const DRAWABLE_FLAGS_PROPERTY_KEY: u16 = 129;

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
    pub fn blend_mode_value(&self) -> u8 {
        self.blend_mode_value
    }
    pub fn set_blend_mode_value(&mut self, value: u8, callbacks: &mut impl DrawableBaseCallbacks) {
        if !self.set_blend_mode_value_value(value) {
            return;
        }
        callbacks.blend_mode_value_changed();
        DrawableBaseCallbacks::notify_property_changed(
            callbacks,
            Self::BLEND_MODE_VALUE_PROPERTY_KEY,
        );
    }

    pub(crate) fn set_blend_mode_value_value(&mut self, value: u8) -> bool {
        if self.blend_mode_value == value {
            return false;
        }
        self.blend_mode_value = value;
        true
    }
    pub fn drawable_flags(&self) -> u16 {
        self.drawable_flags.get()
    }
    /// The drawableFlags storage, for the drawable's shared cells.
    pub(crate) fn share_drawable_flags(&self) -> std::rc::Rc<std::cell::Cell<u16>> {
        std::rc::Rc::clone(&self.drawable_flags)
    }
    pub fn additive_amount(&self) -> u8 {
        self.additive_amount
    }
    pub fn set_additive_amount(&mut self, value: u8, callbacks: &mut impl DrawableBaseCallbacks) {
        if !self.set_additive_amount_value(value) {
            return;
        }
        callbacks.additive_amount_changed();
        DrawableBaseCallbacks::notify_property_changed(
            callbacks,
            Self::ADDITIVE_AMOUNT_PROPERTY_KEY,
        );
    }
    pub(crate) fn set_additive_amount_value(&mut self, value: u8) -> bool {
        if self.additive_amount == value {
            return false;
        }
        self.additive_amount = value;
        true
    }
    pub fn set_drawable_flags(&mut self, value: u16, callbacks: &mut impl DrawableBaseCallbacks) {
        if !self.set_drawable_flags_value(value) {
            return;
        }
        DrawableBaseCallbacks::notify_property_changed(
            callbacks,
            Self::DRAWABLE_FLAGS_PROPERTY_KEY,
        );
    }

    pub(crate) fn set_drawable_flags_value(&mut self, value: u16) -> bool {
        if self.drawable_flags.get() == value {
            return false;
        }
        self.drawable_flags.set(value);
        true
    }
    pub fn copy(&mut self, object: &Self, callbacks: &mut impl DrawableBaseCallbacks) {
        self.blend_mode_value = object.blend_mode_value;
        self.additive_amount = object.additive_amount;
        self.drawable_flags.set(object.drawable_flags.get());
        self.base.copy(&object.base, callbacks);
    }
    pub fn deserialize(
        &mut self,
        property_key: u16,
        reader: &mut BinaryReader<'_>,
        callbacks: &mut impl DrawableBaseCallbacks,
    ) -> bool {
        match property_key {
            Self::ADDITIVE_AMOUNT_PROPERTY_KEY => {
                self.additive_amount = crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u8;
                true
            }
            Self::BLEND_MODE_VALUE_PROPERTY_KEY => {
                self.blend_mode_value = crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u8;
                true
            }
            Self::DRAWABLE_FLAGS_PROPERTY_KEY => {
                self.drawable_flags.set(crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u16);
                true
            }
            _ => self.base.deserialize(property_key, reader, callbacks),
        }
    }
}

impl std::ops::Deref for DrawableBase {
    type Target = Node;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for DrawableBase {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
