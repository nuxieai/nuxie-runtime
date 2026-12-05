//! Our layer (UNIV-7604, stage 3b): linear motion by command. A batch makes
//! a motion's definition with `Create` commands that name no parent (a
//! LinearAnimation, its keyed objects, keyed properties and key frames, and
//! the interpolators the key frames use) and `Set`s on them, and starts it
//! on the instance with `Play`; `End` stops it. The rules are in
//! docs/PORTING.md ("Motion by command").
//!
//! A definition is shared and fixed once made: nothing a `Play` does edits
//! it. Its keyed objects name their targets by slot, a number into the
//! target list each `Play` gives, so one definition plays on any objects
//! that have its keyed properties. The instance owns its playing motions;
//! they advance inside its one advance (`Artboard::advance_internal_handle`),
//! before its components.
//!
//! Exits (UNIV-7710): a `Drop` with an exit starts the box leaving and plays
//! the exit, a one-shot motion of its own, on the box. When the exit ends the
//! engine drops the box with a batch of its own, right after the advance
//! (`drop_ended_exits`). The rules are in docs/PORTING.md ("Exits").
use super::*;
use crate::mechanical_port::source::{
    animation::{
        interpolating_keyframe::KeyFrameValueContext,
        keyed_object::{KeyedObject, KeyedObjectContext, mark_keyed_target},
        keyed_property::KeyedProperty,
        keyframe_cells::KeyedObjectCells,
        keyframe_id::KeyFrameId,
        linear_animation::{Hold, LinearAnimation, LinearAnimationArtboard, LinearAnimationOwner},
        linear_animation_instance::LinearAnimationInstance,
        r#loop::Loop,
    },
    core_context::CoreContext,
    importers::{
        keyed_property_importer::add_key_frame_to,
        linear_animation_importer::{note_keyed_property, reset_keyed_callbacks},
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
    /// `AnimationFollow` part directly under a `LinearAnimation` definition.
    Follow,
}

/// The part `kind` makes, if it makes one: the kinds a `Create` with no
/// parent makes.
pub(crate) fn definition_part(kind: u16) -> Option<Part> {
    let definition = nuxie_schema::definition_by_type_key(kind)?;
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

/// The level of the part a part belongs to, as import's stack gives it: an
/// animation's keyed object or follow link, a keyed object's property, a
/// property's key frame.
fn owner_level(part: Part) -> Option<usize> {
    match part {
        Part::KeyedObject | Part::Follow => Some(0),
        Part::KeyedProperty => Some(1),
        Part::KeyFrame => Some(2),
        Part::Animation | Part::Interpolator => None,
    }
}

/// A part's own level in that stack; an interpolator is outside it. A
/// part's own parts follow it in a batch, up to the next part of its level
/// or above, since making that part moves the stack past it.
fn level(part: Part) -> Option<usize> {
    match part {
        Part::Animation => Some(0),
        Part::KeyedObject | Part::Follow => Some(1),
        Part::KeyedProperty => Some(2),
        Part::KeyFrame => Some(3),
        Part::Interpolator => None,
    }
}

/// Table-id properties of a definition part that must name an object of a
/// kind: a key frame's interpolator, which its attach resolves and would
/// otherwise answer missing.
const ID_KINDS: &[(&str, &str, &str)] = &[(
    "InterpolatingKeyFrame",
    "interpolatorId",
    "KeyFrameInterpolator",
)];

/// The kind `property` of `kind` must name, if it must name one.
fn id_kind(kind: u16, property: u16) -> Option<&'static str> {
    let definition = nuxie_schema::definition_by_type_key(kind)?;
    let name = schema_property(kind, property)?.name;
    ID_KINDS
        .iter()
        .find(|(owner, read, _)| definition.is_a(owner) && *read == name)
        .map(|(_, _, wanted)| *wanted)
}

/// One playing motion: the instance's own, by its id.
pub(super) struct Motion {
    id: CommandId,
    instance: RefCell<LinearAnimationInstance>,
}

/// One playing follow motion started by `PlayFollow`: seeks its instance from
/// `source` on each advance, never advances on time, and never marks owed time.
pub(super) struct FollowMotion {
    id: CommandId,
    follow: CoreHandle,
    source: RefCell<Option<CoreHandle>>,
    instance: RefCell<LinearAnimationInstance>,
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
        /// `BindSource` rebinds, then its `End`s: each id ended plays, either
        /// from before the batch or from `started` / `started_follows`.
        Batch {
            started: Vec<Rc<Motion>>,
            started_follows: Vec<Rc<FollowMotion>>,
            rebinds: Vec<(CommandId, Option<CoreHandle>)>,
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
            instance.apply(1.0);
            reached_end
        }

        /// Whether this exit's end drops its box: the box is the outermost
        /// leaving one (read from the flags above it). A box in a leaving
        /// box goes with that box.
        fn drops_its_box(&self) -> bool {
            component_parent(&self.element)
                .is_some_and(|parent| !LayoutComponent::is_within_leaving_in_artboard(&parent))
        }

        /// Whether this exit owes its instance time of its own: while it
        /// plays, and once it ended while its drop waits (the next advance
        /// drops it, or would retry a refused drop). One that ended in a leaving
        /// box only holds its pose: the exit above it owes the time until
        /// both go.
        pub(in super::super) fn owes_time(&self) -> bool {
            !self.ended.get() || self.drops_its_box()
        }

        /// Collect every non-callback property key this exit keys on `target`.
        pub(in super::super) fn collect_owned_properties(
            &self,
            target: &CoreHandle,
            out: &mut Vec<u32>,
        ) {
            if !self.element.is_alive() {
                return;
            }
            if let Ok(instance) = self.instance.try_borrow() {
                instance.collect_keyed_properties_for(target, out);
            }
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
        ) {
            element.with_mut(|object| {
                if let Some(layout) = object.as_layout_component_mut() {
                    layout.set_leaving(ExitOwner(()));
                }
            });
            self.list.push(Rc::new(Exit {
                element,
                name,
                instance,
                ended: Cell::new(false),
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
            self.list.retain(|exit| exit.element.is_alive());
            debug_assert!(
                self.agrees(objects),
                "the flagged boxes and the exits disagree"
            );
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
            listed_once && flagged == listed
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

    /// The leaving roots, from the exit owner: each box that is itself
    /// leaving, outermost or not, until it is dropped.
    pub(super) fn leaving_roots(&self) -> Vec<CoreHandle> {
        self.exits.roots()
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
#[derive(Debug, Default)]
pub(crate) struct MotionTargets {
    slots: RefCell<Vec<Option<CoreHandle>>>,
}

impl MotionTargets {
    pub(crate) fn new(slots: Vec<Option<CoreHandle>>) -> Self {
        Self {
            slots: RefCell::new(slots),
        }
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

    /// Apply `animation` at `time` to these targets, on `artboard`.
    pub(crate) fn apply(
        &self,
        artboard: &RuntimeArtboardInstanceHandle,
        animation: &LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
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
        animation.apply(&mut target, time, mix, context);
    }
    /// Apply `animation` at `time` to these targets, on `artboard`, skipping
    /// properties returned by `skip_properties` for each resolved target.
    pub(crate) fn apply_skipping(
        &self,
        artboard: &RuntimeArtboardInstanceHandle,
        animation: &LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn KeyFrameValueContext>,
        skip_properties: &dyn Fn(&CoreHandle) -> Vec<u32>,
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
        animation.apply_skipping(&mut target, time, mix, context, skip_properties);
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

/// The animation a `Play` plays.
enum Definition {
    New(usize),
    Existing(CoreHandle),
}

enum Step {
    Play {
        motion: CommandId,
        definition: Definition,
        targets: Vec<Option<Target>>,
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
}

/// What a batch does to motions, checked: the definition parts it makes, in
/// batch order, and its `Play`s and `End`s.
#[derive(Default)]
pub(in super::super) struct MotionPlan {
    parts: Vec<NewPart>,
    by_id: HashMap<CommandId, usize>,
    /// The latest animation, keyed object and keyed property made, by
    /// position among `parts`.
    latest: [Option<usize>; 3],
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
        let owner = match owner_level(part) {
            Some(level) => Some(self.latest[level].ok_or(BatchProblem::NoOwner { kind })?),
            None => None,
        };
        if part == Part::Follow
            && let Some(owner_index) = owner
            && self.owned_by(owner_index, Part::Follow).next().is_some()
        {
            return Err(BatchProblem::DuplicateFollow);
        }
        let index = self.parts.len();
        match part {
            Part::Animation => self.latest = [Some(index), None, None],
            Part::KeyedObject => self.latest = [self.latest[0], Some(index), None],
            Part::Follow => self.latest = [self.latest[0], None, None],
            Part::KeyedProperty => self.latest[2] = Some(index),
            Part::KeyFrame | Part::Interpolator => {}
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
        if !CoreRegistry::object_supports_property(object, property.into()) {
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

    /// Every keyed property the batch makes has a key frame: applying one
    /// with none would read a frame it does not have.
    pub(in super::super) fn check_frames(&self) -> Option<BatchError> {
        // A keyed property's frames follow it, before the next part of its
        // level or above (`level`), so one pass in batch order answers it.
        let mut open: Option<&NewPart> = None;
        for part in &self.parts {
            match part.part {
                Part::KeyFrame => open = None,
                Part::Interpolator => {}
                _ if open.is_some() => break,
                Part::KeyedProperty => open = Some(part),
                _ => {}
            }
        }
        open.map(|part| BatchError {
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

    /// Each keyed object of animation `definition` with the keys of its
    /// properties: the slot it names and what its target must have.
    fn shape(&self, definition: &Definition) -> Vec<(u32, Vec<u32>)> {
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
                level(candidate.part).is_none_or(|candidate| Some(candidate) > ceiling)
            })
            .filter(move |(_, candidate)| candidate.part == part && candidate.owner == Some(owner))
            .map(|(index, _)| index)
    }

    /// The animation `definition` names for a command at `position`: one
    /// made earlier in this batch or by an earlier one.
    fn definition(&self, definition: &ObjectRef, position: usize) -> Option<Definition> {
        match definition {
            ObjectRef::Id(id) => match self.by_id.get(id) {
                Some(&index) => (self.parts[index].part == Part::Animation
                    && self.parts[index].command < position)
                    .then_some(Definition::New(index)),
                None => self
                    .before
                    .definitions
                    .get(id)
                    .filter(|handle| handle.is_type_of(LinearAnimationBase::TYPE_KEY))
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

    /// Each slot `definition` keys is given in `targets`, and its target has
    /// every property keyed on it.
    fn check_targets(
        &self,
        definition: &Definition,
        targets: &[Option<Target>],
        creates: &[NewObject],
    ) -> Result<(), BatchProblem> {
        for (slot, keys) in self.shape(definition) {
            let Some(slot_target) = targets.get(slot as usize) else {
                return Err(BatchProblem::SlotOutOfRange { slot });
            };
            let Some(slot_target) = slot_target else {
                return Err(BatchProblem::SlotEmpty { slot });
            };
            for property in keys {
                let supported = match slot_target {
                    Target::Existing(handle, _) => handle
                        .with(|object| CoreRegistry::object_supports_property(object, property))
                        .unwrap_or(false),
                    Target::New(index) => CoreRegistry::object_supports_property(
                        creates[*index].object.as_deref().expect("made at check"),
                        property,
                    ),
                };
                if !supported {
                    return Err(BatchProblem::TargetLacksProperty { slot, property });
                }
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

    /// Check each `Play`, `End` and exit of `commands`, the commands before
    /// the first one refused, in batch order. A `Play`'s id was given before
    /// this, from the instance's one mark (`IdMark`), so it is above every
    /// id given before it, motions' and objects' alike. `target` resolves a
    /// tree object a command at a position names. `exits` holds the boxes
    /// the batch's drops start leaving, by command, with their targets,
    /// checked with the drops; a drop refused there is not here.
    pub(in super::super) fn check_steps(
        &mut self,
        root: &CoreHandle,
        commands: &[Command],
        target: &dyn Fn(ObjectRef, usize) -> Result<Target, BatchProblem>,
        creates: &[NewObject],
        exits: &HashMap<usize, Leaves>,
    ) -> Result<(), BatchError> {
        let mut forecast = self.before.roster.forecast();
        let is_css_mode = root
            .with_downcast::<Artboard, _>(|artboard| artboard.base.base.is_css_mode())
            .unwrap_or(false);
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
                    let Some(found) = self.definition(definition, position) else {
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
                    self.check_targets(&found, &resolved, creates)
                        .map_err(refuse)?;
                    forecast.play(*motion);
                    self.steps.push(Step::Play {
                        motion: *motion,
                        definition: found,
                        targets: resolved,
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
                    let Some(found) = self.definition(definition, position) else {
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
                    self.check_targets(&found, &resolved, creates)
                        .map_err(refuse)?;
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
                    let Some(found) = self.definition(definition, position) else {
                        return Err(refuse(BatchProblem::NotAMotionDefinition(*definition)));
                    };
                    if self.follow_of(&found).is_some() {
                        return Err(refuse(BatchProblem::FollowDefinitionRequiresPlayFollow));
                    }
                    // A looping exit is refused rather than held at an end:
                    // it has none, and the same definition would mean one
                    // thing played and another as an exit.
                    if !self.is_one_shot(&found) {
                        return Err(refuse(BatchProblem::ExitLoops));
                    }
                    self.check_targets(&found, &targets, creates)
                        .map_err(refuse)?;
                    self.steps.push(Step::Exit {
                        element: leaves.element.clone(),
                        name: leaves.name,
                        definition: found,
                        targets,
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }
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
    /// then start and stop its motions and start its exits, in batch order.
    /// Starting one writes on each target what keying it marks; the
    /// definition is not touched. An exit's box starts leaving through the
    /// exit owner (`Exits::start`), then leaves its parent's layout
    /// (`Artboard::leave_parent_layout`). Answers the motions played and the
    /// motions ended.
    pub(super) fn apply_motions(
        root: &CoreHandle,
        plan: &mut MotionPlan,
        creates: &[NewObject],
    ) -> (Vec<CommandId>, Vec<CommandId>, bool) {
        if plan.parts.is_empty() && plan.steps.is_empty() {
            return (Vec::new(), Vec::new(), false);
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
                Part::Interpolator => {}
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

        let instance = (!plan.steps.is_empty())
            .then(|| root.runtime_artboard_instance())
            .flatten();
        let (mut played, mut ended) = (Vec::new(), Vec::new());
        let mut started = Vec::new();
        let mut started_follows = Vec::new();
        let mut rebinds = Vec::new();
        let mut leaving = Vec::new();
        let resolve_target_handle = |target: &Target| -> CoreHandle {
            match target {
                Target::Existing(object, _) => object.clone(),
                Target::New(index) => creates[*index].handle.clone().expect("inserted"),
            }
        };
        // A motion's start: the marks its keys write on its targets, then
        // its instance on those targets, from its start.
        let start = |definition: &Definition, targets: &[Option<Target>]| {
            let definition = match definition {
                Definition::New(index) => handle(*index),
                Definition::Existing(animation) => animation.clone(),
            };
            let slots: Vec<Option<CoreHandle>> = targets
                .iter()
                .map(|target| target.as_ref().map(resolve_target_handle))
                .collect();
            for (slot, keys) in existing_shape(&definition) {
                if let Some(Some(target)) = slots.get(slot as usize) {
                    for key in keys {
                        mark_keyed_target(target, key);
                    }
                }
            }
            let instance = instance.as_ref().expect("checked");
            let mut animation = LinearAnimationInstance::new(definition, instance.downgrade(), 1.0);
            animation.set_targets(Rc::new(MotionTargets::new(slots)));
            RefCell::new(animation)
        };
        for step in &plan.steps {
            match step {
                Step::Play {
                    motion,
                    definition,
                    targets,
                } => {
                    started.push(Rc::new(Motion {
                        id: *motion,
                        instance: start(definition, targets),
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
                    let follow = match follow_part {
                        Definition::New(index) => handle(*index),
                        Definition::Existing(follow) => follow.clone(),
                    };
                    let source_handle = source.as_ref().map(resolve_target_handle);
                    started_follows.push(Rc::new(FollowMotion {
                        id: *motion,
                        follow,
                        source: RefCell::new(source_handle),
                        instance: start(definition, targets),
                    }));
                    played.push(*motion);
                }
                Step::BindSource { motion, source } => {
                    rebinds.push((*motion, source.as_ref().map(resolve_target_handle)));
                }
                Step::End(motion) => ended.push(*motion),
                Step::Exit {
                    element,
                    name,
                    definition,
                    targets,
                } => {
                    leaving.push((element.clone(), *name, start(definition, targets)));
                }
            }
        }

        let source_rebound = !rebinds.is_empty();
        let table_len = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.len())
            .expect("a live artboard");
        let left: Vec<CoreHandle> = leaving
            .iter()
            .map(|(element, _, _)| element.clone())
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
            for (element, name, instance) in leaving {
                tree.motions
                    .exits
                    .start(&artboard.objects, element, name, instance);
            }
            tree.motions.roster.change(Change::Batch {
                started,
                started_follows,
                rebinds,
                ended: &ended,
            });
        });
        for element in &left {
            Self::leave_parent_layout(element);
        }
        Self::note_owed_time(root);
        (played, ended, source_rebound)
    }

    /// Our layer (UNIV-8055, working choice): which property keys active exits
    /// on `root` own for `target`. Empty unless `target` is a leaving box or
    /// inside one, and empty when no box on `root` is leaving.
    pub(crate) fn exit_owned_properties(root: &CoreHandle, target: &CoreHandle) -> Vec<u32> {
        if !LayoutComponent::is_within_leaving_in_artboard(target) {
            return Vec::new();
        }
        let exits = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .command_tree
                    .as_ref()
                    .filter(|tree| tree.has_exits())
                    .map(|tree| tree.motions.exits.exits())
            })
            .flatten();
        let Some(exits) = exits else {
            return Vec::new();
        };
        let mut owned = Vec::new();
        for exit in &exits {
            exit.collect_owned_properties(target, &mut owned);
        }
        owned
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
    /// whatever the flags, so every route that
    /// advances the artboard advances its motions once. Answers whether a
    /// motion moved.
    pub(crate) fn advance_motions_handle(root: &CoreHandle, elapsed_seconds: f32) -> bool {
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
        // One pass: each motion advances, and the walk sorts it as it goes,
        // into those still playing (in the order they were played) and
        // those that ended (in the order they ended).
        let mut still = Vec::with_capacity(playing.len());
        let mut ended = Vec::new();
        for motion in &playing {
            let Ok(mut instance) = motion.instance.try_borrow_mut() else {
                still.push(motion.clone());
                continue;
            };
            instance.advance_and_report_to_self(elapsed_seconds);
            instance.apply(1.0);
            if instance.keep_going() {
                still.push(motion.clone());
            } else {
                ended.push(motion.id);
            }
        }
        if !ended.is_empty() {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_mut() {
                    tree.motions.roster.change(Change::Advanced {
                        walked: &playing,
                        still,
                        ended: &ended,
                    });
                    tree.motions.ended.extend(ended);
                }
            });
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
        for exit in &exits {
            exit_ended |= exit.advance_and_apply(elapsed_seconds);
        }
        if exit_ended {
            Self::note_owed_time(root);
        }
        elapsed_seconds != 0.0
    }

    /// Whether a motion plays on the instance `root`, or a box of it is
    /// leaving (UNIV-7710: its exit plays, or has ended and drops at the
    /// next advance): a page with no clock of its own (a static page) takes
    /// the step's elapsed time while one does, and every page stays
    /// unsettled. Read from the instance's own state
    /// (`RuntimeArtboardDirtyHandle::owes_time`). What an instance it
    /// mounts owes is not counted (UNIV-7888).
    pub(crate) fn has_playing_motions(root: &CoreHandle) -> bool {
        root.with_downcast::<Artboard, _>(|artboard| artboard.dirty_state.owes_time())
            .unwrap_or(false)
    }

    /// Our layer (UNIV-7710): after the motions or exits of `root` change,
    /// whether it owes time of its own, told to its dirty state. The one
    /// writer of that state; the mutations of the motions and exits each
    /// end here.
    fn note_owed_time(root: &CoreHandle) {
        let Some((playing, exits, state)) = root.with_downcast::<Artboard, _>(|artboard| {
            let (playing, exits) = artboard
                .command_tree
                .as_ref()
                .map(|tree| {
                    (
                        !tree.motions.roster.playing().is_empty(),
                        tree.motions.exits.exits(),
                    )
                })
                .unwrap_or_default();
            (playing, exits, artboard.dirty_state.clone())
        }) else {
            return;
        };
        state.set_owes_time(playing || exits.iter().any(|exit| exit.owes_time()));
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

#[cfg(test)]
thread_local! {
    static REBUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
impl Artboard {
    /// Test support: count one rebuild of the derived lists on this thread.
    pub(crate) fn count_rebuild() {
        REBUILDS.with(|count| count.set(count.get() + 1));
    }

    /// Test support: the rebuilds counted on this thread.
    pub(crate) fn rebuilds() -> u64 {
        REBUILDS.with(std::cell::Cell::get)
    }

    /// Test support: whether the record of motions played and the playing
    /// list agree.
    pub(crate) fn motions_agree(&self) -> bool {
        self.command_tree
            .as_ref()
            .is_none_or(|tree| tree.motions.roster.agrees())
    }
}
