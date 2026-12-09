use super::nested_animation::{NestedEventListener, NestedEventListenerLinks, NestedEventNotifier};
use crate::mechanical_port::source::{
    advance_flags::AdvanceFlags,
    animation::{
        animation_reset::AnimationReset,
        animation_reset_factory::AnimationResetFactory,
        animation_state::AnimationState,
        blend_animation_1d::BlendAnimation1D,
        blend_animation_direct::BlendAnimationDirect,
        blend_state_instance::BlendAnimationDefinition,
        focus_listener_group::RuntimeFocusListenerGroupHandle,
        gamepad_listener_group::RuntimeGamepadListenerGroupHandle,
        keyboard_listener_group::{KeyboardRegistration, RuntimeKeyboardListenerGroupHandle},
        layer_state::LayerState,
        linear_animation::{LinearAnimation, LinearAnimationOwner},
        linear_animation_instance::LinearAnimationInstance,
        listener_invocation::{ListenerInvocation, ListenerInvocationKind},
        listener_types::listener_input_type_semantic::ListenerInputTypeSemantic,
        listener_types::listener_input_type_viewmodel::ListenerInputTypeViewModel,
        nested_bool::NestedBool,
        nested_number::NestedNumber,
        nested_trigger::NestedTrigger,
        press_group::{PressGroup, PressKind, PressReport, PressSemantic},
        semantic_listener_group::{RuntimeSemanticListenerGroupHandle, SemanticActionType},
        state_instance::RuntimeStateInstanceHandle,
        state_machine::StateMachine,
        state_machine_bool::StateMachineBool,
        state_machine_input_instance::{
            InputInstanceNotifier, SMIBool, SMIInput, SMINumber, SMITrigger,
        },
        state_machine_instance_clusters::{
            CaptureHit, PointerClaim, QueuedFocusEvent, QueuedSemanticEvent, SMIBindables,
            SMIInputExtras, SMIReporting, SMIScripting,
        },
        state_machine_layer::StateMachineLayer,
        state_machine_listener::StateMachineListener,
        state_machine_listener_single::StateMachineListenerSingle,
        state_machine_number::StateMachineNumber,
        state_machine_trigger::StateMachineTrigger,
        state_transition::{AllowTransition, TransitionRuntime},
    },
    artboard::{
        Artboard, MotionTargets, RuntimeArtboardInstanceHandle, RuntimeArtboardInstanceWeakHandle,
    },
    artboard_component_list::ArtboardComponentList,
    audio_event::AudioEvent,
    component_dirt::ComponentDirt,
    constraints::draggable_constraint::DraggableProxy,
    core::CoreHandle,
    data_bind::{
        bindable_property_artboard::BindablePropertyArtboard,
        bindable_property_asset::BindablePropertyAsset,
        bindable_property_boolean::BindablePropertyBoolean,
        bindable_property_color::BindablePropertyColor,
        bindable_property_enum::BindablePropertyEnum,
        bindable_property_integer::BindablePropertyInteger,
        bindable_property_number::BindablePropertyNumber,
        bindable_property_string::BindablePropertyString,
        bindable_property_trigger::BindablePropertyTrigger,
        bindable_property_viewmodel::BindablePropertyViewModel,
        data_bind::DataBind,
        data_bind_container::DataBindContainer,
        data_context::{DataContext, RuntimeDataContextHandle},
    },
    dirtyable::Dirtyable,
    drawable::RuntimeDrawableOccurrence,
    file::DETERMINISTIC_MODE,
    focus_data::FocusData,
    generated::{
        animation::state_transition_base::StateTransitionBase,
        core_registry::CoreRegistry,
        data_bind::{
            bindable_property_base::BindablePropertyBase,
            bindable_property_number_base::BindablePropertyNumberBase,
        },
        event_base::EventBase,
    },
    hit_result::HitResult,
    input::{
        focus_manager::{FocusManager, RuntimeFocusManagerHandle},
        focus_node::FocusNodeRef,
        focusable::{Key, KeyModifiers},
        gamepad_batch::{GamepadBatchState, GamepadDispatcher, GamepadInvocation},
    },
    layout_component::LayoutComponent,
    listener_group::{ListenerGroup, ListenerGroupProvider, RuntimeListenerGroupHandle},
    listener_type::ListenerType,
    math::{mat2d::Mat2D, random::RandomProvider, vec2d::Vec2D},
    pointer_button::PointerButton,
    process_event_result::ProcessEventResult,
    scripted::scripted_object::{ScriptUpdateRequestHost, ScriptedObject},
    scroll_event::ScrollEvent,
    semantic::{
        semantic_data::SemanticData,
        semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
        semantic_node::SemanticNodeRef,
    },
    sidecar::Sidecar,
    text::text_style_reference::{TextStyleReferenceHandle, TextStyleReferenceWeak},
    view_model_type::ViewModelType,
    viewmodel::{
        viewmodel::ViewModel,
        viewmodel_instance_value::{ValueDependentHandle, ViewModelInstanceValue},
        viewmodel_value_dependent::ViewModelValueDependent,
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
    sync::atomic::Ordering,
};

const NOT_ADVANCING: u64 = u64::MAX;
thread_local! {
    // The innermost advancing machine's change window on this thread.
    static ADVANCING_CHANGE_BASELINE: Cell<u64> = const { Cell::new(NOT_ADVANCING) };
}

struct AdvancingChangeWindow {
    outer: Option<u64>,
}

impl AdvancingChangeWindow {
    fn new(bindables: Option<&SMIBindables>) -> Self {
        // Machines with no window leave an enclosing machine's window alone.
        Self {
            outer: bindables.map(|bindables| {
                ADVANCING_CHANGE_BASELINE
                    .with(|baseline| baseline.replace(bindables.change_baseline))
            }),
        }
    }
}

impl Drop for AdvancingChangeWindow {
    fn drop(&mut self) {
        // Restore rather than pop, matching the upstream nested-scope guard.
        if let Some(outer) = self.outer {
            ADVANCING_CHANGE_BASELINE.with(|baseline| baseline.set(outer));
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RuntimeComparisonValue {
    Number(f32),
    Boolean(bool),
    String(String),
    Color(i32),
    Uint(u32),
    ViewModel(Option<CoreHandle>),
}

#[cfg(feature = "testing")]
thread_local! {
    static SETTLED_LAYER_SKIPS: Cell<u64> = const { Cell::new(0) };
    static FROZEN_LAYER_ADVANCES: Cell<u64> = const { Cell::new(0) };
    static FROZEN_POSE_ADVANCES: Cell<u64> = const { Cell::new(0) };
    static HELD_LAYER_ADVANCES: Cell<u64> = const { Cell::new(0) };
    static HOLD_CHECKS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    static REDERIVE_COUNT: Cell<u64> = const { Cell::new(0) };
    static IN_PLACE_HIT_SORTS: Cell<u64> = const { Cell::new(0) };
    static MAPPED_HIT_SORTS: Cell<u64> = const { Cell::new(0) };
}

#[derive(Default)]
struct LayerSettling {
    binds_pending: Cell<bool>,
    any_settled: Cell<bool>,
    destroying: Cell<bool>,
    layers: RefCell<Vec<Rc<Cell<bool>>>>,
    row: Option<crate::mechanical_port::source::artboard::RuntimeArtboardDirtyHandle>,
}
impl LayerSettling {
    fn wake_row(&self) {
        if !self.destroying.get() {
            if let Some(row) = &self.row {
                row.wake_if_quiet_row();
            }
        }
    }
    fn unsettle(&self) {
        self.wake_row();
        if self.any_settled.replace(false) {
            for layer in self.layers.borrow().iter() {
                layer.set(false);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EventReport {
    pub event: Option<CoreHandle>,
    pub seconds_delay: f32,
    /// Host observation identity, preserved while native queues move reports.
    pub host_sequence: u64,
    /// Native model identity at emission time; later rebinding cannot rewrite it.
    pub host_view_model_instance_id: Option<u64>,
    /// The local id of the target of the listener whose action reported this
    /// event, in the machine's artboard. `None` for events reported by a
    /// state, a transition or a keyframe.
    pub listener_target: Option<u32>,
    /// The text in the field the reporting listener is on, as it stood when
    /// the event was reported. `None` when the listener's target is not a
    /// text field, or no listener reported the event, or the report came
    /// past its step's field text bound (`FieldTextWindow`).
    pub field_text: Option<FieldText>,
}

/// A text field's text, as a report carries it. It can hold a password, so
/// its `Debug` names only its length: no log, debug print or snapshot that
/// formats a report writes the text. Copies of one report share one text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FieldText(Rc<str>);

impl FieldText {
    pub fn new(text: &str) -> Self {
        Self(Rc::from(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Debug for FieldText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FieldText(<redacted, {} bytes>)", self.0.len())
    }
}

#[derive(Clone, Copy)]
struct FieldTextAllowance {
    remaining: usize,
    withheld: bool,
}

thread_local! {
    // The field text this thread's reports may still copy while a player
    // step's window is open; `None` outside one.
    static FIELD_TEXT_ALLOWANCE: Cell<Option<FieldTextAllowance>> = const { Cell::new(None) };
}

/// A player step's bound on the field text its reports copy, open for the
/// whole step: its input, its advance and its driver's rounds. While it is
/// open, the reports made on this thread, in any machine, copy at most
/// `bytes` of field text in all. A report past that copies none and the
/// window records it, so the step ends over its bound, as a step whose
/// reports are past its result budget does. Outside a window a report copies
/// its field's text whole.
pub struct FieldTextWindow {
    outer: Option<FieldTextAllowance>,
}

impl FieldTextWindow {
    pub fn open(bytes: usize) -> Self {
        let allowance = FieldTextAllowance {
            remaining: bytes,
            withheld: false,
        };
        Self {
            outer: FIELD_TEXT_ALLOWANCE.with(|cell| cell.replace(Some(allowance))),
        }
    }

    /// Whether a report since the window opened came past its bound and
    /// copied none of its field's text.
    pub fn withheld(&self) -> bool {
        FIELD_TEXT_ALLOWANCE.with(|cell| cell.get().is_some_and(|allowance| allowance.withheld))
    }

    /// A copy of `text` for a report, charged to the open window.
    pub(crate) fn copy(text: &str) -> Option<FieldText> {
        FIELD_TEXT_ALLOWANCE.with(|cell| {
            let Some(mut allowance) = cell.get() else {
                return Some(FieldText::new(text));
            };
            let copied = match allowance.remaining.checked_sub(text.len()) {
                Some(remaining) if !allowance.withheld => {
                    allowance.remaining = remaining;
                    Some(FieldText::new(text))
                }
                _ => {
                    allowance.withheld = true;
                    None
                }
            };
            cell.set(Some(allowance));
            copied
        })
    }
}

impl Drop for FieldTextWindow {
    fn drop(&mut self) {
        FIELD_TEXT_ALLOWANCE.with(|cell| cell.set(self.outer));
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FocusState {
    pub has_focus: bool,
    pub expects_keyboard_input: bool,
}

pub enum InputInstance {
    Bool(Box<SMIBool>),
    Number(Box<SMINumber>),
    Trigger(Box<SMITrigger>),
}

impl InputInstance {
    fn from_definition(definition: &CoreHandle, notifier: InputInstanceNotifier) -> Option<Self> {
        if let Some(instance) = definition.with_downcast::<StateMachineBool, _>(|definition| {
            Self::Bool(Box::new(SMIBool::new(definition, notifier.clone())))
        }) {
            return Some(instance);
        }
        if let Some(instance) = definition.with_downcast::<StateMachineNumber, _>(|definition| {
            Self::Number(Box::new(SMINumber::new(definition, notifier.clone())))
        }) {
            return Some(instance);
        }
        definition.with_downcast::<StateMachineTrigger, _>(|definition| {
            Self::Trigger(Box::new(SMITrigger::new(definition, notifier)))
        })
    }

    fn advanced(&mut self) {
        if let Self::Trigger(trigger) = self {
            trigger.advanced();
        }
    }

    fn base(&self) -> &SMIInput {
        match self {
            Self::Bool(value) => &value.base,
            Self::Number(value) => &value.base,
            Self::Trigger(value) => &value.base,
        }
    }

    fn base_mut(&mut self) -> &mut SMIInput {
        match self {
            Self::Bool(value) => &mut value.base,
            Self::Number(value) => &mut value.base,
            Self::Trigger(value) => &mut value.base,
        }
    }
}

pub struct StateMachineLayerInstance {
    occurrence: RuntimeStateMachineLayerInstanceWeakHandle,
    layer: Option<CoreHandle>,
    any_state_instance: Option<RuntimeStateInstanceHandle>,
    current_state: Option<RuntimeStateInstanceHandle>,
    state_from: Option<RuntimeStateInstanceHandle>,
    transition: Option<CoreHandle>,
    transition_duration_property: Option<CoreHandle>,
    animation_reset: Option<AnimationReset>,
    hold_animation: Option<CoreHandle>,
    mix: f32,
    mix_from: f32,
    hold_time: f32,
    transition_completed: bool,
    hold_animation_from: bool,
    state_machine_changed_on_advance: bool,
    waiting_for_exit: bool,
    settled: Rc<Cell<bool>>,
    // Nuxie state holds (docs/live-moves.md, State holds). Distinct from
    // `hold_animation` and `hold_time`, upstream's pause-on-exit pose.
    has_state_holds: bool,
    current_state_holds: Vec<CoreHandle>,
    from_state_holds: Vec<CoreHandle>,
    /// Whether the layer is held as it stands: after the hold check at the
    /// top of the advance, or after the decision that follows a change.
    state_held: bool,
    /// Whether the layer owes its pose: set by a held advance and by a
    /// change that leaves the layer held, cleared only by `apply`. It outlives
    /// `state_held` when a later change ends the hold before anything is
    /// applied. While it is set, the advance's transition loop applies
    /// nothing, and the layer never settles, so it never freezes before its
    /// pose is written.
    pose_owed: bool,
    held_spill: f32,
}

#[derive(Clone)]
pub struct RuntimeStateMachineLayerInstanceHandle(Rc<RefCell<StateMachineLayerInstance>>);

#[derive(Clone, Default)]
pub struct RuntimeStateMachineLayerInstanceWeakHandle(Weak<RefCell<StateMachineLayerInstance>>);

impl RuntimeStateMachineLayerInstanceHandle {
    fn new(layer: StateMachineLayerInstance) -> Self {
        let handle = Self(Rc::new(RefCell::new(layer)));
        handle.0.borrow_mut().occurrence = handle.downgrade();
        handle
    }
    pub fn downgrade(&self) -> RuntimeStateMachineLayerInstanceWeakHandle {
        RuntimeStateMachineLayerInstanceWeakHandle(Rc::downgrade(&self.0))
    }
    pub fn with_layer<R>(&self, f: impl FnOnce(&StateMachineLayerInstance) -> R) -> R {
        f(&self.0.borrow())
    }
    pub fn with_layer_mut<R>(&self, f: impl FnOnce(&mut StateMachineLayerInstance) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

impl RuntimeStateMachineLayerInstanceWeakHandle {
    pub fn upgrade(&self) -> Option<RuntimeStateMachineLayerInstanceHandle> {
        self.0.upgrade().map(RuntimeStateMachineLayerInstanceHandle)
    }
    pub fn with_layer<R>(&self, f: impl FnOnce(&StateMachineLayerInstance) -> R) -> Option<R> {
        self.upgrade().map(|layer| layer.with_layer(f))
    }
    pub fn with_layer_mut<R>(
        &self,
        f: impl FnOnce(&mut StateMachineLayerInstance) -> R,
    ) -> Option<R> {
        self.upgrade().map(|layer| layer.with_layer_mut(f))
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

impl Default for StateMachineLayerInstance {
    fn default() -> Self {
        Self {
            occurrence: RuntimeStateMachineLayerInstanceWeakHandle::default(),
            layer: None,
            any_state_instance: None,
            current_state: None,
            state_from: None,
            transition: None,
            transition_duration_property: None,
            animation_reset: None,
            transition_completed: false,
            hold_animation_from: false,
            mix: 1.0,
            mix_from: 1.0,
            state_machine_changed_on_advance: false,
            waiting_for_exit: false,
            settled: Rc::new(Cell::new(false)),
            hold_animation: None,
            hold_time: 0.0,
            has_state_holds: false,
            current_state_holds: Vec::new(),
            from_state_holds: Vec::new(),
            state_held: false,
            pose_owed: false,
            held_spill: 0.0,
        }
    }
}

impl StateMachineLayerInstance {
    const MAX_ITERATIONS: usize = 100;

    fn init(&mut self, state_machine_instance: &mut StateMachineInstance, layer: CoreHandle) {
        debug_assert!(self.layer.is_none());
        let entry = layer
            .with_downcast::<StateMachineLayer, _>(StateMachineLayer::entry_state)
            .flatten()
            .expect("an imported state-machine layer has EntryState");
        self.has_state_holds = layer
            .with_downcast::<StateMachineLayer, _>(StateMachineLayer::has_state_holds)
            .expect("a state-machine layer instance retains its StateMachineLayer");
        self.layer = Some(layer);
        self.change_state(state_machine_instance, Some(entry));
    }

    fn make_state_instance(
        state: CoreHandle,
        artboard: &RuntimeArtboardInstanceWeakHandle,
    ) -> RuntimeStateInstanceHandle {
        let behavior = state
            .with(|state| state.layer_state_make_instance(artboard.clone()))
            .flatten()
            .expect("an imported LayerState must provide makeInstance");
        RuntimeStateInstanceHandle::new(state, behavior)
    }

    fn layer_component_events(component: &CoreHandle) -> Vec<CoreHandle> {
        component
            .with(|component| component.state_machine_layer_component_events())
            .flatten()
            .expect("an authored state/transition must expose fire events")
    }

    fn layer_component_listener_actions(component: &CoreHandle) -> Vec<CoreHandle> {
        component
            .with(|component| component.state_machine_layer_component_listener_actions())
            .flatten()
            .expect("an authored state/transition must expose listener actions")
    }

    fn reset_state(&mut self, machine: &mut StateMachineInstance) {
        self.settled.set(false);
        self.state_from = None;
        self.from_state_holds.clear();
        self.current_state = None;
        let entry = self
            .layer
            .as_ref()
            .expect("initialized layer")
            .with_downcast::<StateMachineLayer, _>(StateMachineLayer::entry_state)
            .flatten()
            .expect("an imported state-machine layer has EntryState");
        self.change_state(machine, Some(entry));
    }

    fn resolved_duration(&mut self) -> u32 {
        if let Some(property) = self.transition_duration_property.clone() {
            return self
                .transition_duration_property_value(&property)
                .round()
                .max(0.0) as u32;
        }
        self.transition
            .as_ref()
            .and_then(|transition| {
                transition
                    .with(|transition| transition.state_transition_duration())
                    .flatten()
            })
            .unwrap_or(0)
    }

    fn transition_duration_property_value(&self, property: &CoreHandle) -> f32 {
        property
            .with_downcast::<BindablePropertyNumber, _>(|property| property.base.property_value())
            .unwrap_or(0.0)
    }

    fn resolved_mix_time(&mut self) -> f32 {
        let duration = self.resolved_duration();
        if duration == 0 {
            return 0.0;
        }
        let Some(transition) = self.transition.clone() else {
            return 0.0;
        };
        let duration_is_percentage = transition
            .with(|transition| transition.state_transition_duration_is_percentage())
            .flatten()
            .expect("an authored StateTransition must expose percentage duration");
        if duration_is_percentage {
            let animation = self.state_from.as_ref().and_then(|state| {
                state
                    .definition()
                    .with_downcast::<AnimationState, _>(AnimationState::animation)
                    .flatten()
            });
            let animation_duration = animation
                .as_ref()
                .and_then(|animation| {
                    animation.with_downcast::<LinearAnimation, _>(LinearAnimation::duration_seconds)
                })
                .unwrap_or(0.0);
            duration as f32 / 100.0 * animation_duration
        } else {
            duration as f32 / 1000.0
        }
    }

    fn update_mix(&mut self, machine: &mut StateMachineInstance, seconds: f32) {
        if self.transition.is_some() && self.state_from.is_some() && self.resolved_duration() != 0 {
            let mix_time = self.resolved_mix_time();
            self.mix = if mix_time == 0.0 {
                1.0
            } else {
                (self.mix + seconds / mix_time).clamp(0.0, 1.0)
            };
            if self.mix == 1.0 && !self.transition_completed {
                self.transition_completed = true;
                self.clear_animation_reset();
                let transition = self.transition.clone().expect("active transition");
                let events = Self::layer_component_events(&transition);
                self.fire_events(machine, 1, &events);
                let actions = Self::layer_component_listener_actions(&transition);
                self.perform_listener_actions(machine, 1, &actions);
            }
        } else {
            self.mix = 1.0;
        }
    }

    fn is_frozen(&self, machine: &StateMachineInstance, pose_since: u32) -> bool {
        if !self.settled.get()
            || self.mix != 1.0
            || self.animation_reset.is_some()
            || self.hold_animation.is_some()
            || (self.transition.is_some() && !self.transition_completed)
        {
            return false;
        }
        let Some(current) = &self.current_state else {
            return false;
        };
        if current.with_state(|state| state.keep_going()) {
            return false;
        }
        let state = current.definition();
        if !state
            .with(|state| {
                state
                    .layer_state_settle_flags()
                    .expect("LayerState flags")
                    .1
            })
            .unwrap()
        {
            return false;
        }
        use crate::mechanical_port::source::generated::animation::{
            animation_state_base::AnimationStateBase, any_state_base::AnyStateBase,
            entry_state_base::EntryStateBase, exit_state_base::ExitStateBase,
        };
        match state.core_type() {
            Some(EntryStateBase::TYPE_KEY | ExitStateBase::TYPE_KEY | AnyStateBase::TYPE_KEY) => {
                true
            }
            Some(AnimationStateBase::TYPE_KEY) => current
                .first_animation(|animation| {
                    animation.with_animation(LinearAnimation::num_keyed_objects) == 0
                        || self.is_pose_in_place(
                            machine,
                            animation,
                            state
                                .with_downcast::<AnimationState, _>(AnimationState::speed)
                                .expect("AnimationState definition"),
                            pose_since,
                        )
                })
                .expect("AnimationState instance"),
            _ => false,
        }
    }

    fn is_pose_in_place(
        &self,
        machine: &StateMachineInstance,
        instance: &LinearAnimationInstance,
        state_speed: f32,
        pose_since: u32,
    ) -> bool {
        // Ask in the direction the state plays: a backwards state starts at
        // the animation's end, where a forward one-shot would already be done.
        if instance.keep_going_with_multiplier(state_speed)
            || !instance
                .with_animation(|animation| animation.applies_key_frame_values_at(instance.time()))
        {
            return false;
        }
        let (serial, source) = machine
            .artboard_instance
            .with_artboard(|artboard| (artboard.change_serial(), artboard.artboard_source_handle()))
            .expect("a state machine retains its ArtboardInstance");
        if serial != pose_since {
            return false;
        }
        if source.as_ref().map_or_else(
            || {
                machine
                    .artboard_instance
                    .with_artboard(|artboard| artboard.has_key_frame_source_binds())
                    .expect("a state machine retains its ArtboardInstance")
            },
            |source| {
                source
                    .with_downcast::<Artboard, _>(Artboard::has_key_frame_source_binds)
                    .expect("live artboard source")
            },
        ) {
            return false;
        }
        if let Some(interpolator) = self.transition.as_ref().and_then(|transition| {
            transition
                .with(|transition| transition.state_transition_interpolator())
                .flatten()
        }) {
            if crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(&interpolator, 1.0)
                .expect("transition interpolator")
                != 1.0
            {
                return false;
            }
        }
        true
    }

    #[cfg(feature = "testing")]
    fn verify_frozen_pose(&self, machine: &StateMachineInstance) {
        use crate::mechanical_port::source::animation::{
            keyed_object::KeyedObject, keyed_property::KeyedProperty, keyframe_bool::KeyFrameBool,
            keyframe_color::KeyFrameColor, keyframe_double::KeyFrameDouble,
            keyframe_id::KeyFrameId, keyframe_int::KeyFrameInt, keyframe_string::KeyFrameString,
            keyframe_uint::KeyFrameUint,
        };
        use crate::mechanical_port::source::generated::animation::animation_state_base::AnimationStateBase;
        let Some(current) = &self.current_state else {
            return;
        };
        if current.definition().core_type() != Some(AnimationStateBase::TYPE_KEY) {
            return;
        }
        current.first_animation(|instance| {
            instance.with_animation(|animation| {
                if animation.num_keyed_objects() == 0 {
                    return;
                }
                FROZEN_POSE_ADVANCES.with(|count| count.set(count.get().wrapping_add(1)));
                let seconds = animation.base.cells().quantized(instance.time());
                for o in 0..animation.num_keyed_objects() {
                    let keyed_object = animation.get_object(o).expect("keyed object");
                    let (object_id, properties) = keyed_object.with_downcast::<KeyedObject, _>(|object| {
                        (object.base.object_id(), object.keyed_properties().to_vec())
                    }).expect("keyed object");
                    let Some(object) = machine.resolve_artboard_object(object_id) else {
                        continue;
                    };
                    for property in properties {
                        let (key, frames) = property.with_downcast::<KeyedProperty, _>(|property| {
                            (property.base.property_key(), property.keyframes().to_vec())
                        }).expect("keyed property");
                        if frames.is_empty() || CoreRegistry::is_callback(key) {
                            continue;
                        }
                        let frame_seconds = |frame: &CoreHandle| frame.with(|frame| frame.keyframe_seconds()).flatten().expect("keyframe seconds");
                        let frame = if frames.len() == 1 || seconds <= frame_seconds(&frames[0]) {
                            &frames[0]
                        } else {
                            frames.last().unwrap()
                        };
                        if frames.len() > 1 && frame == frames.last().unwrap() && seconds < frame_seconds(frame) {
                            eprintln!("Frozen animation {} is between keyframes of property {} at {}", animation.base.name(), key, seconds);
                            std::process::abort();
                        }
                        let key = key as i32;
                        let in_place = if let Some(value) = frame.with_downcast::<KeyFrameDouble, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_double_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameColor, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_color_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameId, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_uint_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameUint, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_uint_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameInt, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_int_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameBool, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_bool_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameString, _>(|frame| frame.base.value().to_owned()) {
                            CoreRegistry::get_string_handle(&object, key) == Some(value)
                        } else {
                            eprintln!("Frozen animation {} keys property {} with an unverifiable keyframe type {:?}", animation.base.name(), key, frame.core_type());
                            std::process::abort();
                        };
                        if !in_place {
                            let layer_name = self.layer.as_ref().and_then(|layer| layer.with(|layer| layer.state_machine_component_name())).flatten().unwrap_or_default();
                            let artboard_name = machine.artboard_instance.with_artboard(|artboard| artboard.name().to_owned()).unwrap_or_default();
                            eprintln!("Frozen animation {} in layer {} on artboard {} would have changed property {} of object {}", animation.base.name(), layer_name, artboard_name, key, object_id);
                            std::process::abort();
                        }
                    }
                }
            });
        }).expect("AnimationState instance");
    }

    fn advance(
        &mut self,
        machine: &mut StateMachineInstance,
        seconds: f32,
        new_frame: bool,
        pose_since: u32,
    ) -> bool {
        #[cfg(feature = "tools")]
        let _write_source = super::super::viewmodel::write_attribution::WriteAttributionScope::new(
            super::super::viewmodel::write_attribution::WriteSourceKind::layer,
            self.layer.as_ref().map_or(0, CoreHandle::slot_address),
            Some(machine as *const StateMachineInstance as usize),
        );
        if new_frame {
            self.state_machine_changed_on_advance = false;
        }
        self.state_held = self.has_state_holds && self.is_state_held(machine);
        if self.state_held {
            return self.advance_held(machine);
        }
        if self.is_frozen(machine, pose_since) {
            machine.mark_frozen_layer_searched(&self.occurrence);
            #[cfg(feature = "testing")]
            FROZEN_LAYER_ADVANCES.with(|count| count.set(count.get() + 1));
            #[cfg(feature = "testing")]
            self.verify_frozen_pose(machine);
            return false;
        }
        if let Some(current) = self.current_state.clone() {
            // A spill kept while held reaches the state it was kept for now.
            let seconds = seconds + std::mem::take(&mut self.held_spill);
            current.with_state_mut(|state| state.advance(seconds, machine));
        }
        self.update_mix(machine, seconds);
        if let Some(from) = self.state_from.clone()
            && self.mix < 1.0
            && !self.hold_animation_from
        {
            from.with_state_mut(|state| state.advance(seconds, machine));
        }
        self.apply(machine);
        let mut changed = false;
        for iteration in 0.. {
            if !self.update_state(machine) {
                break;
            }
            changed = true;
            // Once a change leaves the layer held, the layer owes its pose
            // and the advance writes nothing more, even after a later change
            // in it ends the hold.
            if !self.pose_owed {
                self.apply(machine);
            }
            if iteration == Self::MAX_ITERATIONS {
                self.report_max_iterations(machine);
                return false;
            }
        }
        if let Some(current) = self.current_state.clone() {
            current.with_state_mut(|state| state.clear_spilled_time());
        }
        changed
            || self.mix != 1.0
            || self.waiting_for_exit
            || self
                .current_state
                .as_ref()
                .is_some_and(|current| current.with_state(|state| state.keep_going()))
    }

    fn report_max_iterations(&self, machine: &StateMachineInstance) {
        let machine_name = machine.name();
        let layer = self.layer.as_ref();
        let artboard = &machine.artboard_instance;
        eprintln!(
            "{} StateMachine exceeded max iterations in layer {} on artboard {}",
            machine_name,
            layer
                .and_then(|layer| layer.with(|layer| layer.state_machine_component_name()))
                .flatten()
                .unwrap_or_else(|| "[LY Not found]".to_owned()),
            artboard
                .with_artboard(|artboard| artboard.name().to_owned())
                .unwrap_or_else(|| "[AB Not found]".to_owned())
        );
    }

    /// Nuxie state holds: whether a hold of the current state passes, or,
    /// while a mix runs, a hold of the state it mixes from.
    fn is_state_held(&mut self, machine: &mut StateMachineInstance) -> bool {
        #[cfg(feature = "testing")]
        HOLD_CHECKS.with(|count| count.set(count.get() + 1));
        Self::any_hold_passes(&self.current_state_holds, machine, &self.occurrence)
            || (self.state_from.is_some()
                && self.mix < 1.0
                && Self::any_hold_passes(&self.from_state_holds, machine, &self.occurrence))
    }

    fn any_hold_passes(
        holds: &[CoreHandle],
        machine: &mut StateMachineInstance,
        layer: &RuntimeStateMachineLayerInstanceWeakHandle,
    ) -> bool {
        holds.iter().any(|hold| {
            hold.with(|hold| {
                hold.as_state_transition().is_some_and(|hold| {
                    hold.hold_passes(machine, layer.clone(), &DirectTransitionRuntime::plain())
                })
            })
            .expect("a layer instance retains its state holds")
        })
    }

    /// A held advance: no clock moves and nothing is applied, but transitions
    /// are still taken. It writes nothing even when a transition it takes
    /// ends the hold, and the layer owes its pose until the next advance, the
    /// first released one, applies it.
    fn advance_held(&mut self, machine: &mut StateMachineInstance) -> bool {
        self.settled.set(false);
        self.pose_owed = true;
        #[cfg(feature = "testing")]
        HELD_LAYER_ADVANCES.with(|count| count.set(count.get() + 1));
        for iteration in 0.. {
            if !self.update_state(machine) {
                break;
            }
            if iteration == Self::MAX_ITERATIONS {
                self.report_max_iterations(machine);
                return false;
            }
        }
        if let Some(current) = self.current_state.clone() {
            current.with_state_mut(|state| state.clear_spilled_time());
        }
        true
    }

    fn is_transitioning(&mut self) -> bool {
        self.transition.is_some()
            && self.state_from.is_some()
            && self.resolved_duration() != 0
            && self.mix < 1.0
    }

    fn ensure_any_state_instance(&mut self, machine: &StateMachineInstance) {
        if self.any_state_instance.is_some() {
            return;
        }
        let Some(any_state) = self.layer.as_ref().and_then(|layer| {
            layer
                .with_downcast::<StateMachineLayer, _>(StateMachineLayer::any_state)
                .flatten()
        }) else {
            return;
        };
        if any_state
            .with(|state| state.layer_state_transition_count())
            .flatten()
            .expect("an authored LayerState must expose transition count")
            == 0
        {
            return;
        }
        // Recheck on every update until needed, including transitions added
        // after construction. The layer definition itself remains pinned.
        self.any_state_instance = Some(Self::make_state_instance(
            any_state,
            &machine.artboard_instance,
        ));
    }

    fn update_state(&mut self, machine: &mut StateMachineInstance) -> bool {
        // A held layer's mix never advances, so it searches during the mix.
        if !self.state_held
            && self.is_transitioning()
            && !self
                .transition
                .as_ref()
                .expect("active transition")
                .with(|transition| transition.state_transition_enable_early_exit())
                .flatten()
                .expect("an authored StateTransition must expose early-exit enablement")
        {
            machine.mark_view_model_changes_searched(&self.occurrence);
            return false;
        }
        self.waiting_for_exit = false;
        self.ensure_any_state_instance(machine);
        if self.settled.get() {
            machine.mark_view_model_changes_searched(&self.occurrence);
            #[cfg(feature = "testing")]
            {
                self.verify_settled(machine);
                SETTLED_LAYER_SKIPS.with(|count| count.set(count.get() + 1));
            }
            return false;
        }
        machine.mark_view_model_changes_searched(&self.occurrence);
        if let Some(any_state) = self.any_state_instance.clone() {
            if self.try_change_state_from(machine, Some(any_state)) {
                return true;
            }
        }
        if let Some(current_state) = self.current_state.clone() {
            if self.try_change_state_from(machine, Some(current_state)) {
                return true;
            }
        }
        // A layer that owes its pose never settles, so it never freezes
        // before the pose is written, even once a change has ended its hold.
        if !self.waiting_for_exit
            && !machine.settling.binds_pending.get()
            && Self::is_settle_safe(self.any_state_instance.as_ref())
            && Self::is_settle_safe(self.current_state.as_ref())
            && !self.pose_owed
        {
            self.settled.set(true);
            machine.settling.any_settled.set(true);
        }
        false
    }

    fn is_settle_safe(state: Option<&RuntimeStateInstanceHandle>) -> bool {
        state.is_none_or(|state| {
            state
                .definition()
                .with(|state| {
                    state
                        .layer_state_settle_flags()
                        .expect("LayerState flags")
                        .0
                })
                .unwrap()
        })
    }

    #[cfg(feature = "testing")]
    fn verify_settled(&mut self, machine: &mut StateMachineInstance) {
        for from in [self.any_state_instance.clone(), self.current_state.clone()]
            .into_iter()
            .flatten()
        {
            let state = from.definition();
            let transitions = state
                .with(|state| {
                    (0..state.layer_state_transition_count().unwrap())
                        .filter_map(|i| state.layer_state_transition(i))
                        .collect::<Vec<_>>()
                })
                .unwrap();
            for transition in transitions {
                let to = transition
                    .with(|transition| transition.state_transition_state_to())
                    .flatten();
                if self.can_change_state(&to) {
                    let allowed = transition
                        .with(|transition| {
                            transition.state_transition_allowed(
                                &from,
                                machine,
                                self.occurrence.clone(),
                            )
                        })
                        .flatten()
                        .unwrap();
                    assert_eq!(
                        allowed,
                        AllowTransition::No,
                        "settled layer would have taken a transition"
                    );
                }
            }
        }
    }

    fn fire_events(
        &mut self,
        machine: &mut StateMachineInstance,
        occurrence: u8,
        events: &[CoreHandle],
    ) {
        for event in events {
            let scheduled = event
                .with(|event| event.state_machine_fire_action_occurs())
                .flatten()
                .expect("an authored fire action must expose occurrence");
            if scheduled.0 == occurrence {
                let performed = event
                    .with_mut(|event| event.state_machine_fire_action_perform(machine))
                    .unwrap_or(false);
                assert!(performed, "an authored fire action must expose perform");
            }
        }
    }

    fn perform_listener_actions(
        &mut self,
        machine: &mut StateMachineInstance,
        occurrence: u8,
        actions: &[CoreHandle],
    ) {
        let mut performed_any = false;
        for action in actions {
            let scheduled = crate::mechanical_port::source::animation::state_machine_fire_action::StateMachineFireOccurance(occurrence);
            let matches = action
                .with(|action| action.listener_action_matches(scheduled))
                .flatten()
                .expect("an authored listener action must expose scheduled occurrence");
            if matches {
                let invocation = ListenerInvocation::none();
                let performed = machine.perform_listener_action_occurrence(action, &invocation);
                assert!(performed, "an authored listener action must expose perform");
                performed_any = true;
            }
        }
        if performed_any {
            machine.data_bind_container.update_data_binds(false);
        }
    }

    fn can_change_state(&mut self, state_to: &Option<CoreHandle>) -> bool {
        self.current_state
            .as_ref()
            .map(RuntimeStateInstanceHandle::definition_ref)
            != state_to.as_ref()
    }

    fn change_state(&mut self, machine: &mut StateMachineInstance, state_to: Option<CoreHandle>) {
        if self
            .current_state
            .as_ref()
            .map(RuntimeStateInstanceHandle::definition_ref)
            == state_to.as_ref()
        {
            return;
        }
        self.settled.set(false);
        if self.has_state_holds {
            self.current_state_holds = match (&state_to, &self.layer) {
                (Some(state), Some(layer)) => layer
                    .with_downcast::<StateMachineLayer, _>(|layer| layer.state_holds_of(state))
                    .expect("a state-machine layer instance retains its StateMachineLayer"),
                _ => Vec::new(),
            };
            self.held_spill = 0.0;
        }
        if let Some(current) = self.current_state.clone() {
            let state = current.definition();
            let events = Self::layer_component_events(&state);
            self.fire_events(machine, 1, &events);
            let actions = Self::layer_component_listener_actions(&state);
            self.perform_listener_actions(machine, 1, &actions);
        }
        let Some(state_to) = state_to else {
            self.current_state = None;
            return;
        };
        let current = Self::make_state_instance(state_to, &machine.artboard_instance);
        self.current_state = Some(current.clone());
        let state = current.definition();
        let events = Self::layer_component_events(&state);
        self.fire_events(machine, 0, &events);
        let actions = Self::layer_component_listener_actions(&state);
        self.perform_listener_actions(machine, 0, &actions);
    }

    fn find_random_transition(
        &mut self,
        machine: &mut StateMachineInstance,
        from_instance: RuntimeStateInstanceHandle,
    ) -> Option<CoreHandle> {
        let state = from_instance.definition_ref();
        let mut total_weight = 0u32;
        let transition_count = state
            .with(|state| state.layer_state_transition_count())
            .flatten()
            .expect("an authored LayerState must expose transition count");
        for index in 0..transition_count {
            let Some(transition) = state
                .with(|state| state.layer_state_transition(index))
                .flatten()
            else {
                continue;
            };
            let state_to = transition
                .with(|transition| transition.state_transition_state_to())
                .flatten();
            if self.can_change_state(&state_to) {
                let allowed = transition
                    .with(|transition| {
                        transition.state_transition_allowed(
                            &from_instance,
                            machine,
                            self.occurrence.clone(),
                        )
                    })
                    .flatten()
                    .expect("an authored transition exposes allowed behavior");
                if allowed == AllowTransition::Yes {
                    let weight = transition
                        .with(|transition| transition.state_transition_random_weight())
                        .flatten()
                        .expect("an authored StateTransition must expose random weight");
                    transition.with_mut(|transition| {
                        transition.state_transition_set_evaluated_random_weight(weight);
                    });
                    total_weight = total_weight.wrapping_add(weight);
                } else {
                    transition.with_mut(|transition| {
                        transition.state_transition_set_evaluated_random_weight(0);
                    });
                    if allowed == AllowTransition::WaitingForExit {
                        self.waiting_for_exit = true;
                    }
                }
            } else {
                transition.with_mut(|transition| {
                    transition.state_transition_set_evaluated_random_weight(0);
                });
            }
        }
        if total_weight == 0 {
            return None;
        }
        let random_weight = RandomProvider::generate_random_float() as f64 * total_weight as f64;
        let mut current_weight = 0.0;
        let mut index = 0;
        while index
            < state
                .with(|state| state.layer_state_transition_count())
                .flatten()
                .unwrap_or(0)
        {
            let transition = state
                .with(|state| state.layer_state_transition(index))
                .flatten();
            index += 1;
            let Some(transition) = transition else {
                continue;
            };
            let weight = transition
                .with(|transition| transition.state_transition_evaluated_random_weight())
                .flatten()
                .expect("an authored StateTransition must expose evaluated random weight")
                as f64;
            if current_weight + weight > random_weight {
                transition.with_mut(|transition| {
                    transition.state_transition_use_layer(machine, self.occurrence.clone());
                });
                return Some(transition);
            }
            current_weight += weight;
        }
        None
    }

    fn find_allowed_transition(
        &mut self,
        machine: &mut StateMachineInstance,
        from_instance: RuntimeStateInstanceHandle,
    ) -> Option<CoreHandle> {
        let state = from_instance.definition_ref();
        let flags = state
            .with(|state| state.layer_state_flags())
            .flatten()
            .expect("an imported LayerState must expose flags");
        if flags & 1 != 0 {
            return self.find_random_transition(machine, from_instance);
        }
        let transition_count = state
            .with(|state| state.layer_state_transition_count())
            .flatten()
            .expect("an authored LayerState must expose transition count");
        for index in 0..transition_count {
            let Some(transition) = state
                .with(|state| state.layer_state_transition(index))
                .flatten()
            else {
                continue;
            };
            // The target check and allowed read the transition; its
            // conditions may run scripts, so the transition is only shared
            // while they do. The weight writes and useInLayer follow under
            // their own borrow.
            let current = self
                .current_state
                .as_ref()
                .map(RuntimeStateInstanceHandle::definition_ref);
            let occurrence = &self.occurrence;
            let allowed = transition
                .with(|transition| {
                    let state_to = transition.state_transition_state_to();
                    // can_change_state: a transition to the current state is skipped.
                    if current == state_to.as_ref() {
                        return None;
                    }
                    Some(
                        transition
                            .state_transition_allowed(&from_instance, machine, occurrence.clone())
                            .expect("an authored transition exposes allowed behavior"),
                    )
                })
                .expect("live authored transition");
            if let Some(allowed) = allowed {
                // Live: it was read just above.
                transition.with_mut(|transition| {
                    if allowed == AllowTransition::Yes {
                        let weight = transition
                            .state_transition_random_weight()
                            .expect("an authored StateTransition must expose random weight");
                        transition.state_transition_set_evaluated_random_weight(weight);
                        transition.state_transition_use_layer(machine, occurrence.clone());
                    } else {
                        transition.state_transition_set_evaluated_random_weight(0);
                    }
                });
            }
            match allowed {
                None => continue,
                Some(AllowTransition::Yes) => return Some(transition),
                Some(AllowTransition::WaitingForExit) => self.waiting_for_exit = true,
                Some(_) => {}
            }
        }
        None
    }

    fn clear_animation_reset(&mut self) {
        if let Some(reset) = self.animation_reset.take() {
            AnimationResetFactory::release(reset);
        }
    }

    fn build_animation_reset_for_transition(&mut self, machine: &StateMachineInstance) {
        let animations = [self.state_from.as_ref(), self.current_state.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|state| {
                state
                    .definition()
                    .with_downcast::<AnimationState, _>(AnimationState::animation)
                    .flatten()
            })
            .collect::<Vec<_>>();
        let artboard = machine
            .artboard_instance
            .upgrade()
            .expect("a state-machine layer retains its artboard instance");
        self.animation_reset = Some(AnimationResetFactory::from_animation_handles(
            &animations,
            &artboard,
            false,
        ));
    }

    fn profile_state_name(instance: Option<&RuntimeStateInstanceHandle>) -> String {
        use crate::mechanical_port::source::generated::animation::{
            animation_state_base::AnimationStateBase, any_state_base::AnyStateBase,
            entry_state_base::EntryStateBase, exit_state_base::ExitStateBase,
        };
        let Some(instance) = instance else {
            return "(null)".to_owned();
        };
        let state = instance.definition();
        if state.is_type_of(AnimationStateBase::TYPE_KEY) {
            return state
                .with_downcast::<AnimationState, _>(AnimationState::animation)
                .flatten()
                .and_then(|animation| {
                    animation.with_downcast::<LinearAnimation, _>(|animation| {
                        animation.base.name().to_owned()
                    })
                })
                .unwrap_or_else(|| "Animation".to_owned());
        }
        if state.is_type_of(EntryStateBase::TYPE_KEY) {
            "Entry"
        } else if state.is_type_of(ExitStateBase::TYPE_KEY) {
            "Exit"
        } else if state.is_type_of(AnyStateBase::TYPE_KEY) {
            "Any"
        } else {
            "Blend"
        }
        .to_owned()
    }

    fn try_change_state_from(
        &mut self,
        machine: &mut StateMachineInstance,
        from_instance: Option<RuntimeStateInstanceHandle>,
    ) -> bool {
        let Some(from_instance) = from_instance else {
            return false;
        };
        let out_state = self.current_state.clone();
        let Some(transition) = self.find_allowed_transition(machine, from_instance) else {
            return false;
        };
        self.clear_animation_reset();
        let state_to = transition
            .with(|transition| transition.state_transition_state_to())
            .flatten();
        let out_state_holds = std::mem::take(&mut self.current_state_holds);
        self.change_state(machine, state_to);
        self.state_machine_changed_on_advance = true;
        {
            use crate::mechanical_port::source::profiler::rive_profile;
            if rive_profile::global_transition_enabled() {
                let artboard = machine
                    .artboard_instance
                    .upgrade()
                    .expect("live layer Artboard");
                let artboard_name =
                    artboard.with_artboard(|artboard| artboard.base.name().to_owned());
                let layer_name = self
                    .layer
                    .as_ref()
                    .expect("layer definition")
                    .with_downcast::<StateMachineLayer, _>(|layer| layer.base.name().to_owned())
                    .expect("live StateMachineLayer");
                rive_profile::record_global_transition(
                    &artboard_name,
                    &machine.name(),
                    &layer_name,
                    &Self::profile_state_name(out_state.as_ref()),
                    &Self::profile_state_name(self.current_state.as_ref()),
                    &rive_profile::artboard_path(&artboard.core_handle()),
                );
            }
        }
        self.transition = Some(transition.clone());
        self.transition_duration_property = machine.find_transition_property_instance(
            &transition,
            StateTransitionBase::DURATION_PROPERTY_KEY as u32,
        );
        let events = Self::layer_component_events(&transition);
        self.fire_events(machine, 0, &events);
        let actions = Self::layer_component_listener_actions(&transition);
        self.perform_listener_actions(machine, 0, &actions);
        self.transition_completed = self.resolved_duration() == 0;
        if self.transition_completed {
            let events = Self::layer_component_events(&transition);
            self.fire_events(machine, 1, &events);
            let actions = Self::layer_component_listener_actions(&transition);
            self.perform_listener_actions(machine, 1, &actions);
        }
        self.state_from = out_state;
        self.from_state_holds = out_state_holds;
        if !self.transition_completed {
            self.build_animation_reset_for_transition(machine);
        }
        if let Some(out_state) = self.state_from.clone() {
            let hold_animation = out_state
                .definition()
                .with_downcast::<AnimationState, _>(AnimationState::animation)
                .flatten();
            let use_exit = transition
                .with(|transition| {
                    transition
                        .as_state_transition()
                        .map(|transition| transition.enable_exit_time())
                })
                .flatten()
                .expect("an authored StateTransition must expose exit-time enablement")
                && hold_animation.is_some();
            let pause_on_exit = transition
                .with(|transition| transition.state_transition_pause_on_exit())
                .flatten()
                .expect("an authored StateTransition must expose pause-on-exit");
            let applied = if pause_on_exit && use_exit {
                let exit_time_is_percentage = transition
                    .with(|transition| {
                        transition
                            .as_state_transition()
                            .map(|transition| transition.exit_time_is_percentage())
                    })
                    .flatten()
                    .expect("an authored StateTransition must expose exit-time units");
                let authored_exit_time = transition
                    .with(|transition| {
                        transition
                            .as_state_transition()
                            .map(|transition| transition.base.exit_time())
                    })
                    .flatten()
                    .expect("an authored StateTransition must expose exit time");
                let exit_time = if exit_time_is_percentage {
                    let exit_animation = transition
                        .with_downcast::<crate::mechanical_port::source::animation::blend_state_transition::BlendStateTransition, _>(|transition| transition.exit_time_animation(Some(&out_state)))
                        .unwrap_or_else(|| hold_animation.clone());
                    let (start, duration) = exit_animation
                        .and_then(|animation| {
                            animation.with_downcast::<LinearAnimation, _>(|animation| {
                                (animation.start_time(), animation.duration_seconds())
                            })
                        })
                        .unwrap_or((0.0, 0.0));
                    start + authored_exit_time as f32 / 100.0 * duration
                } else {
                    authored_exit_time as f32 / 1000.0
                };
                out_state.first_animation(|animation| animation.set_time(exit_time));
                true
            } else {
                use_exit
            };
            if applied {
                self.hold_animation = hold_animation;
                self.hold_time = out_state
                    .first_animation(|animation| animation.time())
                    .unwrap_or(0.0);
            }
        }
        self.mix_from = self.mix;
        if self.mix != 0.0 {
            self.hold_animation_from = transition
                .with(|transition| transition.state_transition_pause_on_exit())
                .flatten()
                .expect("an authored StateTransition must expose pause-on-exit");
        }
        // Nuxie state holds: whether the layer is held as it stands after
        // this change. A held layer owes its pose and keeps the spill for its
        // first released advance, so the new state starts at 0 and reports
        // nothing.
        if self.has_state_holds {
            #[cfg(feature = "testing")]
            HOLD_CHECKS.with(|count| count.set(count.get() + 1));
            self.state_held =
                Self::any_hold_passes(&self.current_state_holds, machine, &self.occurrence)
                    || (self.resolved_mix_time() > 0.0
                        && Self::any_hold_passes(
                            &self.from_state_holds,
                            machine,
                            &self.occurrence,
                        ));
            if self.state_held {
                self.settled.set(false);
                self.pose_owed = true;
            }
        }
        if let Some(current) = self.current_state.clone() {
            let advance_time = self
                .state_from
                .as_ref()
                .filter(|from| {
                    from.definition()
                        .is_type_of(crate::mechanical_port::source::generated::animation::animation_state_base::AnimationStateBase::TYPE_KEY)
                })
                .and_then(|from| from.first_animation(|animation| animation.spilled_time()))
                .unwrap_or(0.0);
            if self.state_held {
                self.held_spill = advance_time;
            } else {
                current.with_state_mut(|state| state.advance(advance_time, machine));
            }
        }
        self.mix = 0.0;
        self.update_mix(machine, 0.0);
        self.waiting_for_exit = false;
        true
    }

    fn apply(&mut self, machine: &StateMachineInstance) {
        // The only place a layer's owed pose is paid.
        self.pose_owed = false;
        if let Some(animation_reset) = self.animation_reset.as_ref() {
            let mut artboard = machine
                .artboard_instance
                .upgrade()
                .expect("a state-machine layer retains its artboard instance");
            animation_reset.apply(&mut artboard);
        }
        if let Some(hold_animation) = self.hold_animation.clone() {
            let artboard = machine
                .artboard_instance
                .upgrade()
                .expect("a state-machine layer retains its artboard instance");
            artboard.apply_linear_animation_owner(
                &LinearAnimationOwner::Authored(hold_animation),
                self.hold_time,
                self.mix_from,
                None,
            );
            self.hold_animation = None;
        }
        let interpolator = self.transition.as_ref().and_then(|transition| {
            transition
                .with(|transition| transition.state_transition_interpolator())
                .flatten()
        }).map(|interpolator| {
            if interpolator.is_type_of(crate::source::generated::scripted::scripted_interpolator_base::ScriptedInterpolatorBase::TYPE_KEY) {
                machine.scripted_object(&interpolator).unwrap_or(interpolator)
            } else {
                interpolator
            }
        });
        if let Some(state_from) = self.state_from.clone().filter(|_| self.mix < 1.0) {
            let mix = interpolator
                .as_ref()
                .and_then(|interpolator| {
                    crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(interpolator, self.mix_from)
                })
                .unwrap_or(self.mix_from);
            state_from.with_state_mut(|state| state.apply(&machine.artboard_instance, mix));
        }
        if let Some(current_state) = self.current_state.clone() {
            let mix = interpolator
                .as_ref()
                .and_then(|interpolator| {
                    crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(interpolator, self.mix)
                })
                .unwrap_or(self.mix);
            current_state.with_state_mut(|state| state.apply(&machine.artboard_instance, mix));
        }
    }

    fn current_state(&mut self) -> Option<CoreHandle> {
        let current = self.current_state.clone()?;
        Some(current.definition())
    }

    fn current_animation(&mut self) -> Option<RuntimeStateInstanceHandle> {
        self.current_state.clone().filter(|current| {
            current
                .definition()
                .with_downcast::<AnimationState, _>(AnimationState::animation)
                .flatten()
                .is_some()
        })
    }

    /// Nuxie: `init` for an animator, whose keyed objects name `targets` by
    /// slot (`artboard_motions`). The file path (`init`) stays untouched.
    fn init_on(
        &mut self,
        state_machine_instance: &mut StateMachineInstance,
        layer: CoreHandle,
        targets: &Rc<MotionTargets>,
    ) {
        debug_assert!(self.layer.is_none());
        let entry = layer
            .with_downcast::<StateMachineLayer, _>(StateMachineLayer::entry_state)
            .flatten()
            .expect("an imported state-machine layer has EntryState");
        self.has_state_holds = layer
            .with_downcast::<StateMachineLayer, _>(StateMachineLayer::has_state_holds)
            .expect("a state-machine layer instance retains its StateMachineLayer");
        self.layer = Some(layer);
        self.change_state_on(state_machine_instance, Some(entry), targets);
    }

    fn make_animator_state_instance(
        state: CoreHandle,
        artboard: &RuntimeArtboardInstanceWeakHandle,
        targets: &Rc<MotionTargets>,
    ) -> RuntimeStateInstanceHandle {
        let behavior = state
            .with(|state| state.layer_state_make_animator_instance(artboard.clone(), targets))
            .flatten()
            .expect("an imported LayerState must provide makeInstance");
        RuntimeStateInstanceHandle::new(state, behavior)
    }

    #[cfg(feature = "testing")]
    fn verify_frozen_pose_on(&self, machine: &StateMachineInstance, targets: &MotionTargets) {
        use crate::mechanical_port::source::animation::{
            keyed_object::KeyedObject, keyed_property::KeyedProperty, keyframe_bool::KeyFrameBool,
            keyframe_color::KeyFrameColor, keyframe_double::KeyFrameDouble,
            keyframe_id::KeyFrameId, keyframe_int::KeyFrameInt, keyframe_string::KeyFrameString,
            keyframe_uint::KeyFrameUint,
        };
        use crate::mechanical_port::source::generated::animation::animation_state_base::AnimationStateBase;
        let Some(current) = &self.current_state else {
            return;
        };
        if current.definition().core_type() != Some(AnimationStateBase::TYPE_KEY) {
            return;
        }
        current.first_animation(|instance| {
            instance.with_animation(|animation| {
                if animation.num_keyed_objects() == 0 {
                    return;
                }
                FROZEN_POSE_ADVANCES.with(|count| count.set(count.get().wrapping_add(1)));
                let seconds = animation.base.cells().quantized(instance.time());
                for o in 0..animation.num_keyed_objects() {
                    let keyed_object = animation.get_object(o).expect("keyed object");
                    let (object_id, properties) = keyed_object.with_downcast::<KeyedObject, _>(|object| {
                        (object.base.object_id(), object.keyed_properties().to_vec())
                    }).expect("keyed object");
                    let Some(object) = targets.resolve(object_id) else {
                        continue;
                    };
                    for property in properties {
                        let (key, frames) = property.with_downcast::<KeyedProperty, _>(|property| {
                            (property.base.property_key(), property.keyframes().to_vec())
                        }).expect("keyed property");
                        if frames.is_empty() || CoreRegistry::is_callback(key) {
                            continue;
                        }
                        let frame_seconds = |frame: &CoreHandle| frame.with(|frame| frame.keyframe_seconds()).flatten().expect("keyframe seconds");
                        let frame = if frames.len() == 1 || seconds <= frame_seconds(&frames[0]) {
                            &frames[0]
                        } else {
                            frames.last().unwrap()
                        };
                        if frames.len() > 1 && frame == frames.last().unwrap() && seconds < frame_seconds(frame) {
                            eprintln!("Frozen animation {} is between keyframes of property {} at {}", animation.base.name(), key, seconds);
                            std::process::abort();
                        }
                        let key = key as i32;
                        let in_place = if let Some(value) = frame.with_downcast::<KeyFrameDouble, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_double_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameColor, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_color_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameId, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_uint_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameUint, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_uint_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameInt, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_int_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameBool, _>(|frame| frame.base.value()) {
                            CoreRegistry::get_bool_handle(&object, key) == Some(value)
                        } else if let Some(value) = frame.with_downcast::<KeyFrameString, _>(|frame| frame.base.value().to_owned()) {
                            CoreRegistry::get_string_handle(&object, key) == Some(value)
                        } else {
                            eprintln!("Frozen animation {} keys property {} with an unverifiable keyframe type {:?}", animation.base.name(), key, frame.core_type());
                            std::process::abort();
                        };
                        if !in_place {
                            let layer_name = self.layer.as_ref().and_then(|layer| layer.with(|layer| layer.state_machine_component_name())).flatten().unwrap_or_default();
                            let artboard_name = machine.artboard_instance.with_artboard(|artboard| artboard.name().to_owned()).unwrap_or_default();
                            eprintln!("Frozen animation {} in layer {} on artboard {} would have changed property {} of object {}", animation.base.name(), layer_name, artboard_name, key, object_id);
                            std::process::abort();
                        }
                    }
                }
            });
        }).expect("AnimationState instance");
    }

    /// Nuxie: `advance` for an animator, passing `targets` from the command
    /// layer without storing it on `StateMachineInstance`.
    fn advance_on(
        &mut self,
        machine: &mut StateMachineInstance,
        targets: &Rc<MotionTargets>,
        seconds: f32,
        new_frame: bool,
        pose_since: u32,
    ) -> bool {
        #[cfg(feature = "tools")]
        let _write_source = super::super::viewmodel::write_attribution::WriteAttributionScope::new(
            super::super::viewmodel::write_attribution::WriteSourceKind::layer,
            self.layer.as_ref().map_or(0, CoreHandle::slot_address),
            Some(machine as *const StateMachineInstance as usize),
        );
        if new_frame {
            self.state_machine_changed_on_advance = false;
        }
        self.state_held = self.has_state_holds && self.is_state_held(machine);
        if self.state_held {
            return self.advance_held_on(machine, targets);
        }
        if self.is_frozen(machine, pose_since) {
            machine.mark_frozen_layer_searched(&self.occurrence);
            #[cfg(feature = "testing")]
            FROZEN_LAYER_ADVANCES.with(|count| count.set(count.get() + 1));
            #[cfg(feature = "testing")]
            self.verify_frozen_pose_on(machine, targets);
            return false;
        }
        if let Some(current) = self.current_state.clone() {
            let seconds = seconds + std::mem::take(&mut self.held_spill);
            current.with_state_mut(|state| state.advance_on(seconds, machine, targets));
        }
        self.update_mix(machine, seconds);
        if let Some(from) = self.state_from.clone()
            && self.mix < 1.0
            && !self.hold_animation_from
        {
            from.with_state_mut(|state| state.advance_on(seconds, machine, targets));
        }
        self.apply_on(machine, targets);
        let mut changed = false;
        for iteration in 0.. {
            if !self.update_state_on(machine, targets) {
                break;
            }
            changed = true;
            if !self.pose_owed {
                self.apply_on(machine, targets);
            }
            if iteration == Self::MAX_ITERATIONS {
                self.report_max_iterations(machine);
                return false;
            }
        }
        if let Some(current) = self.current_state.clone() {
            current.with_state_mut(|state| state.clear_spilled_time());
        }
        changed
            || self.mix != 1.0
            || self.waiting_for_exit
            || self
                .current_state
                .as_ref()
                .is_some_and(|current| current.with_state(|state| state.keep_going()))
    }

    fn advance_held_on(
        &mut self,
        machine: &mut StateMachineInstance,
        targets: &Rc<MotionTargets>,
    ) -> bool {
        self.settled.set(false);
        self.pose_owed = true;
        #[cfg(feature = "testing")]
        HELD_LAYER_ADVANCES.with(|count| count.set(count.get() + 1));
        for iteration in 0.. {
            if !self.update_state_on(machine, targets) {
                break;
            }
            if iteration == Self::MAX_ITERATIONS {
                self.report_max_iterations(machine);
                return false;
            }
        }
        if let Some(current) = self.current_state.clone() {
            current.with_state_mut(|state| state.clear_spilled_time());
        }
        true
    }

    /// Our layer (UNIV-8289): whether this layer still has remaining motion to
    /// advance when positive time arrives.
    pub(crate) fn has_remaining_motion(&self) -> bool {
        self.state_held
            || self.pose_owed
            || self.mix != 1.0
            || self.waiting_for_exit
            || self
                .current_state
                .as_ref()
                .is_some_and(|current| current.with_state(|state| state.has_remaining_motion()))
    }

    fn ensure_any_state_instance_on(
        &mut self,
        machine: &StateMachineInstance,
        targets: &Rc<MotionTargets>,
    ) {
        if self.any_state_instance.is_some() {
            return;
        }
        let Some(any_state) = self.layer.as_ref().and_then(|layer| {
            layer
                .with_downcast::<StateMachineLayer, _>(StateMachineLayer::any_state)
                .flatten()
        }) else {
            return;
        };
        if any_state
            .with(|state| state.layer_state_transition_count())
            .flatten()
            .expect("an authored LayerState must expose transition count")
            == 0
        {
            return;
        }
        self.any_state_instance = Some(Self::make_animator_state_instance(
            any_state,
            &machine.artboard_instance,
            targets,
        ));
    }

    fn update_state_on(
        &mut self,
        machine: &mut StateMachineInstance,
        targets: &Rc<MotionTargets>,
    ) -> bool {
        if !self.state_held
            && self.is_transitioning()
            && !self
                .transition
                .as_ref()
                .expect("active transition")
                .with(|transition| transition.state_transition_enable_early_exit())
                .flatten()
                .expect("an authored StateTransition must expose early-exit enablement")
        {
            machine.mark_view_model_changes_searched(&self.occurrence);
            return false;
        }
        self.waiting_for_exit = false;
        self.ensure_any_state_instance_on(machine, targets);
        if self.settled.get() {
            machine.mark_view_model_changes_searched(&self.occurrence);
            #[cfg(feature = "testing")]
            {
                self.verify_settled(machine);
                SETTLED_LAYER_SKIPS.with(|count| count.set(count.get() + 1));
            }
            return false;
        }
        machine.mark_view_model_changes_searched(&self.occurrence);
        if let Some(any_state) = self.any_state_instance.clone() {
            if self.try_change_state_from_on(machine, targets, Some(any_state)) {
                return true;
            }
        }
        if let Some(current_state) = self.current_state.clone() {
            if self.try_change_state_from_on(machine, targets, Some(current_state)) {
                return true;
            }
        }
        if !self.waiting_for_exit
            && !machine.settling.binds_pending.get()
            && Self::is_settle_safe(self.any_state_instance.as_ref())
            && Self::is_settle_safe(self.current_state.as_ref())
            && !self.pose_owed
        {
            self.settled.set(true);
            machine.settling.any_settled.set(true);
        }
        false
    }

    fn change_state_on(
        &mut self,
        machine: &mut StateMachineInstance,
        state_to: Option<CoreHandle>,
        targets: &Rc<MotionTargets>,
    ) {
        if self
            .current_state
            .as_ref()
            .map(RuntimeStateInstanceHandle::definition_ref)
            == state_to.as_ref()
        {
            return;
        }
        self.settled.set(false);
        if self.has_state_holds {
            self.current_state_holds = match (&state_to, &self.layer) {
                (Some(state), Some(layer)) => layer
                    .with_downcast::<StateMachineLayer, _>(|layer| layer.state_holds_of(state))
                    .expect("a state-machine layer instance retains its StateMachineLayer"),
                _ => Vec::new(),
            };
            self.held_spill = 0.0;
        }
        if let Some(current) = self.current_state.clone() {
            let state = current.definition();
            let events = Self::layer_component_events(&state);
            self.fire_events(machine, 1, &events);
            let actions = Self::layer_component_listener_actions(&state);
            self.perform_listener_actions(machine, 1, &actions);
        }
        let Some(state_to) = state_to else {
            self.current_state = None;
            return;
        };
        let current =
            Self::make_animator_state_instance(state_to, &machine.artboard_instance, targets);
        self.current_state = Some(current.clone());
        let state = current.definition();
        let events = Self::layer_component_events(&state);
        self.fire_events(machine, 0, &events);
        let actions = Self::layer_component_listener_actions(&state);
        self.perform_listener_actions(machine, 0, &actions);
    }

    /// The animations a transition's reset covers: the state it leaves's,
    /// then the state it enters's.
    fn transition_animations(&self) -> Vec<CoreHandle> {
        [self.state_from.as_ref(), self.current_state.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|state| {
                state
                    .definition()
                    .with_downcast::<AnimationState, _>(AnimationState::animation)
                    .flatten()
            })
            .collect()
    }

    /// Nuxie (`RuntimeStateMachineInstanceHandle::targets_changed`): slot
    /// `slot` of `targets` was bound. The transition's reset, written at
    /// its start from what each slot held, is written again with `slot`
    /// read now (`AnimationResetFactory::rebound`), and each state this
    /// layer holds is told.
    fn targets_changed(&mut self, targets: &MotionTargets, slot: u32) {
        if let Some(old) = self.animation_reset.take() {
            self.animation_reset = Some(AnimationResetFactory::rebound(
                old,
                &self.transition_animations(),
                targets,
                false,
                slot,
            ));
        }
        for state in [
            &self.any_state_instance,
            &self.state_from,
            &self.current_state,
        ]
        .into_iter()
        .flatten()
        {
            state.with_state_mut(|state| state.targets_changed(targets, slot));
        }
    }

    fn build_animation_reset_for_transition_on(&mut self, targets: &MotionTargets) {
        let animations = self.transition_animations();
        self.animation_reset = Some(AnimationResetFactory::from_animation_handles(
            &animations,
            targets,
            false,
        ));
    }

    fn try_change_state_from_on(
        &mut self,
        machine: &mut StateMachineInstance,
        targets: &Rc<MotionTargets>,
        from_instance: Option<RuntimeStateInstanceHandle>,
    ) -> bool {
        let Some(from_instance) = from_instance else {
            return false;
        };
        let out_state = self.current_state.clone();
        let Some(transition) = self.find_allowed_transition(machine, from_instance) else {
            return false;
        };
        self.clear_animation_reset();
        let state_to = transition
            .with(|transition| transition.state_transition_state_to())
            .flatten();
        let out_state_holds = std::mem::take(&mut self.current_state_holds);
        self.change_state_on(machine, state_to, targets);
        self.state_machine_changed_on_advance = true;
        {
            use crate::mechanical_port::source::profiler::rive_profile;
            if rive_profile::global_transition_enabled() {
                let artboard = machine
                    .artboard_instance
                    .upgrade()
                    .expect("live layer Artboard");
                let artboard_name =
                    artboard.with_artboard(|artboard| artboard.base.name().to_owned());
                let layer_name = self
                    .layer
                    .as_ref()
                    .expect("layer definition")
                    .with_downcast::<StateMachineLayer, _>(|layer| layer.base.name().to_owned())
                    .expect("live StateMachineLayer");
                rive_profile::record_global_transition(
                    &artboard_name,
                    &machine.name(),
                    &layer_name,
                    &Self::profile_state_name(out_state.as_ref()),
                    &Self::profile_state_name(self.current_state.as_ref()),
                    &rive_profile::artboard_path(&artboard.core_handle()),
                );
            }
        }
        self.transition = Some(transition.clone());
        self.transition_duration_property = machine.find_transition_property_instance(
            &transition,
            StateTransitionBase::DURATION_PROPERTY_KEY as u32,
        );
        let events = Self::layer_component_events(&transition);
        self.fire_events(machine, 0, &events);
        let actions = Self::layer_component_listener_actions(&transition);
        self.perform_listener_actions(machine, 0, &actions);
        self.transition_completed = self.resolved_duration() == 0;
        if self.transition_completed {
            let events = Self::layer_component_events(&transition);
            self.fire_events(machine, 1, &events);
            let actions = Self::layer_component_listener_actions(&transition);
            self.perform_listener_actions(machine, 1, &actions);
        }
        self.state_from = out_state;
        self.from_state_holds = out_state_holds;
        if !self.transition_completed {
            self.build_animation_reset_for_transition_on(targets);
        }
        if let Some(out_state) = self.state_from.clone() {
            let hold_animation = out_state
                .definition()
                .with_downcast::<AnimationState, _>(AnimationState::animation)
                .flatten();
            let use_exit = transition
                .with(|transition| {
                    transition
                        .as_state_transition()
                        .map(|transition| transition.enable_exit_time())
                })
                .flatten()
                .expect("an authored StateTransition must expose exit-time enablement")
                && hold_animation.is_some();
            let pause_on_exit = transition
                .with(|transition| transition.state_transition_pause_on_exit())
                .flatten()
                .expect("an authored StateTransition must expose pause-on-exit");
            let applied = if pause_on_exit && use_exit {
                let exit_time_is_percentage = transition
                    .with(|transition| {
                        transition
                            .as_state_transition()
                            .map(|transition| transition.exit_time_is_percentage())
                    })
                    .flatten()
                    .expect("an authored StateTransition must expose exit-time units");
                let authored_exit_time = transition
                    .with(|transition| {
                        transition
                            .as_state_transition()
                            .map(|transition| transition.base.exit_time())
                    })
                    .flatten()
                    .expect("an authored StateTransition must expose exit time");
                let exit_time = if exit_time_is_percentage {
                    let exit_animation = transition
                        .with_downcast::<crate::mechanical_port::source::animation::blend_state_transition::BlendStateTransition, _>(|transition| transition.exit_time_animation(Some(&out_state)))
                        .unwrap_or_else(|| hold_animation.clone());
                    let (start, duration) = exit_animation
                        .and_then(|animation| {
                            animation.with_downcast::<LinearAnimation, _>(|animation| {
                                (animation.start_time(), animation.duration_seconds())
                            })
                        })
                        .unwrap_or((0.0, 0.0));
                    start + authored_exit_time as f32 / 100.0 * duration
                } else {
                    authored_exit_time as f32 / 1000.0
                };
                out_state.first_animation(|animation| animation.set_time(exit_time));
                true
            } else {
                use_exit
            };
            if applied {
                self.hold_animation = hold_animation;
                self.hold_time = out_state
                    .first_animation(|animation| animation.time())
                    .unwrap_or(0.0);
            }
        }
        self.mix_from = self.mix;
        if self.mix != 0.0 {
            self.hold_animation_from = transition
                .with(|transition| transition.state_transition_pause_on_exit())
                .flatten()
                .expect("an authored StateTransition must expose pause-on-exit");
        }
        if self.has_state_holds {
            #[cfg(feature = "testing")]
            HOLD_CHECKS.with(|count| count.set(count.get() + 1));
            self.state_held =
                Self::any_hold_passes(&self.current_state_holds, machine, &self.occurrence)
                    || (self.resolved_mix_time() > 0.0
                        && Self::any_hold_passes(
                            &self.from_state_holds,
                            machine,
                            &self.occurrence,
                        ));
            if self.state_held {
                self.settled.set(false);
                self.pose_owed = true;
            }
        }
        if let Some(current) = self.current_state.clone() {
            let advance_time = self
                .state_from
                .as_ref()
                .filter(|from| {
                    from.definition()
                        .is_type_of(crate::mechanical_port::source::generated::animation::animation_state_base::AnimationStateBase::TYPE_KEY)
                })
                .and_then(|from| from.first_animation(|animation| animation.spilled_time()))
                .unwrap_or(0.0);
            if self.state_held {
                self.held_spill = advance_time;
            } else {
                current.with_state_mut(|state| state.advance_on(advance_time, machine, targets));
            }
        }
        self.mix = 0.0;
        self.update_mix(machine, 0.0);
        self.waiting_for_exit = false;
        true
    }

    fn apply_on(&mut self, machine: &StateMachineInstance, targets: &MotionTargets) {
        self.pose_owed = false;
        if let Some(animation_reset) = self.animation_reset.as_ref() {
            let mut targets = targets;
            animation_reset.apply(&mut targets);
        }
        if let Some(hold_animation) = self.hold_animation.clone() {
            let artboard = machine
                .artboard_instance
                .upgrade()
                .expect("a state-machine layer retains its artboard instance");
            targets.apply(
                &artboard,
                &LinearAnimationOwner::Authored(hold_animation),
                self.hold_time,
                self.mix_from,
                None,
            );
            self.hold_animation = None;
        }
        let interpolator = self.transition.as_ref().and_then(|transition| {
            transition
                .with(|transition| transition.state_transition_interpolator())
                .flatten()
        }).map(|interpolator| {
            if interpolator.is_type_of(crate::source::generated::scripted::scripted_interpolator_base::ScriptedInterpolatorBase::TYPE_KEY) {
                machine.scripted_object(&interpolator).unwrap_or(interpolator)
            } else {
                interpolator
            }
        });
        if let Some(state_from) = self.state_from.clone().filter(|_| self.mix < 1.0) {
            let mix = interpolator
                .as_ref()
                .and_then(|interpolator| {
                    crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(interpolator, self.mix_from)
                })
                .unwrap_or(self.mix_from);
            state_from
                .with_state_mut(|state| state.apply_on(&machine.artboard_instance, targets, mix));
        }
        if let Some(current_state) = self.current_state.clone() {
            let mix = interpolator
                .as_ref()
                .and_then(|interpolator| {
                    crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(interpolator, self.mix)
                })
                .unwrap_or(self.mix);
            current_state
                .with_state_mut(|state| state.apply_on(&machine.artboard_instance, targets, mix));
        }
    }
}

#[cfg(test)]
mod layer_allocation_tests {
    use super::*;
    use crate::mechanical_port::source::{
        animation::{
            any_state::AnyState, entry_state::EntryState, state_transition::StateTransition,
        },
        artboard::{ArtboardInstance, RuntimeArtboardInstanceHandle},
        core::CoreArena,
        core_context::CoreContext,
        status_code::StatusCode,
    };

    struct Context(CoreArena);
    impl CoreContext for Context {
        fn core_arena(&self) -> &CoreArena {
            &self.0
        }
        fn resolve_handle(&self, _id: u32) -> Option<CoreHandle> {
            None
        }
    }

    #[test]
    fn any_state_is_lazy_and_rechecks_transitions_added_after_init() {
        let mut context = Context(CoreArena::default());
        let entry = context.0.insert(EntryState::default());
        let any = context.0.insert(AnyState::default());
        let mut definition = StateMachineLayer::default();
        definition.add_state(entry);
        definition.add_state(any.clone());
        assert_eq!(definition.on_added_dirty(&mut context), StatusCode::Ok);
        let definition = context.0.insert(definition);
        let machine_definition = context.0.insert(StateMachine::default());
        let artboard = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        let machine = StateMachineInstance::new(machine_definition, artboard.downgrade());
        machine.with_instance_mut(|machine| {
            let mut layer = StateMachineLayerInstance::default();
            layer.init(machine, definition.clone());
            assert!(layer.any_state_instance.is_none());
            layer.ensure_any_state_instance(machine);
            assert!(layer.any_state_instance.is_none());
            let transition = context.0.insert(StateTransition::default());
            any.with_downcast_mut::<AnyState, _>(|any| any.base.base.add_transition(transition));
            layer.ensure_any_state_instance(machine);
            let retained = layer.any_state_instance.as_ref().unwrap().definition();
            assert_eq!(retained, any);
            layer.reset_state(machine);
            assert_eq!(layer.any_state_instance.as_ref().unwrap().definition(), any);
            assert_eq!(layer.layer.as_ref(), Some(&definition));
        });
    }

    #[test]
    fn layer_without_any_state_does_not_allocate_one() {
        let mut context = Context(CoreArena::default());
        let entry = context.0.insert(EntryState::default());
        let mut definition = StateMachineLayer::default();
        definition.add_state(entry);
        assert_eq!(definition.on_added_dirty(&mut context), StatusCode::Ok);
        let definition = context.0.insert(definition);
        let machine_definition = context.0.insert(StateMachine::default());
        let artboard = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        let machine = StateMachineInstance::new(machine_definition, artboard.downgrade());
        machine.with_instance_mut(|machine| {
            let mut layer = StateMachineLayerInstance::default();
            layer.init(machine, definition);
            assert!(!layer.update_state(machine));
            assert!(layer.any_state_instance.is_none());
        });
    }
}

impl crate::mechanical_port::source::core::field_types::core_callback_type::CallbackContext
    for StateMachineInstance
{
    fn report_event(
        &mut self,
        event: &mut crate::mechanical_port::source::event::Event,
        seconds_delay: f32,
    ) {
        let event = event
            .base
            .handle()
            .expect("a reported Event has authored identity");
        StateMachineInstance::report_event(self, event, seconds_delay);
    }

    fn plays_audio(&self) -> bool {
        true
    }
}

impl crate::mechanical_port::source::animation::keyed_callback_reporter::KeyedCallbackReporter
    for StateMachineInstance
{
    fn report_keyed_callback(&mut self, object_id: u32, property_key: u32, elapsed_seconds: f32) {
        if let Some(target) = self.resolve_artboard_object(object_id) {
            let data = crate::mechanical_port::source::core::field_types::core_callback_type::CallbackData::new(Some(self), elapsed_seconds);
            CoreRegistry::set_callback_handle(&target, property_key as i32, data);
        }
    }
}

/// Nuxie: keyed callback reporter for an animator, resolving keyed object ids
/// through its `MotionTargets` by slot instead of the artboard's table.
pub(crate) struct AnimatorCallbackReporter<'a> {
    machine: &'a mut StateMachineInstance,
    targets: &'a MotionTargets,
}

impl<'a> AnimatorCallbackReporter<'a> {
    pub(crate) fn new(machine: &'a mut StateMachineInstance, targets: &'a MotionTargets) -> Self {
        Self { machine, targets }
    }
}

impl crate::mechanical_port::source::animation::keyed_callback_reporter::KeyedCallbackReporter
    for AnimatorCallbackReporter<'_>
{
    fn report_keyed_callback(&mut self, object_id: u32, property_key: u32, elapsed_seconds: f32) {
        if let Some(target) = self.targets.resolve(object_id) {
            let data = crate::mechanical_port::source::core::field_types::core_callback_type::CallbackData::new(Some(self.machine), elapsed_seconds);
            CoreRegistry::set_callback_handle(&target, property_key as i32, data);
        }
    }
}

pub(crate) struct DirectTransitionRuntime {
    is_blend: bool,
    exit_blend_animation: Option<CoreHandle>,
}

impl DirectTransitionRuntime {
    pub(crate) fn plain() -> Self {
        Self {
            is_blend: false,
            exit_blend_animation: None,
        }
    }

    pub(crate) fn blend(exit_blend_animation: Option<CoreHandle>) -> Self {
        Self {
            is_blend: true,
            exit_blend_animation,
        }
    }

    fn selected_blend_animation(&self) -> Option<CoreHandle> {
        let blend = self.exit_blend_animation.as_ref()?;
        blend
            .with_downcast::<BlendAnimation1D, _>(BlendAnimationDefinition::animation)
            .or_else(|| {
                blend.with_downcast::<BlendAnimationDirect, _>(BlendAnimationDefinition::animation)
            })
            .flatten()
    }
}

impl TransitionRuntime for DirectTransitionRuntime {
    fn evaluate_condition(
        &self,
        condition: &CoreHandle,
        machine: &mut StateMachineInstance,
        layer: RuntimeStateMachineLayerInstanceWeakHandle,
    ) -> bool {
        use crate::mechanical_port::source::animation::scripted_transition_condition::ScriptedTransitionCondition;
        // A scripted condition's script can reach the condition itself, so
        // it runs from the handle with no borrow of the condition open.
        if condition
            .with_downcast::<ScriptedTransitionCondition, _>(|_| ())
            .is_some()
        {
            return machine
                .scripted_object(condition)
                .is_some_and(|stateful| machine.evaluate_scripted_condition(&stateful));
        }
        condition
            .with_mut(|condition| condition.transition_condition_allowed(machine, layer))
            .flatten()
            .expect("an authored TransitionCondition must expose allowed")
    }

    fn use_condition_in_layer(
        &self,
        condition: &CoreHandle,
        machine: &mut StateMachineInstance,
        layer: RuntimeStateMachineLayerInstanceWeakHandle,
    ) {
        let used = condition
            .with_mut(|condition| condition.transition_condition_use_layer(machine, layer))
            .unwrap_or(false);
        assert!(
            used,
            "an authored TransitionCondition must expose useInLayer"
        );
    }

    fn animation_duration(&self, state: &LayerState) -> Option<f32> {
        let state = state.base.base.base.base.handle()?;
        let animation = state
            .with_downcast::<AnimationState, _>(AnimationState::animation)
            .flatten()?;
        animation.with_downcast::<LinearAnimation, _>(LinearAnimation::duration_seconds)
    }

    fn exit_animation(&self, state: &LayerState) -> Option<(f32, f32)> {
        let animation = if self.is_blend {
            self.selected_blend_animation()?
        } else {
            let state = state.base.base.base.base.handle()?;
            state
                .with_downcast::<AnimationState, _>(AnimationState::animation)
                .flatten()?
        };
        animation.with_downcast::<LinearAnimation, _>(|animation| {
            (animation.start_time(), animation.duration_seconds())
        })
    }

    fn exit_instance_times(
        &self,
        from: &RuntimeStateInstanceHandle,
    ) -> Option<(f32, f32, f32, i32)> {
        let use_animation = |animation: &mut LinearAnimationInstance| {
            (
                animation.last_total_time(),
                animation.total_time(),
                animation.duration_seconds(),
                animation.loop_value(),
            )
        };
        if self.is_blend {
            from.animation_for_blend(self.exit_blend_animation.as_ref()?, use_animation)
        } else if from
            .definition()
            .is_type_of(crate::mechanical_port::source::generated::animation::animation_state_base::AnimationStateBase::TYPE_KEY)
        {
            from.first_animation(use_animation)
        } else {
            None
        }
    }

    fn set_exit_instance_time(&self, from: &RuntimeStateInstanceHandle, time: f32) {
        if from
            .definition()
            .is_type_of(crate::mechanical_port::source::generated::animation::animation_state_base::AnimationStateBase::TYPE_KEY)
        {
            from.first_animation(|animation| animation.set_time(time));
        }
    }
}

static LIVE_CAPTURE_MACHINES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static CAPTURE_EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
#[cfg(any(test, feature = "testing"))]
static CAPTURE_PASS_VISITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn combine_hit_results(a: HitResult, b: HitResult) -> HitResult {
    if a == HitResult::HitOpaque || b == HitResult::HitOpaque {
        HitResult::HitOpaque
    } else if a == HitResult::Hit || b == HitResult::Hit {
        HitResult::Hit
    } else {
        HitResult::None
    }
}
fn component_parent(component: &CoreHandle) -> Option<CoreHandle> {
    component
        .with(|component| {
            component
                .as_component()
                .and_then(|component| component.parent_handle())
        })
        .flatten()
}
fn component_within(mut component: Option<CoreHandle>, scope: &CoreHandle) -> bool {
    while let Some(current) = component {
        if current == *scope {
            return true;
        }
        component = component_parent(&current);
    }
    false
}
fn hierarchy_component(hit: &dyn HitComponent) -> Option<CoreHandle> {
    match hit.component() {
        RuntimeDrawableOccurrence::Authored(handle) => Some(handle),
        RuntimeDrawableOccurrence::RuntimeProxy(proxy) => proxy.borrow().hittable_component(),
    }
}

struct HostDispatchScope {
    flag: Rc<Cell<bool>>,
    previous: bool,
}
impl HostDispatchScope {
    fn new(machine: &StateMachineInstance) -> Self {
        let flag = machine.host_dispatching.clone();
        let previous = flag.replace(true);
        Self { flag, previous }
    }
}
impl Drop for HostDispatchScope {
    fn drop(&mut self) {
        self.flag.set(self.previous);
    }
}

pub trait HitComponent {
    fn has_capture_listeners(&self) -> bool {
        false
    }
    fn blocks_capture(&self, position: Vec2D) -> bool {
        self.occludes_pointer(position)
    }
    fn capture_pointer(
        &self,
        _position: Vec2D,
        _hit_type: ListenerType,
        _pointer_id: i32,
        _timestamp: f32,
        _button: PointerButton,
    ) -> HitResult {
        HitResult::None
    }
    fn component(&self) -> RuntimeDrawableOccurrence;
    fn as_hit_drawable(&self) -> Option<&HitDrawable> {
        None
    }
    /// Whether this hit is a `HitNestedArtboard` or `HitComponentList`.
    fn is_hosted_hit(&self) -> bool {
        false
    }
    /// Whether this hit is a `HitScriptedDrawable`.
    fn is_scripted_drawable_hit(&self) -> bool {
        false
    }
    #[cfg(any(test, feature = "tools"))]
    fn early_out_count(&self) -> i32 {
        0
    }
    fn process_event(
        &self,
        machine: &mut StateMachineInstance,
        position: Vec2D,
        hit_type: ListenerType,
        can_hit: bool,
        timestamp: f32,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult;
    fn process_gamepad_invocation(
        &self,
        invocation: &ListenerInvocation,
        already_dispatched: Option<&CoreHandle>,
    ) -> HitResult;
    fn prepare_event(&self, position: Vec2D, hit_type: ListenerType, pointer_id: i32);
    fn hit_test(&self, position: Vec2D) -> bool;
    /// Like hit_test except scripted layouts are bounded to their own box.
    fn hit_test_bounded(&self, position: Vec2D) -> bool {
        self.hit_test(position)
    }
    fn enable_pointer_events(&self, _pointer_id: i32) {}
    fn disable_pointer_events(&self, _pointer_id: i32) {}
    fn wants_scroll(&self, _position: Vec2D, _event: &ScrollEvent) -> bool {
        false
    }
    fn scroll_gesture_active(&self) -> bool {
        false
    }
    fn cancel_scroll(&self) {}
    fn has_scroll_target(&self, _position: Vec2D) -> bool {
        false
    }
    fn occludes_scroll(&self, _position: Vec2D) -> bool {
        false
    }
    fn listens_to_button_at(&self, _position: Vec2D, _button: PointerButton) -> bool {
        false
    }
    fn occludes_pointer(&self, _position: Vec2D) -> bool {
        false
    }
    /// Whether a drag handler inside this hit (a nested state machine's)
    /// holds `pointer_id`'s drag (docs/CSS_LAYOUT.md, 4.5).
    fn holds_drag(&self, _pointer_id: i32) -> bool {
        false
    }
    /// Moves the pointers a CSS scroll inside this hit (a nested state
    /// machine's) took into `taken`: the one way they reach the root.
    fn take_scroll_taken(&self, _taken: &mut Vec<i32>) {}
    /// A host drag handler took `pointer_id`'s drag: the drag handlers
    /// inside this hit (a nested state machine's) let it go (4.5).
    fn yield_drag(&self, _pointer_id: i32, _position: Vec2D, _timestamp: f32) {}
    fn process_scroll(
        &self,
        _position: Vec2D,
        _event: &ScrollEvent,
        _timestamp: f32,
        _pointer_id: i32,
    ) -> HitResult {
        HitResult::None
    }
}

fn component_is_collapsed(component: &CoreHandle) -> bool {
    component
        .with(|component| {
            component
                .as_component()
                .map(|component| component.is_collapsed())
        })
        .flatten()
        .expect("a hit target is a live Component")
}

fn component_is_hidden(component: &CoreHandle) -> bool {
    component
        .with(|component| component.as_drawable().map(|drawable| drawable.is_hidden()))
        .flatten()
        .expect("a nested or list hit target is a live Drawable")
}

fn nested_is_paused(component: &CoreHandle) -> bool {
    component
        .with(|component| {
            component
                .as_nested_artboard()
                .map(|nested| nested.base.is_paused())
        })
        .flatten()
        .expect("a nested hit target is a NestedArtboard")
}

fn nested_mapping(component: &CoreHandle, position: Vec2D) -> Option<(Vec2D, bool, Mat2D)> {
    component
        .with(|component| {
            let nested = component.as_nested_artboard()?;
            let mut local = Vec2D::default();
            let mut off = false;
            let mut map = Mat2D::default();
            nested
                .world_to_local_mapped(position, &mut local, Some(&mut off), Some(&mut map))
                .then_some((local, off, map))
        })
        .flatten()
}
fn nested_world_to_local(component: &CoreHandle, position: Vec2D) -> Option<Vec2D> {
    nested_mapping(component, position).map(|(local, _, _)| local)
}
fn nested_drawn_position(component: &CoreHandle, position: Vec2D) -> Option<Vec2D> {
    nested_mapping(component, position).and_then(|(local, off, _)| (!off).then_some(local))
}
fn is_missable_event(kind: ListenerType) -> bool {
    matches!(
        kind,
        ListenerType::Down | ListenerType::Up | ListenerType::Move
    )
}
fn is_drag_pass(kind: ListenerType) -> bool {
    matches!(kind, ListenerType::DragStart | ListenerType::DragEnd)
}

fn nested_animations(component: &CoreHandle) -> Vec<CoreHandle> {
    component
        .with(|component| {
            component
                .as_nested_artboard()
                .map(|nested| nested.nested_animations().to_vec())
        })
        .flatten()
        .expect("a nested hit target is a NestedArtboard")
}

fn nested_state_machine(animation: &CoreHandle) -> Option<RuntimeStateMachineInstanceHandle> {
    animation.with_downcast::<crate::mechanical_port::source::animation::nested_state_machine::NestedStateMachine, _>(|nested| nested.state_machine_instance())
        .flatten()
}

/// Whether a nested artboard's hit component turns a pointer event away
/// before it reaches the nested state machines: the host is collapsed,
/// hidden or paused.
fn nested_refuses_pointers(component: &CoreHandle) -> bool {
    component_is_collapsed(component)
        || component_is_hidden(component)
        || nested_is_paused(component)
}

/// Whether a component list's hit component turns a pointer event away
/// before it reaches any row: the list is collapsed or hidden.
fn list_refuses_pointers(component: &CoreHandle) -> bool {
    component_is_collapsed(component) || component_is_hidden(component)
}

/// Nuxie: the artboard instances a host's hit component passes a pointer
/// event into, by the gates `HitNestedArtboard::process_event` and
/// `HitComponentList::process_event` apply before they forward one.
/// - A nested artboard: not refused (`nested_refuses_pointers`), its
///   transform maps a pointer into it (`nested_mapping`), and one of its
///   nested animations is a live state machine (`nested_state_machine`).
/// - A component list: not refused (`list_refuses_pointers`), then each
///   row in the list's hit order (`component_list_indices`) whose
///   transform maps a pointer into it and that has its own state machine.
/// - Any other host (a picture painted from an artboard) has no hit
///   component, so none.
///
/// A semantic capture lists a scroll region only where these reach
/// (semantic_scroll_regions.rs). Bounded by the host's rows.
pub(crate) fn pointer_hosted_instances(host: &CoreHandle) -> Vec<RuntimeArtboardInstanceHandle> {
    let is_nested = host
        .with(|object| object.as_nested_artboard().is_some())
        .unwrap_or(false);
    if is_nested {
        // Without a mesh bending the host, a mapping does not depend on the
        // point: it fails only when the host has no artboard or its
        // transform cannot be inverted. A mesh host is asked at its origin.
        if nested_refuses_pointers(host) || nested_mapping(host, Vec2D::default()).is_none() {
            return Vec::new();
        }
        let has_machine = nested_animations(host)
            .iter()
            .filter(|animation| animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY))
            .any(|animation| nested_state_machine(animation).is_some());
        if !has_machine {
            return Vec::new();
        }
        return host
            .with(|object| {
                object
                    .as_artboard_host()
                    .and_then(|host| host.artboard_instance(0))
            })
            .flatten()
            .into_iter()
            .collect();
    }
    let is_list = host.is_type_of(
        crate::mechanical_port::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY,
    );
    if !is_list || list_refuses_pointers(host) {
        return Vec::new();
    }
    component_list_indices(host)
        .into_iter()
        .filter(|&index| {
            component_list_world_to_local(host, Vec2D::default(), index).is_some()
                && component_list_state_machine(host, index).is_some()
        })
        .filter_map(|index| {
            host.with_downcast::<ArtboardComponentList, _>(|list| list.artboard_instance(index))
                .flatten()
        })
        .collect()
}

fn component_list_indices(component: &CoreHandle) -> Vec<i32> {
    component
        .with_downcast_mut::<ArtboardComponentList, _>(|list| list.ordered_list_indices().to_vec())
        .expect("a component-list hit target is an ArtboardComponentList")
}

fn component_list_world_to_local(
    component: &CoreHandle,
    position: Vec2D,
    index: i32,
) -> Option<Vec2D> {
    component
        .with_downcast_mut::<ArtboardComponentList, _>(|list| {
            let mut local = Vec2D::new(0.0, 0.0);
            list.world_to_local(position, &mut local, index)
                .then_some(local)
        })
        .flatten()
}

fn component_list_state_machine(
    component: &CoreHandle,
    index: i32,
) -> Option<RuntimeStateMachineInstanceHandle> {
    component
        .with_downcast::<ArtboardComponentList, _>(|list| list.state_machine_instance(index))
        .flatten()
}

pub struct HitDrawable {
    component: RuntimeDrawableOccurrence,
    drawable: RuntimeDrawableOccurrence,
    hit_radius: f32,
    text_style: Option<TextStyleReferenceWeak>,
    is_hovered: Cell<bool>,
    can_early_out: Cell<bool>,
    has_down_listener: Cell<bool>,
    has_up_listener: Cell<bool>,
    is_opaque: Cell<bool>,
    listeners: RefCell<Vec<RuntimeListenerGroupHandle>>,
    hit_path: bool,
    hit_clip: bool,
    /// CSS content (docs/CSS_LAYOUT.md, 4.5): the CSS box this hit is the
    /// own hit of, the CSS boxes an event that reaches it bubbles to,
    /// innermost first, and whether either is so.
    css_box: Option<CoreHandle>,
    css_boxes_around: Vec<CoreHandle>,
    in_css: bool,
    /// A listener here hears the pointer move, enter or leave, not only
    /// press: a CSS box with one is hovered from inside it (4.5).
    hears_hover: Cell<bool>,
    #[cfg(any(test, feature = "tools"))]
    early_out_count: Cell<i32>,
}

type HitExpandable = HitDrawable;
type HitTextRun = HitExpandable;
type HitLayout = HitDrawable;
type HitTextStyleTarget = HitDrawable;

fn component_tree_depth(handle: &CoreHandle) -> usize {
    let mut depth = 0;
    let mut current = handle.clone();
    while let Some(parent) = current
        .with(|object| object.component_parent_handle())
        .flatten()
    {
        depth += 1;
        current = parent;
    }
    depth
}

impl HitDrawable {
    fn scroll_proxy_for(
        &self,
        event: &ScrollEvent,
    ) -> Option<Rc<RefCell<Box<dyn DraggableProxy>>>> {
        for listener in self.listeners.borrow().iter() {
            if let Some(proxy) = listener.with_group(|group| group.scroll_proxy()) {
                if proxy.borrow_mut().is_scroll_gesture_active() {
                    return Some(proxy);
                }
            }
        }
        for listener in self.listeners.borrow().iter() {
            if let Some(proxy) = listener.with_group(|group| group.scroll_proxy()) {
                if proxy.borrow_mut().wants_scroll(event) {
                    return Some(proxy);
                }
            }
        }
        None
    }

    fn new(
        drawable: RuntimeDrawableOccurrence,
        component: RuntimeDrawableOccurrence,
        is_opaque: bool,
        hit_path: bool,
        hit_clip: bool,
    ) -> Self {
        let can_early_out = !drawable.is_target_opaque();
        let css_box = crate::css_layout::pointer::css_box_of(&component);
        let css_boxes_around = crate::css_layout::pointer::css_boxes_around(&component);
        let in_css = css_box.is_some() || !css_boxes_around.is_empty();
        Self {
            component,
            drawable,
            hit_radius: 2.0,
            text_style: None,
            is_hovered: Cell::new(false),
            can_early_out: Cell::new(can_early_out),
            has_down_listener: Cell::new(false),
            has_up_listener: Cell::new(false),
            is_opaque: Cell::new(is_opaque),
            listeners: RefCell::new(Vec::new()),
            hit_path,
            hit_clip,
            css_box,
            css_boxes_around,
            in_css,
            hears_hover: Cell::new(false),
            #[cfg(any(test, feature = "tools"))]
            early_out_count: Cell::new(0),
        }
    }

    /// Add a press group and mark this hit as an opaque cover that never
    /// early-outs on pointer moves: one fact for a press group's opacity and
    /// no-early-out, leaving `add_listener` untouched for non-press listeners.
    ///
    /// When multiple press groups attach to the same hit (for example a
    /// pressable `Text` and a pressable `TextValueRun` inside it), keep deeper
    /// elements ahead of their ancestors so the inner pressable claims the
    /// press look and reports its tap first, matching nested pressable boxes
    /// (UNIV-8260).
    fn add_press_group(&self, group: RuntimeListenerGroupHandle) {
        self.add_listener(group);
        self.is_opaque.set(true);
        self.can_early_out.set(false);
        self.order_last_press_group();
    }

    fn order_last_press_group(&self) {
        let mut listeners = self.listeners.borrow_mut();
        let len = listeners.len();
        if len < 2 {
            return;
        }
        let Some(new_element) = listeners[len - 1].with_group(|group| group.press_element()) else {
            return;
        };
        let has_earlier_press = listeners[..len - 1]
            .iter()
            .any(|group| group.with_group(|group| group.press_element().is_some()));
        if !has_earlier_press {
            return;
        }
        let new_depth = component_tree_depth(&new_element);
        let insert_at = listeners[..len - 1].iter().position(|group| {
            group
                .with_group(|group| group.press_element())
                .is_some_and(|existing| component_tree_depth(&existing) < new_depth)
        });
        if let Some(index) = insert_at {
            let group = listeners.pop().expect("len >= 2");
            listeners.insert(index, group);
        }
    }

    fn add_listener(&self, group: RuntimeListenerGroupHandle) {
        self.component
            .with_component(|component| {
                group.with_group(|group| {
                    if !group.can_early_out(component) {
                        self.can_early_out.set(false);
                        if group.scroll_proxy().is_none() {
                            self.hears_hover.set(true);
                        }
                    } else {
                        if group.needs_down_listener(component) {
                            self.has_down_listener.set(true);
                        }
                        if group.needs_up_listener(component) {
                            self.has_up_listener.set(true);
                        }
                    }
                })
            })
            .expect("a hit target remains in its CoreArena");
        if self.in_css {
            group.with_group(|group| group.mark_in_css());
        }
        self.listeners.borrow_mut().push(group);
    }

    /// `anywhere`: the event reached this CSS box by bubbling, so its
    /// listeners answer whatever its own geometry (docs/CSS_LAYOUT.md, 4.5).
    fn listens_to_button(&self, position: Vec2D, button: PointerButton, anywhere: bool) -> bool {
        if !anywhere && !self.hit_test(position) {
            return false;
        }
        self.listeners.borrow().iter().any(|group| {
            group.with_group(|group| match group.listener_handle() {
                Some(listener) => listener
                    .with(|listener| listener.state_machine_listener_listens_to_button(button))
                    .flatten()
                    .unwrap_or(false),
                // A press group hears the primary button (press_group.rs),
                // including a pressable text run outside a CSS box (UNIV-8260).
                None => button == PointerButton::Primary && group.press_element().is_some(),
            })
        })
    }

    /// Whether this hit skips `hit_type`: none of its listeners hears it.
    fn early_outs(&self, hit_type: ListenerType) -> bool {
        self.can_early_out.get()
            && (hit_type != ListenerType::Down || !self.has_down_listener.get())
            && (hit_type != ListenerType::Up || !self.has_up_listener.get())
    }

    /// `bubbled`: the event reached this CSS box from a hit inside it, so it
    /// is hovered whatever its own geometry, as a browser's ancestors are
    /// (docs/CSS_LAYOUT.md, 4.5).
    #[allow(clippy::too_many_arguments)]
    fn process_listeners(
        &self,
        machine: &mut StateMachineInstance,
        position: Vec2D,
        hit_type: ListenerType,
        can_hit: bool,
        bubbled: bool,
        timestamp: f32,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult {
        if self.early_outs(hit_type) {
            return HitResult::None;
        }
        if bubbled && can_hit && hit_type != ListenerType::Exit && !self.is_hovered.get() {
            self.is_hovered.set(true);
            for listener in self.listeners.borrow().iter() {
                listener.with_group(|listener| listener.hover(pointer_id));
            }
        }
        let mut blocking = false;
        for listener in self.listeners.borrow().clone() {
            if listener.with_group(|listener| {
                listener.is_consumed()
                    || listener.is_pointer_disabled(pointer_id)
                    // A press group attached to multiple hits (such as a pressable
                    // Text across its runs) defers to whichever hit is actually
                    // hovered so occlusion and child-before-parent order hold
                    // (UNIV-8260).
                    || (!self.is_hovered.get()
                        && listener.press_element().is_some()
                        && listener.is_pointer_hovered(pointer_id))
            }) {
                continue;
            }
            // In CSS content a pointer's drag belongs to one handler: another
            // that owns it keeps this one from tracking the press.
            let can_hit = can_hit
                && !(self.in_css
                    && listener.with_group(|listener| listener.takes_drag())
                    && machine.css_drag_owned_by_other(pointer_id, listener.identity()));
            // Listener callbacks may mutate the target (notably TextInput)
            // or invoke scripted actions. Retain identity, not its Core borrow.
            let result = listener.with_group(|listener| {
                listener.process_event(
                    &self.component,
                    position,
                    pointer_id,
                    hit_type,
                    button,
                    can_hit,
                    timestamp,
                    machine,
                )
            });
            if result == ProcessEventResult::Scroll {
                blocking = true;
                // A handler that takes the press's gesture holds its drag,
                // for a host machine's CSS drag handlers (docs/CSS_LAYOUT.md,
                // 4.5). Translated content keeps upstream's gestures here.
                machine.hold_drag(pointer_id);
            }
        }
        if !self.is_hovered.get() || !can_hit {
            HitResult::None
        } else if self.is_opaque.get() || self.drawable.is_target_opaque() || blocking {
            HitResult::HitOpaque
        } else {
            HitResult::Hit
        }
    }
}

/// The CSS boxes an event that reaches `component` bubbles to, innermost
/// first (docs/CSS_LAYOUT.md, 4.5).
fn css_boxes_around(component: &dyn HitComponent) -> Vec<CoreHandle> {
    match component.as_hit_drawable() {
        Some(hit) => hit.css_boxes_around.clone(),
        None => crate::css_layout::pointer::css_boxes_around(&component.component()),
    }
}

/// `component` when it is the own hit of one of `boxes`: an event from a
/// hit inside them bubbles to it (docs/CSS_LAYOUT.md, 4.5).
fn bubbled_hit<'a>(
    component: &'a dyn HitComponent,
    boxes: &[CoreHandle],
) -> Option<&'a HitDrawable> {
    let hit = component.as_hit_drawable()?;
    boxes.contains(hit.css_box.as_ref()?).then_some(hit)
}

/// Past an occluding hit only the CSS boxes it is in are reached, as a press
/// bubbles (docs/CSS_LAYOUT.md, 4.5). Translated content has no boxes around
/// a hit, so it stops where Rive stops.
#[derive(Default)]
struct ScrollReach(Option<Vec<CoreHandle>>);

impl ScrollReach {
    fn reaches(&self, hit: &dyn HitComponent) -> bool {
        self.0
            .as_ref()
            .is_none_or(|boxes| bubbled_hit(hit, boxes).is_some())
    }

    /// After `hit`: false when nothing behind it can be reached.
    fn past(&mut self, hit: &dyn HitComponent, position: Vec2D) -> bool {
        if !hit.occludes_scroll(position) {
            return true;
        }
        let around = css_boxes_around(hit);
        let more = !around.is_empty();
        self.0 = Some(around);
        more
    }
}

impl HitComponent for HitDrawable {
    fn listens_to_button_at(&self, position: Vec2D, button: PointerButton) -> bool {
        self.listens_to_button(position, button, false)
    }
    fn occludes_pointer(&self, position: Vec2D) -> bool {
        (self.is_opaque.get() || self.drawable.is_target_opaque()) && self.hit_test(position)
    }
    fn wants_scroll(&self, position: Vec2D, event: &ScrollEvent) -> bool {
        self.hit_test(position) && self.scroll_proxy_for(event).is_some()
    }
    fn has_scroll_target(&self, position: Vec2D) -> bool {
        if !self.hit_test(position) {
            return false;
        }
        self.listeners.borrow().iter().any(|listener| {
            listener
                .with_group(|group| group.scroll_proxy())
                .is_some_and(|proxy| proxy.borrow_mut().accepts_scroll())
        })
    }
    fn occludes_scroll(&self, position: Vec2D) -> bool {
        for listener in self.listeners.borrow().iter() {
            if listener.with_group(|group| group.scroll_proxy()).is_some() {
                return false;
            }
        }
        (self.is_opaque.get() || self.drawable.is_target_opaque()) && self.hit_test(position)
    }
    fn scroll_gesture_active(&self) -> bool {
        self.listeners.borrow().iter().any(|listener| {
            listener
                .with_group(|group| group.scroll_proxy())
                .is_some_and(|proxy| proxy.borrow_mut().is_scroll_gesture_active())
        })
    }
    fn cancel_scroll(&self) {
        for listener in self.listeners.borrow().iter() {
            if let Some(proxy) = listener.with_group(|group| group.scroll_proxy()) {
                proxy.borrow_mut().cancel_scroll();
            }
        }
    }
    fn process_scroll(
        &self,
        _position: Vec2D,
        event: &ScrollEvent,
        timestamp: f32,
        _pointer_id: i32,
    ) -> HitResult {
        let Some(proxy) = self.scroll_proxy_for(event) else {
            return HitResult::None;
        };
        if !proxy.borrow_mut().scroll(event, timestamp) {
            return HitResult::None;
        }
        if self.is_opaque.get() {
            HitResult::HitOpaque
        } else {
            HitResult::Hit
        }
    }
    fn component(&self) -> RuntimeDrawableOccurrence {
        self.component.clone()
    }

    fn as_hit_drawable(&self) -> Option<&HitDrawable> {
        Some(self)
    }

    #[cfg(any(test, feature = "tools"))]
    fn early_out_count(&self) -> i32 {
        self.early_out_count.get()
    }

    fn hit_test(&self, position: Vec2D) -> bool {
        // Our layer: a hit component at `visibility: hidden` is not hit. A
        // shape's own hit and a text run's skip the drawable's check, and
        // the walk through ancestors lets a hidden one pass, since a
        // visible child under it is hit (`Drawable::hit_test_point`), so
        // the component's own resolved value is asked here: a run's is its
        // text's.
        if self
            .component
            .authored_handle()
            .is_some_and(|component| crate::css_layout::visibility::is_hidden_in_place(&component))
        {
            return false;
        }
        if let Some(style) = &self.text_style {
            let Some(style) = style.upgrade() else {
                return false;
            };
            let runs = self
                .component
                .authored_handle()
                .expect("text style target is authored")
                .with(|owner| owner.as_text().expect("text style target").runs().to_vec())
                .expect("live text style target");
            return runs.iter().any(|run| {
                run.with(|run| {
                    run.style_reference().as_ref() == Some(&style)
                        && run.hit_test_point(position, true, true)
                })
                .unwrap_or(false)
            });
        }
        self.component
            .hit_test_point(&position, self.hit_path, self.hit_clip)
    }

    fn prepare_event(&self, position: Vec2D, hit_type: ListenerType, pointer_id: i32) {
        if self.early_outs(hit_type) {
            #[cfg(any(test, feature = "tools"))]
            {
                self.early_out_count.set(self.early_out_count.get() + 1);
            }
            return;
        }
        self.is_hovered
            .set(hit_type != ListenerType::Exit && self.hit_test(position));
        if self.is_hovered.get() {
            for listener in self.listeners.borrow().iter() {
                listener.with_group(|listener| listener.hover(pointer_id));
            }
        }
    }

    fn process_gamepad_invocation(
        &self,
        _invocation: &ListenerInvocation,
        _already_dispatched: Option<&CoreHandle>,
    ) -> HitResult {
        HitResult::None
    }

    fn process_event(
        &self,
        machine: &mut StateMachineInstance,
        position: Vec2D,
        hit_type: ListenerType,
        can_hit: bool,
        timestamp: f32,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult {
        self.process_listeners(
            machine, position, hit_type, can_hit, false, timestamp, pointer_id, button,
        )
    }

    fn enable_pointer_events(&self, pointer_id: i32) {
        for listener in self.listeners.borrow().iter() {
            listener.with_group(|listener| listener.enable(pointer_id));
        }
    }

    fn disable_pointer_events(&self, pointer_id: i32) {
        for listener in self.listeners.borrow().iter() {
            listener.with_group(|listener| listener.disable(pointer_id));
        }
    }
}

struct HitTextStyleRuns {
    component: CoreHandle,
}
impl HitTextStyleRuns {
    fn hidden(&self) -> bool {
        component_is_collapsed(&self.component) || component_is_hidden(&self.component)
    }
    fn state_machines(&self) -> Vec<RuntimeStateMachineInstanceHandle> {
        self.component
            .with(|owner| {
                let mut machines = Vec::new();
                owner
                    .as_text()
                    .expect("text style hit target")
                    .run_state_machines(&mut machines);
                machines
            })
            .expect("live text style hit target")
    }
}
impl HitComponent for HitTextStyleRuns {
    fn component(&self) -> RuntimeDrawableOccurrence {
        RuntimeDrawableOccurrence::Authored(self.component.clone())
    }
    fn hit_test(&self, position: Vec2D) -> bool {
        !self.hidden()
            && self
                .state_machines()
                .iter()
                .any(|sm| sm.with_instance(|sm| sm.hit_test(position)))
    }
    fn listens_to_button_at(&self, position: Vec2D, button: PointerButton) -> bool {
        !self.hidden()
            && self
                .state_machines()
                .iter()
                .any(|sm| sm.with_instance_mut(|sm| sm.listens_to_button_at(position, button)))
    }
    fn process_event(
        &self,
        machine: &mut StateMachineInstance,
        position: Vec2D,
        hit_type: ListenerType,
        can_hit: bool,
        timestamp: f32,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult {
        let mut hit_result = HitResult::None;
        let mut running_can_hit = can_hit && !self.hidden();
        // Retain the collected machines, never a Text/style borrow, across listeners.
        let state_machines = self.state_machines();
        for state_machine in state_machines {
            let style_hit_result = state_machine.with_instance_mut(|sm| {
                let mut result = HitResult::None;
                if running_can_hit {
                    sm.set_drag_start_distance(machine.drag_start_distance());
                    sm.set_reduce_motion(machine.reduce_motion());
                    match hit_type {
                        ListenerType::Down => {
                            result = sm.pointer_down(position, pointer_id, button);
                            if sm.press_look_claimed() {
                                machine.note_press_look_claimed();
                            }
                        }
                        ListenerType::Up => result = sm.pointer_up(position, pointer_id, button),
                        ListenerType::Move => {
                            result = sm.pointer_move(position, timestamp, pointer_id)
                        }
                        ListenerType::Exit => result = sm.pointer_exit(position, pointer_id),
                        ListenerType::DragStart => {
                            sm.drag_start(position, 0.0, true, pointer_id, button);
                        }
                        ListenerType::DragEnd => {
                            sm.drag_end(position, 0.0, pointer_id, button);
                        }
                        _ => {}
                    }
                } else if is_missable_event(hit_type) && machine.in_pointer_miss() {
                    sm.pointer_miss(position, hit_type, timestamp, pointer_id, button);
                } else if matches!(
                    hit_type,
                    ListenerType::Down | ListenerType::Up | ListenerType::Move | ListenerType::Exit
                ) {
                    sm.pointer_exit(position, pointer_id);
                }
                if sm.needs_advance() {
                    machine.mark_needs_advance();
                }
                result
            });
            if (hit_result == HitResult::None
                && matches!(style_hit_result, HitResult::Hit | HitResult::HitOpaque))
                || (hit_result == HitResult::Hit && style_hit_result == HitResult::HitOpaque)
            {
                hit_result = style_hit_result;
            }
            if hit_result == HitResult::HitOpaque {
                running_can_hit = false;
            }
        }
        hit_result
    }
    fn process_gamepad_invocation(
        &self,
        _invocation: &ListenerInvocation,
        _already_dispatched: Option<&CoreHandle>,
    ) -> HitResult {
        HitResult::None
    }
    fn prepare_event(&self, _position: Vec2D, _hit_type: ListenerType, _pointer_id: i32) {}
}

#[derive(Default)]
struct HostedPointersOff {
    ids: RefCell<crate::mechanical_port::source::lazy_vector::LazyVector<i32>>,
}
impl HostedPointersOff {
    fn add(&self, id: i32) {
        self.ids.borrow_mut().push_unique(id);
    }
    fn remove(&self, id: i32) {
        self.ids.borrow_mut().erase_all(&id);
    }
    fn has(&self, id: i32) -> bool {
        self.ids.borrow().view().contains(&id)
    }
    fn keep_off(&self, machine: &mut StateMachineInstance, id: i32) {
        if self.has(id) && !machine.is_pointer_disabled(id) {
            machine.disable_pointer_events(id);
        }
    }
}

struct HitNestedArtboard {
    component: CoreHandle,
    pointers_off: HostedPointersOff,
}

impl HitComponent for HitNestedArtboard {
    fn is_hosted_hit(&self) -> bool {
        true
    }
    fn yield_drag(&self, pointer_id: i32, position: Vec2D, timestamp: f32) {
        let Some(local) = nested_world_to_local(&self.component, position) else {
            return;
        };
        for machine in nested_animations(&self.component)
            .iter()
            .filter(|animation| animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY))
            .filter_map(nested_state_machine)
        {
            machine.with_instance_mut(|machine| machine.yield_css_drag(pointer_id, local, timestamp));
        }
    }
    fn holds_drag(&self, pointer_id: i32) -> bool {
        nested_animations(&self.component)
            .iter()
            .filter(|animation| animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY))
            .filter_map(nested_state_machine)
            .any(|machine| machine.with_instance(|machine| machine.holds_css_drag(pointer_id)))
    }
    fn take_scroll_taken(&self, taken: &mut Vec<i32>) {
        for machine in nested_animations(&self.component)
            .iter()
            .filter(|animation| animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY))
            .filter_map(nested_state_machine)
        {
            machine.with_instance_mut(|machine| machine.take_scroll_taken_into(taken));
        }
    }
    fn listens_to_button_at(&self, position: Vec2D, button: PointerButton) -> bool {
        if nested_refuses_pointers(&self.component) {
            return false;
        }
        let Some(local) = nested_drawn_position(&self.component, position) else {
            return false;
        };
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                if machine.with_instance_mut(|machine| machine.listens_to_button_at(local, button))
                {
                    return true;
                }
            }
        }
        false
    }
    fn wants_scroll(&self, position: Vec2D, event: &ScrollEvent) -> bool {
        if component_is_collapsed(&self.component) || nested_is_paused(&self.component) {
            return false;
        }
        let Some((local, off_mesh, to_nested)) = nested_mapping(&self.component, position) else {
            return false;
        };
        if off_mesh {
            return false;
        }
        let mapped = ScrollEvent {
            delta: Vec2D::transform_dir(event.delta, &to_nested),
            ..*event
        };
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                if machine.with_instance_mut(|machine| machine.wants_scroll(local, &mapped)) {
                    return true;
                }
            }
        }
        false
    }

    fn has_scroll_target(&self, position: Vec2D) -> bool {
        if component_is_collapsed(&self.component) || nested_is_paused(&self.component) {
            return false;
        }
        let Some(local) = nested_drawn_position(&self.component, position) else {
            return false;
        };
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                if machine.with_instance_mut(|machine| machine.has_scroll_target_at(local)) {
                    return true;
                }
            }
        }
        false
    }

    fn occludes_scroll(&self, position: Vec2D) -> bool {
        if component_is_collapsed(&self.component) || nested_is_paused(&self.component) {
            return false;
        }
        let Some(local) = nested_drawn_position(&self.component, position) else {
            return false;
        };
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                if machine.with_instance_mut(|machine| machine.scroll_occluded_at(local)) {
                    return true;
                }
            }
        }
        false
    }

    fn scroll_gesture_active(&self) -> bool {
        if component_is_collapsed(&self.component) || nested_is_paused(&self.component) {
            for animation in nested_animations(&self.component) {
                if let Some(machine) = nested_state_machine(&animation) {
                    machine.with_instance_mut(StateMachineInstance::cancel_scroll);
                }
            }
            return false;
        }
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                if machine.with_instance_mut(StateMachineInstance::has_scroll_latch) {
                    return true;
                }
            }
        }
        false
    }
    fn process_scroll(
        &self,
        position: Vec2D,
        event: &ScrollEvent,
        timestamp: f32,
        pointer_id: i32,
    ) -> HitResult {
        let Some((local, off_mesh, to_nested)) = nested_mapping(&self.component, position) else {
            return HitResult::None;
        };
        let mapped = ScrollEvent {
            delta: Vec2D::transform_dir(event.delta, &to_nested),
            ..*event
        };
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                if machine.with_instance_mut(StateMachineInstance::has_scroll_latch) {
                    return machine.with_instance_mut(|machine| {
                        machine.pointer_scroll(local, &mapped, timestamp, pointer_id)
                    });
                }
            }
        }
        if off_mesh {
            return HitResult::None;
        }
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                let result = machine.with_instance_mut(|machine| {
                    machine.pointer_scroll(local, &mapped, timestamp, pointer_id)
                });
                if result != HitResult::None {
                    return result;
                }
            }
        }
        HitResult::None
    }
    fn component(&self) -> RuntimeDrawableOccurrence {
        RuntimeDrawableOccurrence::Authored(self.component.clone())
    }

    fn hit_test(&self, position: Vec2D) -> bool {
        if nested_refuses_pointers(&self.component) {
            return false;
        }
        let Some(local) = nested_drawn_position(&self.component, position) else {
            return false;
        };
        nested_animations(&self.component)
            .into_iter()
            .filter(|animation| animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY))
            .any(|animation| {
                nested_state_machine(&animation)
                    .is_some_and(|instance| instance.with_instance(|nested| nested.hit_test(local)))
            })
    }

    fn hit_test_bounded(&self, position: Vec2D) -> bool {
        if nested_refuses_pointers(&self.component) {
            return false;
        }
        let Some(local) = nested_drawn_position(&self.component, position) else {
            return false;
        };
        nested_animations(&self.component)
            .into_iter()
            .filter(|animation| animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY))
            .any(|animation| {
                nested_state_machine(&animation).is_some_and(|instance| {
                    instance.with_instance(|nested| nested.hit_test_bounded(local))
                })
            })
    }

    fn process_event(
        &self,
        outer: &mut StateMachineInstance,
        position: Vec2D,
        hit_type: ListenerType,
        can_hit: bool,
        timestamp: f32,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult {
        if hit_type == ListenerType::Exit {
            self.pointers_off.remove(pointer_id);
        }
        if nested_refuses_pointers(&self.component) {
            return HitResult::None;
        }
        let Some((local, off_mesh, _)) = nested_mapping(&self.component, position) else {
            return HitResult::None;
        };
        let past_mesh = can_hit && off_mesh;
        let misses_mesh = (is_missable_event(hit_type) && (past_mesh || outer.in_pointer_miss()))
            || (is_drag_pass(hit_type) && past_mesh && !self.pointers_off.has(pointer_id));
        let mut result = HitResult::None;
        for animation in nested_animations(&self.component) {
            if !animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY) {
                continue;
            }
            let Some(instance) = nested_state_machine(&animation) else {
                continue;
            };
            instance.with_instance_mut(|nested| {
                self.pointers_off.keep_off(nested, pointer_id);
                let _dispatch = HostDispatchScope::new(nested);
                if misses_mesh {
                    nested.pointer_miss(local, hit_type, timestamp, pointer_id, button);
                } else if can_hit {
                    nested.set_drag_start_distance(outer.drag_start_distance());
                    nested.set_reduce_motion(outer.reduce_motion());
                    result = match hit_type {
                        ListenerType::Down => {
                            nested.set_pointer_scroll_clock(outer.pointer_scroll_clock());
                            let down = nested.pointer_down_at(local, timestamp, pointer_id, button);
                            if nested.press_look_claimed() {
                                outer.note_press_look_claimed();
                            }
                            down
                        }
                        ListenerType::Up => {
                            nested.pointer_up_at(local, timestamp, pointer_id, button)
                        }
                        ListenerType::Move => nested.pointer_move(local, timestamp, pointer_id),
                        ListenerType::Exit => nested.pointer_exit(local, pointer_id),
                        ListenerType::DragStart => {
                            if !self.pointers_off.has(pointer_id) {
                                nested.drag_start(local, timestamp, true, pointer_id, button);
                            }
                            result
                        }
                        ListenerType::DragEnd => {
                            if !self.pointers_off.has(pointer_id) {
                                nested.drag_end(local, timestamp, pointer_id, button);
                            }
                            result
                        }
                        _ => result,
                    };
                } else if hit_type == ListenerType::Exit {
                    nested.set_reduce_motion(outer.reduce_motion());
                    nested.pointer_exit(local, pointer_id);
                } else if matches!(
                    hit_type,
                    ListenerType::Down | ListenerType::Up | ListenerType::Move
                ) {
                    nested.hover_exit(local, pointer_id);
                }
            });
        }
        result
    }

    fn process_gamepad_invocation(
        &self,
        invocation: &ListenerInvocation,
        already_dispatched: Option<&CoreHandle>,
    ) -> HitResult {
        for animation in nested_animations(&self.component) {
            if animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY) {
                if let Some(instance) = nested_state_machine(&animation) {
                    instance.broadcast_gamepad_to_scripted_drawables(
                        invocation,
                        already_dispatched,
                    );
                }
            }
        }
        HitResult::None
    }

    fn enable_pointer_events(&self, pointer_id: i32) {
        self.pointers_off.remove(pointer_id);
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                machine.with_instance_mut(|machine| machine.enable_pointer_events(pointer_id));
            }
        }
    }
    fn disable_pointer_events(&self, pointer_id: i32) {
        self.pointers_off.add(pointer_id);
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                machine.with_instance_mut(|machine| machine.disable_pointer_events(pointer_id));
            }
        }
    }
    fn has_capture_listeners(&self) -> bool {
        nested_animations(&self.component)
            .iter()
            .filter_map(nested_state_machine)
            .any(|machine| machine.with_instance(StateMachineInstance::has_capture_listeners))
    }
    fn blocks_capture(&self, position: Vec2D) -> bool {
        if nested_refuses_pointers(&self.component) {
            return false;
        }
        let Some(local) = nested_drawn_position(&self.component, position) else {
            return false;
        };
        nested_animations(&self.component)
            .iter()
            .filter_map(nested_state_machine)
            .any(|machine| machine.with_instance_mut(|machine| machine.pointer_occluded_at(local)))
    }
    fn capture_pointer(
        &self,
        position: Vec2D,
        hit_type: ListenerType,
        pointer_id: i32,
        timestamp: f32,
        button: PointerButton,
    ) -> HitResult {
        if nested_refuses_pointers(&self.component) {
            return HitResult::None;
        }
        let Some((local, off_mesh, _)) = nested_mapping(&self.component, position) else {
            return HitResult::None;
        };
        let hit_type = if off_mesh && is_missable_event(hit_type) {
            ListenerType::Exit
        } else {
            hit_type
        };
        let mut result = HitResult::None;
        for animation in nested_animations(&self.component) {
            if let Some(machine) = nested_state_machine(&animation) {
                let hit = machine.with_instance_mut(|machine| {
                    self.pointers_off.keep_off(machine, pointer_id);
                    machine.capture_pointer(local, hit_type, pointer_id, timestamp, button)
                });
                result = combine_hit_results(result, hit);
            }
        }
        result
    }
    fn prepare_event(&self, _position: Vec2D, _hit_type: ListenerType, _pointer_id: i32) {}
}

struct HitComponentList {
    component: CoreHandle,
    pointers_off: HostedPointersOff,
}

impl HitComponent for HitComponentList {
    fn is_hosted_hit(&self) -> bool {
        true
    }
    fn yield_drag(&self, pointer_id: i32, position: Vec2D, timestamp: f32) {
        for index in component_list_indices(&self.component) {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            if let Some(machine) = component_list_state_machine(&self.component, index) {
                machine.with_instance_mut(|machine| {
                    machine.yield_css_drag(pointer_id, local, timestamp)
                });
            }
        }
    }
    fn holds_drag(&self, pointer_id: i32) -> bool {
        component_list_indices(&self.component)
            .into_iter()
            .filter_map(|index| component_list_state_machine(&self.component, index))
            .any(|machine| machine.with_instance(|machine| machine.holds_css_drag(pointer_id)))
    }
    fn take_scroll_taken(&self, taken: &mut Vec<i32>) {
        for machine in component_list_indices(&self.component)
            .into_iter()
            .filter_map(|index| component_list_state_machine(&self.component, index))
        {
            machine.with_instance_mut(|machine| machine.take_scroll_taken_into(taken));
        }
    }
    fn listens_to_button_at(&self, position: Vec2D, button: PointerButton) -> bool {
        if list_refuses_pointers(&self.component) {
            return false;
        }
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            if let Some(machine) = component_list_state_machine(&self.component, index) {
                if machine.with_instance_mut(|machine| machine.listens_to_button_at(local, button))
                {
                    return true;
                }
            }
        }
        false
    }
    fn wants_scroll(&self, position: Vec2D, event: &ScrollEvent) -> bool {
        if component_is_collapsed(&self.component) {
            return false;
        }
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            let Some(machine) = component_list_state_machine(&self.component, index) else {
                continue;
            };
            let Some(shifted) =
                component_list_world_to_local(&self.component, position + event.delta, index)
            else {
                continue;
            };
            let mapped = ScrollEvent {
                delta: shifted - local,
                ..*event
            };
            if machine.with_instance_mut(|machine| machine.wants_scroll(local, &mapped)) {
                return true;
            }
            if machine.with_instance_mut(|machine| machine.scroll_occluded_at(local)) {
                return false;
            }
        }
        false
    }
    fn has_scroll_target(&self, position: Vec2D) -> bool {
        if component_is_collapsed(&self.component) {
            return false;
        }
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            let Some(machine) = component_list_state_machine(&self.component, index) else {
                continue;
            };
            if machine.with_instance_mut(|machine| machine.has_scroll_target_at(local)) {
                return true;
            }
            if machine.with_instance_mut(|machine| machine.scroll_occluded_at(local)) {
                return false;
            }
        }
        false
    }
    fn occludes_scroll(&self, position: Vec2D) -> bool {
        if component_is_collapsed(&self.component) {
            return false;
        }
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            if let Some(machine) = component_list_state_machine(&self.component, index) {
                if machine.with_instance_mut(|machine| machine.scroll_occluded_at(local)) {
                    return true;
                }
            }
        }
        false
    }
    fn scroll_gesture_active(&self) -> bool {
        let order = component_list_indices(&self.component);
        if component_is_collapsed(&self.component) {
            for index in order {
                if let Some(machine) = component_list_state_machine(&self.component, index) {
                    machine.with_instance_mut(StateMachineInstance::cancel_scroll);
                }
            }
            return false;
        }
        for index in order {
            if let Some(machine) = component_list_state_machine(&self.component, index) {
                if machine.with_instance_mut(StateMachineInstance::has_scroll_latch) {
                    return true;
                }
            }
        }
        false
    }
    fn cancel_scroll(&self) {
        for index in component_list_indices(&self.component) {
            if let Some(machine) = component_list_state_machine(&self.component, index) {
                machine.with_instance_mut(StateMachineInstance::cancel_scroll);
            }
        }
    }
    fn process_scroll(
        &self,
        position: Vec2D,
        event: &ScrollEvent,
        timestamp: f32,
        pointer_id: i32,
    ) -> HitResult {
        if component_is_collapsed(&self.component) {
            return HitResult::None;
        }
        let order = component_list_indices(&self.component);
        for pass in 0..2 {
            for &index in order.iter().rev() {
                let Some(machine) = component_list_state_machine(&self.component, index) else {
                    continue;
                };
                if pass == 0 && !machine.with_instance_mut(StateMachineInstance::has_scroll_latch) {
                    continue;
                }
                let Some(local) = component_list_world_to_local(&self.component, position, index)
                else {
                    continue;
                };
                let Some(shifted) =
                    component_list_world_to_local(&self.component, position + event.delta, index)
                else {
                    continue;
                };
                let mapped = ScrollEvent {
                    delta: shifted - local,
                    ..*event
                };
                let result = machine.with_instance_mut(|machine| {
                    machine.pointer_scroll(local, &mapped, timestamp, pointer_id)
                });
                if pass == 0 || result != HitResult::None {
                    return result;
                }
                if machine.with_instance_mut(|machine| machine.scroll_occluded_at(local)) {
                    return HitResult::None;
                }
            }
        }
        HitResult::None
    }
    fn component(&self) -> RuntimeDrawableOccurrence {
        RuntimeDrawableOccurrence::Authored(self.component.clone())
    }

    fn hit_test(&self, position: Vec2D) -> bool {
        if list_refuses_pointers(&self.component) {
            return false;
        }
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            if component_list_state_machine(&self.component, index)
                .is_some_and(|machine| machine.with_instance(|nested| nested.hit_test(local)))
            {
                return true;
            }
        }
        false
    }

    fn hit_test_bounded(&self, position: Vec2D) -> bool {
        if list_refuses_pointers(&self.component) {
            return false;
        }
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            if component_list_state_machine(&self.component, index).is_some_and(|machine| {
                machine.with_instance(|nested| nested.hit_test_bounded(local))
            }) {
                return true;
            }
        }
        false
    }

    fn process_event(
        &self,
        outer: &mut StateMachineInstance,
        position: Vec2D,
        hit_type: ListenerType,
        can_hit: bool,
        timestamp: f32,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult {
        if hit_type == ListenerType::Exit {
            self.pointers_off.remove(pointer_id);
        }
        if list_refuses_pointers(&self.component) {
            return HitResult::None;
        }
        let mut result = HitResult::None;
        let mut running_can_hit = can_hit;
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            let Some(machine) = component_list_state_machine(&self.component, index) else {
                continue;
            };
            let item = machine.with_instance_mut(|nested| {
                self.pointers_off.keep_off(nested, pointer_id);
                let _dispatch = HostDispatchScope::new(nested);
                if running_can_hit {
                    nested.set_drag_start_distance(outer.drag_start_distance());
                    nested.set_reduce_motion(outer.reduce_motion());
                    match hit_type {
                        ListenerType::Down => {
                            nested.set_pointer_scroll_clock(outer.pointer_scroll_clock());
                            let down = nested.pointer_down_at(local, timestamp, pointer_id, button);
                            if nested.press_look_claimed() {
                                outer.note_press_look_claimed();
                            }
                            down
                        }
                        ListenerType::Up => {
                            nested.pointer_up_at(local, timestamp, pointer_id, button)
                        }
                        ListenerType::Move => nested.pointer_move(local, timestamp, pointer_id),
                        ListenerType::Exit => nested.pointer_exit(local, pointer_id),
                        ListenerType::DragStart => {
                            if !self.pointers_off.has(pointer_id) {
                                nested.drag_start(local, 0.0, true, pointer_id, button);
                            }
                            HitResult::None
                        }
                        ListenerType::DragEnd => {
                            if !self.pointers_off.has(pointer_id) {
                                nested.drag_end(local, 0.0, pointer_id, button);
                            }
                            HitResult::None
                        }
                        _ => HitResult::None,
                    }
                } else if is_missable_event(hit_type)
                    && (outer.in_pointer_miss()
                        || (can_hit && crate::css_layout::pointer::in_css(&self.component())))
                {
                    // `can_hit` here means a higher row answered opaque: in
                    // CSS content a row under it misses the pointer, as a
                    // machine under an opaque hit does (update_listeners).
                    nested.pointer_miss(local, hit_type, timestamp, pointer_id, button);
                    HitResult::None
                } else {
                    if hit_type == ListenerType::Exit {
                        nested.pointer_exit(local, pointer_id);
                    } else if matches!(
                        hit_type,
                        ListenerType::Down | ListenerType::Up | ListenerType::Move
                    ) {
                        nested.hover_exit(local, pointer_id);
                    }
                    HitResult::None
                }
            });
            if (result == HitResult::None && matches!(item, HitResult::Hit | HitResult::HitOpaque))
                || (result == HitResult::Hit && item == HitResult::HitOpaque)
            {
                result = item;
            }
            if result == HitResult::HitOpaque {
                running_can_hit = false;
            }
        }
        result
    }

    fn process_gamepad_invocation(
        &self,
        invocation: &ListenerInvocation,
        already_dispatched: Option<&CoreHandle>,
    ) -> HitResult {
        if component_is_collapsed(&self.component) {
            return HitResult::None;
        }
        let mut result = HitResult::None;
        let mut running_can_hit = true;
        for index in component_list_indices(&self.component).into_iter().rev() {
            let Some(machine) = component_list_state_machine(&self.component, index) else {
                continue;
            };
            let item = if running_can_hit {
                machine.broadcast_gamepad_to_scripted_drawables(invocation, already_dispatched)
            } else {
                HitResult::None
            };
            if (result == HitResult::None && matches!(item, HitResult::Hit | HitResult::HitOpaque))
                || (result == HitResult::Hit && item == HitResult::HitOpaque)
            {
                result = item;
            }
            if result == HitResult::HitOpaque {
                running_can_hit = false;
            }
        }
        result
    }

    fn enable_pointer_events(&self, pointer_id: i32) {
        self.pointers_off.remove(pointer_id);
        for index in component_list_indices(&self.component) {
            if let Some(machine) = component_list_state_machine(&self.component, index) {
                machine.with_instance_mut(|machine| machine.enable_pointer_events(pointer_id));
            }
        }
    }
    fn disable_pointer_events(&self, pointer_id: i32) {
        self.pointers_off.add(pointer_id);
        for index in component_list_indices(&self.component) {
            if let Some(machine) = component_list_state_machine(&self.component, index) {
                machine.with_instance_mut(|machine| machine.disable_pointer_events(pointer_id));
            }
        }
    }
    fn has_capture_listeners(&self) -> bool {
        component_list_indices(&self.component)
            .into_iter()
            .filter_map(|index| component_list_state_machine(&self.component, index))
            .any(|machine| machine.with_instance(StateMachineInstance::has_capture_listeners))
    }
    fn blocks_capture(&self, position: Vec2D) -> bool {
        if list_refuses_pointers(&self.component) {
            return false;
        }
        for index in component_list_indices(&self.component) {
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            if component_list_state_machine(&self.component, index).is_some_and(|machine| {
                machine.with_instance_mut(|machine| machine.pointer_occluded_at(local))
            }) {
                return true;
            }
        }
        false
    }
    fn capture_pointer(
        &self,
        position: Vec2D,
        hit_type: ListenerType,
        pointer_id: i32,
        timestamp: f32,
        button: PointerButton,
    ) -> HitResult {
        if list_refuses_pointers(&self.component) {
            return HitResult::None;
        }
        let mut result = HitResult::None;
        let mut occluded = false;
        let order = component_list_indices(&self.component);
        let count = order.len();
        let mut tested = 0;
        for item in 0..count {
            let index = order[count - 1 - item];
            let Some(machine) = component_list_state_machine(&self.component, index) else {
                continue;
            };
            if !machine.with_instance(StateMachineInstance::has_capture_listeners) {
                continue;
            }
            let Some(local) = component_list_world_to_local(&self.component, position, index)
            else {
                continue;
            };
            while !occluded && tested < item {
                let above = order[count - 1 - tested];
                if let Some(above_machine) = component_list_state_machine(&self.component, above) {
                    if let Some(above_position) =
                        component_list_world_to_local(&self.component, position, above)
                    {
                        if above_machine.with_instance_mut(|machine| {
                            machine.pointer_occluded_at(above_position)
                        }) {
                            occluded = true;
                        }
                    }
                }
                tested += 1;
            }
            let hit = machine.with_instance_mut(|machine| {
                self.pointers_off.keep_off(machine, pointer_id);
                machine.capture_pointer(
                    local,
                    if occluded {
                        ListenerType::Exit
                    } else {
                        hit_type
                    },
                    pointer_id,
                    timestamp,
                    button,
                )
            });
            result = combine_hit_results(result, hit);
        }
        result
    }
    fn prepare_event(&self, _position: Vec2D, _hit_type: ListenerType, _pointer_id: i32) {}
}

fn data_context_property(
    context: &RuntimeDataContextHandle,
    path_owner: &CoreHandle,
) -> Option<CoreHandle> {
    if let Some(value) = path_owner
        .with_downcast_mut::<StateMachineListenerSingle, _>(|owner| {
            owner
                .data_bind_path_referencer
                .with_data_bind_path_mut(|path| {
                    context.with_context(|context| context.get_property_from_path(path))
                })
                .flatten()
        })
        .flatten()
    {
        return Some(value);
    }
    path_owner
        .with_downcast_mut::<ListenerInputTypeViewModel, _>(|owner| {
            owner
                .data_bind_path_referencer
                .with_data_bind_path_mut(|path| {
                    context.with_context(|context| context.get_property_from_path(path))
                })
                .flatten()
        })
        .flatten()
}

struct ListenerViewModelPropertyBinding {
    parent: RuntimeListenerViewModelWeakHandle,
    view_model_instance_value: Option<CoreHandle>,
    path_owner: CoreHandle,
    dependent_identity: Option<ValueDependentHandle>,
}

#[derive(Clone)]
pub struct RuntimeListenerViewModelPropertyBindingHandle(
    Rc<RefCell<ListenerViewModelPropertyBinding>>,
);

impl RuntimeListenerViewModelPropertyBindingHandle {
    fn new(
        parent: RuntimeListenerViewModelWeakHandle,
        value: CoreHandle,
        path_owner: CoreHandle,
    ) -> Self {
        let binding = Rc::new(RefCell::new(ListenerViewModelPropertyBinding {
            parent,
            view_model_instance_value: Some(value.clone()),
            path_owner,
            dependent_identity: None,
        }));
        let erased: Rc<RefCell<dyn ViewModelValueDependent>> = binding.clone();
        let identity = ValueDependentHandle::runtime(&erased);
        binding.borrow_mut().dependent_identity = Some(identity.clone());
        value.with_mut(|value| {
            value
                .as_view_model_instance_value_mut()
                .expect("a listener binds a ViewModelInstanceValue")
                .add_dependent(identity);
        });
        let handle = Self(binding);
        handle
    }

    fn with_binding<R>(&self, f: impl FnOnce(&ListenerViewModelPropertyBinding) -> R) -> R {
        f(&self.0.borrow())
    }

    fn with_binding_mut<R>(&self, f: impl FnOnce(&mut ListenerViewModelPropertyBinding) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

impl ListenerViewModelPropertyBinding {
    fn clear_data_context(&mut self) {
        if let (Some(value), Some(identity)) = (
            self.view_model_instance_value.take(),
            self.dependent_identity.as_ref(),
        ) {
            value.with_mut(|value| {
                value
                    .as_view_model_instance_value_mut()
                    .expect("a listener retains its ViewModelInstanceValue")
                    .remove_dependent(identity);
            });
        }
    }

    fn relink_data_bind(&mut self) {
        let Some(context) = self
            .parent
            .with_listener(|parent| parent.data_context.clone())
            .flatten()
        else {
            return;
        };
        let value = data_context_property(&context, &self.path_owner);
        if value != self.view_model_instance_value {
            self.clear_data_context();
            if let Some(value) = value {
                self.view_model_instance_value = Some(value.clone());
                if let Some(identity) = self.dependent_identity.clone() {
                    value.with_mut(|value| {
                        value
                            .as_view_model_instance_value_mut()
                            .expect("a listener relinks a ViewModelInstanceValue")
                            .add_dependent(identity);
                    });
                }
                self.parent
                    .with_listener_mut(|parent| parent.report_if_pending(&value));
            }
        }
    }

    fn add_dirt(&mut self) {
        if self.view_model_instance_value.is_some() {
            self.parent
                .with_listener_mut(|parent| parent.report_to_state_machine());
        }
    }
}

impl Drop for ListenerViewModelPropertyBinding {
    fn drop(&mut self) {
        self.clear_data_context();
    }
}

impl Dirtyable for ListenerViewModelPropertyBinding {
    fn add_dirt(&mut self, _value: ComponentDirt, _recurse: bool) {
        ListenerViewModelPropertyBinding::add_dirt(self);
    }
}

impl ViewModelValueDependent for ListenerViewModelPropertyBinding {
    fn relink_data_bind(&mut self) {
        ListenerViewModelPropertyBinding::relink_data_bind(self);
    }

    fn add_dirt_from_trigger(
        &mut self,
        _value: ComponentDirt,
        _recurse: bool,
        source: &CoreHandle,
        _trigger_value: u32,
    ) {
        if let Some(value) = self.view_model_instance_value.as_ref() {
            assert_eq!(
                value, source,
                "a property binding is notified by its retained source"
            );
            self.parent.with_listener_mut(|parent| {
                parent.report_to_state_machine();
            });
        }
    }
}

struct ListenerViewModel {
    listener_baseline: Rc<Cell<u64>>,
    occurrence: RuntimeListenerViewModelWeakHandle,
    machine: RuntimeStateMachineInstanceWeakHandle,
    reported_listener_view_models: Rc<RefCell<Vec<RuntimeListenerViewModelWeakHandle>>>,
    listener: CoreHandle,
    data_context: Option<RuntimeDataContextHandle>,
    property_bindings: Vec<RuntimeListenerViewModelPropertyBindingHandle>,
}

#[derive(Clone)]
pub(super) struct RuntimeListenerViewModelHandle(Rc<RefCell<ListenerViewModel>>);

#[derive(Clone, Default)]
pub struct RuntimeListenerViewModelWeakHandle(Weak<RefCell<ListenerViewModel>>);

impl RuntimeListenerViewModelHandle {
    fn new(listener: ListenerViewModel) -> Self {
        let handle = Self(Rc::new(RefCell::new(listener)));
        handle.0.borrow_mut().occurrence = handle.downgrade();
        handle
    }

    fn downgrade(&self) -> RuntimeListenerViewModelWeakHandle {
        RuntimeListenerViewModelWeakHandle(Rc::downgrade(&self.0))
    }

    fn with_listener<R>(&self, f: impl FnOnce(&ListenerViewModel) -> R) -> R {
        f(&self.0.borrow())
    }

    fn with_listener_mut<R>(&self, f: impl FnOnce(&mut ListenerViewModel) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

impl RuntimeListenerViewModelWeakHandle {
    fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }

    fn with_listener<R>(&self, f: impl FnOnce(&ListenerViewModel) -> R) -> Option<R> {
        self.0.upgrade().map(|listener| f(&listener.borrow()))
    }

    fn with_listener_mut<R>(&self, f: impl FnOnce(&mut ListenerViewModel) -> R) -> Option<R> {
        self.0
            .upgrade()
            .map(|listener| f(&mut listener.borrow_mut()))
    }
}

impl ListenerViewModel {
    fn new(
        reported_listener_view_models: Rc<RefCell<Vec<RuntimeListenerViewModelWeakHandle>>>,
        listener: CoreHandle,
        machine: RuntimeStateMachineInstanceWeakHandle,
        listener_baseline: Rc<Cell<u64>>,
    ) -> RuntimeListenerViewModelHandle {
        RuntimeListenerViewModelHandle::new(Self {
            listener_baseline,
            occurrence: RuntimeListenerViewModelWeakHandle::default(),
            machine,
            reported_listener_view_models,
            listener,
            data_context: None,
            property_bindings: Vec::new(),
        })
    }

    fn clear_data_context(&mut self) {
        for binding in &self.property_bindings {
            binding.with_binding_mut(ListenerViewModelPropertyBinding::clear_data_context);
        }
        self.property_bindings.clear();
    }

    fn bind_from_context(&mut self, context: RuntimeDataContextHandle) {
        self.data_context = Some(context.clone());
        self.clear_data_context();
        if self
            .listener
            .is_type_of(crate::mechanical_port::source::generated::animation::state_machine_listener_single_base::StateMachineListenerSingleBase::TYPE_KEY)
        {
            if let Some(value) = data_context_property(&context, &self.listener) {
                self.property_bindings
                    .push(RuntimeListenerViewModelPropertyBindingHandle::new(
                        self.occurrence.clone(),
                        value,
                        self.listener.clone(),
                    ));
            }
        } else {
            let inputs = self
                .listener
                .with_downcast::<StateMachineListener, _>(|listener| {
                    (0..listener.listener_input_type_count())
                        .filter_map(|index| listener.listener_input_type(index))
                        .filter(|input| {
                            input
                                .is_type_of(crate::mechanical_port::source::generated::animation::listener_types::listener_input_type_viewmodel_base::ListenerInputTypeViewModelBase::TYPE_KEY)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for input in inputs {
                if let Some(value) = data_context_property(&context, &input) {
                    self.property_bindings.push(
                        RuntimeListenerViewModelPropertyBindingHandle::new(
                            self.occurrence.clone(),
                            value,
                            input,
                        ),
                    );
                }
            }
        }
        let pending: Vec<CoreHandle> = self
            .property_bindings
            .iter()
            .filter_map(|binding| {
                binding.with_binding(|binding| binding.view_model_instance_value.clone())
            })
            .collect();
        for value in pending {
            self.report_if_pending(&value);
        }
    }

    fn report_if_pending(&mut self, value: &CoreHandle) {
        if value.is_type_of(crate::source::generated::viewmodel::viewmodel_instance_trigger_base::ViewModelInstanceTriggerBase::TYPE_KEY) && value.with(|v| v.as_view_model_instance_value().is_some_and(|v| v.change_sequence() > self.listener_baseline.get())).unwrap_or(false) { self.report_to_state_machine(); }
    }

    fn report_to_state_machine(&mut self) {
        self.machine.wake_row();
        self.reported_listener_view_models
            .borrow_mut()
            .push(self.occurrence.clone());
    }
}

#[derive(Clone)]
pub struct RuntimeStateMachineInstanceHandle(
    Rc<RefCell<StateMachineInstance>>,
    DataBindContainer,
    RuntimeArtboardInstanceWeakHandle,
    Rc<RefCell<Sidecar<SMIInputExtras>>>,
    Rc<Cell<bool>>,
    Rc<LayerSettling>,
    Weak<NestedEventListenerLinks>,
);

#[derive(Clone, Default)]
pub struct RuntimeStateMachineInstanceWeakHandle(
    Weak<RefCell<StateMachineInstance>>,
    crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainerWeak,
    RuntimeArtboardInstanceWeakHandle,
    Weak<RefCell<Sidecar<SMIInputExtras>>>,
    Weak<Cell<bool>>,
    Weak<LayerSettling>,
    Weak<NestedEventListenerLinks>,
);

impl RuntimeStateMachineInstanceHandle {
    /// Dispatch synchronously after releasing the instance borrow: listener
    /// actions can re-enter this same machine or move focus.
    pub fn key_input(
        &self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        let manager = self.with_instance(StateMachineInstance::focus_manager);
        manager.is_some_and(|manager| {
            manager.key_input_dispatch(key, modifiers, is_pressed, is_repeat)
        })
    }

    pub fn text_input(&self, text: &str) -> bool {
        let manager = self.with_instance(StateMachineInstance::focus_manager);
        manager.is_some_and(|manager| manager.text_input_dispatch(text))
    }

    pub fn submit_gamepads_from_buffer(&self, data: &[u8]) -> bool {
        // Upstream validates the batch version before creating input state.
        if !GamepadBatchState::has_valid_header(data) {
            return false;
        }
        let (gamepads, focus_manager) = self.with_instance(|machine| {
            (
                machine.ensure_input_extras().embedder_gamepads.clone(),
                machine.focus_manager(),
            )
        });
        let mut dispatcher = StateMachineGamepadDispatcher {
            machine: self.clone(),
            focus_manager,
        };
        gamepads.submit(Some(data), &mut dispatcher)
    }

    pub fn broadcast_gamepad_to_scripted_drawables(
        &self,
        invocation: &ListenerInvocation,
        already_dispatched: Option<&CoreHandle>,
    ) -> HitResult {
        let mut hit_something = false;
        let mut hit_opaque = false;
        // Retain the actual hit occurrences without holding the SMI across
        // nested dispatch or callbacks into its listener actions.
        let hit_components = self.with_instance(|machine| machine.hit_components.clone());
        for component in hit_components {
            let result = component.process_gamepad_invocation(invocation, already_dispatched);
            hit_something |= result != HitResult::None;
            hit_opaque |= result == HitResult::HitOpaque;
        }
        let drawables = self.with_instance(|machine| {
            machine
                .input_extras()
                .map(|extras| extras.gamepad_scripted_drawables.clone())
                .unwrap_or_default()
        });
        for drawable in drawables {
            if Some(&drawable) == already_dispatched {
                continue;
            }
            let accepts = drawable
                .with(|drawable| {
                    let Some(drawable) = drawable.as_scripted_drawable() else {
                        return false;
                    };
                    match invocation.kind() {
                        ListenerInvocationKind::GamepadConnected => {
                            drawable.scripted.wants_gamepad_connect()
                        }
                        ListenerInvocationKind::GamepadEvent => {
                            drawable.scripted.wants_gamepad_event()
                        }
                        ListenerInvocationKind::GamepadDisconnected => {
                            drawable.scripted.wants_gamepad_disconnect()
                        }
                        _ => false,
                    }
                })
                .unwrap_or(false);
            if accepts {
                hit_something |= crate::mechanical_port::source::scripted::scripted_drawable::ScriptedDrawable::gamepad_dispatch_occurrence(&drawable, invocation);
            }
        }
        if !hit_something {
            HitResult::None
        } else if hit_opaque {
            HitResult::HitOpaque
        } else {
            HitResult::Hit
        }
    }

    pub fn fire_semantic_action(&self, node_id: u32, action_type: u8) {
        let Some(manager) = self.with_instance(|machine| machine.semantic_manager()) else {
            return;
        };
        let semantic_data = manager
            .with_semantic_manager(|manager| {
                let node = manager.node_by_id(node_id);
                node.filter(|node| manager.is_in_tree(Some(node)))
            })
            .and_then(|node| node.borrow().semantic_data.clone());
        let Some(semantic_data) = semantic_data else {
            return;
        };
        semantic_data.with_mut(|semantic_data| {
            let Some(semantic_data) = semantic_data.as_semantic_data_mut() else {
                return;
            };
            match SemanticActionType::from_raw(action_type as u32) {
                Some(SemanticActionType::Tap) => semantic_data.fire_semantic_tap(),
                Some(SemanticActionType::Increase) => semantic_data.fire_semantic_increase(),
                Some(SemanticActionType::Decrease) => semantic_data.fire_semantic_decrease(),
                None => {}
            }
        });
    }

    pub fn advance_and_apply(&self, seconds: f32) -> bool {
        let artboard = self.with_instance(|machine| {
            machine
                .artboard_instance
                .upgrade()
                .expect("live state machine artboard")
        });
        // The host entry point reaches advance_internal, which does not poll.
        // Deliver completions before script callbacks and without an arena borrow.
        Artboard::poll_async_work_handle(&artboard.core_handle());
        self.advance_and_apply_view_models(seconds, true)
            || artboard.with_artboard(|artboard| artboard.has_pending_async_work())
    }

    pub fn advance_and_apply_view_models(&self, seconds: f32, _advance_view_models: bool) -> bool {
        let root_flags = AdvanceFlags(
            AdvanceFlags::IS_ROOT.0
                | AdvanceFlags::ANIMATE.0
                | AdvanceFlags::ADVANCE_NESTED.0
                | AdvanceFlags::NEW_FRAME.0,
        );
        let loop_flags = AdvanceFlags(
            AdvanceFlags::IS_ROOT.0 | AdvanceFlags::ANIMATE.0 | AdvanceFlags::ADVANCE_NESTED.0,
        );
        let artboard = self.with_instance(|machine| {
            machine
                .artboard_instance
                .upgrade()
                .expect("live state machine artboard")
        });
        let mut keep_going =
            self.with_instance_mut(|machine| machine.advance(seconds, true)) || seconds == 0.0;
        // Artboard advances and updates also create machines in this frame.
        let _change_window =
            self.with_instance(|machine| AdvancingChangeWindow::new(machine.bindables.get()));
        let manager = self.with_instance(StateMachineInstance::focus_manager);
        if let Some(manager) = manager {
            manager.with_focus_manager_mut(FocusManager::drop_focus_if_focus_target_hidden);
        }
        // A nested machine may synchronously notify this machine during each
        // artboard phase. Retain the actual owners, not their RefMut guards.
        if artboard.advance_internal(seconds, root_flags) {
            keep_going = true;
        }
        for _ in 0..5 {
            if artboard.update_pass(true) {
                keep_going = true;
            }
            let (manager, root) =
                self.with_instance(|machine| (machine.focus_manager(), machine.root_artboard()));
            if let Some(manager) = manager {
                manager.with_focus_manager_mut(|manager| {
                    manager.process_pending_focus_requests(root.clone());
                    manager.drop_focus_if_focus_target_hidden_for_root(root);
                });
            }
            if self.with_instance_mut(StateMachineInstance::try_change_state) {
                self.with_instance_mut(|machine| machine.advance(0.0, false));
                keep_going = true;
            }
            if artboard.advance_internal(0.0, loop_flags) {
                keep_going = true;
            }
            if artboard.with_artboard(|artboard| {
                !artboard.base.has_component_dirt() && !artboard.base.has_dirty_layout()
            }) {
                break;
            }
        }
        let (manager, root) =
            self.with_instance(|machine| (machine.focus_manager(), machine.root_artboard()));
        if let Some(manager) = manager {
            manager.with_focus_manager_mut(|manager| manager.finish_pending_focus_requests(root));
        }
        keep_going || self.with_instance(StateMachineInstance::has_pending_reports)
    }

    pub fn set_number(&self, name: &str, value: f32) {
        self.set_number_named(name, value);
    }

    pub fn set_bool(&self, name: &str, value: bool) {
        self.set_bool_named(name, value);
    }

    /// Set the number input named `name`, as `SMINumber::value` does: a new
    /// value marks the machine as needing an advance and wakes a quiet list
    /// row it plays. Whether the value changed; None when the machine has no
    /// number input of that name.
    pub fn set_number_named(&self, name: &str, value: f32) -> Option<bool> {
        let notification = self.with_instance_mut(|instance| {
            instance
                .get_number_mut(name)
                .map(|input| input.set_value_capture_notification(value))
        })?;
        let changed = notification.is_some();
        if let Some(notification) = notification {
            notification.notify();
        }
        Some(changed)
    }

    /// As [`Self::set_number_named`], for the bool input named `name`.
    pub fn set_bool_named(&self, name: &str, value: bool) -> Option<bool> {
        let notification = self.with_instance_mut(|instance| {
            instance
                .get_bool_mut(name)
                .map(|input| input.set_value_capture_notification(value))
        })?;
        let changed = notification.is_some();
        if let Some(notification) = notification {
            notification.notify();
        }
        Some(changed)
    }

    /// As [`Self::set_bool_named`], for the bool input at `index`. None when
    /// the input there is not a bool.
    pub(crate) fn set_bool_at(&self, index: u32, value: bool) -> Option<bool> {
        let notification = self.with_instance_mut(|instance| {
            instance
                .bool_input_mut(index)
                .map(|input| input.set_value_capture_notification(value))
        })?;
        let changed = notification.is_some();
        if let Some(notification) = notification {
            notification.notify();
        }
        Some(changed)
    }

    /// As [`Self::set_number_named`], for the number input at `index`. None
    /// when the input there is not a number.
    pub(crate) fn set_number_at(&self, index: u32, value: f32) -> Option<bool> {
        let notification = self.with_instance_mut(|instance| {
            instance
                .number_input_mut(index)
                .map(|input| input.set_value_capture_notification(value))
        })?;
        let changed = notification.is_some();
        if let Some(notification) = notification {
            notification.notify();
        }
        Some(changed)
    }

    /// Fire the trigger input at `index`. None when the input there is not a
    /// trigger.
    pub(crate) fn fire_at(&self, index: u32) -> Option<()> {
        self.with_instance_mut(|instance| instance.trigger_input_mut(index).map(SMITrigger::fire))
    }

    /// Nuxie: an animator's step in its instance's advance (UNIV-7604): the
    /// machine's advance, then the state changes it settles into, as a host's
    /// `advance_and_apply` takes them, each followed by an advance of no time.
    /// Its target table comes from the command layer (`artboard_motions`), so
    /// `StateMachineInstance` keeps no field for it. Whether it wants another
    /// frame. A machine already advancing (a step that reached its instance's
    /// advance again) is left as it is.
    pub(crate) fn advance_animator(
        &self,
        seconds: f32,
        new_frame: bool,
        targets: &Rc<MotionTargets>,
    ) -> bool {
        let Ok(mut machine) = self.0.try_borrow_mut() else {
            return false;
        };
        let mut keep_going = machine.advance_on(seconds, new_frame, targets);
        for _ in 0..Self::ANIMATOR_STATE_CHANGES {
            if !machine.try_change_state_on(targets) {
                break;
            }
            machine.advance_on(0.0, false, targets);
            keep_going = true;
        }
        keep_going
    }

    /// The state changes an animator takes after its advance in one frame: as
    /// many as `advance_and_apply_view_models` takes.
    const ANIMATOR_STATE_CHANGES: usize = 5;

    /// Our layer (UNIV-8289): whether any layer of this animator still has
    /// remaining motion when positive time arrives (distinguishing genuinely
    /// idle states like `EntryState` from an unfinished one-shot animation
    /// whose `advance(0.0)` reported `false`).
    pub(crate) fn animator_has_remaining_motion(&self) -> bool {
        let Ok(machine) = self.0.try_borrow() else {
            return true;
        };
        machine.needs_advance.get()
            || machine
                .layers
                .iter()
                .any(|layer| layer.with_layer(StateMachineLayerInstance::has_remaining_motion))
    }

    /// Nuxie: drain events reported by an animator during `advance_animator`
    /// (`StateMachineFireEvent` and keyed `KeyFrameCallback`s on `Event`).
    pub(crate) fn take_animator_reported_events(&self) -> Vec<EventReport> {
        let Ok(mut machine) = self.0.try_borrow_mut() else {
            return Vec::new();
        };
        machine
            .reporting
            .get_mut()
            .map(|reporting| std::mem::take(&mut reporting.reported_events))
            .unwrap_or_default()
    }

    /// Nuxie: slot `slot` of an animator's targets was bound (a `Bind`).
    /// Upstream has no bind, so there is no hook of its to match. The one
    /// place that rebuilds what an animator built from its targets: a reset
    /// reads each slot's value when written and skips a slot with no
    /// object, so each layer's transition reset and each state's own (a
    /// one-dimensional blend's) is written again with `slot` read now; its
    /// animations resolve their targets at each apply and keep nothing.
    /// Then a settled layer applies again.
    pub(crate) fn targets_changed(&self, targets: &MotionTargets, slot: u32) {
        self.with_instance(|machine| {
            for layer in &machine.layers {
                layer.with_layer_mut(|layer| layer.targets_changed(targets, slot));
            }
            machine.settling.unsettle();
        });
    }

    /// Each layer's current state and the state it transitions from, by
    /// position among its layer's states.
    #[cfg(test)]
    pub(crate) fn current_states(&self) -> Vec<(Option<usize>, Option<usize>)> {
        self.with_instance(|machine| {
            machine
                .layers
                .iter()
                .map(|layer| {
                    layer.with_layer(|layer| {
                        let position = |state: Option<&RuntimeStateInstanceHandle>| {
                            let state = state?.definition();
                            layer
                                .layer
                                .as_ref()?
                                .with_downcast::<StateMachineLayer, _>(|definition| {
                                    definition.states().iter().position(|each| *each == state)
                                })?
                        };
                        (
                            position(layer.current_state.as_ref()),
                            position(layer.state_from.as_ref()),
                        )
                    })
                })
                .collect()
        })
    }

    pub(crate) fn borrow_instance_mut(&self) -> std::cell::RefMut<'_, StateMachineInstance> {
        self.0.borrow_mut()
    }

    fn new(instance: StateMachineInstance) -> Self {
        let container = instance.data_bind_container.clone();
        let artboard = instance.artboard_instance.clone();
        let input_extras = instance.input_extras.clone();
        let needs_advance = instance.needs_advance.clone();
        let settling = instance.settling.clone();
        let nested_event_links = instance.nested_event_listener.downgrade();
        Self(
            Rc::new(RefCell::new(instance)),
            container,
            artboard,
            input_extras,
            needs_advance,
            settling,
            nested_event_links,
        )
    }

    pub(crate) fn weak_instance(&self) -> Weak<RefCell<StateMachineInstance>> {
        Rc::downgrade(&self.0)
    }

    #[cfg(test)]
    pub(crate) fn instance_weak_count(&self) -> usize {
        Rc::weak_count(&self.0)
    }

    #[cfg(test)]
    pub(crate) fn settling_weak_count(&self) -> usize {
        Rc::weak_count(&self.5)
    }

    pub fn downgrade(&self) -> RuntimeStateMachineInstanceWeakHandle {
        RuntimeStateMachineInstanceWeakHandle(
            Rc::downgrade(&self.0),
            self.1.downgrade(),
            self.2.clone(),
            Rc::downgrade(&self.3),
            Rc::downgrade(&self.4),
            Rc::downgrade(&self.5),
            self.6.clone(),
        )
    }

    pub fn with_instance<R>(&self, f: impl FnOnce(&StateMachineInstance) -> R) -> R {
        f(&self.0.borrow())
    }

    pub fn with_instance_mut<R>(&self, f: impl FnOnce(&mut StateMachineInstance) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

impl RuntimeStateMachineInstanceWeakHandle {
    pub(crate) fn weak_instance(&self) -> Weak<RefCell<StateMachineInstance>> {
        self.0.clone()
    }
    pub(crate) fn nested_event_listener_links(&self) -> Option<Rc<NestedEventListenerLinks>> {
        self.6.upgrade()
    }
    pub(crate) fn wake_row(&self) {
        if let Some(settling) = self.5.upgrade() {
            settling.wake_row();
        }
    }
    pub(crate) fn data_bind_dirtied(&self) {
        if let Some(settling) = self.5.upgrade() {
            settling.binds_pending.set(true);
            settling.unsettle();
        }
    }
    pub(crate) fn data_binds_processing_started(&self) {
        if let Some(settling) = self.5.upgrade() {
            settling.binds_pending.set(false);
        }
    }
    pub(crate) fn data_context_changed(&self) {
        if let Some(settling) = self.5.upgrade() {
            settling.unsettle();
        }
    }
    pub fn upgrade(&self) -> Option<RuntimeStateMachineInstanceHandle> {
        self.0.upgrade().map(|instance| {
            RuntimeStateMachineInstanceHandle(
                instance,
                self.1
                    .upgrade()
                    .expect("live machine owns its binding container"),
                self.2.clone(),
                self.3
                    .upgrade()
                    .expect("live machine owns its input-extras cell"),
                self.4
                    .upgrade()
                    .expect("live machine owns its advance flag"),
                self.5
                    .upgrade()
                    .expect("live machine owns its settling state"),
                self.6.clone(),
            )
        })
    }

    pub(crate) fn data_bind_container(&self) -> Option<DataBindContainer> {
        if self.0.strong_count() == 0 {
            None
        } else {
            self.1.upgrade()
        }
    }

    pub(crate) fn relink_data_context(&self) {
        self.data_context_changed();
        // Pinned StateMachineInstance::relinkDataContext only forwards to its
        // constructor-bound Artboard. Retain the live machine, but do not
        // borrow it: a listener can replace a view model during pointerUp.
        let Some(machine) = self.upgrade() else {
            return;
        };
        if let Some(artboard) = machine.2.upgrade() {
            artboard.relink_data_context();
        }
    }

    pub(crate) fn main_view_model_instance_changed(&self) {
        self.data_context_changed();
        let Some(machine) = self.upgrade() else {
            return;
        };
        if let Some(artboard) = machine.2.upgrade() {
            Artboard::main_view_model_instance_changed_handle(&artboard.core_handle());
        }
    }

    pub(crate) fn drop_instance_value_binds_targeting(&self, target: &CoreHandle) {
        let Some(machine) = self.upgrade() else {
            return;
        };
        machine.1.drop_instance_value_binds_targeting(target);
        if let Some(artboard) = machine.2.upgrade() {
            if let Some(container) = artboard.core_handle().data_bind_container() {
                container.drop_instance_value_binds_targeting(target);
            }
        }
    }

    pub(crate) fn data_context_handle(&self) -> Option<RuntimeDataContextHandle> {
        let machine = self.upgrade()?;
        // The retained container exposes the single owning context without
        // reborrowing a machine that may be active in a pointer callback.
        machine.1.data_bind_context()
    }

    /// Our layer (UNIV-7709): wake the machine after a screen reader tapped a
    /// pressable element (`PressSemanticListener::on_semantic_tap`), without
    /// borrowing the machine or touching `input_extras`.
    pub(crate) fn wake_for_semantic_press(&self) {
        let Some(machine) = self.upgrade() else {
            return;
        };
        machine.4.set(true);
        machine.5.wake_row();
    }

    pub(crate) fn queue_focus_event(&self, group: RuntimeFocusListenerGroupHandle, is_focus: bool) {
        let Some(machine) = self.upgrade() else {
            return;
        };
        // Focus callbacks can run inside setFocus or gamepad input while the
        // machine is borrowed. These are its actual queue and advance flag,
        // so upstream's synchronous enqueue needs no second machine borrow.
        machine
            .3
            .borrow_mut()
            .ensure_allocated()
            .queued_focus_events
            .push(QueuedFocusEvent { group, is_focus });
        machine.4.set(true);
        machine.5.wake_row();
    }

    pub fn with_instance<R>(&self, f: impl FnOnce(&StateMachineInstance) -> R) -> Option<R> {
        self.upgrade().map(|instance| instance.with_instance(f))
    }

    pub fn with_instance_mut<R>(
        &self,
        f: impl FnOnce(&mut StateMachineInstance) -> R,
    ) -> Option<R> {
        self.upgrade().map(|instance| instance.with_instance_mut(f))
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

pub struct StateMachineInstance {
    occurrence: RuntimeStateMachineInstanceWeakHandle,
    machine: CoreHandle,
    artboard_instance: RuntimeArtboardInstanceWeakHandle,
    needs_advance: Rc<Cell<bool>>,
    settling: Rc<LayerSettling>,
    input_instances: Vec<Option<InputInstance>>,
    layers: Vec<RuntimeStateMachineLayerInstanceHandle>,
    advance_change_serial: u32,
    hit_components: Vec<Rc<dyn HitComponent>>,
    // Retain the same hit occurrence across a gesture, including re-sorting.
    // Re-picking on each event would hand a flick's tail to an outer view.
    scroll_latch: Option<Rc<dyn HitComponent>>,
    pointer_scroll_clock: bool,
    host_space_pointers: bool,
    /// Each pointer's drag owner in CSS content (docs/CSS_LAYOUT.md, 4.5).
    css_drag_owners: Vec<(i32, usize)>,
    /// The CSS boxes whose own hit hears the pointer move, enter or leave,
    /// which a hit inside them keeps hovered (docs/CSS_LAYOUT.md, 4.5).
    css_hover_boxes: Vec<CoreHandle>,
    /// Whether any hit here is CSS content, whose drag rules apply.
    css_hits: bool,
    /// The pointers whose press gesture a handler here took.
    drag_holders: Vec<i32>,
    /// The pointers a CSS scroll here, or in a machine this one hosts, took
    /// since the host last read them: each press stopped being a tap
    /// (docs/CSS_LAYOUT.md, 4.5). Each pointer is held once.
    scroll_taken: Vec<i32>,
    /// The presses a CSS scroll here has already taken, until each ends:
    /// a press is reported once, however often its drag starts again (a
    /// second finger on the same scroll restarts it).
    scroll_taken_presses: Vec<i32>,
    listener_groups: Vec<RuntimeListenerGroupHandle>,
    host_dispatching: Rc<Cell<bool>>,
    capture_run_by_host: bool,
    in_pointer_miss: bool,
    /// The target of the listener whose actions are running, so an event
    /// they report says which object heard the input.
    performing_listener_target: Option<u32>,
    disabled_pointer_ids: Vec<i32>,
    parent_state_machine_instance: RuntimeStateMachineInstanceWeakHandle,
    parent_nested_artboard: Option<CoreHandle>,
    pub(crate) data_bind_container: DataBindContainer,
    draw_order_change_counter: u8,
    /// Our layer (UNIV-8074, UNIV-8082): true once a command batch has reached
    /// this machine (`TreeSources` lives on `Artboard::command_tree`); false
    /// for every Rive-made file with no command batch. Fits in struct padding.
    follows_tree: bool,
    /// Our layer (UNIV-8082): set when a batch re-derives hits against an
    /// unsorted draw order so the next advance sorts them even if the counter
    /// wrapped. Fits in struct padding.
    hit_sort_owed: bool,
    /// Our layer (UNIV-7604): true once the innermost pressable hit during a
    /// `Down` event has claimed the pressed look, so outer pressables that
    /// still receive the bubbled tap do not also show their pressed look.
    /// Fits in struct padding.
    press_look_claimed: bool,
    reporting: Sidecar<SMIReporting>,
    bindables: Sidecar<SMIBindables>,
    // Shared cell preserves synchronous focus enqueue while the SMI is borrowed.
    // Only the cell is eager; its cluster stays absent until an input feature writes.
    // Never retain a cell guard across callbacks. Drop explicitly before managers.
    input_extras: Rc<RefCell<Sidecar<SMIInputExtras>>>,
    scripting: Sidecar<SMIScripting>,
    // Nuxie: transfer host event references with live playback.
    nested_event_listener: NestedEventListener,
    nested_event_notifier: NestedEventNotifier,
    #[cfg(feature = "tools")]
    input_changed_callback:
        crate::mechanical_port::source::animation::state_machine_input_instance::InputChangedCallbackSlot,
}

/// Our layer (UNIV-7709): a state machine instance is made in two parts.
/// Its once part comes from its definition and lives as long as it does: its
/// inputs, layers and data binds, its view model watchers, a listener group
/// for each pointer listener (which holds the gesture of each pointer it
/// tracks), its nested event links and its script instances. Its tree part
/// is derived from the artboard's tree (`derive_tree_part`): the hit
/// components, the focus, keyboard, semantic and gamepad groups, the groups
/// the tree's components provide, the text inputs' groups and the capture
/// hits. A batch that edits the tree has it derived again
/// (`rederive_tree_part`), and what the tree part made that holds state is
/// kept by its source.
#[derive(Default)]
pub(crate) struct TreeSources {
    /// Each pointer listener's group, in listener order.
    pointer_listeners: Vec<PointerListener>,
    /// The text styles a host served (`serve_text_style_weak`), in order.
    pub(crate) served: Vec<(CoreHandle, TextStyleReferenceWeak)>,
    /// Kept by source: what each component that provides listeners
    /// provided, in table order.
    provided: Vec<ProvidedSource>,
    /// Kept by source: each nested artboard's and component list's hit,
    /// which holds the pointers it turned off in its host.
    hosted: Vec<(CoreHandle, Rc<dyn HitComponent>)>,
    /// Kept by source: each text input's group, which holds its gesture.
    text_inputs: Vec<(CoreHandle, RuntimeListenerGroupHandle)>,
    /// Pointer claims taken out before a batch changed the tree
    /// (`before_batch_changes`), waiting to return fitted in
    /// `fit_held_pointers`.
    pending_batch_claims: Vec<PointerClaim>,
    /// Kept by source: each pressable element's press group, which holds
    /// its gesture (animation/press_group.rs).
    presses: Vec<(CoreHandle, RuntimeListenerGroupHandle)>,
    /// What the pressable elements took since the host last read it
    /// (`take_presses`), in the order they took it.
    pub(crate) press_reports: Vec<(u64, PressReport)>,
    /// The pressable elements' registrations on their semantic data, made
    /// with the tree part.
    press_semantics: Vec<PressSemantic>,
    /// The pressable elements a screen reader tapped, queued without
    /// borrowing the machine and reported when `take_presses` runs.
    pub(crate) queued_semantic_presses: Rc<RefCell<Vec<CoreHandle>>>,
}

/// The groups and hits a component provides: a scroll's drag groups, each
/// with its targets, or a scripted drawable's hit. Kept whole by the
/// component, as a scroll makes a listener of its own for each group.
struct ProvidedSource {
    provider: CoreHandle,
    groups: Vec<(RuntimeListenerGroupHandle, Vec<ProvidedTarget>)>,
    hits: Vec<Rc<dyn HitComponent>>,
    /// What the provider listened to when these were made
    /// (`ListenerGroupProvider::listening`).
    listening: u32,
}

impl ProvidedSource {
    /// What its groups target, each with whether it is opaque, in the
    /// shape `ListenerGroupProvider::targets` answers.
    fn targets(&self) -> Vec<(RuntimeDrawableOccurrence, bool)> {
        self.groups
            .iter()
            .flat_map(|(_, targets)| targets)
            .map(|target| (target.component.clone(), target.opaque))
            .collect()
    }
}

#[derive(Clone)]
struct ProvidedTarget {
    component: RuntimeDrawableOccurrence,
    layout: bool,
    opaque: bool,
}

/// The tree part a batch left behind, which the tree part derived again
/// takes what it keeps from (`rederive_tree_part`).
#[derive(Default)]
struct PreviousTreePart {
    focus: Vec<RuntimeFocusListenerGroupHandle>,
    keyboard: Vec<RuntimeKeyboardListenerGroupHandle>,
    semantic: Vec<RuntimeSemanticListenerGroupHandle>,
    gamepad: Vec<RuntimeGamepadListenerGroupHandle>,
    provided: Vec<ProvidedSource>,
    hosted: Vec<(CoreHandle, Rc<dyn HitComponent>)>,
    text_inputs: Vec<(CoreHandle, RuntimeListenerGroupHandle)>,
    presses: Vec<(CoreHandle, RuntimeListenerGroupHandle)>,
    /// The pressable elements' registrations on their semantic data, never
    /// kept: each derive makes its own, and these go with the old part.
    press_semantics: Vec<PressSemantic>,
}

/// Takes the first item of `items` that `matches`.
fn take_kept<T>(items: &mut Vec<T>, matches: impl Fn(&T) -> bool) -> Option<T> {
    let at = items.iter().position(matches)?;
    Some(items.remove(at))
}

#[derive(Clone)]
struct PointerListener {
    listener: CoreHandle,
    group: RuntimeListenerGroupHandle,
    /// The listener captures: its group is one of `capture_groups` and its
    /// hits are capture hits.
    capture: bool,
}

struct StateMachineGamepadDispatcher {
    machine: RuntimeStateMachineInstanceHandle,
    focus_manager: Option<RuntimeFocusManagerHandle>,
}

impl GamepadDispatcher for StateMachineGamepadDispatcher {
    fn dispatch(&mut self, invocation: GamepadInvocation) {
        let invocation = match invocation {
            GamepadInvocation::Connected(snapshot) => ListenerInvocation::gamepad_connected(&snapshot),
            GamepadInvocation::Disconnected(id) => ListenerInvocation::gamepad_disconnected(id),
            GamepadInvocation::Event(event) => ListenerInvocation::gamepad_event(
                crate::mechanical_port::source::animation::listener_invocation::GamepadEventInvocation {
                    full_state: event.full_state,
                    change: event.change,
                    standard_button: event.standard_button,
                    standard_axis: event.standard_axis,
                }),
        };
        let mut dispatched = None;
        if let Some(manager) = &self.focus_manager {
            manager.gamepad_dispatch(&invocation, Some(&mut dispatched));
        }
        self.machine
            .broadcast_gamepad_to_scripted_drawables(&invocation, dispatched.as_ref());
    }
}

impl StateMachineInstance {
    fn ensure_reporting(&mut self) -> &mut SMIReporting {
        self.reporting.ensure_allocated()
    }

    fn ensure_bindables(&mut self) -> &mut SMIBindables {
        if self.bindables.get().is_none() {
            self.bindables.ensure_allocated();
            // Older changes are not pending beyond the frame this instance
            // was made in; forget_view_model_changes inherits that frame.
            self.forget_view_model_changes();
        }
        self.bindables.get_mut().expect("allocated bindables")
    }

    fn input_extras(&self) -> Option<std::cell::Ref<'_, SMIInputExtras>> {
        std::cell::Ref::filter_map(self.input_extras.borrow(), Sidecar::get).ok()
    }

    fn ensure_input_extras(&self) -> std::cell::RefMut<'_, SMIInputExtras> {
        std::cell::RefMut::map(self.input_extras.borrow_mut(), Sidecar::ensure_allocated)
    }

    fn ensure_scripting(&mut self) -> &mut SMIScripting {
        self.scripting.ensure_allocated()
    }

    fn has_pending_reports(&self) -> bool {
        self.reporting.get().is_some_and(|reporting| {
            !reporting.reported_events.is_empty()
                || !reporting.reported_listener_view_models.borrow().is_empty()
        })
    }

    pub fn new(
        machine: CoreHandle,
        artboard_instance: RuntimeArtboardInstanceWeakHandle,
    ) -> RuntimeStateMachineInstanceHandle {
        let row = artboard_instance
            .upgrade()
            .and_then(|artboard| artboard.core_handle().artboard_dirty_handle());
        let settling = Rc::new(LayerSettling {
            row: row.clone(),
            ..LayerSettling::default()
        });
        let instance = Self {
            occurrence: RuntimeStateMachineInstanceWeakHandle::default(),
            machine,
            artboard_instance: artboard_instance.clone(),
            needs_advance: Rc::new(Cell::new(false)),
            settling,
            input_instances: Vec::new(),
            layers: Vec::new(),
            advance_change_serial: 0,
            hit_components: Vec::new(),
            scroll_latch: None,
            pointer_scroll_clock: false,
            host_space_pointers: false,
            css_drag_owners: Vec::new(),
            css_hover_boxes: Vec::new(),
            css_hits: false,
            drag_holders: Vec::new(),
            scroll_taken: Vec::new(),
            scroll_taken_presses: Vec::new(),
            listener_groups: Vec::new(),
            host_dispatching: Rc::new(Cell::new(false)),
            capture_run_by_host: false,
            in_pointer_miss: false,
            performing_listener_target: None,
            disabled_pointer_ids: Vec::new(),
            parent_state_machine_instance: RuntimeStateMachineInstanceWeakHandle::default(),
            parent_nested_artboard: None,
            data_bind_container: DataBindContainer::default(),
            draw_order_change_counter: 0,
            follows_tree: false,
            hit_sort_owed: false,
            press_look_claimed: false,
            reporting: Sidecar::default(),
            bindables: Sidecar::default(),
            input_extras: Rc::new(RefCell::new(Sidecar::default())),
            scripting: Sidecar::default(),
            nested_event_listener: NestedEventListener::default(),
            nested_event_notifier: NestedEventNotifier::default(),
            #[cfg(feature = "tools")]
            input_changed_callback: Default::default(),
        };
        let handle = RuntimeStateMachineInstanceHandle::new(instance);
        // Our layer (UNIV-7604, UNIV-8096): register this machine on the
        // artboard's own bound-machine list so every batch applied to the
        // artboard reaches every live machine bound to it.
        if let Some(row) = row {
            row.bind_state_machine(handle.weak_instance());
        }
        handle.with_instance_mut(|instance| {
            instance.occurrence = handle.downgrade();
            instance
                .data_bind_container
                .set_state_machine_owner(handle.downgrade());
            let mut input_notifier = InputInstanceNotifier::new(Rc::clone(&instance.needs_advance));
            input_notifier.set_wake_machine(handle.downgrade());
            #[cfg(feature = "tools")]
            input_notifier.set_machine(handle.downgrade(), instance.input_changed_callback.clone());

            let input_count = instance
                .machine
                .with_downcast::<StateMachine, _>(StateMachine::input_count)
                .unwrap_or(0);
            instance.input_instances.resize_with(input_count, || None);
            for index in 0..input_count {
                let Some(input) = instance
                    .machine
                    .with_downcast::<StateMachine, _>(|machine| machine.input(index))
                    .flatten()
                else {
                    continue;
                };
                instance.input_instances[index] =
                    InputInstance::from_definition(&input, input_notifier.clone());
                #[cfg(feature = "tools")]
                if let Some(input_instance) = instance.input_instances[index].as_mut() {
                    input_instance.base_mut().set_index(index as u64);
                }
            }

            // Upstream seeds once per machine, even when there are no layers.
            let deterministic = DETERMINISTIC_MODE.load(Ordering::Relaxed);
            RandomProvider::seed(RandomProvider::layer_seed(deterministic));
            instance.push_layers();

            if instance
                .machine
                .with_downcast::<StateMachine, _>(StateMachine::reads_component_triggers)
                .unwrap_or(false)
            {
                instance.ensure_bindables();
            }
            instance.initialize_data_binds();
            let has_exits = instance.artboard_has_exits();
            let mut hit_lookup = HashMap::new();
            instance.initialize_listeners_direct(&mut hit_lookup, has_exits);
            instance.initialize_component_provided_listeners(&mut hit_lookup, has_exits);
            instance.initialize_nested_hit_components(has_exits);
            instance.initialize_text_style_runs(has_exits);
            instance.initialize_text_inputs(has_exits);
            instance.initialize_scripted_objects_direct(has_exits);
            instance.initialize_presses(&mut hit_lookup, has_exits);
            instance.sort_hit_components();
            if instance
                .input_extras()
                .is_some_and(|extras| !extras.capture_hits.is_empty())
            {
                LIVE_CAPTURE_MACHINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Self::capture_topology_changed();
            }
        });
        handle
    }

    /// Nuxie: an animator, a machine made by command and played by
    /// `artboard_motions` (UNIV-7604). Its keyed objects name `targets` by
    /// slot; the command layer owns `targets` and passes it to `new_animator`,
    /// `advance_animator` and `targets_changed`. It has its inputs and layers
    /// and nothing else: no listeners, no hit tests, no data binds and no
    /// scripts. It derives no tree part and does not bind itself to the
    /// artboard instance, so a batch has nothing of it to follow
    /// (`follow_batch`).
    pub(crate) fn new_animator(
        machine: CoreHandle,
        artboard_instance: RuntimeArtboardInstanceWeakHandle,
        targets: &Rc<MotionTargets>,
    ) -> RuntimeStateMachineInstanceHandle {
        let settling = Rc::new(LayerSettling {
            row: artboard_instance
                .upgrade()
                .and_then(|artboard| artboard.core_handle().artboard_dirty_handle()),
            ..LayerSettling::default()
        });
        let instance = Self {
            occurrence: RuntimeStateMachineInstanceWeakHandle::default(),
            machine,
            artboard_instance: artboard_instance.clone(),
            needs_advance: Rc::new(Cell::new(false)),
            settling,
            input_instances: Vec::new(),
            layers: Vec::new(),
            advance_change_serial: 0,
            hit_components: Vec::new(),
            scroll_latch: None,
            pointer_scroll_clock: false,
            host_space_pointers: false,
            css_drag_owners: Vec::new(),
            css_hover_boxes: Vec::new(),
            css_hits: false,
            drag_holders: Vec::new(),
            scroll_taken: Vec::new(),
            scroll_taken_presses: Vec::new(),
            listener_groups: Vec::new(),
            host_dispatching: Rc::new(Cell::new(false)),
            capture_run_by_host: false,
            in_pointer_miss: false,
            performing_listener_target: None,
            disabled_pointer_ids: Vec::new(),
            parent_state_machine_instance: RuntimeStateMachineInstanceWeakHandle::default(),
            parent_nested_artboard: None,
            data_bind_container: DataBindContainer::default(),
            draw_order_change_counter: 0,
            follows_tree: false,
            hit_sort_owed: false,
            press_look_claimed: false,
            reporting: Sidecar::default(),
            bindables: Sidecar::default(),
            input_extras: Rc::new(RefCell::new(Sidecar::default())),
            scripting: Sidecar::default(),
            nested_event_listener: NestedEventListener::default(),
            nested_event_notifier: NestedEventNotifier::default(),
            #[cfg(feature = "tools")]
            input_changed_callback: Default::default(),
        };
        let handle = RuntimeStateMachineInstanceHandle::new(instance);
        handle.with_instance_mut(|instance| {
            instance.occurrence = handle.downgrade();
            instance
                .data_bind_container
                .set_state_machine_owner(handle.downgrade());
            let mut input_notifier = InputInstanceNotifier::new(Rc::clone(&instance.needs_advance));
            input_notifier.set_wake_machine(handle.downgrade());
            #[cfg(feature = "tools")]
            input_notifier.set_machine(handle.downgrade(), instance.input_changed_callback.clone());

            let input_count = instance
                .machine
                .with_downcast::<StateMachine, _>(StateMachine::input_count)
                .unwrap_or(0);
            instance.input_instances.resize_with(input_count, || None);
            for index in 0..input_count {
                let Some(input) = instance
                    .machine
                    .with_downcast::<StateMachine, _>(|machine| machine.input(index))
                    .flatten()
                else {
                    continue;
                };
                instance.input_instances[index] =
                    InputInstance::from_definition(&input, input_notifier.clone());
                #[cfg(feature = "tools")]
                if let Some(input_instance) = instance.input_instances[index].as_mut() {
                    input_instance.base_mut().set_index(index as u64);
                }
            }

            // Upstream seeds once per machine, even when there are no layers.
            let deterministic = DETERMINISTIC_MODE.load(Ordering::Relaxed);
            RandomProvider::seed(RandomProvider::layer_seed(deterministic));
            instance.push_layers_on(targets);
        });
        handle
    }

    /// Nuxie: `push_layers` for an animator, entering each layer on `targets`.
    fn push_layers_on(&mut self, targets: &Rc<MotionTargets>) {
        let layer_count = self
            .machine
            .with_downcast::<StateMachine, _>(StateMachine::layer_count)
            .unwrap_or(0);
        debug_assert!(layer_count <= u16::MAX as usize);
        let layer_count = layer_count.min(u16::MAX as usize);
        for index in 0..layer_count {
            let Some(layer) = self
                .machine
                .with_downcast::<StateMachine, _>(|machine| machine.layer(index))
                .flatten()
            else {
                continue;
            };
            let layer_instance =
                RuntimeStateMachineLayerInstanceHandle::new(StateMachineLayerInstance::default());
            layer_instance.with_layer_mut(|layer_instance| {
                layer_instance.init_on(self, layer, targets);
                self.settling
                    .layers
                    .borrow_mut()
                    .push(layer_instance.settled.clone());
            });
            self.layers.push(layer_instance);
        }
    }

    /// Nuxie: `advance` for an animator, resolving targets through `targets`.
    fn advance_on(&mut self, seconds: f32, new_frame: bool, targets: &Rc<MotionTargets>) -> bool {
        if new_frame {
            self.needs_advance.set(false);
        }
        let pose_since = self.advance_change_serial;
        self.advance_change_serial = match &self.settling.row {
            Some(dirty) => dirty.change_serial(),
            None => self
                .artboard_instance
                .with_artboard(|artboard| artboard.change_serial())
                .expect("a state machine retains its ArtboardInstance"),
        };
        let layer_count = self.layers.len();
        for index in 0..layer_count {
            let layer = self.layers[index].clone();
            if layer.with_layer_mut(|layer| {
                layer.advance_on(self, targets, seconds, new_frame, pose_since)
            }) {
                self.needs_advance.set(true);
            }
        }
        for input in self.input_instances.iter_mut().flatten() {
            input.advanced();
        }
        self.needs_advance.get()
    }

    /// Nuxie: `try_change_state` for an animator, resolving targets through
    /// `targets`.
    fn try_change_state_on(&mut self, targets: &Rc<MotionTargets>) -> bool {
        let mut changed = false;
        let layer_count = self.layers.len();
        for index in 0..layer_count {
            let layer = self.layers[index].clone();
            changed |= layer.with_layer_mut(|layer| layer.update_state_on(self, targets));
        }
        changed
    }

    pub fn listener_has(&self, listener: &CoreHandle, listener_type: ListenerType) -> bool {
        listener
            .with(|listener| listener.state_machine_listener_has(listener_type))
            .flatten()
            .unwrap_or(false)
    }

    fn listener_has_any(&self, listener: &CoreHandle, listener_types: &[ListenerType]) -> bool {
        listener_types
            .iter()
            .copied()
            .any(|kind| self.listener_has(listener, kind))
    }

    fn listener_target_id(listener: &CoreHandle) -> u32 {
        CoreRegistry::get_uint_handle(listener,
            crate::mechanical_port::source::generated::animation::state_machine_listener_base::StateMachineListenerBase::TARGET_ID_PROPERTY_KEY as i32)
            .expect("a StateMachineListener retains targetId")
    }

    fn focus_data_child(target: &CoreHandle) -> Option<CoreHandle> {
        target
            .with(|target| {
                target.as_node()?;
                Some(target.as_container_component()?.children().to_vec())
            })
            .flatten()?
            .into_iter()
            .find(|child| child.is_type_of(crate::mechanical_port::source::generated::focus_data_base::FocusDataBase::TYPE_KEY))
    }

    fn semantic_data_child(target: &CoreHandle) -> Option<CoreHandle> {
        target
            .with(|target| {
                target.as_node()?;
                Some(target.as_container_component()?.children().to_vec())
            })
            .flatten()?
            .into_iter()
            .find(|child| {
                child
                    .with(|child| child.as_semantic_data().is_some())
                    .unwrap_or(false)
            })
    }

    fn pointer_activation_allowed(&self, listener: &CoreHandle) -> bool {
        Self::activation_allowed(self.resolve_artboard_object(Self::listener_target_id(listener)))
    }

    /// Whether a press on `target` may act: no semantic data on it or above
    /// it, across the artboards it is mounted in, is disabled or hidden. A
    /// listener's press, a pressable element's tap and its pressed look ask
    /// it alike.
    fn activation_allowed(target: Option<CoreHandle>) -> bool {
        Self::activation_semantic_data(target).is_some()
    }

    /// The semantic data a press on `target` answers to, on it and on each
    /// ancestor across the artboards it is mounted in, nearest first, when
    /// the press may act (`activation_allowed`); `None` when one of them is
    /// disabled or hidden (`SemanticData::blocks_activation`), or when the
    /// walk meets itself.
    pub(crate) fn activation_semantic_data(
        mut target: Option<CoreHandle>,
    ) -> Option<Vec<CoreHandle>> {
        let mut visited = std::collections::HashSet::new();
        let mut found = Vec::new();
        while let Some(current) = target {
            if !visited.insert(current.clone()) {
                return None;
            }
            if let Some(data) = Self::semantic_data_child(&current) {
                let blocks = data
                    .with(|data| {
                        data.as_semantic_data()
                            .expect("semantic child")
                            .blocks_activation()
                    })
                    .unwrap_or(true);
                if blocks {
                    return None;
                }
                found.push(data);
            }
            target = current
                .with(|current| {
                    current
                        .component_parent_handle()
                        .or_else(|| current.as_artboard().and_then(|artboard| artboard.host()))
                })
                .flatten();
        }
        Some(found)
    }

    pub fn perform_listener_changes(
        &mut self,
        listener: &CoreHandle,
        invocation: ListenerInvocation,
    ) {
        self.wake_row();
        #[cfg(feature = "tools")]
        let _write_source = super::super::viewmodel::write_attribution::WriteAttributionScope::new(
            super::super::viewmodel::write_attribution::WriteSourceKind::listener,
            listener.slot_address(),
            Some(self as *const StateMachineInstance as usize),
        );
        // Check authored state at dispatch, including when no accessibility
        // manager exists. Exit and move listeners still run for pointer cleanup.
        if invocation.as_pointer().is_some_and(|pointer| {
            [ListenerType::Down, ListenerType::Up, ListenerType::Click]
                .iter()
                .any(|kind| pointer.hit_event == *kind as u32)
        }) && !self.pointer_activation_allowed(listener)
        {
            return;
        }
        let actions = listener
            .with(|listener| listener.state_machine_listener_actions())
            .flatten()
            .expect("a listener retains its authored action list");
        let target = listener
            .with(|listener| {
                listener
                    .as_state_machine_listener()
                    .map(|listener| listener.target_id())
            })
            .flatten();
        let outer_target = std::mem::replace(&mut self.performing_listener_target, target);
        for action in actions {
            if action.is_alive() {
                assert!(
                    self.perform_listener_action_occurrence(&action, &invocation),
                    "an authored listener action has concrete dispatch"
                );
            }
        }
        self.performing_listener_target = outer_target;
    }

    /// Performs one authored listener action. A scripted action's script
    /// runs with no borrow of the authored action open (it performs on this
    /// machine's stateful clone); every other action performs under its own
    /// borrow as before. `false` when the action has no perform.
    fn perform_listener_action_occurrence(
        &mut self,
        action: &CoreHandle,
        invocation: &ListenerInvocation,
    ) -> bool {
        use crate::mechanical_port::source::animation::scripted_listener_action::ScriptedListenerAction;
        if action
            .with_downcast::<ScriptedListenerAction, _>(|_| ())
            .is_some()
        {
            // ScriptedListenerAction::perform, from its handle.
            if let Some(stateful) = self.scripted_object(action) {
                self.perform_scripted_listener(&stateful, invocation);
            }
            return true;
        }
        action
            .with_mut(|action| action.listener_action_perform(self, invocation))
            .unwrap_or(false)
    }

    pub fn semantic_constraints_met(
        &self,
        listener: &CoreHandle,
        action: SemanticActionType,
    ) -> bool {
        listener
            .with(|listener| {
                listener.as_state_machine_listener().map(|listener| {
                    ListenerInputTypeSemantic::semantic_listener_constraints_met(
                        Some(listener),
                        action,
                    )
                })
            })
            .flatten()
            .unwrap_or(false)
    }

    fn initialize_data_binds(&mut self) {
        let data_bind_count = self
            .machine
            .with_downcast::<StateMachine, _>(StateMachine::data_bind_count)
            .unwrap_or(0);
        for index in 0..data_bind_count {
            let Some(source) = self
                .machine
                .with_downcast::<StateMachine, _>(|machine| machine.data_bind(index))
                .flatten()
            else {
                continue;
            };
            if source
                .with(|source| source.as_data_bind().and_then(DataBind::target))
                .flatten()
                .is_none()
            {
                continue;
            }
            let clone = source
                .clone_occurrence()
                .expect("a state-machine DataBind must be cloneable in its authored arena");
            let file = source
                .with(|source| source.as_data_bind().map(DataBind::file))
                .flatten()
                .unwrap_or_default();
            clone.with_mut(|clone| {
                if let Some(clone) = clone.as_data_bind_mut() {
                    clone.set_file(file);
                }
            });
            let converter = source
                .with(|source| source.as_data_bind().and_then(DataBind::converter))
                .flatten();
            if let Some(converter) = converter {
                let converter = converter.clone_occurrence();
                clone.with_mut(|clone| {
                    if let Some(clone) = clone.as_data_bind_mut() {
                        clone.set_converter(converter);
                    }
                });
            }
            let target_is_bindable = source
                .with(|source| source.as_data_bind().and_then(DataBind::target))
                .flatten()
                .expect("a cloned state-machine binding retains its source target")
                .is_type_of(BindablePropertyBase::TYPE_KEY);
            let original_target = source
                .with(|source| source.as_data_bind().and_then(DataBind::target))
                .flatten()
                .expect("a cloned state-machine binding retains its selected target");
            if target_is_bindable {
                let property = if let Some(property) = self
                    .ensure_bindables()
                    .property_instances
                    .find(&original_target)
                {
                    property
                } else {
                    let property = original_target.clone_occurrence().expect(
                        "a state-machine BindableProperty must be cloneable in its authored arena",
                    );
                    self.ensure_bindables()
                        .property_instances
                        .insert(original_target.clone(), property.clone());
                    property
                };
                clone.with_mut(|clone| {
                    if let Some(clone) = clone.as_data_bind_mut() {
                        clone.set_target(Some(property.clone()));
                    }
                });
                let to_source = clone
                    .with(|clone| {
                        clone
                            .as_data_bind()
                            .is_some_and(|clone| clone.base.flags() & 1 != 0)
                    })
                    .unwrap_or(false);
                if to_source {
                    self.ensure_bindables()
                        .data_binds_to_source
                        .insert(property, clone.clone());
                } else {
                    self.ensure_bindables()
                        .data_binds_to_target
                        .insert(property, clone.clone());
                }
            } else {
                clone.with_mut(|clone| {
                    if let Some(clone) = clone.as_data_bind_mut() {
                        clone.set_target(Some(original_target.clone()));
                    }
                });
                if original_target.is_type_of(StateTransitionBase::TYPE_KEY) {
                    let property = original_target
                        .insert_sibling(BindablePropertyNumber::default())
                        .expect("a transition data bind must retain its authored arena");
                    let property_key = source
                        .with(|source| {
                            source
                                .as_data_bind()
                                .map(|source| source.base.property_key())
                        })
                        .flatten()
                        .unwrap_or_default();
                    self.ensure_bindables()
                        .transition_property_instances
                        .entry(original_target)
                        .or_default()
                        .insert(property_key, property.clone());
                    clone.with_mut(|clone| {
                        if let Some(clone) = clone.as_data_bind_mut() {
                            clone.configure_target(
                                property,
                                BindablePropertyNumberBase::PROPERTY_VALUE_PROPERTY_KEY as u32,
                            );
                        }
                    });
                }
            }
            self.add_data_bind(clone);
        }
    }

    /// The machine definition's listeners, in order.
    fn listener_definitions(&self) -> Vec<CoreHandle> {
        let count = self
            .machine
            .with_downcast::<StateMachine, _>(StateMachine::listener_count)
            .unwrap_or(0);
        (0..count)
            .filter_map(|index| {
                self.machine
                    .with_downcast::<StateMachine, _>(|machine| machine.listener(index))
                    .flatten()
            })
            .collect()
    }

    fn is_layout_hit_target(component: &RuntimeDrawableOccurrence) -> bool {
        match component {
            RuntimeDrawableOccurrence::RuntimeProxy(_) => true,
            RuntimeDrawableOccurrence::Authored(target) => target
                .with(|target| {
                    target.as_layout_component().is_some()
                        || target
                            .as_drawable()
                            .is_some_and(|drawable| drawable.is_proxy())
                })
                .unwrap_or(false),
        }
    }

    /// Our layer (UNIV-8172): whether this machine's artboard currently has
    /// any active exit, the same gate `Artboard::hit_test` reads before
    /// checking `LayoutComponent::is_within_leaving_or_sleeping_in_artboard`.
    fn artboard_has_exits(&self) -> bool {
        self.artboard_instance
            .with_artboard(|artboard| artboard.has_exits() || artboard.has_sleeping())
            .unwrap_or(false)
    }

    /// Pre-#1557 single-pass listener initialization run by `new` for every
    /// machine, allocating no `TreeSources` and no temporary listener list.
    fn initialize_listeners_direct(
        &mut self,
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        has_exits: bool,
    ) {
        let machine = self.occurrence.clone();
        let mut index = 0;
        while index
            < self
                .machine
                .with_downcast::<StateMachine, _>(StateMachine::listener_count)
                .unwrap_or(0)
        {
            let listener = self
                .machine
                .with_downcast::<StateMachine, _>(|machine| machine.listener(index))
                .flatten();
            index += 1;
            let Some(listener) = listener else {
                continue;
            };
            if self.listener_has(&listener, ListenerType::Event) {
                continue;
            }
            if self.listener_has(&listener, ListenerType::ViewModel) {
                let machine = self.occurrence.clone();
                let listener_baseline = self.ensure_bindables().listener_baseline.clone();
                let reporting = self.ensure_reporting();
                reporting.listener_view_models.push(ListenerViewModel::new(
                    reporting.reported_listener_view_models.clone(),
                    listener,
                    machine,
                    listener_baseline,
                ));
                continue;
            }
            if self.listener_has(&listener, ListenerType::Focus)
                || self.listener_has(&listener, ListenerType::Blur)
            {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(focus_data) = target.as_ref().and_then(Self::focus_data_child) {
                    let group = RuntimeFocusListenerGroupHandle::new(
                        focus_data,
                        listener.clone(),
                        machine.clone(),
                    );
                    self.ensure_input_extras().focus_listener_groups.push(group);
                }
            }
            if self.listener_has(&listener, ListenerType::Keyboard)
                || self.listener_has(&listener, ListenerType::TextInput)
            {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(focus_data) = target.as_ref().and_then(Self::focus_data_child) {
                    let group = RuntimeKeyboardListenerGroupHandle::new(
                        focus_data,
                        Some(listener.clone()),
                        machine.clone(),
                    );
                    self.ensure_input_extras()
                        .keyboard_listener_groups
                        .push(group);
                }
            }
            if self.listener_has(&listener, ListenerType::SemanticAction) {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(semantic_data) = target.as_ref().and_then(Self::semantic_data_child) {
                    let group = RuntimeSemanticListenerGroupHandle::new(
                        semantic_data,
                        listener.clone(),
                        machine.clone(),
                    );
                    self.ensure_input_extras()
                        .semantic_listener_groups
                        .push(group);
                }
            }
            if listener
                .with(super::state_machine_listener::has_pointer_listeners)
                .unwrap_or(false)
            {
                let capture = listener
                    .with(|object| {
                        object
                            .as_state_machine_listener()
                            .is_some_and(|listener| listener.is_capture())
                    })
                    .unwrap_or(false);
                let group =
                    RuntimeListenerGroupHandle::new(Box::new(ListenerGroup::new(listener.clone())));
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(target) = target.as_ref() {
                    let is_layout = target
                        .with(|target| target.as_layout_component().is_some())
                        .unwrap_or(false);
                    let hit_target = if is_layout {
                        target
                            .with_mut(|target| {
                                target
                                    .as_layout_component_mut()
                                    .and_then(|layout| layout.proxy())
                            })
                            .flatten()
                    } else {
                        Some(RuntimeDrawableOccurrence::Authored(target.clone()))
                    };
                    if let Some(hit_target) = hit_target {
                        if capture {
                            let mut hits = Vec::new();
                            self.add_to_hit_lookup_capture(
                                hit_target,
                                is_layout,
                                hit_lookup,
                                group.clone(),
                                false,
                                has_exits,
                                Some(&mut hits),
                            );
                            let mut depth = 0;
                            let mut parent = component_parent(target);
                            while let Some(current) = parent {
                                depth += 1;
                                parent = component_parent(&current);
                            }
                            for hit in hits {
                                self.ensure_input_extras().capture_hits.push(CaptureHit {
                                    hit,
                                    group: group.clone(),
                                    target: target.clone(),
                                    depth,
                                    draw_index: 0,
                                });
                            }
                        } else {
                            self.add_to_hit_lookup(
                                hit_target,
                                is_layout,
                                hit_lookup,
                                group.clone(),
                                false,
                                has_exits,
                            );
                        }
                    }
                }
                if capture {
                    self.ensure_input_extras().capture_groups.push(group);
                } else {
                    self.listener_groups.push(group);
                }
            }
            if self.listener_has(&listener, ListenerType::Gamepad) {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(focus_data) = target.as_ref().and_then(Self::focus_data_child) {
                    let group = RuntimeGamepadListenerGroupHandle::new(
                        focus_data,
                        Some(listener.clone()),
                        machine.clone(),
                    );
                    self.ensure_input_extras()
                        .gamepad_listener_groups
                        .push(group);
                }
            }
        }
    }

    /// Pre-#1557 component-provided listener initialization run by `new`.
    fn initialize_component_provided_listeners(
        &mut self,
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        has_exits: bool,
    ) {
        let providers: Vec<ListenerGroupProvider> = self
            .artboard_instance
            .with_artboard(|artboard| {
                artboard
                    .objects()
                    .iter()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("a state machine retains its ArtboardInstance")
            .into_iter()
            .filter(|object| {
                !(has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(object))
            })
            .filter_map(|object| ListenerGroupProvider::from(&object))
            .collect();
        for provider in providers {
            let groups = provider.listener_groups();
            for group_with_targets in groups {
                let (group, targets) = group_with_targets.into_parts();
                for target in targets {
                    let target_component = target.component();
                    let layout = Self::is_layout_hit_target(&target_component);
                    self.add_to_hit_lookup(
                        target_component,
                        layout,
                        hit_lookup,
                        group.clone(),
                        target.is_opaque(),
                        has_exits,
                    );
                }
                self.listener_groups.push(group);
            }
            let hits = provider.hit_components();
            self.hit_components.extend(hits.into_iter().map(Rc::from));
        }
    }

    /// Pre-#1557 nested artboard and component list hit initialization run by `new`.
    fn initialize_nested_hit_components(&mut self, has_exits: bool) {
        for nested in self
            .artboard_instance
            .with_artboard(|artboard| artboard.nested_artboards().to_vec())
            .expect("a state machine retains its ArtboardInstance")
        {
            if !(has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&nested)) {
                self.hit_components.push(Rc::new(HitNestedArtboard {
                    pointers_off: HostedPointersOff::default(),
                    component: nested.clone(),
                }));
            }
            for animation in nested_animations(&nested) {
                if animation.is_type_of(crate::mechanical_port::source::generated::animation::nested_state_machine_base::NestedStateMachineBase::TYPE_KEY)
                {
                    let notifier = nested_state_machine(&animation);
                    if let Some(notifier) = notifier {
                        let listener = self.occurrence.clone();
                        notifier.with_instance_mut(|notifier| {
                            notifier.set_nested_artboard(nested.clone());
                            notifier.add_nested_event_listener(listener);
                        });
                    }
                } else {
                    animation.with_mut(|animation| {
                        if let Some(notifier) = animation.as_nested_linear_animation_mut()
                            .and_then(|animation| animation.animation_instance_mut()) {
                            notifier.set_nested_artboard(nested.clone());
                            notifier.add_nested_event_listener(self.occurrence.clone());
                        }
                    });
                }
            }
        }
        for list in self
            .artboard_instance
            .with_artboard(|artboard| artboard.artboard_component_lists().to_vec())
            .expect("a state machine retains its ArtboardInstance")
        {
            if has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&list) {
                continue;
            }
            self.hit_components.push(Rc::new(HitComponentList {
                component: list,
                pointers_off: HostedPointersOff::default(),
            }));
        }
    }

    /// Pre-#1557 text-style run hit initialization run by `new`.
    fn initialize_text_style_runs(&mut self, has_exits: bool) {
        let texts = self
            .artboard_instance
            .with_artboard(|artboard| {
                artboard
                    .objects()
                    .iter()
                    .flatten()
                    .filter(|owner| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(owner))
                            && owner
                                .with(|owner| {
                                    owner
                                        .as_text()
                                        .is_some_and(|text| text.may_have_listening_runs())
                                })
                                .unwrap_or(false)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("a state machine retains its ArtboardInstance");
        for component in texts {
            self.hit_components
                .push(Rc::new(HitTextStyleRuns { component }));
        }
    }

    /// Pre-#1557 text-input hit initialization run by `new`.
    fn initialize_text_inputs(&mut self, has_exits: bool) {
        for text_input in self
            .artboard_instance
            .with_artboard(|artboard| {
                artboard
                    .objects()
                    .iter()
                    .flatten()
                    .filter(|object| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(object))
                            && object
                                .with(|object| object.as_text_input().is_some())
                                .unwrap_or(false)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("a state machine retains its ArtboardInstance")
        {
            let group = RuntimeListenerGroupHandle::new(Box::new(crate::mechanical_port::source::animation::text_input_listener_group::TextInputListenerGroup::new(text_input.clone())));
            let hit = HitDrawable::new(
                RuntimeDrawableOccurrence::Authored(text_input.clone()),
                RuntimeDrawableOccurrence::Authored(text_input),
                true,
                true,
                true,
            );
            hit.add_listener(group.clone());
            self.hit_components.push(Rc::new(hit));
            self.listener_groups.push(group);
        }
    }

    /// Our layer (UNIV-8074, UNIV-8082): populate `TreeSources` (owned by
    /// `Artboard::command_tree`) lazily when the first command batch reaches
    /// this machine, from the live lists built by `new` and any recorded
    /// `serve_text_style_weak` calls. A machine that never receives a command
    /// batch keeps `follows_tree` false and allocates nothing for it.
    fn ensure_tree_sources<'a>(
        &mut self,
        slot: &'a mut Option<TreeSources>,
    ) -> &'a mut TreeSources {
        self.follows_tree = true;
        if slot.is_some() {
            return slot.as_mut().expect("allocated tree sources");
        }
        let mut sources = TreeSources::default();
        let capture_groups = self
            .input_extras()
            .map(|extras| extras.capture_groups.clone())
            .unwrap_or_default();
        for listener in self.listener_definitions() {
            if !listener
                .with(super::state_machine_listener::has_pointer_listeners)
                .unwrap_or(false)
            {
                continue;
            }
            let capture = listener
                .with(|object| {
                    object
                        .as_state_machine_listener()
                        .is_some_and(|listener| listener.is_capture())
                })
                .unwrap_or(false);
            let pool = if capture {
                &capture_groups
            } else {
                &self.listener_groups
            };
            if let Some(group) = pool.iter().find(|group| {
                group.with_group(|group| group.listener_handle().as_ref() == Some(&listener))
            }) {
                sources.pointer_listeners.push(PointerListener {
                    listener,
                    group: group.clone(),
                    capture,
                });
            }
        }
        if let Some(artboard) = self.artboard_instance.upgrade() {
            sources
                .served
                .extend(artboard.take_served_text_styles(&self.occurrence.weak_instance()));
        }
        for hit in &self.hit_components {
            if let Some(drawable) = hit.as_hit_drawable()
                && let Some(style) = &drawable.text_style
                && let Some(text) = hit.component().authored_handle()
                && !sources.served.iter().any(|(known_text, known_style)| {
                    *known_text == text && known_style.upgrade() == style.upgrade()
                })
            {
                sources.served.push((text, style.clone()));
            }
            if hit.is_hosted_hit()
                && let Some(host) = hit.component().authored_handle()
            {
                sources.hosted.push((host, hit.clone()));
            }
        }
        for group in &self.listener_groups {
            if let Some(text_input) = group.with_group(|group| group.text_input_handle()) {
                sources.text_inputs.push((text_input, group.clone()));
            }
        }
        let objects: Vec<CoreHandle> = self
            .artboard_instance
            .with_artboard(|artboard| artboard.objects().iter().flatten().cloned().collect())
            .expect("a state machine retains its ArtboardInstance");
        for object in &objects {
            let Some(provider) = ListenerGroupProvider::from(object) else {
                continue;
            };
            match provider {
                ListenerGroupProvider::ScrollConstraint(_)
                | ListenerGroupProvider::ScrollBarConstraint(_)
                | ListenerGroupProvider::DragSource(_) => {
                    let groups: Vec<(RuntimeListenerGroupHandle, Vec<ProvidedTarget>)> = self
                        .listener_groups
                        .iter()
                        .filter(|group| {
                            group.with_group(|group| {
                                group.constraint_handle().as_ref() == Some(object)
                            })
                        })
                        .map(|group| {
                            let targets = group
                                .with_group(|group| group.scroll_proxy())
                                .and_then(|proxy| {
                                    let proxy = proxy.borrow();
                                    let component = proxy.hittable()?;
                                    let layout = Self::is_layout_hit_target(&component);
                                    let opaque = proxy.is_opaque();
                                    Some(ProvidedTarget {
                                        component,
                                        layout,
                                        opaque,
                                    })
                                })
                                .into_iter()
                                .collect();
                            (group.clone(), targets)
                        })
                        .collect();
                    if !groups.is_empty() {
                        sources.provided.push(ProvidedSource {
                            provider: object.clone(),
                            groups,
                            hits: Vec::new(),
                            listening: 0,
                        });
                    }
                }
                ListenerGroupProvider::ScriptedDrawable(_) => {
                    let hits: Vec<Rc<dyn HitComponent>> = self
                        .hit_components
                        .iter()
                        .filter(|hit| {
                            hit.is_scripted_drawable_hit()
                                && hit.component().authored_handle().as_ref() == Some(object)
                        })
                        .cloned()
                        .collect();
                    if !hits.is_empty() {
                        let current = provider.listening();
                        let listening = if current == 0 { u32::MAX } else { current };
                        sources.provided.push(ProvidedSource {
                            provider: object.clone(),
                            groups: Vec::new(),
                            hits,
                            listening,
                        });
                    }
                }
            }
        }
        slot.insert(sources)
    }

    /// Our layer (UNIV-7709): the machine's tree part, derived from the
    /// artboard's tree in one place, in the order the machine is made with
    /// it: the listeners' focus, keyboard, semantic and gamepad groups and
    /// the pointer listeners' hits; then what the tree's components provide
    /// (scroll groups and scripted hits); the nested artboards' and
    /// component lists' hits; text runs that may listen; text inputs; the
    /// scripted components' keyboard groups and gamepad drawables; the hits
    /// of the text styles a host served. Last, the hits sort to draw order.
    ///
    /// A part derived again keeps from `previous` what holds state, by its
    /// source: a focus, keyboard, semantic or gamepad group by its listener
    /// (or scripted component) and the data it is on (a keyboard group also
    /// while it registered for what one made now would), what a component
    /// provided by the component, a hosted hit by its host and a text
    /// input's group by the text input. Everything else is made again, as
    /// `new` makes it. A kept group holds its gesture and nothing it learned
    /// of the old tree (`rederive_tree_part`).
    fn derive_tree_part(&mut self, previous: &mut PreviousTreePart, sources: &mut TreeSources) {
        let (objects, has_exits): (Vec<CoreHandle>, bool) = self
            .artboard_instance
            .with_artboard(|artboard| {
                (
                    artboard.objects().iter().flatten().cloned().collect(),
                    artboard.has_exits() || artboard.has_sleeping(),
                )
            })
            .expect("a state machine retains its ArtboardInstance");
        self.derive_listener_groups(previous, has_exits);
        let mut hit_lookup = HashMap::new();
        self.derive_pointer_hits(&mut hit_lookup, sources, has_exits);
        self.derive_provided_listeners(&objects, &mut hit_lookup, previous, sources, has_exits);
        self.derive_hosted_hit_components(previous, sources, has_exits);
        self.derive_text_style_runs(&objects, has_exits);
        let text_input_hits = self.derive_text_inputs(&objects, previous, sources, has_exits);
        self.derive_scripted_input_groups(&objects, previous, has_exits);
        self.derive_presses(
            &objects,
            &mut hit_lookup,
            &text_input_hits,
            previous,
            sources,
            has_exits,
        );
        sources.served.retain(|(text, _)| {
            text.is_alive() && !LayoutComponent::is_within_leaving_or_sleeping_in_artboard(text)
        });
        for (text, style) in sources.served.clone() {
            self.push_served_hit(&text, &style);
        }
        sources
            .queued_semantic_presses
            .borrow_mut()
            .retain(|element| {
                element.is_alive()
                    && !(has_exits
                        && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(element))
            });
        self.sort_hit_components();
    }

    /// Our layer (UNIV-7709): the "before the tree changes" half of following
    /// a batch (`Artboard::apply_batch`), paired with [`Self::follow_batch`].
    /// Runs after the batch's creates succeed and before its drops remove
    /// anything from the arena, once failure is impossible, so a refused or
    /// failed batch ends no gesture.
    ///
    /// Rule: when a batch removes an object that holds or is covered by a
    /// held gesture, the gesture is ended as a cancel while every object it
    /// touches is still alive, and every effect it had on an object that
    /// survives is undone; nothing is called on an object that is gone.
    pub(crate) fn before_batch_changes(
        machines: &[Rc<RefCell<StateMachineInstance>>],
        sources: &mut [Option<TreeSources>],
        gone: &std::collections::HashSet<CoreHandle>,
    ) {
        for (machine, machine_sources) in machines.iter().zip(sources.iter_mut()) {
            machine
                .try_borrow_mut()
                .expect("no bound state machine instance is borrowed while a batch applies")
                .prepare_for_batch(machine_sources, gone);
        }
    }

    /// Our layer (UNIV-7604, stage 8): cancel held gestures on objects in
    /// `gone` after `apply_moves` and `apply_sleeps` have settled the final
    /// post-batch tree (and before `follow_batch` re-derives hits).
    pub(crate) fn cancel_gone_for_batch(
        machines: &[Rc<RefCell<StateMachineInstance>>],
        sources: &mut [Option<TreeSources>],
        gone: &std::collections::HashSet<CoreHandle>,
    ) {
        if gone.is_empty() {
            return;
        }
        for (machine, machine_sources) in machines.iter().zip(sources.iter_mut()) {
            machine
                .try_borrow_mut()
                .expect("no bound state machine instance is borrowed while a batch applies")
                .cancel_gone_in_batch(machine_sources, gone);
        }
    }

    /// Our layer (UNIV-8279): execute any deferred sleep gesture cancel queued
    /// while this machine was borrowed. Single `Cell::get()` fast path when
    /// nothing is queued.
    #[inline]
    fn drain_deferred_gesture_cancel(&mut self) {
        let should_cancel = self.settling.row.as_ref().is_some_and(|row| {
            row.has_deferred_gesture_cancel()
                && row.take_deferred_gesture_cancel(&self.occurrence.0)
        });
        if should_cancel {
            self.cancel_all_active_gestures();
        }
    }

    /// Our layer (UNIV-7604, stage 8): cancel every held pointer, press, drag,
    /// and scroll gesture on this machine when an enclosing row puts its
    /// mounted artboard to sleep. Leaves state machine layers and inputs
    /// intact so the nested artboard resumes cleanly on wake without stuck
    /// pressed or dragging state.
    pub(crate) fn cancel_all_active_gestures(&mut self) {
        let group_is_active = |group: &RuntimeListenerGroupHandle| {
            group.with_group(|g| {
                g.has_tracked_pointers()
                    || g.has_active_drag()
                    || g.scroll_proxy()
                        .is_some_and(|p| p.borrow_mut().has_active_scroll_motion())
            })
        };
        let has_machine_active = self.scroll_latch.is_some()
            || !self.css_drag_owners.is_empty()
            || !self.drag_holders.is_empty()
            || !self.scroll_taken_presses.is_empty()
            || !self.disabled_pointer_ids.is_empty()
            || self.press_look_claimed
            || self
                .input_extras()
                .is_some_and(|extras| !extras.pointer_claims.is_empty());
        if !has_machine_active {
            let any_group_active = self.listener_groups.iter().any(group_is_active)
                || self
                    .input_extras()
                    .is_some_and(|extras| extras.capture_groups.iter().any(group_is_active))
                || self.hit_components.iter().any(|hit| {
                    hit.as_hit_drawable()
                        .is_some_and(|d| d.listeners.borrow().iter().any(group_is_active))
                });
            if !any_group_active {
                return;
            }
        }
        let mut had_active = false;
        if let Some(latch) = self.scroll_latch.take() {
            latch.cancel_scroll();
            had_active = true;
        }
        let claims =
            std::cell::RefMut::filter_map(self.input_extras.borrow_mut(), Sidecar::get_mut)
                .map(|mut extras| std::mem::take(&mut extras.pointer_claims))
                .unwrap_or_default();
        if !claims.is_empty() {
            had_active = true;
            for claim in &claims {
                for hit in &claim.hits {
                    hit.enable_pointer_events(claim.pointer_id);
                }
                for group in &claim.capture_groups {
                    group.with_group(|group| group.enable(claim.pointer_id));
                }
            }
        }
        let mut seen_groups: std::collections::HashSet<usize> =
            std::collections::HashSet::with_capacity(self.listener_groups.len());
        let mut groups: Vec<RuntimeListenerGroupHandle> =
            Vec::with_capacity(self.listener_groups.len());
        let mut push_unique = |group: &RuntimeListenerGroupHandle| {
            if seen_groups.insert(group.identity()) {
                groups.push(group.clone());
            }
        };
        for group in &self.listener_groups {
            push_unique(group);
        }
        if let Some(extras) = self.input_extras() {
            for group in &extras.capture_groups {
                push_unique(group);
            }
        }
        for hit in &self.hit_components {
            if let Some(drawable) = hit.as_hit_drawable() {
                for group in drawable.listeners.borrow().iter() {
                    push_unique(group);
                }
            }
        }
        let mut drag_ended = Vec::new();
        for group in &groups {
            if let Some(proxy) = group.with_group(|g| g.scroll_proxy()) {
                proxy.borrow_mut().cancel_scroll();
            }
            let tracked = group.with_group(|g| g.has_tracked_pointers() || g.has_active_drag());
            if tracked {
                had_active = true;
            }
            group.with_group(|g| g.cancel_pointers(Vec2D::default(), 0.0, &mut drag_ended));
            group.with_group(|g| g.release_all_pointers());
        }
        for (pointer_id, _) in &drag_ended {
            self.enable_pointer_events(*pointer_id);
        }
        if !self.css_drag_owners.is_empty()
            || !self.drag_holders.is_empty()
            || !self.scroll_taken_presses.is_empty()
            || !self.disabled_pointer_ids.is_empty()
            || self.press_look_claimed
        {
            had_active = true;
        }
        let disabled: Vec<i32> = std::mem::take(&mut self.disabled_pointer_ids);
        for pointer_id in disabled {
            self.enable_pointer_events(pointer_id);
        }
        self.css_drag_owners.clear();
        self.drag_holders.clear();
        self.scroll_taken_presses.clear();
        self.press_look_claimed = false;
        if had_active {
            self.mark_needs_advance();
        }
    }

    /// Our layer (UNIV-7709): every state machine instance bound to the
    /// instance derives its tree part again, after a batch of commands edited
    /// that tree (`Artboard::apply_commands`).
    pub(crate) fn follow_batch(
        machines: &[Rc<RefCell<StateMachineInstance>>],
        sources: &mut [Option<TreeSources>],
    ) {
        for (machine, machine_sources) in machines.iter().zip(sources.iter_mut()) {
            machine
                .try_borrow_mut()
                .expect("no bound state machine instance is borrowed while a batch applies")
                .rederive_tree_part(machine_sources);
        }
    }

    /// Our layer (UNIV-8074, UNIV-8082): the one gate read by every
    /// command-following path on `StateMachineInstance`. False for every
    /// Rive-made file with no command batch; true once a command batch
    /// reaches this machine.
    fn follows_tree(&self) -> bool {
        self.follows_tree
    }

    /// Undo pointer claims and end every held gesture on objects in `gone`
    /// while those objects and everything they name are still alive
    /// (`before_batch_changes`). Paired with `rederive_tree_part`.
    fn prepare_for_batch(
        &mut self,
        sources_slot: &mut Option<TreeSources>,
        gone: &std::collections::HashSet<CoreHandle>,
    ) {
        let sources = self.ensure_tree_sources(sources_slot);
        debug_assert!(
            sources.pending_batch_claims.is_empty(),
            "before_batch_changes pairs with follow_batch"
        );
        // A claim turned off the pointer in the hits and capture groups in
        // its scope. Turn them on again while every object in the old tree is
        // still alive, and keep the claims out of the machine until
        // `fit_held_pointers` returns the surviving ones fitted to the new
        // tree, so ending a gone target's drag does not apply stale claims.
        let claims =
            std::cell::RefMut::filter_map(self.input_extras.borrow_mut(), Sidecar::get_mut)
                .map(|mut extras| std::mem::take(&mut extras.pointer_claims))
                .unwrap_or_default();
        for claim in &claims {
            for hit in &claim.hits {
                hit.enable_pointer_events(claim.pointer_id);
            }
            for group in &claim.capture_groups {
                group.with_group(|group| group.enable(claim.pointer_id));
            }
        }
        sources.pending_batch_claims = claims;
        self.cancel_gone_in_batch(sources_slot, gone);
    }

    fn cancel_gone_in_batch(
        &mut self,
        sources_slot: &mut Option<TreeSources>,
        gone: &std::collections::HashSet<CoreHandle>,
    ) {
        if gone.is_empty() {
            return;
        }
        let sources = self.ensure_tree_sources(sources_slot);
        if let Some(latch) = self.scroll_latch.clone() {
            if hierarchy_component(latch.as_ref())
                .is_some_and(|component| gone.contains(&component))
            {
                latch.cancel_scroll();
                self.scroll_latch = None;
            } else if let Some(hit) = latch.as_hit_drawable() {
                let mut cancelled = false;
                for group in hit.listeners.borrow().iter() {
                    let is_gone_provider = sources.provided.iter().any(|source| {
                        gone.contains(&source.provider)
                            && source
                                .groups
                                .iter()
                                .any(|(provided, _)| provided.ptr_eq(group))
                    });
                    if is_gone_provider
                        && let Some(proxy) = group.with_group(|group| group.scroll_proxy())
                    {
                        proxy.borrow_mut().cancel_scroll();
                        cancelled = true;
                    }
                }
                if cancelled && !latch.scroll_gesture_active() {
                    self.scroll_latch = None;
                }
            }
        }
        let mut to_cancel: Vec<RuntimeListenerGroupHandle> = Vec::new();
        let push_unique = |list: &mut Vec<RuntimeListenerGroupHandle>,
                           group: &RuntimeListenerGroupHandle| {
            if !list.iter().any(|known| known.ptr_eq(group)) {
                list.push(group.clone());
            }
        };
        for source in &sources.provided {
            if gone.contains(&source.provider) {
                for (group, _) in &source.groups {
                    push_unique(&mut to_cancel, group);
                }
            }
        }
        let mut gone_text_inputs: Vec<RuntimeListenerGroupHandle> = Vec::new();
        for (text_input, group) in &sources.text_inputs {
            if gone.contains(text_input) {
                push_unique(&mut gone_text_inputs, group);
                push_unique(&mut to_cancel, group);
            }
        }
        let captures = self
            .input_extras()
            .map(|extras| extras.capture_hits.clone())
            .unwrap_or_default();
        let mut surviving_hit_groups: Vec<RuntimeListenerGroupHandle> = Vec::new();
        for hit in &self.hit_components {
            if hierarchy_component(hit.as_ref()).is_some_and(|component| gone.contains(&component))
            {
                continue;
            }
            if let Some(drawable) = hit.as_hit_drawable() {
                for group in drawable.listeners.borrow().iter() {
                    if !to_cancel.iter().any(|known| known.ptr_eq(group)) {
                        push_unique(&mut surviving_hit_groups, group);
                    }
                }
            }
        }
        for capture in &captures {
            let capture_gone = gone.contains(&capture.target)
                || hierarchy_component(capture.hit.as_ref())
                    .is_some_and(|component| gone.contains(&component));
            if !capture_gone && !to_cancel.iter().any(|known| known.ptr_eq(&capture.group)) {
                push_unique(&mut surviving_hit_groups, &capture.group);
            }
        }
        for hit in &self.hit_components {
            if !hierarchy_component(hit.as_ref()).is_some_and(|component| gone.contains(&component))
            {
                continue;
            }
            if let Some(drawable) = hit.as_hit_drawable() {
                for group in drawable.listeners.borrow().iter() {
                    if !surviving_hit_groups.iter().any(|kept| kept.ptr_eq(group)) {
                        push_unique(&mut to_cancel, group);
                    }
                }
            }
        }
        for capture in &captures {
            let capture_gone = gone.contains(&capture.target)
                || hierarchy_component(capture.hit.as_ref())
                    .is_some_and(|component| gone.contains(&component));
            if capture_gone
                && !surviving_hit_groups
                    .iter()
                    .any(|kept| kept.ptr_eq(&capture.group))
            {
                push_unique(&mut to_cancel, &capture.group);
            }
        }
        let mut drag_ended = Vec::new();
        for group in &to_cancel {
            let group_id = group.identity();
            let tracked = group.with_group(|group| group.tracked_pointer_ids());
            let is_text_input = gone_text_inputs.iter().any(|known| known.ptr_eq(group));
            group.with_group(|group| group.cancel_pointers(Vec2D::default(), 0.0, &mut drag_ended));
            for id in tracked {
                let owned = self
                    .css_drag_owners
                    .iter()
                    .any(|&(pid, owner)| pid == id && owner == group_id);
                if owned {
                    self.css_drag_owners
                        .retain(|&(pid, owner)| !(pid == id && owner == group_id));
                    self.drag_holders.retain(|&pid| pid != id);
                } else if is_text_input {
                    self.drag_holders.retain(|&pid| pid != id);
                }
            }
        }
        for (pointer_id, _) in &drag_ended {
            self.drag_holders.retain(|&pid| pid != *pointer_id);
            self.enable_pointer_events(*pointer_id);
        }
        let mut hosted_gone_owners: Vec<usize> = Vec::new();
        for hit in &self.hit_components {
            if hit.is_hosted_hit()
                && hierarchy_component(hit.as_ref())
                    .is_some_and(|component| gone.contains(&component))
            {
                hosted_gone_owners.push(Rc::as_ptr(hit) as *const () as usize);
            }
        }
        if !hosted_gone_owners.is_empty() {
            let mut freed_pointers = Vec::new();
            self.css_drag_owners.retain(|&(pid, owner)| {
                if hosted_gone_owners.contains(&owner) {
                    if !freed_pointers.contains(&pid) {
                        freed_pointers.push(pid);
                    }
                    false
                } else {
                    true
                }
            });
            for pid in freed_pointers {
                self.drag_holders.retain(|&id| id != pid);
                self.enable_pointer_events(pid);
            }
        }
        for group in &to_cancel {
            group.with_group(|group| group.release_all_pointers());
        }
        // Unregister focus, keyboard, semantic and gamepad groups whose
        // records are being dropped, while those records are still alive.
        let gone_records = if let Ok(mut extras) =
            std::cell::RefMut::filter_map(self.input_extras.borrow_mut(), Sidecar::get_mut)
        {
            let extras = &mut *extras;
            let mut take_focus = Vec::new();
            let mut keep_focus = Vec::new();
            for group in std::mem::take(&mut extras.focus_listener_groups) {
                if gone.contains(&group.with_group(|group| group.focus_data())) {
                    take_focus.push(group);
                } else {
                    keep_focus.push(group);
                }
            }
            extras.focus_listener_groups = keep_focus;
            let mut take_keyboard = Vec::new();
            let mut keep_keyboard = Vec::new();
            for group in std::mem::take(&mut extras.keyboard_listener_groups) {
                if gone.contains(&group.with_group_mut(|group| group.focus_data())) {
                    take_keyboard.push(group);
                } else {
                    keep_keyboard.push(group);
                }
            }
            extras.keyboard_listener_groups = keep_keyboard;
            let mut take_semantic = Vec::new();
            let mut keep_semantic = Vec::new();
            for group in std::mem::take(&mut extras.semantic_listener_groups) {
                if gone.contains(&group.with_group(|group| group.semantic_data())) {
                    take_semantic.push(group);
                } else {
                    keep_semantic.push(group);
                }
            }
            extras.semantic_listener_groups = keep_semantic;
            let mut take_gamepad = Vec::new();
            let mut keep_gamepad = Vec::new();
            for group in std::mem::take(&mut extras.gamepad_listener_groups) {
                if gone.contains(&group.with_group_mut(|group| group.focus_data())) {
                    take_gamepad.push(group);
                } else {
                    keep_gamepad.push(group);
                }
            }
            extras.gamepad_listener_groups = keep_gamepad;
            let focus = &extras.focus_listener_groups;
            extras
                .queued_focus_events
                .retain(|event| focus.iter().any(|group| group.ptr_eq(&event.group)));
            let semantic = &extras.semantic_listener_groups;
            extras
                .queued_semantic_events
                .retain(|event| semantic.iter().any(|group| group.ptr_eq(&event.group)));
            Some((take_focus, take_keyboard, take_semantic, take_gamepad))
        } else {
            None
        };
        drop(gone_records);
        let gone_press_semantics = if let Some(sources) = sources_slot.as_mut() {
            let mut take_press_semantics = Vec::new();
            let mut keep_press_semantics = Vec::new();
            for registration in std::mem::take(&mut sources.press_semantics) {
                if gone.contains(registration.semantic_data()) {
                    take_press_semantics.push(registration);
                } else {
                    keep_press_semantics.push(registration);
                }
            }
            sources.press_semantics = keep_press_semantics;
            sources
                .queued_semantic_presses
                .borrow_mut()
                .retain(|element| !gone.contains(element));
            take_press_semantics
        } else {
            Vec::new()
        };
        drop(gone_press_semantics);
    }

    /// Derive the tree part again (`derive_tree_part`), keeping by source
    /// what holds state, so that the machine equals one bound to the edited
    /// tree, but for the gestures and focus it holds. What it holds across
    /// the batch is then fitted to the part derived again
    /// (`fit_held_pointers`).
    fn rederive_tree_part(&mut self, sources_slot: &mut Option<TreeSources>) {
        let sources = self.ensure_tree_sources(sources_slot);
        #[cfg(test)]
        REDERIVE_COUNT.with(|count| count.set(count.get() + 1));
        let had_capture_hits = self
            .input_extras()
            .is_some_and(|extras| !extras.capture_hits.is_empty());
        // Claims were taken out and undone before the drops in
        // `prepare_for_batch`; `fit_held_pointers` puts the surviving ones
        // back fitted to the new tree.
        let claims = std::mem::take(&mut sources.pending_batch_claims);
        let mut previous = PreviousTreePart {
            provided: std::mem::take(&mut sources.provided),
            hosted: std::mem::take(&mut sources.hosted),
            text_inputs: std::mem::take(&mut sources.text_inputs),
            presses: std::mem::take(&mut sources.presses),
            press_semantics: std::mem::take(&mut sources.press_semantics),
            ..PreviousTreePart::default()
        };
        let old_hits = std::mem::take(&mut self.hit_components);
        let old_groups = std::mem::take(&mut self.listener_groups);
        let old_capture_hits = if let Ok(mut extras) =
            std::cell::RefMut::filter_map(self.input_extras.borrow_mut(), Sidecar::get_mut)
        {
            previous.focus = std::mem::take(&mut extras.focus_listener_groups);
            previous.keyboard = std::mem::take(&mut extras.keyboard_listener_groups);
            previous.semantic = std::mem::take(&mut extras.semantic_listener_groups);
            previous.gamepad = std::mem::take(&mut extras.gamepad_listener_groups);
            extras.gamepad_scripted_drawables.clear();
            std::mem::take(&mut extras.capture_hits)
        } else {
            Vec::new()
        };
        // Every listener group the part may keep (each pointer listener's,
        // what a component provided, each text input's, each pressable
        // element's) forgets what it learned of the old tree; deriving the
        // part teaches it again, as it teaches a group made for the edited
        // tree.
        let kept_groups = sources
            .pointer_listeners
            .iter()
            .map(|pointer| &pointer.group)
            .chain(
                previous
                    .provided
                    .iter()
                    .flat_map(|source| source.groups.iter().map(|(group, _)| group)),
            )
            .chain(previous.text_inputs.iter().map(|(_, group)| group))
            .chain(previous.presses.iter().map(|(_, group)| group));
        for group in kept_groups {
            group.with_group(|group| group.forget_tree_facts());
        }
        self.derive_tree_part(&mut previous, sources);
        // The derive sorted the hits to a draw order the batch has not
        // sorted yet: they are owed a sort at the next advance, whatever
        // the artboard's count then.
        self.hit_sort_owed = true;
        self.cancel_gone_targets(&old_hits, &old_capture_hits);
        self.fit_held_pointers(&claims);
        let has_capture_hits = self
            .input_extras()
            .is_some_and(|extras| !extras.capture_hits.is_empty());
        if has_capture_hits != had_capture_hits {
            if has_capture_hits {
                LIVE_CAPTURE_MACHINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            } else {
                LIVE_CAPTURE_MACHINES.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        Self::capture_topology_changed();
        // What was not kept goes last, with no cell guard held: a group
        // leaves the data it was on as it drops.
        drop((old_hits, old_groups, old_capture_hits, previous));
    }

    /// A group whose targets a batch took out of the tree has no hit left:
    /// the pointers it tracks are cancelled, as when the content collapses
    /// (`update_listeners`), and a drag it held lets its pointer go. Its
    /// press reports nothing. A group whose target moved still has a hit,
    /// in the target's new place, and keeps its gesture.
    fn cancel_gone_targets(
        &mut self,
        old_hits: &[Rc<dyn HitComponent>],
        old_capture_hits: &[CaptureHit],
    ) {
        let groups_on = |hits: &[Rc<dyn HitComponent>], captures: &[CaptureHit]| {
            let mut groups: Vec<RuntimeListenerGroupHandle> = Vec::new();
            let on_hits = hits
                .iter()
                .filter_map(|hit| hit.as_hit_drawable())
                .flat_map(|hit| hit.listeners.borrow().clone());
            for group in on_hits.chain(captures.iter().map(|capture| capture.group.clone())) {
                if !groups.iter().any(|known| known.ptr_eq(&group)) {
                    groups.push(group);
                }
            }
            groups
        };
        let captures = self
            .input_extras()
            .map(|extras| extras.capture_hits.clone())
            .unwrap_or_default();
        let still_on = groups_on(&self.hit_components, &captures);
        let mut drag_ended = Vec::new();
        for group in groups_on(old_hits, old_capture_hits) {
            if !still_on.iter().any(|kept| kept.ptr_eq(&group)) {
                let group_id = group.identity();
                let tracked = group.with_group(|group| group.tracked_pointer_ids());
                group.with_group(|group| {
                    group.cancel_pointers(Vec2D::default(), 0.0, &mut drag_ended)
                });
                for id in tracked {
                    let owned = self
                        .css_drag_owners
                        .iter()
                        .any(|&(pid, owner)| pid == id && owner == group_id);
                    if owned {
                        self.css_drag_owners
                            .retain(|&(pid, owner)| !(pid == id && owner == group_id));
                        self.drag_holders.retain(|&pid| pid != id);
                    }
                }
            }
        }
        for (pointer_id, _) in drag_ended {
            self.drag_holders.retain(|&pid| pid != pointer_id);
            self.enable_pointer_events(pointer_id);
        }
    }

    /// Fit what the machine holds across a batch to its tree part derived
    /// again: the scroll latch moves to the hit that now scrolls the same
    /// component, or lets go; a CSS drag stays with an owner that is still
    /// here; each claim `rederive_tree_part` took from the machine whose
    /// scope is still in the tree comes back, fitted to the hits now in it,
    /// the one place claims return; and the pointers turned off stay off in
    /// every hit. The focus and semantic events queued for a group no
    /// longer here go.
    fn fit_held_pointers(&mut self, claims: &[PointerClaim]) {
        if let Some(latch) = self.scroll_latch.take() {
            let component = latch.component();
            self.scroll_latch = if self
                .hit_components
                .iter()
                .any(|hit| Rc::ptr_eq(hit, &latch))
            {
                Some(latch)
            } else {
                self.hit_components
                    .iter()
                    .find(|hit| hit.component().ptr_eq(&component) && hit.scroll_gesture_active())
                    .cloned()
            };
        }
        const HOST: usize = usize::MAX;
        let mut owners: std::collections::HashSet<usize> = self
            .hit_components
            .iter()
            .filter_map(|hit| hit.as_hit_drawable())
            .flat_map(|hit| {
                hit.listeners
                    .borrow()
                    .iter()
                    .map(RuntimeListenerGroupHandle::identity)
                    .collect::<Vec<_>>()
            })
            .chain(
                self.hit_components
                    .iter()
                    .map(|hit| Rc::as_ptr(hit) as *const () as usize),
            )
            .collect();
        if let Some(extras) = self.input_extras() {
            owners.extend(
                extras
                    .capture_hits
                    .iter()
                    .map(|capture| capture.group.identity()),
            );
        }
        self.css_drag_owners
            .retain(|(_, owner)| *owner == HOST || owners.contains(owner));
        if !claims.is_empty() {
            let has_exits = self.artboard_has_exits();
            let claims = claims
                .iter()
                .filter(|claim| {
                    claim.scope.is_alive()
                        && !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(
                                &claim.scope,
                            ))
                })
                .map(|claim| {
                    let (hits, capture_groups) = self.claim_reach(&claim.scope);
                    PointerClaim {
                        hits,
                        capture_groups,
                        ..claim.clone()
                    }
                })
                .collect();
            self.ensure_input_extras().pointer_claims = claims;
        }
        let mut pointers: Vec<i32> = claims
            .iter()
            .map(|claim| claim.pointer_id)
            .chain(self.disabled_pointer_ids.iter().copied())
            .collect();
        pointers.sort_unstable();
        pointers.dedup();
        for pointer_id in pointers {
            self.apply_pointer_claims(pointer_id);
        }
        if let Ok(mut extras) =
            std::cell::RefMut::filter_map(self.input_extras.borrow_mut(), Sidecar::get_mut)
        {
            let extras = &mut *extras;
            let focus = &extras.focus_listener_groups;
            extras
                .queued_focus_events
                .retain(|event| focus.iter().any(|group| group.ptr_eq(&event.group)));
            let semantic = &extras.semantic_listener_groups;
            extras
                .queued_semantic_events
                .retain(|event| semantic.iter().any(|group| group.ptr_eq(&event.group)));
        }
    }

    /// The listeners' focus, keyboard, semantic and gamepad groups, each on
    /// its target's data.
    fn derive_listener_groups(&mut self, previous: &mut PreviousTreePart, has_exits: bool) {
        let machine = self.occurrence.clone();
        for listener in self.listener_definitions() {
            if self.listener_has(&listener, ListenerType::Event)
                || self.listener_has(&listener, ListenerType::ViewModel)
            {
                continue;
            }
            if self.listener_has(&listener, ListenerType::Focus)
                || self.listener_has(&listener, ListenerType::Blur)
            {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(focus_data) = target.as_ref().and_then(Self::focus_data_child) {
                    let group = take_kept(&mut previous.focus, |group| {
                        group.with_group(|group| {
                            group.listener() == listener && group.focus_data() == focus_data
                        })
                    })
                    .unwrap_or_else(|| {
                        RuntimeFocusListenerGroupHandle::new(
                            focus_data,
                            listener.clone(),
                            machine.clone(),
                        )
                    });
                    self.ensure_input_extras().focus_listener_groups.push(group);
                }
            }
            if self.listener_has(&listener, ListenerType::Keyboard)
                || self.listener_has(&listener, ListenerType::TextInput)
            {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(focus_data) = target.as_ref().and_then(Self::focus_data_child) {
                    let group = Self::kept_keyboard_group(previous, Some(&listener), &focus_data)
                        .unwrap_or_else(|| {
                            RuntimeKeyboardListenerGroupHandle::new(
                                focus_data,
                                Some(listener.clone()),
                                machine.clone(),
                            )
                        });
                    self.ensure_input_extras()
                        .keyboard_listener_groups
                        .push(group);
                }
            }
            if self.listener_has(&listener, ListenerType::SemanticAction) {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(semantic_data) = target.as_ref().and_then(Self::semantic_data_child) {
                    let group = take_kept(&mut previous.semantic, |group| {
                        group.with_group(|group| {
                            group.listener() == listener && group.semantic_data() == semantic_data
                        })
                    })
                    .unwrap_or_else(|| {
                        RuntimeSemanticListenerGroupHandle::new(
                            semantic_data,
                            listener.clone(),
                            machine.clone(),
                        )
                    });
                    self.ensure_input_extras()
                        .semantic_listener_groups
                        .push(group);
                }
            }
            if self.listener_has(&listener, ListenerType::Gamepad) {
                let target = self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .filter(|target| {
                        !(has_exits
                            && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                    });
                if let Some(focus_data) = target.as_ref().and_then(Self::focus_data_child) {
                    let kept = take_kept(&mut previous.gamepad, |group| {
                        group.with_group_mut(|group| {
                            group.listener().as_ref() == Some(&listener)
                                && group.focus_data() == focus_data
                        })
                    });
                    let group = kept.unwrap_or_else(|| {
                        RuntimeGamepadListenerGroupHandle::new(
                            focus_data,
                            Some(listener.clone()),
                            machine.clone(),
                        )
                    });
                    self.ensure_input_extras()
                        .gamepad_listener_groups
                        .push(group);
                }
            }
        }
    }

    /// The keyboard group of `listener` (none: of a scripted component) on
    /// `focus_data` that the previous tree part made, while it registered
    /// for what a group made now would (`KeyboardRegistration::of`). A
    /// group holds no gesture, so one that registered for other input is
    /// made again; the old one takes its registration back as it drops.
    fn kept_keyboard_group(
        previous: &mut PreviousTreePart,
        listener: Option<&CoreHandle>,
        focus_data: &CoreHandle,
    ) -> Option<RuntimeKeyboardListenerGroupHandle> {
        let registration = KeyboardRegistration::of(listener, focus_data);
        take_kept(&mut previous.keyboard, |group| {
            group.with_group_mut(|group| {
                group.listener().as_ref() == listener
                    && group.focus_data() == *focus_data
                    && group.registration() == registration
            })
        })
    }

    /// The pointer listeners' hits, each listener's group (made once) on
    /// the hits of the target it names, where that target is in the tree.
    fn derive_pointer_hits(
        &mut self,
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        sources: &TreeSources,
        has_exits: bool,
    ) {
        for PointerListener {
            listener,
            group,
            capture,
        } in sources.pointer_listeners.clone()
        {
            let target = self
                .resolve_artboard_object(Self::listener_target_id(&listener))
                .filter(|target| {
                    !(has_exits
                        && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(target))
                });
            if let Some(target) = target.as_ref() {
                if let Some((hit_target, is_layout)) = Self::hit_target_of(target) {
                    if capture {
                        let mut hits = Vec::new();
                        self.add_to_hit_lookup_capture(
                            hit_target,
                            is_layout,
                            hit_lookup,
                            group.clone(),
                            false,
                            has_exits,
                            Some(&mut hits),
                        );
                        let mut depth = 0;
                        let mut parent = component_parent(target);
                        while let Some(current) = parent {
                            depth += 1;
                            parent = component_parent(&current);
                        }
                        for hit in hits {
                            self.ensure_input_extras().capture_hits.push(CaptureHit {
                                hit,
                                group: group.clone(),
                                target: target.clone(),
                                depth,
                                draw_index: 0,
                            });
                        }
                    } else {
                        self.add_to_hit_lookup(
                            hit_target,
                            is_layout,
                            hit_lookup,
                            group.clone(),
                            false,
                            has_exits,
                        );
                    }
                }
            }
            if !capture {
                self.listener_groups.push(group);
            }
        }
    }

    /// What a pointer listener's target, or a pressable element, is hit
    /// through: a box through its hit proxy (and whether it is a box), any
    /// other component through itself, which `add_to_hit_lookup` walks to
    /// the shapes, text runs and images under it.
    fn hit_target_of(target: &CoreHandle) -> Option<(RuntimeDrawableOccurrence, bool)> {
        let is_layout = target
            .with(|target| target.as_layout_component().is_some())
            .unwrap_or(false);
        if !is_layout {
            return Some((RuntimeDrawableOccurrence::Authored(target.clone()), false));
        }
        target
            .with_mut(|target| {
                target
                    .as_layout_component_mut()
                    .and_then(|layout| layout.proxy())
            })
            .flatten()
            .map(|proxy| (proxy, true))
    }

    /// What each component that provides listeners provides: its groups on
    /// their targets' hits, then its own hits.
    fn derive_provided_listeners(
        &mut self,
        objects: &[CoreHandle],
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        previous: &mut PreviousTreePart,
        sources: &mut TreeSources,
        has_exits: bool,
    ) {
        for object in objects {
            if has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(object) {
                continue;
            }
            let Some(provider) = ListenerGroupProvider::from(object) else {
                continue;
            };
            let kept = take_kept(&mut previous.provided, |source| {
                source.provider == *object
                    && source.targets() == provider.targets()
                    && source.listening == provider.listening()
            });
            let source = kept.unwrap_or_else(|| Self::provided_by(object, &provider));
            for (group, targets) in &source.groups {
                for target in targets {
                    self.add_to_hit_lookup(
                        target.component.clone(),
                        target.layout,
                        hit_lookup,
                        group.clone(),
                        target.opaque,
                        has_exits,
                    );
                }
                self.listener_groups.push(group.clone());
            }
            self.hit_components.extend(source.hits.iter().cloned());
            sources.provided.push(source);
        }
    }

    fn provided_by(object: &CoreHandle, provider: &ListenerGroupProvider) -> ProvidedSource {
        let groups = provider
            .listener_groups()
            .into_iter()
            .map(|group_with_targets| {
                let (group, targets) = group_with_targets.into_parts();
                let targets = targets
                    .into_iter()
                    .map(|target| {
                        let component = target.component();
                        let layout = Self::is_layout_hit_target(&component);
                        ProvidedTarget {
                            component,
                            layout,
                            opaque: target.is_opaque(),
                        }
                    })
                    .collect();
                (group, targets)
            })
            .collect();
        ProvidedSource {
            provider: object.clone(),
            groups,
            hits: provider
                .hit_components()
                .into_iter()
                .map(Rc::from)
                .collect(),
            listening: provider.listening(),
        }
    }

    /// A hit for each nested artboard, then for each component list.
    fn derive_hosted_hit_components(
        &mut self,
        previous: &mut PreviousTreePart,
        sources: &mut TreeSources,
        has_exits: bool,
    ) {
        let (nested_artboards, lists) = self
            .artboard_instance
            .with_artboard(|artboard| {
                (
                    artboard.nested_artboards().to_vec(),
                    artboard.artboard_component_lists().to_vec(),
                )
            })
            .expect("a state machine retains its ArtboardInstance");
        let hosts = nested_artboards
            .into_iter()
            .map(|host| (host, true))
            .chain(lists.into_iter().map(|host| (host, false)));
        for (host, nested) in hosts {
            if has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&host) {
                continue;
            }
            let hit = match take_kept(&mut previous.hosted, |(kept, _)| *kept == host) {
                Some((_, hit)) => hit,
                None if nested => Rc::new(HitNestedArtboard {
                    pointers_off: HostedPointersOff::default(),
                    component: host.clone(),
                }),
                None => Rc::new(HitComponentList {
                    component: host.clone(),
                    pointers_off: HostedPointersOff::default(),
                }),
            };
            sources.hosted.push((host, hit.clone()));
            self.hit_components.push(hit);
        }
    }

    pub fn serve_text_style(&mut self, text: &CoreHandle, style: &TextStyleReferenceHandle) {
        self.serve_text_style_weak(text, &style.downgrade());
    }

    pub fn serve_text_style_weak(&mut self, text: &CoreHandle, style: &TextStyleReferenceWeak) {
        if let Some(artboard) = self.artboard_instance.upgrade()
            && (self.follows_tree || artboard.records_served_text_styles())
        {
            artboard.record_served_text_style(
                self.occurrence.weak_instance(),
                text.clone(),
                style.clone(),
            );
        }
        self.push_served_hit(text, style);
        self.host_space_pointers = true;
    }

    /// The hit of a text style served to `text`, on the pointer listeners'
    /// groups whose target is not in this artboard.
    fn push_served_hit(&mut self, text: &CoreHandle, style: &TextStyleReferenceWeak) {
        let mut hit_runs: Option<HitTextStyleTarget> = None;
        for group in &self.listener_groups {
            let Some(listener) = group.with_group(|group| group.listener_handle()) else {
                continue;
            };
            if !listener
                .with(super::state_machine_listener::has_pointer_listeners)
                .unwrap_or(false)
                || self
                    .resolve_artboard_object(Self::listener_target_id(&listener))
                    .is_some()
            {
                continue;
            }
            let hit = hit_runs.get_or_insert_with(|| {
                let mut hit = HitDrawable::new(
                    RuntimeDrawableOccurrence::Authored(text.clone()),
                    RuntimeDrawableOccurrence::Authored(text.clone()),
                    false,
                    true,
                    true,
                );
                hit.text_style = Some(style.clone());
                hit
            });
            hit.add_listener(group.clone());
        }
        if let Some(hit) = hit_runs {
            self.hit_components.push(Rc::new(hit));
        }
    }

    fn derive_text_style_runs(&mut self, objects: &[CoreHandle], has_exits: bool) {
        for component in objects.iter().filter(|owner| {
            !(has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(owner))
                && owner
                    .with(|owner| {
                        owner
                            .as_text()
                            .is_some_and(|text| text.may_have_listening_runs())
                    })
                    .unwrap_or(false)
        }) {
            self.hit_components.push(Rc::new(HitTextStyleRuns {
                component: component.clone(),
            }));
        }
    }

    /// Each text input's group on a hit of its own. Answers each text
    /// input with the place of its hit, where a pressable one's press group
    /// goes too (`derive_presses`).
    fn derive_text_inputs(
        &mut self,
        objects: &[CoreHandle],
        previous: &mut PreviousTreePart,
        sources: &mut TreeSources,
        has_exits: bool,
    ) -> Vec<(CoreHandle, usize)> {
        let mut hits = Vec::new();
        for text_input in objects
            .iter()
            .filter(|object| {
                !(has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(object))
                    && object
                        .with(|object| object.as_text_input().is_some())
                        .unwrap_or(false)
            })
            .cloned()
        {
            let group = match take_kept(&mut previous.text_inputs, |(kept, _)| *kept == text_input)
            {
                Some((_, group)) => group,
                None => RuntimeListenerGroupHandle::new(Box::new(crate::mechanical_port::source::animation::text_input_listener_group::TextInputListenerGroup::new(text_input.clone()))),
            };
            sources
                .text_inputs
                .push((text_input.clone(), group.clone()));
            let mut hit = HitDrawable::new(
                RuntimeDrawableOccurrence::Authored(text_input.clone()),
                RuntimeDrawableOccurrence::Authored(text_input.clone()),
                true,
                true,
                true,
            );
            hit.add_listener(group.clone());
            hits.push((text_input, self.hit_components.len()));
            self.hit_components.push(Rc::new(hit));
            self.listener_groups.push(group);
        }
        hits
    }

    /// Pre-#1557 scripted object and scripted input initialization run by `new`.
    fn initialize_scripted_objects_direct(&mut self, has_exits: bool) {
        let scripted_objects = self
            .machine
            .with_downcast::<StateMachine, _>(StateMachine::scripted_objects)
            .unwrap_or_default();
        if !scripted_objects.is_empty() {
            self.ensure_scripting()
                .objects
                .reserve(scripted_objects.len());
        }
        for source in scripted_objects {
            let mut host = ScriptUpdateRequestHost::default();
            let clone = if source.is_type_of(crate::mechanical_port::source::generated::animation::scripted_listener_action_base::ScriptedListenerActionBase::TYPE_KEY) {
                crate::mechanical_port::source::animation::scripted_listener_action::ScriptedListenerAction::clone_scripted_occurrence(&source, &mut self.data_bind_container, &mut host)
            } else if source.is_type_of(crate::source::generated::scripted::scripted_interpolator_base::ScriptedInterpolatorBase::TYPE_KEY) {
                crate::source::scripted::scripted_interpolator::ScriptedInterpolator::clone_scripted_occurrence(&source, |bind| self.data_bind_container.add_data_bind(bind))
            } else {
                crate::mechanical_port::source::animation::scripted_transition_condition::ScriptedTransitionCondition::clone_scripted_occurrence(&source, &mut self.data_bind_container, &mut host)
            }.expect("a state-machine scripted definition has a concrete clone owner");
            if host.take_requested() {
                ScriptedObject::apply_update_request(&clone);
            }
            self.ensure_scripting().objects.push((source, clone));
        }
        let context = self
            .artboard_instance
            .with_artboard(|artboard| artboard.data_context())
            .flatten();
        for (_, object) in self
            .scripting
            .get()
            .into_iter()
            .flat_map(|scripting| &scripting.objects)
        {
            object.with_mut(|object| {
                if let Some(object) = object.as_scripted_object_mut() {
                    object.set_data_context(context.clone());
                }
            });
        }
        self.init_scripted_objects();
        for object in self
            .artboard_instance
            .with_artboard(|artboard| {
                artboard
                    .objects()
                    .iter()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("a state machine retains its ArtboardInstance")
        {
            if has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&object) {
                continue;
            }
            let Some((wants_keyboard, wants_gamepad)) = object
                .with(|object| {
                    object.as_container_component()?;
                    let scripted = object.as_scripted_object()?;
                    Some((
                        scripted.wants_keyboard_input() || scripted.wants_text_input(),
                        object.as_scripted_drawable().is_some()
                            && (scripted.wants_gamepad_connect()
                                || scripted.wants_gamepad_disconnect()
                                || scripted.wants_gamepad_event()),
                    ))
                })
                .flatten()
            else {
                continue;
            };
            if wants_keyboard {
                if let Some(focus_data) = Self::focus_data_child(&object) {
                    let group = RuntimeKeyboardListenerGroupHandle::new(
                        focus_data,
                        None,
                        self.occurrence.clone(),
                    );
                    self.ensure_input_extras()
                        .keyboard_listener_groups
                        .push(group);
                }
            }
            if wants_gamepad {
                self.ensure_input_extras()
                    .gamepad_scripted_drawables
                    .push(object);
            }
        }
    }

    /// The scripted components' keyboard groups and gamepad drawables.
    fn derive_scripted_input_groups(
        &mut self,
        objects: &[CoreHandle],
        previous: &mut PreviousTreePart,
        has_exits: bool,
    ) {
        for object in objects.iter().cloned() {
            if has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&object) {
                continue;
            }
            let Some((wants_keyboard, wants_gamepad)) = object
                .with(|object| {
                    object.as_container_component()?;
                    let scripted = object.as_scripted_object()?;
                    Some((
                        scripted.wants_keyboard_input() || scripted.wants_text_input(),
                        object.as_scripted_drawable().is_some()
                            && (scripted.wants_gamepad_connect()
                                || scripted.wants_gamepad_disconnect()
                                || scripted.wants_gamepad_event()),
                    ))
                })
                .flatten()
            else {
                continue;
            };
            if wants_keyboard {
                if let Some(focus_data) = Self::focus_data_child(&object) {
                    let group = Self::kept_keyboard_group(previous, None, &focus_data)
                        .unwrap_or_else(|| {
                            RuntimeKeyboardListenerGroupHandle::new(
                                focus_data,
                                None,
                                self.occurrence.clone(),
                            )
                        });
                    self.ensure_input_extras()
                        .keyboard_listener_groups
                        .push(group);
                }
            }
            if wants_gamepad {
                self.ensure_input_extras()
                    .gamepad_scripted_drawables
                    .push(object);
            }
        }
    }

    /// Our layer (UNIV-7709, UNIV-8082): derive press groups at bind time only
    /// when the artboard's loaded tree already holds a `pressable`
    /// `LayoutCssStyle` record, storing the machine's `TreeSources` on
    /// `Artboard::command_tree`. Files without `LayoutCssStyle` records return
    /// immediately with zero allocation and leave `CommandTree` and
    /// `TreeSources` absent (`follows_tree()` false).
    fn initialize_presses(
        &mut self,
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        has_exits: bool,
    ) {
        let Some(artboard) = self.artboard_instance.upgrade() else {
            return;
        };
        let holds_pressable = artboard.holds_pressable();
        if !holds_pressable {
            return;
        }
        let mut sources_slot = None;
        let sources = self.ensure_tree_sources(&mut sources_slot);
        let objects: Vec<CoreHandle> = artboard
            .with_artboard(|artboard| artboard.objects().iter().flatten().cloned().collect());
        let text_input_hits: Vec<(CoreHandle, usize)> = self
            .hit_components
            .iter()
            .enumerate()
            .filter_map(|(index, hit)| {
                let handle = hit.component().authored_handle()?;
                let is_text_input = handle
                    .with(|object| object.as_text_input().is_some())
                    .unwrap_or(false);
                is_text_input.then_some((handle, index))
            })
            .collect();
        let mut previous = PreviousTreePart::default();
        self.derive_presses(
            &objects,
            hit_lookup,
            &text_input_hits,
            &mut previous,
            sources,
            has_exits,
        );
        artboard.store_following_machine_sources(
            self.occurrence.weak_instance(),
            sources_slot.expect("ensure_tree_sources allocated"),
        );
    }

    /// Our layer (UNIV-7709): each pressable element's press group
    /// (animation/press_group.rs), in table order, kept by its element. It
    /// goes on the hit a pointer listener on the element has, opaque, as the
    /// compiler makes every press target, so it bubbles and blocks by
    /// today's rules (docs/CSS_LAYOUT.md, 4.8); a pressable text input's goes
    /// on its field's own hit. The element's semantic data, if it has one,
    /// takes a registration for a screen reader's tap, and a pressable text
    /// input's focus data a keyboard group for its change and submit.
    fn derive_presses(
        &mut self,
        objects: &[CoreHandle],
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        text_input_hits: &[(CoreHandle, usize)],
        previous: &mut PreviousTreePart,
        sources: &mut TreeSources,
        has_exits: bool,
    ) {
        let queued_semantic_presses = sources.queued_semantic_presses.clone();
        for record in objects {
            let Some(element) =
                crate::mechanical_port::source::animation::press_group::pressable_element(record)
            else {
                continue;
            };
            if has_exits && LayoutComponent::is_within_leaving_or_sleeping_in_artboard(&element) {
                continue;
            }
            let group = take_kept(&mut previous.presses, |(kept, _)| *kept == element)
                .map(|(_, group)| group)
                .unwrap_or_else(|| PressGroup::new(element.clone()));
            let field_hit = text_input_hits
                .iter()
                .find(|(field, _)| *field == element)
                .map(|(_, index)| *index);
            if let Some(index) = field_hit {
                if let Some(hit) = self.hit_components[index].as_hit_drawable() {
                    hit.add_press_group(group.clone());
                }
            } else if let Some((hit_target, is_layout)) = Self::hit_target_of(&element) {
                let mut hits = Vec::new();
                self.add_to_hit_lookup_capture(
                    hit_target,
                    is_layout,
                    hit_lookup,
                    group.clone(),
                    false,
                    has_exits,
                    Some(&mut hits),
                );
                for hit in hits {
                    if let Some(drawable) = hit.as_hit_drawable() {
                        drawable.add_press_group(group.clone());
                    }
                }
            }
            self.listener_groups.push(group.clone());
            sources.presses.push((element.clone(), group));
            if let Some(semantic_data) = Self::semantic_data_child(&element) {
                let registration = PressSemantic::new(
                    semantic_data,
                    element.clone(),
                    queued_semantic_presses.clone(),
                    self.occurrence.clone(),
                );
                sources.press_semantics.push(registration);
            }
            if field_hit.is_some()
                && let Some(focus_data) = Self::focus_data_child(&element)
            {
                let group =
                    Self::kept_keyboard_group(previous, None, &focus_data).unwrap_or_else(|| {
                        RuntimeKeyboardListenerGroupHandle::new(
                            focus_data,
                            None,
                            self.occurrence.clone(),
                        )
                    });
                self.ensure_input_extras()
                    .keyboard_listener_groups
                    .push(group);
            }
        }
    }

    /// Our layer (UNIV-7709): a press group's press ended as a tap
    /// (`PressGroup::process_event`). Reported unless a scroll took the
    /// press (`record_scroll_taken`): it is then no tap.
    pub(crate) fn press_tapped(&mut self, element: &CoreHandle, pointer_id: i32) {
        if self.scroll_taken_presses.contains(&pointer_id) {
            return;
        }
        self.report_tap(element);
    }

    /// A pressable element's tap, from a finger or a screen reader alike:
    /// none for a leaving element, which takes no press as the artboard's
    /// hit walk skips it (`Artboard::hit_test`), or while its semantic data
    /// or an ancestor's is disabled or hidden (`activation_allowed`).
    fn report_tap(&mut self, element: &CoreHandle) {
        if !element.is_alive()
            || crate::mechanical_port::source::layout_component::LayoutComponent::is_within_leaving_or_sleeping_in_artboard(element)
            || !Self::activation_allowed(Some(element.clone()))
        {
            return;
        }
        self.report_press(element, PressKind::Tap, None);
    }

    /// Our layer (UNIV-7709): a pressable text input's change or submit,
    /// with its whole text as it stands now; the player step's
    /// `FieldTextWindow` bounds the copy, as for an event's field text.
    pub(crate) fn report_field_press(&mut self, field: &CoreHandle, kind: PressKind) {
        let text = field
            .with(|field| {
                field
                    .as_text_input()
                    .map(|field| FieldTextWindow::copy(field.base.text()))
            })
            .flatten()
            .flatten();
        self.report_press(field, kind, text);
    }

    /// One press, named as a command names `element` in this machine's
    /// artboard instance; none for an element no longer in its table.
    fn report_press(&mut self, element: &CoreHandle, kind: PressKind, text: Option<FieldText>) {
        if !self.follows_tree {
            return;
        }
        let Some(artboard) = self.artboard_instance.upgrade() else {
            return;
        };
        artboard.push_machine_press_report(&self.occurrence.weak_instance(), element, kind, text);
    }

    /// Our layer (UNIV-7709, UNIV-7944): what the pressable elements took
    /// since the last read, with each report's monotonic commit sequence so
    /// the page walk can merge presses from hosted instances in order.
    pub(crate) fn take_sequenced_presses(&mut self) -> Vec<(u64, PressReport)> {
        if !self.follows_tree {
            return Vec::new();
        }
        let Some(artboard) = self.artboard_instance.upgrade() else {
            return Vec::new();
        };
        let weak = self.occurrence.weak_instance();
        let queued = artboard.take_machine_queued_semantic_presses(&weak);
        for element in queued {
            self.report_tap(&element);
        }
        artboard.take_machine_press_reports(&weak)
    }

    /// Our layer (UNIV-7709): what the pressable elements took since the
    /// last read, in the order they took it; a screen reader's taps queued
    /// since then are reported now, after the pointers'.
    pub fn take_presses(&mut self) -> Vec<PressReport> {
        self.take_sequenced_presses()
            .into_iter()
            .map(|(_, report)| report)
            .collect()
    }

    fn add_to_hit_lookup(
        &mut self,
        target: RuntimeDrawableOccurrence,
        is_layout_component: bool,
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        listener_group: RuntimeListenerGroupHandle,
        is_opaque: bool,
        has_exits: bool,
    ) {
        self.add_to_hit_lookup_capture(
            target,
            is_layout_component,
            hit_lookup,
            listener_group,
            is_opaque,
            has_exits,
            None,
        );
    }

    fn add_to_hit_lookup_capture(
        &mut self,
        target: RuntimeDrawableOccurrence,
        is_layout_component: bool,
        hit_lookup: &mut HashMap<RuntimeDrawableOccurrence, usize>,
        listener_group: RuntimeListenerGroupHandle,
        is_opaque: bool,
        has_exits: bool,
        mut capture_hits: Option<&mut Vec<Rc<dyn HitComponent>>>,
    ) {
        if has_exits && LayoutComponent::drawable_is_within_leaving_or_sleeping_in_artboard(&target)
        {
            return;
        }
        if is_layout_component {
            let index = if let Some(&index) = hit_lookup.get(&target) {
                index
            } else {
                let hit = HitDrawable::new(target.clone(), target.clone(), is_opaque, false, true);
                let index = self.hit_components.len();
                self.hit_components.push(Rc::new(hit));
                hit_lookup.insert(target, index);
                index
            };
            let drawable = self.hit_components[index].as_hit_drawable();
            if let Some(drawable) = drawable {
                if let Some(hits) = capture_hits.as_mut() {
                    hits.push(self.hit_components[index].clone());
                } else {
                    drawable.add_listener(listener_group);
                }
                drawable
                    .is_opaque
                    .set(drawable.is_opaque.get() || is_opaque);
            }
            return;
        }
        let Some(authored_target) = target.authored_handle() else {
            return;
        };
        let (is_shape, is_text_run, is_image) = authored_target
            .with(|target| {
                (
                    target.as_shape().is_some(),
                    target.as_text_value_run().is_some(),
                    target
                        .as_any()
                        .downcast_ref::<crate::source::shapes::image::Image>()
                        .is_some_and(|image| image.is_pointer_target()),
                )
            })
            .expect("a hit target retains its authored owner");
        if is_shape || is_text_run || is_image {
            let index = if let Some(&index) = hit_lookup.get(&target) {
                index
            } else {
                let drawable = if is_text_run {
                    let text = authored_target
                        .with(|target| target.as_text_value_run()?.text_component())
                        .flatten()
                        .expect("a text run hit target retains its Text");
                    // Upstream `state_machine_instance.cpp:4209`. Not through a
                    // borrow of the Text: a clean Text's dirt reaches its
                    // styles, whose dirt marks the Text's shape again, which
                    // panicked for a machine bound after a frame (UNIV-7709).
                    crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(
                        text,
                    )
                    .add_dirt(ComponentDirt::PATH, true);
                    let text = authored_target
                        .with(|target| target.as_text_value_run()?.text_component())
                        .flatten()
                        .expect("a text run hit target retains its Text after dirt");
                    RuntimeDrawableOccurrence::Authored(text)
                } else if is_image {
                    target.clone()
                } else {
                    authored_target.with_mut(|target| {
                        target.as_shape_mut().expect("a shape hit target retains its Shape")
                            .add_flags(crate::mechanical_port::source::shapes::path_flags::PathFlags::NEVER_DEFER_UPDATE);
                        target.component_add_dirt(ComponentDirt::PATH, true);
                    });
                    target.clone()
                };
                let hit = HitDrawable::new(drawable, target.clone(), false, true, true);
                if is_text_run {
                    authored_target.with_mut(|target| {
                        target
                            .as_text_value_run_mut()
                            .expect("a text run hit target retains its run")
                            .set_is_hit_target(true);
                    });
                }
                let index = self.hit_components.len();
                self.hit_components.push(Rc::new(hit));
                hit_lookup.insert(target, index);
                index
            };
            if let Some(drawable) = self.hit_components[index].as_hit_drawable() {
                if let Some(hits) = capture_hits.as_mut() {
                    hits.push(self.hit_components[index].clone());
                } else {
                    drawable.add_listener(listener_group);
                }
            }
            return;
        }
        if let Some(children) = authored_target
            .with(|target| {
                target
                    .as_container_component()
                    .map(|container| container.children().to_vec())
            })
            .flatten()
        {
            for child in children {
                let is_layout = child
                    .with(|child| child.as_layout_component().is_some())
                    .unwrap_or(false);
                self.add_to_hit_lookup_capture(
                    RuntimeDrawableOccurrence::Authored(child),
                    is_layout,
                    hit_lookup,
                    listener_group.clone(),
                    is_opaque,
                    has_exits,
                    capture_hits.as_deref_mut(),
                );
            }
        }
    }

    fn normalize_pointer_position(&self, mut position: Vec2D) -> (Vec2D, bool) {
        let collapsed = !self.map_to_content_space(&mut position, None);
        (position, collapsed)
    }

    fn map_to_content_space(&self, position: &mut Vec2D, delta: Option<&mut Vec2D>) -> bool {
        if self.host_space_pointers {
            return true;
        }
        self.artboard_instance
            .with_artboard(|artboard| {
                if artboard.frame_origin() {
                    *position = *position - artboard.content_origin();
                }
                if artboard.has_self_transform() {
                    let mut inverse =
                        crate::mechanical_port::source::math::mat2d::Mat2D::identity();
                    if !artboard.self_transform().invert(&mut inverse) {
                        return false;
                    }
                    *position = inverse * *position;
                    if let Some(delta) = delta {
                        *delta = inverse * *delta - inverse * Vec2D::default();
                    }
                }
                true
            })
            .expect("a state machine retains its ArtboardInstance")
    }

    pub fn pointer_scroll(
        &mut self,
        mut position: Vec2D,
        event: &ScrollEvent,
        timestamp: f32,
        pointer_id: i32,
    ) -> HitResult {
        self.drain_deferred_gesture_cancel();
        let mut mapped = *event;
        if !self.map_to_content_space(&mut position, Some(&mut mapped.delta)) {
            self.cancel_scroll();
            return HitResult::None;
        }
        if self
            .scroll_latch
            .as_ref()
            .is_some_and(|target| !target.scroll_gesture_active())
        {
            self.scroll_latch = None;
        }
        let mut target = self.scroll_latch.clone();
        let mut result = HitResult::None;
        if let Some(target) = &target {
            result = target.process_scroll(position, &mapped, timestamp, pointer_id);
        } else {
            let mut reach = ScrollReach::default();
            for hit in &self.hit_components {
                if !reach.reaches(hit.as_ref()) {
                    continue;
                }
                if hit.wants_scroll(position, &mapped) {
                    result = hit.process_scroll(position, &mapped, timestamp, pointer_id);
                    if result != HitResult::None {
                        target = Some(hit.clone());
                        break;
                    }
                }
                if !reach.past(hit.as_ref(), position) {
                    break;
                }
            }
        }
        self.scroll_latch = target.filter(|target| target.scroll_gesture_active());
        result
    }

    pub fn wants_scroll(&mut self, mut position: Vec2D, event: &ScrollEvent) -> bool {
        if self.has_scroll_latch() {
            return true;
        }
        let mut mapped = *event;
        if !self.map_to_content_space(&mut position, Some(&mut mapped.delta)) {
            return false;
        }
        let mut reach = ScrollReach::default();
        for hit in &self.hit_components {
            if !reach.reaches(hit.as_ref()) {
                continue;
            }
            if hit.wants_scroll(position, &mapped) {
                return true;
            }
            if !reach.past(hit.as_ref(), position) {
                return false;
            }
        }
        false
    }

    pub fn has_scroll_target_at(&mut self, mut position: Vec2D) -> bool {
        if self.has_scroll_latch() {
            return true;
        }
        if !self.map_to_content_space(&mut position, None) {
            return false;
        }
        let mut reach = ScrollReach::default();
        for hit in &self.hit_components {
            if !reach.reaches(hit.as_ref()) {
                continue;
            }
            if hit.has_scroll_target(position) {
                return true;
            }
            if !reach.past(hit.as_ref(), position) {
                return false;
            }
        }
        false
    }

    pub fn scroll_occluded_at(&mut self, mut position: Vec2D) -> bool {
        if !self.map_to_content_space(&mut position, None) {
            return false;
        }
        for hit in &self.hit_components {
            if hit.occludes_scroll(position) {
                return true;
            }
        }
        false
    }

    pub fn listens_to_button_at(&mut self, mut position: Vec2D, button: PointerButton) -> bool {
        if !self.map_to_content_space(&mut position, None) {
            return false;
        }
        if let Some(extras) = self.input_extras() {
            for capture in &extras.capture_hits {
                if capture.hit.hit_test(position)
                    && capture
                        .group
                        .with_group(|g| g.listener_handle())
                        .is_some_and(|listener| {
                            listener
                                .with(|listener| {
                                    listener
                                        .state_machine_listener_listens_to_button(button)
                                        .unwrap_or(false)
                                })
                                .unwrap_or(false)
                        })
                {
                    return true;
                }
            }
        }
        // As a press bubbles (update_listeners): the CSS boxes a hit is in
        // answer whatever their own geometry, and past an occluding hit only
        // the boxes it is in still answer.
        let mut bubbled_to: Vec<CoreHandle> = Vec::new();
        let mut opaque_in: Option<Vec<CoreHandle>> = None;
        for hit in &self.hit_components {
            if let Some(boxes) = &opaque_in
                && bubbled_hit(hit.as_ref(), boxes).is_none()
            {
                continue;
            }
            let bubbled = bubbled_hit(hit.as_ref(), &bubbled_to);
            let listens = match bubbled {
                Some(hit) => hit.listens_to_button(position, button, true),
                None => hit.listens_to_button_at(position, button),
            };
            if listens {
                return true;
            }
            let around = css_boxes_around(hit.as_ref());
            if !around.is_empty() && (bubbled.is_some() || hit.hit_test(position)) {
                for container in &around {
                    if !bubbled_to.contains(container) {
                        bubbled_to.push(container.clone());
                    }
                }
            }
            if hit.occludes_pointer(position) {
                if around.is_empty() {
                    return false;
                }
                opaque_in = Some(around);
            }
        }
        false
    }

    /// A host machine's drag handler took `pointer_id`'s drag: every drag
    /// handler here lets it go, translated or CSS, and none takes it until
    /// the press ends (docs/CSS_LAYOUT.md, 4.5).
    pub(crate) fn yield_css_drag(&mut self, pointer_id: i32, position: Vec2D, timestamp: f32) {
        const HOST: usize = usize::MAX;
        self.css_drag_owners.retain(|&(id, _)| id != pointer_id);
        self.css_drag_owners.push((pointer_id, HOST));
        for component in self.hit_components.clone() {
            let Some(hit) = component.as_hit_drawable() else {
                component.yield_drag(pointer_id, position, timestamp);
                continue;
            };
            for listener in hit.listeners.borrow().clone() {
                if listener.with_group(|listener| listener.takes_drag()) {
                    listener.with_group(|listener| {
                        listener.cancel_pointer(pointer_id, position, timestamp)
                    });
                }
            }
        }
    }

    /// Whether a drag handler holds `pointer_id`'s drag (docs/CSS_LAYOUT.md,
    /// 4.5): a CSS one owns it, or a handler took the press's gesture.
    pub(crate) fn holds_css_drag(&self, pointer_id: i32) -> bool {
        self.css_drag_owners.iter().any(|&(id, _)| id == pointer_id)
            || self.drag_holders.contains(&pointer_id)
    }

    /// A handler here took `pointer_id`'s press gesture (it answered
    /// Scroll), which a host machine's CSS drag handlers leave alone.
    fn hold_drag(&mut self, pointer_id: i32) {
        if !self.drag_holders.contains(&pointer_id) {
            self.drag_holders.push(pointer_id);
        }
    }

    /// Our layer (UNIV-7604): claim the pressed look for the innermost
    /// pressable during the current `Down` event.
    pub(crate) fn claim_press_look(&mut self) -> bool {
        if self.press_look_claimed {
            return false;
        }
        self.press_look_claimed = true;
        true
    }

    pub(crate) fn note_press_look_claimed(&mut self) {
        self.press_look_claimed = true;
    }

    pub(crate) fn press_look_claimed(&self) -> bool {
        self.press_look_claimed
    }

    /// A CSS scroll here took `pointer_id`'s press as its drag started: the
    /// press is no longer a tap (docs/CSS_LAYOUT.md, 4.5). The host reads it
    /// from the root machine with [`Self::take_scroll_taken`].
    /// A press is recorded once until it ends.
    pub(crate) fn record_scroll_taken(&mut self, pointer_id: i32) {
        if self.scroll_taken_presses.contains(&pointer_id) {
            return;
        }
        self.scroll_taken_presses.push(pointer_id);
        self.scroll_taken.push(pointer_id);
        // Release any press group holding this pointer so its pressed look
        // eases back immediately even when the scroll lives in a hosted child.
        for group in &self.listener_groups {
            group.with_group(|group| {
                if group.press_element().is_some() {
                    group.cancel_pointer(pointer_id, Vec2D::default(), 0.0);
                }
            });
        }
    }

    /// The pointers a CSS scroll took since the last read, here or in a
    /// machine this one hosts, each once, in the order they were taken.
    /// They are kept until the next new frame's advance, so a host that
    /// never reads them holds only one frame's.
    pub fn take_scroll_taken(&mut self) -> Vec<i32> {
        std::mem::take(&mut self.scroll_taken)
    }

    fn take_scroll_taken_into(&mut self, taken: &mut Vec<i32>) {
        taken.append(&mut self.scroll_taken);
    }

    /// Record a committed swipe from a CSS `DragSource` on pointer lift,
    /// stamped with a monotonic sequence number so swipes gathered across
    /// root, nested artboard, and list-row machines stay in lift order.
    pub(crate) fn record_swipe(&mut self, report: crate::drag_source::SwipeReport) {
        static NEXT_HOST_SWIPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let sequence = NEXT_HOST_SWIPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.ensure_input_extras().swipes.push((sequence, report));
    }

    /// Drain swipes committed on this machine with their commit sequence.
    pub(crate) fn take_sequenced_swipes(&mut self) -> Vec<(u64, crate::drag_source::SwipeReport)> {
        self.input_extras
            .borrow_mut()
            .get_mut()
            .map(|extras| std::mem::take(&mut extras.swipes))
            .unwrap_or_default()
    }

    /// The swipes committed on this machine since the last read, in the order
    /// they committed. Kept until the next new frame's advance so an unread
    /// frame does not grow.
    pub fn take_swipes(&mut self) -> Vec<crate::drag_source::SwipeReport> {
        self.take_sequenced_swipes()
            .into_iter()
            .map(|(_, report)| report)
            .collect()
    }

    /// Whether a drag handler other than `owner` owns `pointer_id`'s drag in
    /// CSS content (docs/CSS_LAYOUT.md, 4.5).
    pub(crate) fn css_drag_owned_by_other(&self, pointer_id: i32, owner: usize) -> bool {
        self.css_drag_owners
            .iter()
            .any(|&(id, held)| id == pointer_id && held != owner)
    }

    /// `owner`, the innermost drag handler to start on `pointer_id`, takes
    /// its drag in CSS content (docs/CSS_LAYOUT.md, 4.5): every other CSS
    /// drag handler tracking the pointer lets it go.
    pub(crate) fn claim_css_drag(
        &mut self,
        pointer_id: i32,
        owner: usize,
        position: Vec2D,
        timestamp: f32,
    ) {
        self.css_drag_owners.retain(|&(id, _)| id != pointer_id);
        self.css_drag_owners.push((pointer_id, owner));
        for component in self.hit_components.clone() {
            let Some(hit) = component.as_hit_drawable() else {
                // A nested machine's handlers let it go too, unless the
                // drag is theirs.
                if Rc::as_ptr(&component) as *const () as usize != owner {
                    component.yield_drag(pointer_id, position, timestamp);
                }
                continue;
            };
            if !hit.in_css {
                continue;
            }
            for listener in hit.listeners.borrow().clone() {
                if listener.identity() != owner
                    && listener.with_group(|listener| listener.takes_drag())
                {
                    listener.with_group(|listener| {
                        listener.cancel_pointer(pointer_id, position, timestamp)
                    });
                }
            }
        }
    }

    pub fn cancel_scroll(&mut self) {
        if let Some(target) = &self.scroll_latch {
            target.cancel_scroll();
            self.scroll_latch = None;
        }
    }

    pub fn has_scroll_latch(&mut self) -> bool {
        if self
            .scroll_latch
            .as_ref()
            .is_some_and(|target| !target.scroll_gesture_active())
        {
            self.scroll_latch = None;
        }
        self.scroll_latch.is_some()
    }

    fn update_listeners(
        &mut self,
        position: Vec2D,
        hit_type: ListenerType,
        pointer_id: i32,
        timestamp: f32,
        button: PointerButton,
    ) -> HitResult {
        self.drain_deferred_gesture_cancel();
        #[cfg(feature = "test-support")]
        crate::hosted_scene::record_walk(crate::hosted_scene::Walk::Hit);
        // Nuxie: upstream sorts its hits into paint order only as it
        // advances, and an artboard first sorts its draw order in the
        // update after a machine's first advance. Input before the next
        // advance (the first frame after a mount, or after a draw order
        // change) would meet the hits in the order they were made. In CSS
        // content a press target is opaque (docs/CSS_LAYOUT.md, 4.5), so a
        // control made first would take a press meant for what draws above
        // it, such as a text field inside it.
        self.sort_hits_to_draw_order();

        let host_position = position;
        let press_focus_manager = if hit_type == ListenerType::Down
            && button == PointerButton::Primary
            && self
                .artboard_instance
                .with_artboard(|artboard| artboard.is_root())
                .unwrap_or(false)
        {
            self.focus_manager()
        } else {
            None
        };
        if let Some(manager) = &press_focus_manager {
            manager.with_focus_manager_mut(FocusManager::press_began);
        }
        let capture_result = if !self.host_dispatching.get()
            && !self.capture_run_by_host
            && Self::live_capture_machines() != 0
            && self.tree_has_capture_listeners()
        {
            self.capture_pointer(
                position,
                if self.in_pointer_miss && is_missable_event(hit_type) {
                    ListenerType::Exit
                } else {
                    hit_type
                },
                pointer_id,
                timestamp,
                button,
            )
        } else {
            HitResult::None
        };
        let (position, contents_collapsed) = self.normalize_pointer_position(position);
        for group in &self.listener_groups {
            group.with_group(|group| group.reset(pointer_id));
        }
        let hit_components = self.hit_components.clone();
        let mut drag_ended = Vec::new();
        if contents_collapsed {
            for group in &self.listener_groups {
                group.with_group(|group| {
                    group.cancel_pointers(position, timestamp, &mut drag_ended)
                });
            }
        } else {
            for component in &hit_components {
                component.prepare_event(position, hit_type, pointer_id);
            }
        }
        let mut hit_something = false;
        let mut hit_opaque = false;
        // A new press starts a new drag (docs/CSS_LAYOUT.md, 4.5).
        if hit_type == ListenerType::Down {
            self.press_look_claimed = false;
            self.css_drag_owners.retain(|&(id, _)| id != pointer_id);
            self.drag_holders.retain(|&id| id != pointer_id);
            self.scroll_taken_presses.retain(|&id| id != pointer_id);
        }
        // An event bubbles from a hit to the CSS boxes it is in, which hear
        // it whatever their own geometry, deepest first. An opaque hit blocks
        // what is behind it except those boxes (docs/CSS_LAYOUT.md, 4.5).
        // Translated content keeps Rive's blocking.
        let mut bubbled_to: Vec<CoreHandle> = Vec::new();
        let mut opaque_in: Vec<CoreHandle> = Vec::new();
        for component in &hit_components {
            // A hit whose listeners skip this event still bubbles it to the
            // CSS boxes around it that hear the pointer move.
            let mut hovered_quietly = false;
            let result = match component.as_hit_drawable() {
                Some(hit) => {
                    let bubbled = bubbled_hit(component.as_ref(), &bubbled_to).is_some();
                    let reached =
                        !hit_opaque || bubbled_hit(component.as_ref(), &opaque_in).is_some();
                    let can_hit = !self.in_pointer_miss && reached && !contents_collapsed;
                    let result = hit.process_listeners(
                        self, position, hit_type, can_hit, bubbled, timestamp, pointer_id, button,
                    );
                    // A press always bubbles; a move only to boxes that hear
                    // moves, so a hit with no hover listener costs a move no
                    // hit test, unless it is opaque, which never early outs.
                    hovered_quietly = result == HitResult::None
                        && can_hit
                        && hit_type != ListenerType::Exit
                        && hit.early_outs(hit_type)
                        && !hit.css_boxes_around.is_empty()
                        && (matches!(hit_type, ListenerType::Down | ListenerType::Up)
                            || hit
                                .css_boxes_around
                                .iter()
                                .any(|container| self.css_hover_boxes.contains(container)))
                        && hit.hit_test(position);
                    result
                }
                None => {
                    // A machine under an opaque hit in CSS content misses the
                    // pointer, as a listener here does: its hover clears and a
                    // drag it holds goes on (docs/CSS_LAYOUT.md, 4.5).
                    // Translated content keeps Rive's exit.
                    let missing = self.in_pointer_miss;
                    self.in_pointer_miss = missing
                        || (hit_opaque
                            && crate::css_layout::pointer::in_css(&component.component()));
                    let result = component.process_event(
                        self,
                        position,
                        hit_type,
                        !self.in_pointer_miss && !hit_opaque && !contents_collapsed,
                        timestamp,
                        pointer_id,
                        button,
                    );
                    self.in_pointer_miss = missing;
                    // A press a CSS scroll in the nested machine took is
                    // reported from the root.
                    let mut taken = Vec::new();
                    component.take_scroll_taken(&mut taken);
                    for pointer_id in taken {
                        self.record_scroll_taken(pointer_id);
                    }
                    // A drag a nested machine's handler holds is the host's
                    // CSS drag handlers' to leave alone (4.5).
                    if self.css_hits
                        && component.holds_drag(pointer_id)
                        && !self.holds_css_drag(pointer_id)
                    {
                        let owner = Rc::as_ptr(component) as *const () as usize;
                        self.claim_css_drag(pointer_id, owner, position, timestamp);
                    }
                    result
                }
            };
            if hovered_quietly {
                for container in css_boxes_around(component.as_ref()) {
                    if !bubbled_to.contains(&container) {
                        bubbled_to.push(container);
                    }
                }
            }
            if result != HitResult::None {
                hit_something = true;
                let around = css_boxes_around(component.as_ref());
                if result == HitResult::HitOpaque {
                    hit_opaque = true;
                    opaque_in = around.clone();
                }
                for container in around {
                    if !bubbled_to.contains(&container) {
                        bubbled_to.push(container);
                    }
                }
            }
        }
        if matches!(hit_type, ListenerType::Up | ListenerType::Exit) {
            self.css_drag_owners.retain(|&(id, _)| id != pointer_id);
            self.drag_holders.retain(|&id| id != pointer_id);
            self.scroll_taken_presses.retain(|&id| id != pointer_id);
        }
        for (ended_pointer_id, ended_button) in drag_ended {
            self.drag_end(position, timestamp, ended_pointer_id, ended_button);
        }
        if let Some(manager) = press_focus_manager {
            manager.with_focus_manager_mut(|manager| manager.press_ended(position));
        }
        if hit_type == ListenerType::Exit {
            for group in &self.listener_groups {
                group.with_group(|group| group.release_event(pointer_id));
            }
        }
        if hit_type == ListenerType::Exit {
            let groups = self
                .input_extras()
                .map(|e| e.capture_groups.clone())
                .unwrap_or_default();
            for group in groups {
                group.with_group(|g| g.release_event(pointer_id));
            }
            self.disabled_pointer_ids.retain(|id| *id != pointer_id);
        }
        if matches!(hit_type, ListenerType::Up | ListenerType::Exit)
            && self.release_pointer_claims(pointer_id, button, hit_type == ListenerType::Exit)
            && hit_type == ListenerType::Up
        {
            self.pointer_move(host_position, timestamp, pointer_id);
        }
        combine_hit_results(
            capture_result,
            if !hit_something {
                HitResult::None
            } else if hit_opaque {
                HitResult::HitOpaque
            } else {
                HitResult::Hit
            },
        )
    }

    pub fn hit_test(&self, position: Vec2D) -> bool {
        self.hit_test_internal(position, false)
    }

    /// Hit test for hosts deciding whether a press belongs to this scene.
    /// Scripted layouts count only inside their own box; scripted drawables
    /// without a box still count everywhere, as in the unbounded hit test.
    pub fn hit_test_bounded(&self, position: Vec2D) -> bool {
        self.hit_test_internal(position, true)
    }

    fn hit_test_internal(&self, position: Vec2D, bounded: bool) -> bool {
        let (position, contents_collapsed) = self.normalize_pointer_position(position);
        if contents_collapsed {
            return false;
        }
        self.hit_components.iter().any(|component| {
            if bounded {
                component.hit_test_bounded(position)
            } else {
                component.hit_test(position)
            }
        })
    }

    /// Opt in to host pointer timestamps for drag velocity, per instance.
    /// Hosts must use the timestamped down/up methods with the same clock as moves.
    pub fn set_pointer_scroll_clock(&mut self, enabled: bool) {
        self.pointer_scroll_clock = enabled;
    }

    pub fn pointer_scroll_clock(&self) -> bool {
        self.pointer_scroll_clock
    }

    /// Set the pointer travel distance in points before a `DragSource` press
    /// becomes a drag. Non-finite or negative values are ignored; public
    /// setters validate before calling. Stored in the lazy `input_extras`
    /// sidecar so `StateMachineInstance` keeps its 512-byte size and allocates
    /// nothing while the default 4-point distance holds.
    pub fn set_drag_start_distance(&mut self, distance_points: f32) {
        if !distance_points.is_finite() || distance_points < 0.0 {
            return;
        }
        if distance_points == crate::drag_source::DEFAULT_DRAG_START_DISTANCE_POINTS {
            if let Some(extras) = self.input_extras.borrow_mut().get_mut() {
                extras.drag_start_distance = None;
            }
            return;
        }
        self.ensure_input_extras().drag_start_distance = Some(distance_points);
    }

    pub fn drag_start_distance(&self) -> f32 {
        self.input_extras()
            .and_then(|extras| extras.drag_start_distance)
            .unwrap_or(crate::drag_source::DEFAULT_DRAG_START_DISTANCE_POINTS)
    }

    /// Record whether the player's host asks for reduced motion. Stored in the
    /// lazy `input_extras` sidecar so `StateMachineInstance` keeps its 512-byte
    /// size and allocates nothing while Reduce Motion is off.
    pub fn set_reduce_motion(&mut self, on: bool) {
        if !on {
            if let Some(extras) = self.input_extras.borrow_mut().get_mut() {
                extras.reduce_motion = false;
            }
            return;
        }
        self.ensure_input_extras().reduce_motion = true;
    }

    pub fn reduce_motion(&self) -> bool {
        self.input_extras()
            .is_some_and(|extras| extras.reduce_motion)
    }

    pub fn pointer_down_at(
        &mut self,
        position: Vec2D,
        timestamp: f32,
        id: i32,
        button: PointerButton,
    ) -> HitResult {
        self.update_listeners(position, ListenerType::Down, id, timestamp, button)
    }

    pub fn pointer_up_at(
        &mut self,
        position: Vec2D,
        timestamp: f32,
        id: i32,
        button: PointerButton,
    ) -> HitResult {
        self.update_listeners(position, ListenerType::Up, id, timestamp, button)
    }

    pub fn pointer_move(&mut self, position: Vec2D, timestamp: f32, id: i32) -> HitResult {
        self.update_listeners(
            position,
            ListenerType::Move,
            id,
            timestamp,
            PointerButton::Primary,
        )
    }

    pub fn pointer_down(&mut self, position: Vec2D, id: i32, button: PointerButton) -> HitResult {
        self.update_listeners(position, ListenerType::Down, id, 0.0, button)
    }

    pub fn pointer_up(&mut self, position: Vec2D, id: i32, button: PointerButton) -> HitResult {
        self.update_listeners(position, ListenerType::Up, id, 0.0, button)
    }

    pub fn pointer_exit(&mut self, position: Vec2D, id: i32) -> HitResult {
        self.update_listeners(
            position,
            ListenerType::Exit,
            id,
            0.0,
            PointerButton::Primary,
        )
    }

    pub fn in_pointer_miss(&self) -> bool {
        self.in_pointer_miss
    }
    pub fn pointer_miss(
        &mut self,
        position: Vec2D,
        hit_type: ListenerType,
        timestamp: f32,
        id: i32,
        button: PointerButton,
    ) -> HitResult {
        let previous = self.in_pointer_miss;
        self.in_pointer_miss = true;
        let result = match hit_type {
            ListenerType::DragStart => self.drag_start(position, timestamp, true, id, button),
            ListenerType::DragEnd => self.drag_end(position, timestamp, id, button),
            _ => self.update_listeners(position, hit_type, id, timestamp, button),
        };
        self.in_pointer_miss = previous;
        result
    }

    pub fn drag_start(
        &mut self,
        position: Vec2D,
        _timestamp: f32,
        disable_pointer: bool,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult {
        self.drain_deferred_gesture_cancel();
        if disable_pointer {
            self.disable_pointer_events(pointer_id);
        }
        self.update_listeners(position, ListenerType::DragStart, pointer_id, 0.0, button)
    }

    pub fn drag_end(
        &mut self,
        position: Vec2D,
        timestamp: f32,
        pointer_id: i32,
        button: PointerButton,
    ) -> HitResult {
        self.drain_deferred_gesture_cancel();
        self.enable_pointer_events(pointer_id);
        let hit = self.update_listeners(position, ListenerType::DragEnd, pointer_id, 0.0, button);
        self.pointer_move(position, timestamp, pointer_id);
        hit
    }

    /// Hits sort to draw order as upstream's sort does
    /// (`state_machine_instance.cpp:4947-4997`): the artboard's hits first,
    /// then, walking the draw chain from its start, each drawable takes the
    /// hits that draw at it, each swapped with the first hit not yet sorted.
    ///
    /// Our layer (UNIV-8074): instances that do not follow a command tree run
    /// the zero-allocation in-place swap sort (`sort_hit_components_in_place`);
    /// instances that follow a command tree use the one-walk map sort
    /// (`sort_hit_components_mapped`), which leaves hits in the same order.
    fn sort_hit_components(&mut self) {
        if self.follows_tree() {
            self.sort_hit_components_mapped();
        } else {
            self.sort_hit_components_in_place();
        }
    }

    /// Zero-allocation in-place hit sort (before #1557), run for every
    /// Rive-made file that receives no command batch.
    fn sort_hit_components_in_place(&mut self) {
        #[cfg(test)]
        IN_PLACE_HIT_SORTS.with(|count| count.set(count.get() + 1));
        let count = self.hit_components.len();
        let mut sorted = 0;
        for index in 0..count {
            if self.hit_components[index].component().authored_handle().is_some_and(|handle|
                handle.is_type_of(crate::mechanical_port::source::generated::artboard_base::ArtboardBase::TYPE_KEY)) {
                self.hit_components.swap(sorted, index);
                sorted += 1;
            }
        }
        let mut last = self
            .artboard_instance
            .with_artboard(|artboard| artboard.first_drawable())
            .flatten();
        while let Some(previous) = last.as_ref().and_then(|last| {
            last.with(|drawable| {
                drawable
                    .prev
                    .as_ref()
                    .and_then(|previous| previous.upgrade())
            })
            .flatten()
        }) {
            last = Some(previous);
        }
        while let Some(drawable) = last {
            for index in sorted..count {
                // A CSS-content hit sorts where its drawable draws, as hits
                // follow paint order there (docs/CSS_LAYOUT.md, 4.5): a text
                // run's hit sits at its Text. Only a run's hit has the two
                // differ. Translated content keeps upstream's order, where a
                // run is no drawable and its hit stays at the end.
                let hit = &self.hit_components[index];
                let draws_here = match hit.as_hit_drawable() {
                    Some(hit) if hit.in_css => hit.drawable.ptr_eq(&drawable),
                    _ => hit.component().ptr_eq(&drawable),
                };
                if draws_here {
                    self.hit_components.swap(sorted, index);
                    sorted += 1;
                }
            }
            if sorted == count {
                break;
            }
            last = drawable
                .with(|drawable| drawable.next.as_ref().and_then(|next| next.upgrade()))
                .flatten();
        }
        self.css_hits = self
            .hit_components
            .iter()
            .any(|component| component.as_hit_drawable().is_some_and(|hit| hit.in_css));
        self.css_hover_boxes = self
            .hit_components
            .iter()
            .filter_map(|component| {
                let hit = component.as_hit_drawable()?;
                if hit.hears_hover.get() {
                    hit.css_box.clone()
                } else {
                    None
                }
            })
            .collect();
        if let Some(mut extras) =
            std::cell::RefMut::filter_map(self.input_extras.borrow_mut(), Sidecar::get_mut).ok()
        {
            for capture in &mut extras.capture_hits {
                if let Some(index) = self
                    .hit_components
                    .iter()
                    .position(|hit| Rc::ptr_eq(hit, &capture.hit))
                {
                    capture.draw_index = index;
                }
            }
            extras
                .capture_hits
                .sort_by_key(|capture| (capture.depth, capture.draw_index));
        }
    }

    /// Our layer (UNIV-7709): the swaps are done in one walk of the hits.
    /// Each drawable finds its hits by a map from where they draw, built
    /// once, instead of a scan of every hit not yet sorted; the hits sit
    /// where the same swaps would leave them.
    fn sort_hit_components_mapped(&mut self) {
        #[cfg(test)]
        MAPPED_HIT_SORTS.with(|count| count.set(count.get() + 1));
        let count = self.hit_components.len();
        let mut sorted = 0;
        for index in 0..count {
            if self.hit_components[index].component().authored_handle().is_some_and(|handle|
                handle.is_type_of(crate::mechanical_port::source::generated::artboard_base::ArtboardBase::TYPE_KEY)) {
                self.hit_components.swap(sorted, index);
                sorted += 1;
            }
        }
        // Each hit is named by its place after the artboard's hits sorted;
        // `hit_at` says which hit sits at each place, and `place` where
        // each hit sits, as the swaps move them.
        let mut hit_at: Vec<usize> = (0..count).collect();
        let mut place: Vec<usize> = (0..count).collect();
        let mut by_drawable: HashMap<RuntimeDrawableOccurrence, Vec<usize>> = HashMap::new();
        for (index, hit) in self.hit_components.iter().enumerate().skip(sorted) {
            // A CSS-content hit sorts where its drawable draws, as hits
            // follow paint order there (docs/CSS_LAYOUT.md, 4.5): a text
            // run's hit sits at its Text. Only a run's hit has the two
            // differ. Translated content keeps upstream's order, where a
            // run is no drawable and its hit stays at the end.
            let draws_at = match hit.as_hit_drawable() {
                Some(hit) if hit.in_css => hit.drawable.clone(),
                _ => hit.component(),
            };
            by_drawable.entry(draws_at).or_default().push(index);
        }
        let mut last = self
            .artboard_instance
            .with_artboard(|artboard| artboard.first_drawable())
            .flatten();
        while let Some(previous) = last.as_ref().and_then(|last| {
            last.with(|drawable| {
                drawable
                    .prev
                    .as_ref()
                    .and_then(|previous| previous.upgrade())
            })
            .flatten()
        }) {
            last = Some(previous);
        }
        while let Some(drawable) = last {
            if let Some(hits) = by_drawable.remove(&drawable) {
                // The scan this replaces met these hits in the order they
                // sit, and each swap moves only places at or past the one
                // it is at, so taking them by place in turn swaps alike.
                let mut places: Vec<usize> = hits.iter().map(|hit| place[*hit]).collect();
                places.sort_unstable();
                for at in places {
                    let (moved, taken) = (hit_at[sorted], hit_at[at]);
                    hit_at.swap(sorted, at);
                    place[moved] = at;
                    place[taken] = sorted;
                    sorted += 1;
                }
            }
            if sorted == count {
                break;
            }
            last = drawable
                .with(|drawable| drawable.next.as_ref().and_then(|next| next.upgrade()))
                .flatten();
        }
        let mut hits: Vec<Option<Rc<dyn HitComponent>>> = std::mem::take(&mut self.hit_components)
            .into_iter()
            .map(Some)
            .collect();
        self.hit_components = hit_at
            .into_iter()
            .map(|hit| hits[hit].take().expect("each hit sits in one place"))
            .collect();
        self.css_hits = self
            .hit_components
            .iter()
            .any(|component| component.as_hit_drawable().is_some_and(|hit| hit.in_css));
        self.css_hover_boxes = self
            .hit_components
            .iter()
            .filter_map(|component| {
                let hit = component.as_hit_drawable()?;
                if hit.hears_hover.get() {
                    hit.css_box.clone()
                } else {
                    None
                }
            })
            .collect();
        if let Some(mut extras) =
            std::cell::RefMut::filter_map(self.input_extras.borrow_mut(), Sidecar::get_mut).ok()
        {
            if !extras.capture_hits.is_empty() {
                let draw_index: HashMap<*const (), usize> = self
                    .hit_components
                    .iter()
                    .enumerate()
                    .map(|(index, hit)| (Rc::as_ptr(hit) as *const (), index))
                    .collect();
                for capture in &mut extras.capture_hits {
                    if let Some(&index) = draw_index.get(&(Rc::as_ptr(&capture.hit) as *const ())) {
                        capture.draw_index = index;
                    }
                }
            }
            extras
                .capture_hits
                .sort_by_key(|capture| (capture.depth, capture.draw_index));
        }
    }

    pub fn try_change_state(&mut self) -> bool {
        self.data_bind_container.update_data_binds(false);
        let mut changed = false;
        let layer_count = self.layers.len();
        for index in 0..layer_count {
            let layer = self.layers[index].clone();
            changed |= layer.with_layer_mut(|layer| layer.update_state(self));
        }
        changed
    }

    pub fn apply_events(&mut self) {
        let Some(reporting) = self.reporting.get_mut() else {
            return;
        };
        reporting.events_applied_during_loop.clear();
        let mut iteration = 0;
        while self.has_pending_reports() && iteration < 100 {
            iteration += 1;
            self.data_bind_container.update_data_binds(false);

            // C++ retains separate reported/reporting vectors and reuses both
            // buffers on every event iteration. Keep the reporting values
            // local only while callbacks need `&mut self`; restoring them
            // afterward preserves that two-buffer ownership without cloning
            // the complete batches solely for Rust's borrow boundary.
            let reporting = self.reporting.get_mut().expect("reporting batch exists");
            let mut reporting_events = std::mem::take(&mut reporting.reporting_events);
            reporting_events.clear();
            reporting_events.append(&mut reporting.reported_events);
            let mut reporting_listener_view_models =
                std::mem::take(&mut reporting.reporting_listener_view_models);
            reporting_listener_view_models.clear();
            reporting_listener_view_models
                .append(&mut reporting.reported_listener_view_models.borrow_mut());
            if iteration > 1 {
                reporting
                    .events_applied_during_loop
                    .extend(reporting_events.iter().cloned());
            }
            self.notify_event_listeners(&reporting_events, None);
            self.notify_listener_view_models(&reporting_listener_view_models);
            let reporting = self.reporting.get_mut().expect("reporting batch exists");
            reporting.reporting_events = reporting_events;
            reporting.reporting_listener_view_models = reporting_listener_view_models;
        }
        if iteration >= 100 {
            eprintln!(
                "{} StateMachine exceeded max event iterations on artboard {}",
                self.name(),
                self.artboard_instance
                    .with_artboard(|artboard| artboard.name().to_owned())
                    .expect("a state machine retains its ArtboardInstance")
            );
        }
    }

    pub fn set_external_focus_manager(&mut self, manager: Option<RuntimeFocusManagerHandle>) {
        if let Some(artboard) = self.artboard_instance.upgrade() {
            artboard.adopt_focus_manager(manager, true);
        }
    }

    pub fn set_external_focus_manager_handle(&mut self, manager: RuntimeFocusManagerHandle) {
        self.set_external_focus_manager(Some(manager));
    }

    pub fn focus_manager(&self) -> Option<RuntimeFocusManagerHandle> {
        self.artboard_instance
            .with_artboard(|artboard| artboard.focus_manager())
            .flatten()
    }

    pub fn enable_semantics(&mut self) {
        if self.semantic_manager().is_some() {
            return;
        }
        self.ensure_input_extras().semantic_manager =
            Some(RuntimeSemanticManagerHandle::new(SemanticManager::new()));
        let manager = self.semantic_manager();
        if let Some(artboard) = self.artboard_instance.upgrade() {
            artboard.build_semantic_tree(manager, None);
        }
    }

    pub fn semantic_manager(&self) -> Option<RuntimeSemanticManagerHandle> {
        let extras = self.input_extras()?;
        extras
            .external_semantic_manager
            .clone()
            .or_else(|| extras.semantic_manager.clone())
    }

    pub fn set_external_semantic_manager(
        &mut self,
        manager: Option<RuntimeSemanticManagerHandle>,
        parent_node: Option<SemanticNodeRef>,
    ) {
        let current = self
            .input_extras()
            .and_then(|extras| extras.external_semantic_manager.clone());
        let unchanged = match (&current, &manager) {
            (Some(current), Some(manager)) => current.ptr_eq(manager),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        // Ensure before cleanup, but release the cell before callbacks.
        drop(self.ensure_input_extras());
        if let Some(artboard) = self.artboard_instance.upgrade() {
            if artboard.with_artboard(|artboard| artboard.semantic_manager().is_some()) {
                artboard.cleanup_semantic_tree();
            }
        }
        self.ensure_input_extras().external_semantic_manager = manager;
        let manager = self.semantic_manager();
        if let Some(artboard) = self.artboard_instance.upgrade() {
            artboard.build_semantic_tree(manager, parent_node);
        }
    }

    pub fn set_external_semantic_manager_handle(
        &mut self,
        manager: RuntimeSemanticManagerHandle,
        parent_node: Option<SemanticNodeRef>,
    ) {
        self.set_external_semantic_manager(Some(manager), parent_node);
    }

    pub fn queue_focus_event(&mut self, group: RuntimeFocusListenerGroupHandle, is_focus: bool) {
        self.ensure_input_extras()
            .queued_focus_events
            .push(QueuedFocusEvent { group, is_focus });
        self.mark_needs_advance();
    }

    pub fn set_focus(&mut self, focus_data: Option<CoreHandle>) {
        let Some(manager) = self.focus_manager() else {
            return;
        };
        if let Some(node) = focus_data.and_then(|focus_data| {
            focus_data.with_downcast_mut::<FocusData, _>(FocusData::focus_node)
        }) {
            manager.with_focus_manager_mut(|manager| manager.set_focus(node));
        } else {
            manager.with_focus_manager_mut(FocusManager::clear_focus);
        }
    }

    fn root_artboard(&self) -> Option<CoreHandle> {
        let mut artboard = self
            .artboard_instance
            .upgrade()
            .map(|artboard| artboard.core_handle());
        while let Some(current) = artboard.as_ref() {
            let parent = current
                .with_downcast::<Artboard, _>(Artboard::host)
                .flatten()
                .and_then(|host| {
                    host.with(|host| host.as_artboard_host()?.parent_artboard())
                        .flatten()
                });
            let Some(parent) = parent else {
                break;
            };
            artboard = Some(parent);
        }
        artboard
    }

    pub fn queue_focus_target(&mut self, focus_data: Option<CoreHandle>) {
        let Some(focus_data) = focus_data else {
            return;
        };
        let Some(manager) = self.focus_manager() else {
            return;
        };
        let node = focus_data.with_downcast_mut::<FocusData, _>(FocusData::focus_node);
        let root = self.root_artboard();
        manager.with_focus_manager_mut(|manager| manager.request_focus(node, root));
        self.mark_needs_advance();
    }

    pub fn queue_clear_focus(&mut self) {
        let Some(manager) = self.focus_manager() else {
            return;
        };
        let root = self.root_artboard();
        manager.with_focus_manager_mut(|manager| manager.request_clear_focus(root));
        self.mark_needs_advance();
    }

    pub fn queue_focus_traversal(&mut self, traversal_kind: u32) {
        let Some(manager) = self.focus_manager() else {
            return;
        };
        let root = self.root_artboard();
        manager.with_focus_manager_mut(|manager| manager.request_traversal(traversal_kind, root));
        self.mark_needs_advance();
    }

    pub fn focus_state(&self) -> FocusState {
        let Some(manager) = self.focus_manager() else {
            return FocusState::default();
        };
        manager.with_focus_manager(|manager| {
            let primary = manager.primary_focus();
            let expects_keyboard_input = primary
                .as_ref()
                .and_then(|node| node.borrow().focusable())
                .is_some_and(|focusable| focusable.borrow().accepts_keyboard_input());
            FocusState {
                has_focus: primary.is_some(),
                expects_keyboard_input,
            }
        })
    }

    fn process_focus_events(&mut self) {
        let events = {
            let mut storage = self.input_extras.borrow_mut();
            let Some(extras) = storage.get_mut() else {
                return;
            };
            std::mem::take(&mut extras.queued_focus_events)
        };
        for event in events {
            let (listener, listens) = event.group.with_group(|group| {
                (
                    group.listener(),
                    if event.is_focus {
                        group.is_focus_listener()
                    } else {
                        group.is_blur_listener()
                    },
                )
            });
            if !listens {
                continue;
            }
            let listener_index = self
                .input_extras()
                .and_then(|extras| {
                    extras
                        .focus_listener_groups
                        .iter()
                        .position(|group| group.ptr_eq(&event.group))
                })
                .expect("a queued focus listener remains owned until dispatch");
            let invocation = ListenerInvocation::focus(listener_index, event.is_focus);
            self.perform_listener_changes(&listener, invocation);
        }
    }

    pub fn queue_semantic_event(
        &mut self,
        group: RuntimeSemanticListenerGroupHandle,
        action_type: SemanticActionType,
    ) {
        self.ensure_input_extras()
            .queued_semantic_events
            .push(QueuedSemanticEvent { group, action_type });
        self.mark_needs_advance();
    }

    fn process_semantic_events(&mut self) {
        let events = {
            let mut storage = self.input_extras.borrow_mut();
            let Some(extras) = storage.get_mut() else {
                return;
            };
            std::mem::take(&mut extras.queued_semantic_events)
        };
        for event in events {
            let listener = event.group.with_group(|group| group.listener());
            let Some(listener_index) = self.input_extras().and_then(|extras| {
                extras
                    .semantic_listener_groups
                    .iter()
                    .position(|group| group.ptr_eq(&event.group))
            }) else {
                continue;
            };
            let invocation = ListenerInvocation::semantic(listener_index, event.action_type as u8);
            self.perform_listener_changes(&listener, invocation);
        }
    }

    /// The artboard's draw order counter, from the dirty state it shares.
    fn artboard_draw_order_change_counter(&self) -> Option<u8> {
        match &self.settling.row {
            Some(dirty) => Some(dirty.draw_order_change_counter()),
            None => self
                .artboard_instance
                .with_artboard(|artboard| artboard.draw_order_change_counter()),
        }
    }

    /// Put the hits back in paint order when the artboard's draw order
    /// changed since they were last sorted, as upstream's advance does, or
    /// when a batch's derive left them owed a sort (`hit_sort_owed`).
    fn sort_hits_to_draw_order(&mut self) {
        let counter = self
            .artboard_draw_order_change_counter()
            .expect("a state machine retains its ArtboardInstance");
        if self.hit_sort_owed || self.draw_order_change_counter != counter {
            self.draw_order_change_counter = counter;
            self.hit_sort_owed = false;
            self.sort_hit_components();
        }
    }

    pub fn advance(&mut self, seconds: f32, new_frame: bool) -> bool {
        self.drain_deferred_gesture_cancel();
        self.sort_hits_to_draw_order();
        if new_frame {
            // A frame's taken pointers and swipes are read before its advance.
            self.scroll_taken.clear();
            if let Some(extras) = self.input_extras.borrow_mut().get_mut() {
                extras.swipes.clear();
            }
            if let Some(bindables) = self.bindables.get_mut() {
                if let Some(windows) = &mut bindables.layer_changes {
                    let mut earliest = u64::MAX;
                    for window in windows {
                        window.baseline = window.searched;
                        earliest = earliest.min(window.baseline);
                    }
                    bindables.change_baseline = earliest;
                } else {
                    bindables.change_baseline = bindables.change_searched;
                }
                bindables.changes_used.get_mut().clear();
                bindables.listener_baseline.set(crate::source::viewmodel::viewmodel_instance_value::ViewModelInstanceValue::latest_change_sequence());
            }
        }
        // Machines made or reset during this advance inherit its pending frame.
        let _change_window = AdvancingChangeWindow::new(self.bindables.get());
        if new_frame {
            // Capture before either queue so host drains retain focus and blur reports too.
            let queued_input_report_start = self
                .reporting
                .get()
                .map_or(0, |reporting| reporting.reported_events.len());
            self.process_focus_events();
            self.process_semantic_events();
            let queued_input_reports = self
                .reporting
                .get()
                .map(|reporting| reporting.reported_events[queued_input_report_start..].to_vec())
                .unwrap_or_default();
            self.apply_events();
            // Queued focus and semantic input execute inside this frame, unlike pointer
            // input reported between frames. Preserve its initial reports for
            // the host after native event delivery has consumed the queue.
            if let Some(reporting) = self.reporting.get_mut() {
                reporting
                    .events_applied_during_loop
                    .splice(0..0, queued_input_reports);
            }
            self.needs_advance.set(false);
        }
        // Compare against the previous advance's start, including writes by
        // earlier layers in this advance, and capture before applying binds.
        let pose_since = self.advance_change_serial;
        self.advance_change_serial = match &self.settling.row {
            Some(dirty) => dirty.change_serial(),
            None => self
                .artboard_instance
                .with_artboard(|artboard| artboard.change_serial())
                .expect("a state machine retains its ArtboardInstance"),
        };
        self.data_bind_container.update_data_binds(false);
        // Upstream iterates the retained layer array in place. Retain one
        // handle at a time so the Rust owner borrow ends before advance can
        // synchronously call back into this instance.
        let layer_count = self.layers.len();
        for index in 0..layer_count {
            let layer = self.layers[index].clone();
            if layer.with_layer_mut(|layer| layer.advance(self, seconds, new_frame, pose_since)) {
                self.needs_advance.set(true);
            }
        }
        if self.data_bind_container.advance_data_binds(seconds) {
            self.needs_advance.set(true);
        }
        for input in self.input_instances.iter_mut().flatten() {
            input.advanced();
        }
        self.needs_advance.get() || self.has_pending_reports()
    }

    pub fn advance_seconds(&mut self, seconds: f32) -> bool {
        self.advance(seconds, true)
    }

    pub fn reset(&mut self) {}

    pub fn mark_needs_advance(&mut self) {
        self.needs_advance.set(true);
        self.wake_row();
    }

    pub fn wake_row(&self) {
        self.settling.wake_row();
    }

    #[cfg(feature = "testing")]
    pub fn settled_layer_skips() -> u64 {
        SETTLED_LAYER_SKIPS.with(Cell::get)
    }
    #[cfg(feature = "testing")]
    pub fn frozen_layer_advances() -> u64 {
        FROZEN_LAYER_ADVANCES.with(Cell::get)
    }
    #[cfg(feature = "testing")]
    pub fn frozen_pose_advances() -> u64 {
        FROZEN_POSE_ADVANCES.with(Cell::get)
    }
    /// Layer advances that a state hold stood still.
    #[cfg(feature = "testing")]
    pub fn held_layer_advances() -> u64 {
        HELD_LAYER_ADVANCES.with(Cell::get)
    }
    /// Reads of a layer's state holds: one per hold check at the top of a
    /// layer advance and one per decision after a state change, whatever the
    /// number of holds read.
    #[cfg(feature = "testing")]
    pub fn hold_checks() -> u64 {
        HOLD_CHECKS.with(Cell::get)
    }
    /// Whether the layer was held after its last advance.
    #[cfg(feature = "testing")]
    pub fn is_layer_held(&self, index: usize) -> bool {
        self.layers
            .get(index)
            .is_some_and(|layer| layer.with_layer(|layer| layer.state_held))
    }
    #[cfg(feature = "testing")]
    pub fn is_layer_frozen(&self, index: usize) -> bool {
        self.layers.get(index).is_some_and(|layer| {
            layer.with_layer(|layer| layer.is_frozen(self, self.advance_change_serial))
        })
    }

    pub fn row_quiet_state(
        &self,
    ) -> crate::mechanical_port::source::advancing_component::QuietState {
        use crate::mechanical_port::source::advancing_component::QuietState;
        if self.scripting.get().is_some() {
            return QuietState::Never;
        }
        if self.needs_advance.get()
            || self.settling.binds_pending.get()
            || self.data_bind_container.has_data_bind_work()
            || self.hit_sort_owed
            || self.artboard_draw_order_change_counter() != Some(self.draw_order_change_counter)
        {
            return QuietState::Busy;
        }
        if self.reporting.get().is_some_and(|reporting| {
            !reporting.reported_events.is_empty()
                || !reporting.reporting_events.is_empty()
                || !reporting.events_applied_during_loop.is_empty()
                || !reporting.reported_listener_view_models.borrow().is_empty()
                || !reporting.reporting_listener_view_models.is_empty()
        }) {
            return QuietState::Busy;
        }
        if self.input_extras().is_some_and(|extras| {
            !extras.queued_focus_events.is_empty() || !extras.queued_semantic_events.is_empty()
        }) {
            return QuietState::Busy;
        }
        for layer in &self.layers {
            if layer.with_layer(|layer| {
                !layer.is_frozen(self, self.advance_change_serial)
                    || layer.state_machine_changed_on_advance
            }) {
                return QuietState::Busy;
            }
        }
        if self.data_bind_container.may_advance_data_binds() {
            QuietState::Never
        } else {
            QuietState::Quiet
        }
    }

    pub fn needs_advance(&self) -> bool {
        self.needs_advance.get()
    }

    pub fn reset_state(&mut self) {
        self.wake_row();
        self.forget_view_model_changes();
        if let Some(extras) = self.input_extras.borrow_mut().get_mut() {
            extras.queued_focus_events.clear();
            extras.queued_semantic_events.clear();
        }
        for group in &self.listener_groups {
            let group_id = group.identity();
            let cancels_drag = group.with_group(|group| {
                group
                    .scroll_proxy()
                    .is_some_and(|proxy| proxy.borrow().cancels_on_exit())
            });
            group.with_group(|group| group.release_all_pointers());
            if cancels_drag {
                let mut owned_pointers = Vec::new();
                self.css_drag_owners.retain(|&(pid, owner)| {
                    if owner == group_id {
                        owned_pointers.push(pid);
                        false
                    } else {
                        true
                    }
                });
                for pid in owned_pointers {
                    self.drag_holders.retain(|&id| id != pid);
                }
            }
        }
        let layers = self.layers.clone();
        for layer in layers {
            layer.with_layer_mut(|layer| layer.reset_state(self));
        }
    }

    /// Make an instance of each of the machine's layers, each entering its
    /// entry state: the layers a machine is made with.
    fn push_layers(&mut self) {
        let layer_count = self
            .machine
            .with_downcast::<StateMachine, _>(StateMachine::layer_count)
            .unwrap_or(0);
        debug_assert!(layer_count <= u16::MAX as usize);
        let layer_count = layer_count.min(u16::MAX as usize);
        for index in 0..layer_count {
            let Some(layer) = self
                .machine
                .with_downcast::<StateMachine, _>(|machine| machine.layer(index))
                .flatten()
            else {
                continue;
            };
            let layer_instance =
                RuntimeStateMachineLayerInstanceHandle::new(StateMachineLayerInstance::default());
            layer_instance.with_layer_mut(|layer_instance| {
                layer_instance.init(self, layer);
                self.settling
                    .layers
                    .borrow_mut()
                    .push(layer_instance.settled.clone());
            });
            self.layers.push(layer_instance);
        }
    }

    /// What a host's reset does to this machine (the page player's
    /// `SceneWriter::reset`). The machine itself is returned in place: its
    /// parent's machine, its host and its artboard link to it. Its layers,
    /// which nothing outside it holds, are rebuilt, made as the machine is
    /// made with them, so each starts at its entry state with no transition,
    /// mix or hold.
    ///
    /// Every field is named below with what the reset does to it, so a field
    /// added later fails to compile until that is decided.
    pub fn reset_in_place(&mut self) {
        self.wake_row();
        for group in &self.listener_groups {
            let group_id = group.identity();
            let cancels_drag = group.with_group(|group| {
                group
                    .scroll_proxy()
                    .is_some_and(|proxy| proxy.borrow().cancels_on_exit())
            });
            group.with_group(|group| group.release_all_pointers());
            if cancels_drag {
                let mut owned_pointers = Vec::new();
                self.css_drag_owners.retain(|&(pid, owner)| {
                    if owner == group_id {
                        owned_pointers.push(pid);
                        false
                    } else {
                        true
                    }
                });
                for pid in owned_pointers {
                    self.drag_holders.retain(|&id| id != pid);
                }
            }
        }
        if let Some(extras) = self.input_extras.borrow_mut().get_mut() {
            extras.queued_focus_events.clear();
            extras.queued_semantic_events.clear();
        }
        if self.follows_tree
            && let Some(artboard) = self.artboard_instance.upgrade()
        {
            artboard.clear_machine_queued_semantic_presses(&self.occurrence.weak_instance());
        }
        self.layers.clear();
        self.settling.layers.borrow_mut().clear();
        self.settling.any_settled.set(false);
        self.push_layers();
        self.forget_view_model_changes();
        self.mark_needs_advance();
        let Self {
            // Rebuilt above: the layers and their settled flags, which
            // `settling` lists for the row; the machine then needs an advance.
            layers: _,
            settling: _,
            needs_advance: _,
            // A count the layers' frozen check compares with. A rebuilt layer
            // starts unsettled, so any value is the count it starts from.
            advance_change_serial: _,
            // Returned above: the listeners drop the pointers they track, the
            // queued focus and semantic events go, and view model changes
            // from before the reset are no longer pending.
            listener_groups: _,
            input_extras: _,
            bindables: _,
            // Left as they are: the values of the machine's inputs, which its
            // listeners and its host set.
            input_instances: _,
            // Left as they are: the pointer latches, which say which pointer
            // a scroll, drag or hosted artboard holds.
            scroll_latch: _,
            css_drag_owners: _,
            drag_holders: _,
            // Left as it is: a scroll took these presses before the reset,
            // and the host has yet to read that.
            scroll_taken: _,
            scroll_taken_presses: _,
            disabled_pointer_ids: _,
            hit_components: _,
            // What the machine is, where it lives and what links to it: its
            // definition, its artboard, its parent and its host, and the
            // links its parent's machine made to hear its events.
            occurrence: _,
            machine: _,
            artboard_instance: _,
            parent_state_machine_instance: _,
            parent_nested_artboard: _,
            nested_event_listener: _,
            nested_event_notifier: _,
            // Made from the file with the machine, holding no state a reset
            // returns: the binds (their values come from the data context),
            // the CSS boxes it hit tests, and its script instances.
            data_bind_container: _,
            css_hover_boxes: _,
            css_hits: _,
            scripting: _,
            // Set by the host: kept.
            pointer_scroll_clock: _,
            host_space_pointers: _,
            capture_run_by_host: _,
            #[cfg(feature = "tools")]
                input_changed_callback: _,
            // Hold a value only while the machine dispatches or reports, and
            // none between steps.
            host_dispatching: _,
            in_pointer_miss: _,
            performing_listener_target: _,
            reporting: _,
            // The artboard's draw order count the hits were last sorted
            // against, and the batch-following flags; each advance compares
            // them with the artboard's count.
            draw_order_change_counter: _,
            follows_tree: _,
            hit_sort_owed: _,
            press_look_claimed: _,
        } = self;
    }

    /// Forget the pointers held by the listener groups, press groups and
    /// component-provided `DragSource` groups whose target `is_target`
    /// accepts, as `reset_state` forgets every group's: a press, hover or
    /// drag they were tracking is dropped without dispatching anything. Also
    /// clears CSS drag ownership held by those groups or by hosted artboard
    /// or list hits under `is_target`. Whether any group held a pointer or a
    /// drag.
    pub fn release_listener_pointers(
        &mut self,
        mut is_target: impl FnMut(&CoreHandle) -> bool,
    ) -> bool {
        let mut released = false;
        let resolve = |id: u32| self.resolve_artboard_object(id);
        let mut released_owners = Vec::new();
        for group in &self.listener_groups {
            let target = group.with_group(|group| group.target_element(&resolve));
            if target.as_ref().is_some_and(&mut is_target) {
                let group_id = group.identity();
                let had_pointers = group.with_group(|group| {
                    let had = !group.tracked_pointer_ids().is_empty() || group.has_active_drag();
                    group.release_all_pointers();
                    had
                });
                released |= had_pointers;
                released_owners.push(group_id);
            }
        }
        for hit in &self.hit_components {
            if hit.is_hosted_hit()
                && hierarchy_component(hit.as_ref())
                    .as_ref()
                    .is_some_and(&mut is_target)
            {
                released_owners.push(Rc::as_ptr(hit) as *const () as usize);
            }
        }
        if !released_owners.is_empty() {
            let mut freed_pointers = Vec::new();
            self.css_drag_owners.retain(|&(pid, owner)| {
                if released_owners.contains(&owner) {
                    if !freed_pointers.contains(&pid) {
                        freed_pointers.push(pid);
                    }
                    false
                } else {
                    true
                }
            });
            for pid in freed_pointers {
                self.drag_holders.retain(|&id| id != pid);
                self.enable_pointer_events(pid);
                released = true;
            }
        }
        if released {
            self.mark_needs_advance();
        }
        released
    }

    pub fn name(&self) -> String {
        self.machine
            .with_downcast::<StateMachine, _>(|machine| machine.base.name().to_owned())
            .unwrap_or_default()
    }

    pub fn state_machine(&self) -> CoreHandle {
        self.machine.clone()
    }

    pub fn artboard(&self) -> RuntimeArtboardInstanceWeakHandle {
        self.artboard_instance.clone()
    }

    /// Whether this machine drives `artboard`, without cloning its handle.
    #[inline]
    pub(crate) fn drives(
        &self,
        artboard: &crate::mechanical_port::source::artboard::RuntimeArtboardInstanceHandle,
    ) -> bool {
        self.artboard_instance.refers_to(artboard)
    }

    pub fn input_count(&self) -> usize {
        self.input_instances.len()
    }

    pub fn input(&self, index: usize) -> Option<&SMIInput> {
        self.input_instances
            .get(index)
            .and_then(Option::as_ref)
            .map(InputInstance::base)
    }

    pub fn bool_input(&self, index: u32) -> Option<&SMIBool> {
        let InputInstance::Bool(value) = self.input_instances.get(index as usize)?.as_ref()? else {
            return None;
        };
        Some(value)
    }

    pub fn number_input(&self, index: u32) -> Option<&SMINumber> {
        let InputInstance::Number(value) = self.input_instances.get(index as usize)?.as_ref()?
        else {
            return None;
        };
        Some(value)
    }

    pub fn trigger_input(&self, index: u32) -> Option<&SMITrigger> {
        let InputInstance::Trigger(value) = self.input_instances.get(index as usize)?.as_ref()?
        else {
            return None;
        };
        Some(value)
    }

    pub fn bool_input_mut(&mut self, index: u32) -> Option<&mut SMIBool> {
        let InputInstance::Bool(value) = self.input_instances.get_mut(index as usize)?.as_mut()?
        else {
            return None;
        };
        Some(value)
    }

    pub fn number_input_mut(&mut self, index: u32) -> Option<&mut SMINumber> {
        let InputInstance::Number(value) =
            self.input_instances.get_mut(index as usize)?.as_mut()?
        else {
            return None;
        };
        Some(value)
    }

    pub fn trigger_input_mut(&mut self, index: u32) -> Option<&mut SMITrigger> {
        let InputInstance::Trigger(value) =
            self.input_instances.get_mut(index as usize)?.as_mut()?
        else {
            return None;
        };
        Some(value)
    }

    pub fn resolve_artboard_object(&self, id: u32) -> Option<CoreHandle> {
        self.artboard_instance
            .with_artboard(|artboard| artboard.base.resolve_handle(id))
            .flatten()
    }

    pub fn resolve_event(&self, id: u32) -> Option<CoreHandle> {
        self.resolve_artboard_object(id)
            .filter(|event| event.is_type_of(EventBase::TYPE_KEY))
    }

    pub fn view_model_property(&self, path: &[u32]) -> Option<CoreHandle> {
        self.data_context()?
            .with_context(|context| context.get_view_model_property(path))
    }

    pub fn nested_bool(&self, id: u32) -> Option<bool> {
        self.resolve_artboard_object(id)
            .and_then(|input| input.with_downcast::<NestedBool, _>(NestedBool::nested_value))
    }

    pub fn set_nested_bool(&mut self, id: u32, value: bool) {
        if let Some(input) = self.resolve_artboard_object(id) {
            input.with_downcast_mut::<NestedBool, _>(|input| input.set_nested_value(value));
        }
    }

    pub fn set_nested_number(&mut self, id: u32, value: f32) -> bool {
        self.resolve_artboard_object(id)
            .and_then(|input| {
                input.with_downcast_mut::<NestedNumber, _>(|input| input.set_nested_value(value))
            })
            .is_some()
    }

    pub fn fire_nested_trigger(&mut self, id: u32) -> bool {
        self.resolve_artboard_object(id)
            .and_then(|input| {
                input.with_downcast_mut::<NestedTrigger, _>(NestedTrigger::apply_value)
            })
            .is_some()
    }

    pub fn number_input_value(&self, index: u32) -> Option<f32> {
        let InputInstance::Number(value) = self.input_instances.get(index as usize)?.as_ref()?
        else {
            return None;
        };
        Some(value.value())
    }

    pub fn bindable_property_number_value(&self, property: &CoreHandle) -> Option<f32> {
        self.bindable_property_instance(property)?
            .with_downcast::<BindablePropertyNumber, _>(|property| property.base.property_value())
    }

    pub fn bindable_property_comparison_value(
        &self,
        property: &CoreHandle,
    ) -> Option<RuntimeComparisonValue> {
        let property = self.bindable_property_instance(property)?;
        property
            .with_downcast::<BindablePropertyNumber, _>(|property| {
                RuntimeComparisonValue::Number(property.base.property_value())
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyInteger, _>(|property| {
                    RuntimeComparisonValue::Uint(property.base.property_value())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyBoolean, _>(|property| {
                    RuntimeComparisonValue::Boolean(property.base.property_value())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyString, _>(|property| {
                    RuntimeComparisonValue::String(property.base.property_value().to_owned())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyColor, _>(|property| {
                    RuntimeComparisonValue::Color(property.base.property_value())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyEnum, _>(|property| {
                    RuntimeComparisonValue::Uint(property.base.property_value())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyTrigger, _>(|property| {
                    RuntimeComparisonValue::Uint(property.base.base.property_value())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyAsset, _>(|property| {
                    RuntimeComparisonValue::Uint(property.base.property_value())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyArtboard, _>(|property| {
                    RuntimeComparisonValue::Uint(property.base.property_value())
                })
            })
            .or_else(|| {
                property.with_downcast::<BindablePropertyViewModel, _>(|property| {
                    RuntimeComparisonValue::ViewModel(property.view_model_instance_value())
                })
            })
    }

    pub fn component_comparison_value(
        &self,
        object_id: u32,
        property_key: u32,
    ) -> Option<RuntimeComparisonValue> {
        let object = self.resolve_artboard_object(object_id)?;
        match CoreRegistry::property_field_id(property_key as i32) {
            crate::mechanical_port::source::core::field_types::core_double_type::CoreDoubleType::ID => {
                CoreRegistry::get_double_handle(&object, property_key as i32)
                    .map(RuntimeComparisonValue::Number)
            }
            crate::mechanical_port::source::core::field_types::core_bool_type::CoreBoolType::ID => {
                CoreRegistry::get_bool_handle(&object, property_key as i32)
                    .map(RuntimeComparisonValue::Boolean)
            }
            crate::mechanical_port::source::core::field_types::core_string_type::CoreStringType::ID => {
                CoreRegistry::get_string_handle(&object, property_key as i32)
                    .map(RuntimeComparisonValue::String)
            }
            crate::mechanical_port::source::core::field_types::core_color_type::CoreColorType::ID => {
                CoreRegistry::get_color_handle(&object, property_key as i32)
                    .map(RuntimeComparisonValue::Color)
            }
            crate::mechanical_port::source::core::field_types::core_uint_type::CoreUintType::ID => {
                CoreRegistry::get_uint_handle(&object, property_key as i32)
                    .map(RuntimeComparisonValue::Uint)
            }
            _ => None,
        }
    }

    pub fn artboard_layout_size(&self) -> Option<(f32, f32)> {
        self.artboard_instance
            .with_artboard(|artboard| (artboard.base.layout_width(), artboard.base.layout_height()))
    }

    pub fn bindable_source_changed_in_layer(
        &self,
        property: &CoreHandle,
        layer: Option<RuntimeStateMachineLayerInstanceWeakHandle>,
    ) -> bool {
        let Some(property) = self.bindable_property_instance(property) else {
            return false;
        };
        let Some(data_bind) = self.bindable_data_bind_to_target(&property) else {
            return false;
        };
        let source = data_bind
            .with(|data_bind| data_bind.as_data_bind().and_then(DataBind::source))
            .flatten();
        let Some(source) = source else {
            return false;
        };
        self.view_model_value_changed(&source, layer.as_ref())
    }

    fn layer_index(
        &self,
        layer: Option<&RuntimeStateMachineLayerInstanceWeakHandle>,
    ) -> Option<usize> {
        layer.and_then(|layer| {
            self.layers
                .iter()
                .position(|candidate| candidate.downgrade().ptr_eq(layer))
        })
    }

    fn change_baseline_for(
        &self,
        layer: Option<&RuntimeStateMachineLayerInstanceWeakHandle>,
    ) -> u64 {
        self.bindables.get().map_or(0, |b| {
            self.layer_index(layer)
                .and_then(|index| b.layer_changes.as_ref()?.get(index))
                .map_or(b.change_baseline, |window| window.baseline)
        })
    }

    /// The component-trigger change window, without per-layer use tracking.
    /// With no layer, use the instance's earliest layer baseline.
    pub fn change_pending(
        &self,
        sequence: u64,
        layer: Option<&RuntimeStateMachineLayerInstanceWeakHandle>,
    ) -> bool {
        self.bindables.get().is_some() && sequence > self.change_baseline_for(layer)
    }

    #[cfg(any(feature = "testing", feature = "tools"))]
    pub fn has_layer_change_windows(&self) -> bool {
        self.bindables
            .get()
            .is_some_and(|b| b.layer_changes.is_some())
    }

    #[cfg(any(feature = "testing", feature = "tools"))]
    pub fn tracks_view_model_changes(&self) -> bool {
        self.bindables.get().is_some()
    }

    pub fn view_model_trigger_pending_for_listeners(&self, value: &CoreHandle) -> bool {
        self.bindables.get().is_some_and(|b| {
            value
                .with(|v| {
                    v.as_view_model_instance_value()
                        .is_some_and(|v| v.change_sequence() > b.listener_baseline.get())
                })
                .unwrap_or(false)
        })
    }

    /// A value stays pending through its searched frame until this layer uses
    /// it. Creation/reset during another machine's advance inherits that
    /// machine's window; otherwise changes from before creation/reset expire.
    pub fn view_model_value_changed(
        &self,
        value: &CoreHandle,
        layer: Option<&RuntimeStateMachineLayerInstanceWeakHandle>,
    ) -> bool {
        let Some(b) = self.bindables.get() else {
            return false;
        };
        if !value
            .with(|v| {
                v.as_view_model_instance_value()
                    .is_some_and(|v| v.change_sequence() > self.change_baseline_for(layer))
            })
            .unwrap_or(false)
        {
            return false;
        }
        !b.changes_used
            .borrow()
            .iter()
            .any(|(used_layer, used_value)| {
                Self::same_change_layer(used_layer.as_ref(), layer) && used_value == value
            })
    }
    fn same_change_layer(
        left: Option<&RuntimeStateMachineLayerInstanceWeakHandle>,
        right: Option<&RuntimeStateMachineLayerInstanceWeakHandle>,
    ) -> bool {
        match (left, right) {
            (Some(left), Some(right)) => left.ptr_eq(right),
            (None, None) => true,
            _ => false,
        }
    }
    pub fn use_view_model_value(
        &self,
        value: &CoreHandle,
        layer: Option<RuntimeStateMachineLayerInstanceWeakHandle>,
    ) {
        let Some(b) = self.bindables.get() else {
            return;
        };
        let mut used = b.changes_used.borrow_mut();
        if !used
            .iter()
            .any(|(l, v)| Self::same_change_layer(l.as_ref(), layer.as_ref()) && v == value)
        {
            used.push((layer, value.clone()));
        }
    }

    fn mark_view_model_changes_searched(
        &mut self,
        layer: &RuntimeStateMachineLayerInstanceWeakHandle,
    ) {
        let index = self.layer_index(Some(layer));
        let Some(b) = self.bindables.get_mut() else {
            return;
        };
        b.change_searched = crate::source::viewmodel::viewmodel_instance_value::ViewModelInstanceValue::latest_change_sequence();
        if let Some(window) = index.and_then(|index| b.layer_changes.as_mut()?.get_mut(index)) {
            window.searched = b.change_searched;
        }
        let mut inactive = 0;
        let mut artboard = self.artboard_instance.upgrade().map(|a| a.core_handle());
        while let Some(current) = artboard {
            let context = current
                .with(|object| {
                    object
                        .as_artboard()
                        .and_then(|artboard| artboard.host_change_context())
                })
                .flatten();
            let Some((sequence, parent)) = context else {
                break;
            };
            inactive = inactive.max(sequence);
            artboard = parent;
        }
        b.change_baseline = b.change_baseline.max(inactive);
        if let Some(window) = index.and_then(|index| b.layer_changes.as_mut()?.get_mut(index)) {
            window.baseline = window.baseline.max(inactive);
        }
    }

    fn mark_frozen_layer_searched(&mut self, layer: &RuntimeStateMachineLayerInstanceWeakHandle) {
        let index = self.layer_index(Some(layer));
        if let Some(window) = self
            .bindables
            .get_mut()
            .and_then(|b| index.and_then(|index| b.layer_changes.as_mut()?.get_mut(index)))
        {
            window.searched = crate::source::viewmodel::viewmodel_instance_value::ViewModelInstanceValue::latest_change_sequence();
        }
    }

    fn forget_view_model_changes(&mut self) {
        let reads_pending = self
            .machine
            .with_downcast::<StateMachine, _>(StateMachine::reads_pending_changes)
            .unwrap_or(false);
        if let Some(b) = self.bindables.get_mut() {
            let sequence = crate::source::viewmodel::viewmodel_instance_value::ViewModelInstanceValue::latest_change_sequence();
            // Outside advance, old changes are not pending. During advance,
            // a new/reset machine starts in the enclosing machine's frame.
            let baseline = ADVANCING_CHANGE_BASELINE.with(Cell::get);
            b.change_baseline = if baseline != NOT_ADVANCING {
                baseline
            } else {
                sequence
            };
            b.change_searched = b.change_baseline;
            if reads_pending && !self.layers.is_empty() {
                b.layer_changes = Some(vec![
                        super::state_machine_instance_clusters::SMILayerChangeWindow {
                            baseline: b.change_baseline,
                            searched: b.change_baseline,
                        };
                        self.layers.len()
                    ]);
            }
            b.listener_baseline.set(sequence);
            b.changes_used.get_mut().clear();
        }
    }

    pub fn use_bindable_property_in_layer(
        &self,
        property: &CoreHandle,
        layer: Option<RuntimeStateMachineLayerInstanceWeakHandle>,
    ) {
        let Some(property) = self.bindable_property_instance(property) else {
            return;
        };
        let Some(data_bind) = self.bindable_data_bind_to_target(&property) else {
            return;
        };
        let source = data_bind
            .with(|data_bind| data_bind.as_data_bind().and_then(DataBind::source))
            .flatten();
        if let Some(source) = source {
            self.use_view_model_value(&source, layer);
        }
    }

    pub fn get_bool(&self, name: &str) -> Option<&SMIBool> {
        self.input_instances.iter().flatten().find_map(|instance| {
            let InputInstance::Bool(value) = instance else {
                return None;
            };
            (value.base.name() == name).then_some(value.as_ref())
        })
    }

    pub fn get_number(&self, name: &str) -> Option<&SMINumber> {
        self.input_instances.iter().flatten().find_map(|instance| {
            let InputInstance::Number(value) = instance else {
                return None;
            };
            (value.base.name() == name).then_some(value.as_ref())
        })
    }

    pub fn get_trigger(&self, name: &str) -> Option<&SMITrigger> {
        self.input_instances.iter().flatten().find_map(|instance| {
            let InputInstance::Trigger(value) = instance else {
                return None;
            };
            (value.base.name() == name).then_some(value.as_ref())
        })
    }

    pub fn get_bool_mut(&mut self, name: &str) -> Option<&mut SMIBool> {
        self.input_instances
            .iter_mut()
            .flatten()
            .find_map(|instance| {
                let InputInstance::Bool(value) = instance else {
                    return None;
                };
                (value.base.name() == name).then_some(value.as_mut())
            })
    }

    pub fn get_number_mut(&mut self, name: &str) -> Option<&mut SMINumber> {
        self.input_instances
            .iter_mut()
            .flatten()
            .find_map(|instance| {
                let InputInstance::Number(value) = instance else {
                    return None;
                };
                (value.base.name() == name).then_some(value.as_mut())
            })
    }

    pub fn get_trigger_mut(&mut self, name: &str) -> Option<&mut SMITrigger> {
        self.input_instances
            .iter_mut()
            .flatten()
            .find_map(|instance| {
                let InputInstance::Trigger(value) = instance else {
                    return None;
                };
                (value.base.name() == name).then_some(value.as_mut())
            })
    }

    pub fn set_parent_state_machine_instance(
        &mut self,
        instance: RuntimeStateMachineInstanceWeakHandle,
    ) {
        self.parent_state_machine_instance = instance;
    }

    pub fn parent_state_machine_instance(&self) -> Option<RuntimeStateMachineInstanceHandle> {
        self.parent_state_machine_instance.upgrade()
    }

    pub fn set_parent_nested_artboard(&mut self, artboard: CoreHandle) {
        self.parent_nested_artboard = Some(artboard);
    }

    pub fn parent_nested_artboard(&self) -> Option<CoreHandle> {
        self.parent_nested_artboard.clone()
    }

    pub fn add_nested_event_listener(&mut self, listener: RuntimeStateMachineInstanceWeakHandle) {
        self.nested_event_notifier
            .add_nested_event_listener(listener);
    }
    pub fn remove_nested_event_listener(
        &mut self,
        listener: RuntimeStateMachineInstanceWeakHandle,
    ) {
        self.nested_event_notifier
            .remove_nested_event_listener(listener);
    }
    pub fn nested_event_listeners(&self) -> Vec<RuntimeStateMachineInstanceWeakHandle> {
        self.nested_event_notifier.nested_event_listeners()
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn nested_event_notifier_count(&self) -> usize {
        self.nested_event_listener.notifier_count()
    }
    pub fn set_nested_artboard(&mut self, artboard: CoreHandle) {
        self.nested_event_notifier.set_nested_artboard(artboard);
    }

    pub fn report_event(&mut self, event: CoreHandle, seconds_delay: f32) {
        self.wake_row();
        static NEXT_HOST_EVENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let report = EventReport {
            event: Some(event),
            seconds_delay,
            host_sequence: NEXT_HOST_EVENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            host_view_model_instance_id: self
                .data_context()
                .as_ref()
                .and_then(|context| {
                    context.with_context(|context| context.main_view_model_instance())
                })
                .as_ref()
                .map(crate::host_viewmodel::view_model_identity),
            listener_target: self.performing_listener_target,
            field_text: self.performing_listener_field_text(),
        };
        self.ensure_reporting().reported_events.push(report);
    }

    /// The text of the field the performing listener is on, read now, so a
    /// report carries the text as it stands when the event is reported. A
    /// player step's `FieldTextWindow` bounds the copies.
    fn performing_listener_field_text(&self) -> Option<FieldText> {
        self.resolve_artboard_object(self.performing_listener_target?)?
            .with(|target| {
                target
                    .as_text_input()
                    .map(|field| FieldTextWindow::copy(field.base.text()))
            })
            .flatten()
            .flatten()
    }

    pub fn reported_event_count(&self) -> usize {
        self.reporting.get().map_or(0, |reporting| {
            reporting.events_applied_during_loop.len() + reporting.reported_events.len()
        })
    }

    pub fn has_pending_listener_view_model_reports(&self) -> bool {
        self.reporting
            .get()
            .is_some_and(|reporting| !reporting.reported_listener_view_models.borrow().is_empty())
    }

    pub fn has_pending_event_reports(&self) -> bool {
        self.reporting
            .get()
            .is_some_and(|reporting| !reporting.reported_events.is_empty())
    }

    pub fn reported_event_at(&self, mut index: usize) -> EventReport {
        let Some(reporting) = self.reporting.get() else {
            return EventReport::default();
        };
        if index < reporting.events_applied_during_loop.len() {
            return reporting.events_applied_during_loop[index].clone();
        }
        index -= reporting.events_applied_during_loop.len();
        reporting
            .reported_events
            .get(index)
            .cloned()
            .unwrap_or_default()
    }

    pub fn notify(&mut self, events: &[EventReport], context: CoreHandle) {
        self.notify_event_listeners(events, Some(context));
        self.data_bind_container.update_data_binds(false);
    }

    pub fn notify_nested(&mut self, events: &[EventReport], context: Option<CoreHandle>) {
        self.notify_event_listeners(events, context);
        self.data_bind_container.update_data_binds(false);
    }

    fn notify_listener_view_models(&mut self, events: &[RuntimeListenerViewModelWeakHandle]) {
        for view_model in events {
            let Some(listener) = view_model.with_listener(|view_model| view_model.listener.clone())
            else {
                continue;
            };
            let index = self
                .reporting
                .get()
                .and_then(|reporting| {
                    reporting
                        .listener_view_models
                        .iter()
                        .position(|candidate| candidate.downgrade().ptr_eq(view_model))
                })
                .expect("a reported view-model listener remains owned until dispatch");
            self.perform_listener_changes(&listener, ListenerInvocation::view_model_change(index));
        }
    }

    fn notify_event_listeners(&mut self, events: &[EventReport], source: Option<CoreHandle>) {
        if events.is_empty() {
            return;
        }
        let mut index = 0;
        while index
            < self
                .machine
                .with_downcast::<StateMachine, _>(StateMachine::listener_count)
                .unwrap_or(0)
        {
            let listener = self
                .machine
                .with_downcast::<StateMachine, _>(|machine| machine.listener(index))
                .flatten();
            index += 1;
            let Some(listener) = listener else {
                continue;
            };
            let target = self.resolve_artboard_object(Self::listener_target_id(&listener));
            if !self.listener_has(&listener, ListenerType::Event) {
                continue;
            }
            if source
                .as_ref()
                .is_some_and(|source| target.as_ref() != Some(source))
            {
                continue;
            }
            for report in events {
                let source_artboard = if let Some(source) = source.as_ref() {
                    source
                        .with(|source| {
                            source
                                .as_nested_artboard()
                                .and_then(|nested| nested.artboard_instance_default())
                        })
                        .flatten()
                        .map(|artboard| artboard.downgrade())
                        .expect("an event source retains its nested ArtboardInstance")
                } else {
                    self.artboard_instance.clone()
                };
                if source.is_none() {
                    let resolved_target = source_artboard
                        .with_artboard(|artboard| {
                            let target =
                                artboard.resolve_handle(Self::listener_target_id(&listener))?;
                            // Old files can target another Artboard whose event
                            // index also resolves here. Only this Artboard's
                            // identity bypasses the Event predicate.
                            let current = crate::mechanical_port::source::core::CoreObject::core(
                                &artboard.base,
                            )
                            .handle();
                            Some((target, current))
                        })
                        .flatten();
                    if resolved_target.as_ref().is_some_and(|(target, current)| {
                        current.as_ref() != Some(target) && !target.is_type_of(EventBase::TYPE_KEY)
                    }) {
                        continue;
                    }
                }
                let single_event =
                    listener.with_downcast::<StateMachineListenerSingle, _>(|listener| {
                        listener.base.event_id()
                    });
                if let Some(event_id) = single_event {
                    if source_artboard
                        .with_artboard(|artboard| artboard.resolve_handle(event_id))
                        .flatten()
                        .as_ref()
                        == report.event.as_ref()
                    {
                        let Some(event) = report.event.as_ref() else {
                            continue;
                        };
                        self.perform_listener_changes(
                            &listener,
                            ListenerInvocation::reported_event(event.clone(), report.seconds_delay),
                        );
                        break;
                    }
                } else {
                    let mut input_index = 0;
                    loop {
                        let input = listener
                            .with(|listener| {
                                listener
                                    .state_machine_listener_input_types()
                                    .expect("a listener retains its input types")
                                    .get(input_index)
                                    .cloned()
                            })
                            .flatten();
                        let Some(input) = input else {
                            break;
                        };
                        input_index += 1;
                        let Some(event_id) = input.with_downcast::<crate::mechanical_port::source::animation::listener_types::listener_input_type_event::ListenerInputTypeEvent, _>(|input| input.base.event_id()) else {
                            continue;
                        };
                        if source_artboard
                            .with_artboard(|artboard| artboard.resolve_handle(event_id))
                            .flatten()
                            .as_ref()
                            == report.event.as_ref()
                        {
                            let Some(event) = report.event.as_ref() else {
                                continue;
                            };
                            self.perform_listener_changes(
                                &listener,
                                ListenerInvocation::reported_event(
                                    event.clone(),
                                    report.seconds_delay,
                                ),
                            );
                            break;
                        }
                    }
                }
            }
        }
        let listeners = self.nested_event_listeners();
        if let Some(nested_artboard) = self.nested_event_notifier.nested_artboard() {
            for listener in listeners {
                listener
                    .with_instance_mut(|listener| listener.notify(events, nested_artboard.clone()));
            }
        }
        for report in events {
            let Some(event) = report.event.as_ref() else {
                continue;
            };
            event.with_downcast_mut::<AudioEvent, _>(AudioEvent::play);
        }
    }

    pub fn current_animation_count(&mut self) -> usize {
        self.layers
            .iter()
            .filter(|layer| {
                layer
                    .with_layer_mut(StateMachineLayerInstance::current_animation)
                    .is_some()
            })
            .count()
    }

    pub fn current_animation_by_index(
        &mut self,
        index: usize,
    ) -> Option<RuntimeStateInstanceHandle> {
        self.layers
            .iter()
            .filter_map(|layer| layer.with_layer_mut(StateMachineLayerInstance::current_animation))
            .nth(index)
    }

    pub fn state_changed_count(&self) -> usize {
        self.layers
            .iter()
            .filter(|layer| layer.with_layer(|layer| layer.state_machine_changed_on_advance))
            .count()
    }

    pub fn state_changed_by_index(&mut self, index: usize) -> Option<CoreHandle> {
        let mut count = 0;
        for layer in &self.layers {
            if layer.with_layer(|layer| layer.state_machine_changed_on_advance) {
                if count == index {
                    return layer.with_layer_mut(StateMachineLayerInstance::current_state);
                }
                count += 1;
            }
        }
        None
    }

    pub fn live_capture_machines() -> u32 {
        LIVE_CAPTURE_MACHINES.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn capture_pass_visits() -> u64 {
        CAPTURE_PASS_VISITS.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn capture_topology_changed() {
        use std::sync::atomic::Ordering::Relaxed;
        if CAPTURE_EPOCH.fetch_add(1, Relaxed).wrapping_add(1) == 0 {
            CAPTURE_EPOCH.fetch_add(1, Relaxed);
        }
    }
    pub fn set_capture_run_by_host(&mut self, value: bool) {
        self.capture_run_by_host = value;
    }
    pub fn has_capture_listeners(&self) -> bool {
        self.input_extras()
            .is_some_and(|extras| !extras.capture_hits.is_empty())
            || self
                .hit_components
                .iter()
                .any(|hit| hit.has_capture_listeners())
    }
    fn tree_has_capture_listeners(&self) -> bool {
        let epoch = CAPTURE_EPOCH.load(std::sync::atomic::Ordering::Relaxed);
        if self
            .input_extras()
            .is_none_or(|extras| extras.capture_tree_epoch != epoch)
        {
            let has = self.has_capture_listeners();
            let mut extras = self.ensure_input_extras();
            extras.capture_tree_epoch = epoch;
            extras.capture_tree_has = has;
        }
        self.input_extras().unwrap().capture_tree_has
    }
    pub fn pointer_occluded_at(&self, position: Vec2D) -> bool {
        let (position, collapsed) = self.normalize_pointer_position(position);
        !collapsed
            && self
                .hit_components
                .iter()
                .any(|hit| hit.blocks_capture(position))
    }
    pub fn is_pointer_disabled(&self, pointer_id: i32) -> bool {
        self.disabled_pointer_ids.contains(&pointer_id)
    }
    pub fn hover_exit(&mut self, position: Vec2D, pointer_id: i32) -> HitResult {
        let disabled = self.is_pointer_disabled(pointer_id);
        let result = self.pointer_exit(position, pointer_id);
        if disabled {
            self.disable_pointer_events(pointer_id);
        }
        result
    }
    pub fn capture_pointer(
        &mut self,
        position: Vec2D,
        hit_type: ListenerType,
        pointer_id: i32,
        timestamp: f32,
        button: PointerButton,
    ) -> HitResult {
        self.drain_deferred_gesture_cancel();
        if Self::live_capture_machines() == 0 {
            return HitResult::None;
        }
        #[cfg(any(test, feature = "testing"))]
        CAPTURE_PASS_VISITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (position, collapsed) = self.normalize_pointer_position(position);
        let has_local = self
            .input_extras()
            .is_some_and(|extras| !extras.capture_hits.is_empty());
        let mut result = if has_local {
            self.capture_local_pointer(position, hit_type, pointer_id, timestamp, button, collapsed)
        } else {
            HitResult::None
        };
        let hits = self.hit_components.clone();
        let mut occluded = collapsed;
        let mut tested = 0;
        for (i, hit) in hits.iter().enumerate() {
            if !hit.has_capture_listeners() {
                continue;
            }
            while !occluded && tested < i {
                if hits[tested].blocks_capture(position) {
                    occluded = true;
                }
                tested += 1;
            }
            result = combine_hit_results(
                result,
                hit.capture_pointer(
                    position,
                    if occluded {
                        ListenerType::Exit
                    } else {
                        hit_type
                    },
                    pointer_id,
                    timestamp,
                    button,
                ),
            );
        }
        result
    }
    fn capture_local_pointer(
        &mut self,
        position: Vec2D,
        hit_type: ListenerType,
        pointer_id: i32,
        timestamp: f32,
        button: PointerButton,
        collapsed: bool,
    ) -> HitResult {
        if hit_type == ListenerType::Down {
            self.release_pointer_claims(pointer_id, button, false);
        }
        let (groups, hits) = {
            let extras = self.input_extras().unwrap();
            (extras.capture_groups.clone(), extras.capture_hits.clone())
        };
        for group in &groups {
            group.with_group(|g| g.reset(pointer_id));
        }
        let mut drag_ended = Vec::new();
        if collapsed {
            for group in &groups {
                group.with_group(|g| g.cancel_pointers(position, timestamp, &mut drag_ended));
            }
        } else if hit_type != ListenerType::Exit {
            for capture in &hits {
                if !capture
                    .group
                    .with_group(|g| g.is_pointer_disabled(pointer_id))
                    && capture.hit.hit_test(position)
                {
                    capture.group.with_group(|g| g.hover(pointer_id));
                }
            }
        }
        let mut occluders = Vec::new();
        if !collapsed && hit_type != ListenerType::Exit {
            let lowest = hits.iter().map(|h| h.draw_index).max().unwrap_or(0);
            for (i, hit) in self.hit_components.iter().take(lowest).enumerate() {
                if hit.blocks_capture(position) {
                    occluders.push((i, hierarchy_component(hit.as_ref())));
                }
            }
        }
        let mut result = HitResult::None;
        for capture in hits {
            if capture
                .group
                .with_group(|g| g.is_consumed() || g.is_pointer_disabled(pointer_id))
            {
                continue;
            }
            let can_hit = !collapsed
                && !occluders.iter().any(|(index, component)| {
                    *index < capture.draw_index
                        && !component_within(component.clone(), &capture.target)
                });
            capture.group.with_group(|g| {
                g.process_event(
                    &capture.hit.component(),
                    position,
                    pointer_id,
                    hit_type,
                    button,
                    can_hit,
                    timestamp,
                    self,
                )
            });
            if can_hit
                && capture
                    .group
                    .with_group(|g| g.is_pointer_hovered(pointer_id))
            {
                result = HitResult::Hit;
                if hit_type == ListenerType::Down
                    && capture
                        .group
                        .with_group(|g| g.listener_handle())
                        .is_some_and(|listener| {
                            listener
                                .with(|listener| {
                                    super::state_machine_listener::claims_press(listener, button)
                                })
                                .unwrap_or(false)
                        })
                {
                    self.claim_pointer(capture.target, pointer_id, button);
                }
            }
        }
        for (id, button) in drag_ended {
            self.drag_end(position, timestamp, id, button);
        }
        if hit_type == ListenerType::Exit {
            for group in &groups {
                group.with_group(|g| g.release_event(pointer_id));
            }
        }
        result
    }
    fn claim_pointer(&mut self, scope: CoreHandle, pointer_id: i32, button: PointerButton) {
        let existing = self.input_extras().and_then(|extras| {
            extras
                .pointer_claims
                .iter()
                .find(|claim| {
                    claim.pointer_id == pointer_id && claim.scope == scope && claim.button == button
                })
                .cloned()
        });
        if existing.is_some() {
            return;
        }
        let other = self.input_extras().and_then(|extras| {
            extras
                .pointer_claims
                .iter()
                .find(|claim| claim.pointer_id == pointer_id && claim.scope == scope)
                .cloned()
        });
        if let Some(mut claim) = other {
            claim.button = button;
            self.ensure_input_extras().pointer_claims.push(claim);
            return;
        }
        let (hits, capture_groups) = self.claim_reach(&scope);
        for hit in &hits {
            hit.disable_pointer_events(pointer_id);
        }
        for group in &capture_groups {
            group.with_group(|g| g.disable(pointer_id));
        }
        let claim = PointerClaim {
            scope,
            pointer_id,
            button,
            hits,
            capture_groups,
        };
        self.ensure_input_extras().pointer_claims.push(claim);
    }
    /// What a claim scoped to `scope` turns its pointer off in: the hits in
    /// the scope, and the groups of the capture hits under it.
    fn claim_reach(
        &self,
        scope: &CoreHandle,
    ) -> (Vec<Rc<dyn HitComponent>>, Vec<RuntimeListenerGroupHandle>) {
        let hits = self
            .hit_components
            .iter()
            .filter(|hit| component_within(hierarchy_component(hit.as_ref()), scope))
            .cloned()
            .collect();
        let mut capture_groups: Vec<RuntimeListenerGroupHandle> = Vec::new();
        let captures = self
            .input_extras()
            .map(|e| e.capture_hits.clone())
            .unwrap_or_default();
        for capture in captures {
            if capture.target != *scope
                && component_within(Some(capture.target), scope)
                && !capture_groups.iter().any(|g| g.ptr_eq(&capture.group))
            {
                capture_groups.push(capture.group);
            }
        }
        (hits, capture_groups)
    }
    fn release_pointer_claims(
        &mut self,
        pointer_id: i32,
        button: PointerButton,
        any_button: bool,
    ) -> bool {
        if self
            .input_extras()
            .is_none_or(|e| e.pointer_claims.is_empty())
        {
            return false;
        }
        let released = {
            let mut extras = self.ensure_input_extras();
            let mut released = Vec::new();
            let mut i = 0;
            while i < extras.pointer_claims.len() {
                let claim = &extras.pointer_claims[i];
                if claim.pointer_id == pointer_id && (any_button || claim.button == button) {
                    released.push(extras.pointer_claims.remove(i));
                } else {
                    i += 1;
                }
            }
            released
        };
        for claim in &released {
            for hit in &claim.hits {
                hit.enable_pointer_events(pointer_id);
            }
            for group in &claim.capture_groups {
                group.with_group(|g| g.enable(pointer_id));
            }
        }
        if !released.is_empty() {
            self.apply_pointer_claims(pointer_id);
        }
        !released.is_empty()
    }
    fn apply_pointer_claims(&self, pointer_id: i32) {
        if self.is_pointer_disabled(pointer_id) {
            for hit in &self.hit_components {
                hit.disable_pointer_events(pointer_id);
            }
            let groups = self
                .input_extras()
                .map(|e| e.capture_groups.clone())
                .unwrap_or_default();
            for group in groups {
                group.with_group(|g| g.disable(pointer_id));
            }
            return;
        }
        let claims = self
            .input_extras()
            .map(|e| e.pointer_claims.clone())
            .unwrap_or_default();
        for claim in claims.iter().filter(|claim| claim.pointer_id == pointer_id) {
            for hit in &claim.hits {
                hit.disable_pointer_events(pointer_id);
            }
            for group in &claim.capture_groups {
                group.with_group(|g| g.disable(pointer_id));
            }
        }
    }
    pub fn enable_pointer_events(&mut self, pointer_id: i32) {
        self.disabled_pointer_ids.retain(|id| *id != pointer_id);
        for component in &self.hit_components {
            component.enable_pointer_events(pointer_id);
        }
        let groups = self
            .input_extras()
            .map(|e| e.capture_groups.clone())
            .unwrap_or_default();
        for group in groups {
            group.with_group(|g| g.enable(pointer_id));
        }
        self.apply_pointer_claims(pointer_id);
    }
    pub fn disable_pointer_events(&mut self, pointer_id: i32) {
        if !self.disabled_pointer_ids.contains(&pointer_id) {
            self.disabled_pointer_ids.push(pointer_id);
        }
        self.apply_pointer_claims(pointer_id);
    }

    pub fn has_listeners(&self) -> bool {
        !self.hit_components.is_empty()
    }

    pub fn has_focus_nodes(&self) -> bool {
        self.focus_manager().is_some_and(|manager| {
            manager.with_focus_manager_mut(FocusManager::has_focusable_content)
        })
    }

    pub fn focus_next(&mut self) -> bool {
        self.focus_manager()
            .is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_next))
    }

    pub fn focus_previous(&mut self) -> bool {
        self.focus_manager()
            .is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_previous))
    }

    pub fn focus_up(&mut self) -> bool {
        self.focus_manager()
            .is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_up))
    }

    pub fn focus_down(&mut self) -> bool {
        self.focus_manager()
            .is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_down))
    }

    pub fn focus_left(&mut self) -> bool {
        self.focus_manager()
            .is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_left))
    }

    pub fn focus_right(&mut self) -> bool {
        self.focus_manager()
            .is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_right))
    }

    pub fn clear_focus(&mut self) {
        if let Some(manager) = self.focus_manager() {
            manager.with_focus_manager_mut(FocusManager::clear_focus);
        }
    }

    /// The selected text of the focused element, via the active focus manager.
    /// Empty when nothing with a selection is focused.
    pub fn selected_text(&self) -> String {
        let Some(manager) = self.focus_manager() else {
            return String::new();
        };
        manager.with_focus_manager(FocusManager::selected_text)
    }

    pub fn duration_seconds(&self) -> f32 {
        -1.0
    }

    pub fn r#loop(&self) -> u8 {
        0
    }

    pub fn loop_value(&self) -> u8 {
        self.r#loop()
    }

    pub fn is_translucent(&self) -> bool {
        true
    }

    pub fn plays_audio(&self) -> bool {
        true
    }

    pub fn set_view_model_instance(&mut self, view_model_instance: CoreHandle) {
        if self.data_context().is_none() {
            let data_context =
                RuntimeDataContextHandle::new(DataContext::new(Some(view_model_instance)));
            self.data_bind_container
                .set_data_bind_context(Some(data_context.clone()));
            data_context.with_context_mut(|context| {
                context.add_state_machine_dependent_container(self.occurrence.clone());
            });
            return;
        }
        self.data_context()
            .unwrap()
            .set_main_view_model_instance(Some(view_model_instance));
    }

    pub fn set_global_view_model_instance(
        &mut self,
        name: &str,
        view_model_instance: impl Into<Option<CoreHandle>>,
    ) -> bool {
        let view_model_instance = view_model_instance.into();
        let Some(file) = self
            .artboard_instance
            .with_artboard(|artboard| artboard.base.file())
        else {
            return false;
        };
        let Some((slot_key, count, slot_view_model)) = file.with_file(|file| {
            let slot_key = file.view_model_id(name);
            (
                slot_key,
                file.view_model_count(),
                file.view_model(slot_key as usize),
            )
        }) else {
            return false;
        };
        if slot_key >= count as u32 {
            return false;
        }
        let Some(slot_view_model) = slot_view_model else {
            return false;
        };
        if slot_view_model.with_downcast::<ViewModel, _>(|view_model| {
            view_model.base.view_model_type() == ViewModelType::Global as u32
        }) != Some(true)
        {
            return false;
        }
        if self.data_context().is_none() {
            if view_model_instance.is_none() {
                return true;
            }
            let data_context = RuntimeDataContextHandle::new(DataContext::new(None));
            self.data_bind_container
                .set_data_bind_context(Some(data_context.clone()));
            data_context.with_context_mut(|context| {
                context.add_state_machine_dependent_container(self.occurrence.clone());
            });
        }
        self.data_context().unwrap().with_context_mut(|context| {
            context.set_view_model_instance_for_slot(slot_key, view_model_instance);
        });
        true
    }

    pub fn bind(&mut self) {
        if self.data_context().is_none() {
            let data_context = RuntimeDataContextHandle::new(DataContext::new(None));
            self.data_bind_container
                .set_data_bind_context(Some(data_context.clone()));
            data_context.with_context_mut(|context| {
                context.add_state_machine_dependent_container(self.occurrence.clone());
            });
        }
        self.complete_view_model_instances();
        let data_context = self.data_context().unwrap();
        if let Some(artboard) = self.artboard_instance.upgrade() {
            artboard.internal_data_context(data_context.clone());
        }
        self.internal_data_context(data_context);
    }

    fn complete_view_model_instances(&mut self) {
        let Some(file) = self
            .artboard_instance
            .with_artboard(|artboard| artboard.base.file())
        else {
            return;
        };
        let data_context = self.data_context().unwrap();
        if data_context
            .with_context(DataContext::main_view_model_instance)
            .is_none()
        {
            let artboard_source = self
                .artboard_instance
                .with_artboard(|artboard| artboard.base.artboard_source_handle())
                .flatten();
            let main = artboard_source
                .and_then(|artboard| {
                    file.with_file_mut(|file| {
                        file.create_default_view_model_instance_for_artboard(artboard)
                    })
                })
                .flatten();
            if let Some(main) = main {
                data_context.set_main_view_model_instance(Some(main));
            }
        }
        let global_view_models = file
            .with_file(|file| file.global_view_models())
            .unwrap_or_default();
        for view_model in global_view_models {
            let Some(name) = view_model
                .with_downcast::<ViewModel, _>(|view_model| view_model.base.name().to_owned())
            else {
                continue;
            };
            let Some(slot_key) = file.with_file(|file| file.view_model_id(&name)) else {
                continue;
            };
            if data_context
                .with_context(|context| context.instance_for_slot(slot_key))
                .is_some()
            {
                continue;
            }
            let instance = file
                .with_file_mut(|file| file.create_default_view_model_instance(view_model))
                .flatten();
            if let Some(instance) = instance {
                data_context.with_context_mut(|context| {
                    context.set_view_model_instance_for_slot(slot_key, Some(instance));
                });
            }
        }
    }

    pub fn bind_view_model_instance(&mut self, view_model_instance: impl Into<Option<CoreHandle>>) {
        let Some(view_model_instance) = view_model_instance.into() else {
            self.clear_data_context();
            if let Some(artboard) = self.artboard_instance.upgrade() {
                artboard.unbind();
            }
            return;
        };
        self.set_view_model_instance(view_model_instance);
        self.bind();
    }

    pub fn bind_view_model_instance_handle(&mut self, view_model_instance: CoreHandle) {
        self.bind_view_model_instance(view_model_instance);
    }

    pub fn global_view_model_instance(&self, name: &str) -> Option<CoreHandle> {
        let data_context = self.data_context()?;
        let file = self
            .artboard_instance
            .with_artboard(|artboard| artboard.base.file())?;
        let slot = file.with_file(|file| file.view_model_id(name))?;
        data_context.with_context(|context| context.instance_for_slot(slot))
    }

    pub fn bind_data_context(&mut self, data_context: RuntimeDataContextHandle) {
        self.clear_data_context();
        data_context.with_context_mut(|context| {
            context.add_state_machine_dependent_container(self.occurrence.clone());
        });
        if let Some(artboard) = self.artboard_instance.upgrade() {
            artboard.clear_data_context();
            artboard.internal_data_context(data_context.clone());
        }
        self.internal_data_context(data_context);
    }

    pub fn bind_data_context_handle(&mut self, data_context: RuntimeDataContextHandle) {
        self.bind_data_context(data_context);
    }

    pub fn inherit_data_context(&mut self, data_context: RuntimeDataContextHandle) {
        data_context.with_context_mut(|context| {
            context.add_state_machine_dependent_container(self.occurrence.clone());
        });
        self.internal_data_context(data_context);
    }

    pub fn inherit_data_context_handle(&mut self, data_context: RuntimeDataContextHandle) {
        self.inherit_data_context(data_context);
    }

    pub fn set_data_context(&mut self, data_context: RuntimeDataContextHandle) {
        self.clear_data_context();
        self.internal_data_context(data_context);
    }

    pub fn set_data_context_handle(&mut self, data_context: RuntimeDataContextHandle) {
        self.set_data_context(data_context);
    }

    pub fn data_context(&self) -> Option<RuntimeDataContextHandle> {
        self.data_bind_container.data_bind_context()
    }

    pub fn data_context_handle(&self) -> Option<RuntimeDataContextHandle> {
        self.data_context()
    }

    pub fn internal_data_context_handle(&mut self, data_context: RuntimeDataContextHandle) {
        if self
            .data_context()
            .is_some_and(|current| current.ptr_eq(&data_context))
        {
            self.internal_data_context(data_context);
            return;
        }
        self.internal_data_context(data_context);
    }

    fn init_scripted_objects(&mut self) {
        for object in self
            .scripting
            .get()
            .into_iter()
            .flat_map(|scripting| scripting.objects.iter().map(|(_, object)| object.clone()))
            .collect::<Vec<_>>()
        {
            let properties = object.with_downcast::<crate::mechanical_port::source::animation::scripted_listener_action::ScriptedListenerAction, _>(|object| object.properties.clone())
                .or_else(|| object.with_downcast::<crate::mechanical_port::source::animation::scripted_transition_condition::ScriptedTransitionCondition, _>(|object| object.properties.clone()))
                .or_else(|| object.with_downcast::<crate::source::scripted::scripted_interpolator::ScriptedInterpolator, _>(|object| object.properties.clone()))
                .expect("a state-machine scripted occurrence retains its concrete owner");
            let mut host = ScriptUpdateRequestHost::default();
            ScriptedObject::reinit_occurrence(&object, &properties, &mut host);
            if host.take_requested() {
                ScriptedObject::apply_update_request(&object);
            }
        }
    }

    fn internal_data_context(&mut self, data_context: RuntimeDataContextHandle) {
        // Check at bind: nested artboards create machines before acquiring
        // their host. A root host tracks a window even without own conditions.
        if self
            .artboard_instance
            .with_artboard(|artboard| artboard.host().is_none() && artboard.hosts_artboards())
            .expect("live state machine artboard")
        {
            self.ensure_bindables();
        }
        self.data_bind_container
            .bind_data_binds_from_context(data_context.clone());
        for listener in self
            .reporting
            .get()
            .into_iter()
            .flat_map(|reporting| &reporting.listener_view_models)
        {
            listener.with_listener_mut(|listener| listener.bind_from_context(data_context.clone()));
        }
        for (_, object) in self
            .scripting
            .get()
            .into_iter()
            .flat_map(|scripting| &scripting.objects)
        {
            object.with_mut(|object| {
                if let Some(object) = object.as_scripted_object_mut() {
                    object.set_data_context(Some(data_context.clone()));
                }
            });
        }
        self.init_scripted_objects();
    }

    pub fn rebind(&mut self) {
        let Some(data_context) = self.data_context() else {
            return;
        };
        if let Some(artboard) = self.artboard_instance.upgrade() {
            artboard.clear_data_context();
            artboard.internal_data_context(data_context.clone());
        }
        self.internal_data_context(data_context);
    }

    pub fn clear_data_context(&mut self) {
        if let Some(data_context) = self.data_context() {
            data_context.with_context_mut(|context| {
                context.remove_state_machine_dependent_container(&self.occurrence);
            });
            self.data_bind_container.set_data_bind_context(None);
        }
        for listener in self
            .reporting
            .get()
            .into_iter()
            .flat_map(|reporting| &reporting.listener_view_models)
        {
            listener.with_listener_mut(ListenerViewModel::clear_data_context);
        }
    }

    pub fn relink_data_context(&mut self) {
        self.settling.unsettle();
        if let Some(artboard) = self.artboard_instance.upgrade() {
            artboard.relink_data_context();
        }
    }

    pub fn main_view_model_instance_changed(&self) {
        self.settling.unsettle();
        if let Some(artboard) = self.artboard_instance.upgrade() {
            Artboard::main_view_model_instance_changed_handle(&artboard.core_handle());
        }
    }

    pub fn drop_instance_value_binds_targeting(&self, target: &CoreHandle) {
        self.data_bind_container
            .drop_instance_value_binds_targeting(target);
        if let Some(artboard) = self.artboard_instance.upgrade() {
            if let Some(container) = artboard.core_handle().data_bind_container() {
                container.drop_instance_value_binds_targeting(target);
            }
        }
    }

    pub fn rebuild_data_bind(&mut self, data_bind: CoreHandle) {
        crate::mechanical_port::source::data_bind::data_bind_context::DataBindContext::bind_from_context_handle(&data_bind, self.data_context());
    }

    fn unbind(&mut self) {
        self.clear_data_context();
        self.data_bind_container.unbind_data_binds();
    }

    fn add_data_bind(&mut self, data_bind: CoreHandle) {
        self.data_bind_container.add_data_bind(data_bind);
    }

    pub fn add_dirty_data_bind(&mut self, data_bind: CoreHandle) {
        self.data_bind_container.add_dirty_data_bind(data_bind);
    }

    pub fn bindable_property_instance(&self, property: &CoreHandle) -> Option<CoreHandle> {
        self.bindables.get()?.property_instances.find(property)
    }

    pub fn bindable_data_bind_to_source(&self, property: &CoreHandle) -> Option<CoreHandle> {
        self.bindables
            .get()?
            .data_binds_to_source
            .get(property)
            .cloned()
    }

    pub fn bindable_data_bind_to_target(&self, property: &CoreHandle) -> Option<CoreHandle> {
        self.bindables
            .get()?
            .data_binds_to_target
            .get(property)
            .cloned()
    }

    pub fn find_transition_property_instance(
        &self,
        transition: &CoreHandle,
        property_key: u32,
    ) -> Option<CoreHandle> {
        self.bindables
            .get()?
            .transition_property_instances
            .get(transition)
            .and_then(|properties| properties.get(&property_key))
            .cloned()
    }

    pub fn scripted_object(&self, source: &CoreHandle) -> Option<CoreHandle> {
        self.scripting.get()?.find(source)
    }

    pub fn perform_scripted_listener(
        &mut self,
        owner: &CoreHandle,
        invocation: &ListenerInvocation,
    ) {
        let mut host = ScriptUpdateRequestHost::default();
        crate::mechanical_port::source::animation::scripted_listener_action::ScriptedListenerAction::perform_stateful(
            owner, &invocation.to_script_invocation(), &mut host,
        );
        if host.take_requested() {
            ScriptedObject::apply_update_request(owner);
        }
    }

    pub fn evaluate_scripted_condition(&self, owner: &CoreHandle) -> bool {
        let mut host = ScriptUpdateRequestHost::default();
        let result = crate::mechanical_port::source::animation::scripted_transition_condition::ScriptedTransitionCondition::evaluate_stateful(owner, &mut host);
        if host.take_requested() {
            ScriptedObject::apply_update_request(owner);
        }
        result
    }

    pub fn perform_scripted_pointer(
        &mut self,
        owner: &CoreHandle,
        hit_type: ListenerType,
        can_hit: bool,
        position: Vec2D,
        pointer_id: i32,
        timestamp: f32,
    ) -> HitResult {
        use crate::scripting::{ScriptMethod, ScriptedDrawablePointerHit};
        let Some((method, local)) = owner
            .with(|owner| {
                let scripted = owner.as_scripted_object()?;
                scripted.script_asset()?;
                if scripted.self_ref() == 0 {
                    return None;
                }
                let (accepts, method) = if can_hit {
                    match hit_type {
                        ListenerType::Down => {
                            (scripted.wants_pointer_down(), ScriptMethod::PointerDown)
                        }
                        ListenerType::Up => (scripted.wants_pointer_up(), ScriptMethod::PointerUp),
                        ListenerType::DragStart | ListenerType::DragEnd => return None,
                        _ => (scripted.wants_pointer_move(), ScriptMethod::PointerMove),
                    }
                } else {
                    (scripted.wants_pointer_exit(), ScriptMethod::PointerExit)
                };
                if !accepts {
                    return None;
                }
                let transform = owner.as_world_transform_component()?.world_transform();
                let mut inverse = crate::mechanical_port::source::math::mat2d::Mat2D::default();
                if !transform.invert(&mut inverse) {
                    return None;
                }
                Some((method, inverse * position))
            })
            .flatten()
        else {
            return HitResult::None;
        };
        let mut host = ScriptUpdateRequestHost::default();
        let result = ScriptedObject::perform_pointer(
            owner,
            method,
            pointer_id,
            local,
            if can_hit {
                hit_type
            } else {
                ListenerType::Exit
            },
            timestamp,
            &mut host,
        );
        if host.take_requested() {
            ScriptedObject::apply_update_request(owner);
        }
        if result.invoked {
            owner.with_mut(|owner| {
                owner
                    .as_scripted_drawable_mut()
                    .expect("a pointer script retains its ScriptedDrawable")
                    .wake_advance()
            });
        }
        match result.hit {
            ScriptedDrawablePointerHit::None => HitResult::None,
            ScriptedDrawablePointerHit::Hit => HitResult::Hit,
            ScriptedDrawablePointerHit::HitOpaque => HitResult::HitOpaque,
        }
    }

    pub fn dispose(&mut self) {
        self.remove_event_listeners();
    }

    fn find_random_transition(
        &mut self,
        state_from: RuntimeStateInstanceHandle,
        layer_index: usize,
    ) -> Option<CoreHandle> {
        if layer_index >= self.layers.len() {
            return None;
        }
        let layer = self.layers[layer_index].clone();
        layer.with_layer_mut(|layer| layer.find_random_transition(self, state_from))
    }

    fn find_allowed_transition(
        &mut self,
        state_from: RuntimeStateInstanceHandle,
        layer_index: usize,
    ) -> Option<CoreHandle> {
        if layer_index >= self.layers.len() {
            return None;
        }
        let layer = self.layers[layer_index].clone();
        layer.with_layer_mut(|layer| layer.find_allowed_transition(self, state_from))
    }

    pub fn hit_components_count(&self) -> usize {
        self.hit_components.len()
    }

    /// Each listener group's mark of CSS content, in order (tests).
    #[cfg(test)]
    pub(crate) fn listener_groups_in_css(&self) -> Vec<bool> {
        self.listener_groups
            .iter()
            .map(|group| group.with_group(|group| group.in_css()))
            .collect()
    }

    /// Each hit component's `can_early_out` (`Some(flag)` for a `HitDrawable`,
    /// `None` for other hit kinds), in hit order (tests).
    #[cfg(test)]
    pub(crate) fn hit_components_can_early_out(&self) -> Vec<Option<bool>> {
        self.hit_components
            .iter()
            .map(|hit| {
                hit.as_hit_drawable()
                    .map(|drawable| drawable.can_early_out.get())
            })
            .collect()
    }

    /// Number of `rederive_tree_part` runs on this thread (tests).
    #[cfg(test)]
    pub(crate) fn rederive_count() -> u64 {
        REDERIVE_COUNT.with(Cell::get)
    }

    /// `(in_place, mapped)` hit sort counts on this thread (tests).
    #[cfg(test)]
    pub(crate) fn hit_sort_counts() -> (u64, u64) {
        (
            IN_PLACE_HIT_SORTS.with(Cell::get),
            MAPPED_HIT_SORTS.with(Cell::get),
        )
    }

    /// Whether `tree_sources` has been allocated for command-tree following (tests).
    #[cfg(test)]
    pub(crate) fn has_tree_sources(&self) -> bool {
        self.follows_tree()
    }

    #[cfg(any(test, feature = "tools"))]
    pub fn hit_component(&self, index: usize) -> Option<&dyn HitComponent> {
        self.hit_components.get(index).map(Rc::as_ref)
    }

    #[cfg(any(test, feature = "testing", feature = "tools"))]
    pub fn layer_state(&mut self, index: usize) -> Option<CoreHandle> {
        self.layers
            .get(index)
            .map(|layer| layer.with_layer_mut(StateMachineLayerInstance::current_state))
            .flatten()
    }

    fn remove_event_listeners(&mut self) {
        self.nested_event_listener
            .remove_from_nested_event_notifiers();
    }

    #[cfg(feature = "tools")]
    pub fn on_input_changed(
        &mut self,
        callback: Option<Box<dyn FnMut(RuntimeStateMachineInstanceWeakHandle, u64)>>,
    ) {
        *self.input_changed_callback.borrow_mut() =
            callback.map(|callback| Rc::new(RefCell::new(callback)));
    }

    #[cfg(feature = "tools")]
    pub fn on_data_bind_changed(&mut self, callback: fn()) {
        for data_bind in self.data_bind_container.data_binds().iter() {
            data_bind.with_downcast_mut::<crate::mechanical_port::source::data_bind::data_bind::DataBind, _>(|data_bind| {
                data_bind.set_changed_callback(callback);
            });
        }
    }
}

impl Drop for StateMachineInstance {
    fn drop(&mut self) {
        self.settling.destroying.set(true);
        if self
            .input_extras()
            .is_some_and(|extras| !extras.capture_hits.is_empty())
        {
            LIVE_CAPTURE_MACHINES.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            Self::capture_topology_changed();
        }
        let owns_semantic_manager = self.input_extras().is_some_and(|extras| {
            extras.external_semantic_manager.is_none() && extras.semantic_manager.is_some()
        });
        if owns_semantic_manager {
            if let Some(artboard) = self.artboard_instance.upgrade() {
                artboard.cleanup_semantic_tree();
            }
        }
        if let Some(extras) = self.input_extras() {
            extras.embedder_gamepads.clear();
        }
        self.unbind();
        self.input_instances.clear();
        self.listener_groups.clear();
        if let Some(artboard) = self.artboard_instance.upgrade() {
            let weak = self.occurrence.weak_instance();
            if let Some(dirty) = artboard.core_handle().artboard_dirty_handle() {
                dirty.forget_deferred_gesture_cancel(&weak);
            }
            if self.follows_tree {
                artboard.forget_following_machine(&weak);
            }
        }
        let data_binds = self.data_bind_container.data_binds().to_vec();
        self.data_bind_container.delete_data_binds();
        for data_bind in data_binds {
            data_bind.remove_occurrence();
        }
        self.layers.clear();
        self.settling.layers.borrow_mut().clear();
        self.settling.any_settled.set(false);
        if let Some(bindables) = self.bindables.get_mut() {
            bindables.property_instances.for_each_instance(|property| {
                property.remove_occurrence();
            });
            for (_, properties) in bindables.transition_property_instances.drain() {
                for (_, property) in properties {
                    property.remove_occurrence();
                }
            }
            bindables.property_instances.clear();
        }
        if let Some(reporting) = self.reporting.get_mut() {
            reporting.listener_view_models.clear();
        }
        if let Some(scripting) = self.scripting.get_mut() {
            for (_, object) in scripting.objects.drain(..) {
                object.remove_occurrence();
            }
        }
        // Rust fields drop in declaration order, unlike C++ members. Detach
        // listener groups before the inline focus manager, without a cell guard
        // across their destructors (which may synchronously invoke callbacks).
        let extras = std::mem::take(&mut *self.input_extras.borrow_mut());
        drop(extras);
    }
}

#[cfg(test)]
#[path = "state_machine_owner_order_tests.rs"]
mod state_machine_owner_order_tests;
