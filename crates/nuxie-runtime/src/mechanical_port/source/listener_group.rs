use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use crate::mechanical_port::source::{
    animation::{
        listener_invocation::ListenerInvocation, state_machine_instance::StateMachineInstance,
    },
    component::Component,
    constraints::draggable_constraint::DraggableProxy,
    core::{Core, CoreHandle},
    drawable::RuntimeDrawableOccurrence,
    gesture_click_phase::GestureClickPhase,
    listener_type::ListenerType,
    math::vec2d::Vec2D,
    pointer_button::PointerButton,
    process_event_result::ProcessEventResult,
};

pub struct PointerData {
    pub is_hovered: Cell<bool>,
    pub is_prev_hovered: Cell<bool>,
    pub has_dragged: Cell<bool>,
    /// This pointer's last press landed here. Unlike `phase` it lasts past
    /// the lift, where a drag's end runs: by then a listener ahead of the
    /// drag listener has already left its press.
    took_press: Cell<bool>,
    pub phase: Cell<GestureClickPhase>,
    pub button: Cell<PointerButton>,
    previous_position: Cell<Vec2D>,
}

impl Default for PointerData {
    fn default() -> Self {
        Self {
            is_hovered: Cell::new(false),
            is_prev_hovered: Cell::new(false),
            has_dragged: Cell::new(false),
            took_press: Cell::new(false),
            phase: Cell::new(GestureClickPhase::Out),
            button: Cell::new(PointerButton::Primary),
            previous_position: Cell::new(Vec2D::new(0.0, 0.0)),
        }
    }
}

impl PointerData {
    pub fn previous_position(&self) -> Vec2D {
        self.previous_position.get()
    }
}

pub struct ListenerGroup {
    is_consumed: Cell<bool>,
    disabled_pointers: Cell<u32>,
    /// The group listens on CSS content, where a pointer's drag goes to the
    /// innermost drag handler (docs/CSS_LAYOUT.md, 4.5).
    in_css: Cell<bool>,
    listener: Option<CoreHandle>,
    pointers: RefCell<HashMap<i32, Rc<PointerData>>>,
    pointers_pool: RefCell<Vec<Rc<PointerData>>>,
}

impl ListenerGroup {
    pub fn new(listener: CoreHandle) -> Self {
        Self::new_optional(Some(listener))
    }

    pub fn new_optional(listener: Option<CoreHandle>) -> Self {
        Self {
            is_consumed: Cell::new(false),
            disabled_pointers: Cell::new(0),
            in_css: Cell::new(false),
            listener,
            pointers: RefCell::new(HashMap::new()),
            pointers_pool: RefCell::new(Vec::new()),
        }
    }

    pub fn pointer_data(&self, id: i32) -> Rc<PointerData> {
        self.pointers
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| {
                self.pointers_pool
                    .borrow_mut()
                    .pop()
                    .unwrap_or_else(|| Rc::new(PointerData::default()))
            })
            .clone()
    }

    pub fn consume(&self) {
        self.is_consumed.set(true);
    }

    pub fn hover(&self, id: i32) {
        let pointer = self.pointer_data(id);
        if pointer.phase.get() != GestureClickPhase::Disabled {
            pointer.is_hovered.set(true);
        }
    }

    pub fn reset(&self, pointer_id: i32) {
        let pointer = self.pointer_data(pointer_id);
        if pointer.phase.get() != GestureClickPhase::Disabled {
            self.is_consumed.set(false);
            pointer.is_prev_hovered.set(pointer.is_hovered.get());
            pointer.is_hovered.set(false);
        }
        if pointer.phase.get() == GestureClickPhase::Clicked {
            pointer.phase.set(GestureClickPhase::Out);
        }
    }

    pub fn find_pointer_data(&self, id: i32) -> Option<Rc<PointerData>> {
        self.pointers.borrow().get(&id).cloned()
    }

    pub fn tracked_pointer_ids(&self) -> Vec<i32> {
        self.pointers.borrow().keys().copied().collect()
    }

    pub fn has_tracked_pointers(&self) -> bool {
        !self.pointers.borrow().is_empty()
    }

    pub fn cancel_pointer(&self, pointer_id: i32, _position: Vec2D, _timestamp: f32) -> bool {
        let Some(pointer) = self.find_pointer_data(pointer_id) else {
            return false;
        };
        if matches!(
            pointer.phase.get(),
            GestureClickPhase::Disabled | GestureClickPhase::Out
        ) {
            return false;
        }
        let was_dragging =
            pointer.has_dragged.get() && pointer.phase.get() == GestureClickPhase::Down;
        pointer.phase.set(GestureClickPhase::Out);
        pointer.has_dragged.set(false);
        was_dragging
    }

    pub fn release_event(&self, pointer_id: i32) {
        if let Some(pointer) = self.pointers.borrow_mut().remove(&pointer_id) {
            if pointer.phase.get() == GestureClickPhase::Disabled
                && self.disabled_pointers.get() > 0
            {
                self.disabled_pointers.set(self.disabled_pointers.get() - 1);
            }
            pointer.is_hovered.set(false);
            pointer.is_prev_hovered.set(false);
            pointer.has_dragged.set(false);
            pointer.took_press.set(false);
            pointer.phase.set(GestureClickPhase::Out);
            pointer.previous_position.set(Vec2D::new(0.0, 0.0));
            self.pointers_pool.borrow_mut().push(pointer);
        }
    }

    /// Forget every tracked gesture without dispatching an event.
    pub fn release_all_pointers(&self) {
        loop {
            let pointer_id = self.pointers.borrow().keys().next().copied();
            let Some(pointer_id) = pointer_id else { break };
            self.release_event(pointer_id);
        }
    }

    pub fn enable(&self, pointer_id: i32) {
        let pointer = self.pointer_data(pointer_id);
        if pointer.phase.get() == GestureClickPhase::Disabled && self.disabled_pointers.get() > 0 {
            self.disabled_pointers.set(self.disabled_pointers.get() - 1);
        }
        pointer.phase.set(GestureClickPhase::Out);
    }

    pub fn disable(&self, pointer_id: i32) {
        let pointer = self.pointer_data(pointer_id);
        if pointer.phase.get() != GestureClickPhase::Disabled {
            self.disabled_pointers.set(self.disabled_pointers.get() + 1);
        }
        pointer.phase.set(GestureClickPhase::Disabled);
        self.consume();
    }

    pub fn is_pointer_disabled(&self, pointer_id: i32) -> bool {
        self.disabled_pointers.get() != 0
            && self
                .find_pointer_data(pointer_id)
                .is_some_and(|pointer| pointer.phase.get() == GestureClickPhase::Disabled)
    }

    pub fn is_pointer_hovered(&self, pointer_id: i32) -> bool {
        self.find_pointer_data(pointer_id)
            .is_some_and(|pointer| pointer.is_hovered.get())
    }

    pub fn is_consumed(&self) -> bool {
        self.is_consumed.get()
    }

    fn has_listener(&self, kind: ListenerType) -> bool {
        self.listener
            .as_ref()
            .and_then(|listener| {
                listener
                    .with(|listener| listener.state_machine_listener_has(kind))
                    .flatten()
            })
            .unwrap_or(false)
    }

    pub fn can_early_out(&self, _drawable: &Component) -> bool {
        !(self.has_listener(ListenerType::Enter)
            || self.has_listener(ListenerType::Exit)
            || self.has_listener(ListenerType::Move)
            || self.has_listener(ListenerType::Drag))
    }

    pub fn needs_down_listener(&self, _drawable: &Component) -> bool {
        self.has_listener(ListenerType::Down)
            || self.has_listener(ListenerType::Click)
            || self.has_listener(ListenerType::Drag)
    }

    pub fn needs_up_listener(&self, _drawable: &Component) -> bool {
        self.has_listener(ListenerType::Up)
            || self.has_listener(ListenerType::Click)
            || self.has_listener(ListenerType::Drag)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn process_event(
        &self,
        _component: &RuntimeDrawableOccurrence,
        position: Vec2D,
        pointer_id: i32,
        hit_event: ListenerType,
        button: PointerButton,
        can_hit: bool,
        time_stamp: f32,
        state_machine_instance: &mut StateMachineInstance,
    ) -> ProcessEventResult {
        let pointer = self.pointer_data(pointer_id);
        let previous_phase = pointer.phase.get();
        // The finger is over this element, whatever is drawn above it.
        let over_it = pointer.is_hovered.get();
        if !can_hit && pointer.is_hovered.get() {
            pointer.is_hovered.set(false);
        }

        let is_group_hovered = can_hit && pointer.is_hovered.get();
        let hover_change = pointer.is_prev_hovered.get() != is_group_hovered;
        if hover_change && is_group_hovered {
            pointer.previous_position.set(position);
        }

        if is_group_hovered {
            if hit_event == ListenerType::Down {
                if pointer.phase.get() != GestureClickPhase::Down {
                    pointer.phase.set(GestureClickPhase::Down);
                    pointer.button.set(button);
                }
            } else if hit_event == ListenerType::Up
                && pointer.phase.get() == GestureClickPhase::Down
                && pointer.button.get() == button
            {
                pointer.phase.set(GestureClickPhase::Clicked);
            }
        } else if (hit_event == ListenerType::Down || hit_event == ListenerType::Up)
            && (pointer.phase.get() != GestureClickPhase::Down || pointer.button.get() == button)
        {
            pointer.phase.set(GestureClickPhase::Out);
        }
        if hit_event == ListenerType::Down {
            pointer
                .took_press
                .set(pointer.phase.get() == GestureClickPhase::Down);
        }

        if previous_phase == GestureClickPhase::Down
            && matches!(
                pointer.phase.get(),
                GestureClickPhase::Clicked | GestureClickPhase::Out
            )
            && pointer.has_dragged.get()
        {
            state_machine_instance.drag_end(position, time_stamp, pointer_id, pointer.button.get());
            pointer.has_dragged.set(false);
        }

        let listener = self
            .listener
            .clone()
            .expect("base listener dispatch requires an authored listener");
        let mut should_perform_changes = false;
        let mut listener_type_matched = hit_event;
        let mut button_matched = button;
        let has_button = |kind, button| {
            listener
                .with(|value| {
                    value
                        .state_machine_listener_has_button(kind, button)
                        .unwrap_or(false)
                })
                .unwrap_or(false)
        };
        if hover_change {
            if is_group_hovered
                && state_machine_instance.listener_has(&listener, ListenerType::Enter)
            {
                should_perform_changes = true;
                listener_type_matched = ListenerType::Enter;
            } else if !is_group_hovered
                && state_machine_instance.listener_has(&listener, ListenerType::Exit)
            {
                should_perform_changes = true;
                listener_type_matched = ListenerType::Exit;
            }
        }
        if pointer.phase.get() == GestureClickPhase::Clicked
            && has_button(ListenerType::Click, pointer.button.get())
        {
            should_perform_changes = true;
            listener_type_matched = ListenerType::Click;
            button_matched = pointer.button.get();
        } else if (is_group_hovered || (over_it && self.hears_under_cover(hit_event, &pointer)))
            && has_button(hit_event, button)
        {
            should_perform_changes = true;
        }
        // In CSS content a drag another handler owns is not this one's
        // (docs/CSS_LAYOUT.md, 4.5).
        let me = ListenerGroupBehavior::identity(self);
        if pointer.phase.get() == GestureClickPhase::Down
            && has_button(ListenerType::Drag, pointer.button.get())
            && hit_event == ListenerType::Move
            && !(self.in_css.get()
                && state_machine_instance.css_drag_owned_by_other(pointer_id, me))
        {
            should_perform_changes = true;
            listener_type_matched = ListenerType::Drag;
            button_matched = pointer.button.get();
            if !pointer.has_dragged.get() {
                if self.in_css.get() {
                    state_machine_instance.claim_css_drag(pointer_id, me, position, time_stamp);
                }
                state_machine_instance.drag_start(
                    position,
                    time_stamp,
                    false,
                    pointer_id,
                    pointer.button.get(),
                );
                pointer.has_dragged.set(true);
            }
        }

        if should_perform_changes {
            state_machine_instance.perform_listener_changes(
                &listener,
                ListenerInvocation::pointer(
                    position,
                    pointer.previous_position.get(),
                    pointer_id,
                    listener_type_matched as u32,
                    time_stamp,
                    button_matched,
                ),
            );
            state_machine_instance.mark_needs_advance();
            self.consume();
            {
                use crate::mechanical_port::source::profiler::rive_profile;
                if rive_profile::global_listener_enabled() {
                    let artboard = state_machine_instance
                        .artboard()
                        .upgrade()
                        .expect("live listener Artboard");
                    let artboard_name =
                        artboard.with_artboard(|artboard| artboard.base.name().to_owned());
                    let listener_name = listener
                        .with(|object| {
                            object
                                .as_state_machine_listener()
                                .expect("StateMachineListener")
                                .base
                                .name()
                                .to_owned()
                        })
                        .expect("live listener");
                    rive_profile::record_global_listener_perform_change(
                        &artboard_name,
                        &state_machine_instance.name(),
                        &listener_name,
                        listener_type_matched as u32,
                        hit_event as u32,
                        pointer_id as u32,
                    );
                }
            }
        }
        pointer.previous_position.set(position);
        ProcessEventResult::Pointer
    }

    /// In CSS content a cover takes hover and new presses, not a gesture
    /// already held: an element that took the press still hears its drag's
    /// start and end (docs/CSS_LAYOUT.md, 4.5). They still need the finger
    /// over the element, as upstream's do. A drag's walk passes every element
    /// under the finger, so one that never took the press hears nothing here.
    /// Translated content keeps Rive's blocking.
    fn hears_under_cover(&self, event: ListenerType, pointer: &PointerData) -> bool {
        self.in_css.get()
            && pointer.took_press.get()
            && matches!(event, ListenerType::DragStart | ListenerType::DragEnd)
    }

    pub fn listener(&self) -> CoreHandle {
        self.listener
            .clone()
            .expect("an authored listener group retains its listener")
    }
}

pub struct HitTarget {
    component: RuntimeDrawableOccurrence,
    is_opaque: bool,
}

impl HitTarget {
    pub fn new(component: RuntimeDrawableOccurrence, is_opaque: bool) -> Self {
        Self {
            component,
            is_opaque,
        }
    }
    pub fn component(&self) -> RuntimeDrawableOccurrence {
        self.component.clone()
    }
    pub fn is_opaque(&self) -> bool {
        self.is_opaque
    }
}

pub trait ListenerGroupBehavior {
    fn is_pointer_disabled(&self, _pointer_id: i32) -> bool {
        false
    }
    fn is_pointer_hovered(&self, _pointer_id: i32) -> bool {
        false
    }
    fn listener_handle(&self) -> Option<CoreHandle> {
        None
    }
    /// Our layer (UNIV-7709): the pressable element a press group takes
    /// presses for, which has no listener object (animation/press_group.rs).
    fn press_element(&self) -> Option<CoreHandle> {
        None
    }
    /// Our layer (UNIV-7709): the tree element this group sits on: a listener
    /// group resolves its target id through `resolve`, and a press group
    /// returns its element directly.
    fn target_element(&self, _resolve: &dyn Fn(u32) -> Option<CoreHandle>) -> Option<CoreHandle> {
        None
    }
    /// Whether this group currently holds an active drag gesture that a
    /// subtree reset should drop.
    fn has_active_drag(&self) -> bool {
        false
    }
    fn pointer_button(&self, _id: i32) -> PointerButton {
        PointerButton::Primary
    }
    fn scroll_proxy(&self) -> Option<Rc<RefCell<Box<dyn crate::mechanical_port::source::constraints::draggable_constraint::DraggableProxy>>>>{
        None
    }
    /// Our layer (UNIV-8074): the constraint owning a component-provided
    /// draggable group, used to rebuild `TreeSources` lazily when the first
    /// command batch arrives.
    fn constraint_handle(&self) -> Option<CoreHandle> {
        None
    }
    /// Our layer (UNIV-8074): the text input owning a text-input group, used
    /// to rebuild `TreeSources` lazily when the first command batch arrives.
    fn text_input_handle(&self) -> Option<CoreHandle> {
        None
    }
    /// This group's identity, as the owner of a pointer's drag.
    fn identity(&self) -> usize {
        self as *const Self as *const () as usize
    }
    /// The group listens on CSS content (docs/CSS_LAYOUT.md, 4.5).
    fn mark_in_css(&self) {}
    /// Our layer (UNIV-7709): forget what the group learned of the tree it
    /// is on (its mark of CSS content), as a group is made knowing nothing
    /// of it. A machine that follows a batch calls it on each group it
    /// keeps before it derives its tree part again, which teaches the group
    /// again in the one place a new group learns it
    /// (`HitDrawable::add_listener`). The gesture it holds stays.
    fn forget_tree_facts(&self) {}
    /// Whether the group was marked as listening on CSS content (tests).
    #[cfg(test)]
    fn in_css(&self) -> bool {
        false
    }
    /// Whether the group handles a pointer's drag: a scroll's or a scroll
    /// bar's, an authored drag listener, or a field's selection. In CSS
    /// content the innermost drag handler under the pointer takes the drag
    /// (docs/CSS_LAYOUT.md, 4.5).
    fn takes_drag(&self) -> bool {
        false
    }
    fn tracked_pointer_ids(&self) -> Vec<i32>;
    fn has_tracked_pointers(&self) -> bool {
        !self.tracked_pointer_ids().is_empty()
    }
    fn cancel_pointer(&self, pointer_id: i32, position: Vec2D, timestamp: f32) -> bool;
    fn cancel_pointers(
        &self,
        position: Vec2D,
        timestamp: f32,
        drag_ended: &mut Vec<(i32, PointerButton)>,
    ) {
        for id in self.tracked_pointer_ids() {
            let button = self.pointer_button(id);
            if self.cancel_pointer(id, position, timestamp)
                && !drag_ended.iter().any(|ended| ended.0 == id)
            {
                drag_ended.push((id, button));
            }
        }
    }
    fn reset(&self, pointer_id: i32);
    fn release_event(&self, pointer_id: i32);
    /// Return tracked pointers to their owning group's pool without callbacks.
    fn release_all_pointers(&self) {
        for pointer_id in self.tracked_pointer_ids() {
            self.release_event(pointer_id);
        }
    }
    fn hover(&self, pointer_id: i32);
    fn enable(&self, pointer_id: i32);
    fn disable(&self, pointer_id: i32);
    fn is_consumed(&self) -> bool;
    fn can_early_out(&self, drawable: &Component) -> bool;
    fn needs_down_listener(&self, drawable: &Component) -> bool;
    fn needs_up_listener(&self, drawable: &Component) -> bool;
    #[allow(clippy::too_many_arguments)]
    fn process_event(
        &self,
        component: &RuntimeDrawableOccurrence,
        position: Vec2D,
        pointer_id: i32,
        hit_event: ListenerType,
        button: PointerButton,
        can_hit: bool,
        time_stamp: f32,
        state_machine_instance: &mut StateMachineInstance,
    ) -> ProcessEventResult;
}

#[derive(Clone)]
pub struct RuntimeListenerGroupHandle(Rc<dyn ListenerGroupBehavior>);

impl RuntimeListenerGroupHandle {
    pub fn new(group: Box<dyn ListenerGroupBehavior>) -> Self {
        Self(Rc::from(group))
    }

    /// A group already shared, for one that keeps a weak reference to
    /// itself (`PressGroup::new`).
    pub(crate) fn from_rc(group: Rc<dyn ListenerGroupBehavior>) -> Self {
        Self(group)
    }

    pub fn with_group<R>(&self, use_group: impl FnOnce(&dyn ListenerGroupBehavior) -> R) -> R {
        use_group(self.0.as_ref())
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    /// The group's identity, as `ListenerGroupBehavior::identity` gives it.
    pub fn identity(&self) -> usize {
        self.0.identity()
    }
}

impl ListenerGroupBehavior for ListenerGroup {
    fn is_pointer_disabled(&self, id: i32) -> bool {
        Self::is_pointer_disabled(self, id)
    }
    fn is_pointer_hovered(&self, id: i32) -> bool {
        Self::is_pointer_hovered(self, id)
    }
    fn listener_handle(&self) -> Option<CoreHandle> {
        self.listener.clone()
    }
    fn target_element(&self, resolve: &dyn Fn(u32) -> Option<CoreHandle>) -> Option<CoreHandle> {
        let target_id = self
            .listener
            .as_ref()?
            .with(|listener| {
                listener
                    .as_state_machine_listener()
                    .map(|listener| listener.target_id())
            })
            .flatten()?;
        resolve(target_id)
    }
    fn mark_in_css(&self) {
        self.in_css.set(true);
    }
    fn forget_tree_facts(&self) {
        self.in_css.set(false);
    }
    #[cfg(test)]
    fn in_css(&self) -> bool {
        self.in_css.get()
    }
    fn takes_drag(&self) -> bool {
        self.has_listener(ListenerType::Drag)
    }
    fn pointer_button(&self, id: i32) -> PointerButton {
        self.pointer_data(id).button.get()
    }
    fn tracked_pointer_ids(&self) -> Vec<i32> {
        Self::tracked_pointer_ids(self)
    }
    fn has_tracked_pointers(&self) -> bool {
        Self::has_tracked_pointers(self)
    }
    fn cancel_pointer(&self, id: i32, position: Vec2D, timestamp: f32) -> bool {
        Self::cancel_pointer(self, id, position, timestamp)
    }
    fn reset(&self, pointer_id: i32) {
        ListenerGroup::reset(self, pointer_id);
    }
    fn release_event(&self, pointer_id: i32) {
        ListenerGroup::release_event(self, pointer_id);
    }
    fn hover(&self, pointer_id: i32) {
        ListenerGroup::hover(self, pointer_id);
    }
    fn enable(&self, pointer_id: i32) {
        ListenerGroup::enable(self, pointer_id);
    }
    fn disable(&self, pointer_id: i32) {
        ListenerGroup::disable(self, pointer_id);
    }
    fn is_consumed(&self) -> bool {
        ListenerGroup::is_consumed(self)
    }
    fn can_early_out(&self, drawable: &Component) -> bool {
        ListenerGroup::can_early_out(self, drawable)
    }
    fn needs_down_listener(&self, drawable: &Component) -> bool {
        ListenerGroup::needs_down_listener(self, drawable)
    }
    fn needs_up_listener(&self, drawable: &Component) -> bool {
        ListenerGroup::needs_up_listener(self, drawable)
    }
    fn process_event(
        &self,
        component: &RuntimeDrawableOccurrence,
        position: Vec2D,
        pointer_id: i32,
        hit_event: ListenerType,
        button: PointerButton,
        can_hit: bool,
        time_stamp: f32,
        state_machine_instance: &mut StateMachineInstance,
    ) -> ProcessEventResult {
        ListenerGroup::process_event(
            self,
            component,
            position,
            pointer_id,
            hit_event,
            button,
            can_hit,
            time_stamp,
            state_machine_instance,
        )
    }
}

impl ListenerGroupBehavior
    for crate::mechanical_port::source::constraints::draggable_constraint::DraggableConstraintListenerGroup
{
    fn scroll_proxy(&self) -> Option<Rc<RefCell<Box<dyn crate::mechanical_port::source::constraints::draggable_constraint::DraggableProxy>>>> { Self::scroll_proxy(self) }
    fn constraint_handle(&self) -> Option<CoreHandle> {
        Some(Self::constraint_handle(self))
    }
    fn target_element(&self, _resolve: &dyn Fn(u32) -> Option<CoreHandle>) -> Option<CoreHandle> {
        self.resets_with_subtree()
            .then(|| Self::constraint_handle(self))
    }
    fn has_active_drag(&self) -> bool {
        Self::has_active_drag(self)
    }
    fn mark_in_css(&self) {
        Self::mark_in_css(self);
    }
    fn forget_tree_facts(&self) {
        Self::forget_tree_facts(self);
    }
    #[cfg(test)]
    fn in_css(&self) -> bool {
        Self::in_css(self)
    }
    fn takes_drag(&self) -> bool {
        Self::takes_drag(self)
    }
    fn tracked_pointer_ids(&self) -> Vec<i32> { Self::tracked_pointer_ids(self) }
    fn has_tracked_pointers(&self) -> bool { Self::has_tracked_pointers(self) }
    fn cancel_pointer(&self, id: i32, position: Vec2D, timestamp: f32) -> bool {
        Self::cancel_pointer(self, id, position, timestamp)
    }
    fn reset(&self, pointer_id: i32) {
        Self::reset(self, pointer_id);
    }
    fn release_event(&self, pointer_id: i32) {
        Self::release_event(self, pointer_id);
    }
    fn release_all_pointers(&self) {
        Self::release_all_pointers(self);
    }
    fn hover(&self, pointer_id: i32) {
        Self::hover(self, pointer_id);
    }
    fn enable(&self, pointer_id: i32) {
        Self::enable(self, pointer_id);
    }
    fn disable(&self, pointer_id: i32) {
        Self::disable(self, pointer_id);
    }
    fn is_consumed(&self) -> bool {
        Self::is_consumed(self)
    }
    fn can_early_out(&self, drawable: &Component) -> bool {
        Self::can_early_out(self, drawable)
    }
    fn needs_down_listener(&self, drawable: &Component) -> bool {
        Self::needs_down_listener(self, drawable)
    }
    fn needs_up_listener(&self, drawable: &Component) -> bool {
        Self::needs_up_listener(self, drawable)
    }
    fn process_event(
        &self,
        component: &RuntimeDrawableOccurrence,
        position: Vec2D,
        pointer_id: i32,
        hit_event: ListenerType,
        button: PointerButton,
        can_hit: bool,
        time_stamp: f32,
        state_machine_instance: &mut StateMachineInstance,
    ) -> ProcessEventResult {
        Self::process_event(
            self,
            component,
            position,
            pointer_id,
            hit_event,
            button,
            can_hit,
            time_stamp,
            state_machine_instance,
        )
    }
}

pub struct ListenerGroupWithTargets {
    group: Box<dyn ListenerGroupBehavior>,
    targets: Vec<HitTarget>,
}

impl ListenerGroupWithTargets {
    pub fn new(group: Box<dyn ListenerGroupBehavior>, targets: Vec<Box<HitTarget>>) -> Self {
        Self {
            group,
            targets: targets.into_iter().map(|target| *target).collect(),
        }
    }
    pub fn group(&mut self) -> &mut dyn ListenerGroupBehavior {
        self.group.as_mut()
    }
    pub fn targets(&self) -> &[HitTarget] {
        &self.targets
    }

    pub fn into_parts(self) -> (RuntimeListenerGroupHandle, Vec<HitTarget>) {
        (RuntimeListenerGroupHandle::new(self.group), self.targets)
    }
}

pub enum ListenerGroupProvider {
    ScrollConstraint(CoreHandle),
    ScrollBarConstraint(CoreHandle),
    DragSource(CoreHandle),
    ScriptedDrawable(CoreHandle),
}

impl ListenerGroupProvider {
    pub fn from(component: &CoreHandle) -> Option<Self> {
        match component.with(|component| component.core_type())? {
            crate::mechanical_port::source::generated::constraints::scrolling::scroll_constraint_base::ScrollConstraintBase::TYPE_KEY => Some(Self::ScrollConstraint(component.clone())),
            crate::mechanical_port::source::generated::constraints::scrolling::scroll_bar_constraint_base::ScrollBarConstraintBase::TYPE_KEY => Some(Self::ScrollBarConstraint(component.clone())),
            crate::drag_source::DragSource::TYPE_KEY => {
                let active = component
                    .with_downcast::<crate::drag_source::DragSource, _>(|drag| {
                        drag.is_css_mode() && drag.parent_layout_box().is_some()
                    })
                    .unwrap_or(false);
                active.then(|| Self::DragSource(component.clone()))
            }
            crate::mechanical_port::source::generated::scripted::scripted_layout_base::ScriptedLayoutBase::TYPE_KEY |
            crate::mechanical_port::source::generated::scripted::scripted_transition_base::ScriptedTransitionBase::TYPE_KEY |
            crate::mechanical_port::source::generated::scripted::scripted_drawable_base::ScriptedDrawableBase::TYPE_KEY => Some(Self::ScriptedDrawable(component.clone())),
            _ => None,
        }
    }

    /// The constraint's draggables, with the constraint; none for a
    /// scripted provider.
    fn draggables(&self) -> Option<(&CoreHandle, Vec<Box<dyn DraggableProxy>>)> {
        use crate::mechanical_port::source::constraints::scrolling::{
            scroll_bar_constraint::ScrollBarConstraint, scroll_constraint::ScrollConstraint,
        };
        match self {
            Self::ScrollConstraint(owner) => Some((
                owner,
                owner
                    .with_downcast_mut::<ScrollConstraint, _>(ScrollConstraint::draggables)
                    .expect("a scroll listener provider remains alive"),
            )),
            Self::ScrollBarConstraint(owner) => Some((
                owner,
                owner
                    .with_downcast_mut::<ScrollBarConstraint, _>(ScrollBarConstraint::draggables)
                    .expect("a scroll-bar listener provider remains alive"),
            )),
            Self::DragSource(owner) => Some((
                owner,
                owner
                    .with_downcast::<crate::drag_source::DragSource, _>(|drag| {
                        drag.draggables(owner)
                    })
                    .expect("a drag source listener provider remains alive"),
            )),
            Self::ScriptedDrawable(_) => None,
        }
    }

    pub fn listener_groups(&self) -> Vec<ListenerGroupWithTargets> {
        use crate::mechanical_port::source::constraints::draggable_constraint::DraggableConstraint;
        let Some((owner, draggables)) = self.draggables() else {
            return Vec::new();
        };
        DraggableConstraint::listener_groups(owner.clone(), draggables)
    }

    /// Our layer (UNIV-7709): what `listener_groups` targets now, each with
    /// whether it is opaque, without making its groups. A machine that
    /// follows a batch keeps a provider's groups while these are the ones
    /// they target; a box moved into or out of a scroll changes them.
    pub fn targets(&self) -> Vec<(RuntimeDrawableOccurrence, bool)> {
        self.draggables()
            .map(|(_, draggables)| {
                draggables
                    .iter()
                    .filter_map(|draggable| {
                        draggable
                            .hittable()
                            .map(|hittable| (hittable, draggable.is_opaque()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Our layer (UNIV-7709): the pointer methods a scripted provider's
    /// script implements (`ScriptedObject::pointer_methods`), none for a
    /// scroll. It makes a hit when there are any; a machine that follows a
    /// batch keeps what it provides while these are unchanged.
    pub fn listening(&self) -> u32 {
        let Self::ScriptedDrawable(owner) = self else {
            return 0;
        };
        owner
            .with(|owner| {
                owner
                    .as_scripted_object()
                    .map(|scripted| scripted.pointer_methods())
            })
            .flatten()
            .expect("a scripted listener provider retains ScriptedObject")
    }

    pub fn hit_components(
        &self,
    ) -> Vec<Box<dyn crate::mechanical_port::source::animation::state_machine_instance::HitComponent>>
    {
        let Self::ScriptedDrawable(owner) = self else {
            return Vec::new();
        };
        if self.listening() != 0 {
            vec![Box::new(crate::mechanical_port::source::scripted::scripted_drawable::HitScriptedDrawable::new(owner.clone()))]
        } else {
            Vec::new()
        }
    }
}
