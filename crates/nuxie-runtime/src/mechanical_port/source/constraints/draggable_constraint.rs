use std::{
    cell::{Cell, RefCell},
    ops::{Deref, DerefMut},
    rc::Rc,
};

use crate::mechanical_port::source::{
    animation::{
        state_machine_instance::StateMachineInstance,
        state_machine_listener_single::StateMachineListenerSingle,
    },
    component::Component,
    core::{Core, CoreHandle},
    drawable::RuntimeDrawableOccurrence,
    generated::{
        component_base::ComponentBaseCallbacks,
        constraints::{
            constraint_base::ConstraintBaseCallbacks,
            draggable_constraint_base::{
                DraggableConstraintBase, DraggableConstraintBaseCallbacks,
            },
        },
    },
    gesture_click_phase::GestureClickPhase,
    listener_group::{HitTarget, ListenerGroup, ListenerGroupWithTargets},
    listener_type::ListenerType,
    math::vec2d::Vec2D,
    process_event_result::ProcessEventResult,
    scroll_event::ScrollEvent,
};

impl ComponentBaseCallbacks for DraggableConstraint {
    fn notify_property_changed(&mut self, property_key: u16) {
        Core::notify_property_changed(self, property_key);
    }
}

impl ConstraintBaseCallbacks for DraggableConstraint {
    fn notify_property_changed(&mut self, property_key: u16) {
        Core::notify_property_changed(self, property_key);
    }

    fn strength_changed(&mut self) {
        crate::mechanical_port::source::constraints::constraint::Constraint::strength_changed(self);
    }
}

impl DraggableConstraintBaseCallbacks for DraggableConstraint {
    fn notify_property_changed(&mut self, property_key: u16) {
        Core::notify_property_changed(self, property_key);
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DraggableConstraintDirection(u8);

#[allow(non_upper_case_globals)]
impl DraggableConstraintDirection {
    pub const Horizontal: Self = Self(0);
    pub const Vertical: Self = Self(1);
    pub const All: Self = Self(2);
}

impl From<u32> for DraggableConstraintDirection {
    fn from(value: u32) -> Self {
        Self(value as u8)
    }
}

pub trait DraggableProxy {
    fn is_opaque(&self) -> bool {
        false
    }
    fn start_drag(&mut self, mouse_position: Vec2D, time_stamp: f32) -> bool;
    fn drag(&mut self, mouse_position: Vec2D, time_stamp: f32) -> bool;
    fn end_drag(&mut self, mouse_position: Vec2D, time_stamp: f32) -> bool;
    /// End a drag by cancel or pointer exit rather than a user lift. Defaults
    /// to `end_drag` for scroll constraints; `DragSource` returns to rest
    /// without reporting a swipe.
    fn cancel_drag(&mut self, mouse_position: Vec2D, time_stamp: f32) -> bool {
        self.end_drag(mouse_position, time_stamp)
    }
    /// Whether `ListenerGroup::release_event` (pointer exit) should cancel an
    /// active drag on this proxy.
    fn cancels_on_exit(&self) -> bool {
        false
    }
    /// Whether this proxy tracks one owning pointer at a time and ignores
    /// presses, moves, lifts, and cancels from other pointers while held.
    fn single_pointer_owner(&self) -> bool {
        false
    }
    fn start_drag_for_pointer(
        &mut self,
        _pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
    ) -> bool {
        self.start_drag(mouse_position, time_stamp)
    }
    fn drag_for_pointer(
        &mut self,
        _pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
        _drag_start_distance: f32,
    ) -> bool {
        self.drag(mouse_position, time_stamp)
    }
    fn end_drag_for_pointer(
        &mut self,
        _pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
    ) -> bool {
        self.end_drag(mouse_position, time_stamp)
    }
    fn cancel_drag_for_pointer(
        &mut self,
        _pointer_id: i32,
        mouse_position: Vec2D,
        time_stamp: f32,
    ) -> bool {
        self.cancel_drag(mouse_position, time_stamp)
    }
    /// Cancel whichever pointer currently owns an active drag on this proxy
    /// (used when all pointers are released without a specific pointer id).
    fn cancel_active_drag(&mut self) -> bool {
        false
    }
    /// Whether this proxy currently holds an active press or drag gesture.
    fn has_active_drag(&self) -> bool {
        false
    }
    /// Take the swipe report produced by the preceding `end_drag`, if any.
    fn take_swipe(&mut self) -> Option<crate::drag_source::SwipeReport> {
        None
    }
    /// Sync the player's Reduce Motion preference into proxies that spring back.
    fn set_reduce_motion(&mut self, _on: bool) {}
    fn wants_scroll(&mut self, _event: &ScrollEvent) -> bool {
        false
    }
    fn accepts_scroll(&mut self) -> bool {
        false
    }
    fn cancel_scroll(&mut self) {}
    fn is_scroll_gesture_active(&mut self) -> bool {
        false
    }
    fn has_active_scroll_motion(&mut self) -> bool {
        self.is_scroll_gesture_active()
    }
    fn scroll(&mut self, _event: &ScrollEvent, _time_stamp: f32) -> bool {
        false
    }
    fn hittable(&self) -> Option<RuntimeDrawableOccurrence>;
    /// Whether the proxy handles a drag: a scroll that is not interactive
    /// does not (docs/CSS_LAYOUT.md, 4.5).
    fn takes_drag(&self) -> bool {
        true
    }
    /// Whether a press takes the drag at once, as a scroll bar's thumb and
    /// track do. A scroll takes it only when it starts to scroll, so a
    /// drag across an inner scroll goes to the one around it.
    fn claims_on_press(&self) -> bool {
        true
    }
}

#[derive(Default)]
pub struct DraggableConstraint {
    pub base: DraggableConstraintBase,
}

impl Deref for DraggableConstraint {
    type Target = DraggableConstraintBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl DerefMut for DraggableConstraint {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl DraggableConstraint {
    /// Write the strength, then mark the parent dirty once this constraint
    /// is no longer borrowed: the parent's dirt reaches the constraint.
    pub(crate) fn set_strength_occurrence(owner: &CoreHandle, value: f32) -> bool {
        use crate::mechanical_port::source::generated::constraints::constraint_base::ConstraintBase;
        let Some(changed) = owner
            .with_mut(|object| {
                object
                    .as_draggable_constraint_mut()
                    .map(|constraint| constraint.base.base.base.set_strength_value(value))
            })
            .flatten()
        else {
            return false;
        };
        if changed {
            super::constraint::Constraint::mark_constraint_dirty_occurrence(owner);
            owner.notify_property_changed(ConstraintBase::STRENGTH_PROPERTY_KEY);
        }
        true
    }

    pub fn copy(&mut self, object: &Self, callbacks: &mut impl DraggableConstraintBaseCallbacks) {
        self.base.copy(&object.base, callbacks);
    }

    pub fn deserialize(
        &mut self,
        property_key: u16,
        reader: &mut crate::mechanical_port::source::core::binary_reader::BinaryReader<'_>,
        callbacks: &mut impl DraggableConstraintBaseCallbacks,
    ) -> bool {
        self.base.deserialize(property_key, reader, callbacks)
    }

    pub fn direction(&self) -> DraggableConstraintDirection {
        DraggableConstraintDirection::from(self.direction_value())
    }

    pub fn constrains_horizontal(&self) -> bool {
        matches!(
            self.direction(),
            DraggableConstraintDirection::Horizontal | DraggableConstraintDirection::All
        )
    }

    pub fn constrains_vertical(&self) -> bool {
        matches!(
            self.direction(),
            DraggableConstraintDirection::Vertical | DraggableConstraintDirection::All
        )
    }

    pub fn listener_groups(
        constraint: CoreHandle,
        draggables: Vec<Box<dyn DraggableProxy>>,
    ) -> Vec<ListenerGroupWithTargets> {
        let mut result = Vec::new();
        for drag_proxy in draggables {
            let mut listener = StateMachineListenerSingle::default();
            if listener
                .base
                .set_listener_type_value_value(ListenerType::ComponentProvided as u32)
            {
                use crate::mechanical_port::source::generated::animation::state_machine_listener_single_base::{StateMachineListenerSingleBase, StateMachineListenerSingleBaseCallbacks};
                crate::mechanical_port::source::core::CoreObject::core_mut(&mut listener)
                    .notify_property_changed(
                        StateMachineListenerSingleBase::LISTENER_TYPE_VALUE_PROPERTY_KEY,
                    );
            }
            let Some(listener) = constraint.insert_sibling(listener) else {
                continue;
            };
            let target = drag_proxy
                .hittable()
                .map(|hittable| HitTarget::new(hittable, drag_proxy.is_opaque()));
            let listener_group =
                DraggableConstraintListenerGroup::new(listener, constraint.clone(), drag_proxy);
            if let Some(target) = target {
                result.push(ListenerGroupWithTargets::new(
                    Box::new(listener_group),
                    vec![Box::new(target)],
                ));
            }
        }
        result
    }
}

pub struct DraggableConstraintListenerGroup {
    base: ListenerGroup,
    constraint: CoreHandle,
    draggable: Rc<RefCell<Box<dyn DraggableProxy>>>,
    scrolling_pointer_id: Cell<i32>,
    /// The drag is CSS content's (docs/CSS_LAYOUT.md, 4.5): it goes to the
    /// innermost drag handler, and once it starts, the press's taps and
    /// clicks are cancelled.
    in_css: Cell<bool>,
}

impl DraggableConstraintListenerGroup {
    pub fn new(
        listener: CoreHandle,
        constraint: CoreHandle,
        draggable: Box<dyn DraggableProxy>,
    ) -> Self {
        Self {
            base: ListenerGroup::new(listener),
            constraint,
            draggable: Rc::new(RefCell::new(draggable)),
            scrolling_pointer_id: Cell::new(-1),
            in_css: Cell::new(false),
        }
    }

    pub fn constraint_handle(&self) -> CoreHandle {
        self.constraint.clone()
    }
    pub fn enable(&self, _pointer_id: i32) {}
    pub fn tracked_pointer_ids(&self) -> Vec<i32> {
        self.base.tracked_pointer_ids()
    }
    pub fn has_tracked_pointers(&self) -> bool {
        self.base.has_tracked_pointers() || self.scrolling_pointer_id.get() != -1
    }
    pub fn cancel_pointer(&self, id: i32, position: Vec2D, timestamp: f32) -> bool {
        let was_down = self
            .base
            .find_pointer_data(id)
            .is_some_and(|pointer| pointer.phase.get() == GestureClickPhase::Down);
        let mut was_dragging = self.base.cancel_pointer(id, position, timestamp);
        if was_down || self.scrolling_pointer_id.get() == id {
            self.draggable
                .borrow_mut()
                .cancel_drag_for_pointer(id, position, timestamp);
            if self.scrolling_pointer_id.get() == id {
                self.scrolling_pointer_id.set(-1);
                was_dragging = true;
            }
        }
        was_dragging
    }
    pub fn disable(&self, _pointer_id: i32) {}
    pub fn reset(&self, pointer_id: i32) {
        self.base.reset(pointer_id);
    }
    pub fn release_event(&self, pointer_id: i32) {
        if self.draggable.borrow().cancels_on_exit() {
            let was_down = self
                .base
                .find_pointer_data(pointer_id)
                .is_some_and(|pointer| pointer.phase.get() == GestureClickPhase::Down);
            if was_down || self.scrolling_pointer_id.get() == pointer_id {
                self.draggable.borrow_mut().cancel_drag_for_pointer(
                    pointer_id,
                    Vec2D::default(),
                    0.0,
                );
                if self.scrolling_pointer_id.get() == pointer_id {
                    self.scrolling_pointer_id.set(-1);
                }
            }
        }
        self.base.release_event(pointer_id);
    }
    pub fn release_all_pointers(&self) {
        for pointer_id in self.tracked_pointer_ids() {
            self.release_event(pointer_id);
        }
        if self.draggable.borrow().cancels_on_exit() {
            self.draggable.borrow_mut().cancel_active_drag();
            self.scrolling_pointer_id.set(-1);
        }
    }
    pub fn has_active_drag(&self) -> bool {
        self.draggable.borrow().has_active_drag()
    }
    pub fn resets_with_subtree(&self) -> bool {
        self.draggable.borrow().cancels_on_exit()
    }
    pub fn hover(&self, pointer_id: i32) {
        self.base.hover(pointer_id);
    }
    pub fn is_consumed(&self) -> bool {
        self.base.is_consumed()
    }
    pub fn constraint(&self) -> CoreHandle {
        self.constraint.clone()
    }
    pub fn scroll_proxy(&self) -> Option<Rc<RefCell<Box<dyn DraggableProxy>>>> {
        Some(self.draggable.clone())
    }
    pub fn mark_in_css(&self) {
        self.in_css.set(true);
    }
    /// `ListenerGroupBehavior::forget_tree_facts`.
    pub fn forget_tree_facts(&self) {
        self.in_css.set(false);
    }
    #[cfg(test)]
    pub(crate) fn in_css(&self) -> bool {
        self.in_css.get()
    }
    pub fn takes_drag(&self) -> bool {
        self.draggable.borrow().takes_drag()
    }
    pub fn can_early_out(&self, _drawable: &Component) -> bool {
        false
    }
    pub fn needs_down_listener(&self, _drawable: &Component) -> bool {
        true
    }
    pub fn needs_up_listener(&self, _drawable: &Component) -> bool {
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn process_event(
        &self,
        component: &RuntimeDrawableOccurrence,
        position: Vec2D,
        pointer_id: i32,
        hit_event: ListenerType,
        button: crate::mechanical_port::source::pointer_button::PointerButton,
        can_hit: bool,
        time_stamp: f32,
        state_machine_instance: &mut StateMachineInstance,
    ) -> ProcessEventResult {
        use crate::mechanical_port::source::pointer_button::PointerButton;
        if matches!(hit_event, ListenerType::Down | ListenerType::Up)
            && button != PointerButton::Primary
        {
            return ProcessEventResult::None;
        }
        let pointer = self.base.pointer_data(pointer_id);
        let previous_phase = pointer.phase.get();
        self.base.process_event(
            component,
            position,
            pointer_id,
            hit_event,
            button,
            can_hit,
            time_stamp,
            state_machine_instance,
        );
        let phase = pointer.phase.get();
        self.draggable
            .borrow_mut()
            .set_reduce_motion(state_machine_instance.reduce_motion());
        let single_owner = self.draggable.borrow().single_pointer_owner();
        if previous_phase == GestureClickPhase::Down
            && matches!(phase, GestureClickPhase::Clicked | GestureClickPhase::Out)
        {
            if hit_event == ListenerType::Up {
                self.draggable
                    .borrow_mut()
                    .end_drag_for_pointer(pointer_id, position, time_stamp);
                if let Some(swipe) = self.draggable.borrow_mut().take_swipe() {
                    state_machine_instance.record_swipe(swipe);
                }
            } else {
                self.draggable
                    .borrow_mut()
                    .cancel_drag_for_pointer(pointer_id, position, time_stamp);
            }
            if self.scrolling_pointer_id.get() == pointer_id {
                state_machine_instance.drag_end(
                    position,
                    time_stamp,
                    pointer_id,
                    PointerButton::Primary,
                );
                self.scrolling_pointer_id.set(-1);
                return ProcessEventResult::Scroll;
            }
        } else if single_owner
            && previous_phase == GestureClickPhase::Down
            && phase == GestureClickPhase::Down
            && hit_event == ListenerType::Down
        {
            // A fresh Down from a pointer already in Down phase (for example
            // after a dropped Up) ends any drag that pointer held into
            // spring-back without reporting a swipe, then starts a fresh press.
            self.draggable
                .borrow_mut()
                .cancel_drag_for_pointer(pointer_id, position, time_stamp);
            if self.scrolling_pointer_id.get() == pointer_id {
                state_machine_instance.drag_end(
                    position,
                    time_stamp,
                    pointer_id,
                    PointerButton::Primary,
                );
                self.scrolling_pointer_id.set(-1);
            }
            self.draggable
                .borrow_mut()
                .start_drag_for_pointer(pointer_id, position, time_stamp);
        } else if previous_phase != GestureClickPhase::Down && phase == GestureClickPhase::Down {
            if self.in_css.get() && self.draggable.borrow().claims_on_press() {
                use crate::mechanical_port::source::listener_group::ListenerGroupBehavior;
                let me = ListenerGroupBehavior::identity(self);
                state_machine_instance.claim_css_drag(pointer_id, me, position, time_stamp);
            }
            let started = self
                .draggable
                .borrow_mut()
                .start_drag_for_pointer(pointer_id, position, time_stamp);
            self.constraint.with_downcast_mut::<
                crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                _,
            >(|constraint| {
                if let Some(physics) = constraint.physics() {
                    physics.with_mut(|object| {
                        crate::mechanical_port::source::constraints::scrolling::scroll_physics::from_core_mut(object)
                            .expect("ScrollPhysics-derived occurrence")
                            .physics_mut()
                            .set_pointer_time(state_machine_instance.pointer_scroll_clock().then_some(time_stamp));
                    });
                }
            });
            if !single_owner || started {
                self.scrolling_pointer_id.set(-1);
            }
        } else if hit_event == ListenerType::Move && phase == GestureClickPhase::Down {
            use crate::mechanical_port::source::listener_group::ListenerGroupBehavior;
            let me = ListenerGroupBehavior::identity(self);
            let in_css = self.in_css.get();
            if in_css && state_machine_instance.css_drag_owned_by_other(pointer_id, me) {
                return ProcessEventResult::None;
            }
            let has_dragged = self.draggable.borrow_mut().drag_for_pointer(
                pointer_id,
                position,
                time_stamp,
                state_machine_instance.drag_start_distance(),
            );
            if has_dragged {
                if self.scrolling_pointer_id.get() != pointer_id {
                    // In CSS content the innermost drag handler to start
                    // takes the drag, and the press stops being a tap
                    // (docs/CSS_LAYOUT.md, 4.5).
                    if in_css {
                        state_machine_instance.claim_css_drag(pointer_id, me, position, time_stamp);
                        // The host hears that this press is no longer a
                        // tap, from the engine's own decision.
                        state_machine_instance.record_scroll_taken(pointer_id);
                    }
                    state_machine_instance.drag_start(
                        position,
                        time_stamp,
                        in_css,
                        pointer_id,
                        PointerButton::Primary,
                    );
                }
                self.scrolling_pointer_id.set(pointer_id);
                return ProcessEventResult::Scroll;
            }
        }
        ProcessEventResult::None
    }
}
