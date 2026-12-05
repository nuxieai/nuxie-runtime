use crate::mechanical_port::source::{
    animation::{
        listener_invocation::ListenerInvocation,
        listener_types::listener_input_type_keyboard::ListenerInputTypeKeyboard,
        press_group::{PressKind, is_pressable_field},
        state_machine_instance::RuntimeStateMachineInstanceWeakHandle,
        state_machine_listener::StateMachineListener,
    },
    core::CoreHandle,
    focus_data::{FocusData, RuntimeKeyboardListenerHandle},
    input::focusable::{Key, KeyModifiers},
    listener_type::ListenerType,
    scripted::scripted_drawable::ScriptedDrawable,
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct RuntimeKeyboardListenerGroupHandle(Rc<RefCell<KeyboardListenerGroup>>);

#[derive(Clone, Default)]
pub struct RuntimeKeyboardListenerGroupWeakHandle(Weak<RefCell<KeyboardListenerGroup>>);

impl RuntimeKeyboardListenerGroupHandle {
    pub fn new(
        focus_data: CoreHandle,
        listener: Option<CoreHandle>,
        machine: RuntimeStateMachineInstanceWeakHandle,
    ) -> Self {
        let registration = KeyboardRegistration::of(listener.as_ref(), &focus_data);
        let handle = Self(Rc::new(RefCell::new(KeyboardListenerGroup {
            occurrence: RuntimeKeyboardListenerGroupWeakHandle::default(),
            focus_data,
            listener,
            machine,
            registration,
        })));
        let occurrence = handle.downgrade();
        handle.0.borrow_mut().occurrence = occurrence.clone();
        let focus_data = handle.0.borrow().focus_data.clone();
        focus_data.with_downcast_mut::<FocusData, _>(|focus_data| {
            if registration.keyboard {
                let listener = RuntimeKeyboardListenerHandle::new(occurrence.clone());
                if registration.capture {
                    focus_data.add_capture_keyboard_listener(listener);
                } else {
                    focus_data.add_keyboard_listener(listener);
                }
            }
            if registration.text {
                focus_data.add_text_input_listener(RuntimeKeyboardListenerHandle::new(occurrence));
            }
        });
        handle
    }

    /// Our layer (UNIV-7709): a keyboard group for a pressable text input
    /// (no authored listener). Registers with `PressableField` handles so
    /// `FocusData` only checks edit diffs when a pressable field is attached.
    pub fn new_pressable_field(
        focus_data: CoreHandle,
        machine: RuntimeStateMachineInstanceWeakHandle,
    ) -> Self {
        let registration = KeyboardRegistration::of(None, &focus_data);
        let handle = Self(Rc::new(RefCell::new(KeyboardListenerGroup {
            occurrence: RuntimeKeyboardListenerGroupWeakHandle::default(),
            focus_data,
            listener: None,
            machine,
            registration,
        })));
        let occurrence = handle.downgrade();
        handle.0.borrow_mut().occurrence = occurrence.clone();
        let focus_data = handle.0.borrow().focus_data.clone();
        focus_data.with_downcast_mut::<FocusData, _>(|focus_data| {
            if registration.keyboard {
                let listener =
                    RuntimeKeyboardListenerHandle::new_pressable_field(occurrence.clone());
                if registration.capture {
                    focus_data.add_capture_keyboard_listener(listener);
                } else {
                    focus_data.add_keyboard_listener(listener);
                }
            }
            if registration.text {
                focus_data.add_text_input_listener(
                    RuntimeKeyboardListenerHandle::new_pressable_field(occurrence),
                );
            }
        });
        handle
    }

    pub fn downgrade(&self) -> RuntimeKeyboardListenerGroupWeakHandle {
        RuntimeKeyboardListenerGroupWeakHandle(Rc::downgrade(&self.0))
    }

    pub fn with_group_mut<R>(&self, use_group: impl FnOnce(&mut KeyboardListenerGroup) -> R) -> R {
        use_group(&mut self.0.borrow_mut())
    }
}

impl RuntimeKeyboardListenerGroupWeakHandle {
    pub fn upgrade(&self) -> Option<RuntimeKeyboardListenerGroupHandle> {
        self.0.upgrade().map(RuntimeKeyboardListenerGroupHandle)
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

fn listener_has(listener: &CoreHandle, kind: ListenerType) -> bool {
    listener
        .with(|listener| listener.state_machine_listener_has(kind))
        .flatten()
        .unwrap_or(false)
}

fn focus_parent(focus_data: &CoreHandle) -> Option<CoreHandle> {
    focus_data
        .with(|focus_data| focus_data.as_component()?.parent_handle())
        .flatten()
}

/// What a keyboard group registers for with its FocusData: keys (in the
/// capture phase when `capture`) and text. A group keeps the registration
/// it made, which its drop takes back, even when the editor later changes
/// the listener.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardRegistration {
    keyboard: bool,
    text: bool,
    capture: bool,
}

impl KeyboardRegistration {
    /// The registration of a group of `listener` on `focus_data` now: from
    /// the listener's input types and phase, or with no listener from what
    /// the scripted drawable `focus_data` is in wants, or keys and text for
    /// a pressable text input (press_group.rs). Our layer (UNIV-7709):
    /// the one answer, for a group made (`new`) and for a group a machine
    /// following a batch would keep, which it keeps only while this answer
    /// is the registration it made (a script can come to want other input).
    pub fn of(listener: Option<&CoreHandle>, focus_data: &CoreHandle) -> Self {
        let Some(listener) = listener else {
            let parent = focus_parent(focus_data);
            let (keyboard, text) = parent
                .as_ref()
                .and_then(|parent| {
                    parent.with(|parent| {
                        parent.as_scripted_drawable().map(|scripted| {
                            (
                                scripted.scripted.wants_keyboard_input(),
                                scripted.scripted.wants_text_input(),
                            )
                        })
                    })
                })
                .flatten()
                .or_else(|| {
                    parent
                        .as_ref()
                        .is_some_and(is_pressable_field)
                        .then_some((true, true))
                })
                .unwrap_or((false, false));
            return Self {
                keyboard,
                text,
                capture: false,
            };
        };
        Self {
            keyboard: listener_has(listener, ListenerType::Keyboard),
            text: listener_has(listener, ListenerType::TextInput),
            capture: listener
                .with(|listener| {
                    listener
                        .as_state_machine_listener()
                        .map(StateMachineListener::is_capture)
                })
                .flatten()
                .unwrap_or(false),
        }
    }
}

pub struct KeyboardListenerGroup {
    occurrence: RuntimeKeyboardListenerGroupWeakHandle,
    focus_data: CoreHandle,
    listener: Option<CoreHandle>,
    machine: RuntimeStateMachineInstanceWeakHandle,
    registration: KeyboardRegistration,
}

impl KeyboardListenerGroup {
    pub fn listener(&self) -> Option<CoreHandle> {
        self.listener.clone()
    }

    /// What the group registered for when it was made.
    pub fn registration(&self) -> KeyboardRegistration {
        self.registration
    }

    pub fn focus_data(&self) -> CoreHandle {
        self.focus_data.clone()
    }

    pub fn key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        pressed: bool,
        repeat: bool,
    ) -> bool {
        if let Some(parent) = focus_parent(&self.focus_data) {
            if self.listener.is_none()
                && parent
                    .with(|parent| parent.as_scripted_drawable().is_some())
                    .unwrap_or(false)
            {
                return ScriptedDrawable::key_input_occurrence(
                    &parent, key, modifiers, pressed, repeat,
                );
            }
        }
        let Some(listener) = self.listener.as_ref() else {
            return false;
        };
        let constraints_met = listener
            .with(|listener| {
                listener.as_state_machine_listener().map(|listener| {
                    ListenerInputTypeKeyboard::keyboard_listener_constraints_met(
                        Some(listener),
                        key.raw(),
                        modifiers.bits(),
                        pressed,
                        repeat,
                    )
                })
            })
            .flatten()
            .unwrap_or(false);
        if constraints_met {
            self.machine.with_instance_mut(|machine| {
                machine.perform_listener_changes(
                    listener,
                    ListenerInvocation::keyboard(key.raw(), modifiers.bits(), pressed, repeat),
                );
            });
            let text_input = focus_parent(&self.focus_data).is_some_and(|parent| {
                parent
                    .with(|parent| parent.as_text_input().is_some())
                    .unwrap_or(false)
            });
            if text_input && !Self::owns_key(listener, key, modifiers) {
                return false;
            }
            // The matching listener consumes this key after its changes run.
            // FocusData still offers it to peers before reporting the claim up.
            return true;
        }
        false
    }

    /// Our layer (UNIV-7709): a pressable field's key, after the field took
    /// it. Return pressed with no modifier in a single-line field is a submit,
    /// which this group claims. Text changes are reported at the edit site in
    /// `FocusData`.
    pub fn field_key_input(&self, key: Key, modifiers: KeyModifiers, pressed: bool) -> bool {
        let Some(field) = focus_parent(&self.focus_data) else {
            return false;
        };
        if !is_pressable_field(&field) {
            return false;
        }
        let single_line = field
            .with(|field| field.as_text_input().map(|field| !field.base.multiline()))
            .flatten()
            .unwrap_or(false);
        if pressed && key == Key::ENTER && modifiers.bits() == 0 && single_line {
            self.report_field(&field, PressKind::Submit);
            return true;
        }
        false
    }

    /// Our layer (UNIV-7709): called from `FocusData` right after a user edit
    /// changed a pressable field's text.
    pub fn field_edited(&self, field: &CoreHandle) {
        if self.listener.is_none() && is_pressable_field(field) {
            self.report_field(field, PressKind::Change);
        }
    }

    fn report_field(&self, field: &CoreHandle, kind: PressKind) {
        self.machine
            .with_instance_mut(|machine| machine.report_field_press(field, kind));
    }

    fn owns_key(listener: &CoreHandle, key: Key, modifiers: KeyModifiers) -> bool {
        listener
            .with(|listener| {
                listener.as_state_machine_listener().map(|listener| {
                    ListenerInputTypeKeyboard::keyboard_listener_owns_key(
                        Some(listener),
                        key.raw(),
                        modifiers.bits(),
                    )
                })
            })
            .flatten()
            .unwrap_or(false)
    }
    pub fn capture_key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        pressed: bool,
        repeat: bool,
    ) -> bool {
        if !self.registration.capture {
            return false;
        }
        let Some(listener) = self.listener.as_ref() else {
            return false;
        };
        let constraints_met = listener
            .with(|listener| {
                listener.as_state_machine_listener().map(|listener| {
                    ListenerInputTypeKeyboard::keyboard_listener_constraints_met(
                        Some(listener),
                        key.raw(),
                        modifiers.bits(),
                        pressed,
                        repeat,
                    )
                })
            })
            .flatten()
            .unwrap_or(false);
        if constraints_met {
            self.machine.with_instance_mut(|machine| {
                machine.perform_listener_changes(
                    listener,
                    ListenerInvocation::keyboard(key.raw(), modifiers.bits(), pressed, repeat),
                )
            });
        }
        Self::owns_key(listener, key, modifiers)
    }

    pub fn text_input(&mut self, text: &str) -> bool {
        // A TextInput's own insert runs from FocusData::text_input_occurrence,
        // once, ahead of the listeners on it. Each listener here only runs its
        // own actions.
        if self.listener.is_none()
            && let Some(parent) = focus_parent(&self.focus_data)
            && parent
                .with(|parent| parent.as_scripted_drawable().is_some())
                .unwrap_or(false)
        {
            return ScriptedDrawable::text_input_occurrence(&parent, text);
        }
        if let Some(listener) = self.listener.as_ref() {
            self.machine.with_instance_mut(|machine| {
                machine.perform_listener_changes(
                    listener,
                    ListenerInvocation::text_input(text.to_owned()),
                );
            });
        }
        false
    }
}

impl Drop for KeyboardListenerGroup {
    fn drop(&mut self) {
        self.focus_data
            .with_downcast_mut::<FocusData, _>(|focus_data| {
                let listener = RuntimeKeyboardListenerHandle::new(self.occurrence.clone());
                if self.registration.keyboard {
                    if self.registration.capture {
                        focus_data.remove_capture_keyboard_listener(listener.clone());
                    } else {
                        focus_data.remove_keyboard_listener(listener.clone());
                    }
                }
                if self.registration.text {
                    focus_data.remove_text_input_listener(listener);
                }
            });
    }
}
