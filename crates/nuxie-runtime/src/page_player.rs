//! One transactional page operation for every embedding host.
pub mod command_buffer;
mod driver;
mod island;
mod renew;
mod reset;
mod text_field;
pub(crate) mod transition;
#[cfg(test)]
mod transition_tests;
pub use crate::FieldText;
pub use crate::drag_source::{SwipeDirection, SwipeReport};
pub use crate::mechanical_port::source::animation::press_group::{PressKind, PressReport};
pub use driver::*;
#[cfg(feature = "test-support")]
pub use island::island_drawn_clips;
pub use island::{ClipLayer, IslandFrame, IslandReadError, island_frame};
pub use text_field::{TextFieldLook, TextFieldReadError, scene_text, text_field_look};

use crate::mechanical_port::source::animation::state_machine_instance::FieldTextWindow;
use crate::source::input::focusable::{Key, KeyModifiers};
use crate::*;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashSet, VecDeque},
    rc::Rc,
};
const MAX_PLAYER_STEP_STATE_CHANGES: usize = 4096;
const MAX_PLAYER_STEP_RESULT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidArgument,
    NotFound,
    LimitExceeded,
    ReentrantCall,
    RuntimeError,
}
#[derive(Debug)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}
fn failure<T>(kind: ErrorKind, message: impl Into<String>) -> Result<T, Error> {
    Err(Error {
        kind,
        message: message.into(),
    })
}
fn budget_error((kind, message): BudgetFailure) -> Error {
    Error {
        kind,
        message: message.into(),
    }
}
fn policy_error(error: RuntimeValuePolicyError) -> ErrorKind {
    match error {
        RuntimeValuePolicyError::NotFound => ErrorKind::NotFound,
        RuntimeValuePolicyError::LimitExceeded => ErrorKind::LimitExceeded,
        RuntimeValuePolicyError::BorrowConflict => ErrorKind::ReentrantCall,
        _ => ErrorKind::InvalidArgument,
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum HostValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    List(Vec<HostValue>),
    Object(BTreeMap<String, HostValue>),
}
#[derive(Debug, Clone, PartialEq)]
pub struct HostCommand {
    pub name: String,
    pub payload: HostValue,
}
/// VM-specific integration. The runtime owns the timing and the returned commands.
pub trait Effects {
    fn begin(&self) -> Box<dyn EffectTransaction>;
}
pub trait EffectTransaction {
    fn finish(self: Box<Self>) -> Result<Vec<HostCommand>, ScriptError>;
}
#[derive(Default)]
pub(crate) struct Boundary {
    active: Cell<bool>,
    poisoned: Cell<bool>,
}
struct Guard {
    boundary: Rc<Boundary>,
    committed: bool,
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.boundary.active.set(false);
        if !self.committed || std::thread::panicking() {
            self.boundary.poisoned.set(true);
        }
    }
}
struct DragStartDistance(Cell<f32>);

impl Default for DragStartDistance {
    fn default() -> Self {
        Self(Cell::new(
            crate::drag_source::DEFAULT_DRAG_START_DISTANCE_POINTS,
        ))
    }
}

#[derive(Default)]
pub struct PagePlayer {
    pending_commands: Rc<RefCell<Vec<HostCommand>>>,
    driver: RefCell<Option<Box<dyn HostDriver>>>,
    /// Reports carried for the driver's first round of a later step, oldest
    /// first: what the last settle of a cut-off step made after its
    /// driver's last round, and the motions that ended. Taken from the
    /// front.
    undelivered_reports: RefCell<VecDeque<OwnedPlayerEvent>>,
    /// The CSS transitions the driver's writes started that are running
    /// (transition.rs), and whether the host asks for reduced motion.
    transitions: RefCell<transition::Transitions>,
    /// Pointer travel distance in points before a `DragSource` press becomes a
    /// drag. Defaults to 4 points (`DEFAULT_DRAG_START_DISTANCE_POINTS`).
    drag_start_distance: DragStartDistance,
    /// Our layer (UNIV-7709): a static page's router, an empty state machine
    /// instance the engine binds to the page's artboard once its tree holds
    /// a pressable element, so the page's pointers and keys reach it
    /// (`PagePlayer::fit_router`). A page whose tree never holds one has
    /// none, and takes its pointers as it always has: no hit. Which machine
    /// takes the page's inputs is `PagePlayer::input_machine`'s answer.
    router: RefCell<Option<StateMachineInstance>>,
    /// Whether the tree was looked at for a pressable element since it last
    /// changed: false at the first step, and after a step whose driver
    /// changed the page.
    router_looked: Cell<bool>,
}
#[derive(Debug)]
pub struct StateChange {
    pub layer_index: usize,
    pub state_core_type: u32,
    pub state_global_id: u32,
}
pub struct Output {
    pub keep_going: bool,
    pub dirty: bool,
    pub settled: bool,
    pub pointers: Vec<RuntimeHitResult>,
    /// The pointers a CSS scroll took in this step, each once, in the step
    /// whose move started the scroll: those presses are no longer taps
    /// (docs/CSS_LAYOUT.md, 4.5). Translated content lists none.
    pub taken_pointers: Vec<i32>,
    /// The swipes committed on CSS `DragSource` elements in this step, in the
    /// order their pointers lifted. Content without `DragSource` lists none.
    pub swipes: Vec<SwipeReport>,
    /// What the pressable elements took in this step, in the order they took
    /// it: a tap, a screen reader's tap, or a pressable field's change or
    /// submit, each naming its element as a command does
    /// (docs/CSS_LAYOUT.md, 4.8). Content with no pressable element lists
    /// none.
    pub presses: Vec<PressReport>,
    pub focus: Vec<u32>,
    pub states: Vec<StateChange>,
    pub events: Vec<OwnedPlayerEvent>,
    pub commands: Vec<HostCommand>,
    pub changes: Vec<RuntimeViewModelChange>,
    pub changed_owners: Vec<RuntimeOwnedViewModelHandle>,
    pub rule_reports: Vec<RuntimeValueRuleReport>,
    /// How many times the step asked its driver; 0 without a driver.
    pub driver_rounds: usize,
}
/// Publication is part of the transaction. Dropping this value before commit
/// rolls VM values back and poisons the occurrence after runtime mutation.
pub struct PendingStep<'a, G = ()> {
    _host_scope: G,
    pub output: Option<Output>,
    transaction: Option<RuntimeOwnedViewModelGraphTransaction>,
    _scope: Option<live_move::FrameScope>,
    rules: Option<Rc<RefCell<RuntimeValuePolicyOperation>>>,
    policy: Option<&'a RuntimeValuePolicy>,
    commands: Rc<RefCell<Vec<HostCommand>>>,
    deferred: Vec<HostCommand>,
    guard: Guard,
}
impl<G> PendingStep<'_, G> {
    pub fn commit_values(&mut self) {
        if let Some(transaction) = self.transaction.take() {
            transaction.commit();
        }
    }
    pub fn commit(mut self) {
        self.commit_values();
        if let (Some(policy), Some(rules)) = (self.policy, &self.rules) {
            rules.borrow_mut().commit_groups(policy);
        }
        *self.commands.borrow_mut() = std::mem::take(&mut self.deferred);
        self.guard.committed = true;
    }
}
#[derive(Debug)]
pub enum Operation {
    Begin(String, Option<String>),
    End(String, Option<String>),
    Row(String, i32, bool),
    /// Sleep or wake a row of a driver page's keyed list by its key.
    KeyedRow(String, Vec<u8>, bool),
    /// Begin a nameless step on a driver page, arriving at the row of its
    /// list mounted by this key.
    BeginRow(Vec<u8>),
    /// End the step `BeginRow` began, naming the same row.
    EndRow(Vec<u8>),
    /// Begin the named step between two rows of a driver page's list,
    /// each named by the key it was mounted by.
    BeginBetween {
        outgoing: Vec<u8>,
        incoming: Vec<u8>,
        name: String,
    },
    /// End the step `BeginBetween` began, naming the same rows and step.
    EndBetween {
        outgoing: Vec<u8>,
        incoming: Vec<u8>,
        name: String,
    },
}
impl Operation {
    fn apply(self, root: &RuntimeArtboardInstanceHandle) -> Result<(), ErrorKind> {
        let mut moves = live_move::LiveMoves::default();
        let result = match self {
            Self::Begin(incoming, name) => moves.step_begin(root, &incoming, name.as_deref()),
            Self::End(incoming, name) => moves.step_end(root, &incoming, name.as_deref()),
            Self::BeginRow(key) => moves.step_begin_row(root, &key),
            Self::EndRow(key) => moves.step_end_row(root, &key),
            Self::BeginBetween {
                outgoing,
                incoming,
                name,
            } => moves.step_begin_between(root, &outgoing, &incoming, &name),
            Self::EndBetween {
                outgoing,
                incoming,
                name,
            } => moves.step_end_between(root, &outgoing, &incoming, &name),
            Self::Row(name, index, collapsed) => {
                moves
                    .prepare(root)
                    .map_err(|_| ErrorKind::InvalidArgument)?;
                let list = root
                    .with_artboard(|b| {
                        b.find_handle::<source::artboard_component_list::ArtboardComponentList>(
                            &name,
                        )
                    })
                    .ok_or(ErrorKind::InvalidArgument)?;
                live_move::set_row_collapsed(&list, index, collapsed)
                    .map_err(|_| ErrorKind::InvalidArgument)?;
                moves.prepare(root)
            }
            Self::KeyedRow(name, key, collapsed) => {
                moves
                    .prepare(root)
                    .map_err(|_| ErrorKind::InvalidArgument)?;
                let list = root
                    .with_artboard(|b| {
                        b.find_handle::<source::artboard_component_list::ArtboardComponentList>(
                            &name,
                        )
                    })
                    .ok_or(ErrorKind::InvalidArgument)?;
                live_move::set_keyed_row_collapsed(&list, &key, collapsed)
                    .map_err(|_| ErrorKind::InvalidArgument)?;
                moves.prepare(root)
            }
        };
        result.map_err(|_| ErrorKind::InvalidArgument)
    }
}
pub enum Playback {
    StaticArtboard,
    StateMachine(Box<StateMachineInstance>),
    LinearAnimation(Box<LinearAnimationInstance>),
}

/// Our layer (UNIV-7709): the machine that takes a page's pointers, keys and
/// text (`PagePlayer::input_machine`): the machine that plays the page, or a
/// static page's router.
enum InputMachine<'a> {
    Played(&'a mut StateMachineInstance),
    Router(std::cell::RefMut<'a, StateMachineInstance>),
}

impl std::ops::Deref for InputMachine<'_> {
    type Target = StateMachineInstance;
    fn deref(&self) -> &StateMachineInstance {
        match self {
            Self::Played(machine) => machine,
            Self::Router(router) => router,
        }
    }
}

impl std::ops::DerefMut for InputMachine<'_> {
    fn deref_mut(&mut self) -> &mut StateMachineInstance {
        match self {
            Self::Played(machine) => machine,
            Self::Router(router) => router,
        }
    }
}

#[derive(Debug)]
pub enum Input {
    Bool { index: usize, value: bool },
    Number { index: usize, value: f32 },
    Trigger { index: usize },
}

#[derive(Debug, Clone, Copy)]
pub enum PointerKind {
    Down,
    Move,
    Up,
    Exit,
}

#[derive(Debug, Clone, Copy)]
pub struct Pointer {
    pub kind: PointerKind,
    pub x: f32,
    pub y: f32,
    pub pointer_id: i32,
    pub timestamp_seconds: f32,
}

/// Product-neutral validated operation boundary. UNIV-1822 can append its
/// detached VM mutation candidate here after extending the caller-sized step
/// prefix, without changing the transaction/commit path below.
#[derive(Default)]
pub struct Step {
    pub inputs: Vec<Input>,
    pub pointers: Vec<Pointer>,
    pub focus_inputs: Vec<FocusInput>,
    pub elapsed_seconds: f32,
}

pub enum FocusInput {
    Next,
    Previous,
    Clear,
    Key {
        key: Key,
        modifiers: KeyModifiers,
        pressed: bool,
        repeat: bool,
    },
    Text(String),
}

fn apply_focus_input(machine: &mut StateMachineInstance, input: &FocusInput) -> u32 {
    u32::from(match input {
        FocusInput::Next => machine.focus_next(),
        FocusInput::Previous => machine.focus_previous(),
        FocusInput::Clear => {
            machine.clear_focus();
            false
        }
        FocusInput::Key {
            key,
            modifiers,
            pressed,
            repeat,
        } => machine.key_input(*key, *modifiers, *pressed, *repeat),
        FocusInput::Text(text) => machine.text_input(text),
    })
}

/// Send one pointer event to the player's machine. When the host has said
/// its pointer times are real (the machine's pointer clock is on), a press
/// and a lift carry their times too, the clock the moves carry, so a drag's
/// first move is timed from its press. Otherwise a press and a lift carry
/// no time, as they always have.
fn apply_player_pointer(machine: &mut StateMachineInstance, pointer: Pointer) -> RuntimeHitResult {
    let timed = machine.pointer_scroll_clock();
    let result = match pointer.kind {
        PointerKind::Down if timed => machine.pointer_down_at(
            pointer.x,
            pointer.y,
            pointer.timestamp_seconds,
            pointer.pointer_id,
        ),
        PointerKind::Up if timed => machine.pointer_up_at(
            pointer.x,
            pointer.y,
            pointer.timestamp_seconds,
            pointer.pointer_id,
        ),
        PointerKind::Down => machine.pointer_down(pointer.x, pointer.y, pointer.pointer_id),
        PointerKind::Move => machine.pointer_move(
            pointer.x,
            pointer.y,
            pointer.timestamp_seconds,
            pointer.pointer_id,
        ),
        PointerKind::Up => machine.pointer_up(pointer.x, pointer.y, pointer.pointer_id),
        PointerKind::Exit => machine.pointer_exit(pointer.x, pointer.y, pointer.pointer_id),
    };
    result
}

impl PagePlayer {
    pub fn operation<'a, G>(
        &self,
        artboard: &mut ArtboardInstance,
        playback: &mut Playback,
        prepared: Step,
        live_operation: Option<Operation>,
        subscribed_roots: &[RuntimeOwnedViewModelHandle],
        binding: Option<&RuntimeOwnedViewModelHandle>,
        policy: Option<&'a RuntimeValuePolicy>,
        can_skip_quiet_graphs: bool,
        effects: Option<&dyn Effects>,
        enter_rules: impl FnOnce(Option<Rc<RefCell<RuntimeValuePolicyOperation>>>) -> G,
    ) -> Result<PendingStep<'a, G>, Error> {
        let boundary = artboard
            .native_handle()
            .with_artboard_mut(|b| b.page_boundary.get_or_insert_with(Default::default).clone());
        if boundary.poisoned.get() {
            return failure(ErrorKind::RuntimeError, "page occurrence is poisoned");
        }
        if boundary.active.replace(true) {
            return failure(ErrorKind::ReentrantCall, "page occurrence is active");
        }
        let mut guard = Guard {
            boundary: boundary.clone(),
            committed: true,
        };
        if !prepared.elapsed_seconds.is_finite() || prepared.elapsed_seconds < 0.0 {
            return failure(ErrorKind::InvalidArgument, "invalid elapsed time");
        }
        let advances = live_operation.is_none();
        if advances {
            self.fit_router(artboard, playback)?;
        }
        let takes_focus_inputs = advances && self.input_machine(playback)?.is_some();
        validate_step(artboard, playback, takes_focus_inputs, &prepared)?;
        let has_value_policy =
            policy.is_some_and(|p| p.has_markers() || p.has_rules() || p.has_groups());
        #[cfg(feature = "test-support")]
        let mut live_timer = hosted_scene::StepTimer::new("frame_scope");
        let live_frame_scope = match crate::live_move::LiveMoves::default()
            .frame_scope(&artboard.native_handle(), &subscribed_roots)
        {
            Ok(scope) => scope,
            Err(error) => {
                return failure(
                    ErrorKind::InvalidArgument,
                    format!("live frame scope: {error:#}"),
                );
            }
        };
        #[cfg(feature = "test-support")]
        live_timer.mark("owner_scope");
        let retained_subscribed_owners = if has_value_policy {
            match retain_scope(&subscribed_roots) {
                Ok(owners) => owners,
                Err(status) => {
                    return failure(status, "value policy subscription scope exceeds the limit");
                }
            }
        } else {
            Vec::new()
        };
        let has_subscriptions = !subscribed_roots.is_empty() || has_value_policy;
        let scene_view_model_roots = match has_subscriptions {
            true => {
                match scene_roots(&artboard, &subscribed_roots, MAX_PLAYER_STEP_STATE_CHANGES) {
                    Ok(roots) => roots,
                    Err(status) => {
                        return failure(
                            status,
                            "player occurrence view-model scope exceeds its bound or is invalid",
                        );
                    }
                }
            }
            false => Vec::new(),
        };
        let retained_policy_scope = if has_value_policy {
            match retain_scope(&scene_view_model_roots) {
                Ok(roots) => roots,
                Err(status) => {
                    return failure(status, "value policy scope exceeds the limit");
                }
            }
        } else {
            Vec::new()
        };
        #[cfg(feature = "test-support")]
        live_timer.mark("checkpoint");
        let view_model_transaction = match has_subscriptions {
            true => match if live_frame_scope.is_some() {
                RuntimeOwnedViewModelGraphTransaction::begin_live(
                    &scene_view_model_roots,
                    MAX_PLAYER_STEP_STATE_CHANGES,
                )
            } else {
                RuntimeOwnedViewModelGraphTransaction::begin(
                    &scene_view_model_roots,
                    MAX_PLAYER_STEP_STATE_CHANGES,
                )
            } {
                Ok(transaction) => Some(transaction),
                Err(RuntimeViewModelGraphTransactionError::LimitExceeded) => {
                    return failure(
                        ErrorKind::LimitExceeded,
                        "bound view-model graph exceeds the operation checkpoint bound",
                    );
                }
                Err(
                    RuntimeViewModelGraphTransactionError::Reentrant
                    | RuntimeViewModelGraphTransactionError::BorrowConflict,
                ) => {
                    return failure(
                        ErrorKind::ReentrantCall,
                        "bound view-model graph is already active",
                    );
                }
            },
            false => None,
        };
        #[cfg(feature = "test-support")]
        live_timer.mark("input_setup");
        let change_capture = if has_subscriptions {
            match RuntimeViewModelChangeCapture::begin_bounded(
                MAX_PLAYER_STEP_STATE_CHANGES,
                MAX_PLAYER_STEP_RESULT_BYTES,
            ) {
                Some(capture) => Some(capture),
                None => {
                    return failure(
                        ErrorKind::ReentrantCall,
                        "a view-model change capture is already active",
                    );
                }
            }
        } else {
            None
        };
        let rule_operation = match policy
            .filter(|policy| policy.has_rules() || policy.has_groups())
            .map(|policy| policy.begin_rules(&scene_view_model_roots))
            .transpose()
        {
            Ok(operation) => operation.map(|operation| Rc::new(RefCell::new(operation))),
            Err(error) => {
                return failure(policy_error(error), "value rule checkpoint failed");
            }
        };
        let _host_scope = enter_rules(rule_operation.clone());
        let mut rule_reports = Vec::new();
        let mut pointer_results = Vec::with_capacity(prepared.pointers.len());
        let mut taken_pointers = Vec::new();
        let mut swipes = Vec::new();
        let mut presses = Vec::new();
        let mut focus_input_results = Vec::with_capacity(prepared.focus_inputs.len());
        let mut state_changes = Vec::new();
        let mut reported_events = Vec::new();
        // One bound covers the field text the step's reports copy, as one
        // budget covers the step's result: its input, its advance and its
        // driver's rounds. The reports carried in for the driver are not
        // part of the result; the driver's own budget charges their text.
        let field_text = FieldTextWindow::open(MAX_PLAYER_STEP_RESULT_BYTES);
        let script_transaction = effects.map(Effects::begin);
        if let (Some(policy), Some(capture)) = (policy, change_capture.as_ref()) {
            policy.prepare_capture(capture);
        }
        guard.committed = false;
        let initial_groups_changed = match (policy, rule_operation.as_ref()) {
            (Some(policy), Some(operation)) => match operation.borrow_mut().apply_initial_groups(
                policy,
                &scene_view_model_roots,
                |_, _| Ok(()),
            ) {
                Ok(changed) => changed,
                Err(error) => {
                    boundary.poisoned.set(true);
                    return failure(policy_error(error), "initial rule group pass failed");
                }
            },
            _ => false,
        };
        #[cfg(feature = "test-support")]
        live_timer.mark("advance");
        let mut ticked = transition::Ticked::default();
        let (mut keep_going, mut runtime_dirty, mut runtime_settled) =
            if let Some(operation) = live_operation {
                let root = artboard.native_handle();
                let membership = crate::hosted_scene::membership_revision(&root.core_handle());
                let serial = root.with_artboard(|b| b.change_serial());
                let applied = operation.apply(&root);
                if let Err(status) = applied {
                    // Caller preflight refusals leave the occurrence usable. A failure
                    // after ownership, component or VM mutation uses the step's poison
                    // policy; dropping the checkpoint alone cannot undo those effects.
                    if membership != crate::hosted_scene::membership_revision(&root.core_handle())
                        || serial != root.with_artboard(|b| b.change_serial())
                        || change_capture
                            .as_ref()
                            .is_some_and(|c| c.write_count().map_or(true, |n| n != 0))
                    {
                        boundary.poisoned.set(true);
                    }
                    guard.committed = !boundary.poisoned.get();
                    return failure(status, "live move operation refused");
                }
                // A flight that took off carries what it holds: a transition
                // running there lands, and the flight eases the driver's
                // writes instead.
                if let Ok(mut transitions) = self.transitions.try_borrow_mut() {
                    transitions.land_carried(&root);
                }
                (false, true, true)
            } else {
                // A Screen added, removed or moved between frames is set up
                // before anything in this frame plays, as Begin, End and row
                // sleep set it up: its rows exist and its unused spare copies
                // are put away before input, pointers and the advance. The
                // advance then no longer sees the list change, so each
                // playback reports it as the advance's own change, as it did
                // when the advance applied it.
                let root = artboard.native_handle();
                let flushed = crate::hosted_scene::membership_pending(&root);
                // The driver's transitions write before the playback, so an
                // animation keying the same property applies over them and
                // shows, as CSS orders the two (transition.rs).
                let Ok(mut transitions) = self.transitions.try_borrow_mut() else {
                    boundary.poisoned.set(true);
                    return failure(ErrorKind::ReentrantCall, "player transitions are active");
                };
                let reduce_motion = transitions.reduce_motion();
                ticked = transitions.tick(&root, prepared.elapsed_seconds);
                drop(transitions);
                if flushed {
                    let flush = crate::live_move::LiveMoves::default().flush_membership(&root);
                    if let Err(error) = flush {
                        boundary.poisoned.set(true);
                        return failure(
                            ErrorKind::RuntimeError,
                            format!("live membership flush failed: {error:#}"),
                        );
                    }
                }
                let mut input_dirty = false;
                if let Playback::StateMachine(machine) = playback {
                    // Upstream command_server.cpp separates bindViewModelInstance from
                    // advanceStateMachine. Binding reports pending triggers, so it must
                    // not be repeated merely because the player advances another frame.
                    if let Some(view_model) = binding {
                        machine.bind_owned_view_model_handle(view_model.clone());
                    }
                    for input in prepared.inputs {
                        match input {
                            Input::Bool { index, value } => {
                                input_dirty |= machine.set_bool(index, value);
                            }
                            Input::Number { index, value } => {
                                input_dirty |= machine.set_number(index, value);
                            }
                            Input::Trigger { index } => {
                                input_dirty |= machine.fire_trigger(index);
                            }
                        }
                    }
                }
                match self.input_machine(playback) {
                    Ok(Some(mut machine)) => {
                        machine.set_drag_start_distance(self.drag_start_distance.0.get());
                        machine.set_reduce_motion(reduce_motion);
                        for pointer in prepared.pointers.iter().copied() {
                            pointer_results.push(apply_player_pointer(&mut machine, pointer));
                        }
                        for input in &prepared.focus_inputs {
                            focus_input_results.push(apply_focus_input(&mut machine, input));
                        }
                        // Pointer and focus callbacks can report events immediately. Drain
                        // those before advancement, then append events authored by the
                        // advance itself so the result preserves C++ production order.
                        reported_events = machine.take_reported_events();
                        // A scroll starts only on a pointer's move, so the
                        // step's taken pointers are all known here, before the
                        // advance starts a new frame.
                        taken_pointers = machine.take_scroll_taken();
                        swipes = machine.take_swipes();
                        presses = machine.take_presses();
                    }
                    Ok(None) => {
                        pointer_results.resize(prepared.pointers.len(), RuntimeHitResult::None);
                    }
                    Err(error) => {
                        boundary.poisoned.set(true);
                        return Err(error);
                    }
                }
                if reduce_motion
                    && crate::Artboard::land_reducible_drag_spring_backs(&root.core_handle())
                {
                    ticked.wrote = true;
                }
                match playback {
                    Playback::StateMachine(machine) => {
                        let advance = match artboard.advance_state_machine_instances(
                            std::slice::from_mut(&mut **machine),
                            prepared.elapsed_seconds,
                            true,
                        ) {
                            Ok(advance) => advance,
                            Err(error) => {
                                boundary.poisoned.set(true);
                                return failure(
                                    ErrorKind::RuntimeError,
                                    format!("player advance failed: {error:#}"),
                                );
                            }
                        };
                        state_changes = match project_state_changes(machine) {
                            Ok(states) => states,
                            Err(error) => {
                                boundary.poisoned.set(true);
                                return Err(budget_error(error));
                            }
                        };
                        reported_events.extend(machine.take_reported_events());
                        presses.extend(machine.take_presses());
                        // A changed advance keeps going (host_state_machine.rs).
                        let keep_going = advance.keep_going || flushed;
                        (
                            keep_going,
                            flushed || input_dirty || advance.changed,
                            !keep_going,
                        )
                    }
                    Playback::LinearAnimation(animation) => {
                        let advance = match artboard
                            .advance_linear_animation_instance(animation, prepared.elapsed_seconds)
                        {
                            Ok(advance) => advance,
                            Err(error) => {
                                boundary.poisoned.set(true);
                                return failure(
                                    ErrorKind::RuntimeError,
                                    format!("player advance failed: {error:#}"),
                                );
                            }
                        };
                        reported_events.extend(advance.reported_events);
                        // A changed artboard keeps going (host_animation.rs).
                        let keep_going = advance.keep_going || flushed;
                        (keep_going, flushed || advance.changed, !keep_going)
                    }
                    Playback::StaticArtboard => {
                        // A static scene has no clock and advances by zero
                        // (upstream static_scene.cpp:22-28 ignores the
                        // seconds, as the scene is not animated). When the
                        // page owes time (a motion played by command, a
                        // `DragSource` spring-back, or a `PropertyTransition`
                        // in flight), it advances by the step's elapsed time
                        // (docs/PORTING.md "Motion by command", UNIV-8121).
                        let elapsed = if self.owed(artboard).needs_time() {
                            prepared.elapsed_seconds
                        } else {
                            0.0
                        };
                        let dirty = match artboard.advance(elapsed) {
                            Ok(dirty) => dirty,
                            Err(error) => {
                                boundary.poisoned.set(true);
                                return failure(
                                    ErrorKind::RuntimeError,
                                    format!("player advance failed: {error:#}"),
                                );
                            }
                        };
                        // StaticScene's C++ keepGoing can report true for the initial
                        // zero-time settlement, but it does not represent continuing
                        // scheduled work for the host presentation loop.
                        let dirty = dirty || flushed;
                        (dirty, dirty, true)
                    }
                }
            };
        runtime_dirty |= ticked.wrote;
        if advances {
            reported_events.extend(
                crate::host_state_machine::nested_events::collect_command_motion_events(
                    &artboard.native_handle(),
                ),
            );
        }

        #[cfg(feature = "test-support")]
        live_timer.mark("follow");
        if advances {
            match crate::live_move::LiveMoves::default().after_advance(&artboard.native_handle()) {
                Ok(changed) => runtime_dirty |= changed,
                Err(error) => {
                    boundary.poisoned.set(true);
                    return failure(
                        ErrorKind::RuntimeError,
                        format!("live move update failed: {error:#}"),
                    );
                }
            }
        }

        #[cfg(feature = "test-support")]
        live_timer.mark("events");
        if view_model_transaction
            .as_ref()
            .is_some_and(|t| !t.checkpoint_within_limit())
        {
            // VM rollback cannot undo dispatched input, playback or flight ownership.
            boundary.poisoned.set(true);
            return failure(
                ErrorKind::LimitExceeded,
                "live frame checkpoint exceeds its bound",
            );
        }
        let mut budget = StepEventBudget::new(
            pointer_results.len(),
            focus_input_results.len(),
            state_changes.len(),
        )
        .map_err(budget_error)?;
        // Two budgets (`StepEventBudget`). The step's result holds the
        // runtime's own reports, which fit or fail the step, then, after the
        // driver's rounds, the motions that ended, which take what is left.
        // The reports carried in for the driver are charged to a budget of
        // the driver's own, oldest first, as many as fit: they go only to
        // the driver's first round, since the host had them in the step
        // that made them.
        let has_driver = self.has_driver();
        let carried = if advances && has_driver {
            match self.admit_carried() {
                Ok(carried) => carried,
                Err(error) => {
                    boundary.poisoned.set(true);
                    return Err(error);
                }
            }
        } else {
            Vec::new()
        };
        let mut events = own_dispatched_events(reported_events, &mut budget, &field_text)
            .map_err(budget_error)?;
        // The driver's rounds run here, after the advance and before the
        // step's result is assembled. What each output does with them:
        // - events: each round's reports are appended (`drive`); the motions
        //   that ended follow, after the rounds.
        // - dirty: a round's write or settle change marks the step dirty, and
        //   the C render revision and `render_required` follow `dirty`.
        // - settled: a write or a settle that changed the scene leaves
        //   continuation pending, as a changed advance does; whether what it
        //   started (a restarted animation, a layout transition) keeps going is
        //   the next timed advance's answer.
        // - keep_going: the advance's own answer, by contract
        //   (docs/player-scheduling-contract.md).
        // - states: projected again after the rounds, since a settle can
        //   transition a layer within this frame.
        // - pointers and focus: the results of the host's input calls, made
        //   before the advance; a driver has no input path.
        // - commands, view-model changes, changed owners and rule reports:
        //   projected below, after the rounds, from the step's script
        //   transaction, change capture and rule operation, which stay open
        //   across them.
        let mut driver_rounds = 0;
        if advances {
            let Ok(mut driver) = self.driver.try_borrow_mut() else {
                boundary.poisoned.set(true);
                return failure(ErrorKind::ReentrantCall, "player driver is active");
            };
            if let Some(driver) = driver.as_mut() {
                let drive = self.drive(
                    driver.as_mut(),
                    artboard,
                    playback,
                    carried,
                    &mut events,
                    &mut budget,
                    &field_text,
                );
                match drive {
                    Ok(drive) => {
                        driver_rounds = drive.rounds;
                        runtime_dirty |= drive.changed;
                        // A round that changed the page may have made an
                        // element pressable: the next step looks again.
                        if drive.changed {
                            self.router_looked.set(false);
                        }
                        // A driver cut off at the bound changed the scene too.
                        if drive.changed {
                            runtime_settled = false;
                            // A row step whose arriving row a round removed
                            // cancels before the frame is drawn, and any
                            // active surface or page flight re-poses against
                            // the round's settled layout and frame-0 writes.
                            if let Err(error) = crate::live_move::LiveMoves::default()
                                .after_advance(&artboard.native_handle())
                            {
                                boundary.poisoned.set(true);
                                return failure(
                                    ErrorKind::RuntimeError,
                                    format!("live move update failed: {error:#}"),
                                );
                            }
                            if let Playback::StateMachine(machine) = playback {
                                let projected = project_state_changes(machine).and_then(|states| {
                                    budget.admit_states(states.len()).map(|()| states)
                                });
                                match projected {
                                    Ok(states) => state_changes = states,
                                    Err(error) => {
                                        boundary.poisoned.set(true);
                                        return Err(budget_error(error));
                                    }
                                }
                            }
                        }
                    }
                    Err(error) => {
                        boundary.poisoned.set(true);
                        return Err(error);
                    }
                }
            }
        }
        // The motions that ended spend the step result's budget last, after
        // the driver's rounds, so they never crowd out a report that cannot
        // wait (`StepEventBudget`). A driver is handed them in the first
        // round of its next step, behind any report still carried for it,
        // charged to the driver's own budget there, so they take no room
        // from that step's result either.
        let completions = own_motion_reports(artboard, &mut budget);
        if has_driver && !completions.is_empty() {
            let Ok(mut undelivered) = self.undelivered_reports.try_borrow_mut() else {
                boundary.poisoned.set(true);
                return failure(ErrorKind::ReentrantCall, "player driver is active");
            };
            undelivered.extend(completions.iter().cloned());
        }
        events.extend(completions);
        // What the page owes, whatever plays it and whatever its driver did:
        // a motion in flight, a `DragSource` spring-back, a `PropertyTransition`
        // in flight, a completion waiting for room, or a report waiting for
        // the driver each leave the step unsettled. A command motion or
        // `DragSource` spring-back also keeps the step going, since only time
        // moves it, and a zero-time step moves it by nothing, so the advance
        // alone does not say so. A running `PropertyTransition` leaves
        // `keep_going` to the advance's own answer, the pinned C++
        // `advanceAndApply()` result (docs/player-scheduling-contract.md).
        let owed = self.owed(artboard);
        if owed.keeps_going() {
            keep_going = true;
        }
        if owed.any() {
            runtime_settled = false;
        }
        if advances {
            let Ok(mut transitions) = self.transitions.try_borrow_mut() else {
                boundary.poisoned.set(true);
                return failure(ErrorKind::ReentrantCall, "player transitions are active");
            };
            transitions.presented();
        }
        let commands = match script_transaction {
            Some(transaction) => transaction.finish().map_err(|error| Error {
                kind: ErrorKind::RuntimeError,
                message: format!("player step cannot project host effects: {error}"),
            })?,
            None => Vec::new(),
        };
        let commands = self
            .pending_commands
            .borrow()
            .iter()
            .cloned()
            .chain(commands)
            .collect::<Vec<_>>();
        let deferred_commands = (!advances).then(|| commands.clone());
        if initial_groups_changed {
            runtime_dirty = true;
            keep_going = true;
            runtime_settled = false;
        }
        #[cfg(feature = "test-support")]
        live_timer.mark("value_resolution");
        let resolved_view_model_changes = match change_capture {
            // A script refusal may need group output even after its capture rows
            // were consumed. Skip graph resolution only when both are quiet.
            Some(capture)
                if can_skip_quiet_graphs
                    && capture.write_count().is_ok_and(|count| count == 0)
                    && match (rule_operation.as_ref(), policy) {
                        (Some(operation), Some(policy)) => operation
                            .borrow()
                            .needs_policy_pass(policy, &capture, 0)
                            .is_ok_and(|pending| !pending),
                        _ => true,
                    } =>
            {
                if let Some(operation) = rule_operation.as_ref() {
                    rule_reports = operation.borrow().reports().to_vec();
                }
                drop(capture);
                Vec::new()
            }
            Some(capture) => {
                let mut roots = match scene_roots(
                    &artboard,
                    &subscribed_roots,
                    MAX_PLAYER_STEP_STATE_CHANGES,
                ) {
                    Ok(roots) => roots,
                    Err(status) => {
                        boundary.poisoned.set(true);
                        return failure(
                            status,
                            "player occurrence view-model scope exceeds its bound or is invalid",
                        );
                    }
                };
                roots.extend(retained_policy_scope);
                if let Some(policy) = policy {
                    let mut policy_cursor = 0;
                    loop {
                        let pending = match rule_operation.as_ref() {
                            Some(operation) => operation.borrow().needs_policy_pass(
                                policy,
                                &capture,
                                policy_cursor,
                            ),
                            None => capture
                                .write_count()
                                .map(|count| count != policy_cursor)
                                .map_err(|_| crate::RuntimeValuePolicyError::LimitExceeded),
                        };
                        match pending {
                            Ok(false) => break,
                            Ok(true) => {}
                            Err(error) => {
                                boundary.poisoned.set(true);
                                return failure(
                                    policy_error(error),
                                    "value policy capture exceeds its bound",
                                );
                            }
                        }
                        let rules_changed = match rule_operation
                            .as_ref()
                            .map(|operation| operation.borrow_mut().apply(policy, &capture, &roots))
                            .transpose()
                        {
                            Ok(changed) => changed.unwrap_or(false),
                            Err(error) => {
                                boundary.poisoned.set(true);
                                return failure(policy_error(error), "value rule pass failed");
                            }
                        };
                        policy_cursor = match capture.write_count() {
                            Ok(count) => count,
                            Err(_) => {
                                boundary.poisoned.set(true);
                                return failure(
                                    ErrorKind::LimitExceeded,
                                    "value policy capture exceeds its bound",
                                );
                            }
                        };
                        if policy.has_groups()
                            && let Some(operation) = rule_operation.as_ref()
                        {
                            let mut known = roots
                                .iter()
                                .map(RuntimeOwnedViewModelHandle::instance_identity)
                                .collect::<std::collections::BTreeSet<_>>();
                            roots.extend(
                                operation
                                    .borrow()
                                    .retained_roots()
                                    .into_iter()
                                    .filter(|owner| known.insert(owner.instance_identity())),
                            );
                        }
                        let marker_result =
                            policy.apply_markers(&capture, &roots, |owner, index, value| {
                                let mut owner = owner
                                    .try_borrow_mut()
                                    .map_err(|_| crate::RuntimeValuePolicyError::BorrowConflict)?;
                                Ok(owner.set_boolean_by_property_index(index, value))
                            });
                        let group_result = marker_result.and_then(|markers_changed| {
                            let groups_changed = rule_operation
                                .as_ref()
                                .map(|operation| {
                                    operation
                                        .borrow_mut()
                                        .apply_groups(policy, &roots, |_, _| Ok(()))
                                })
                                .transpose()?
                                .unwrap_or(false);
                            Ok(markers_changed || rules_changed || groups_changed)
                        });
                        match group_result {
                            Ok(false) => break,
                            Ok(true) => {
                                runtime_dirty = true;
                                keep_going = true;
                                runtime_settled = false;
                                policy.flush_marker_bindings(&artboard);
                                match scene_roots(
                                    &artboard,
                                    &subscribed_roots,
                                    MAX_PLAYER_STEP_STATE_CHANGES,
                                ) {
                                    Ok(current) => {
                                        let mut known = roots
                                            .iter()
                                            .map(RuntimeOwnedViewModelHandle::instance_identity)
                                            .collect::<std::collections::BTreeSet<_>>();
                                        roots.extend(
                                            current.into_iter().filter(|root| {
                                                known.insert(root.instance_identity())
                                            }),
                                        );
                                    }
                                    Err(status) => {
                                        boundary.poisoned.set(true);
                                        return failure(
                                            status,
                                            "value policy binding scope is invalid",
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                boundary.poisoned.set(true);
                                return failure(policy_error(error), "value policy pass failed");
                            }
                        }
                    }
                }
                if let Some(operation) = rule_operation.as_ref() {
                    let operation = operation.borrow();
                    roots.extend(operation.retained_roots());
                    rule_reports = operation.reports().to_vec();
                }
                // The advance can detach an occurrence after it wrote a bound
                // value, as a removed component-list row does. Resolve against the
                // frame's checkpointed owners as well as the live graph.
                let Some(transaction) = view_model_transaction.as_ref() else {
                    boundary.poisoned.set(true);
                    return failure(
                        ErrorKind::RuntimeError,
                        "runtime view-model change capture has no frame checkpoint",
                    );
                };
                match transaction.resolve_change_capture_with_owners(&roots, capture) {
                    Some(changes) => changes,
                    None => {
                        boundary.poisoned.set(true);
                        return failure(
                            ErrorKind::LimitExceeded,
                            "runtime view-model change journal exceeded its bound or left the player occurrence graph",
                        );
                    }
                }
            }
            None => Vec::new(),
        };
        #[cfg(feature = "test-support")]
        live_timer.mark("publication");

        let changed_owners = resolved_view_model_changes
            .iter()
            .map(|(o, _)| o.clone())
            .collect::<Vec<_>>();
        let mut subscribed_owners = retained_subscribed_owners;
        if !can_skip_quiet_graphs || !resolved_view_model_changes.is_empty() {
            for root in subscribed_roots {
                let Some(owners) = root.reachable_change_owner_snapshot() else {
                    return failure(ErrorKind::RuntimeError, "invalid subscription graph");
                };
                subscribed_owners.extend(owners);
            }
        }
        let changes = resolved_view_model_changes
            .into_iter()
            .filter(|(owner, _)| subscribed_owners.iter().any(|root| root.ptr_eq(owner)))
            .map(|(_, change)| change)
            .collect();
        runtime_dirty |= !changed_owners.is_empty();
        Ok(PendingStep {
            _host_scope,
            output: Some(Output {
                keep_going,
                dirty: runtime_dirty,
                settled: runtime_settled,
                pointers: pointer_results,
                taken_pointers,
                swipes,
                presses,
                focus: focus_input_results,
                states: state_changes,
                events,
                commands,
                changes,
                changed_owners,
                rule_reports,
                driver_rounds,
            }),
            transaction: view_model_transaction,
            _scope: live_frame_scope,
            rules: rule_operation,
            policy,
            commands: self.pending_commands.clone(),
            deferred: deferred_commands.unwrap_or_default(),
            guard,
        })
    }
}
fn scene_roots(
    artboard: &ArtboardInstance,
    subscribed: &[RuntimeOwnedViewModelHandle],
    limit: usize,
) -> Result<Vec<RuntimeOwnedViewModelHandle>, ErrorKind> {
    collect_roots(
        artboard,
        subscribed,
        limit,
        &hosted_scene::HostedIndex::default().active(&artboard.native_handle()),
    )
}
fn collect_roots(
    artboard: &ArtboardInstance,
    subscribed: &[RuntimeOwnedViewModelHandle],
    limit: usize,
    boards: &[crate::CoreHandle],
) -> Result<Vec<RuntimeOwnedViewModelHandle>, ErrorKind> {
    if boards.len() > limit {
        return Err(ErrorKind::LimitExceeded);
    }
    let file = artboard.native_file();
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    let mut contexts = Vec::new();
    for root in subscribed {
        if seen.insert(root.native_handle()) {
            roots.push(root.clone());
        }
    }
    // Authored inline models are part of the scene too, including a flight
    // slot's model after its fresh child is retired during initial settlement.
    // This shared boundary supplies both eager and lazy checkpoints with the
    // same real scene roots, never with arbitrary owners from the write journal.
    for instance in
        crate::hosted_scene::HostedIndex::default().active_owned_models(&artboard.native_handle())
    {
        if seen.insert(instance.clone()) {
            roots.push(
                RuntimeOwnedViewModelHandle::from_native(file.clone(), instance)
                    .ok_or(ErrorKind::RuntimeError)?,
            );
        }
    }
    for board in boards {
        #[cfg(feature = "test-support")]
        if *board != artboard.native_handle().core_handle() {
            crate::hosted_scene::record_walk(crate::hosted_scene::Walk::OwnerCapture);
        }
        let mut context = board
            .with_downcast::<crate::Artboard, _>(|b| b.data_context())
            .flatten();
        while let Some(current) = context {
            if contexts.iter().any(|c| current.ptr_eq(c)) {
                break;
            }
            if contexts.len() >= limit {
                return Err(ErrorKind::LimitExceeded);
            }
            let (instances, parent) =
                current.with_context(|c| (c.view_model_instances().to_vec(), c.parent()));
            contexts.push(current);
            for instance in instances.into_iter().flatten() {
                if seen.insert(instance.clone()) {
                    roots.push(
                        RuntimeOwnedViewModelHandle::from_native(file.clone(), instance)
                            .ok_or(ErrorKind::RuntimeError)?,
                    );
                }
            }
            context = parent;
        }
    }
    if roots.len() > limit {
        return Err(ErrorKind::LimitExceeded);
    }
    Ok(roots)
}
fn retain_scope(
    roots: &[RuntimeOwnedViewModelHandle],
) -> Result<Vec<RuntimeOwnedViewModelHandle>, ErrorKind> {
    let mut owners = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for root in roots {
        for owner in root
            .reachable_change_owner_snapshot()
            .ok_or(ErrorKind::ReentrantCall)?
        {
            if seen.insert(owner.instance_identity()) {
                if owners.len() >= MAX_PLAYER_STEP_STATE_CHANGES {
                    return Err(ErrorKind::LimitExceeded);
                }
                owners.push(owner);
            }
        }
    }
    Ok(owners)
}

/// Terminal failure is shared by every player of the native occurrence.
pub fn is_poisoned(root: &RuntimeArtboardInstanceHandle) -> bool {
    root.with_artboard(|b| b.page_boundary.as_ref().is_some_and(|s| s.poisoned.get()))
}

fn validate_step(
    artboard: &ArtboardInstance,
    playback: &Playback,
    takes_focus_inputs: bool,
    step: &Step,
) -> Result<(), Error> {
    if step.inputs.len() > 4096 || step.pointers.len() > 4096 || step.focus_inputs.len() > 4096 {
        return failure(
            ErrorKind::LimitExceeded,
            "player step batch exceeds fixed item bounds",
        );
    }
    let board = match playback {
        Playback::StateMachine(m) => Some(m.native_artboard()),
        Playback::LinearAnimation(a) => Some(a.native_artboard()),
        Playback::StaticArtboard => None,
    };
    if board.is_some_and(|b| b.core_handle() != artboard.native_handle().core_handle()) {
        return failure(
            ErrorKind::InvalidArgument,
            "playback belongs to another artboard",
        );
    }
    match playback {
        Playback::StateMachine(machine) => {
            for input in &step.inputs {
                let (index, kind) = match input {
                    Input::Bool { index, .. } => (*index, StateMachineInputKind::Bool),
                    Input::Number { index, value } => {
                        if !value.is_finite() {
                            return failure(ErrorKind::InvalidArgument, "nonfinite input");
                        }
                        (*index, StateMachineInputKind::Number)
                    }
                    Input::Trigger { index } => (*index, StateMachineInputKind::Trigger),
                };
                if !machine.input(index).is_some_and(|i| i.kind() == kind) {
                    return failure(
                        ErrorKind::InvalidArgument,
                        "input index or type does not match",
                    );
                }
            }
        }
        _ if !step.inputs.is_empty() => {
            return failure(ErrorKind::NotFound, "inputs require a state-machine player");
        }
        _ => {}
    }
    if !step.focus_inputs.is_empty() && !takes_focus_inputs {
        return failure(ErrorKind::NotFound, "inputs require a state-machine player");
    }
    for p in &step.pointers {
        if !p.x.is_finite()
            || !p.y.is_finite()
            || !p.timestamp_seconds.is_finite()
            || p.timestamp_seconds < 0.0
        {
            return failure(ErrorKind::InvalidArgument, "invalid pointer input");
        }
    }
    let mut text_bytes = 0usize;
    for input in &step.focus_inputs {
        if let FocusInput::Text(text) = input {
            text_bytes = text_bytes.saturating_add(text.len());
            if text.len() > 1024 * 1024 || text_bytes > 4 * 1024 * 1024 {
                return failure(ErrorKind::LimitExceeded, "focus text exceeds step bound");
            }
        }
    }
    Ok(())
}
impl PagePlayer {
    /// Our layer (UNIV-7709, UNIV-8121): read focus state from the machine
    /// that takes this page's inputs (the played machine, or a static page's
    /// bound router), without mutating the player.
    pub fn focus_state(&self, playback: &Playback) -> Result<Option<crate::FocusState>, Error> {
        match playback {
            Playback::StateMachine(machine) => Ok(Some(machine.focus_state())),
            Playback::LinearAnimation(_) => Ok(None),
            Playback::StaticArtboard => {
                let Ok(router) = self.router.try_borrow() else {
                    return failure(ErrorKind::ReentrantCall, "player router is active");
                };
                Ok(router.as_ref().map(StateMachineInstance::focus_state))
            }
        }
    }

    /// Our layer (UNIV-8121): set the pointer scroll clock on the machine
    /// that takes this page's inputs (fitting the static page's router first
    /// when its tree needs one). Returns whether an input machine took it.
    pub fn set_pointer_scroll_clock(
        &self,
        artboard: &ArtboardInstance,
        playback: &mut Playback,
        on: bool,
    ) -> Result<bool, Error> {
        self.fit_router(artboard, playback)?;
        let Some(mut machine) = self.input_machine(playback)? else {
            return Ok(false);
        };
        machine.set_pointer_scroll_clock(on);
        Ok(true)
    }

    /// Our layer (UNIV-7709): the machine that takes this page's pointers,
    /// keys and text: the played machine, or a static page's router, or none.
    /// Call only with the page's real playback, never with the placeholder a
    /// live operation carries.
    fn input_machine<'a>(
        &'a self,
        playback: &'a mut Playback,
    ) -> Result<Option<InputMachine<'a>>, Error> {
        match playback {
            Playback::StateMachine(machine) => Ok(Some(InputMachine::Played(machine))),
            Playback::LinearAnimation(_) => Ok(None),
            Playback::StaticArtboard => {
                let Ok(router) = self.router.try_borrow_mut() else {
                    return failure(ErrorKind::ReentrantCall, "player router is active");
                };
                Ok(std::cell::RefMut::filter_map(router, Option::as_mut)
                    .ok()
                    .map(InputMachine::Router))
            }
        }
    }

    /// Our layer (UNIV-7709, UNIV-7983, UNIV-7944): align the router with the
    /// page's real playback before an ordinary step (`live_operation.is_none()`).
    /// A static page makes its router the first time its tree (or a hosted
    /// nested artboard or live list row beneath it) needs one (a pressable
    /// element or a CSS-mode `DragSource`), and drops it if the artboard
    /// changes. Any hosted nested artboard or live list row without a state
    /// machine of its own gets a router the same way on first step and after a
    /// driver round that changed the tree.
    fn fit_router(&self, artboard: &ArtboardInstance, playback: &Playback) -> Result<(), Error> {
        let Ok(mut router) = self.router.try_borrow_mut() else {
            return failure(ErrorKind::ReentrantCall, "player router is active");
        };
        let root = artboard.native_handle();
        match playback {
            Playback::StaticArtboard => {
                if router.as_ref().is_some_and(|router| {
                    router.native_artboard().core_handle() != root.core_handle()
                }) {
                    *router = None;
                    self.router_looked.set(false);
                }
                if !self.router_looked.replace(true) {
                    if router.is_none() && root.needs_pointer_router() {
                        *router = root.router_state_machine_handle().map(|native| {
                            StateMachineInstance::from_native_handle(
                                artboard.native_file(),
                                root.clone(),
                                usize::MAX,
                                native,
                            )
                        });
                    }
                    if router.is_some() {
                        root.ensure_hosted_pointer_routers();
                    }
                }
            }
            Playback::StateMachine(_) => {
                if router.take().is_some() {
                    self.router_looked.set(false);
                }
                if !self.router_looked.replace(true) {
                    root.ensure_hosted_pointer_routers();
                }
            }
            Playback::LinearAnimation(_) => {
                if router.take().is_some() {
                    self.router_looked.set(false);
                }
            }
        }
        Ok(())
    }
}

struct Drive {
    rounds: usize,
    changed: bool,
    cut_off: bool,
}

/// Why a page owes another step whatever its playback says
/// (`PagePlayer::owed`). While any holds the step is not settled.
struct Owed {
    /// A motion played by command is in flight: the page also keeps going,
    /// as a playing animation does, since only time moves it on.
    motion_playing: bool,
    /// A `DragSource` spring-back transition is in flight on this page or a
    /// hosted instance: a static page takes elapsed time and keeps going until
    /// it lands.
    drag_spring_back: bool,
    /// A box's pressed look is easing down or back on this page or a hosted
    /// instance: a static page takes elapsed time and keeps going until it
    /// settles.
    pressed_look_easing: bool,
    /// A `PropertyTransition` is in flight on `PagePlayer::transitions`: a
    /// static page takes elapsed time and stays unsettled until it lands.
    transition_running: bool,
    /// A one-shot motion ended and waits for a step with room to report it.
    completion_queued: bool,
    /// A report waits to be handed to the driver: carried from a round cut
    /// off at the bound, or a completion the driver has not seen.
    report_carried: bool,
}

impl Owed {
    /// Whether a static page needs elapsed time on this step's advance.
    fn needs_time(&self) -> bool {
        self.motion_playing
            || self.drag_spring_back
            || self.pressed_look_easing
            || self.transition_running
    }

    /// Whether the page keeps going because only time moves it on.
    fn keeps_going(&self) -> bool {
        self.motion_playing || self.drag_spring_back || self.pressed_look_easing
    }

    fn any(&self) -> bool {
        self.motion_playing
            || self.drag_spring_back
            || self.pressed_look_easing
            || self.transition_running
            || self.completion_queued
            || self.report_carried
    }
}

impl PagePlayer {
    /// Set the host driver every ordinary step asks after its advance, or
    /// clear it with `None`. Returns the driver it replaces. A player with no
    /// driver steps exactly as it did before drivers existed.
    pub fn set_driver(
        &self,
        driver: Option<Box<dyn HostDriver>>,
    ) -> Result<Option<Box<dyn HostDriver>>, Error> {
        let Ok(mut slot) = self.driver.try_borrow_mut() else {
            return failure(ErrorKind::ReentrantCall, "player driver is active");
        };
        if let Ok(mut undelivered) = self.undelivered_reports.try_borrow_mut() {
            undelivered.clear();
        }
        Ok(std::mem::replace(&mut *slot, driver))
    }

    /// Say whether the host asks for reduced motion. While it does, a
    /// driver write that a `PropertyTransition` record marked `reducible`
    /// eases (one that moves or resizes) lands at once, and a running one
    /// lands at the next step; opacity and color keep easing. The host's own
    /// setting is the one source: a host passes it whenever it changes. Off
    /// for a new player.
    pub fn set_reduce_motion(&self, on: bool) -> Result<(), Error> {
        let Ok(mut transitions) = self.transitions.try_borrow_mut() else {
            return failure(ErrorKind::ReentrantCall, "player transitions are active");
        };
        transitions.set_reduce_motion(on);
        Ok(())
    }

    /// Set the distance in points a pointer must travel before a press on a
    /// `DragSource` element becomes a drag. Shorter moves stay a tap. Defaults
    /// to 4 points (`DEFAULT_DRAG_START_DISTANCE_POINTS`) when never set.
    /// Does not change any `ScrollConstraint`'s own threshold. Refuses
    /// negative or non-finite values with `InvalidArgument` and keeps the
    /// previous value.
    pub fn set_drag_start_distance(&self, distance_points: f32) -> Result<(), Error> {
        if !distance_points.is_finite() || distance_points < 0.0 {
            return failure(
                ErrorKind::InvalidArgument,
                "drag start distance must be finite and non-negative",
            );
        }
        self.drag_start_distance.0.set(distance_points);
        Ok(())
    }

    pub fn has_driver(&self) -> bool {
        self.driver
            .try_borrow()
            .map_or(true, |driver| driver.is_some())
    }

    /// Admit, oldest first, the reports carried in for the driver that fit
    /// the driver's own budget for the step, and take them from the queue.
    /// That budget has the step result's bounds, from the same constants,
    /// and charges nothing else (`StepEventBudget`): a carried report never
    /// reaches the host a second time, so it takes no room from the step's
    /// result. What does not fit is held, never refused: it stays queued, in
    /// order, ahead of any the step adds, and the page owes another step
    /// (`Owed`).
    fn admit_carried(&self) -> Result<Vec<OwnedPlayerEvent>, Error> {
        let mut budget = StepEventBudget::new(0, 0, 0).map_err(budget_error)?;
        let mut queue = self
            .undelivered_reports
            .try_borrow_mut()
            .map_err(|_| Error {
                kind: ErrorKind::ReentrantCall,
                message: "player driver is active".into(),
            })?;
        let admitted = budget.admit_waiting(queue.len(), |index, budget| {
            budget.admit_owned(std::slice::from_ref(&queue[index]))
        });
        Ok(queue.drain(..admitted).collect())
    }

    /// What the page owes after a step: whether it needs another step though
    /// its playback has nothing more to do. Read once, after the driver's
    /// rounds and the step's last reports, for every playback.
    fn owed(&self, artboard: &ArtboardInstance) -> Owed {
        let root = artboard.native_handle().core_handle();
        Owed {
            motion_playing: crate::Artboard::has_any_playing_motions(&root),
            drag_spring_back: crate::Artboard::has_springing_drag_sources(&root),
            pressed_look_easing: crate::Artboard::has_easing_pressed_looks(&root),
            transition_running: self
                .transitions
                .try_borrow()
                .map_or(true, |transitions| transitions.is_running()),
            completion_queued: crate::Artboard::has_ended_motions_in_tree(&root),
            report_carried: self
                .undelivered_reports
                .try_borrow()
                .map_or(true, |queue| !queue.is_empty()),
        }
    }

    /// The driver's rounds of one step, after its advance. `carried` are the
    /// reports carried in for it that the step admitted (`admit_carried`);
    /// the first round is handed them, then the step's own `events`. Each
    /// settle's reports are appended to `events`. `budget` is the step
    /// result's, with the advance's reports charged already (the carried
    /// ones are charged to the driver's own); each settle's reports are
    /// charged to it before the driver sees them.
    /// `field_text` is the step's field text bound.
    fn drive(
        &self,
        driver: &mut dyn HostDriver,
        artboard: &mut ArtboardInstance,
        playback: &mut Playback,
        carried: Vec<OwnedPlayerEvent>,
        events: &mut Vec<OwnedPlayerEvent>,
        budget: &mut StepEventBudget,
        field_text: &FieldTextWindow,
    ) -> Result<Drive, Error> {
        let mut first_reports = carried;
        first_reports.extend(events.iter().cloned());
        let mut drive = Drive {
            rounds: 0,
            changed: false,
            cut_off: false,
        };
        let mut round_start = events.len();
        // Dropped when the drive returns, after its last settle.
        let mut created = driver::CreatedInRound::default();
        loop {
            let input_machine = self.input_machine(playback)?;
            let mut scene = SceneWriter::new(artboard, input_machine.as_deref(), &self.transitions);
            let reports = if drive.rounds == 0 {
                first_reports.as_slice()
            } else {
                &events[round_start..]
            };
            let driven = driver.drive(
                DriverRound {
                    index: drive.rounds,
                    reports,
                },
                &mut scene,
            );
            // The keyed lists the round changed take their rows once, even
            // when the driver failed after changing them.
            scene.finish_round();
            created.extend(scene.take_created_boxes());
            let changes = scene.changes();
            drop(scene);
            drop(input_machine);
            driven.map_err(|fault| Error {
                kind: ErrorKind::RuntimeError,
                message: format!("player driver failed: {}", fault.0),
            })?;
            drive.rounds += 1;
            if changes == 0 {
                break;
            }
            drive.changed = true;
            let machine = match playback {
                Playback::StateMachine(machine) => Some(&mut **machine),
                _ => None,
            };
            let settled = match machine {
                Some(machine) => {
                    let changed =
                        StateMachineInstance::settle_within_frame(artboard, Some(&mut *machine));
                    changed.map(|changed| (changed, machine.take_reported_events()))
                }
                None => StateMachineInstance::settle_within_frame(artboard, None)
                    .map(|changed| (changed, Vec::new())),
            };
            let (changed, mut reported) = settled.map_err(|error| Error {
                kind: ErrorKind::RuntimeError,
                message: format!("player driver settle failed: {error:#}"),
            })?;
            reported.extend(
                crate::host_state_machine::nested_events::collect_command_motion_events(
                    &artboard.native_handle(),
                ),
            );
            drive.changed |= changed;
            round_start = events.len();
            events
                .extend(own_dispatched_events(reported, budget, field_text).map_err(budget_error)?);
            if drive.rounds == MAX_DRIVER_ROUNDS {
                drive.cut_off = true;
                // Behind any carried in that did not fit this step.
                if let Ok(mut undelivered) = self.undelivered_reports.try_borrow_mut() {
                    undelivered.extend(events[round_start..].iter().cloned());
                }
                break;
            }
        }
        Ok(drive)
    }

    /// Apply one ordinary frame and commit its owned result.
    pub fn step(
        &self,
        artboard: &mut ArtboardInstance,
        playback: &mut Playback,
        step: Step,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<Output, Error> {
        self.run(artboard, playback, step, None, subscriptions, effects)
    }
    pub fn step_begin(
        &self,
        artboard: &mut ArtboardInstance,
        incoming: &str,
        name: Option<&str>,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::Begin(incoming.into(), name.map(str::to_owned))),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    pub fn step_end(
        &self,
        artboard: &mut ArtboardInstance,
        incoming: &str,
        name: Option<&str>,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::End(incoming.into(), name.map(str::to_owned))),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    /// Begin a nameless step on a driver page (`isPageRows`) whose arriving
    /// end is the row of the page's list mounted by `incoming_key`, as a
    /// nameless `step_begin` does for a Screen. The row must be mounted and
    /// awake, and no step may be running. The step holds that row: removing
    /// its key cancels the step, and a key removed and mounted again is a
    /// new row. Refused on a page that is not a driver page.
    pub fn step_begin_row(
        &self,
        artboard: &mut ArtboardInstance,
        incoming_key: &[u8],
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::BeginRow(incoming_key.to_vec())),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    /// End the step `step_begin_row` began: `incoming_key` must name the row
    /// it holds.
    pub fn step_end_row(
        &self,
        artboard: &mut ArtboardInstance,
        incoming_key: &[u8],
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::EndRow(incoming_key.to_vec())),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    /// Begin the step `name` on a driver page (`isPageRows`) between the
    /// row of the page's list mounted by `outgoing_key` and the one mounted
    /// by `incoming_key`. The step's from and to artboards must be the
    /// rows' own; a step from an artboard to itself runs between two rows of
    /// one component. Both rows must be awake and no step may be running.
    /// The step reads its flight records from the upper row alone, the one
    /// later in the list's order, and holds both rows: removing either key
    /// cancels it. A unit that carries an instance flies it from the
    /// leaving row's placement into the arriving row's, as on a Screen page.
    /// Refused on a page that is not a driver page.
    pub fn step_begin_between(
        &self,
        artboard: &mut ArtboardInstance,
        outgoing_key: &[u8],
        incoming_key: &[u8],
        name: &str,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::BeginBetween {
                outgoing: outgoing_key.to_vec(),
                incoming: incoming_key.to_vec(),
                name: name.to_owned(),
            }),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    /// End the step `step_begin_between` began: both keys must name the
    /// rows it holds, and `name` the step.
    pub fn step_end_between(
        &self,
        artboard: &mut ArtboardInstance,
        outgoing_key: &[u8],
        incoming_key: &[u8],
        name: &str,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::EndBetween {
                outgoing: outgoing_key.to_vec(),
                incoming: incoming_key.to_vec(),
                name: name.to_owned(),
            }),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    pub fn set_row_collapsed(
        &self,
        artboard: &mut ArtboardInstance,
        list: &str,
        index: i32,
        collapsed: bool,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::Row(list.into(), index, collapsed)),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    /// Sleep or wake the row mounted by `key` on the keyed list named
    /// `list`, a driver page's list (`isPageRows`).
    pub fn set_keyed_row_collapsed(
        &self,
        artboard: &mut ArtboardInstance,
        list: &str,
        key: &[u8],
        collapsed: bool,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<(), Error> {
        self.run(
            artboard,
            &mut Playback::StaticArtboard,
            Step::default(),
            Some(Operation::KeyedRow(list.into(), key.to_vec(), collapsed)),
            subscriptions,
            effects,
        )
        .map(|_| ())
    }
    fn run(
        &self,
        artboard: &mut ArtboardInstance,
        playback: &mut Playback,
        step: Step,
        operation: Option<Operation>,
        subscriptions: &[RuntimeOwnedViewModelHandle],
        effects: Option<&dyn Effects>,
    ) -> Result<Output, Error> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut pending = self.operation(
                artboard,
                playback,
                step,
                operation,
                subscriptions,
                None,
                None,
                false,
                effects,
                |_| (),
            )?;
            let output = pending.output.take().expect("pending output");
            pending.commit();
            Ok(output)
        }))
        .unwrap_or_else(|_| failure(ErrorKind::RuntimeError, "page operation panicked"))
    }
}

impl PagePlayer {
    /// Intrinsic height in points of the top expanded Screen at the page
    /// width: the last awake row of the page's list (`screens` or a driver
    /// page's keyed list), or, on a command-built empty surface
    /// (`File::new_empty_surface`), the active artboard-0 sheet content (all
    /// awake visible in-flow roots belong to the active sheet because covered
    /// stack rows are put to sleep via `Command::Sleep`; when only
    /// `position: absolute` roots are awake, measures the topmost awake
    /// `position: absolute` root with Taffy's native absolute layout and
    /// vertical `top`/`bottom` unconstrained; when no layout children are
    /// awake, falls back to direct anonymous measured content under artboard 0).
    pub fn content_height(&self, artboard: &ArtboardInstance) -> Result<f32, Error> {
        use source::{
            artboard_component_list::ArtboardComponentList,
            file::File,
            layout_component::{EmptySurfaceContentHeight, LayoutComponent},
        };
        let root = artboard.native_handle();
        if is_poisoned(&root) {
            return failure(ErrorKind::RuntimeError, "page occurrence is poisoned");
        }
        if root.with_artboard(|b| b.page_boundary.as_ref().is_some_and(|s| s.active.get())) {
            return failure(ErrorKind::ReentrantCall, "page occurrence is active");
        }
        let width = artboard.artboard_dimensions().0;
        if let Some(page) = hosted_scene::page_list(&root) {
            let list = page.list;
            let row = list
                .with_downcast_mut::<ArtboardComponentList, _>(|l| {
                    let index = l.ordered_list_indices().last().copied()?;
                    l.artboard_instance(index)
                })
                .flatten()
                .ok_or_else(|| Error {
                    kind: ErrorKind::NotFound,
                    message: "page has no expanded Screen".into(),
                })?;
            let height = LayoutComponent::intrinsic_height_occurrence(&row.core_handle(), width)
                .ok_or_else(|| Error {
                    kind: ErrorKind::RuntimeError,
                    message: "Screen intrinsic layout is not settled".into(),
                })?;
            return Ok(height);
        }
        if root.with_artboard(|b| {
            b.file()
                .upgrade()
                .is_some_and(|file| file.with_file(File::is_empty_surface))
        }) {
            return match LayoutComponent::intrinsic_height_empty_surface_occurrence(
                &root.core_handle(),
                width,
            ) {
                EmptySurfaceContentHeight::Empty => {
                    failure(ErrorKind::NotFound, "page has no expanded Screen")
                }
                EmptySurfaceContentHeight::Unsettled => failure(
                    ErrorKind::RuntimeError,
                    "Screen intrinsic layout is not settled",
                ),
                EmptySurfaceContentHeight::Height(height) => Ok(height),
            };
        }
        failure(ErrorKind::InvalidArgument, "root is not a page")
    }
}

// Intrinsic probes may reuse authored script measurements, never invoke script.
// Native scripted measure has no constraint arguments: the last raw natural
// size is valid at a different width/height offer until the next layout solve.
thread_local! { static INTRINSIC_PROBE: Cell<Option<bool>> = const { Cell::new(None) }; }
pub(crate) struct IntrinsicProbe(Option<bool>);
impl IntrinsicProbe {
    pub(crate) fn enter() -> Self {
        Self(INTRINSIC_PROBE.with(|s| s.replace(Some(false))))
    }
    pub(crate) fn failed(&self) -> bool {
        INTRINSIC_PROBE.with(|s| s.get() == Some(true))
    }
    pub(crate) fn active() -> bool {
        INTRINSIC_PROBE.with(|s| s.get().is_some())
    }
    pub(crate) fn unavailable() {
        INTRINSIC_PROBE.with(|s| s.set(Some(true)));
    }
}
impl Drop for IntrinsicProbe {
    fn drop(&mut self) {
        INTRINSIC_PROBE.with(|s| s.set(self.0));
    }
}

const MAX_PLAYER_STEP_EVENTS: usize = 4096;
const MAX_PLAYER_EVENT_PROPERTIES: usize = 256;
const MAX_PLAYER_STEP_EVENT_PROPERTIES_TOTAL: usize = 4096;
#[derive(Clone, Debug)]
pub enum OwnedPlayerEventPropertyValue {
    Number(f32),
    Bool(bool),
    String(Box<[u8]>),
    Color(u32),
    Enum(u64),
    Trigger(u64),
}

#[derive(Clone, Debug)]
pub struct OwnedPlayerEventProperty {
    pub name: Option<Box<[u8]>>,
    pub value: OwnedPlayerEventPropertyValue,
}

#[derive(Clone, Debug)]
pub struct OwnedPlayerEvent {
    /// Same owned context exposed by ordinary StateMachineReportedEvent reports.
    pub context: Option<StateMachineEventContext>,
    /// File-global source artboard containing `event_local_index`.
    pub source_artboard_global_id: Option<u32>,
    pub event_local_index: usize,
    pub event_core_type: u32,
    pub name: Option<Box<[u8]>>,
    pub url: Option<Box<[u8]>>,
    pub target: Option<Box<[u8]>>,
    /// Seconds before the end of the step that the event happened; finite
    /// and never negative ([`seconds_since_event`]).
    pub seconds_delay: f32,
    pub properties: Vec<OwnedPlayerEventProperty>,
    pub view_model_instance_id: Option<u64>,
    /// Local id of the object whose listener reported the event, in the
    /// artboard `context`'s path leads to (the root when it has no path).
    pub listener_target_local_id: Option<usize>,
    /// The text in the field the reporting listener is on, as it stood when
    /// the event was reported.
    pub field_text: Option<FieldText>,
    /// A one-shot motion played by command that reached its end, by its
    /// motion id. Such a report names no event: its index is `usize::MAX`
    /// and its core type 0.
    pub motion_ended: Option<crate::source::artboard::CommandId>,
}

type BudgetFailure = (ErrorKind, &'static str);

/// What one step's reports may hold: their count, their properties and their
/// owned bytes. A step has two such budgets, with the same bounds from the
/// same constants, charged apart. A batch is charged before it is copied,
/// kept or handed to a driver, so no batch starts a count of its own.
///
/// The step's result budget also holds the structural bytes of the step's
/// pointer, focus and state results, and covers what the host is given, in
/// one order:
/// 1. the runtime's own reports, from the step's input, its advance and
///    each settle of a driver round (`own_dispatched_events`): they cannot
///    wait, so they fit or fail the step (UNIV-7865);
/// 2. the one-shot motions that ended (`own_motion_reports`), in the order
///    they ended, after the driver's rounds: they can wait, and take only
///    what is left.
///
/// The driver's budget (`PagePlayer::admit_carried`) covers the reports
/// carried in for the driver from earlier steps, oldest first: a round cut
/// off at the bound, and the motions that ended. They go to the driver's
/// first round only, never to the host again, so they take no room from the
/// step's result. They can wait.
///
/// The reports that can wait are admitted at one point (`admit_waiting`)
/// and nowhere else charged or made: what does not fit is held, never
/// refused, queued in order for a later step, and never fails this one.
#[derive(Clone)]
pub struct StepEventBudget {
    events: usize,
    properties: usize,
    states: usize,
    bytes: usize,
}

/// The machine's changed states this frame, in authored layer order.
fn project_state_changes(
    machine: &StateMachineInstance,
) -> Result<Vec<StateChange>, BudgetFailure> {
    let count = machine.changed_state_count();
    if count > MAX_PLAYER_STEP_STATE_CHANGES {
        return Err((
            ErrorKind::LimitExceeded,
            "runtime state-change count exceeds step bound",
        ));
    }
    (0..count)
        .map(|index| {
            let state = machine.changed_state(index).ok_or((
                ErrorKind::RuntimeError,
                "runtime state-change projection is inconsistent",
            ))?;
            Ok(StateChange {
                // The exact source projection orders changed states by
                // authored layer. Until the C ABI grows an optional-id
                // representation, the compressed index and sentinel are
                // the only lossless C representation available.
                layer_index: index,
                state_core_type: u32::from(state.core_type),
                state_global_id: u32::MAX,
            })
        })
        .collect()
}

impl StepEventBudget {
    /// A step's budget, with its pointer, focus and state results charged.
    pub fn new(
        pointer_result_count: usize,
        focus_input_result_count: usize,
        state_change_count: usize,
    ) -> Result<Self, BudgetFailure> {
        let bytes = pointer_result_count
            .checked_mul(std::mem::size_of::<u32>())
            .and_then(|bytes| {
                focus_input_result_count
                    .checked_mul(std::mem::size_of::<u32>())
                    .and_then(|focus_bytes| bytes.checked_add(focus_bytes))
            })
            .and_then(|bytes| {
                state_change_count
                    .checked_mul(std::mem::size_of::<StateChange>())
                    .and_then(|state_bytes| bytes.checked_add(state_bytes))
            })
            .filter(|bytes| *bytes <= MAX_PLAYER_STEP_RESULT_BYTES)
            .ok_or((
                ErrorKind::LimitExceeded,
                "runtime event projection exceeds structural byte bound",
            ))?;
        Ok(Self {
            events: 0,
            properties: 0,
            states: state_change_count,
            bytes,
        })
    }

    /// Charge the step's state changes when a later projection holds
    /// `count` of them: the ones beyond those already charged.
    fn admit_states(&mut self, count: usize) -> Result<(), BudgetFailure> {
        if count > MAX_PLAYER_STEP_STATE_CHANGES {
            return Err((
                ErrorKind::LimitExceeded,
                "runtime state-change count exceeds step bound",
            ));
        }
        let added = count.saturating_sub(self.states);
        self.charge(
            added.checked_mul(std::mem::size_of::<StateChange>()),
            "runtime event projection exceeds structural byte bound",
        )?;
        self.states = self.states.max(count);
        Ok(())
    }

    /// Charge a batch of `count` reports holding `properties` each: the
    /// count, the properties and the structural size of their owned copies.
    fn admit_batch(
        &mut self,
        count: usize,
        properties: impl Iterator<Item = usize>,
    ) -> Result<(), BudgetFailure> {
        let events = self
            .events
            .checked_add(count)
            .filter(|events| *events <= MAX_PLAYER_STEP_EVENTS)
            .ok_or((
                ErrorKind::LimitExceeded,
                "runtime event count exceeds step bound",
            ))?;
        let mut added = 0usize;
        for count in properties {
            if count > MAX_PLAYER_EVENT_PROPERTIES {
                return Err((
                    ErrorKind::LimitExceeded,
                    "runtime event property count exceeds per-event step bound",
                ));
            }
            added = added
                .checked_add(count)
                .filter(|added| {
                    self.properties
                        .checked_add(*added)
                        .is_some_and(|total| total <= MAX_PLAYER_STEP_EVENT_PROPERTIES_TOTAL)
                })
                .ok_or((
                    ErrorKind::LimitExceeded,
                    "runtime event properties exceed aggregate step bound",
                ))?;
        }
        let structural = count
            .checked_mul(std::mem::size_of::<OwnedPlayerEvent>())
            .and_then(|bytes| {
                added
                    .checked_mul(std::mem::size_of::<OwnedPlayerEventProperty>())
                    .and_then(|property_bytes| bytes.checked_add(property_bytes))
            });
        self.charge(
            structural,
            "runtime event projection exceeds structural byte bound",
        )?;
        self.events = events;
        self.properties += added;
        Ok(())
    }

    /// Charge a report's context byte cost when computed directly from borrowed
    /// traversal slices before materializing an owned `StateMachineEventContext`.
    fn admit_context_bytes(
        &mut self,
        context_bytes: Option<Option<usize>>,
    ) -> Result<(), BudgetFailure> {
        if let Some(bytes) = context_bytes {
            self.charge(bytes, "runtime event context exceeds step bound")?;
        }
        Ok(())
    }

    /// Charge one report's deep copy: its context, then its strings. The
    /// Vec headers and source address are in the structural size already.
    fn admit_event(
        &mut self,
        context: Option<&StateMachineEventContext>,
        strings: impl IntoIterator<Item = usize>,
    ) -> Result<(), BudgetFailure> {
        self.admit_context_bytes(context.map(StateMachineEventContext::owned_bytes))?;
        let strings = strings
            .into_iter()
            .try_fold(0usize, |total, bytes| total.checked_add(bytes));
        self.charge(strings, "runtime event bytes exceed step bound")
    }

    /// The one admission point for the reports that can wait: of `count`
    /// waiting reports, oldest first, admit each that fits whole (`cost`
    /// charges the one at an index) and stop at the first that does not.
    /// That one and those behind it stay queued, in order, for a later
    /// step. A report is charged whole or not at all, and admission never
    /// fails the step. How many were admitted, from the front.
    fn admit_waiting(
        &mut self,
        count: usize,
        cost: impl Fn(usize, &mut Self) -> Result<(), BudgetFailure>,
    ) -> usize {
        for index in 0..count {
            let mut trial = self.clone();
            if cost(index, &mut trial).is_err() {
                return index;
            }
            *self = trial;
        }
        count
    }

    fn charge(&mut self, bytes: Option<usize>, message: &'static str) -> Result<(), BudgetFailure> {
        self.bytes = bytes
            .and_then(|bytes| self.bytes.checked_add(bytes))
            .filter(|bytes| *bytes <= MAX_PLAYER_STEP_RESULT_BYTES)
            .ok_or((ErrorKind::LimitExceeded, message))?;
        Ok(())
    }

    /// Charge reports already owned, as the ones a driver cut off at the
    /// bound carries into the next step.
    fn admit_owned(&mut self, events: &[OwnedPlayerEvent]) -> Result<(), BudgetFailure> {
        self.admit_batch(
            events.len(),
            events.iter().map(|event| event.properties.len()),
        )?;
        for event in events {
            let bytes = |value: &Option<Box<[u8]>>| value.as_deref().map_or(0, <[u8]>::len);
            self.admit_event(
                event.context.as_ref(),
                [
                    bytes(&event.name),
                    bytes(&event.url),
                    bytes(&event.target),
                    event
                        .field_text
                        .as_ref()
                        .map_or(0, |text| text.as_bytes().len()),
                ]
                .into_iter()
                .chain(event.properties.iter().flat_map(|property| {
                    let value = match &property.value {
                        OwnedPlayerEventPropertyValue::String(value) => value.len(),
                        _ => 0,
                    };
                    [bytes(&property.name), value]
                })),
            )?;
        }
        Ok(())
    }
}

fn owned_bytes(value: &[u8]) -> Box<[u8]> {
    value.to_vec().into_boxed_slice()
}

fn optional_owned_bytes(value: Option<&str>) -> Option<Box<[u8]>> {
    value.map(|value| owned_bytes(value.as_bytes()))
}

/// Own a batch of the step's own reports. A report that came past the step's
/// field text bound ends the step as one past its budget does.
///
/// These reports cannot wait for a later step, so they fit the step's result
/// budget or fail the step, as before reports could wait (`StepEventBudget`):
/// - the machine's list of them lives one frame: each frame starts it empty
///   (host_state_machine.rs:639-641, `begin_native_frame`), so a report left
///   on it is gone by the next step;
/// - a report's field text is copied, and charged to the step's field text
///   window, when the runtime makes it (state_machine_instance.rs:271-290,
///   `FieldTextWindow::copy`, opened per step at page_player.rs:502), not
///   when the step admits it.
///
/// Whether they should wait too rather than fail the step is UNIV-7865.
fn own_dispatched_events(
    reported: Vec<StateMachineReportedEvent>,
    budget: &mut StepEventBudget,
    field_text: &FieldTextWindow,
) -> Result<Vec<OwnedPlayerEvent>, BudgetFailure> {
    if field_text.withheld() {
        return Err((
            ErrorKind::LimitExceeded,
            "runtime event bytes exceed step bound",
        ));
    }
    own_reported_events(reported, budget)
}

/// Own a batch of `reported`, charged to the step's `budget` before anything
/// is allocated: the batch's count, properties and structural size first,
/// then each report's deep copy (`deep_copy` charges it) before `own` makes
/// it. Every report a step owns from the runtime's machines is made here;
/// those cannot wait (`StepEventBudget`), so a batch fits or fails the step.
fn own_charged<R>(
    reported: Vec<R>,
    budget: &mut StepEventBudget,
    properties: impl Fn(&R) -> usize,
    deep_copy: impl Fn(&R, &mut StepEventBudget) -> Result<(), BudgetFailure>,
    own: impl Fn(R) -> OwnedPlayerEvent,
) -> Result<Vec<OwnedPlayerEvent>, BudgetFailure> {
    budget.admit_batch(reported.len(), reported.iter().map(&properties))?;
    let mut events = Vec::with_capacity(reported.len());
    for report in reported {
        deep_copy(&report, budget)?;
        events.push(own(report));
    }
    Ok(events)
}

/// Own a batch of reports, charged to the step's `budget` first.
pub fn own_reported_events(
    reported: Vec<StateMachineReportedEvent>,
    budget: &mut StepEventBudget,
) -> Result<Vec<OwnedPlayerEvent>, BudgetFailure> {
    own_charged(
        reported,
        budget,
        |event| event.properties().len(),
        |event, budget| {
            let text = |value: Option<&str>| value.map_or(0, str::len);
            budget.admit_event(
                event.context(),
                [
                    text(event.name()),
                    text(event.url()),
                    text(event.target()),
                    text(event.field_text().map(FieldText::as_str)),
                ]
                .into_iter()
                .chain(event.properties().iter().flat_map(|property| {
                    let value = match &property.value {
                        RuntimeEventPropertyValue::String(value) => value.len(),
                        _ => 0,
                    };
                    [text(property.name.as_deref()), value]
                })),
            )
        },
        own_reported_event,
    )
}

/// The owned copy of one report, its deep copy charged already.
fn own_reported_event(event: StateMachineReportedEvent) -> OwnedPlayerEvent {
    let context = event.context().cloned();
    let name = optional_owned_bytes(event.name());
    let url = optional_owned_bytes(event.url());
    let target = optional_owned_bytes(event.target());
    let mut properties = Vec::with_capacity(event.properties().len());
    for property in event.properties() {
        let name = optional_owned_bytes(property.name.as_deref());
        let value = match &property.value {
            RuntimeEventPropertyValue::Number(value) => {
                OwnedPlayerEventPropertyValue::Number(*value)
            }
            RuntimeEventPropertyValue::Bool(value) => OwnedPlayerEventPropertyValue::Bool(*value),
            RuntimeEventPropertyValue::String(value) => {
                OwnedPlayerEventPropertyValue::String(owned_bytes(value))
            }
            RuntimeEventPropertyValue::Color(value) => OwnedPlayerEventPropertyValue::Color(*value),
            RuntimeEventPropertyValue::Enum(value) => OwnedPlayerEventPropertyValue::Enum(*value),
            RuntimeEventPropertyValue::Trigger(value) => {
                OwnedPlayerEventPropertyValue::Trigger(*value)
            }
        };
        properties.push(OwnedPlayerEventProperty { name, value });
    }
    OwnedPlayerEvent {
        context,
        source_artboard_global_id: event.source_artboard_global_id(),
        view_model_instance_id: event
            .context()
            .and_then(|context| context.view_model_instance_id()),
        event_local_index: event.event_local_index().unwrap_or(usize::MAX),
        event_core_type: event.event_core_type(),
        name,
        url,
        target,
        seconds_delay: seconds_since_event(event.seconds_delay()),
        properties,
        listener_target_local_id: event.listener_target_local_id(),
        field_text: event.field_text().cloned(),
        motion_ended: None,
    }
}

/// Own the reports of the one-shot motions played by command on `artboard`
/// that reached their end and wait to be reported, the last of a step's
/// reports (`StepEventBudget`). They can wait, so they are admitted at the
/// one point (`admit_waiting`), in the order they ended, and only those
/// admitted are taken from the artboard's queue and made; the rest stay
/// queued, in order, for the next step. So none is lost or made twice, a
/// backlog allocates no more than the step may hold, and it never fails the
/// step: a step that fails poisons its page occurrence, and no later step
/// could report them.
fn own_motion_reports(
    artboard: &ArtboardInstance,
    budget: &mut StepEventBudget,
) -> Vec<OwnedPlayerEvent> {
    let root_instance = artboard.native_handle();
    let root = root_instance.core_handle();
    if !crate::Artboard::has_ended_motions_in_tree(&root) {
        return Vec::new();
    }
    let mut reports = Vec::new();
    crate::host_state_machine::nested_events::visit_live_artboards(
        &root_instance,
        |instance, path, occurrence, rows| {
            let core = instance.core_handle();
            let waiting = crate::Artboard::ended_motion_count(&core);
            if waiting == 0 {
                return true;
            }
            let is_root = path.is_empty() && occurrence.is_empty() && rows.is_empty();
            let context_bytes = (!is_root)
                .then(|| StateMachineEventContext::owned_bytes_parts(path, occurrence, rows));
            let fits_empty = StepEventBudget::new(0, 0, 0).is_ok_and(|mut empty| {
                empty.admit_batch(1, std::iter::once(0)).is_ok()
                    && empty.admit_context_bytes(context_bytes).is_ok()
            });
            if !fits_empty {
                // A single completion on this board exceeds `MAX_PLAYER_STEP_RESULT_BYTES`
                // even on an empty budget, so no future step could ever admit it.
                // Drain the un-deliverable completions so they neither deadlock
                // `completion_queued` / settlement nor starve later boards.
                let _ = crate::Artboard::take_ended_motions(&core, waiting);
                return true;
            }
            let admitted = budget.admit_waiting(waiting, |_, budget| {
                budget.admit_batch(1, std::iter::once(0))?;
                budget.admit_context_bytes(context_bytes)
            });
            if admitted == 0 {
                return false;
            }
            let context = (!is_root).then(|| {
                StateMachineEventContext::new(path.to_vec(), occurrence.to_vec())
                    .with_rows(rows.to_vec())
            });
            let source_artboard_global_id = (!is_root)
                .then(|| crate::host_semantics::source_artboard_global_id(instance))
                .flatten();
            for motion in crate::Artboard::take_ended_motions(&core, admitted) {
                reports.push(OwnedPlayerEvent {
                    context: context.clone(),
                    source_artboard_global_id,
                    event_local_index: usize::MAX,
                    event_core_type: 0,
                    name: None,
                    url: None,
                    target: None,
                    seconds_delay: 0.0,
                    properties: Vec::new(),
                    view_model_instance_id: None,
                    listener_target_local_id: None,
                    field_text: None,
                    motion_ended: Some(motion),
                });
            }
            admitted == waiting
        },
    );
    reports
}

/// The delay a step publishes: how long before the end of the step the event
/// happened, in animation seconds, never negative.
///
/// Rive reports a timeline event's delay as `to - frame`, signed by the
/// direction the timeline played (KeyedProperty::reportKeyedCallbacks). A
/// timeline played backwards, such as a Screen's Entrance standing in for its
/// Exit, crosses its events with `to` below the frame, so the same distance
/// comes out negative. The magnitude is the time since the playhead crossed
/// the event either way. Rive's own reports inside the runtime keep upstream's
/// sign; only the host's copy is made direction-free.
///
/// A delay that isn't a number at all (a malformed timeline's timing) still
/// reports its event, as happening at the end of the step: the event itself
/// is valid and the delay is only timing.
pub fn seconds_since_event(delay: f32) -> f32 {
    if delay.is_finite() { delay.abs() } else { 0.0 }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}

#[cfg(test)]
mod budget_tests {
    use super::*;

    fn carried(field_text: &str) -> OwnedPlayerEvent {
        OwnedPlayerEvent {
            context: None,
            source_artboard_global_id: None,
            view_model_instance_id: None,
            event_local_index: 0,
            event_core_type: 0,
            name: None,
            url: None,
            target: None,
            seconds_delay: 0.0,
            properties: Vec::new(),
            listener_target_local_id: None,
            field_text: Some(FieldText::new(field_text)),
            motion_ended: None,
        }
    }

    #[test]
    fn a_carried_reports_field_text_is_charged_to_the_next_step() {
        let mut budget = StepEventBudget::new(0, 0, 0).unwrap();
        let text = "a".repeat(MAX_PLAYER_STEP_RESULT_BYTES);
        assert_eq!(
            budget.admit_owned(&[carried(&text)]).err(),
            Some((
                ErrorKind::LimitExceeded,
                "runtime event bytes exceed step bound"
            ))
        );
        let mut budget = StepEventBudget::new(0, 0, 0).unwrap();
        assert_eq!(budget.admit_owned(&[carried("ada")]), Ok(()));
    }

    /// Carried reports past the driver's bound for one step are held, never
    /// refused: the step hands over as many as fit, oldest first, and the
    /// rest stay carried, in order, for the next. (A queue that long builds
    /// up only across steps whose driver does not run, a live move's.)
    #[test]
    fn carried_reports_past_the_drivers_bound_stay_carried_in_order() {
        let player = PagePlayer::default();
        let count = MAX_PLAYER_STEP_EVENTS + 4;
        player
            .undelivered_reports
            .borrow_mut()
            .extend((0..count).map(|motion| OwnedPlayerEvent {
                field_text: None,
                motion_ended: Some(motion as crate::source::artboard::CommandId),
                ..carried("")
            }));
        let ids = |reports: Vec<OwnedPlayerEvent>| -> Vec<usize> {
            reports
                .iter()
                .filter_map(|report| report.motion_ended)
                .map(|motion| motion as usize)
                .collect()
        };
        let first = ids(player.admit_carried().unwrap());
        assert_eq!(first, (0..MAX_PLAYER_STEP_EVENTS).collect::<Vec<_>>());
        assert_eq!(player.undelivered_reports.borrow().len(), 4);
        let second = ids(player.admit_carried().unwrap());
        assert_eq!(second, (MAX_PLAYER_STEP_EVENTS..count).collect::<Vec<_>>());
        assert!(player.undelivered_reports.borrow().is_empty());
    }
}
