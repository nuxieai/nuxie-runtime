//! Our layer (UNIV-7709): presses without listeners. A box whose
//! `LayoutCssStyle` says `pressable` (css_layout/keys.rs, `PRESSABLE`) takes
//! presses with no listener object: a bound state machine instance derives a
//! press group for it with its tree part (`derive_presses`), on the hit a
//! listener on the box would have, so it bubbles and blocks by today's rules
//! (docs/CSS_LAYOUT.md, 4.8). The machine reports what the box took by its
//! name (`PressReport`): a tap when a press ends as a tap, a screen reader's
//! tap as the same tap, and for a pressable `TextInput` a change with its
//! whole text on each edit and a submit on Return. A text run whose own
//! `pressable` (60050) is set takes presses the same way, on its glyphs' hit,
//! and is reported by its own name (UNIV-8235).

use crate::mechanical_port::source::{
    animation::state_machine_instance::{
        FieldText, RuntimeStateMachineInstanceWeakHandle, StateMachineInstance,
    },
    artboard::ObjectRef,
    component::Component,
    core::CoreHandle,
    drawable::RuntimeDrawableOccurrence,
    gesture_click_phase::GestureClickPhase,
    listener_group::{ListenerGroup, ListenerGroupBehavior, RuntimeListenerGroupHandle},
    listener_type::ListenerType,
    math::vec2d::Vec2D,
    pointer_button::PointerButton,
    process_event_result::ProcessEventResult,
    semantic::{
        semantic_data::{SemanticData, SemanticListenerRef},
        semantic_listener::SemanticListener,
    },
    text::text_value_run::TextValueRun,
};
use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::{Rc, Weak},
};

/// What a pressable element took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PressKind {
    /// A press that ended as a tap, or a screen reader's tap.
    Tap = 0,
    /// A pressable field's text was edited.
    Change = 1,
    /// Return in a pressable single-line field.
    Submit = 2,
}

/// One press a pressable element took, named as a command names it: by the
/// id its `Create` gave it, or by its index in the loaded file's table,
/// within the artboard instance reached by `path` and `rows` (both empty for
/// the player's own artboard), matching `SceneObject`.
#[derive(Clone, Debug, PartialEq)]
pub struct PressReport {
    pub object: ObjectRef,
    pub path: Vec<crate::RuntimeGeometryHitPathSegment>,
    pub rows: Vec<crate::RuntimeListRowKey>,
    pub kind: PressKind,
    /// A field's whole text as it stood when it reported, for a change or a
    /// submit; `None` for a tap, or past its step's field text bound
    /// (`FieldTextWindow`).
    pub text: Option<FieldText>,
}

impl PressReport {
    /// Name the pressed element as a `SceneObject` so a host or driver can
    /// resolve it inside the player's artboard tree.
    pub fn scene_object(&self) -> crate::page_player::SceneObject {
        crate::page_player::SceneObject {
            object: self.object,
            path: self.path.clone(),
            rows: self.rows.clone(),
        }
    }
}

/// The pressable element `object` names, the one rule of what is pressable:
/// a `LayoutCssStyle` record's parent, when the record says `pressable`; or
/// a text run, when the run's own `pressable` is set (UNIV-8235), as a run
/// cannot hold a CSS record.
pub(crate) fn pressable_element(object: &CoreHandle) -> Option<CoreHandle> {
    if says_pressable(object) {
        return object
            .with(|record| record.as_component()?.parent_handle())
            .flatten();
    }
    let run_pressable = object
        .with(|object| object.as_text_value_run().map(TextValueRun::pressable))
        .flatten()
        .unwrap_or(false);
    run_pressable.then(|| object.clone())
}

/// Whether `field` is a text input made pressable by its own record.
pub(crate) fn is_pressable_field(field: &CoreHandle) -> bool {
    let record = field
        .with(|field| {
            field.as_text_input()?;
            let children = field.as_container_component()?.children();
            crate::css_layout::record::find_in(children)
        })
        .flatten();
    record.is_some_and(|record| says_pressable(&record))
}

/// Whether `record` is a `LayoutCssStyle` that says `pressable`: the one
/// reading of the property.
fn says_pressable(record: &CoreHandle) -> bool {
    use crate::css_layout::{keys, record::with_values};
    record.is_type_of(keys::LAYOUT_CSS_STYLE)
        && with_values(record, |values| values.pressable()).unwrap_or(false)
}

/// One pressable element's group: the gesture of each pointer pressing it,
/// and nothing it learned of the tree, so a machine following a batch keeps
/// it by its element (`rederive_tree_part`). It has no listener object.
pub struct PressGroup {
    gesture: ListenerGroup,
    element: CoreHandle,
    /// Pointer ids for which this group owns the pressed look (innermost
    /// pressable that took each primary press).
    press_look_pointers: RefCell<Vec<i32>>,
    /// Last pressed-look held state synced to `self.element`.
    held: Cell<bool>,
    /// UNIV-8194: a registration on each semantic data the last press that
    /// took the look answers to (`activation_semantic_data`), so one of
    /// them turning disabled or hidden lets the look go at once. Replaced
    /// by the next press that takes the look, and dropped with the group.
    look_watch: RefCell<Vec<SemanticRegistration>>,
    this: Weak<PressGroup>,
}

impl PressGroup {
    pub(crate) fn new(element: CoreHandle) -> RuntimeListenerGroupHandle {
        let group: Rc<PressGroup> = Rc::new_cyclic(|this| Self {
            gesture: ListenerGroup::new_optional(None),
            element,
            press_look_pointers: RefCell::new(Vec::new()),
            held: Cell::new(false),
            look_watch: RefCell::new(Vec::new()),
            this: this.clone(),
        });
        RuntimeListenerGroupHandle::from_rc(group)
    }

    /// Hear each of `semantic_data` turn disabled or hidden while this
    /// press holds the look.
    fn watch_activation(&self, semantic_data: Vec<CoreHandle>) {
        let listener: SemanticListenerRef = Rc::new(PressLookListener {
            group: self.this.clone(),
        });
        let watch = semantic_data
            .into_iter()
            .map(|data| SemanticRegistration::new(data, listener.clone()))
            .collect();
        let previous = self.look_watch.replace(watch);
        drop(previous);
    }

    /// The element may no longer act (a semantic data it answers to turned
    /// disabled or hidden): each pointer holding the look ends its press as
    /// a cancel does, so its release is no tap, and the look eases back as
    /// on release. The watch stays: the data that fired is borrowed now.
    fn drop_press_look(&self) {
        let pointers = self.press_look_pointers.take();
        for pointer_id in pointers {
            self.gesture
                .cancel_pointer(pointer_id, Vec2D::default(), 0.0);
        }
        self.sync_pressed_look();
    }

    fn sync_pressed_look(&self) {
        let now_held = !self.press_look_pointers.borrow().is_empty();
        if self.held.get() != now_held {
            self.held.set(now_held);
            crate::mechanical_port::source::layout_component::LayoutComponent::set_pressed_held_occurrence(
                &self.element,
                now_held,
            );
        }
    }

    fn add_press_look_pointer(&self, pointer_id: i32) {
        let mut pointers = self.press_look_pointers.borrow_mut();
        if !pointers.contains(&pointer_id) {
            pointers.push(pointer_id);
        }
        drop(pointers);
        self.sync_pressed_look();
    }

    fn remove_press_look_pointer(&self, pointer_id: i32) {
        let mut pointers = self.press_look_pointers.borrow_mut();
        let before = pointers.len();
        pointers.retain(|&id| id != pointer_id);
        let changed = pointers.len() != before;
        drop(pointers);
        if changed {
            self.sync_pressed_look();
        }
    }

    fn clear_press_look_pointers(&self) {
        self.press_look_pointers.borrow_mut().clear();
        self.sync_pressed_look();
    }
}

impl Drop for PressGroup {
    fn drop(&mut self) {
        if self.held.get() {
            self.held.set(false);
            crate::mechanical_port::source::layout_component::LayoutComponent::set_pressed_held_occurrence(
                &self.element,
                false,
            );
        }
    }
}

impl ListenerGroupBehavior for PressGroup {
    fn is_pointer_disabled(&self, id: i32) -> bool {
        self.gesture.is_pointer_disabled(id)
    }
    fn is_pointer_hovered(&self, id: i32) -> bool {
        self.gesture.is_pointer_hovered(id)
    }
    fn pointer_button(&self, id: i32) -> PointerButton {
        self.gesture.pointer_data(id).button.get()
    }
    fn press_element(&self) -> Option<CoreHandle> {
        Some(self.element.clone())
    }
    fn target_element(&self, _resolve: &dyn Fn(u32) -> Option<CoreHandle>) -> Option<CoreHandle> {
        Some(self.element.clone())
    }
    fn tracked_pointer_ids(&self) -> Vec<i32> {
        self.gesture.tracked_pointer_ids()
    }
    fn has_tracked_pointers(&self) -> bool {
        self.gesture.has_tracked_pointers()
    }
    fn cancel_pointer(&self, id: i32, position: Vec2D, timestamp: f32) -> bool {
        let result = self.gesture.cancel_pointer(id, position, timestamp);
        self.remove_press_look_pointer(id);
        result
    }
    fn reset(&self, pointer_id: i32) {
        self.gesture.reset(pointer_id);
    }
    fn release_event(&self, pointer_id: i32) {
        self.gesture.release_event(pointer_id);
        self.remove_press_look_pointer(pointer_id);
    }
    fn release_all_pointers(&self) {
        self.gesture.release_all_pointers();
        self.clear_press_look_pointers();
    }
    fn hover(&self, pointer_id: i32) {
        self.gesture.hover(pointer_id);
    }
    fn enable(&self, pointer_id: i32) {
        self.gesture.enable(pointer_id);
    }
    fn disable(&self, pointer_id: i32) {
        self.gesture.disable(pointer_id);
        self.remove_press_look_pointer(pointer_id);
    }
    fn is_consumed(&self) -> bool {
        self.gesture.is_consumed()
    }
    /// A press group does not hear hover; its cover clears move early-out via
    /// `HitDrawable::add_press_group` without marking the hit as hover-listening.
    fn can_early_out(&self, _drawable: &Component) -> bool {
        true
    }
    fn needs_down_listener(&self, _drawable: &Component) -> bool {
        true
    }
    fn needs_up_listener(&self, _drawable: &Component) -> bool {
        true
    }
    /// A primary press that ends over the element, by the click rule a
    /// listener group's click follows (`ListenerGroup::process_event`), is a
    /// tap, unless a scroll took the press; the machine reports it
    /// (`StateMachineInstance::press_tapped`). The group then counts as
    /// consumed for this event, so an element hit through several shapes
    /// reports one tap.
    fn process_event(
        &self,
        _component: &RuntimeDrawableOccurrence,
        _position: Vec2D,
        pointer_id: i32,
        hit_event: ListenerType,
        button: PointerButton,
        can_hit: bool,
        _time_stamp: f32,
        state_machine_instance: &mut StateMachineInstance,
    ) -> ProcessEventResult {
        let pointer = self.gesture.pointer_data(pointer_id);
        if !can_hit {
            pointer.is_hovered.set(false);
        }
        let hovered = pointer.is_hovered.get();
        if hovered {
            if hit_event == ListenerType::Down {
                if pointer.phase.get() != GestureClickPhase::Down {
                    pointer.phase.set(GestureClickPhase::Down);
                    pointer.button.set(button);
                    // A disabled or hidden element takes no look and claims
                    // none, as its tap is none (`report_tap`).
                    if button == PointerButton::Primary
                        && let Some(semantic_data) = StateMachineInstance::activation_semantic_data(
                            Some(self.element.clone()),
                        )
                        && state_machine_instance.claim_press_look()
                    {
                        self.watch_activation(semantic_data);
                        self.add_press_look_pointer(pointer_id);
                    }
                }
                self.gesture.consume();
            } else if hit_event == ListenerType::Up {
                if pointer.phase.get() == GestureClickPhase::Down && pointer.button.get() == button
                {
                    pointer.phase.set(GestureClickPhase::Clicked);
                    self.remove_press_look_pointer(pointer_id);
                }
                self.gesture.consume();
            }
        } else if (hit_event == ListenerType::Down || hit_event == ListenerType::Up)
            && (pointer.phase.get() != GestureClickPhase::Down || pointer.button.get() == button)
        {
            pointer.phase.set(GestureClickPhase::Out);
            self.remove_press_look_pointer(pointer_id);
        }
        if pointer.phase.get() == GestureClickPhase::Clicked
            && pointer.button.get() == PointerButton::Primary
        {
            self.gesture.consume();
            state_machine_instance.press_tapped(&self.element, pointer_id);
        }
        ProcessEventResult::Pointer
    }
}

/// A pressable element's registration on its `SemanticData`: a screen
/// reader's tap there is the element's tap. Made with each tree part, as
/// the data it is on is the tree's; it takes itself back as it drops.
pub(crate) struct PressSemantic(SemanticRegistration);

impl PressSemantic {
    pub(crate) fn new(
        semantic_data: CoreHandle,
        element: CoreHandle,
        queued: Rc<RefCell<Vec<CoreHandle>>>,
        machine: RuntimeStateMachineInstanceWeakHandle,
    ) -> Self {
        Self(SemanticRegistration::new(
            semantic_data,
            Rc::new(PressSemanticListener {
                element,
                queued,
                machine,
            }),
        ))
    }

    pub(crate) fn semantic_data(&self) -> &CoreHandle {
        &self.0.semantic_data
    }
}

/// A listener on one semantic data; it takes itself back as it drops.
struct SemanticRegistration {
    semantic_data: CoreHandle,
    registration: SemanticListenerRef,
}

impl SemanticRegistration {
    fn new(semantic_data: CoreHandle, registration: SemanticListenerRef) -> Self {
        semantic_data.with_downcast_mut::<SemanticData, _>(|data| {
            data.add_semantic_listener(registration.clone());
        });
        Self {
            semantic_data,
            registration,
        }
    }
}

impl Drop for SemanticRegistration {
    fn drop(&mut self) {
        self.semantic_data
            .with_downcast_mut::<SemanticData, _>(|data| {
                data.remove_semantic_listener(&self.registration);
            });
    }
}

struct PressSemanticListener {
    element: CoreHandle,
    queued: Rc<RefCell<Vec<CoreHandle>>>,
    machine: RuntimeStateMachineInstanceWeakHandle,
}

impl fmt::Debug for PressSemanticListener {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PressSemanticListener")
    }
}

impl SemanticListener for PressSemanticListener {
    fn supports_semantic_action(&self, action: u8) -> bool {
        action == crate::mechanical_port::source::animation::semantic_listener_group::SemanticActionType::Tap
            as u8
    }

    /// Queued without a borrow of the machine or of the data that fires it:
    /// the machine reports it when its presses are next read
    /// (`StateMachineInstance::take_presses`).
    fn on_semantic_tap(&self) {
        self.queued.borrow_mut().push(self.element.clone());
        self.machine.wake_for_semantic_press();
    }

    fn on_semantic_increase(&self) {}

    fn on_semantic_decrease(&self) {}
}

/// A held press's watch on a semantic data it answers to (UNIV-8194).
struct PressLookListener {
    group: Weak<PressGroup>,
}

impl fmt::Debug for PressLookListener {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PressLookListener")
    }
}

impl SemanticListener for PressLookListener {
    fn on_semantic_tap(&self) {}

    fn on_semantic_increase(&self) {}

    fn on_semantic_decrease(&self) {}

    /// The data turned disabled or hidden: the press lets its look go now,
    /// as Chrome stops matching `:active` the moment an element is disabled.
    fn on_semantic_activation_blocked(&self) {
        if let Some(group) = self.group.upgrade() {
            group.drop_press_look();
        }
    }
}
