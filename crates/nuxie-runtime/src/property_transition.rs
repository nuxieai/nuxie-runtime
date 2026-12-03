//! Nuxie-owned property transitions: CSS transitions on a host driver's
//! writes (CSS Transitions 1).
//!
//! `PropertyTransition` (type 60005) sits under the object whose property it
//! eases, any kind of component, and names the property by its key, a
//! length, a delay and a curve (`interpolatorId`, a keyframe interpolator of
//! the artboard, as a key names one). When a host driver writes that number
//! or color (`SceneWriter::set_number`, `set_color`), the player starts a
//! transition from the value shown to the value written in place of writing
//! it at once (`page_player::transition`). Nothing else eases through it:
//! an animation, a bind and a batch of commands write at once.
//!
//! Its meaning comes only from its parent and its own properties, read when
//! a write starts a transition, so a record made, changed or dropped by
//! command needs nothing more. The interpolator is resolved when it is
//! attached, through the instance's object table, as `LayoutComponentStyle`
//! resolves its own. The record does not join its parent's children: it is
//! not drawn, laid out or updated, and its parent need not hold children.
//! Rive has no such record; readers without the type skip it and land every
//! write at once.
use crate::source::{
    component::Component,
    core::{
        Core, CoreHandle, CoreObject, CoreType, PropertySetterCompletion,
        binary_reader::BinaryReader,
        field_types::{
            core_bool_type::CoreBoolType, core_callback_type::CallbackData,
            core_double_type::CoreDoubleType, core_uint_type::CoreUintType,
        },
    },
    core_context::CoreContext,
    generated::{
        animation::keyframe_interpolator_base::KeyFrameInterpolatorBase,
        component_base::ComponentBase,
        core_registry::{CoreCapabilities, CoreField, CoreRegistryObject},
    },
    importers::import_stack::ImportStack,
    status_code::StatusCode,
};
use std::any::Any;

/// The key of the parent's property the record eases.
pub const PROPERTY_KEY_PROPERTY_KEY: u16 = 60033;
/// The length in seconds.
pub const DURATION_PROPERTY_KEY: u16 = 60034;
/// The delay in seconds.
pub const DELAY_PROPERTY_KEY: u16 = 60035;
/// The curve, by its id in the artboard.
pub const INTERPOLATOR_ID_PROPERTY_KEY: u16 = 60036;
/// Lands at once under reduced motion.
pub const REDUCIBLE_PROPERTY_KEY: u16 = 60037;

pub struct PropertyTransition {
    component: Component,
    property_key: u32,
    duration: f32,
    delay: f32,
    interpolator_id: u32,
    reducible: bool,
    /// The keyframe interpolator `interpolatorId` names, resolved when
    /// attached; None eases linearly.
    interpolator: Option<CoreHandle>,
    /// When the record was attached, on the player's presentation clock
    /// (`page_player::transition::presentation`): a record attached since a
    /// player's last presented step was not drawn in it.
    attached_at: u64,
}

impl Default for PropertyTransition {
    fn default() -> Self {
        Self {
            component: Component::default(),
            property_key: 0,
            duration: 0.0,
            delay: 0.0,
            interpolator_id: u32::MAX,
            reducible: false,
            interpolator: None,
            attached_at: 0,
        }
    }
}

impl PropertyTransition {
    pub const TYPE_KEY: u16 = 60005;

    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || ComponentBase::is_type_of(key)
    }

    pub fn property_key(&self) -> u32 {
        self.property_key
    }
    pub fn duration(&self) -> f32 {
        self.duration
    }
    pub fn delay(&self) -> f32 {
        self.delay
    }
    pub fn interpolator_id(&self) -> u32 {
        self.interpolator_id
    }
    pub fn reducible(&self) -> bool {
        self.reducible
    }
    /// The curve, when `interpolatorId` named a keyframe interpolator.
    pub fn interpolator(&self) -> Option<CoreHandle> {
        self.interpolator.clone()
    }
    /// The object it eases: its parent.
    pub fn target(&self) -> Option<CoreHandle> {
        self.component.parent_handle()
    }
    pub(crate) fn attached_at(&self) -> u64 {
        self.attached_at
    }

    fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        if self.component.attach_under_any_parent(context).is_none() {
            return StatusCode::MissingObject;
        }
        self.interpolator = context
            .resolve(self.interpolator_id)
            .filter(|object| object.is_type_of(KeyFrameInterpolatorBase::TYPE_KEY));
        self.attached_at = crate::page_player::transition::presentation();
        StatusCode::Ok
    }

    /// The field type of this record's property `property_key`.
    pub(crate) fn field_id(property_key: i32) -> Option<i32> {
        match u16::try_from(property_key).ok()? {
            PROPERTY_KEY_PROPERTY_KEY | INTERPOLATOR_ID_PROPERTY_KEY => Some(CoreUintType::ID),
            DURATION_PROPERTY_KEY | DELAY_PROPERTY_KEY => Some(CoreDoubleType::ID),
            REDUCIBLE_PROPERTY_KEY => Some(CoreBoolType::ID),
            _ => None,
        }
    }

    /// The registry's by-key uint setter for this record's properties:
    /// whether the key is one of them. A new `interpolatorId` names its
    /// curve from the next attach; until then the one resolved is kept.
    pub(crate) fn set_uint_property(
        object: &mut dyn Any,
        property_key: i32,
        value: u32,
        completion: &mut PropertySetterCompletion,
    ) -> bool {
        if Self::field_id(property_key) != Some(CoreUintType::ID) {
            return false;
        }
        if let Some(record) = object.downcast_mut::<Self>() {
            let field = if property_key == i32::from(PROPERTY_KEY_PROPERTY_KEY) {
                &mut record.property_key
            } else {
                &mut record.interpolator_id
            };
            if *field != value {
                *field = value;
                completion.record(CoreObject::core(record), property_key as u16);
            }
        }
        true
    }

    /// As [`Self::set_uint_property`], for the length and the delay.
    pub(crate) fn set_double_property(
        object: &mut dyn Any,
        property_key: i32,
        value: f32,
        completion: &mut PropertySetterCompletion,
    ) -> bool {
        if Self::field_id(property_key) != Some(CoreDoubleType::ID) {
            return false;
        }
        if let Some(record) = object.downcast_mut::<Self>() {
            let field = if property_key == i32::from(DURATION_PROPERTY_KEY) {
                &mut record.duration
            } else {
                &mut record.delay
            };
            if field.to_bits() != value.to_bits() {
                *field = value;
                completion.record(CoreObject::core(record), property_key as u16);
            }
        }
        true
    }

    /// As [`Self::set_uint_property`], for `reducible`.
    pub(crate) fn set_bool_property(
        object: &mut dyn Any,
        property_key: i32,
        value: bool,
        completion: &mut PropertySetterCompletion,
    ) -> bool {
        if Self::field_id(property_key) != Some(CoreBoolType::ID) {
            return false;
        }
        if let Some(record) = object.downcast_mut::<Self>()
            && record.reducible != value
        {
            record.reducible = value;
            completion.record(CoreObject::core(record), property_key as u16);
        }
        true
    }

    /// This record's uint property by key, as the registry's getters read
    /// it; None for another key or another kind of object.
    pub(crate) fn uint_property(object: &dyn Any, property_key: i32) -> Option<u32> {
        let record = object.downcast_ref::<Self>()?;
        match u16::try_from(property_key).ok()? {
            PROPERTY_KEY_PROPERTY_KEY => Some(record.property_key),
            INTERPOLATOR_ID_PROPERTY_KEY => Some(record.interpolator_id),
            _ => None,
        }
    }

    /// As [`Self::uint_property`], for the length and the delay.
    pub(crate) fn double_property(object: &dyn Any, property_key: i32) -> Option<f32> {
        let record = object.downcast_ref::<Self>()?;
        match u16::try_from(property_key).ok()? {
            DURATION_PROPERTY_KEY => Some(record.duration),
            DELAY_PROPERTY_KEY => Some(record.delay),
            _ => None,
        }
    }

    /// As [`Self::uint_property`], for `reducible`.
    pub(crate) fn bool_property(object: &dyn Any, property_key: i32) -> Option<bool> {
        let record = object.downcast_ref::<Self>()?;
        (property_key == i32::from(REDUCIBLE_PROPERTY_KEY)).then_some(record.reducible)
    }
}

impl CoreType for PropertyTransition {
    const TYPE_KEY: u16 = PropertyTransition::TYPE_KEY;
}

impl CoreObject for PropertyTransition {
    fn core(&self) -> &Core {
        &self.component.base.base
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.component.base.base
    }
    fn core_type(&self) -> u16 {
        Self::TYPE_KEY
    }
    fn is_type_of(&self, key: u16) -> bool {
        Self::subtype(key)
    }
    fn type_predicate(&self) -> fn(u16) -> bool {
        Self::subtype
    }
    fn clone_boxed(&self) -> Option<Box<dyn CoreObject>> {
        let mut cloned = Self {
            property_key: self.property_key,
            duration: self.duration,
            delay: self.delay,
            interpolator_id: self.interpolator_id,
            reducible: self.reducible,
            ..Self::default()
        };
        cloned
            .component
            .base
            .copy(&self.component.base, &mut Component::default());
        Some(Box::new(cloned))
    }
    fn deserialize(&mut self, key: u16, reader: &mut BinaryReader<'_>) -> bool {
        match key {
            PROPERTY_KEY_PROPERTY_KEY => self.property_key = CoreUintType::deserialize(reader),
            DURATION_PROPERTY_KEY => self.duration = CoreDoubleType::deserialize(reader),
            DELAY_PROPERTY_KEY => self.delay = CoreDoubleType::deserialize(reader),
            INTERPOLATOR_ID_PROPERTY_KEY => {
                self.interpolator_id = CoreUintType::deserialize(reader)
            }
            REDUCIBLE_PROPERTY_KEY => self.reducible = CoreBoolType::deserialize(reader),
            _ => {
                let mut base = std::mem::take(&mut self.component.base);
                let handled = base.deserialize(key, reader, &mut self.component);
                self.component.base = base;
                return handled;
            }
        }
        true
    }
}

impl CoreRegistryObject for PropertyTransition {
    fn as_registry_any(&self) -> &dyn Any {
        self
    }
    fn as_registry_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn is_type_of(&self, key: u16) -> bool {
        Self::subtype(key)
    }
    fn set_uint_with_completion(
        &mut self,
        field: CoreField,
        value: u32,
        completion: &mut PropertySetterCompletion,
    ) {
        if field == CoreField::ComponentParentId && self.component.base.set_parent_id_value(value) {
            completion.record(
                CoreObject::core(self),
                ComponentBase::PARENT_ID_PROPERTY_KEY,
            );
        }
    }
    fn set_string_with_completion(
        &mut self,
        field: CoreField,
        value: String,
        completion: &mut PropertySetterCompletion,
    ) {
        if field == CoreField::ComponentName && self.component.base.set_name_value(value) {
            completion.record(CoreObject::core(self), ComponentBase::NAME_PROPERTY_KEY);
        }
    }
    fn set_color_with_completion(
        &mut self,
        _: CoreField,
        _: i32,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn set_bool_with_completion(
        &mut self,
        _: CoreField,
        _: bool,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn set_double_with_completion(
        &mut self,
        _: CoreField,
        _: f32,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn set_int_with_completion(&mut self, _: CoreField, _: i32, _: &mut PropertySetterCompletion) {}
    fn set_callback_with_completion(
        &mut self,
        _: CoreField,
        _: CallbackData<'_>,
        _: &mut PropertySetterCompletion,
    ) {
    }
    fn get_uint(&mut self, field: CoreField) -> u32 {
        match field {
            CoreField::ComponentParentId => self.component.base.parent_id(),
            _ => 0,
        }
    }
    fn get_string(&mut self, field: CoreField) -> String {
        match field {
            CoreField::ComponentName => self.component.base.name().to_owned(),
            _ => String::new(),
        }
    }
    fn get_color(&mut self, _: CoreField) -> i32 {
        0
    }
    fn get_bool(&mut self, _: CoreField) -> bool {
        false
    }
    fn get_double(&mut self, _: CoreField) -> f32 {
        0.0
    }
    fn get_int(&mut self, _: CoreField) -> i32 {
        0
    }
}

impl CoreCapabilities for PropertyTransition {
    fn component_on_dirty(&mut self, _: crate::source::component_dirt::ComponentDirt) -> bool {
        true
    }
    fn component_on_dirty_is_noop(&self) -> bool {
        true
    }
    fn lifecycle_validate(&mut self, context: &mut dyn CoreContext) -> Option<bool> {
        Some(
            context
                .resolve(self.component.base.parent_id())
                .is_some_and(|parent| parent.is_type_of(ComponentBase::TYPE_KEY)),
        )
    }
    fn lifecycle_on_added_dirty(&mut self, context: &mut dyn CoreContext) -> Option<StatusCode> {
        Some(self.on_added_dirty(context))
    }
    fn lifecycle_import(&mut self, stack: &mut ImportStack) -> Option<StatusCode> {
        Some(self.component.import(stack))
    }
    fn as_component(&self) -> Option<&Component> {
        Some(&self.component)
    }
    fn as_component_mut(&mut self) -> Option<&mut Component> {
        Some(&mut self.component)
    }
}
