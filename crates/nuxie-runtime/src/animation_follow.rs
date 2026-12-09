//! Nuxie-owned follow links: a `LinearAnimation` whose time follows a live
//! position source (a `ScrollConstraint` for scroll or a `DragSource` for
//! drag) over a range in points or as a fraction of the source's travel.
//!
//! `AnimationFollow` (type 60006) extends `Component`.
//! - In a scene file, it attaches to the artboard (`parentId = 0`) without
//!   joining layout children, as `PropertyTransition` does. Active only on
//!   CSS-mode content: a file not in CSS mode keeps the record and it does
//!   nothing. On a CSS-mode instance, the artboard collects its follow links
//!   at setup, resolves `animationId` and `sourceId`, and owns one
//!   `LinearAnimationInstance` per link.
//! - On the command route, it is a definition part (`Part::Follow`) directly
//!   under its `LinearAnimation` definition, started by `PlayFollow` and
//!   rebound by `BindSource` (`artboard_motions.rs`).
use crate::source::{
    animation::linear_animation_instance::LinearAnimationInstance,
    component::Component,
    constraints::scrolling::scroll_constraint::ScrollConstraint,
    core::{
        Core, CoreHandle, CoreObject, CoreType, PropertySetterCompletion,
        binary_reader::BinaryReader,
        field_types::{
            core_callback_type::CallbackData, core_double_type::CoreDoubleType,
            core_uint_type::CoreUintType,
        },
    },
    core_context::CoreContext,
    generated::{
        component_base::ComponentBase,
        constraints::scrolling::scroll_constraint_base::ScrollConstraintBase,
        core_registry::{CoreCapabilities, CoreField, CoreRegistryObject},
    },
    importers::import_stack::ImportStack,
    layout_component::LayoutComponent,
    status_code::StatusCode,
};
use std::{any::Any, cell::RefCell};

/// The `LinearAnimation` index in `artboard.animations` (scene-file route).
pub const ANIMATION_ID_PROPERTY_KEY: u16 = 60038;
/// The live source object id in the same instance (scene-file route).
pub const SOURCE_ID_PROPERTY_KEY: u16 = 60039;
/// The source axis: `0` for `y` (`block`), `1` for `x` (`inline`).
pub const AXIS_PROPERTY_KEY: u16 = 60040;
/// Range unit: `0` for points, `1` for a fraction of the source's travel.
pub const RANGE_UNIT_PROPERTY_KEY: u16 = 60041;
/// Range start in `rangeUnit`, mapped to progress `0`.
pub const RANGE_START_PROPERTY_KEY: u16 = 60042;
/// Range end in `rangeUnit`, mapped to progress `1`.
pub const RANGE_END_PROPERTY_KEY: u16 = 60043;

/// Which axis of a follow source to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowAxis {
    Y = 0,
    X = 1,
}

impl FollowAxis {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Y),
            1 => Some(Self::X),
            _ => None,
        }
    }
}

/// Unit of a follow link's `rangeStart` and `rangeEnd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowRangeUnit {
    Points = 0,
    Fraction = 1,
}

impl FollowRangeUnit {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Points),
            1 => Some(Self::Fraction),
            _ => None,
        }
    }
}

/// Result of querying a follow source on a requested axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FollowSample {
    /// Source is collapsed, leaving, dropped, or unbound.
    Absent,
    /// Source sits inside a sleeping row subtree; hold the target's current
    /// values until the source wakes instead of seeking back to progress 0.
    Frozen,
    /// Source is live and does not move on the requested axis.
    Unconstrained,
    /// Source is live and moves on the requested axis (both values in points).
    Sample { position: f32, travel: f32 },
}

/// One resolved scene-file follow link owned by a CSS-mode artboard instance.
/// Its `sourceId` is resolved from the artboard's object table at each advance
/// so dropping the source leaves the link unconnected without caching a stale
/// handle.
pub(crate) struct SceneFollowLink {
    pub(crate) record: CoreHandle,
    pub(crate) instance: RefCell<LinearAnimationInstance>,
}

pub struct AnimationFollow {
    component: Component,
    animation_id: u32,
    source_id: u32,
    axis: u32,
    range_unit: u32,
    range_start: f32,
    range_end: f32,
}

impl Default for AnimationFollow {
    fn default() -> Self {
        Self {
            component: Component::default(),
            animation_id: u32::MAX,
            source_id: u32::MAX,
            axis: 0,
            range_unit: 0,
            range_start: 0.0,
            range_end: 0.0,
        }
    }
}

impl AnimationFollow {
    pub const TYPE_KEY: u16 = 60006;

    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || ComponentBase::is_type_of(key)
    }

    pub fn animation_id(&self) -> u32 {
        self.animation_id
    }
    pub fn source_id(&self) -> u32 {
        self.source_id
    }
    pub fn axis(&self) -> u32 {
        self.axis
    }
    pub fn range_unit(&self) -> u32 {
        self.range_unit
    }
    pub fn range_start(&self) -> f32 {
        self.range_start
    }
    pub fn range_end(&self) -> f32 {
        self.range_end
    }

    fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        if self.component.attach_under_any_parent(context).is_none() {
            return StatusCode::MissingObject;
        }
        StatusCode::Ok
    }

    /// The field type of this record's property `property_key`.
    pub(crate) fn field_id(property_key: i32) -> Option<i32> {
        match u16::try_from(property_key).ok()? {
            ANIMATION_ID_PROPERTY_KEY
            | SOURCE_ID_PROPERTY_KEY
            | AXIS_PROPERTY_KEY
            | RANGE_UNIT_PROPERTY_KEY => Some(CoreUintType::ID),
            RANGE_START_PROPERTY_KEY | RANGE_END_PROPERTY_KEY => Some(CoreDoubleType::ID),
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
        if let Some(record) = object.downcast_mut::<Self>() {
            let field = match property_key as u16 {
                ANIMATION_ID_PROPERTY_KEY => &mut record.animation_id,
                SOURCE_ID_PROPERTY_KEY => &mut record.source_id,
                AXIS_PROPERTY_KEY => &mut record.axis,
                RANGE_UNIT_PROPERTY_KEY => &mut record.range_unit,
                _ => return false,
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
        if let Some(record) = object.downcast_mut::<Self>() {
            let field = if property_key == i32::from(RANGE_START_PROPERTY_KEY) {
                &mut record.range_start
            } else {
                &mut record.range_end
            };
            if field.to_bits() != value.to_bits() {
                *field = value;
                completion.record(CoreObject::core(record), property_key as u16);
            }
        }
        true
    }

    pub(crate) fn uint_property(object: &dyn Any, property_key: i32) -> Option<u32> {
        let record = object.downcast_ref::<Self>()?;
        match u16::try_from(property_key).ok()? {
            ANIMATION_ID_PROPERTY_KEY => Some(record.animation_id),
            SOURCE_ID_PROPERTY_KEY => Some(record.source_id),
            AXIS_PROPERTY_KEY => Some(record.axis),
            RANGE_UNIT_PROPERTY_KEY => Some(record.range_unit),
            _ => None,
        }
    }

    pub(crate) fn double_property(object: &dyn Any, property_key: i32) -> Option<f32> {
        let record = object.downcast_ref::<Self>()?;
        match u16::try_from(property_key).ok()? {
            RANGE_START_PROPERTY_KEY => Some(record.range_start),
            RANGE_END_PROPERTY_KEY => Some(record.range_end),
            _ => None,
        }
    }
}

/// Whether `kind` is a supported follow source kind (`ScrollConstraint` or `DragSource`).
pub(crate) fn is_follow_source_kind(kind: u16) -> bool {
    kind == ScrollConstraintBase::TYPE_KEY
        || Core::has_ancestor(kind, ScrollConstraintBase::TYPE_KEY)
        || kind == crate::drag_source::DragSource::TYPE_KEY
}

/// Whether `handle` is a supported follow source object.
pub(crate) fn is_follow_source(handle: &CoreHandle) -> bool {
    handle.is_type_of(ScrollConstraintBase::TYPE_KEY)
        || handle.is_type_of(crate::drag_source::DragSource::TYPE_KEY)
}

/// Query a follow source along `axis`.
pub(crate) fn sample_follow_source(source: Option<&CoreHandle>, axis: FollowAxis) -> FollowSample {
    let Some(handle) = source else {
        return FollowSample::Absent;
    };
    if !handle.is_alive() {
        return FollowSample::Absent;
    }
    if LayoutComponent::is_within_leaving_in_artboard(handle) {
        return FollowSample::Absent;
    }
    if LayoutComponent::is_within_sleeping_in_artboard(handle) {
        return FollowSample::Frozen;
    }
    if handle
        .with(|object| object.component_is_collapsed())
        .unwrap_or(true)
    {
        return FollowSample::Absent;
    }
    if handle.is_type_of(crate::drag_source::DragSource::TYPE_KEY) {
        return handle
            .with_downcast::<crate::drag_source::DragSource, _>(|drag| {
                if !drag.is_css_mode() || drag.parent_layout_box().is_none() {
                    return FollowSample::Absent;
                }
                if drag.follow_axis() != Some(axis) {
                    return FollowSample::Unconstrained;
                }
                FollowSample::Sample {
                    position: drag.displacement(),
                    travel: drag.travel(),
                }
            })
            .unwrap_or(FollowSample::Absent);
    }
    handle
        .with_downcast::<ScrollConstraint, _>(|scroll| match axis {
            FollowAxis::X => {
                if !scroll.constrains_horizontal() {
                    FollowSample::Unconstrained
                } else {
                    FollowSample::Sample {
                        position: -scroll.clamped_offset_x(),
                        travel: (-scroll.max_offset_x()).max(0.0),
                    }
                }
            }
            FollowAxis::Y => {
                if !scroll.constrains_vertical() {
                    FollowSample::Unconstrained
                } else {
                    FollowSample::Sample {
                        position: -scroll.clamped_offset_y(),
                        travel: (-scroll.max_offset_y()).max(0.0),
                    }
                }
            }
        })
        .unwrap_or(FollowSample::Absent)
}

/// Map a source sample and range specification to progress in `[0.0, 1.0]`.
/// Returns `0.0` (start of range) whenever the source is absent or
/// unconstrained, the range is degenerate or non-finite, or a fraction range
/// meets zero or non-finite travel.
pub(crate) fn follow_progress(
    sample: FollowSample,
    range_unit: Option<FollowRangeUnit>,
    range_start: f32,
    range_end: f32,
) -> f32 {
    let FollowSample::Sample { position, travel } = sample else {
        return 0.0;
    };
    let Some(unit) = range_unit else {
        return 0.0;
    };
    if !position.is_finite()
        || !range_start.is_finite()
        || !range_end.is_finite()
        || range_end == range_start
    {
        return 0.0;
    }
    let value = match unit {
        FollowRangeUnit::Points => position,
        FollowRangeUnit::Fraction => {
            if !travel.is_finite() || travel <= 0.0 {
                return 0.0;
            }
            position / travel
        }
    };
    let raw = (value - range_start) / (range_end - range_start);
    if raw.is_finite() {
        raw.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Sample `source`, map to animation time for `follow`, seek `instance` to
/// that time, and apply it at full mix.
pub(crate) fn seek_and_apply_follow(
    instance: &mut LinearAnimationInstance,
    follow: &CoreHandle,
    source: Option<&CoreHandle>,
) {
    let Some((axis, range_unit, range_start, range_end)) = follow
        .with_downcast::<AnimationFollow, _>(|record| {
            (
                record.axis,
                record.range_unit,
                record.range_start,
                record.range_end,
            )
        })
    else {
        return;
    };
    let sample = match FollowAxis::from_u32(axis) {
        Some(axis) => sample_follow_source(source, axis),
        None => FollowSample::Unconstrained,
    };
    if matches!(sample, FollowSample::Frozen) {
        return;
    }
    let progress = follow_progress(
        sample,
        FollowRangeUnit::from_u32(range_unit),
        range_start,
        range_end,
    );
    let (start, end) = instance.follow_time_bounds();
    let time = start + (end - start) * progress;
    instance.set_time(time);
    instance.apply_follow(1.0);
}

impl CoreType for AnimationFollow {
    const TYPE_KEY: u16 = AnimationFollow::TYPE_KEY;
}

impl CoreObject for AnimationFollow {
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
            animation_id: self.animation_id,
            source_id: self.source_id,
            axis: self.axis,
            range_unit: self.range_unit,
            range_start: self.range_start,
            range_end: self.range_end,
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
            ANIMATION_ID_PROPERTY_KEY => self.animation_id = CoreUintType::deserialize(reader),
            SOURCE_ID_PROPERTY_KEY => self.source_id = CoreUintType::deserialize(reader),
            AXIS_PROPERTY_KEY => self.axis = CoreUintType::deserialize(reader),
            RANGE_UNIT_PROPERTY_KEY => self.range_unit = CoreUintType::deserialize(reader),
            RANGE_START_PROPERTY_KEY => self.range_start = CoreDoubleType::deserialize(reader),
            RANGE_END_PROPERTY_KEY => self.range_end = CoreDoubleType::deserialize(reader),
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

impl CoreRegistryObject for AnimationFollow {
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

impl CoreCapabilities for AnimationFollow {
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

#[cfg(test)]
#[path = "animation_follow_tests.rs"]
mod tests;
