//! Nuxie-owned drag source (`DragSource`, type 60007): a swipe gesture on a
//! `LayoutComponent` and a live position source for `AnimationFollow`.
//!
//! `DragSource` extends `Component` and attaches as a child of the dragged
//! element's `LayoutComponent`. It is not a `LayoutNodeProvider` or `Drawable`,
//! so it never joins layout children or draws, while inheriting collapse when
//! its box or any ancestor becomes `display: none`. Active only on CSS-mode
//! content: a file not in CSS mode keeps the record and it does nothing.
use crate::animation_follow::FollowAxis;
use crate::source::{
    advance_flags::AdvanceFlags,
    advancing_component::{AdvancingComponent, QuietState},
    artboard::{Artboard, ObjectRef},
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
        component_base::ComponentBase,
        core_registry::{CoreCapabilities, CoreField, CoreRegistryObject},
        layout_component_base::LayoutComponentBase,
    },
    importers::import_stack::ImportStack,
    layout_component::LayoutComponent,
    status_code::StatusCode,
};
use std::any::Any;

/// Which axis the drag moves on: `0` for `y`, `1` for `x`.
pub const AXIS_PROPERTY_KEY: u16 = 60044;
/// Whether a lift at or past 64 points in the positive direction (`+x` right
/// on `x`, `+y` down on `y`) reports a swipe.
pub const ARMED_POSITIVE_PROPERTY_KEY: u16 = 60045;
/// Whether a lift at or past 64 points in the negative direction (`-x` left
/// on `x`, `-y` up on `y`) reports a swipe.
pub const ARMED_NEGATIVE_PROPERTY_KEY: u16 = 60046;
/// Declared travel in points for fraction-unit `AnimationFollow` ranges (`0`
/// when none is declared).
pub const TRAVEL_PROPERTY_KEY: u16 = 60047;

/// Minimum pointer movement on the drag axis before a press becomes a drag.
pub const DRAG_SLOP_POINTS: f32 = 10.0;
/// Distance in points at which resistance begins and a lift commits a swipe.
pub const SWIPE_THRESHOLD_POINTS: f32 = 64.0;
/// Fraction of finger movement applied past `SWIPE_THRESHOLD_POINTS`.
pub const SWIPE_PAST_RESISTANCE: f32 = 0.2;

/// Direction a committed swipe ended in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SwipeDirection {
    Right = 0,
    Left = 1,
    Down = 2,
    Up = 3,
}

/// One swipe committed when the pointer lifted at or past 64 points in an
/// armed direction. `object` names the dragged element (`LayoutComponent`) as
/// a command names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwipeReport {
    pub object: ObjectRef,
    pub direction: SwipeDirection,
}

/// Presented displacement in points for a raw finger delta `delta` along the
/// drag axis: 1:1 up to 64 points, then 0.2x past 64 points.
pub fn held_displacement(delta: f32) -> f32 {
    let magnitude = delta.abs();
    if magnitude <= SWIPE_THRESHOLD_POINTS {
        delta
    } else {
        delta.signum()
            * (SWIPE_THRESHOLD_POINTS
                + SWIPE_PAST_RESISTANCE * (magnitude - SWIPE_THRESHOLD_POINTS))
    }
}

pub struct DragSource {
    component: Component,
    axis: u32,
    armed_positive: bool,
    armed_negative: bool,
    travel: f32,
    /// Live presented displacement in points along `axis` (positive right/down,
    /// negative left/up), live during both active drag and spring-back.
    displacement: f32,
}

impl Default for DragSource {
    fn default() -> Self {
        Self {
            component: Component::default(),
            axis: 0,
            armed_positive: false,
            armed_negative: false,
            travel: 0.0,
            displacement: 0.0,
        }
    }
}

impl DragSource {
    pub const TYPE_KEY: u16 = 60007;

    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || ComponentBase::is_type_of(key)
    }

    pub fn axis(&self) -> u32 {
        self.axis
    }

    pub fn follow_axis(&self) -> Option<FollowAxis> {
        FollowAxis::from_u32(self.axis)
    }

    pub fn armed_positive(&self) -> bool {
        self.armed_positive
    }

    pub fn armed_negative(&self) -> bool {
        self.armed_negative
    }

    pub fn travel(&self) -> f32 {
        if self.travel.is_finite() {
            self.travel.max(0.0)
        } else {
            0.0
        }
    }

    /// Live presented displacement in points on the active axis.
    pub fn displacement(&self) -> f32 {
        self.displacement
    }

    /// The `LayoutComponent` this drag source moves, if its parent is one.
    pub fn parent_layout_box(&self) -> Option<CoreHandle> {
        self.component
            .parent_handle()
            .filter(|parent| parent.is_type_of(LayoutComponentBase::TYPE_KEY))
    }

    /// Whether this drag source sits on a CSS-mode artboard instance.
    pub(crate) fn is_css_mode(&self) -> bool {
        self.component
            .artboard_handle()
            .and_then(|artboard| {
                artboard.with_downcast::<Artboard, _>(|artboard| {
                    artboard.is_instance() && artboard.base.base.is_css_mode()
                })
            })
            .unwrap_or(false)
    }

    /// Whether this drag source is awake and allowed to take drags on CSS-mode
    /// content (not collapsed and not within a leaving subtree).
    pub(crate) fn is_active(&self) -> bool {
        if !self.is_css_mode() || self.component.is_collapsed() {
            return false;
        }
        let Some(parent) = self.parent_layout_box() else {
            return false;
        };
        !LayoutComponent::is_within_leaving_in_artboard(&parent)
    }

    fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        // Attach into a ContainerComponent parent (such as LayoutComponent) so
        // display:none collapse propagates to this record. Fall back to
        // non-container attach so a hand-made non-CSS file is never refused.
        let status = self.component.on_added_dirty(context);
        if status == StatusCode::Ok {
            return StatusCode::Ok;
        }
        if self.component.attach_under_any_parent(context).is_some() {
            return StatusCode::Ok;
        }
        StatusCode::MissingObject
    }

    /// The field type of this record's property `property_key`.
    pub(crate) fn field_id(property_key: i32) -> Option<i32> {
        match u16::try_from(property_key).ok()? {
            AXIS_PROPERTY_KEY => Some(CoreUintType::ID),
            ARMED_POSITIVE_PROPERTY_KEY | ARMED_NEGATIVE_PROPERTY_KEY => Some(CoreBoolType::ID),
            TRAVEL_PROPERTY_KEY => Some(CoreDoubleType::ID),
            _ => None,
        }
    }

    pub(crate) fn set_uint_property(
        object: &mut dyn Any,
        property_key: i32,
        value: u32,
        completion: &mut PropertySetterCompletion,
    ) -> bool {
        if Self::field_id(property_key) != Some(CoreUintType::ID) {
            return false;
        }
        if let Some(record) = object.downcast_mut::<Self>()
            && record.axis != value
        {
            record.axis = value;
            completion.record(CoreObject::core(record), property_key as u16);
        }
        true
    }

    pub(crate) fn set_bool_property(
        object: &mut dyn Any,
        property_key: i32,
        value: bool,
        completion: &mut PropertySetterCompletion,
    ) -> bool {
        if Self::field_id(property_key) != Some(CoreBoolType::ID) {
            return false;
        }
        if let Some(record) = object.downcast_mut::<Self>() {
            let field = if property_key == i32::from(ARMED_POSITIVE_PROPERTY_KEY) {
                &mut record.armed_positive
            } else {
                &mut record.armed_negative
            };
            if *field != value {
                *field = value;
                completion.record(CoreObject::core(record), property_key as u16);
            }
        }
        true
    }

    pub(crate) fn set_double_property(
        object: &mut dyn Any,
        property_key: i32,
        value: f32,
        completion: &mut PropertySetterCompletion,
    ) -> bool {
        if Self::field_id(property_key) != Some(CoreDoubleType::ID) {
            return false;
        }
        if let Some(record) = object.downcast_mut::<Self>()
            && record.travel.to_bits() != value.to_bits()
        {
            record.travel = value;
            completion.record(CoreObject::core(record), property_key as u16);
        }
        true
    }

    pub(crate) fn uint_property(object: &dyn Any, property_key: i32) -> Option<u32> {
        let record = object.downcast_ref::<Self>()?;
        (property_key == i32::from(AXIS_PROPERTY_KEY)).then_some(record.axis)
    }

    pub(crate) fn bool_property(object: &dyn Any, property_key: i32) -> Option<bool> {
        let record = object.downcast_ref::<Self>()?;
        match u16::try_from(property_key).ok()? {
            ARMED_POSITIVE_PROPERTY_KEY => Some(record.armed_positive),
            ARMED_NEGATIVE_PROPERTY_KEY => Some(record.armed_negative),
            _ => None,
        }
    }

    pub(crate) fn double_property(object: &dyn Any, property_key: i32) -> Option<f32> {
        let record = object.downcast_ref::<Self>()?;
        (property_key == i32::from(TRAVEL_PROPERTY_KEY)).then_some(record.travel)
    }

    pub(crate) fn advance_component_occurrence(
        owner: &CoreHandle,
        elapsed_seconds: f32,
        flags: AdvanceFlags,
    ) -> bool {
        owner
            .with_downcast_mut::<Self, _>(|drag| drag.advance_component(elapsed_seconds, flags))
            .unwrap_or(false)
    }
}

impl AdvancingComponent for DragSource {
    fn advance_component(&mut self, _elapsed_seconds: f32, _flags: AdvanceFlags) -> bool {
        false
    }

    fn quiet_state(&self) -> QuietState {
        QuietState::Quiet
    }
}

impl CoreType for DragSource {
    const TYPE_KEY: u16 = DragSource::TYPE_KEY;
}

impl CoreObject for DragSource {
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
            axis: self.axis,
            armed_positive: self.armed_positive,
            armed_negative: self.armed_negative,
            travel: self.travel,
            ..Self::default()
        };
        cloned
            .component
            .base
            .copy(&self.component.base, &mut Component::default());
        Some(Box::new(cloned))
    }
    fn deserialize(&mut self, property_key: u16, reader: &mut BinaryReader<'_>) -> bool {
        match property_key {
            AXIS_PROPERTY_KEY => self.axis = CoreUintType::deserialize(reader),
            ARMED_POSITIVE_PROPERTY_KEY => {
                self.armed_positive = CoreBoolType::deserialize(reader);
            }
            ARMED_NEGATIVE_PROPERTY_KEY => {
                self.armed_negative = CoreBoolType::deserialize(reader);
            }
            TRAVEL_PROPERTY_KEY => self.travel = CoreDoubleType::deserialize(reader),
            _ => {
                let mut base = std::mem::take(&mut self.component.base);
                let handled = base.deserialize(property_key, reader, &mut self.component);
                self.component.base = base;
                return handled;
            }
        }
        true
    }
}

impl CoreRegistryObject for DragSource {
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

impl CoreCapabilities for DragSource {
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
    fn is_advancing_component(&self) -> bool {
        true
    }
    fn advancing_component_advance(
        &mut self,
        elapsed_seconds: f32,
        flags: AdvanceFlags,
    ) -> Option<bool> {
        Some(self.advance_component(elapsed_seconds, flags))
    }
    fn advancing_component_quiet_state(&self) -> QuietState {
        self.quiet_state()
    }
}
