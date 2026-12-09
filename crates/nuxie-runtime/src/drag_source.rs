//! Nuxie-owned drag source (`DragSource`, type 60007): a swipe gesture on a
//! `LayoutComponent` and a live position source for `AnimationFollow`.
//!
//! `DragSource` extends `Component` and attaches as a child of the dragged
//! element's `LayoutComponent`. It is not a `LayoutNodeProvider` or `Drawable`,
//! so it never joins layout children or draws, while inheriting collapse when
//! its box or any ancestor becomes `display: none`. Active only on CSS-mode
//! content: a file not in CSS mode keeps the record and it does nothing.
use crate::animation_follow::FollowAxis;
use crate::page_player::transition::NumberTransition;
use crate::source::{
    advance_flags::AdvanceFlags,
    advancing_component::{AdvancingComponent, QuietState},
    artboard::{Artboard, ObjectRef},
    component::Component,
    constraints::draggable_constraint::DraggableProxy,
    core::{
        Core, CoreHandle, CoreObject, CoreType, PropertySetterCompletion,
        binary_reader::BinaryReader,
        field_types::{
            core_bool_type::CoreBoolType, core_callback_type::CallbackData,
            core_double_type::CoreDoubleType, core_uint_type::CoreUintType,
        },
    },
    core_context::CoreContext,
    drawable::RuntimeDrawableOccurrence,
    generated::{
        component_base::ComponentBase,
        core_registry::{CoreCapabilities, CoreField, CoreRegistryObject},
        layout_component_base::LayoutComponentBase,
        node_base::NodeBase,
    },
    importers::import_stack::ImportStack,
    layout_component::LayoutComponent,
    math::vec2d::Vec2D,
    status_code::StatusCode,
    transform_component::TransformComponent,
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

/// Default distance in points a pointer must travel before a press becomes a
/// drag on a `DragSource` when the host has not set its own distance.
pub const DEFAULT_DRAG_START_DISTANCE_POINTS: f32 = 4.0;
/// Presented displacement from rest in points beyond which a box is still
/// out on a heard side and accepts a drag back toward rest.
const CATCH_RETURN_THRESHOLD_POINTS: f32 = 0.5;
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
/// armed direction. `object` names the dragged element (`LayoutComponent`)
/// within the artboard instance reached by `path` and `rows` (both empty for
/// the player's own artboard), matching `SceneObject`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwipeReport {
    pub object: ObjectRef,
    pub path: Vec<crate::RuntimeGeometryHitPathSegment>,
    pub rows: Vec<crate::RuntimeListRowKey>,
    pub direction: SwipeDirection,
}

impl SwipeReport {
    /// Name the swiped element as a `SceneObject` so a host or driver can
    /// resolve it inside the player's artboard tree.
    pub fn scene_object(&self) -> crate::page_player::SceneObject {
        crate::page_player::SceneObject {
            object: self.object,
            path: self.path.clone(),
            rows: self.rows.clone(),
        }
    }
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

/// Invert [`held_displacement`] so catching a box mid-spring-back continues
/// smoothly from its presented displacement without jumping, even past 64
/// points.
fn invert_held_displacement(presented: f32) -> f32 {
    let magnitude = presented.abs();
    if magnitude <= SWIPE_THRESHOLD_POINTS {
        presented
    } else {
        presented.signum()
            * (SWIPE_THRESHOLD_POINTS
                + (magnitude - SWIPE_THRESHOLD_POINTS) / SWIPE_PAST_RESISTANCE)
    }
}

/// Decide once, when pointer movement crosses the start distance, whether a
/// `DragSource` takes the drag: motion must be strictly more along its axis
/// than across, and either go toward a heard side or return toward rest from
/// a heard side more than 0.5 points away.
fn accepts_drag_start(
    axis_delta: f32,
    other_delta: f32,
    presented: f32,
    armed_positive: bool,
    armed_negative: bool,
) -> bool {
    if axis_delta.abs() <= other_delta.abs() {
        return false;
    }
    let toward_positive = axis_delta > 0.0;
    let toward_negative = axis_delta < 0.0;
    let positive_ok = armed_positive
        && (toward_positive || (presented > CATCH_RETURN_THRESHOLD_POINTS && toward_negative));
    let negative_ok = armed_negative
        && (toward_negative || (presented < -CATCH_RETURN_THRESHOLD_POINTS && toward_positive));
    positive_ok || negative_ok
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
    /// Whether a pointer drag is currently holding this source.
    is_dragging: bool,
    /// Running return-to-rest transition driven by the parent box's
    /// `PropertyTransition` on `x` (13) or `y` (14).
    spring_back: Option<NumberTransition>,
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
            is_dragging: false,
            spring_back: None,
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

    /// Whether a spring-back transition is currently running on this source.
    pub fn is_springing_back(&self) -> bool {
        self.spring_back.is_some()
    }

    /// Whether a reducible spring-back transition is currently running on this
    /// source (and therefore lands at once under Reduce Motion).
    pub(crate) fn has_reducible_spring_back(&self) -> bool {
        self.spring_back
            .as_ref()
            .is_some_and(|transition| transition.lands_under_reduce_motion(true))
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
        !LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&parent)
    }

    /// Draggable proxy registered with the state machine's listener provider.
    pub(crate) fn draggables(&self, owner: &CoreHandle) -> Vec<Box<dyn DraggableProxy>> {
        if !self.is_css_mode() {
            return Vec::new();
        }
        let Some(parent) = self.parent_layout_box() else {
            return Vec::new();
        };
        vec![Box::new(DragSourceProxy::new(
            owner.clone(),
            RuntimeDrawableOccurrence::Authored(parent),
        ))]
    }

    /// Write the live presented displacement on `owner` and push it to the
    /// parent `LayoutComponent`'s held drag offset without touching `x`/`y`.
    fn set_displacement_occurrence(owner: &CoreHandle, value: f32) {
        let update = owner
            .with_downcast_mut::<Self, _>(|drag| {
                let axis = drag.follow_axis()?;
                let parent = drag.parent_layout_box()?;
                if drag.displacement.to_bits() == value.to_bits() {
                    return None;
                }
                drag.displacement = value;
                Some((parent, axis))
            })
            .flatten();
        if let Some((parent, axis)) = update {
            Self::write_parent_offset(&parent, axis, value);
        }
    }

    fn write_parent_offset(parent: &CoreHandle, axis: FollowAxis, value: f32) -> bool {
        let changed = parent
            .with_mut(|object| {
                object
                    .as_layout_component_mut()
                    .is_some_and(|layout| layout.set_drag_offset_axis(axis, value))
            })
            .unwrap_or(false);
        if changed {
            TransformComponent::mark_transform_dirty_occurrence(parent);
        }
        changed
    }

    /// End an active drag and spring back to rest (`0.0`) using the parent
    /// box's `PropertyTransition` on `x` (13) or `y` (14), or return at once
    /// if none is attached or if Reduce Motion lands a reducible transition.
    fn begin_spring_back_occurrence(owner: &CoreHandle, reduce_motion: bool) {
        let state = owner
            .with_downcast_mut::<Self, _>(|drag| {
                drag.is_dragging = false;
                let axis = drag.follow_axis()?;
                let parent = drag.parent_layout_box()?;
                let start = drag.displacement;
                if start == 0.0 {
                    drag.spring_back = None;
                    return Some((parent, axis, None, 0.0));
                }
                Some((parent, axis, Some(start), start))
            })
            .flatten();
        let Some((parent, axis, start, _)) = state else {
            return;
        };
        let Some(start) = start else {
            Self::write_parent_offset(&parent, axis, 0.0);
            return;
        };
        let property_key = match axis {
            FollowAxis::X => NodeBase::X_PROPERTY_KEY,
            FollowAxis::Y => NodeBase::Y_PROPERTY_KEY,
        };
        if let Some(transition) =
            NumberTransition::start(&parent, property_key, start, 0.0, reduce_motion)
        {
            let initial = transition.value();
            owner.with_downcast_mut::<Self, _>(|drag| {
                drag.spring_back = Some(transition);
                drag.displacement = initial;
            });
            Self::write_parent_offset(&parent, axis, initial);
        } else {
            owner.with_downcast_mut::<Self, _>(|drag| {
                drag.spring_back = None;
                drag.displacement = 0.0;
            });
            Self::write_parent_offset(&parent, axis, 0.0);
        }
    }

    /// Land a running reducible spring-back at rest (`0.0`) when Reduce Motion
    /// is active. Returns whether a spring-back landed.
    pub(crate) fn land_reducible_spring_back_occurrence(owner: &CoreHandle) -> bool {
        let landed = owner
            .with_downcast_mut::<Self, _>(|drag| {
                if !drag.has_reducible_spring_back() {
                    return None;
                }
                drag.spring_back = None;
                drag.displacement = 0.0;
                Some((drag.parent_layout_box()?, drag.follow_axis()?))
            })
            .flatten();
        if let Some((parent, axis)) = landed {
            Self::write_parent_offset(&parent, axis, 0.0);
            true
        } else {
            false
        }
    }

    /// Clear any active drag, spring-back, and held offset on the parent box
    /// (called on drop, collapse, leaving, or axis change).
    pub(crate) fn clear_parent_offset_occurrence(owner: &CoreHandle) {
        let cleared = owner
            .with_downcast_mut::<Self, _>(|drag| {
                drag.is_dragging = false;
                drag.spring_back = None;
                drag.displacement = 0.0;
                Some((drag.parent_layout_box()?, drag.follow_axis()?))
            })
            .flatten();
        if let Some((parent, axis)) = cleared {
            Self::write_parent_offset(&parent, axis, 0.0);
        }
    }

    /// Return this drag source's live drag displacement and spring-back to
    /// rest for `SceneWriter::reset`, leaving authored properties untouched.
    /// Every field is named below so a field added later fails to compile
    /// until its reset behavior is decided. Returns whether any live state or
    /// held offset was cleared.
    pub(crate) fn reset_in_place_occurrence(owner: &CoreHandle) -> bool {
        let update = owner.with_downcast_mut::<Self, _>(|drag| {
            let Self {
                component: _,
                axis: _,
                armed_positive: _,
                armed_negative: _,
                travel: _,
                displacement,
                is_dragging,
                spring_back,
            } = drag;
            let changed = *displacement != 0.0 || *is_dragging || spring_back.is_some();
            *displacement = 0.0;
            *is_dragging = false;
            *spring_back = None;
            (changed, drag.parent_layout_box(), drag.follow_axis())
        });
        let Some((changed, parent, axis)) = update else {
            return false;
        };
        let mut offset_changed = false;
        if let (Some(parent), Some(axis)) = (parent, axis) {
            offset_changed = Self::write_parent_offset(&parent, axis, 0.0);
        }
        changed || offset_changed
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
            let old_axis = record.follow_axis();
            let parent = record.parent_layout_box();
            record.axis = value;
            record.is_dragging = false;
            record.spring_back = None;
            record.displacement = 0.0;
            if let (Some(parent), Some(axis)) = (parent, old_axis) {
                Self::write_parent_offset(&parent, axis, 0.0);
            }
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
        let active = owner
            .with_downcast::<Self, _>(Self::is_active)
            .unwrap_or(false);
        if !active {
            let needs_clear = owner
                .with_downcast::<Self, _>(|drag| {
                    drag.displacement != 0.0 || drag.is_dragging || drag.spring_back.is_some()
                })
                .unwrap_or(false);
            if needs_clear {
                Self::clear_parent_offset_occurrence(owner);
            }
            return false;
        }
        if !flags.contains(AdvanceFlags::ADVANCE_NESTED) {
            return false;
        }
        let step = owner
            .with_downcast_mut::<Self, _>(|drag| {
                let transition = drag.spring_back.as_mut()?;
                let (value, done) = transition.advance(elapsed_seconds);
                drag.displacement = value;
                if done {
                    drag.spring_back = None;
                }
                Some((drag.parent_layout_box(), drag.follow_axis(), value, !done))
            })
            .flatten();
        let Some((parent, axis, value, still_running)) = step else {
            return false;
        };
        if let (Some(parent), Some(axis)) = (parent, axis) {
            Self::write_parent_offset(&parent, axis, value);
        }
        still_running
    }
}

struct DragSourceProxy {
    source: CoreHandle,
    hittable: RuntimeDrawableOccurrence,
    /// The single pointer id that owns the current press or drag, if any.
    /// Presses, moves, lifts, and cancels from any other pointer are ignored
    /// until the owner finishes.
    owner_pointer: Option<i32>,
    press_position: Vec2D,
    is_dragging: bool,
    /// Raw finger offset matching the box's presented displacement when this
    /// drag started (0 when starting from rest).
    catch_origin: f32,
    finger_delta: f32,
    reduce_motion: bool,
    pending_swipe: Option<SwipeReport>,
}

impl DragSourceProxy {
    fn new(source: CoreHandle, hittable: RuntimeDrawableOccurrence) -> Self {
        Self {
            source,
            hittable,
            owner_pointer: None,
            press_position: Vec2D::default(),
            is_dragging: false,
            catch_origin: 0.0,
            finger_delta: 0.0,
            reduce_motion: false,
            pending_swipe: None,
        }
    }

    fn drag_with_start_distance(
        &mut self,
        mouse_position: Vec2D,
        _time_stamp: f32,
        start_distance: f32,
    ) -> bool {
        let info = self
            .source
            .with_downcast::<DragSource, _>(|drag| {
                if !drag.is_active() {
                    return None;
                }
                Some((
                    drag.follow_axis()?,
                    drag.armed_positive(),
                    drag.armed_negative(),
                    drag.displacement(),
                ))
            })
            .flatten();
        let Some((axis, armed_positive, armed_negative, presented)) = info else {
            if self.is_dragging {
                self.is_dragging = false;
                self.catch_origin = 0.0;
                self.finger_delta = 0.0;
                DragSource::clear_parent_offset_occurrence(&self.source);
            }
            self.owner_pointer = None;
            return false;
        };
        let delta = mouse_position - self.press_position;
        let (axis_delta, other_delta) = match axis {
            FollowAxis::X => (delta.x, delta.y),
            FollowAxis::Y => (delta.y, delta.x),
        };
        if !self.is_dragging {
            let travel = axis_delta.abs().max(other_delta.abs());
            let threshold = if start_distance.is_finite() && start_distance >= 0.0 {
                start_distance
            } else {
                DEFAULT_DRAG_START_DISTANCE_POINTS
            };
            if travel == 0.0 || travel < threshold {
                return false;
            }
            if !accepts_drag_start(
                axis_delta,
                other_delta,
                presented,
                armed_positive,
                armed_negative,
            ) {
                // Decide once at the start distance: drop ownership so anything
                // behind this box receives the pointer instead.
                self.owner_pointer = None;
                return false;
            }
            self.is_dragging = true;
            self.catch_origin = invert_held_displacement(presented);
            self.source.with_downcast_mut::<DragSource, _>(|drag| {
                drag.is_dragging = true;
                drag.spring_back = None;
            });
        }
        let finger_position = self.catch_origin + axis_delta;
        self.finger_delta = finger_position;
        DragSource::set_displacement_occurrence(&self.source, held_displacement(finger_position));
        true
    }
}

impl DraggableProxy for DragSourceProxy {
    fn is_opaque(&self) -> bool {
        false
    }

    fn claims_on_press(&self) -> bool {
        false
    }

    fn takes_drag(&self) -> bool {
        self.source
            .with_downcast::<DragSource, _>(DragSource::is_active)
            .unwrap_or(false)
    }

    fn cancels_on_exit(&self) -> bool {
        true
    }

    fn single_pointer_owner(&self) -> bool {
        true
    }

    fn has_active_drag(&self) -> bool {
        self.owner_pointer.is_some() || self.is_dragging
    }

    fn take_swipe(&mut self) -> Option<SwipeReport> {
        self.pending_swipe.take()
    }

    fn set_reduce_motion(&mut self, on: bool) {
        self.reduce_motion = on;
    }

    fn hittable(&self) -> Option<RuntimeDrawableOccurrence> {
        Some(self.hittable.clone())
    }

    fn start_drag_for_pointer(
        &mut self,
        pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
    ) -> bool {
        if let Some(owner) = self.owner_pointer {
            if owner != pointer_id {
                return false;
            }
            if self.is_dragging {
                self.cancel_drag_for_pointer(owner, mouse_position, time_stamp);
            }
        }
        if !self.takes_drag() {
            self.owner_pointer = None;
            return false;
        }
        self.owner_pointer = Some(pointer_id);
        self.press_position = mouse_position;
        self.is_dragging = false;
        self.catch_origin = 0.0;
        self.finger_delta = 0.0;
        self.pending_swipe = None;
        true
    }

    fn drag_for_pointer(
        &mut self,
        pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
        drag_start_distance: f32,
    ) -> bool {
        if self.owner_pointer != Some(pointer_id) {
            return false;
        }
        self.drag_with_start_distance(mouse_position, time_stamp, drag_start_distance)
    }

    fn end_drag_for_pointer(
        &mut self,
        pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
    ) -> bool {
        if self.owner_pointer != Some(pointer_id) {
            return false;
        }
        self.owner_pointer = None;
        self.end_drag(mouse_position, time_stamp)
    }

    fn cancel_drag_for_pointer(
        &mut self,
        pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
    ) -> bool {
        if self.owner_pointer != Some(pointer_id) {
            return false;
        }
        self.owner_pointer = None;
        self.cancel_drag(mouse_position, time_stamp)
    }

    fn cancel_active_drag(&mut self) -> bool {
        let Some(owner) = self.owner_pointer else {
            return false;
        };
        self.cancel_drag_for_pointer(owner, Vec2D::default(), 0.0)
    }

    fn start_drag(&mut self, mouse_position: Vec2D, _time_stamp: f32) -> bool {
        if self.is_dragging {
            self.is_dragging = false;
            self.catch_origin = 0.0;
            self.finger_delta = 0.0;
            self.pending_swipe = None;
            DragSource::begin_spring_back_occurrence(&self.source, self.reduce_motion);
        }
        if !self.takes_drag() {
            return false;
        }
        self.press_position = mouse_position;
        self.is_dragging = false;
        self.catch_origin = 0.0;
        self.finger_delta = 0.0;
        self.pending_swipe = None;
        true
    }

    fn drag(&mut self, mouse_position: Vec2D, time_stamp: f32) -> bool {
        self.drag_with_start_distance(
            mouse_position,
            time_stamp,
            DEFAULT_DRAG_START_DISTANCE_POINTS,
        )
    }

    fn end_drag(&mut self, _mouse_position: Vec2D, _time_stamp: f32) -> bool {
        if !self.is_dragging {
            return false;
        }
        self.is_dragging = false;
        self.catch_origin = 0.0;
        let finger_delta = self.finger_delta;
        self.finger_delta = 0.0;
        if finger_delta.abs() >= SWIPE_THRESHOLD_POINTS {
            let swipe = self
                .source
                .with_downcast::<DragSource, _>(|drag| {
                    if !drag.is_active() {
                        return None;
                    }
                    let axis = drag.follow_axis()?;
                    let positive = finger_delta > 0.0;
                    let armed = if positive {
                        drag.armed_positive()
                    } else {
                        drag.armed_negative()
                    };
                    if !armed {
                        return None;
                    }
                    let direction = match (axis, positive) {
                        (FollowAxis::X, true) => SwipeDirection::Right,
                        (FollowAxis::X, false) => SwipeDirection::Left,
                        (FollowAxis::Y, true) => SwipeDirection::Down,
                        (FollowAxis::Y, false) => SwipeDirection::Up,
                    };
                    let parent = drag.parent_layout_box()?;
                    let artboard = drag.component.artboard_handle()?;
                    let object = artboard
                        .with_downcast::<Artboard, _>(|artboard| artboard.command_name_of(&parent))
                        .flatten()?;
                    Some(SwipeReport {
                        object,
                        path: Vec::new(),
                        rows: Vec::new(),
                        direction,
                    })
                })
                .flatten();
            self.pending_swipe = swipe;
        }
        DragSource::begin_spring_back_occurrence(&self.source, self.reduce_motion);
        true
    }

    fn cancel_drag(&mut self, _mouse_position: Vec2D, _time_stamp: f32) -> bool {
        self.pending_swipe = None;
        if !self.is_dragging {
            return false;
        }
        self.is_dragging = false;
        self.catch_origin = 0.0;
        self.finger_delta = 0.0;
        DragSource::begin_spring_back_occurrence(&self.source, self.reduce_motion);
        true
    }
}

impl AdvancingComponent for DragSource {
    fn advance_component(&mut self, _elapsed_seconds: f32, _flags: AdvanceFlags) -> bool {
        self.spring_back.is_some()
    }

    fn quiet_state(&self) -> QuietState {
        if self.spring_back.is_some() {
            QuietState::Busy
        } else {
            QuietState::Quiet
        }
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

#[cfg(test)]
#[path = "drag_source_tests.rs"]
mod tests;
