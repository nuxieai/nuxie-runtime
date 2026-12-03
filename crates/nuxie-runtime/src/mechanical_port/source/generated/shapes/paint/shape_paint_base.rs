use crate::mechanical_port::source::{
    container_component::ContainerComponent, core::binary_reader::BinaryReader,
};

pub trait ShapePaintBaseCallbacks:
    crate::mechanical_port::source::generated::component_base::ComponentBaseCallbacks
{
    fn notify_property_changed(&mut self, property_key: u16);
    fn is_visible_changed(&mut self) {}
    /// Our layer (UNIV-7695): the pin's setter has no change callback for
    /// blendModeValue (include/rive/generated/shapes/paint/
    /// shape_paint_base.hpp:45-53), since nothing there writes it after
    /// load. A batch, a driver and an animation do here, so the paint's
    /// render paint takes it as it takes `additiveAmount`.
    fn blend_mode_value_changed(&mut self) {}
    fn additive_amount_changed(&mut self) {}
}

pub struct ShapePaintBase {
    pub base: ContainerComponent,
    // Shared with the paint's PaintCells, which the draw reads.
    is_visible: std::rc::Rc<std::cell::Cell<bool>>,
    // blendModeValue and additiveAmount, shared with the paint's PaintCells.
    blend: std::rc::Rc<crate::mechanical_port::source::shapes::paint::paint_cells::PaintBlendCells>,
}

impl Default for ShapePaintBase {
    fn default() -> Self {
        Self {
            base: ContainerComponent::default(),
            is_visible: std::rc::Rc::new(std::cell::Cell::new(true)),
            blend: std::rc::Rc::default(),
        }
    }
}

impl ShapePaintBase {
    pub const TYPE_KEY: u16 = 21;
    pub const IS_VISIBLE_PROPERTY_KEY: u16 = 41;
    pub const BLEND_MODE_VALUE_PROPERTY_KEY: u16 = 747;
    pub const ADDITIVE_AMOUNT_PROPERTY_KEY: u16 = 452;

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
    pub fn is_visible(&self) -> bool {
        self.is_visible.get()
    }
    /// The isVisible storage, for the paint's shared cells.
    pub(crate) fn share_is_visible(&self) -> std::rc::Rc<std::cell::Cell<bool>> {
        std::rc::Rc::clone(&self.is_visible)
    }
    pub fn set_is_visible(&mut self, value: bool, callbacks: &mut impl ShapePaintBaseCallbacks) {
        if !self.set_is_visible_value(value) {
            return;
        }
        callbacks.is_visible_changed();
        ShapePaintBaseCallbacks::notify_property_changed(callbacks, Self::IS_VISIBLE_PROPERTY_KEY);
    }

    pub(crate) fn set_is_visible_value(&mut self, value: bool) -> bool {
        if self.is_visible.get() == value {
            return false;
        }
        self.is_visible.set(value);
        true
    }
    /// The blendModeValue and additiveAmount storage, for the paint's shared
    /// cells.
    pub(crate) fn share_blend(
        &self,
    ) -> std::rc::Rc<crate::mechanical_port::source::shapes::paint::paint_cells::PaintBlendCells>
    {
        std::rc::Rc::clone(&self.blend)
    }
    pub fn blend_mode_value(&self) -> u8 {
        self.blend.mode_value()
    }
    pub fn set_blend_mode_value(
        &mut self,
        value: u8,
        callbacks: &mut impl ShapePaintBaseCallbacks,
    ) {
        if !self.set_blend_mode_value_value(value) {
            return;
        }
        callbacks.blend_mode_value_changed();
        ShapePaintBaseCallbacks::notify_property_changed(
            callbacks,
            Self::BLEND_MODE_VALUE_PROPERTY_KEY,
        );
    }

    pub(crate) fn set_blend_mode_value_value(&mut self, value: u8) -> bool {
        if self.blend.mode_value() == value {
            return false;
        }
        self.blend.set_mode_value(value);
        true
    }
    pub fn additive_amount(&self) -> u8 {
        self.blend.additive_amount()
    }
    pub fn set_additive_amount(&mut self, value: u8, callbacks: &mut impl ShapePaintBaseCallbacks) {
        if !self.set_additive_amount_value(value) {
            return;
        }
        callbacks.additive_amount_changed();
        ShapePaintBaseCallbacks::notify_property_changed(
            callbacks,
            Self::ADDITIVE_AMOUNT_PROPERTY_KEY,
        );
    }
    pub(crate) fn set_additive_amount_value(&mut self, value: u8) -> bool {
        if self.blend.additive_amount() == value {
            return false;
        }
        self.blend.set_additive_amount(value);
        true
    }
    pub fn copy(&mut self, object: &Self, callbacks: &mut impl ShapePaintBaseCallbacks) {
        self.is_visible.set(object.is_visible.get());
        self.blend.set_mode_value(object.blend_mode_value());
        self.blend.set_additive_amount(object.additive_amount());
        self.base.copy(&object.base, callbacks);
    }
    pub fn deserialize(
        &mut self,
        property_key: u16,
        reader: &mut BinaryReader<'_>,
        callbacks: &mut impl ShapePaintBaseCallbacks,
    ) -> bool {
        match property_key {
            Self::ADDITIVE_AMOUNT_PROPERTY_KEY => {
                self.blend.set_additive_amount(crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u8);
                true
            }
            Self::IS_VISIBLE_PROPERTY_KEY => {
                self.is_visible.set(crate::mechanical_port::source::core::field_types::core_bool_type::CoreBoolType::deserialize(reader));
                true
            }
            Self::BLEND_MODE_VALUE_PROPERTY_KEY => {
                self.blend.set_mode_value(crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::deserialize(reader) as u8);
                true
            }
            _ => self.base.deserialize(property_key, reader, callbacks),
        }
    }
}

impl std::ops::Deref for ShapePaintBase {
    type Target = ContainerComponent;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for ShapePaintBase {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
