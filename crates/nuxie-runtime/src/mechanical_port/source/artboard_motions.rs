//! Our layer (UNIV-7604, stages 3b and 3c): motion by command. A batch makes
//! a motion's definition with `Create` commands that name no parent (a
//! LinearAnimation, its keyed objects, keyed properties and key frames, and
//! the interpolators the key frames use; or a StateMachine, its inputs,
//! layers, states, transitions, conditions and blend animations) and `Set`s
//! on them, and starts it on the instance with `Play`; `End` stops it.
//! `Bind` fills a playing motion's slot; `Input` and `Fire` drive an
//! animator, a StateMachine played this way. The rules are in
//! docs/PORTING.md ("Motion by command").
//!
//! A definition is shared and fixed once made: nothing a `Play` does edits
//! it. Its keyed objects name their targets by slot, a number into the
//! target list each `Play` gives, so one definition plays on any objects
//! that have its keyed properties. A machine's animations share one slot
//! numbering. The instance owns its playing motions; they advance inside its
//! one advance (`Artboard::advance_internal_handle`), before its components.
//!
//! Exits (UNIV-7710): a `Drop` with an exit starts the box leaving and plays
//! the exit, a one-shot motion of its own, on the box. When the exit ends the
//! engine drops the box with a batch of its own, right after the advance
//! (`drop_ended_exits`). The rules are in docs/PORTING.md ("Exits").
use super::*;
use crate::mechanical_port::source::{
    animation::{
        animation_reset::AnimationResetTarget,
        animation_reset_factory::ResetArtboard,
        animation_state::AnimationState,
        blend_animation_1d::BlendAnimation1D,
        blend_animation_direct::{BlendAnimationDirect, DirectBlendSource},
        blend_state_instance::BlendAnimationDefinition,
        interpolating_keyframe::KeyFrameValueContext,
        keyed_object::{KeyedObject, KeyedObjectContext, mark_keyed_target},
        keyed_property::KeyedProperty,
        keyframe_cells::KeyedObjectCells,
        keyframe_id::KeyFrameId,
        linear_animation::{Hold, LinearAnimation, LinearAnimationArtboard, LinearAnimationOwner},
        linear_animation_instance::LinearAnimationInstance,
        r#loop::Loop,
        state_machine::StateMachine,
        state_machine_instance::{
            EventReport, RuntimeStateMachineInstanceHandle, StateMachineInstance,
        },
        state_transition::StateTransition,
    },
    core::field_types::core_callback_type::{CallbackContext, CallbackData},
    core_context::CoreContext,
    event::Event,
    generated::animation::{
        any_state_base::AnyStateBase, blend_state_1d_input_base::BlendState1DInputBase,
        entry_state_base::EntryStateBase, exit_state_base::ExitStateBase,
        state_machine_base::StateMachineBase, state_machine_bool_base::StateMachineBoolBase,
        state_machine_number_base::StateMachineNumberBase,
        state_machine_trigger_base::StateMachineTriggerBase,
        state_transition_base::StateTransitionBase,
        transition_input_condition_base::TransitionInputConditionBase,
    },
    importers::{
        import_stack::ImportStackObject,
        keyed_property_importer::add_key_frame_to,
        layer_state_importer::LayerStateImporter,
        linear_animation_importer::{note_keyed_property, reset_keyed_callbacks},
        state_machine_importer::StateMachineImporter,
        state_machine_layer_component_importer::StateMachineLayerComponentImporter,
        state_machine_layer_importer::StateMachineLayerImporter,
        state_transition_importer::StateTransitionImporter,
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

/// The part of a motion's definition a kind makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Animation,
    KeyedObject,
    KeyedProperty,
    KeyFrame,
    /// Takes a table slot, as at import, and is made with the tree's new
    /// objects; a key frame names it by that slot.
    Interpolator,
    /// An authored `Event` (type 128) taking a table slot, as at import, so
    /// `StateMachineFireEvent` and keyed `KeyFrameCallback`s name it by slot.
    Event,
    /// `AnimationFollow` part directly under a `LinearAnimation` definition.
    Follow,
    /// An animator's StateMachine.
    Machine,
    /// A machine's bool, number or trigger input.
    Input,
    Layer,
    /// A layer's animation, any, entry, exit or blend state.
    State,
    /// A state's transition, plain or blend.
    Transition,
    /// A transition's bool, number or trigger condition.
    Condition,
    /// A blend state's animation.
    BlendAnimation,
    /// A state's or transition's `StateMachineFireEvent` action.
    FireEvent,
}

/// The kinds that make a part of an animator's definition, by name. Abstract
/// kinds make none, nor do those that read listeners, view models, data
/// binds or scripts, which an animator does not have.
const ANIMATOR_PARTS: &[(&str, Part)] = &[
    ("StateMachine", Part::Machine),
    ("StateMachineBool", Part::Input),
    ("StateMachineNumber", Part::Input),
    ("StateMachineTrigger", Part::Input),
    ("StateMachineLayer", Part::Layer),
    ("AnimationState", Part::State),
    ("AnyState", Part::State),
    ("EntryState", Part::State),
    ("ExitState", Part::State),
    ("BlendState1DInput", Part::State),
    ("BlendStateDirect", Part::State),
    ("StateTransition", Part::Transition),
    ("BlendStateTransition", Part::Transition),
    ("TransitionBoolCondition", Part::Condition),
    ("TransitionNumberCondition", Part::Condition),
    ("TransitionTriggerCondition", Part::Condition),
    ("BlendAnimation1D", Part::BlendAnimation),
    ("BlendAnimationDirect", Part::BlendAnimation),
    ("StateMachineFireEvent", Part::FireEvent),
];

/// The part `kind` makes, if it makes one: the kinds a `Create` with no
/// parent makes.
pub(crate) fn definition_part(kind: u16) -> Option<Part> {
    let definition = nuxie_schema::definition_by_type_key(kind)?;
    if definition.name == "Event" {
        return Some(Part::Event);
    }
    if let Some((_, part)) = ANIMATOR_PARTS
        .iter()
        .find(|(name, _)| definition.name == *name)
    {
        return Some(*part);
    }
    [
        ("LinearAnimation", Part::Animation),
        ("KeyedObject", Part::KeyedObject),
        ("KeyedProperty", Part::KeyedProperty),
        ("KeyFrame", Part::KeyFrame),
        ("KeyFrameInterpolator", Part::Interpolator),
        ("AnimationFollow", Part::Follow),
    ]
    .into_iter()
    .find(|(name, _)| definition.is_a(name))
    .map(|(_, part)| part)
}

/// The levels of `MotionPlan::latest`: the latest part of each kind that
/// holds parts, which the parts made after it belong to. An animation's
/// levels and a machine's are two stacks, as import's are.
const ANIMATION_LEVELS: std::ops::RangeInclusive<usize> = 0..=2;
const MACHINE_LEVELS: std::ops::RangeInclusive<usize> = 3..=6;
const LEVELS: usize = 7;

/// The level of the part a part belongs to, as import's stack gives it: an
/// animation's keyed object or follow link, a keyed object's property, a
/// property's key frame; a machine's input or layer, a layer's state, a
/// state's transition or blend animation, a transition's condition.
/// `Part::FireEvent` belongs to the open transition if any, else the open
/// state (`MotionPlan::create`).
fn owner_level(part: Part) -> Option<usize> {
    match part {
        Part::KeyedObject | Part::Follow => Some(0),
        Part::KeyedProperty => Some(1),
        Part::KeyFrame => Some(2),
        Part::Input | Part::Layer => Some(3),
        Part::State => Some(4),
        Part::Transition | Part::BlendAnimation => Some(5),
        Part::Condition => Some(6),
        Part::Animation | Part::Interpolator | Part::Event | Part::Machine | Part::FireEvent => {
            None
        }
    }
}

/// A part's own level in its stack; an interpolator or event is outside both. A
/// part's own parts follow it in a batch, up to the next part of its stack
/// at its level or above, since making that part moves the stack past it.
/// A part of the other stack, or one that holds nothing of the machine
/// stack (an input, a condition, a blend animation, a fire event), does not end
/// the walk: the two stacks are kept apart, as import's are.
fn level(part: Part) -> Option<(bool, usize)> {
    let machine = matches!(
        part,
        Part::Machine
            | Part::Input
            | Part::Layer
            | Part::State
            | Part::Transition
            | Part::Condition
            | Part::BlendAnimation
            | Part::FireEvent
    );
    let level = match part {
        Part::Follow => Some(1),
        Part::KeyFrame => Some(3),
        _ => own_level(part),
    };
    level.map(|level| (machine, level))
}

/// The level a part holds the parts below it at (`MotionPlan::latest`), if
/// it holds any.
fn own_level(part: Part) -> Option<usize> {
    match part {
        Part::Animation => Some(0),
        Part::KeyedObject => Some(1),
        Part::KeyedProperty => Some(2),
        Part::Machine => Some(3),
        Part::Layer => Some(4),
        Part::State => Some(5),
        Part::Transition => Some(6),
        Part::Follow
        | Part::KeyFrame
        | Part::Interpolator
        | Part::Event
        | Part::Input
        | Part::Condition
        | Part::BlendAnimation
        | Part::FireEvent => None,
    }
}

/// The blend state kind each blend animation kind belongs to: a blend state
/// reads its animations as its own kind of blend animation.
const BLEND_OWNERS: &[(&str, &str)] = &[
    ("BlendAnimation1D", "BlendState1DInput"),
    ("BlendAnimationDirect", "BlendStateDirect"),
];

/// Table-id properties of a definition part that must name an object of a
/// kind: a key frame's or a transition's interpolator, or a fire action's
/// event, which attach or playback resolves.
const ID_KINDS: &[(&str, &str, &str)] = &[
    (
        "InterpolatingKeyFrame",
        "interpolatorId",
        "KeyFrameInterpolator",
    ),
    ("StateTransition", "interpolatorId", "KeyFrameInterpolator"),
    ("StateMachineFireEvent", "eventId", "Event"),
];

/// Properties of an animator's parts that name the LinearAnimation they
/// play: a motion definition, named by the id its `Create` gave it, where a
/// file names one of its animations by index.
const ANIMATION_LINKS: &[(&str, &str)] = &[
    ("AnimationState", "animationId"),
    ("BlendAnimation", "animationId"),
];

/// The input kind each part that reads an input by `inputId` reads.
const INPUT_READERS: &[(&str, &str)] = &[
    ("TransitionBoolCondition", "StateMachineBool"),
    ("TransitionNumberCondition", "StateMachineNumber"),
    ("TransitionTriggerCondition", "StateMachineTrigger"),
    ("BlendState1DInput", "StateMachineNumber"),
    ("BlendAnimationDirect", "StateMachineNumber"),
];

/// The schema name of `kind`.
fn kind_name(kind: u16) -> &'static str {
    nuxie_schema::definition_by_type_key(kind).map_or("", |definition| definition.name)
}

/// The kind `property` of `kind` must name, if it must name one.
fn id_kind(kind: u16, property: u16) -> Option<&'static str> {
    let definition = nuxie_schema::definition_by_type_key(kind)?;
    let name = schema_property(kind, property)?.name;
    ID_KINDS
        .iter()
        .find(|(owner, read, _)| definition.is_a(owner) && *read == name)
        .map(|(_, _, wanted)| *wanted)
}

/// Each slot a definition keys, with the keys of its properties: what the
/// target in that slot must have. A slot can be listed more than once.
type Shape = Vec<(u32, Vec<u32>)>;

/// One playing motion: the instance's own, by its id.
pub(super) struct Motion {
    id: CommandId,
    /// The objects it plays on, by slot.
    targets: Rc<MotionTargets>,
    /// What its definition keys on each slot, which a `Bind` checks.
    shape: Shape,
    playing: Playing,
    /// Whether `Command::Sleep` has frozen this motion's clock.
    asleep: Cell<bool>,
    /// Whether an animator has settled (its last advance returned
    /// `keep_going == false`). Cleared on `Bind`, `Input`, `Fire`, or wake
    /// from sleep so settled animators do not hold `owes_time` at rest.
    settled: Cell<bool>,
}

/// What plays a motion.
enum Playing {
    /// A LinearAnimation, until it ends or is ended.
    Linear(RefCell<LinearAnimationInstance>),
    /// A StateMachine, until it is ended (`StateMachineInstance::new_animator`).
    Animator(RuntimeStateMachineInstanceHandle),
}

impl Motion {
    /// What a later command checks against.
    fn facts(&self) -> Playable {
        Playable {
            slots: self.targets.len(),
            shape: self.shape.clone(),
            inputs: match &self.playing {
                Playing::Linear(_) => None,
                Playing::Animator(machine) => Some(existing_inputs(
                    &machine.with_instance(StateMachineInstance::state_machine),
                )),
            },
        }
    }
}

/// A motion playing while a batch is checked: what a `Bind`, `Input` or
/// `Fire` on it is checked against.
#[derive(Clone)]
struct Playable {
    slots: usize,
    shape: Shape,
    /// An animator's inputs, in its machine's order, each with its kind.
    inputs: Option<Vec<(PartRef, u16)>>,
}

/// A definition part: made in this batch, by position among its parts, or
/// by an earlier one.
#[derive(Clone, PartialEq)]
enum PartRef {
    New(usize),
    Existing(CoreHandle),
}

/// The inputs of a machine an earlier batch made, each with its kind.
fn existing_inputs(machine: &CoreHandle) -> Vec<(PartRef, u16)> {
    machine
        .with_downcast::<StateMachine, _>(|machine| {
            (0..machine.input_count())
                .filter_map(|index| machine.input(index))
                .map(|input| {
                    let kind = input.core_type().unwrap_or_default();
                    (PartRef::Existing(input), kind)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One playing follow motion started by `PlayFollow`: seeks its instance from
/// `source` on each advance, never advances on time, and never marks owed time.
pub(super) struct FollowMotion {
    id: CommandId,
    follow: CoreHandle,
    source: RefCell<Option<CoreHandle>>,
    instance: RefCell<LinearAnimationInstance>,
    /// Whether `Command::Sleep` has paused this follow link's seeking.
    asleep: Cell<bool>,
}

/// The motions playing on one instance and the record of every id played on
/// it, kept by one owner: `Roster::change` is the only way either changes,
/// and it changes both together, so the record and the list cannot
/// disagree. The record is the only thing asked whether an id plays.
mod roster {
    use super::{CommandId, CoreHandle, FollowMotion, Motion};
    use std::{collections::HashMap, rc::Rc};

    /// Where a motion played on an instance is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Phase {
        Playing,
        PlayingFollow,
        /// Reached its end, or ended by command.
        Ended,
    }

    #[derive(Clone, Default)]
    pub(in super::super) struct Roster {
        /// Clock-driven motions playing, in the order they were played.
        playing: Vec<Rc<Motion>>,
        /// Follow motions playing, in the order they were played.
        follows: Vec<Rc<FollowMotion>>,
        /// Every motion id ever played on this instance, and whether it
        /// still plays. An id is `Playing` here exactly while its motion is
        /// in `playing`, and `PlayingFollow` exactly while it is in `follows`.
        /// Never pruned, as ids are never reused; a long-lived
        /// instance keeps one entry per id it played (UNIV-7868).
        played: HashMap<CommandId, Phase>,
    }

    /// One change to the roster, made by `Roster::change`.
    pub(in super::super) enum Change<'a> {
        /// A batch's `Play`s and `PlayFollow`s, in batch order, then its
        /// `BindSource` rebinds, `Sleep` updates, and `End`s: each id ended
        /// plays, either from before the batch or from `started` /
        /// `started_follows`.
        Batch {
            started: Vec<Rc<Motion>>,
            started_follows: Vec<Rc<FollowMotion>>,
            rebinds: Vec<(CommandId, Option<CoreHandle>)>,
            sleep_motions: HashMap<CommandId, bool>,
            woke_follow: &'a mut bool,
            ended: &'a [CommandId],
        },
        /// An advance walked `walked`, the playing list as it was, and
        /// found `ended` reached their end; `still` is the rest, in the
        /// order they were played.
        Advanced {
            walked: &'a [Rc<Motion>],
            still: Vec<Rc<Motion>>,
            ended: &'a [CommandId],
        },
    }

    impl Roster {
        /// The clock-driven motions playing, in the order they were played.
        pub(in super::super) fn playing(&self) -> &[Rc<Motion>] {
            &self.playing
        }

        /// The follow motions playing, in the order they were played.
        pub(in super::super) fn follows(&self) -> &[Rc<FollowMotion>] {
            &self.follows
        }

        /// Whether the motion `id` plays (clock-driven).
        pub(in super::super) fn is_playing(&self, id: CommandId) -> bool {
            self.played.get(&id) == Some(&Phase::Playing)
        }

        /// Whether the follow motion `id` plays.
        pub(in super::super) fn is_playing_follow(&self, id: CommandId) -> bool {
            self.played.get(&id) == Some(&Phase::PlayingFollow)
        }

        /// What a batch's checks see as they read its `Play`, `PlayFollow`,
        /// `BindSource` and `End` commands in order: the record, with the
        /// batch's own changes laid over it.
        pub(in super::super) fn forecast(&self) -> Forecast<'_> {
            Forecast {
                roster: self,
                batch: HashMap::new(),
            }
        }

        /// The one change of the playing lists and the record, together.
        /// Costs what it changes, and one pass of the list when a batch ends
        /// a motion.
        pub(in super::super) fn change(&mut self, change: Change<'_>) {
            match change {
                Change::Batch {
                    started,
                    started_follows,
                    rebinds,
                    sleep_motions,
                    woke_follow,
                    ended,
                } => {
                    for motion in &started {
                        let before = self.played.insert(motion.id, Phase::Playing);
                        debug_assert!(before.is_none(), "a motion id is played once");
                    }
                    self.playing.extend(started);
                    for follow in &started_follows {
                        let before = self.played.insert(follow.id, Phase::PlayingFollow);
                        debug_assert!(before.is_none(), "a motion id is played once");
                    }
                    self.follows.extend(started_follows);
                    for (motion, source) in rebinds {
                        if let Some(follow) = self.follows.iter().find(|f| f.id == motion) {
                            *follow.source.borrow_mut() = source;
                        }
                    }
                    if !sleep_motions.is_empty() {
                        for playing in &self.playing {
                            if let Some(&asleep) = sleep_motions.get(&playing.id) {
                                if !asleep && playing.asleep.get() {
                                    playing.settled.set(false);
                                }
                                playing.asleep.set(asleep);
                            }
                        }
                        for follow in &self.follows {
                            if let Some(&asleep) = sleep_motions.get(&follow.id) {
                                if !asleep && follow.asleep.get() {
                                    *woke_follow = true;
                                }
                                follow.asleep.set(asleep);
                            }
                        }
                    }
                    self.end(ended);
                    if !ended.is_empty() {
                        let played = &self.played;
                        self.playing
                            .retain(|motion| played.get(&motion.id) == Some(&Phase::Playing));
                        self.follows
                            .retain(|follow| played.get(&follow.id) == Some(&Phase::PlayingFollow));
                    }
                }
                Change::Advanced {
                    walked,
                    still,
                    ended,
                } => {
                    // Nothing plays or ends a motion while motions advance:
                    // a batch is the host's call, between frames.
                    debug_assert!(
                        self.playing.len() == walked.len()
                            && self
                                .playing
                                .iter()
                                .zip(walked)
                                .all(|(now, walked)| Rc::ptr_eq(now, walked)),
                        "the playing list changed while it advanced"
                    );
                    self.playing = still;
                    self.end(ended);
                }
            }
            debug_assert!(self.agrees(), "the record and the playing list disagree");
        }

        fn end(&mut self, ended: &[CommandId]) {
            for motion in ended {
                let before = self.played.insert(*motion, Phase::Ended);
                debug_assert!(
                    matches!(before, Some(Phase::Playing | Phase::PlayingFollow)),
                    "only a playing motion ends"
                );
            }
        }

        /// Whether the record and the playing lists agree: each motion in
        /// its list once, each `Playing`/`PlayingFollow` in the record, and
        /// no other id playing. Walks all three; for assertions.
        pub(in super::super) fn agrees(&self) -> bool {
            let mut listed =
                std::collections::HashSet::with_capacity(self.playing.len() + self.follows.len());
            let clock_ok = self
                .playing
                .iter()
                .all(|motion| listed.insert(motion.id) && self.is_playing(motion.id))
                && self
                    .played
                    .values()
                    .filter(|phase| **phase == Phase::Playing)
                    .count()
                    == self.playing.len();
            let follow_ok = self
                .follows
                .iter()
                .all(|follow| listed.insert(follow.id) && self.is_playing_follow(follow.id))
                && self
                    .played
                    .values()
                    .filter(|phase| **phase == Phase::PlayingFollow)
                    .count()
                    == self.follows.len();
            clock_ok && follow_ok
        }
    }

    /// A batch's view of the record while it is checked, from
    /// `Roster::forecast`. Holds only the batch's own changes.
    pub(in super::super) struct Forecast<'a> {
        roster: &'a Roster,
        batch: HashMap<CommandId, Phase>,
    }

    impl Forecast<'_> {
        fn phase(&self, id: CommandId) -> Option<Phase> {
            self.batch
                .get(&id)
                .or_else(|| self.roster.played.get(&id))
                .copied()
        }

        /// Whether `id` was ever played, before the batch or in it.
        pub(in super::super) fn was_played(&self, id: CommandId) -> bool {
            self.phase(id).is_some()
        }

        /// Whether `id` is currently a live follow motion.
        pub(in super::super) fn is_playing_follow(&self, id: CommandId) -> bool {
            self.phase(id) == Some(Phase::PlayingFollow)
        }

        /// Whether `id` plays, before the batch or from it, and the batch
        /// has not ended it.
        pub(in super::super) fn is_playing(&self, id: CommandId) -> bool {
            self.phase(id) == Some(Phase::Playing)
        }

        /// The batch plays `id`, which was never played.
        pub(in super::super) fn play(&mut self, id: CommandId) {
            debug_assert!(!self.was_played(id), "a motion id is played once");
            self.batch.insert(id, Phase::Playing);
        }

        /// The batch starts follow motion `id`, which was never played.
        pub(in super::super) fn play_follow(&mut self, id: CommandId) {
            debug_assert!(!self.was_played(id), "a motion id is played once");
            self.batch.insert(id, Phase::PlayingFollow);
        }

        /// The batch ends `id`: `None` if it was never played, else whether
        /// this ends it (`false` when it had ended already).
        pub(in super::super) fn end(&mut self, id: CommandId) -> Option<bool> {
            match self.phase(id)? {
                Phase::Playing | Phase::PlayingFollow => {
                    self.batch.insert(id, Phase::Ended);
                    Some(true)
                }
                Phase::Ended => Some(false),
            }
        }
    }
}

use roster::{Change, Roster};

/// The leaving boxes of one instance and their exits, kept by one owner, the
/// way `roster` keeps the playing motions. That a box is leaving is one
/// fact, the flag on the box (`LayoutComponent::is_leaving`), which every
/// reader that decides something about a leaving box reads. Its exit (the
/// pose instance, whether it ended, how its drop names it) is its entry
/// here, and the list of entries is also the index of the boxes that are
/// themselves leaving, the leaving roots, outermost or not. `Exits::start`
/// and `Exits::dropped` are the only ways either changes, each changes both
/// together, and each ends by asserting that the flagged boxes and the
/// listed ones are the same set. Nothing outside names an entry's fields or
/// sets the flag: `LayoutComponent::set_leaving` takes an `ExitOwner`, which
/// only this module makes. Outside, the list answers exit state (advance,
/// hold, owed time, the drop an end asks for) and the leaving roots; it is
/// never asked whether a box is leaving.
mod exits {
    use super::*;
    use std::collections::HashSet;

    /// Proof that the exit owner is setting a box's leaving flag: only this
    /// module makes one.
    pub(crate) struct ExitOwner(());

    /// One leaving box and its exit. The exit is a motion of the engine's
    /// own: it has no id, nothing ends it but the box's drop, and its end is
    /// never reported.
    pub(in super::super) struct Exit {
        element: CoreHandle,
        /// The box as its `Drop` named it, for the engine's own drop.
        name: ObjectRef,
        instance: RefCell<LinearAnimationInstance>,
        /// Reached its end: the box is dropped at the next batch point, or
        /// with the leaving box it is in. Until then the exit holds its
        /// last pose.
        ended: Cell<bool>,
        /// Frozen origin, last border-box size, parent content-box available
        /// space, and currently active axis sizing policy, captured before
        /// leaving parent layout (UNIV-7799, UNIV-8157, UNIV-8247). A delayed
        /// width/height axis holds its unkeyed sizing baseline until its first
        /// keyframe is reached, then switches to `Keyed` and dirties layout.
        layout_state: Cell<crate::mechanical_port::source::layout::layout_tree::LeavingLayoutState>,
        /// Parent content-box available height before any `Auto`-height
        /// unbounded override, restored if a delayed height axis activates as
        /// `Keyed`.
        captured_available_y: f32,
        /// Whether the exit definition keys width and/or height at all.
        keyed_size_axes: (bool, bool),
        /// Which size axes have already reached their first keyframe.
        active_size_axes: Cell<(bool, bool)>,
        /// Unique `(target, property_key)` pairs this exit owns, captured once
        /// at `Exits::start` so `Exits::owned` can maintain O(1) refcounts
        /// without per-frame scanning (UNIV-8247).
        owned_entries: Vec<(CoreHandle, u32)>,
    }

    impl Exit {
        /// The exit's share of an advance: one that has not ended advances
        /// by `elapsed_seconds`; then it applies its pose, so one that
        /// ended holds its last pose on every advance until its box is
        /// dropped. Answers whether it reached its end in this advance.
        pub(in super::super) fn advance_and_apply(&self, elapsed_seconds: f32) -> bool {
            let Ok(mut instance) = self.instance.try_borrow_mut() else {
                return false;
            };
            let mut reached_end = false;
            if !self.ended.get() {
                instance.advance(elapsed_seconds, None);
                if !instance.keep_going() {
                    self.ended.set(true);
                    reached_end = true;
                }
            }
            instance.apply_exit(1.0);
            let (w_keyed, h_keyed) = self.keyed_size_axes;
            let (w_active, h_active) = self.active_size_axes.get();
            if (w_keyed && !w_active) || (h_keyed && !h_active) {
                let (now_w, now_h) = Artboard::exit_active_size_axes(&self.element, &instance);
                let new_w = w_active || now_w;
                let new_h = h_active || now_h;
                if (new_w, new_h) != (w_active, h_active) {
                    self.active_size_axes.set((new_w, new_h));
                    let mut state = self.layout_state.get();
                    if new_w {
                        state.width_sizing =
                            crate::mechanical_port::source::layout::layout_tree::LeavingAxisSizing::Keyed;
                    }
                    if new_h {
                        state.height_sizing =
                            crate::mechanical_port::source::layout::layout_tree::LeavingAxisSizing::Keyed;
                        state.available.y = self.captured_available_y;
                    }
                    self.layout_state.set(state);
                    if self.drops_its_box() {
                        LayoutComponent::mark_layout_node_dirty_occurrence(&self.element, false);
                    }
                }
            }
            reached_end
        }

        /// Whether this exit's end drops its box: the box is the outermost
        /// leaving one (read from the flags above it). A box in a leaving
        /// box goes with that box.
        fn drops_its_box(&self) -> bool {
            component_parent(&self.element)
                .is_some_and(|parent| !LayoutComponent::is_within_leaving_in_artboard(&parent))
        }

        /// Whether this exit's box sits inside a sleeping row subtree.
        pub(in super::super) fn is_within_sleeping(&self) -> bool {
            LayoutComponent::is_within_sleeping_in_artboard(&self.element)
        }

        /// Whether this exit owes its instance time of its own: while it
        /// plays, and once it ended while its drop waits (the next advance
        /// drops it, or would retry a refused drop). One that ended in a leaving
        /// box only holds its pose: the exit above it owes the time until
        /// both go.
        pub(in super::super) fn owes_time(&self) -> bool {
            !self.ended.get() || self.drops_its_box()
        }

        /// The drop this exit's end asks for: once it ended, if its box is
        /// the outermost leaving one, as its `Drop` named it.
        pub(in super::super) fn drop_at_end(&self) -> Option<Command> {
            (self.ended.get() && self.drops_its_box()).then_some(Command::Drop {
                element: self.name,
                exit: None,
            })
        }
    }

    /// The exits of one instance, in the order their boxes started leaving.
    #[derive(Default)]
    pub(in super::super) struct Exits {
        list: Vec<Rc<Exit>>,
        /// Reference-counted `(target -> (property_key -> active_exit_count))`
        /// index maintained only on `start` and `dropped` for O(1) per-frame
        /// ownership lookups (UNIV-8055, UNIV-8247).
        owned: HashMap<CoreHandle, HashMap<u32, u32>>,
    }

    impl Exits {
        /// `element` starts leaving with its exit `instance`: its flag and
        /// its entry, together. `objects` is the instance's table, for the
        /// assertion. A batch is checked whole before any of it applies, so
        /// a refused batch reaches neither, and there is nothing to undo.
        pub(in super::super) fn start(
            &mut self,
            objects: &[Option<CoreHandle>],
            element: CoreHandle,
            name: ObjectRef,
            instance: RefCell<LinearAnimationInstance>,
            layout_state: crate::mechanical_port::source::layout::layout_tree::LeavingLayoutState,
            captured_available_y: f32,
            keyed_size_axes: (bool, bool),
            active_size_axes: (bool, bool),
        ) {
            element.with_mut(|object| {
                if let Some(layout) = object.as_layout_component_mut() {
                    layout.set_leaving(ExitOwner(()));
                }
            });
            let mut owned_entries = Vec::new();
            instance
                .borrow()
                .collect_all_keyed_properties(&mut owned_entries);
            for (target, key) in &owned_entries {
                *self
                    .owned
                    .entry(target.clone())
                    .or_default()
                    .entry(*key)
                    .or_insert(0) += 1;
            }
            self.list.push(Rc::new(Exit {
                element,
                name,
                instance,
                ended: Cell::new(false),
                layout_state: Cell::new(layout_state),
                captured_available_y,
                keyed_size_axes,
                active_size_axes: Cell::new(active_size_axes),
                owned_entries,
            }));
            debug_assert!(
                self.agrees(objects),
                "the flagged boxes and the exits disagree"
            );
        }

        /// After a batch's drops: an exit whose box was dropped, by the
        /// engine or outright, or with a box it was in, goes with it, as the
        /// flag went with the box. `objects` is the instance's table, for
        /// the assertion.
        pub(in super::super) fn dropped(&mut self, objects: &[Option<CoreHandle>]) {
            let mut idx = 0;
            while idx < self.list.len() {
                if self.list[idx].element.is_alive() {
                    idx += 1;
                    continue;
                }
                let removed = self.list.remove(idx);
                for (target, key) in &removed.owned_entries {
                    if let Some(props) = self.owned.get_mut(target) {
                        if let Some(count) = props.get_mut(key) {
                            *count -= 1;
                            if *count == 0 {
                                props.remove(key);
                            }
                        }
                        if props.is_empty() {
                            self.owned.remove(target);
                        }
                    }
                }
            }
            debug_assert!(
                self.agrees(objects),
                "the flagged boxes and the exits disagree"
            );
        }

        /// O(1) check of whether any active exit owns `(target, property_key)`.
        pub(in super::super) fn owns_property(
            &self,
            target: &CoreHandle,
            property_key: u32,
        ) -> bool {
            self.owned
                .get(target)
                .is_some_and(|props| props.contains_key(&property_key))
        }

        /// Whether the index is not empty: some box of the instance is
        /// leaving. A gate for readers that then read the flags.
        pub(in super::super) fn any(&self) -> bool {
            !self.list.is_empty()
        }

        /// The leaving roots: each box that is itself leaving, outermost or
        /// not, in the order they started. What is in one is found from
        /// them.
        pub(in super::super) fn roots(&self) -> Vec<CoreHandle> {
            self.list.iter().map(|exit| exit.element.clone()).collect()
        }

        /// The outermost leaving roots in `dirty`, in the order their boxes
        /// started leaving, with each box's frozen layout state (UNIV-7799).
        pub(in super::super) fn leaving_layout_roots(
            &self,
            dirty: &HashSet<CoreHandle>,
        ) -> Vec<(
            CoreHandle,
            crate::mechanical_port::source::layout::layout_tree::LeavingLayoutState,
        )> {
            self.list
                .iter()
                .filter(|exit| dirty.contains(&exit.element) && exit.drops_its_box())
                .map(|exit| (exit.element.clone(), exit.layout_state.get()))
                .collect()
        }

        /// The exits, in the order their boxes started leaving, to advance,
        /// count owed time from, or drop by, outside the instance's borrow.
        pub(in super::super) fn exits(&self) -> Vec<Rc<Exit>> {
            self.list.clone()
        }

        /// How the exits name their boxes, for a debug print.
        pub(in super::super) fn names(&self) -> Vec<ObjectRef> {
            self.list.iter().map(|exit| exit.name).collect()
        }

        /// Whether the live boxes of `objects` flagged leaving are exactly
        /// the listed boxes, each live and listed once. The instance's
        /// artboard, which never leaves, is passed over. Walks the table;
        /// for assertions.
        pub(in super::super) fn agrees(&self, objects: &[Option<CoreHandle>]) -> bool {
            let mut listed = HashSet::with_capacity(self.list.len());
            let listed_once = self
                .list
                .iter()
                .all(|exit| exit.element.is_alive() && listed.insert(exit.element.clone()));
            let flagged: HashSet<CoreHandle> = objects
                .iter()
                .flatten()
                .filter(|object| !object.is_type_of(ArtboardBase::TYPE_KEY))
                .filter(|object| LayoutComponent::is_leaving_box(object))
                .cloned()
                .collect();
            listed_once && flagged == listed && (!self.list.is_empty() || self.owned.is_empty())
        }
    }
}

pub(crate) use exits::ExitOwner;
use exits::{Exit, Exits};

/// A box a batch's `Drop` starts leaving, checked with the drops: the box,
/// as the command named it, and its exit's targets as the tree before the
/// batch resolves them, judged with the motion steps.
pub(in super::super) struct Leaves {
    pub(in super::super) element: CoreHandle,
    pub(in super::super) name: ObjectRef,
    pub(in super::super) targets: Vec<Option<Result<Target, BatchProblem>>>,
}

/// What commands keep for motions on one instance.
#[derive(Default)]
pub(super) struct Motions {
    /// Every definition part made by command, by id, for a later batch to
    /// play, and to refuse a `Set` on.
    definitions: HashMap<CommandId, CoreHandle>,
    /// For each `LinearAnimation` definition created with a `Part::Follow`,
    /// its `AnimationFollow` definition part handle.
    follow_definitions: HashMap<CoreHandle, CoreHandle>,
    /// The motions playing and every id played, kept together.
    roster: Roster,
    /// One-shot motions that reached their end, in that order, until the
    /// player takes them from the front.
    ended: VecDeque<CommandId>,
    /// Authored events fired by command-played motions (keyed `KeyFrameCallback`
    /// on `Event` and `StateMachineFireEvent`), drained by `PagePlayer`.
    events: VecDeque<EventReport>,
    /// The leaving boxes and their exits, kept together with the boxes'
    /// flags.
    exits: Exits,
}

impl std::fmt::Debug for Motions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Motions")
            .field("definitions", &self.definitions.len())
            .field("follow_definitions", &self.follow_definitions.len())
            .field(
                "playing",
                &self
                    .roster
                    .playing()
                    .iter()
                    .map(|motion| motion.id)
                    .collect::<Vec<_>>(),
            )
            .field(
                "follows",
                &self
                    .roster
                    .follows()
                    .iter()
                    .map(|follow| follow.id)
                    .collect::<Vec<_>>(),
            )
            .field("ended", &self.ended)
            .field("exits", &self.exits.names())
            .finish()
    }
}

impl Motions {
    /// Unbind any playing follow motion whose source is in `gone`.
    pub(super) fn unbind_follow_sources(&self, gone: &HashSet<CoreHandle>) {
        for follow in self.roster.follows() {
            let mut source = follow.source.borrow_mut();
            if source.as_ref().is_some_and(|handle| gone.contains(handle)) {
                *source = None;
            }
        }
    }

    /// Whether the index of leaving roots is not empty: some box is leaving.
    pub(super) fn has_exits(&self) -> bool {
        self.exits.any()
    }

    /// O(1) lookup of whether any active exit owns `(target, property_key)`.
    pub(super) fn exit_owns_property(&self, target: &CoreHandle, property_key: u32) -> bool {
        self.exits.owns_property(target, property_key)
    }

    /// The leaving roots, from the exit owner: each box that is itself
    /// leaving, outermost or not, until it is dropped.
    pub(super) fn leaving_roots(&self) -> Vec<CoreHandle> {
        self.exits.roots()
    }

    /// Outermost leaving roots in `dirty` with their frozen layout state
    /// (UNIV-7799).
    pub(super) fn leaving_layout_roots(
        &self,
        dirty: &HashSet<CoreHandle>,
    ) -> Vec<(
        CoreHandle,
        crate::mechanical_port::source::layout::layout_tree::LeavingLayoutState,
    )> {
        self.exits.leaving_layout_roots(dirty)
    }

    /// What a batch's check reads of what earlier batches left: the
    /// definitions and the roster. The leaving roots it reads from the tree
    /// (`CommandTree::leaving_roots`).
    fn snapshot(&self) -> Self {
        Self {
            definitions: self.definitions.clone(),
            follow_definitions: self.follow_definitions.clone(),
            roster: self.roster.clone(),
            ended: VecDeque::new(),
            events: VecDeque::new(),
            exits: Exits::default(),
        }
    }
}

/// The objects a motion's keyed objects name, by slot: the target context
/// a motion's application and keyed callbacks resolve through, in place of
/// the artboard's object table. A slot holds an object of the instance's
/// tree; one whose object was dropped reads as empty, and what keys it is
/// not applied. It is shared by the motion's instance and its copies, so a
/// slot written later is read at the next apply.
///
/// `pub` so it may appear in `StateInstanceBehavior::play_on`, a method of
/// a public trait; its module and re-export keep it inside the crate.
#[derive(Debug, Default)]
pub struct MotionTargets {
    root: Option<CoreHandle>,
    slots: RefCell<Vec<Option<CoreHandle>>>,
}

impl MotionTargets {
    pub(crate) fn new(root: CoreHandle, slots: Vec<Option<CoreHandle>>) -> Self {
        Self {
            root: Some(root),
            slots: RefCell::new(slots),
        }
    }

    fn skips_exit_owned(&self, object: &CoreHandle, property_key: u32) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        Artboard::exit_owns_property_handle(root, object, property_key)
    }

    /// The live object in `slot`, if any.
    pub(crate) fn resolve(&self, slot: u32) -> Option<CoreHandle> {
        self.slots
            .borrow()
            .get(slot as usize)
            .cloned()
            .flatten()
            .filter(CoreHandle::is_alive)
    }

    /// The number of slots, filled or not.
    fn len(&self) -> usize {
        self.slots.borrow().len()
    }

    /// Put `object` in `slot`, which the motion's shape has.
    fn bind(&self, slot: u32, object: CoreHandle) {
        self.slots.borrow_mut()[slot as usize] = Some(object);
    }

    /// Apply `animation` at `time` to these targets, on `artboard`.
    /// Our layer (UNIV-8055, UNIV-8247): when any box on `artboard` is leaving
    /// with an active exit, skip properties owned by active exits (matching
    /// `apply_follow`) so played motions and animators do not overwrite a
    /// delayed exit's live values during its delay window.
    pub(crate) fn apply(
        &self,
        artboard: &RuntimeArtboardInstanceHandle,
        animation: &LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
    ) {
        let root = artboard.core_handle();
        if Artboard::has_exits_handle(&root) {
            let skip = |object: &CoreHandle, key: u32| {
                Artboard::exit_owns_property_handle(&root, object, key)
            };
            self.apply_skipping(artboard, animation, time, mix, context, &skip);
            return;
        }
        let arena = root
            .retain_arena()
            .expect("live Artboard animation retains its object arena");
        let mut target = TargetContext {
            arena,
            root,
            targets: self,
        };
        animation.apply(&mut target, time, mix, context);
    }
    /// Apply `animation` at `time` to these targets, on `artboard`, skipping
    /// any `(target, property_key)` for which `skip_property` returns `true`.
    pub(crate) fn apply_skipping(
        &self,
        artboard: &RuntimeArtboardInstanceHandle,
        animation: &LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
        skip_property: &dyn Fn(&CoreHandle, u32) -> bool,
    ) {
        let root = artboard.core_handle();
        let arena = root
            .retain_arena()
            .expect("live Artboard animation retains its object arena");
        let mut target = TargetContext {
            arena,
            root,
            targets: self,
        };
        animation.apply_skipping(&mut target, time, mix, context, skip_property);
    }
    /// Apply `animation` at `time` to these targets for a command-mode exit,
    /// skipping any keyed property before its first reached keyframe.
    pub(crate) fn apply_exit(
        &self,
        artboard: &RuntimeArtboardInstanceHandle,
        animation: &LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
        reverse: bool,
    ) {
        let root = artboard.core_handle();
        let arena = root
            .retain_arena()
            .expect("live Artboard animation retains its object arena");
        let mut target = TargetContext {
            arena,
            root,
            targets: self,
        };
        animation.apply_exit(&mut target, time, mix, context, reverse);
    }
}

/// An animator's resets read the values they return to through its targets.
impl ResetArtboard for MotionTargets {
    fn resolves(&self, slot: u32) -> bool {
        self.resolve(slot).is_some()
    }

    fn double_value(&self, slot: u32, property_key: u32) -> f32 {
        self.resolve(slot)
            .and_then(|object| CoreRegistry::get_double_handle(&object, property_key as i32))
            .unwrap_or_default()
    }

    fn color_value(&self, slot: u32, property_key: u32) -> u32 {
        self.resolve(slot)
            .and_then(|object| CoreRegistry::get_color_handle(&object, property_key as i32))
            .unwrap_or_default() as u32
    }
}

/// An animator's resets write through its targets.
impl AnimationResetTarget for &MotionTargets {
    fn resolve(&self, slot: u32) -> Option<CoreHandle> {
        MotionTargets::resolve(self, slot)
    }

    fn resolves(&self, slot: u32) -> bool {
        MotionTargets::resolve(self, slot).is_some()
    }

    fn property_field_id(property_key: u32) -> u32 {
        CoreRegistry::property_field_id(property_key as i32) as u32
    }

    fn set_double(&mut self, slot: u32, property_key: u32, value: f32) -> bool {
        MotionTargets::resolve(self, slot).is_some_and(|object| {
            !self.skips_exit_owned(&object, property_key)
                && CoreRegistry::set_double_handle(&object, property_key as i32, value)
        })
    }

    fn set_color(&mut self, slot: u32, property_key: u32, value: u32) -> bool {
        MotionTargets::resolve(self, slot).is_some_and(|object| {
            !self.skips_exit_owned(&object, property_key)
                && CoreRegistry::set_color_handle(&object, property_key as i32, value as i32)
        })
    }

    fn skips_property(&self, slot: u32, property_key: u32) -> bool {
        MotionTargets::resolve(self, slot)
            .is_some_and(|object| self.skips_exit_owned(&object, property_key))
    }
}

/// A motion's application context: keyed objects resolve their object ids
/// as slots of the motion's targets; every other id (a key frame's
/// interpolator) is a table index of the instance, as at import.
struct TargetContext<'a> {
    arena: CoreArena,
    root: CoreHandle,
    targets: &'a MotionTargets,
}

impl CoreContext for TargetContext<'_> {
    fn core_arena(&self) -> &CoreArena {
        &self.arena
    }

    fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
        self.root
            .with_artboard(|artboard| artboard.resolve_handle(id))
            .flatten()
    }
}

impl KeyedObjectContext for TargetContext<'_> {
    fn resolves_object(&self, id: u32) -> bool {
        self.targets.resolve(id).is_some()
    }

    fn resolve_object(&mut self, id: u32) -> Option<CoreHandle> {
        self.targets.resolve(id)
    }

    fn object_supports_property(&self, id: u32, key: u32) -> bool {
        self.targets
            .resolve(id)
            .and_then(|object| {
                object.with(|object| CoreRegistry::object_supports_property(object, key))
            })
            .unwrap_or(false)
    }

    fn overrides_keyed_interpolation(&self, object: &CoreHandle, key: u32) -> bool {
        object
            .with_mut(|object| {
                object
                    .overrides_keyed_interpolation(key as i32)
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    /// An id key frame whose value names a slot of the instance's table
    /// whose object was dropped applies nothing, as a gone target does. A
    /// value past the table is written as a file's would be.
    fn skips_key_frame(&self, frame: &CoreHandle) -> bool {
        let Some(named) = frame.with_downcast::<KeyFrameId, _>(|frame| frame.base.value()) else {
            return false;
        };
        self.root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .objects
                    .get(named as usize)
                    .is_some_and(|slot| slot.as_ref().is_none_or(|object| !object.is_alive()))
            })
            .unwrap_or(false)
    }
}

impl LinearAnimationArtboard for TargetContext<'_> {
    fn apply_keyed_object(
        &mut self,
        object: CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(&object, self, time, mix, context);
    }

    fn apply_keyed_object_borrowed(
        &mut self,
        object: &CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(object, self, time, mix, context);
    }

    fn apply_keyed_object_cells(
        &mut self,
        _object: &CoreHandle,
        cells: &KeyedObjectCells,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
    ) {
        KeyedObject::apply_cells(cells, self, time, mix, context);
    }
}

// ---- Check ----

/// A definition part a batch makes, other than an interpolator.
struct NewPart {
    command: usize,
    id: CommandId,
    kind: u16,
    part: Part,
    /// Made and written at check time; inserted when the batch applies.
    object: Option<Box<dyn CoreObject>>,
    handle: Option<CoreHandle>,
    /// The part it belongs to, by position among the batch's parts.
    owner: Option<usize>,
}

/// The animation or machine a `Play` plays, or the animation a state or a
/// blend animation plays.
#[derive(Clone)]
enum Definition {
    New(usize),
    Existing(CoreHandle),
}

impl Definition {
    /// Made by this batch, so read after the batch's sets.
    fn is_new(&self) -> bool {
        matches!(self, Definition::New(_))
    }
}

/// A value an `Input` gives.
enum InputValue {
    Bool(bool),
    Number(f32),
}

enum Step {
    Play {
        motion: CommandId,
        definition: Definition,
        targets: Vec<Option<Target>>,
        shape: Shape,
        animator: bool,
    },
    PlayFollow {
        motion: CommandId,
        definition: Definition,
        follow_part: Definition,
        targets: Vec<Option<Target>>,
        source: Option<Target>,
    },
    BindSource {
        motion: CommandId,
        source: Option<Target>,
    },
    End(CommandId),
    /// A box starts leaving and plays its exit.
    Exit {
        element: CoreHandle,
        name: ObjectRef,
        definition: Definition,
        targets: Vec<Option<Target>>,
    },
    Bind {
        motion: CommandId,
        slot: u32,
        target: Target,
    },
    Input {
        motion: CommandId,
        index: u32,
        value: InputValue,
    },
    Fire {
        motion: CommandId,
        index: u32,
    },
    SleepMotion {
        motion: CommandId,
        asleep: bool,
    },
}

/// What a batch does to motions, checked: the definition parts it makes, in
/// batch order, and its `Play`s, `End`s, `Bind`s, `Input`s and `Fire`s.
#[derive(Default)]
pub(in super::super) struct MotionPlan {
    parts: Vec<NewPart>,
    by_id: HashMap<CommandId, usize>,
    /// The latest part made of each level (`owner_level`), by position
    /// among `parts`.
    latest: [Option<usize>; LEVELS],
    /// The animation each state or blend animation made in the batch plays
    /// (`ANIMATION_LINKS`), by its position among `parts`.
    links: HashMap<usize, Definition>,
    steps: Vec<Step>,
    /// What an earlier batch left, read when the batch is checked.
    before: Motions,
    /// The table slots the file loaded: an interpolator past them is one a
    /// batch made.
    loaded_len: usize,
}

impl MotionPlan {
    /// The plan for a batch on `root`, with what earlier batches left.
    pub(in super::super) fn new(root: &CoreHandle) -> Self {
        let (before, loaded_len) = root
            .with_downcast::<Artboard, _>(|artboard| match artboard.command_tree.as_ref() {
                Some(tree) => (tree.motions.snapshot(), tree.loaded_len),
                None => (Motions::default(), artboard.objects.len()),
            })
            .expect("a live artboard");
        Self {
            before,
            loaded_len,
            ..Self::default()
        }
    }

    /// Whether `object`, as a batch's command names it and resolves it
    /// (`target`, if it resolves), is a part of a motion's definition made
    /// by command, in an earlier batch or in this one: an animation, keyed
    /// object, keyed property or key frame, or an interpolator a batch made
    /// (one past the slots the file loaded). A definition is fixed once
    /// made and shared by every motion that plays it.
    ///
    /// The one predicate every writer in a batch asks before it writes an
    /// object, or under it, outside that object's own making: a `Set` on an
    /// object that existed before the batch (`DefinitionIsFixed`), each
    /// target of a `Play` and of an exit, which its motion writes at every
    /// advance (`DefinitionIsFixed`), and the parent of a `Create`
    /// (`ParentNotInTree`). A `Set` on an object the batch makes is its
    /// making, and asks nothing. A writer added later (a bind's or an
    /// animator's targets) asks it too. A file's own
    /// objects are never parts here: an interpolator the file loaded takes
    /// a `Set`, and a file's own animation keys what it keys.
    pub(in super::super) fn is_definition_part(
        &self,
        object: ObjectRef,
        target: Option<&Target>,
        creates: &[NewObject],
    ) -> bool {
        if let ObjectRef::Id(id) = object
            && (self.by_id.contains_key(&id) || self.before.definitions.contains_key(&id))
        {
            return true;
        }
        let placeless_part = |kind: u16| {
            matches!(
                definition_part(kind),
                Some(Part::Interpolator | Part::Event)
            )
        };
        match target {
            Some(Target::Existing(handle, slot)) => {
                *slot >= self.loaded_len && handle.core_type().is_some_and(placeless_part)
            }
            Some(Target::New(index)) => placeless_part(creates[*index].kind),
            None => false,
        }
    }

    /// Like [`Self::is_definition_part`], except command-created `Part::Event`s
    /// are valid targets for `Play` and `Bind` (keyed `KeyFrameCallback` on
    /// `Event.trigger`).
    fn is_fixed_motion_part(
        &self,
        object: ObjectRef,
        target: Option<&Target>,
        creates: &[NewObject],
    ) -> bool {
        if let ObjectRef::Id(id) = object
            && (self.by_id.contains_key(&id) || self.before.definitions.contains_key(&id))
        {
            return true;
        }
        let interpolator = |kind: u16| definition_part(kind) == Some(Part::Interpolator);
        match target {
            Some(Target::Existing(handle, slot)) => {
                *slot >= self.loaded_len && handle.core_type().is_some_and(interpolator)
            }
            Some(Target::New(index)) => interpolator(creates[*index].kind),
            None => false,
        }
    }

    /// Whether `id` names a part made earlier in this batch.
    pub(in super::super) fn is_new_part(&self, id: CommandId) -> bool {
        self.by_id.contains_key(&id)
    }

    /// The parts made, as `(command, id)`, for the receipt.
    pub(super) fn created(&self) -> impl Iterator<Item = (usize, CommandId)> + '_ {
        self.parts.iter().map(|part| (part.command, part.id))
    }

    /// Whether the batch starts a box leaving.
    pub(super) fn starts_exits(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, Step::Exit { .. }))
    }

    /// Whether the batch starts any motion (`Step::Play` or
    /// `Step::PlayFollow`): what `apply_motions` reports as played.
    pub(super) fn plays_motions(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, Step::Play { .. } | Step::PlayFollow { .. }))
    }

    pub(super) fn binds_targets(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, Step::Bind { .. }))
    }

    /// A `Create` with no parent of a part other than an interpolator. It
    /// belongs to the latest part of the level above made before it in the
    /// batch, as import's stack gives it.
    pub(in super::super) fn create(
        &mut self,
        command: usize,
        id: CommandId,
        kind: u16,
        part: Part,
        object: Box<dyn CoreObject>,
    ) -> Result<(), BatchProblem> {
        let owner = if part == Part::FireEvent {
            Some(
                self.latest[6]
                    .or(self.latest[5])
                    .ok_or(BatchProblem::NoOwner { kind })?,
            )
        } else {
            match owner_level(part) {
                Some(level) => Some(self.latest[level].ok_or(BatchProblem::NoOwner { kind })?),
                None => None,
            }
        };
        if part == Part::Follow
            && let Some(owner_index) = owner
            && self.owned_by(owner_index, Part::Follow).next().is_some()
        {
            return Err(BatchProblem::DuplicateFollow);
        }
        if let Some(owner) = owner
            && let Some((_, wanted)) = BLEND_OWNERS
                .iter()
                .find(|(blend, _)| *blend == kind_name(kind))
            && kind_name(self.parts[owner].kind) != *wanted
        {
            return Err(BatchProblem::OwnerOfWrongKind {
                kind,
                owner: self.parts[owner].kind,
            });
        }
        let index = self.parts.len();
        if part == Part::Follow {
            self.latest[1] = None;
            self.latest[2] = None;
        } else if let Some(level) = own_level(part) {
            // A part ends the parts below it in its own stack.
            let stack = if ANIMATION_LEVELS.contains(&level) {
                ANIMATION_LEVELS
            } else {
                MACHINE_LEVELS
            };
            self.latest[level] = Some(index);
            for below in level + 1..=*stack.end() {
                self.latest[below] = None;
            }
        }
        self.by_id.insert(id, index);
        self.parts.push(NewPart {
            command,
            id,
            kind,
            part,
            object: Some(object),
            handle: None,
            owner,
        });
        Ok(())
    }

    /// Whether `property` cannot be set on part `id` (made earlier in this
    /// batch): `parentId` on any component-extending part, and `animationId`
    /// or `sourceId` on a `Part::Follow` definition part.
    pub(in super::super) fn rejects_part_property(
        &self,
        id: CommandId,
        property: u16,
    ) -> Option<BatchProblem> {
        let part = &self.parts[self.by_id[&id]];
        if property == ComponentBase::PARENT_ID_PROPERTY_KEY {
            return Some(BatchProblem::ParentIdNotSettable);
        }
        if part.part == Part::Follow
            && matches!(
                property,
                crate::animation_follow::ANIMATION_ID_PROPERTY_KEY
                    | crate::animation_follow::SOURCE_ID_PROPERTY_KEY
            )
        {
            return Some(BatchProblem::FollowDefinitionPropertyNotSettable { property });
        }
        None
    }

    /// A `Set` on part `id`, made earlier in this batch. `named` is the
    /// table slot and kind of the object an id value names.
    pub(in super::super) fn set(
        &mut self,
        id: CommandId,
        property: u16,
        value: &CommandValue,
        named: Option<(u32, u16)>,
    ) -> Result<(), BatchProblem> {
        if let Some(problem) = self.rejects_part_property(id, property) {
            return Err(problem);
        }
        let part = &mut self.parts[self.by_id[&id]];
        let kind = part.kind;
        let object = part.object.as_deref_mut().expect("made at check");
        if !part_supports_property(object, property) {
            return Err(BatchProblem::PropertyNotOnKind { kind, property });
        }
        if let Some(problem) = value_problem(kind, property, value) {
            return Err(problem);
        }
        let slot = match named {
            Some((slot, named_kind)) => {
                if let Some(wanted) = id_kind(kind, property)
                    && !nuxie_schema::definition_by_type_key(named_kind)
                        .is_some_and(|definition| definition.is_a(wanted))
                {
                    return Err(BatchProblem::WrongKind {
                        property,
                        kind: named_kind,
                    });
                }
                slot
            }
            None => 0,
        };
        if !write_field(object, property, value, slot) {
            return Err(BatchProblem::ValueNotRead { property });
        }
        Ok(())
    }

    /// Whether a part made later in the batch could still belong to part
    /// `index`: it is the latest of its level, as `create` gives an owner.
    /// Once a part of its stack at its level or above is made, nothing
    /// made after can be its own.
    fn is_open(&self, index: usize) -> bool {
        own_level(self.parts[index].part).is_some_and(|level| self.latest[level] == Some(index))
    }

    /// Whether `input`, named by an `Input` or `Fire` to `motion`, could
    /// still become one of its machine's inputs after a refused command
    /// (`whole` false): the motion plays a machine this batch makes, still
    /// open (`is_open`), and a `Create` after the refused command could be
    /// given `input` (`IdMark::accepts`, the same judge `Create` asks), so
    /// it could make it there. Any id at or below `mark` (taken by a tree
    /// object, interpolator, definition part or motion, or dropped by an
    /// earlier batch) never becomes an input.
    fn input_may_come(
        &self,
        played_new: &HashMap<CommandId, usize>,
        motion: CommandId,
        input: CommandId,
        whole: bool,
        mark: IdMark,
    ) -> bool {
        !whole
            && played_new
                .get(&motion)
                .is_some_and(|&machine| mark.accepts(input) && self.is_open(machine))
    }

    /// Every keyed property the batch makes has a key frame: applying one
    /// with none would read a frame it does not have. Over a batch cut
    /// short (`whole` false), a keyed property still open (`is_open`) is
    /// not judged, as a frame made after the refused command would be its
    /// own; one closed has all the frames it will have.
    pub(in super::super) fn check_frames(&self, whole: bool) -> Option<BatchError> {
        // A key frame's keyed property is the owner `create` gave it, asked
        // through `owned_by` as every other check asks: a part of the
        // machine stack made between the two ends nothing in the
        // animation's. The first such keyed property in batch order.
        self.parts
            .iter()
            .enumerate()
            .filter(|(index, part)| {
                part.part == Part::KeyedProperty && (whole || !self.is_open(*index))
            })
            .find(|(index, _)| self.owned_by(*index, Part::KeyFrame).next().is_none())
            .map(|(_, part)| BatchError {
                command: part.command,
                problem: BatchProblem::NoKeyFrames,
            })
    }

    /// Every `Part::Follow` the batch makes has finite, unequal `rangeStart`
    /// and `rangeEnd`. Read after the batch's sets.
    pub(in super::super) fn check_follows(&self) -> Option<BatchError> {
        self.parts
            .iter()
            .filter(|part| part.part == Part::Follow)
            .find_map(|part| {
                let (start, end) = part
                    .object
                    .as_deref()
                    .and_then(|boxed| {
                        boxed
                            .as_registry_any()
                            .downcast_ref::<crate::animation_follow::AnimationFollow>()
                    })
                    .map(|follow| (follow.range_start(), follow.range_end()))?;
                (!start.is_finite() || !end.is_finite() || start == end).then_some(BatchError {
                    command: part.command,
                    problem: BatchProblem::FollowRangeEmpty,
                })
            })
    }

    /// Every animation the batch makes has time: none that the reader would
    /// hold (`LinearAnimationCells::hold`, the one judge, which playback
    /// asks too) is made. A rate of 0 is refused as out of range, a loop or
    /// ping-pong over no time as `BatchProblem::LoopHasNoLength`. Read after
    /// the batch's sets, as an animation's timing is several properties.
    pub(in super::super) fn check_timing(&self) -> Option<BatchError> {
        self.parts
            .iter()
            .filter(|part| part.part == Part::Animation)
            .find_map(|part| {
                let hold = part
                    .object
                    .as_deref()
                    .and_then(|boxed| boxed.as_registry_any().downcast_ref::<LinearAnimation>())
                    .and_then(|animation| animation.base.cells().hold())?;
                Some(BatchError {
                    command: part.command,
                    problem: match hold {
                        Hold::NoRate => BatchProblem::ValueOutOfRange {
                            property: LinearAnimationBase::FPS_PROPERTY_KEY,
                        },
                        Hold::NoRange => BatchProblem::LoopHasNoLength,
                    },
                })
            })
    }

    /// Whether `property` of part `id`, made earlier in this batch, names
    /// the animation it plays (`ANIMATION_LINKS`).
    pub(in super::super) fn links_an_animation(&self, id: CommandId, property: u16) -> bool {
        let kind = self.parts[self.by_id[&id]].kind;
        let (Some(definition), Some(named)) = (
            nuxie_schema::definition_by_type_key(kind),
            schema_property(kind, property),
        ) else {
            return false;
        };
        ANIMATION_LINKS
            .iter()
            .any(|(owner, read)| definition.is_a(owner) && *read == named.name)
    }

    /// A `Set` of the animation part `id` plays: a LinearAnimation made by
    /// command before it, named by its id.
    pub(in super::super) fn link_animation(
        &mut self,
        id: CommandId,
        property: u16,
        value: &CommandValue,
    ) -> Result<(), BatchProblem> {
        let CommandValue::Id(reference) = value else {
            return Err(BatchProblem::ValueDoesNotFit { property });
        };
        let animation = match reference {
            ObjectRef::Id(animation) => match self.by_id.get(animation) {
                Some(&index) => {
                    (self.parts[index].part == Part::Animation).then_some(Definition::New(index))
                }
                None => self
                    .before
                    .definitions
                    .get(animation)
                    .filter(|handle| handle.is_type_of(LinearAnimationBase::TYPE_KEY))
                    .map(|handle| Definition::Existing(handle.clone())),
            },
            ObjectRef::Loaded(_) => None,
        };
        let Some(animation) = animation else {
            return Err(BatchProblem::NotAMotionDefinition(*reference));
        };
        self.links.insert(self.by_id[&id], animation);
        Ok(())
    }

    /// A whole-number property of part `index`, as made at check.
    fn uint(&mut self, index: usize, property: u16) -> u32 {
        let object = self.parts[index]
            .object
            .as_deref_mut()
            .expect("made at check");
        CoreRegistry::get_uint(object, property.into())
    }

    /// Every machine the batch makes is one its instance can run: it has no
    /// more layers than its instance counts (`layer_past_bound`), each layer
    /// has an entry state, each transition leads to a state of its layer and
    /// keeps the rules of a hold, and each input read is one of the
    /// machine's, of the kind read. A file that breaks one is refused at
    /// import; so is a batch. Read after the batch's sets. Over a batch cut
    /// short (`whole` false), the layer bound and a closed layer's entry
    /// state are judged (`is_open`): a later command only adds layers, and
    /// a state made later is the open layer's; an input id, a transition's
    /// state and a hold's flags can each be set later.
    pub(in super::super) fn check_machines(&mut self, whole: bool) -> Option<BatchError> {
        let mut first: Option<BatchError> = None;
        let mut note = |index: usize, problem: BatchProblem, parts: &[NewPart]| {
            let command = parts[index].command;
            if first.as_ref().is_none_or(|first| command < first.command) {
                first = Some(BatchError { command, problem });
            }
        };
        let machines: Vec<usize> = (0..self.parts.len())
            .filter(|index| self.parts[*index].part == Part::Machine)
            .collect();
        for machine in machines {
            let inputs: Vec<u16> = self
                .owned_by(machine, Part::Input)
                .map(|input| self.parts[input].kind)
                .collect();
            let input_problem = |input: u32, wanted: &str| match inputs.get(input as usize) {
                None => Some(BatchProblem::NoSuchInput { input }),
                Some(kind) if kind_name(*kind) != wanted => {
                    Some(BatchProblem::InputOfWrongKind { input })
                }
                Some(_) => None,
            };
            let layers: Vec<usize> = self.owned_by(machine, Part::Layer).collect();
            if let Some(over) = layer_past_bound(&layers) {
                note(over, BatchProblem::TooManyLayers, &self.parts);
            }
            for layer in layers {
                let states: Vec<usize> = self.owned_by(layer, Part::State).collect();
                if (whole || !self.is_open(layer))
                    && !states
                        .iter()
                        .any(|state| self.parts[*state].kind == EntryStateBase::TYPE_KEY)
                {
                    note(layer, BatchProblem::NoEntryState, &self.parts);
                }
                // What follows reads ids and flags a later set could
                // change: an input id, a transition's state, a hold.
                if !whole {
                    continue;
                }
                for (state_index, &state) in states.iter().enumerate() {
                    let mut readers = vec![state];
                    readers.extend(self.owned_by(state, Part::BlendAnimation));
                    let transitions: Vec<usize> = self.owned_by(state, Part::Transition).collect();
                    for &transition in &transitions {
                        readers.extend(self.owned_by(transition, Part::Condition));
                    }
                    for reader in readers {
                        let kind = self.parts[reader].kind;
                        let Some((_, wanted)) = INPUT_READERS
                            .iter()
                            .find(|(name, _)| *name == kind_name(kind))
                        else {
                            continue;
                        };
                        let input = if kind == BlendState1DInputBase::TYPE_KEY {
                            let input =
                                self.uint(reader, BlendState1DInputBase::INPUT_ID_PROPERTY_KEY);
                            // A one-dimensional blend with no input blends at 0.
                            if input == u32::MAX {
                                continue;
                            }
                            input
                        } else if kind == BlendAnimationDirectBase::TYPE_KEY {
                            // Only a direct blend whose source is an input reads one.
                            if self
                                .uint(reader, BlendAnimationDirectBase::BLEND_SOURCE_PROPERTY_KEY)
                                != DirectBlendSource::InputId as u32
                            {
                                continue;
                            }
                            self.uint(reader, BlendAnimationDirectBase::INPUT_ID_PROPERTY_KEY)
                        } else {
                            self.uint(reader, TransitionInputConditionBase::INPUT_ID_PROPERTY_KEY)
                        };
                        if let Some(problem) = input_problem(input, wanted) {
                            note(reader, problem, &self.parts);
                        }
                    }
                    for transition in transitions {
                        let state_to =
                            self.uint(transition, StateTransitionBase::STATE_TO_ID_PROPERTY_KEY);
                        if state_to as usize >= states.len() {
                            note(
                                transition,
                                BatchProblem::StateOutOfRange { state: state_to },
                                &self.parts,
                            );
                            continue;
                        }
                        let conditions = self.owned_by(transition, Part::Condition).count();
                        let hold = self.parts[transition]
                            .object
                            .as_deref()
                            .and_then(|object| object.as_state_transition())
                            .filter(|transition| transition.is_hold())
                            .map(|transition| transition.enable_exit_time());
                        if let Some(enables_exit_time) = hold
                            && let Some(rule) = state_hold_rule(
                                state_index,
                                self.parts[state].kind,
                                state_to as usize,
                                enables_exit_time,
                                conditions,
                            )
                        {
                            note(transition, BatchProblem::InvalidHold { rule }, &self.parts);
                        }
                    }
                }
            }
        }
        first
    }

    /// Whether `definition` is a StateMachine, which plays as an animator.
    fn is_machine(&self, definition: &Definition) -> bool {
        match definition {
            Definition::New(index) => self.parts[*index].part == Part::Machine,
            Definition::Existing(handle) => handle.is_type_of(StateMachineBase::TYPE_KEY),
        }
    }

    /// What `definition` keys on each slot: an animation's keyed objects, or
    /// those of every animation a machine's states and blend animations play.
    fn shape(&self, definition: &Definition) -> Shape {
        match definition {
            Definition::New(machine) if self.parts[*machine].part == Part::Machine => {
                let mut shape = Shape::new();
                for layer in self.owned_by(*machine, Part::Layer) {
                    for state in self.owned_by(layer, Part::State) {
                        let players = std::iter::once(state)
                            .chain(self.owned_by(state, Part::BlendAnimation));
                        for player in players {
                            if let Some(animation) = self.links.get(&player) {
                                shape.extend(self.animation_shape(animation));
                            }
                        }
                    }
                }
                shape
            }
            Definition::Existing(machine) if machine.is_type_of(StateMachineBase::TYPE_KEY) => {
                existing_machine_shape(machine)
            }
            animation => self.animation_shape(animation),
        }
    }

    /// The inputs of machine `definition`, each with its kind.
    fn inputs(&self, definition: &Definition) -> Vec<(PartRef, u16)> {
        match definition {
            Definition::New(machine) => self
                .owned_by(*machine, Part::Input)
                .map(|input| (PartRef::New(input), self.parts[input].kind))
                .collect(),
            Definition::Existing(machine) => existing_inputs(machine),
        }
    }

    /// The definition part `id` names: made earlier in this batch, or by an
    /// earlier one.
    fn part_ref(&self, id: CommandId) -> Option<PartRef> {
        match self.by_id.get(&id) {
            Some(&index) => Some(PartRef::New(index)),
            None => self
                .before
                .definitions
                .get(&id)
                .cloned()
                .map(PartRef::Existing),
        }
    }

    /// Each keyed object of animation `definition` with the keys of its
    /// properties: the slot it names and what its target must have.
    fn animation_shape(&self, definition: &Definition) -> Shape {
        match definition {
            Definition::New(animation) => self
                .owned_by(*animation, Part::KeyedObject)
                .map(|object| {
                    let slot = self.parts[object]
                        .object
                        .as_deref()
                        .and_then(|boxed| {
                            boxed
                                .as_registry_any()
                                .downcast_ref::<KeyedObject>()
                                .map(|keyed| keyed.base.object_id())
                        })
                        .expect("a keyed object");
                    let keys = self
                        .owned_by(object, Part::KeyedProperty)
                        .map(|property| {
                            self.parts[property]
                                .object
                                .as_deref()
                                .and_then(|boxed| {
                                    boxed
                                        .as_registry_any()
                                        .downcast_ref::<KeyedProperty>()
                                        .map(|keyed| keyed.base.property_key())
                                })
                                .expect("a keyed property")
                        })
                        .collect();
                    (slot, keys)
                })
                .collect(),
            Definition::Existing(animation) => existing_shape(animation),
        }
    }

    /// The parts of `part` kind that belong to part `owner`, in batch order:
    /// a walk of the parts after it, up to the next of its level or above
    /// (`level`), not of the whole batch.
    fn owned_by(&self, owner: usize, part: Part) -> impl Iterator<Item = usize> + '_ {
        let ceiling = level(self.parts[owner].part);
        self.parts
            .iter()
            .enumerate()
            .skip(owner + 1)
            .take_while(move |(_, candidate)| {
                level(candidate.part).is_none_or(|(stack, candidate)| {
                    ceiling.is_none_or(|(owner_stack, ceiling)| {
                        stack != owner_stack || candidate > ceiling
                    })
                })
            })
            .filter(move |(_, candidate)| candidate.part == part && candidate.owner == Some(owner))
            .map(|(index, _)| index)
    }

    /// The animation `definition` names for a command at `position`, or,
    /// when `machines`, the animation or state machine: one made earlier in
    /// this batch or by an earlier one. A `Play` plays either; an exit plays
    /// an animation, as a machine has no end.
    fn definition(
        &self,
        definition: &ObjectRef,
        position: usize,
        machines: bool,
    ) -> Option<Definition> {
        match definition {
            ObjectRef::Id(id) => match self.by_id.get(id) {
                Some(&index) => ((self.parts[index].part == Part::Animation
                    || (machines && self.parts[index].part == Part::Machine))
                    && self.parts[index].command < position)
                    .then_some(Definition::New(index)),
                None => self
                    .before
                    .definitions
                    .get(id)
                    .filter(|handle| {
                        handle.is_type_of(LinearAnimationBase::TYPE_KEY)
                            || (machines && handle.is_type_of(StateMachineBase::TYPE_KEY))
                    })
                    .map(|handle| Definition::Existing(handle.clone())),
            },
            ObjectRef::Loaded(_) => None,
        }
    }

    /// The `AnimationFollow` part owned by `definition`, if any.
    fn follow_of(&self, definition: &Definition) -> Option<Definition> {
        match definition {
            Definition::New(index) => self
                .owned_by(*index, Part::Follow)
                .next()
                .map(Definition::New),
            Definition::Existing(animation) => self
                .before
                .follow_definitions
                .get(animation)
                .cloned()
                .map(Definition::Existing),
        }
    }

    /// Whether animation `definition` plays to an end: it is one shot.
    fn is_one_shot(&self, definition: &Definition) -> bool {
        let value = match definition {
            Definition::New(index) => self.parts[*index].object.as_deref().and_then(|boxed| {
                boxed
                    .as_registry_any()
                    .downcast_ref::<LinearAnimation>()
                    .map(|animation| animation.base.loop_value())
            }),
            Definition::Existing(animation) => animation
                .with_downcast::<LinearAnimation, _>(|animation| animation.base.loop_value()),
        };
        value == Some(Loop::OneShot.value())
    }

    /// Each slot `shape` keys is given in `targets`, and its target has every
    /// property keyed on it. A slot left empty is refused (`SlotEmpty`)
    /// unless `bindable`: a `Play`'s motion has an id, and a later `Bind`
    /// fills the slot; an exit has none.
    fn check_targets(
        shape: &Shape,
        targets: &[Option<Target>],
        creates: &[NewObject],
        bindable: bool,
    ) -> Result<(), BatchProblem> {
        for (slot, keys) in shape {
            let slot = *slot;
            let Some(slot_target) = targets.get(slot as usize) else {
                return Err(BatchProblem::SlotOutOfRange { slot });
            };
            let Some(slot_target) = slot_target else {
                if bindable {
                    continue;
                }
                return Err(BatchProblem::SlotEmpty { slot });
            };
            if let Some(property) = lacked_key(slot_target, keys, creates) {
                return Err(BatchProblem::TargetLacksProperty { slot, property });
            }
        }
        Ok(())
    }

    /// Check that a follow source reference resolves to a live `ScrollConstraint`
    /// that is not a definition part.
    fn resolve_follow_source(
        &self,
        source_ref: ObjectRef,
        position: usize,
        target: &dyn Fn(ObjectRef, usize) -> Result<Target, BatchProblem>,
        creates: &[NewObject],
    ) -> Result<Target, BatchProblem> {
        let found = target(source_ref, position);
        if self.is_definition_part(source_ref, found.as_ref().ok(), creates) {
            return Err(BatchProblem::DefinitionIsFixed(source_ref));
        }
        let resolved = found?;
        let kind = match &resolved {
            Target::Existing(handle, _) => handle.core_type().unwrap_or_default(),
            Target::New(index) => creates[*index].kind,
        };
        if !crate::animation_follow::is_follow_source_kind(kind) {
            return Err(BatchProblem::NotAFollowSource {
                source: source_ref,
                kind,
            });
        }
        Ok(resolved)
    }

    /// Check each `Play`, `PlayFollow`, `BindSource`, `End`, exit, `Bind`,
    /// `Input` and `Fire` of `commands`, the commands before the first one
    /// refused, in batch order. A `Play` or `PlayFollow`'s id was given before
    /// this, from the instance's one mark (`IdMark`), so it is above every
    /// id given before it, motions' and objects' alike. `target` resolves a
    /// tree object a command at a position names. `exits` holds the boxes
    /// the batch's drops start leaving, by command, with their targets,
    /// checked with the drops; a drop refused there is not here. What a step
    /// reads of a definition the batch makes is read after the batch's sets.
    /// Over a batch cut short (`whole` false), what a set or create after the
    /// refused command could change is not judged: a target's keys, whether an
    /// exit loops, and an input a later create could still make
    /// (`input_may_come`, judged against `mark` as of the cut). What is
    /// decided by the commands read is: whether the motion is an animator,
    /// whether an id is one of its inputs or can no longer be one, the input's
    /// kind, and the value.
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn check_steps(
        &mut self,
        root: &CoreHandle,
        commands: &[Command],
        target: &dyn Fn(ObjectRef, usize) -> Result<Target, BatchProblem>,
        creates: &[NewObject],
        exits: &HashMap<usize, Leaves>,
        sleeps: &mut Vec<PlannedSleep>,
        whole: bool,
        mark: IdMark,
    ) -> Result<(), BatchError> {
        let mut forecast = self.before.roster.forecast();
        let is_css_mode = root
            .with_downcast::<Artboard, _>(|artboard| artboard.base.base.is_css_mode())
            .unwrap_or(false);
        // What a `Bind`, `Input` or `Fire` checks a playing motion against,
        // by id: the motions playing before the batch, then its `Play`s.
        let mut facts: HashMap<CommandId, Playable> = self
            .before
            .roster
            .playing()
            .iter()
            .map(|motion| (motion.id, motion.facts()))
            .collect();
        // The motions a `Play` of this batch plays from a definition this
        // batch makes, with that definition's part: what a set after a
        // refused command could change of one is not judged unless `whole`.
        let mut played_new: HashMap<CommandId, usize> = HashMap::new();
        // The motion a `Bind`, `Input` or `Fire` names, playing.
        let live = |motion: CommandId,
                    forecast: &roster::Forecast<'_>,
                    facts: &HashMap<CommandId, Playable>|
         -> Result<Playable, BatchProblem> {
            if forecast.is_playing(motion)
                && let Some(playable) = facts.get(&motion)
            {
                Ok(playable.clone())
            } else if forecast.was_played(motion) {
                Err(BatchProblem::NotPlaying(motion))
            } else {
                Err(BatchProblem::NoSuchMotion(motion))
            }
        };
        // An animator's input `input` names, by its index, with its kind.
        let input_at = |this: &Self,
                        motion: CommandId,
                        facts: &Playable,
                        input: CommandId|
         -> Result<(u32, u16), BatchProblem> {
            let Some(inputs) = &facts.inputs else {
                return Err(BatchProblem::NotAnAnimator(motion));
            };
            let named = this.part_ref(input);
            inputs
                .iter()
                .position(|(each, _)| Some(each) == named.as_ref())
                .map(|index| (index as u32, inputs[index].1))
                .ok_or(BatchProblem::NotAnInput(input))
        };
        for (position, command) in commands.iter().enumerate() {
            let refuse = |problem| BatchError {
                command: position,
                problem,
            };
            match command {
                Command::Play {
                    motion,
                    definition,
                    targets,
                } => {
                    if root.runtime_artboard_instance().is_none() {
                        return Err(refuse(BatchProblem::NotAnInstance));
                    }
                    let Some(found) = self.definition(definition, position, true) else {
                        return Err(refuse(BatchProblem::NotAMotionDefinition(*definition)));
                    };
                    if self.follow_of(&found).is_some() {
                        return Err(refuse(BatchProblem::FollowDefinitionRequiresPlayFollow));
                    }
                    let resolved = targets
                        .iter()
                        .map(|named| {
                            named
                                .map(|named| {
                                    let found = target(named, position);
                                    if self.is_fixed_motion_part(
                                        named,
                                        found.as_ref().ok(),
                                        creates,
                                    ) {
                                        return Err(BatchProblem::DefinitionIsFixed(named));
                                    }
                                    found
                                })
                                .transpose()
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(refuse)?;
                    // An empty slot is filled by a later `Bind`.
                    let shape = self.shape(&found);
                    if whole || !found.is_new() {
                        Self::check_targets(&shape, &resolved, creates, true).map_err(refuse)?;
                    }
                    if let Definition::New(index) = &found {
                        played_new.insert(*motion, *index);
                    }
                    let animator = self.is_machine(&found);
                    forecast.play(*motion);
                    facts.insert(
                        *motion,
                        Playable {
                            slots: resolved.len(),
                            shape: shape.clone(),
                            inputs: animator.then(|| self.inputs(&found)),
                        },
                    );
                    self.steps.push(Step::Play {
                        motion: *motion,
                        definition: found,
                        targets: resolved,
                        shape,
                        animator,
                    });
                }
                Command::PlayFollow {
                    motion,
                    definition,
                    targets,
                    source,
                } => {
                    if root.runtime_artboard_instance().is_none() {
                        return Err(refuse(BatchProblem::NotAnInstance));
                    }
                    if !is_css_mode {
                        return Err(refuse(BatchProblem::NotCssMode));
                    }
                    let Some(found) = self.definition(definition, position, false) else {
                        return Err(refuse(BatchProblem::NotAMotionDefinition(*definition)));
                    };
                    let Some(follow_part) = self.follow_of(&found) else {
                        return Err(refuse(BatchProblem::DefinitionHasNoFollow));
                    };
                    let resolved = targets
                        .iter()
                        .map(|named| {
                            named
                                .map(|named| {
                                    let found = target(named, position);
                                    if self.is_definition_part(named, found.as_ref().ok(), creates)
                                    {
                                        return Err(BatchProblem::DefinitionIsFixed(named));
                                    }
                                    found
                                })
                                .transpose()
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(refuse)?;
                    if whole || !found.is_new() {
                        Self::check_targets(&self.shape(&found), &resolved, creates, false)
                            .map_err(refuse)?;
                    }
                    let resolved_source = source
                        .map(|source_ref| {
                            self.resolve_follow_source(source_ref, position, target, creates)
                        })
                        .transpose()
                        .map_err(refuse)?;
                    forecast.play_follow(*motion);
                    self.steps.push(Step::PlayFollow {
                        motion: *motion,
                        definition: found,
                        follow_part,
                        targets: resolved,
                        source: resolved_source,
                    });
                }
                Command::BindSource { motion, source } => {
                    if root.runtime_artboard_instance().is_none() {
                        return Err(refuse(BatchProblem::NotAnInstance));
                    }
                    if !is_css_mode {
                        return Err(refuse(BatchProblem::NotCssMode));
                    }
                    if !forecast.is_playing_follow(*motion) {
                        return Err(refuse(BatchProblem::NotAFollowMotion(*motion)));
                    }
                    let resolved_source = source
                        .map(|source_ref| {
                            self.resolve_follow_source(source_ref, position, target, creates)
                        })
                        .transpose()
                        .map_err(refuse)?;
                    self.steps.push(Step::BindSource {
                        motion: *motion,
                        source: resolved_source,
                    });
                }
                Command::End { motion } => {
                    let Some(ends) = forecast.end(*motion) else {
                        return Err(refuse(BatchProblem::NoSuchMotion(*motion)));
                    };
                    // A motion that has ended already is left as it is.
                    if ends {
                        self.steps.push(Step::End(*motion));
                    }
                }
                Command::Drop {
                    exit: Some((definition, named)),
                    ..
                } => {
                    let Some(leaves) = exits.get(&position) else {
                        continue;
                    };
                    // Each target asks what a `Play`'s does: a definition
                    // part is fixed, whatever else it is.
                    let targets = named
                        .iter()
                        .zip(&leaves.targets)
                        .map(|(named, resolved)| match (named, resolved) {
                            (Some(named), Some(resolved)) => {
                                if self.is_definition_part(*named, resolved.as_ref().ok(), creates)
                                {
                                    return Err(BatchProblem::DefinitionIsFixed(*named));
                                }
                                resolved.clone().map(Some)
                            }
                            _ => Ok(None),
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(refuse)?;
                    if root.runtime_artboard_instance().is_none() {
                        return Err(refuse(BatchProblem::NotAnInstance));
                    }
                    let Some(found) = self.definition(definition, position, false) else {
                        return Err(refuse(BatchProblem::NotAMotionDefinition(*definition)));
                    };
                    if self.follow_of(&found).is_some() {
                        return Err(refuse(BatchProblem::FollowDefinitionRequiresPlayFollow));
                    }
                    // A looping exit is refused rather than held at an end:
                    // it has none, and the same definition would mean one
                    // thing played and another as an exit.
                    if whole || !found.is_new() {
                        if !self.is_one_shot(&found) {
                            return Err(refuse(BatchProblem::ExitLoops));
                        }
                        Self::check_targets(&self.shape(&found), &targets, creates, false)
                            .map_err(refuse)?;
                    }
                    self.steps.push(Step::Exit {
                        element: leaves.element.clone(),
                        name: leaves.name,
                        definition: found,
                        targets,
                    });
                }
                Command::Bind {
                    motion,
                    slot,
                    object,
                } => {
                    let playable = live(*motion, &forecast, &facts).map_err(refuse)?;
                    if *slot as usize >= playable.slots {
                        return Err(refuse(BatchProblem::SlotOutOfRange { slot: *slot }));
                    }
                    // A bound target asks what a `Play`'s does: a definition
                    // part is fixed, and a leaving object is named by nothing
                    // (`target` refuses it as `Leaving`, as a `Set`'s).
                    let found = target(*object, position);
                    if self.is_fixed_motion_part(*object, found.as_ref().ok(), creates) {
                        return Err(refuse(BatchProblem::DefinitionIsFixed(*object)));
                    }
                    let bound = found.map_err(refuse)?;
                    let judged = whole || !played_new.contains_key(motion);
                    let keyed = playable
                        .shape
                        .iter()
                        .filter(|(each, _)| judged && each == slot);
                    for (_, keys) in keyed {
                        if let Some(property) = lacked_key(&bound, keys, creates) {
                            return Err(refuse(BatchProblem::TargetLacksProperty {
                                slot: *slot,
                                property,
                            }));
                        }
                    }
                    self.steps.push(Step::Bind {
                        motion: *motion,
                        slot: *slot,
                        target: bound,
                    });
                }
                Command::Input {
                    motion,
                    input,
                    value,
                } => {
                    let playable = live(*motion, &forecast, &facts).map_err(refuse)?;
                    let undecided = self.input_may_come(&played_new, *motion, *input, whole, mark);
                    let (index, kind) = match input_at(self, *motion, &playable, *input) {
                        Err(BatchProblem::NotAnInput(_)) if undecided => continue,
                        found => found.map_err(refuse)?,
                    };
                    let value = match (kind, value) {
                        (StateMachineBoolBase::TYPE_KEY, CommandValue::Bool(value)) => {
                            InputValue::Bool(*value)
                        }
                        (StateMachineNumberBase::TYPE_KEY, CommandValue::Number(value)) => {
                            if !value.is_finite() {
                                return Err(refuse(BatchProblem::InputNotFinite(*input)));
                            }
                            InputValue::Number(*value)
                        }
                        _ => return Err(refuse(BatchProblem::WrongInputKind(*input))),
                    };
                    self.steps.push(Step::Input {
                        motion: *motion,
                        index,
                        value,
                    });
                }
                Command::Fire { motion, input } => {
                    let playable = live(*motion, &forecast, &facts).map_err(refuse)?;
                    let undecided = self.input_may_come(&played_new, *motion, *input, whole, mark);
                    let (index, kind) = match input_at(self, *motion, &playable, *input) {
                        Err(BatchProblem::NotAnInput(_)) if undecided => continue,
                        found => found.map_err(refuse)?,
                    };
                    if kind != StateMachineTriggerBase::TYPE_KEY {
                        return Err(refuse(BatchProblem::WrongInputKind(*input)));
                    }
                    self.steps.push(Step::Fire {
                        motion: *motion,
                        index,
                    });
                }
                Command::Sleep { ids, asleep } => {
                    for &reference in ids {
                        if let ObjectRef::Id(id) = reference
                            && forecast.was_played(id)
                        {
                            if forecast.is_playing(id) || forecast.is_playing_follow(id) {
                                self.steps.push(Step::SleepMotion {
                                    motion: id,
                                    asleep: *asleep,
                                });
                            }
                            continue;
                        }
                        let found = target(reference, position);
                        if self.is_definition_part(reference, found.as_ref().ok(), creates) {
                            return Err(refuse(BatchProblem::SleepNotLayoutBox(reference)));
                        }
                        let resolved = found.map_err(refuse)?;
                        match &resolved {
                            Target::Existing(handle, _) => {
                                if handle == root {
                                    return Err(refuse(BatchProblem::SleepRoot));
                                }
                                if !handle.is_type_of(LayoutComponentBase::TYPE_KEY) {
                                    return Err(refuse(BatchProblem::SleepNotLayoutBox(reference)));
                                }
                            }
                            Target::New(index) => {
                                if !is_layout_kind(creates[*index].kind) {
                                    return Err(refuse(BatchProblem::SleepNotLayoutBox(reference)));
                                }
                            }
                        }
                        sleeps.push(PlannedSleep {
                            target: resolved,
                            asleep: *asleep,
                        });
                    }
                }
                Command::Create { .. }
                | Command::Set { .. }
                | Command::Drop { .. }
                | Command::Move { .. }
                | Command::BeginFlights { .. }
                | Command::EndFlights => {}
            }
        }
        Ok(())
    }
}

/// The most layers a command-built state machine has, matching
/// `StateMachineImporter::resolve` (`u16::MAX` because `StateMachineInstance`
/// counts layers in 16 bits) without touching the file importer.
pub(in super::super) const MAX_LAYERS: usize = u16::MAX as usize;

/// Whether a command-built state machine with `count` layers fits `MAX_LAYERS`.
fn layer_count_fits(count: usize) -> bool {
    count <= MAX_LAYERS
}

/// The first of a machine's `layers` (parts, in batch order) past the bound
/// (`MAX_LAYERS`), if the machine has more: the layer a batch is refused at
/// (`TooManyLayers`).
pub(in super::super) fn layer_past_bound(layers: &[usize]) -> Option<usize> {
    (!layer_count_fits(layers.len())).then(|| layers[MAX_LAYERS])
}

/// The first of `keys` that `target` lacks, if it lacks one.
fn lacked_key(target: &Target, keys: &[u32], creates: &[NewObject]) -> Option<u32> {
    keys.iter().copied().find(|property| {
        let supported = match target {
            Target::Existing(handle, _) => handle
                .with(|object| CoreRegistry::object_supports_property(object, *property))
                .unwrap_or(false),
            Target::New(index) => CoreRegistry::object_supports_property(
                creates[*index].object.as_deref().expect("made at check"),
                *property,
            ),
        };
        !supported
    })
}

/// The object `target` names, once the batch's creates are inserted.
fn target_handle(target: &Target, creates: &[NewObject]) -> CoreHandle {
    match target {
        Target::Existing(object, _) => object.clone(),
        Target::New(index) => creates[*index].handle.clone().expect("inserted"),
    }
}

/// The definition `definition` names, once the batch's parts are inserted.
fn linked(definition: &Definition, handle: &dyn Fn(usize) -> CoreHandle) -> CoreHandle {
    match definition {
        Definition::New(index) => handle(*index),
        Definition::Existing(definition) => definition.clone(),
    }
}

/// `MotionPlan::shape` of a machine an earlier batch made.
fn existing_machine_shape(machine: &CoreHandle) -> Shape {
    let layers = machine
        .with_downcast::<StateMachine, _>(|machine| {
            (0..machine.layer_count())
                .filter_map(|index| machine.layer(index))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut shape = Shape::new();
    for layer in layers {
        let states = layer
            .with_downcast::<crate::mechanical_port::source::animation::state_machine_layer::StateMachineLayer, _>(
                |layer| layer.states().to_vec(),
            )
            .unwrap_or_default();
        for state in states {
            if let Some(animation) = state
                .with_downcast::<AnimationState, _>(AnimationState::animation)
                .flatten()
            {
                shape.extend(existing_shape(&animation));
            }
            let blends = state
                .with(|state| state.blend_state_animations())
                .flatten()
                .unwrap_or_default();
            for blend in blends {
                let animation = blend
                    .with_downcast::<BlendAnimation1D, _>(BlendAnimationDefinition::animation)
                    .or_else(|| {
                        blend.with_downcast::<BlendAnimationDirect, _>(
                            BlendAnimationDefinition::animation,
                        )
                    })
                    .flatten();
                if let Some(animation) = animation {
                    shape.extend(existing_shape(&animation));
                }
            }
        }
    }
    shape
}

/// `MotionPlan::shape` of an animation an earlier batch made.
fn existing_shape(animation: &CoreHandle) -> Vec<(u32, Vec<u32>)> {
    let objects = animation
        .with_downcast::<LinearAnimation, _>(|animation| animation.keyed_objects().to_vec())
        .unwrap_or_default();
    objects
        .iter()
        .filter_map(|object| {
            object.with_downcast::<KeyedObject, _>(|keyed| {
                let keys = keyed
                    .keyed_properties()
                    .iter()
                    .filter_map(|property| {
                        property.with_downcast::<KeyedProperty, _>(|property| {
                            property.base.property_key()
                        })
                    })
                    .collect();
                (keyed.base.object_id(), keys)
            })
        })
        .collect()
}

// ---- Apply ----

impl Artboard {
    /// The motion step of a batch, after its sets and before its rebuild:
    /// insert the definition parts it made and finish them as import does,
    /// then start and stop its motions, start its exits and run its binds
    /// and inputs, in batch order. Starting one writes on each target what
    /// keying it marks, as a `Bind` does on the object it binds; the
    /// definition is not touched. An exit's box starts leaving through the
    /// exit owner (`Exits::start`), then leaves its parent's layout
    /// (`Artboard::leave_parent_layout`). Answers the motions played, the
    /// motions ended, whether a slot was bound, and whether a follow source
    /// was rebound.
    pub(super) fn apply_motions(
        root: &CoreHandle,
        plan: &mut MotionPlan,
        creates: &[NewObject],
    ) -> (Vec<CommandId>, Vec<CommandId>, bool, bool) {
        if plan.parts.is_empty() && plan.steps.is_empty() {
            return (Vec::new(), Vec::new(), false, false);
        }
        let arena = root
            .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
            .expect("a live artboard");
        for part in &mut plan.parts {
            let object = part.object.take().expect("made at check");
            part.handle = Some(arena.insert_boxed(object));
        }
        let handle = |index: usize| plan.parts[index].handle.clone().expect("inserted");
        let mut new_follow_defs = Vec::new();
        // Import's steps, in import's order.
        for (index, part) in plan.parts.iter().enumerate() {
            let this = handle(index);
            match part.part {
                Part::Animation => {
                    this.with_downcast_mut::<LinearAnimation, _>(reset_keyed_callbacks);
                }
                Part::KeyedObject => {
                    let cells = this
                        .with_downcast::<KeyedObject, _>(|object| Rc::clone(object.base.cells()))
                        .expect("a keyed object");
                    handle(part.owner.expect("checked")).with_downcast_mut::<LinearAnimation, _>(
                        |animation| {
                            animation.add_keyed_object_with_cells(this.clone(), Some(cells))
                        },
                    );
                }
                Part::KeyedProperty => {
                    let (cells, key) = this
                        .with_downcast::<KeyedProperty, _>(|property| {
                            (
                                Rc::clone(property.base.cells()),
                                property.base.property_key(),
                            )
                        })
                        .expect("a keyed property");
                    let object = part.owner.expect("checked");
                    handle(object).with_downcast_mut::<KeyedObject, _>(|object| {
                        object.add_keyed_property_with_cells(this.clone(), cells)
                    });
                    let animation = plan.parts[object].owner.expect("checked");
                    handle(animation).with_downcast_mut::<LinearAnimation, _>(|animation| {
                        note_keyed_property(animation, key)
                    });
                }
                Part::KeyFrame => {
                    let property = part.owner.expect("checked");
                    let object = plan.parts[property].owner.expect("checked");
                    let animation = plan.parts[object].owner.expect("checked");
                    let rate = handle(animation)
                        .with_downcast::<LinearAnimation, _>(|animation| {
                            animation.base.cells().rate()
                        })
                        .expect("an animation");
                    let property = handle(property);
                    this.with_mut(|frame| {
                        if let Some(frame) = frame.as_key_frame_mut() {
                            add_key_frame_to(rate, &property, this.clone(), frame);
                        }
                    });
                }
                Part::Follow => {
                    let animation = handle(part.owner.expect("checked"));
                    new_follow_defs.push((animation, this));
                }
                Part::Interpolator | Part::Event | Part::Machine => {}
                Part::Input => {
                    StateMachineImporter::new(handle(part.owner.expect("checked")))
                        .add_input(Some(this));
                }
                Part::Layer => {
                    StateMachineImporter::new(handle(part.owner.expect("checked"))).add_layer(this);
                }
                Part::State => {
                    StateMachineLayerImporter::new(
                        handle(part.owner.expect("checked")),
                        root.clone(),
                    )
                    .add_state(this.clone());
                    if let Some(animation) = plan.links.get(&index) {
                        let animation = linked(animation, &handle);
                        let assigned = this
                            .with_mut(|state| state.animation_state_set_animation_handle(animation))
                            .unwrap_or(false);
                        debug_assert!(assigned, "a linked state is an animation state");
                    }
                }
                Part::Transition => {
                    LayerStateImporter::new(handle(part.owner.expect("checked")))
                        .add_transition(this);
                }
                Part::Condition => {
                    StateTransitionImporter::new(handle(part.owner.expect("checked")))
                        .add_condition(this);
                }
                Part::BlendAnimation => {
                    let added = LayerStateImporter::new(handle(part.owner.expect("checked")))
                        .add_blend_animation(this.clone());
                    debug_assert!(added, "a checked blend animation's owner is a blend state");
                    if let Some(animation) = plan.links.get(&index) {
                        let animation = linked(animation, &handle);
                        this.with_downcast_mut::<BlendAnimation1D, _>(|blend| {
                            blend.base.base.set_animation(animation.clone())
                        })
                        .or_else(|| {
                            this.with_downcast_mut::<BlendAnimationDirect, _>(|blend| {
                                blend.base.base.set_animation(animation)
                            })
                        });
                    }
                }
                Part::FireEvent => {
                    StateMachineLayerComponentImporter::new(handle(part.owner.expect("checked")))
                        .add_fire_event(this);
                }
            }
        }
        // A machine's states, then its layers, resolve what they name by
        // index, as at import: a blend transition's exit animation, then a
        // transition's state and a layer's holds. Its animations are linked
        // above; a state's `animationId` is never written by command, so the
        // layer resolves no animation of the instance's file.
        for (index, part) in plan.parts.iter().enumerate() {
            if part.part == Part::State {
                let status = LayerStateImporter::new(handle(index)).resolve();
                debug_assert_eq!(status, StatusCode::Ok, "a checked state resolves");
            }
        }
        for (index, part) in plan.parts.iter().enumerate() {
            if part.part == Part::Layer {
                let status = StateMachineLayerImporter::new(handle(index), root.clone()).resolve();
                debug_assert_eq!(status, StatusCode::Ok, "a checked layer resolves");
            }
        }
        // Then attach, as the source artboard does for its animations, but
        // never a keyed object's own attach: it would resolve its slot as a
        // table index, and prune and mark on what that names.
        let mut context = RuntimeArtboardObjectContext {
            arena,
            root: root.clone(),
            instance: None,
        };
        for (index, part) in plan.parts.iter().enumerate() {
            if part.part == Part::KeyedProperty {
                let status = handle(index)
                    .with_downcast_mut::<KeyedProperty, _>(|property| {
                        property.on_added_dirty(&mut context)
                    })
                    .unwrap_or(StatusCode::MissingObject);
                debug_assert_eq!(status, StatusCode::Ok, "a checked key frame attaches");
            }
        }
        for (index, part) in plan.parts.iter().enumerate() {
            if part.part == Part::Animation {
                let status = handle(index)
                    .with_downcast_mut::<LinearAnimation, _>(|animation| {
                        animation.on_added_clean(&mut context)
                    })
                    .unwrap_or(StatusCode::MissingObject);
                debug_assert_eq!(status, StatusCode::Ok, "a checked animation attaches");
            }
        }
        for (index, part) in plan.parts.iter().enumerate() {
            if part.part == Part::Machine {
                let status = handle(index)
                    .with_downcast_mut::<StateMachine, _>(|machine| {
                        match machine.on_added_dirty(&mut context) {
                            StatusCode::Ok => machine.on_added_clean(&mut context),
                            status => status,
                        }
                    })
                    .unwrap_or(StatusCode::MissingObject);
                debug_assert_eq!(status, StatusCode::Ok, "a checked machine attaches");
            }
        }

        let instance = (!plan.steps.is_empty())
            .then(|| root.runtime_artboard_instance())
            .flatten();
        let before = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .command_tree
                    .as_ref()
                    .map(|tree| tree.motions.roster.playing().to_vec())
            })
            .flatten()
            .unwrap_or_default();
        let (mut played, mut ended, mut bound) = (Vec::new(), Vec::new(), false);
        let mut started: Vec<Rc<Motion>> = Vec::new();
        let mut started_follows = Vec::new();
        let mut rebinds = Vec::new();
        let mut sleep_motions: HashMap<CommandId, bool> = HashMap::new();
        let mut leaving = Vec::new();
        // The objects a motion or an exit plays on, by slot, after the marks
        // its keys (`shape`) write on each.
        let place = |shape: &Shape, targets: &[Option<Target>]| {
            let slots: Vec<Option<CoreHandle>> = targets
                .iter()
                .map(|target| target.as_ref().map(|target| target_handle(target, creates)))
                .collect();
            for (slot, keys) in shape {
                if let Some(Some(target)) = slots.get(*slot as usize) {
                    for key in keys {
                        mark_keyed_target(target, *key);
                    }
                }
            }
            Rc::new(MotionTargets::new(root.clone(), slots))
        };
        for step in &plan.steps {
            // The motion a step names: started by this batch, or playing.
            let find = |started: &[Rc<Motion>], motion: CommandId| {
                started
                    .iter()
                    .chain(before.iter())
                    .find(|playing| playing.id == motion)
                    .cloned()
                    .expect("checked")
            };
            match step {
                Step::Play {
                    motion,
                    definition,
                    targets,
                    shape,
                    animator,
                } => {
                    let definition = linked(definition, &handle);
                    let instance = instance.as_ref().expect("checked");
                    let targets = place(shape, targets);
                    let playing = if *animator {
                        Playing::Animator(StateMachineInstance::new_animator(
                            definition,
                            instance.downgrade(),
                            &targets,
                        ))
                    } else {
                        let mut animation =
                            LinearAnimationInstance::new(definition, instance.downgrade(), 1.0);
                        animation.set_targets(Rc::clone(&targets));
                        Playing::Linear(RefCell::new(animation))
                    };
                    started.push(Rc::new(Motion {
                        id: *motion,
                        targets,
                        shape: shape.clone(),
                        playing,
                        asleep: Cell::new(false),
                        settled: Cell::new(false),
                    }));
                    played.push(*motion);
                }
                Step::PlayFollow {
                    motion,
                    definition,
                    follow_part,
                    targets,
                    source,
                } => {
                    let definition = linked(definition, &handle);
                    let targets = place(&existing_shape(&definition), targets);
                    let instance = instance.as_ref().expect("checked");
                    let mut animation =
                        LinearAnimationInstance::new(definition, instance.downgrade(), 1.0);
                    animation.set_targets(targets);
                    let follow = linked(follow_part, &handle);
                    let source_handle =
                        source.as_ref().map(|target| target_handle(target, creates));
                    started_follows.push(Rc::new(FollowMotion {
                        id: *motion,
                        follow,
                        source: RefCell::new(source_handle),
                        instance: RefCell::new(animation),
                        asleep: Cell::new(false),
                    }));
                    played.push(*motion);
                }
                Step::BindSource { motion, source } => {
                    rebinds.push((
                        *motion,
                        source.as_ref().map(|target| target_handle(target, creates)),
                    ));
                }
                Step::End(motion) => ended.push(*motion),
                Step::Exit {
                    element,
                    name,
                    definition,
                    targets,
                } => {
                    let definition = linked(definition, &handle);
                    let targets = place(&existing_shape(&definition), targets);
                    let instance = instance.as_ref().expect("checked");
                    let mut animation =
                        LinearAnimationInstance::new(definition, instance.downgrade(), 1.0);
                    animation.set_targets(targets);
                    leaving.push((element.clone(), *name, RefCell::new(animation)));
                }
                Step::Bind {
                    motion,
                    slot,
                    target,
                } => {
                    let motion = find(&started, *motion);
                    let object = target_handle(target, creates);
                    for (_, keys) in motion.shape.iter().filter(|(each, _)| each == slot) {
                        for key in keys {
                            mark_keyed_target(&object, *key);
                        }
                    }
                    motion.targets.bind(*slot, object);
                    motion.settled.set(false);
                    if let Playing::Animator(machine) = &motion.playing {
                        machine.targets_changed(&motion.targets, *slot);
                    }
                    bound = true;
                }
                Step::Input {
                    motion,
                    index,
                    value,
                } => {
                    let found = find(&started, *motion);
                    found.settled.set(false);
                    if let Playing::Animator(machine) = &found.playing {
                        let set = match value {
                            InputValue::Bool(value) => machine.set_bool_at(*index, *value),
                            InputValue::Number(value) => machine.set_number_at(*index, *value),
                        };
                        debug_assert!(set.is_some(), "a checked input is of its kind");
                    }
                }
                Step::Fire { motion, index } => {
                    let found = find(&started, *motion);
                    found.settled.set(false);
                    if let Playing::Animator(machine) = &found.playing {
                        let fired = machine.fire_at(*index);
                        debug_assert!(fired.is_some(), "a checked input is a trigger");
                    }
                }
                Step::SleepMotion { motion, asleep } => {
                    sleep_motions.insert(*motion, *asleep);
                }
            }
        }

        let mut source_rebound = !rebinds.is_empty();
        let table_len = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.len())
            .expect("a live artboard");
        // Capture each leaving box's frozen origin, last size, parent content
        // box, and active keyed size axes before borrowing `root` mutably (its
        // parent may be `root` itself) and before `leave_parent_layout`
        // detaches it. Delayed width/height axes start on their unkeyed
        // baseline and switch to `Keyed` when their first keyframe is reached
        // (UNIV-8247).
        let leaving_snapshots: Vec<_> = leaving
            .iter()
            .map(|(element, _, animation)| {
                let anim = animation.borrow();
                let keyed_axes = Self::exit_keyed_size_axes(element, &anim);
                let active_axes = Self::exit_active_size_axes(element, &anim);
                let state =
                    LayoutComponent::leaving_layout_snapshot(element, active_axes.0, active_axes.1);
                let captured_available_y = if keyed_axes.1 && !active_axes.1 {
                    LayoutComponent::leaving_layout_snapshot(element, keyed_axes.0, keyed_axes.1)
                        .available
                        .y
                } else {
                    state.available.y
                };
                (state, captured_available_y, keyed_axes, active_axes)
            })
            .collect();
        let left: Vec<(CoreHandle, bool)> = leaving
            .iter()
            .zip(leaving_snapshots.iter())
            .map(|((element, _, _), (state, _, _, _))| (element.clone(), state.keys_root_size()))
            .collect();
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            let tree = artboard.command_tree.get_or_insert_with(|| {
                Box::new(CommandTree {
                    loaded_len: table_len,
                    ..CommandTree::default()
                })
            });
            for (index, part) in plan.parts.iter().enumerate() {
                tree.motions.definitions.insert(part.id, handle(index));
            }
            for (animation, follow) in new_follow_defs {
                tree.motions.follow_definitions.insert(animation, follow);
            }
            for (
                (element, name, instance),
                (layout_state, captured_available_y, keyed_axes, active_axes),
            ) in leaving.into_iter().zip(leaving_snapshots)
            {
                if LayoutComponent::is_sleeping_box(&element) {
                    tree.set_sleeping_root(element.clone(), false, &artboard.objects);
                }
                tree.motions.exits.start(
                    &artboard.objects,
                    element,
                    name,
                    instance,
                    layout_state,
                    captured_available_y,
                    keyed_axes,
                    active_axes,
                );
            }
            tree.motions.roster.change(Change::Batch {
                started,
                started_follows,
                rebinds,
                sleep_motions,
                woke_follow: &mut source_rebound,
                ended: &ended,
            });
        });
        for (element, keys_root_size) in &left {
            Self::leave_parent_layout(element);
            // If the exit keys this leaving root's own width or height, mark
            // it dirty now so frame 0 solves at the keyed value even when the
            // first keyframe equals the already-stored authored size (for
            // example a flex-grown box authored 100 and drawn 200 whose exit
            // starts at 100).
            if *keys_root_size {
                let outer_leaving = element
                    .with(|object| object.component_parent_handle())
                    .flatten()
                    .is_some_and(|parent| !LayoutComponent::is_within_leaving_in_artboard(&parent));
                if outer_leaving {
                    LayoutComponent::mark_layout_node_dirty_occurrence(element, false);
                }
            }
        }
        Self::note_owed_time(root);
        (played, ended, bound, source_rebound)
    }

    /// Shared axis classifier over `collect(target, out)` for width and height
    /// properties on `element` and its `LayoutCssStyle` child.
    fn exit_size_axes_with(
        element: &CoreHandle,
        mut collect: impl FnMut(&CoreHandle, &mut Vec<u32>),
    ) -> (bool, bool) {
        use crate::css_layout::{keys, record};
        use crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase;

        let mut keyed = Vec::new();
        collect(element, &mut keyed);
        let mut width_keyed = keyed.contains(&u32::from(LayoutComponentBase::WIDTH_PROPERTY_KEY));
        let mut height_keyed = keyed.contains(&u32::from(LayoutComponentBase::HEIGHT_PROPERTY_KEY));

        let css = element
            .with(|object| {
                object
                    .as_container_component()
                    .and_then(|container| record::find_in(container.children()))
            })
            .flatten();
        if let Some(css) = css {
            keyed.clear();
            collect(&css, &mut keyed);
            let w0 = u32::from(keys::WIDTH_KIND);
            let h0 = u32::from(keys::HEIGHT_KIND);
            width_keyed |= keyed.iter().any(|&key| (w0..w0 + 3).contains(&key));
            height_keyed |= keyed.iter().any(|&key| (h0..h0 + 3).contains(&key));
        }
        (width_keyed, height_keyed)
    }

    /// Our layer (UNIV-8157): whether `animation` keys the leaving root's own
    /// width or height axis (either directly on `LayoutComponent` or on its
    /// `LayoutCssStyle` child).
    fn exit_keyed_size_axes(
        element: &CoreHandle,
        animation: &LinearAnimationInstance,
    ) -> (bool, bool) {
        Self::exit_size_axes_with(element, |target, out| {
            animation.collect_keyed_properties_for(target, out);
        })
    }

    /// Our layer (UNIV-8247): whether `animation` has reached its first
    /// keyframe for the leaving root's own width or height axis at its current
    /// time.
    fn exit_active_size_axes(
        element: &CoreHandle,
        animation: &LinearAnimationInstance,
    ) -> (bool, bool) {
        Self::exit_size_axes_with(element, |target, out| {
            animation.collect_active_exit_properties_for(target, out);
        })
    }

    /// Our layer (UNIV-8055, UNIV-8247): O(1) lookup of whether any active exit
    /// on `root` owns `(target, property_key)`.
    pub(crate) fn exit_owns_property_handle(
        root: &CoreHandle,
        target: &CoreHandle,
        property_key: u32,
    ) -> bool {
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .command_tree
                .as_ref()
                .is_some_and(|tree| tree.exit_owns_property(target, property_key))
        })
        .unwrap_or(false)
    }

    /// Whether any box on `root` is currently leaving with an exit.
    pub(crate) fn has_exits_handle(root: &CoreHandle) -> bool {
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .command_tree
                .as_ref()
                .is_some_and(|tree| tree.has_exits())
        })
        .unwrap_or(false)
    }

    /// Our layer (UNIV-7604): seek and apply every playing command-route follow
    /// motion on `root`, called from `Artboard::advance_follows_handle` after
    /// advancing components and before the update pass.
    pub(crate) fn advance_command_follows_handle(root: &CoreHandle) {
        let follows = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.command_tree.as_ref().and_then(|tree| {
                    let follows = tree.motions.roster.follows();
                    (!follows.is_empty()).then(|| follows.to_vec())
                })
            })
            .flatten();
        let Some(follows) = follows else {
            return;
        };
        for follow in &follows {
            if follow.asleep.get() {
                continue;
            }
            let source = follow.source.borrow().clone();
            if let Ok(mut instance) = follow.instance.try_borrow_mut() {
                crate::animation_follow::seek_and_apply_follow(
                    &mut instance,
                    &follow.follow,
                    source.as_ref(),
                );
            }
        }
    }

    /// The motions' share of the artboard's one advance: each playing
    /// motion advances by `elapsed_seconds` (reporting its keyed callbacks)
    /// and applies, before the components advance. A one-shot motion that
    /// reaches its end applies that last pose, stops, and is queued for the
    /// player to report. Then each exit that has not ended advances and
    /// applies the same way, after the motions, reporting nothing; one that
    /// reaches its end applies that pose and is marked for the drop
    /// (`drop_ended_exits`), and one that ended holds that pose. Runs
    /// whatever the flags, so every route that advances the artboard
    /// advances its motions once.
    ///
    /// An animator advances as a host's state machine does each frame: by
    /// the time elapsed on a new frame, or on any advance that carries time,
    /// then taking the state changes that settles into. The advances of no
    /// time a frame repeats after its first leave it where it is. It never
    /// ends by itself. Answers whether a motion moved or an animator wants
    /// another frame.
    pub(crate) fn advance_motions_handle(
        root: &CoreHandle,
        elapsed_seconds: f32,
        flags: AdvanceFlags,
    ) -> bool {
        let (playing, exits) = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.command_tree.as_ref().map(|tree| {
                    (
                        tree.motions.roster.playing().to_vec(),
                        tree.motions.exits.exits(),
                    )
                })
            })
            .flatten()
            .unwrap_or_default();
        if playing.is_empty() && exits.is_empty() {
            return false;
        }
        let new_frame = flags.contains(AdvanceFlags::NEW_FRAME);
        // One pass: each motion advances, and the walk sorts it as it goes,
        // into those still playing (in the order they were played) and
        // those that ended (in the order they ended). An animator never
        // ends by itself.
        let mut still = Vec::with_capacity(playing.len());
        let mut ended = Vec::new();
        let mut fired_events: Vec<EventReport> = Vec::new();
        let mut keep_going = false;
        let mut any_awake_linear = false;
        let mut settled_changed = false;
        for motion in &playing {
            if motion.asleep.get() {
                still.push(motion.clone());
                continue;
            }
            match &motion.playing {
                Playing::Linear(instance) => {
                    any_awake_linear = true;
                    let Ok(mut instance) = instance.try_borrow_mut() else {
                        still.push(motion.clone());
                        continue;
                    };
                    let mut reporter = LinearMotionCallbackReporter {
                        targets: &motion.targets,
                        events: &mut fired_events,
                    };
                    instance.advance(elapsed_seconds, Some(&mut reporter));
                    instance.apply(1.0);
                    if instance.keep_going() {
                        still.push(motion.clone());
                    } else {
                        ended.push(motion.id);
                    }
                }
                Playing::Animator(machine) => {
                    if new_frame || elapsed_seconds != 0.0 {
                        let active =
                            machine.advance_animator(elapsed_seconds, new_frame, &motion.targets);
                        // Our layer (UNIV-8289): distinguish genuine idleness
                        // (such as an `EntryState` with no outgoing transitions
                        // or a finished one-shot) from `advance(0.0)` returning
                        // `false` via `keep_going_with_multiplier(0.0)` while a
                        // state still has remaining motion.
                        let still_active = active
                            || (elapsed_seconds == 0.0 && machine.animator_has_remaining_motion());
                        let next_settled = !still_active;
                        if motion.settled.replace(next_settled) != next_settled {
                            settled_changed = true;
                        }
                        keep_going |= active;
                        fired_events.extend(machine.take_animator_reported_events());
                    }
                    still.push(motion.clone());
                }
            }
        }
        let any_ended = !ended.is_empty();
        if any_ended || !fired_events.is_empty() {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_mut() {
                    if any_ended {
                        tree.motions.roster.change(Change::Advanced {
                            walked: &playing,
                            still,
                            ended: &ended,
                        });
                        tree.motions.ended.extend(ended);
                    }
                    if !fired_events.is_empty() {
                        tree.motions.events.extend(fired_events);
                    }
                }
            });
        }
        if any_ended || settled_changed {
            Self::note_owed_time(root);
        }
        // Our layer (UNIV-7710): the one place the order between played
        // motions and exits is decided. Exits apply after the played
        // motions, in the order their boxes started leaving, for the whole
        // leaving life: an exit holds its last pose until its box is
        // dropped. One that ended is not advanced, but applies that pose on
        // every advance, so an ordinary motion on the same property never
        // shows through: a box retained in a leaving box after its own exit
        // ended, or one whose drop at its end is refused
        // (`Exit::advance_and_apply`).
        let mut exit_ended = false;
        let mut any_awake_exit = false;
        for exit in &exits {
            if exit.is_within_sleeping() {
                continue;
            }
            any_awake_exit = true;
            exit_ended |= exit.advance_and_apply(elapsed_seconds);
        }
        if exit_ended {
            Self::note_owed_time(root);
        }
        ((any_awake_linear || any_awake_exit) && elapsed_seconds != 0.0) || keep_going
    }

    /// Whether a motion plays on the instance `root`, or a box of it is
    /// leaving (UNIV-7710: its exit plays, or has ended and drops at the
    /// next advance): a page with no clock of its own (a static page) takes
    /// the step's elapsed time while one does, and every page stays
    /// unsettled. Read from the instance's own state
    /// (`RuntimeArtboardDirtyHandle::owes_time`).
    pub(crate) fn has_playing_motions(root: &CoreHandle) -> bool {
        root.with_downcast::<Artboard, _>(|artboard| artboard.dirty_state.owes_time())
            .unwrap_or(false)
    }

    /// Whether `root` or any advancing hosted nested artboard or live
    /// component-list row beneath it owes time for a command motion or leaving
    /// exit. Zero allocation when no hosted artboards or lists are present.
    pub(crate) fn has_any_playing_motions(root: &CoreHandle) -> bool {
        Self::any_advancing_artboard(root, &|artboard| artboard.dirty_state.owes_time())
    }

    /// Our layer (UNIV-7710, stage 8): after the motions, exits or sleeps of
    /// `root` change, whether it owes time of its own, told to its dirty
    /// state. The one writer of that state; the mutations of the motions,
    /// exits and sleeps each end here.
    pub(super) fn note_owed_time(root: &CoreHandle) {
        let Some((playing, exits, state)) = root.with_downcast::<Artboard, _>(|artboard| {
            let (playing, exits) = artboard
                .command_tree
                .as_ref()
                .map(|tree| {
                    (
                        tree.motions
                            .roster
                            .playing()
                            .iter()
                            .any(|motion| !motion.asleep.get() && !motion.settled.get()),
                        tree.motions.exits.exits(),
                    )
                })
                .unwrap_or_default();
            (playing, exits, artboard.dirty_state.clone())
        }) else {
            return;
        };
        let owes = playing
            || exits
                .iter()
                .any(|exit| exit.owes_time() && !exit.is_within_sleeping());
        state.set_owes_time(owes);
        if owes {
            root.with_downcast::<Artboard, _>(Artboard::wake_if_quiet_row);
        }
    }

    /// An exit that ended drops its box: at the instance's next batch
    /// point, which with no driver is here, right after the advance
    /// (`Artboard::advance_internal_handle`). The drops go through
    /// `apply_exit_ends`, the one batch that may name a leaving box, with
    /// every other rule of a producer's batch, so one rebuild
    /// serves them all, and its receipt reaches the indexes that prune by
    /// one; nothing is reported. Only the outermost leaving box drops: one
    /// leaving inside another goes with it. A state machine bound since the
    /// exit began no longer refuses that batch but follows it (stage 2,
    /// UNIV-7709), and its references were read when the exit began; a
    /// refused batch would leave its boxes leaving, and the next advance
    /// would try again. Answers whether anything was dropped.
    pub(crate) fn drop_ended_exits(root: &CoreHandle) -> bool {
        let exits: Vec<Rc<Exit>> = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .command_tree
                    .as_ref()
                    .map(|tree| tree.motions.exits.exits())
            })
            .flatten()
            .unwrap_or_default();
        let drops: Vec<Command> = exits.iter().filter_map(|exit| exit.drop_at_end()).collect();
        !drops.is_empty() && Self::apply_exit_ends(root, &drops).is_ok()
    }

    /// After a batch's drops: an exit whose box was dropped, by the engine
    /// or outright, or with a box it was in, goes with it (`Exits::dropped`).
    pub(super) fn forget_dropped_exits(root: &CoreHandle) {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            if let Some(tree) = artboard.command_tree.as_mut() {
                tree.motions.exits.dropped(&artboard.objects);
            }
        });
        Self::note_owed_time(root);
    }

    /// How many one-shot motions on the instance `root` reached their end
    /// and wait to be taken.
    pub(crate) fn ended_motion_count(root: &CoreHandle) -> usize {
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .command_tree
                .as_ref()
                .map_or(0, |tree| tree.motions.ended.len())
        })
        .unwrap_or(0)
    }

    /// Whether `root` or any live hosted nested artboard or non-sleeping
    /// component-list row beneath it has ended command motions waiting to be
    /// reported. Zero allocation when no hosted artboards or lists are present.
    pub(crate) fn has_ended_motions_in_tree(root: &CoreHandle) -> bool {
        Self::any_live_artboard(root, &|artboard| {
            artboard
                .command_tree
                .as_ref()
                .is_some_and(|tree| !tree.motions.ended.is_empty())
        })
    }

    /// Whether `root` or any live hosted nested artboard or non-sleeping
    /// component-list row beneath it has command-motion events waiting to be
    /// drained. Zero allocation when no hosted artboards or lists are present.
    pub(crate) fn has_command_motion_events_in_tree(root: &CoreHandle) -> bool {
        Self::any_live_artboard(root, &|artboard| {
            artboard
                .command_tree
                .as_ref()
                .is_some_and(|tree| !tree.motions.events.is_empty())
        })
    }

    /// Drain all authored events fired by command-played motions on `root`.
    pub(crate) fn take_command_motion_events(root: &CoreHandle) -> Vec<EventReport> {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard
                .command_tree
                .as_mut()
                .map(|tree| tree.motions.events.drain(..).collect())
        })
        .flatten()
        .unwrap_or_default()
    }

    /// The first `at_most` of the one-shot motions that reached their end
    /// since the last take, in that order. The rest stay queued, ahead of
    /// any that end later, for the next take. Costs what it takes, not the
    /// queue's length.
    pub(crate) fn take_ended_motions(root: &CoreHandle, at_most: usize) -> Vec<CommandId> {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.command_tree.as_mut().map(|tree| {
                let ended = &mut tree.motions.ended;
                ended.drain(..at_most.min(ended.len())).collect()
            })
        })
        .flatten()
        .unwrap_or_default()
    }

    /// The definition part a command id names.
    pub fn command_definition(&self, id: CommandId) -> Option<CoreHandle> {
        self.command_tree
            .as_ref()?
            .motions
            .definitions
            .get(&id)
            .cloned()
    }

    /// Whether motion `motion` (clock-driven or follow) is currently sleeping.
    pub fn is_motion_sleeping(&self, motion: CommandId) -> bool {
        let Some(tree) = self.command_tree.as_ref() else {
            return false;
        };
        tree.motions
            .roster
            .playing()
            .iter()
            .find(|each| each.id == motion)
            .map(|each| each.asleep.get())
            .or_else(|| {
                tree.motions
                    .roster
                    .follows()
                    .iter()
                    .find(|each| each.id == motion)
                    .map(|each| each.asleep.get())
            })
            .unwrap_or(false)
    }

    /// The ids of the motions playing, in the order they were played (clock
    /// motions, then follow motions).
    pub fn playing_motions(&self) -> Vec<CommandId> {
        self.command_tree.as_ref().map_or_else(Vec::new, |tree| {
            tree.motions
                .roster
                .playing()
                .iter()
                .map(|motion| motion.id)
                .chain(tree.motions.roster.follows().iter().map(|follow| follow.id))
                .collect()
        })
    }
}

/// Keyed callback reporter for a command-played `LinearAnimation`, resolving
/// targets through its `MotionTargets` by slot and capturing fired `Event`s for
/// `PagePlayer`.
struct LinearMotionCallbackReporter<'a> {
    targets: &'a MotionTargets,
    events: &'a mut Vec<EventReport>,
}

impl LinearMotionCallbackReporter<'_> {
    fn push_event(&mut self, event: CoreHandle, seconds_delay: f32) {
        self.events.push(EventReport {
            event: Some(event),
            seconds_delay,
            ..EventReport::default()
        });
    }
}

impl CallbackContext for LinearMotionCallbackReporter<'_> {
    fn report_event(&mut self, event: &mut Event, seconds_delay: f32) {
        if let Some(handle) = event.base.handle() {
            self.push_event(handle, seconds_delay);
        }
    }
}

impl crate::mechanical_port::source::animation::keyed_callback_reporter::KeyedCallbackReporter
    for LinearMotionCallbackReporter<'_>
{
    fn report_keyed_callback(&mut self, object_id: u32, property_key: u32, elapsed_seconds: f32) {
        if let Some(target) = self.targets.resolve(object_id) {
            #[cfg(test)]
            crate::mechanical_port::source::animation::linear_animation_instance::record_keyed_callback(
                target.clone(),
                property_key,
                elapsed_seconds,
            );
            if Event::trigger_builtin_occurrence(
                &target,
                property_key,
                self,
                elapsed_seconds,
                LinearMotionCallbackReporter::push_event,
            ) {
                return;
            }
            CoreRegistry::set_callback_handle(
                &target,
                property_key as i32,
                CallbackData::new(Some(self), elapsed_seconds),
            );
        }
    }
}

/// Whether a definition part accepts a command `Set` on `property`. Nuxie's
/// `StateTransition.isHold` (60023) is accepted here on the command route so
/// `CoreRegistry::object_supports_property` stays unchanged for Rive-made files.
fn part_supports_property(object: &dyn CoreObject, property: u16) -> bool {
    CoreRegistry::object_supports_property(object, property.into())
        || (property == StateTransition::IS_HOLD_PROPERTY_KEY
            && CoreObject::is_type_of(object, StateTransitionBase::TYPE_KEY))
}

/// The rule a command-built state hold breaks, if it breaks one: a hold on the
/// state at `state_index` of its layer, of kind `state_kind`, leading to the
/// state at `state_to_id`. Matches `StateMachineLayerImporter::resolve_state_hold`
/// without touching the file importer.
fn state_hold_rule(
    state_index: usize,
    state_kind: u16,
    state_to_id: usize,
    enables_exit_time: bool,
    condition_count: usize,
) -> Option<&'static str> {
    if state_to_id != state_index {
        Some("its target is another state")
    } else if matches!(
        state_kind,
        AnyStateBase::TYPE_KEY | EntryStateBase::TYPE_KEY | ExitStateBase::TYPE_KEY
    ) {
        Some("it is on an Any, Entry or Exit state")
    } else if enables_exit_time {
        Some("it enables exit time")
    } else if condition_count == 0 {
        Some("it has no condition")
    } else {
        None
    }
}

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static REBUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "testing"))]
impl Artboard {
    /// Test support: count one rebuild of the derived lists on this thread.
    pub(crate) fn count_rebuild() {
        REBUILDS.with(|count| count.set(count.get() + 1));
    }

    /// Test support: the rebuilds counted on this thread.
    pub fn rebuilds() -> u64 {
        REBUILDS.with(std::cell::Cell::get)
    }
}

#[cfg(test)]
impl Artboard {
    /// Test support: whether the record of motions played and the playing
    /// list agree.
    pub(crate) fn motions_agree(&self) -> bool {
        self.command_tree
            .as_ref()
            .is_none_or(|tree| tree.motions.roster.agrees())
    }

    /// Test support: the state each layer of animator `motion` is in, and
    /// the one it mixes from (`RuntimeStateMachineInstanceHandle::
    /// current_states`); None when no animator of that id plays.
    pub(crate) fn animator_states(
        &self,
        motion: CommandId,
    ) -> Option<Vec<(Option<usize>, Option<usize>)>> {
        let tree = self.command_tree.as_ref()?;
        let motion = tree
            .motions
            .roster
            .playing()
            .iter()
            .find(|each| each.id == motion)?;
        match &motion.playing {
            Playing::Animator(machine) => Some(machine.current_states()),
            Playing::Linear(_) => None,
        }
    }
}
