//! Our layer (UNIV-7604): build and edit a live artboard instance's tree by
//! command, and play motions on it (`artboard_motions`). A batch of
//! `Create`, `Set`, `Drop`, `Move`, `Play`, `End`, `Bind`, `Input` and
//! `Fire` commands is
//! checked whole, then applied whole or not at all, then followed by one
//! `Artboard::rebuild_derived_lists`. The rules, and why they are as they
//! are, are in docs/PORTING.md ("Building an instance's tree by command").
//!
//! It is a child module of `artboard` so it reads the artboard's private
//! lists without widening them. Loading a file calls nothing here, and an
//! instance no batch touched never reads what this module keeps.
use super::*;
use crate::mechanical_port::source::{
    core::{CoreObject, field_types::core_int_type::CoreIntType},
    generated::{
        animation::{
            blend_animation_direct_base::BlendAnimationDirectBase,
            linear_animation_base::LinearAnimationBase,
            state_machine_fire_action_base::StateMachineFireActionBase,
            transition_value_condition_base::TransitionValueConditionBase,
        },
        assets::asset_base::AssetBase,
        component_base::ComponentBase,
        draw_target_base::DrawTargetBase,
        drawable_base::DrawableBase,
        event_base::EventBase,
        layout::{
            layout_component_style_base::LayoutComponentStyleBase,
            layout_sizing_style_base::LayoutSizingStyleBase,
        },
        nested_artboard_leaf_base::NestedArtboardLeafBase,
        script_input_artboard_base::ScriptInputArtboardBase,
        script_input_boolean_base::ScriptInputBooleanBase,
        script_input_color_base::ScriptInputColorBase,
        script_input_number_base::ScriptInputNumberBase,
        script_input_string_base::ScriptInputStringBase,
        script_input_trigger_base::ScriptInputTriggerBase,
        scripted::scripted_drawable_base::ScriptedDrawableBase,
        semantic::semantic_data_base::SemanticDataBase,
        shapes::{
            clipping_shape_base::ClippingShapeBase,
            image_base::ImageBase,
            paint::{
                paint_image_base::PaintImageBase, shape_paint_base::ShapePaintBase,
                stroke_base::StrokeBase,
            },
        },
    },
    layout_component::is_transparent_layout_container,
    semantic::semantic_dirt::SemanticDirt,
    shapes::{image::Image, path_flags::PathFlags},
};
use std::ops::RangeInclusive;

#[path = "artboard_motions.rs"]
pub(super) mod artboard_motions;
pub(crate) use artboard_motions::{ExitOwner, MotionTargets};

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BatchPhaseTimings {
    pub(crate) total: std::time::Duration,
    pub(crate) seating_or_move: std::time::Duration,
    pub(crate) other: std::time::Duration,
    pub(crate) rebuild: std::time::Duration,
    pub(crate) check: std::time::Duration,
    pub(crate) create_non_seating: std::time::Duration,
    pub(crate) drop: std::time::Duration,
    pub(crate) set_and_motion: std::time::Duration,
    pub(crate) post_rebuild: std::time::Duration,
    pub(crate) rebuild_phases: RebuildPhaseTimings,
}

#[cfg(test)]
thread_local! {
    static RECORD_BATCH_TIMINGS: Cell<bool> = const { Cell::new(false) };
    static LAST_CREATE_SEATING: Cell<std::time::Duration> =
        const { Cell::new(std::time::Duration::ZERO) };
    static LAST_BATCH_TIMINGS: Cell<BatchPhaseTimings> = const {
        Cell::new(BatchPhaseTimings {
            total: std::time::Duration::ZERO,
            seating_or_move: std::time::Duration::ZERO,
            other: std::time::Duration::ZERO,
            rebuild: std::time::Duration::ZERO,
            check: std::time::Duration::ZERO,
            create_non_seating: std::time::Duration::ZERO,
            drop: std::time::Duration::ZERO,
            set_and_motion: std::time::Duration::ZERO,
            post_rebuild: std::time::Duration::ZERO,
            rebuild_phases: RebuildPhaseTimings {
                forget: std::time::Duration::ZERO,
                collect_special: std::time::Duration::ZERO,
                clips_and_masks: std::time::Duration::ZERO,
                tree_cascades: std::time::Duration::ZERO,
                wire_dependencies: std::time::Duration::ZERO,
                derive_drawables: std::time::Duration::ZERO,
                sort_dependencies: std::time::Duration::ZERO,
                draw_targets: std::time::Duration::ZERO,
                component_graph: std::time::Duration::ZERO,
                owes_build_and_clips: std::time::Duration::ZERO,
            },
        })
    };
}

#[cfg(test)]
#[inline]
fn batch_timing_now() -> Option<std::time::Instant> {
    RECORD_BATCH_TIMINGS.with(|flag| flag.get().then(std::time::Instant::now))
}

/// The id a `Create` gives an object, a `Play` gives a motion, and a motion
/// report carries. The ids given on an instance increase over its life
/// (`IdMark`), so none is given twice, and they are 64 bits wide end to end (the producer's counter, the command buffer,
/// the receipt and here): a 32-bit counter at a sustained thousand creates a
/// second runs out in about 49 days. Everything that holds an id names this
/// one type.
pub type CommandId = u64;

/// An object a command names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectRef {
    /// An object created by command, by the id its `Create` gave it.
    Id(CommandId),
    /// An object the instance was loaded with, by its index in the file's
    /// object table (the artboard itself is 0).
    Loaded(u32),
}

/// A value a `Set` writes. Its kind must fit the property's field kind.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandValue {
    Number(f32),
    /// A whole number, as the file format writes it: a signed property
    /// takes it zigzag encoded, as a file stores it.
    Unsigned(u32),
    Bool(bool),
    Color(u32),
    Text(String),
    /// Only for an object created in the same batch: there is no setter by
    /// key for bytes, only the file's decoder.
    Bytes(Vec<u8>),
    /// A property that names an object of this artboard (a style, a clip
    /// source, a draw target and the like). It is written as the object's
    /// current table index.
    Id(ObjectRef),
    /// A file asset, by its name, for a property that names one (an
    /// image's `assetId`, a text style's `fontAssetId`). The name is looked
    /// up among the assets of the file the instance was made from, of the
    /// kind the property takes; the property is written as that asset's
    /// index in the file, as a file writes it, and the object takes the
    /// asset as import gives it one.
    Asset(String),
}

/// One in-place flight begun by [`Command::BeginFlights`] on a command-built
/// page-list-less surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceFlight {
    /// Command-created `LiveFlight` (62003) whose controls drive this flight.
    pub record: ObjectRef,
    /// Lifted copy (`from` or `to`).
    pub element: ObjectRef,
    /// Outgoing endpoint.
    pub from: ObjectRef,
    /// Incoming endpoint.
    pub to: ObjectRef,
    /// Upper row's copy (paint-order anchor on the root artboard).
    pub anchor: ObjectRef,
    /// Outgoing row root box whose own crossfade opacity is excluded when
    /// computing `from`'s ancestor opacity, or `None`.
    pub from_row_root: Option<ObjectRef>,
    /// Incoming row root box whose own crossfade opacity is excluded when
    /// computing `to`'s ancestor opacity, or `None`.
    pub to_row_root: Option<ObjectRef>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Make an object of `kind` (a type key) under `parent`, right after its
    /// sibling `after`, or first when `after` is none. With no parent it
    /// makes a part of a motion's definition (`artboard_motions`): a
    /// LinearAnimation, a KeyedObject, a KeyedProperty, a key frame, or a
    /// key frame interpolator; or a part of an animator's: a StateMachine,
    /// its inputs and layers, a layer's states, a state's transitions and
    /// blend animations, and a transition's conditions.
    Create {
        id: CommandId,
        kind: u16,
        parent: Option<ObjectRef>,
        after: Option<ObjectRef>,
    },
    /// Write one property. On an object created in the same batch the value
    /// is written before the object is attached, as a file's would be.
    Set {
        object: ObjectRef,
        property: u16,
        value: CommandValue,
    },
    /// Take a layout box and everything under it out of the instance. With
    /// an `exit`, a one-shot LinearAnimation made by command and the
    /// targets its keyed objects name by slot (each the box or under it),
    /// the box leaves instead (`artboard_motions`): it goes out of layout
    /// at once, is drawn where it stood while the exit plays, and the engine
    /// drops it when the exit ends. A leaving box is never named again; a
    /// drop of a box it is in takes it at once and cuts its exit short.
    Drop {
        element: ObjectRef,
        exit: Option<(ObjectRef, Vec<Option<ObjectRef>>)>,
    },
    /// Place the layout box `id` (with everything under it) under the
    /// layout box `parent`, right after its child `after`, or first when
    /// `after` is none. The same objects move: their ids, slots and state
    /// stay.
    Move {
        id: ObjectRef,
        parent: ObjectRef,
        after: Option<ObjectRef>,
    },
    /// Start motion `motion` on this instance: the LinearAnimation or the
    /// StateMachine `definition` (made by command, in this batch or an
    /// earlier one) on `targets`, the objects its keyed objects name by slot.
    /// A slot may be left empty for a later `Bind`. It advances with the
    /// instance from the next advance, from its start. A StateMachine plays
    /// as an animator, which runs until it is ended.
    Play {
        motion: CommandId,
        definition: ObjectRef,
        targets: Vec<Option<ObjectRef>>,
    },
    /// Start a follow motion `motion` on a CSS-mode instance: the
    /// LinearAnimation `definition` carrying a `Part::Follow` on `targets`,
    /// driven by live `source` (a `ScrollConstraint`, or `None` to start
    /// unconnected at progress 0).
    PlayFollow {
        motion: CommandId,
        definition: ObjectRef,
        targets: Vec<Option<ObjectRef>>,
        source: Option<ObjectRef>,
    },
    /// Rebind a live follow motion `motion` on a CSS-mode instance to live
    /// `source`, or unbind it when `source` is `None`.
    BindSource {
        motion: CommandId,
        source: Option<ObjectRef>,
    },
    /// Stop motion `motion` where it is. A motion that ended already is
    /// left as it is.
    End { motion: CommandId },
    /// Put `object` in slot `slot` of playing motion `motion`, in place of
    /// what the slot held. The motion goes on from where it is; the object
    /// takes the motion's values at its next advance.
    Bind {
        motion: CommandId,
        slot: u32,
        object: ObjectRef,
    },
    /// Set the bool or number input `input` (the id its `Create` gave it)
    /// of animator `motion` to `value`.
    Input {
        motion: CommandId,
        input: CommandId,
        value: CommandValue,
    },
    /// Fire the trigger input `input` of animator `motion`.
    Fire { motion: CommandId, input: CommandId },
    /// Put layout boxes (row subtrees) and/or playing motions to sleep
    /// (`asleep: true`) or wake them (`asleep: false`). A sleeping box's
    /// subtree leaves the derived lists, layout, hits, focus, semantics and
    /// active video listing while keeping its last frames; a sleeping motion
    /// freezes its clock (or follow seek) until woken.
    Sleep { ids: Vec<ObjectRef>, asleep: bool },
    /// Begin (or interrupt and redirect) in-place flights directly on a
    /// command-built page-list-less root artboard.
    BeginFlights { flights: Vec<SurfaceFlight> },
    /// Land all active in-place flights on a command-built root artboard.
    EndFlights,
}

/// A batch that was refused, or that failed while attaching what it made.
/// Nothing in the instance changed.
#[derive(Clone, Debug, PartialEq)]
pub struct BatchError {
    /// The position in the batch of the command that was refused.
    pub command: usize,
    pub problem: BatchProblem,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BatchProblem {
    /// Only an instance made from a file and set up can take commands.
    NotAnInstance,
    /// The id is at or below `mark`, the highest id given on this instance
    /// before it, by an earlier batch or earlier in this one (`IdMark`).
    /// Ids given on an instance increase, so every id live or dropped is at
    /// or below the mark, and no id is given twice.
    IdNotAboveMark {
        id: CommandId,
        mark: CommandId,
    },
    /// No object of this type key can be made.
    UnknownKind(u16),
    /// The kind is not a component, so it has no place in the tree (every
    /// listener, asset, data bind and the backboard), and is no part of a
    /// motion's definition either (`artboard_motions::definition_part`).
    NotAComponent(u16),
    /// The kind is a component this layer refuses; see `refused_kind`.
    RefusedKind {
        kind: u16,
        reason: &'static str,
    },
    /// No live object has this name, or it is created later in the batch.
    NoSuchObject(ObjectRef),
    /// The object is dropped by this batch (or is inside what it drops).
    BeingDropped(ObjectRef),
    /// A layout box is created under something that is not a layout box.
    ParentNotLayoutBox(ObjectRef),
    /// An object other than a layout box is created under an object that
    /// existed before the batch. Only a layout box starts a new element.
    ParentNotNew(ObjectRef),
    /// `after` is not a child of the parent.
    AfterNotChild {
        after: ObjectRef,
        parent: ObjectRef,
    },
    /// The parent is given by `Create` only.
    ParentIdNotSettable,
    /// The object's kind has no such property.
    PropertyNotOnKind {
        kind: u16,
        property: u16,
    },
    /// The value's kind does not fit the property's field kind, or an id
    /// property was given a plain number (or the other way round).
    ValueDoesNotFit {
        property: u16,
    },
    /// The whole number is not one the property takes (`ACCEPTED_VALUES`):
    /// not a value of the enum its reader turns it into. A file with that
    /// value would panic where it is read; a batch is the host's input, and
    /// is refused.
    ValueOutOfRange {
        property: u16,
    },
    /// The number is not a number or is infinite. No property's default is,
    /// and what one would do in layout, paths and hit testing over later
    /// frames is not worked out, so a batch carries finite numbers only.
    NotFinite {
        property: u16,
    },
    /// A table-id property names the object it is set on. An object that
    /// resolves its own id when attached reads itself while it is being
    /// written, and panics (a constraint's `targetId`, a joystick's
    /// `handleSourceId`); none has a use for naming itself.
    NamesItself {
        property: u16,
    },
    /// Bytes reach only an object created in the same batch.
    BytesOnExistingObject {
        property: u16,
    },
    /// A `Set` on an object that existed before the batch, of a property
    /// its kind reads only when the object is attached: a property that
    /// names an object by table index (every one but those in
    /// `IDS_READ_AGAIN`), or one in `READ_WHEN_ATTACHED`. The stored value
    /// would change while the object kept what it read. Rebinding is not
    /// built.
    ResolvedOnlyAtAttach {
        kind: u16,
        property: u16,
    },
    /// A `Set` on an object that existed before the batch, of a property
    /// its kind reads at each use but reports no change of
    /// (`NO_CHANGE_CALLBACK`): nothing would be marked dirty, so a drawn
    /// instance would keep what it drew with the old value.
    NoChangeCallback {
        kind: u16,
        property: u16,
    },
    /// The object's decoder did not take the value.
    ValueNotRead {
        property: u16,
    },
    /// The property is the runtime's own state, which the file format does
    /// not carry: a computed layout value, a scroll position or velocity.
    /// A file never writes it, so neither does a batch.
    NotAFileProperty {
        property: u16,
    },
    /// The property is read only when the file loads (`READ_AT_LOAD`): by
    /// its kind's import, which a created object never runs, or by a pass
    /// over the loaded file. A value written by command would never be read.
    ReadOnlyAtLoad {
        property: u16,
    },
    /// A `Set` names a file asset (an image's or a text style's font) by
    /// index: a file names its assets by index, and only import resolves
    /// that index into the asset, so a number written by command would never
    /// be read. A batch names an asset by name (`CommandValue::Asset`).
    NamesAnAsset {
        property: u16,
    },
    /// No asset of the kind `property` takes has this name in the file the
    /// instance was made from (or that file is gone).
    UnknownAsset {
        property: u16,
        name: String,
    },
    /// More than one asset of the kind `property` takes has this name in
    /// the file, so the name does not say which one.
    AmbiguousAsset {
        property: u16,
        name: String,
    },
    /// A scroll constraint's `physicsId` names a scroll physics by its
    /// index in the file the instance was made from, and the file has none
    /// at this index (or that file is gone). `u32::MAX` names none and is
    /// taken.
    NoSuchPhysics {
        index: u32,
    },
    /// Only a layout box other than the artboard can be dropped.
    DropNotLayoutBox(ObjectRef),
    DropRoot,
    /// An object created in this batch cannot be dropped in it.
    DropNewObject(ObjectRef),
    /// The element is inside another element the batch drops. Dropping the
    /// outer one is enough; the inner one is refused.
    DropInsideDrop {
        outer: ObjectRef,
    },
    DropTwice(ObjectRef),
    /// A new object of a kind that registers itself on the object its
    /// `property` names (`REGISTERS_ON_NAMED`: a TargetEffect on its group
    /// effect) names an object that existed before the batch. Nothing takes
    /// that registration back, so the two are made in one batch.
    RegistersOnExisting {
        property: u16,
    },
    /// The drop would leave `survivor` (its machine id, or its table index
    /// when it was loaded), of kind `survivor_kind`, pointing at `dropped`.
    /// Either the survivor's `property` names `dropped` by an id it resolved
    /// into a handle when attached and keeps (`IDS_READ_AGAIN` lists the ids
    /// read again, which are not cut), or `dropped`, by its own `property`,
    /// registered itself on the survivor in a way nothing takes back
    /// (`REGISTERS_ON_NAMED`: a target effect on its group effect). Drop
    /// both, or neither.
    DropCutsReference {
        survivor: ObjectRef,
        survivor_kind: u16,
        property: u16,
        dropped: ObjectRef,
    },
    /// Only a layout box other than the artboard can be moved.
    MoveNotLayoutBox(ObjectRef),
    MoveRoot,
    /// The box sits under something other than a layout box (a group or a
    /// solo). Its layout belongs to a box further up, which a move would
    /// leave out of step, and a solo would keep it as a member.
    MoveFromNonLayoutBox(ObjectRef),
    /// An object created in this batch cannot be moved in it: `Create`
    /// places it.
    MoveNewObject(ObjectRef),
    /// The box is moved by an earlier command of the batch.
    MoveTwice(ObjectRef),
    /// The parent is the box itself or under it.
    MoveUnderItself(ObjectRef),
    /// The box holds, at `host`, a nested artboard, a component list or a
    /// keyed row host: their focus scope, semantic boundary, rows and page
    /// index key on their ancestors, and are not moved yet (UNIV-7744).
    /// Such hosts cannot be created by command either.
    MoveHoldsHost {
        element: ObjectRef,
        host_kind: u16,
    },
    /// The box has a shape above it, where it is or (for a move) where it
    /// would go. A path finds its shape when it attaches, walking up past
    /// any box, and the shape lists it among its paths, which nothing takes
    /// back: a dropped box's paths would stay in the shape's list and draw,
    /// and a moved box's paths would stay with the shape they left. Our
    /// compiler never writes a box under a shape; a file made elsewhere may
    /// (UNIV-7831). `instead` is what the caller does instead.
    ShapeAboveBox {
        element: ObjectRef,
        instead: &'static str,
    },
    /// The new parent is a box no layout reaches (`layout_reaches`): it sits
    /// under something the layout pass does not look through, such as a
    /// sliced node. Nothing would lay the moved box out there, so it would
    /// keep the frame it had, where a file (or a box created there) has none.
    /// Our compiler never writes such a box; a file made elsewhere may
    /// (UNIV-7833). A move out of such a place applies. `instead` is what
    /// the caller does instead.
    MoveOutsideLayout {
        element: ObjectRef,
        instead: &'static str,
    },
    /// Attaching an object this batch created failed: `validate` (answered
    /// as `InvalidObject`), `on_added_dirty` or `on_added_clean` answered
    /// `status`. Everything the batch created was removed again.
    Lifecycle {
        kind: u16,
        status: StatusCode,
    },
    /// A `Create` of a tree object gives no parent. Only a part of a
    /// motion's definition is made with none.
    ParentMissing,
    /// A part of a motion's definition is made with a parent or an `after`:
    /// it belongs to no tree.
    DefinitionHasParent,
    /// The parent is a key frame interpolator, which is in no tree.
    ParentNotInTree(ObjectRef),
    /// A keyed object, keyed property or key frame is made before any part
    /// of the level above it in the batch: an animation, a keyed object, a
    /// keyed property. Each belongs to the latest one made before it, as in
    /// a file.
    NoOwner {
        kind: u16,
    },
    /// A write of a part of a motion's definition a batch made, an
    /// interpolator it made among them (`MotionPlan::is_definition_part`):
    /// a `Set` on one an earlier batch made, or a `Play` naming one, from
    /// any batch, as a target its motion would write at every advance. A
    /// definition is fixed once made; every motion playing it shares it. An
    /// interpolator the file loaded takes a `Set`, and is a target, as any
    /// loaded object is.
    DefinitionIsFixed(ObjectRef),
    /// The id value names an object of `kind`, which the property cannot
    /// name: a key frame's interpolator must be a key frame interpolator.
    WrongKind {
        property: u16,
        kind: u16,
    },
    /// A keyed property is made with no key frame.
    NoKeyFrames,
    /// `Play` names no LinearAnimation or StateMachine made by command
    /// before it; or a state's or blend animation's `animationId` names no
    /// LinearAnimation made by command before it.
    NotAMotionDefinition(ObjectRef),
    /// The definition keys slot `slot`, past the end of the targets given;
    /// or a `Bind` names a slot past the end of the motion's targets.
    SlotOutOfRange {
        slot: u32,
    },
    /// An exit's definition keys slot `slot`, which its targets leave
    /// empty. A `Play` may leave a slot empty for a later `Bind`; an exit
    /// has no id, so nothing could fill it.
    SlotEmpty {
        slot: u32,
    },
    /// The target in slot `slot` has no property `property`, which the
    /// definition keys on it.
    TargetLacksProperty {
        slot: u32,
        property: u32,
    },
    /// `End`, `Bind`, `Input` or `Fire` names a motion never played on
    /// this instance.
    NoSuchMotion(CommandId),
    /// An animation that loops or ping-pongs over no frames: its end (its
    /// work area's end when that is on, else its duration) is not after
    /// its start. Advancing it divides by its length (a loop's remainder,
    /// upstream linear_animation_instance.cpp:376 and :395, a length
    /// linear_animation.cpp:203-206 asserts is positive) or, ping-ponging,
    /// turns at both ends forever (:412-450). A one-shot animation over no
    /// frames holds its pose and is taken.
    LoopHasNoLength,
    /// The object is leaving, or is under a box that is: a box dropped with
    /// an exit that has not ended. Nothing names it again, not a `Drop`, a
    /// `Set`, a `Move`, a parent, an `after`, a target nor an id value, so
    /// a batch's result never hangs on whether an exit has ended. A drop of
    /// a live box it is in takes it with that box.
    Leaving(ObjectRef),
    /// An exit is given to a box that is leaving, or under one: only the
    /// outermost leaving box plays an exit, and what leaves inside it goes
    /// as part of it.
    ExitWhileLeaving(ObjectRef),
    /// The exit's definition loops or ping-pongs: it would never end, and
    /// the box would never go.
    ExitLoops,
    /// The exit's target in slot `slot` is not the dropped box or under it.
    /// What an exit keys goes with the box.
    ExitTargetOutside {
        slot: u32,
    },
    /// The batch would remove the two sides of a reference at different
    /// times: `holder` (its machine id, or its table index when it was
    /// loaded), of kind `holder_kind`, names `named` by `property` as
    /// `DropCutsReference` reads it, and the two are in different removals.
    /// A batch removes in units, each at its own time: its plain drops
    /// together, now; each box it starts leaving, when that exit ends; each
    /// box already leaving, when its exit ends or a drop of a box above it
    /// takes it. Which goes first is not known at the batch, and either
    /// order would leave one side holding the other gone. `instead` is what
    /// the caller does instead.
    ExitSplitsReference {
        holder: ObjectRef,
        holder_kind: u16,
        property: u16,
        named: ObjectRef,
        instead: &'static str,
    },
    /// A LinearAnimation definition has more than one AnimationFollow part.
    DuplicateFollow,
    /// `animationId` or `sourceId` was set on a command-route AnimationFollow
    /// definition part (both are supplied by structure and `PlayFollow`/`BindSource`).
    FollowDefinitionPropertyNotSettable {
        property: u16,
    },
    /// A command-route AnimationFollow part has `rangeStart == rangeEnd`.
    FollowRangeEmpty,
    /// Plain `Play` or a `Drop` exit named a definition carrying a follow part.
    FollowDefinitionRequiresPlayFollow,
    /// `PlayFollow` named a definition without a follow part.
    DefinitionHasNoFollow,
    /// `PlayFollow` or `BindSource` was called on an instance that is not CSS mode.
    NotCssMode,
    /// `PlayFollow` or `BindSource` named a non-none source that is not a supported
    /// follow source kind (`ScrollConstraint`).
    NotAFollowSource {
        source: ObjectRef,
        kind: u16,
    },
    /// `BindSource` named a motion that is not a live follow motion.
    NotAFollowMotion(CommandId),
    /// The part of `kind` belongs to the latest part of the level above it,
    /// which is of `owner` kind and cannot hold it: a one-dimensional blend
    /// animation belongs to a one-dimensional blend state, a direct one to a
    /// direct blend state.
    OwnerOfWrongKind {
        kind: u16,
        owner: u16,
    },
    /// A layer is made with no entry state, where every layer starts.
    NoEntryState,
    /// A transition's `stateToId` is not the index of a state of its layer.
    StateOutOfRange {
        state: u32,
    },
    /// A state hold (`isHold`) breaks one of its rules.
    InvalidHold {
        rule: &'static str,
    },
    /// The part's `inputId` is not the index of an input of its machine.
    NoSuchInput {
        input: u32,
    },
    /// The part's `inputId` is the index of an input of another kind than
    /// the one it reads.
    InputOfWrongKind {
        input: u32,
    },
    /// `Input` or `Fire` names a motion that is a LinearAnimation, which has
    /// no inputs.
    NotAnAnimator(CommandId),
    /// `Bind`, `Input` or `Fire` names a motion that ended.
    NotPlaying(CommandId),
    /// `Input` or `Fire` names no input of the animator's machine.
    NotAnInput(CommandId),
    /// `Input` names a trigger, or gives a value of the other kind (a bool
    /// input takes a bool, a number input a number); or `Fire` names an
    /// input that is not a trigger.
    WrongInputKind(CommandId),
    /// `Input` gives a number input a number that is not a number or is
    /// infinite.
    InputNotFinite(CommandId),
    /// A machine is made with more layers than its instance counts
    /// (`state_machine_importer::MAX_LAYERS`), as a file's is refused at
    /// import. Named at the first layer past the bound.
    TooManyLayers,
    /// A script input is created under something other than a
    /// `ScriptedDrawable`.
    ParentNotScriptedDrawable(ObjectRef),
    /// A `ScriptedDrawable` is created in a batch without a `Set` of
    /// `scriptAssetId` naming a `ScriptAsset` in the file.
    MissingScriptAsset,
    /// A `ScriptInputImage` names an asset in the file that is not an
    /// `ImageAsset`.
    AssetNotImage {
        property: u16,
        name: String,
    },
    /// A `ScriptInputVideo` names an asset in the file that is not a
    /// `VideoAsset`.
    AssetNotVideo {
        property: u16,
        name: String,
    },
    /// Only a layout box (other than the artboard) or a played motion can be
    /// put to sleep or woken.
    SleepNotLayoutBox(ObjectRef),
    /// The artboard itself cannot be put to sleep.
    SleepRoot,
    /// A `BeginFlights` or `EndFlights` command cannot apply on this target or
    /// with these objects.
    InvalidFlight(&'static str),
}

/// What a caller does instead of a batch refused as `ExitSplitsReference`.
pub const INSTEAD_OF_AN_EXIT_SPLITTING_A_REFERENCE: &str =
    "give one exit to a box that holds both sides, or drop both at once";

/// What a caller does instead of a move or drop refused as `ShapeAboveBox`.
pub const INSTEAD_OF_A_BOX_UNDER_A_SHAPE: &str = "drop the nearest box above the shape, \
     which takes the shape with it, and create the content again in its new place (UNIV-7831)";

/// What a caller does instead of a move refused as `MoveOutsideLayout`.
pub const INSTEAD_OF_A_MOVE_OUTSIDE_LAYOUT: &str =
    "drop the box and create it again in its new place (UNIV-7833)";

impl std::fmt::Display for BatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "command {}: {:?}", self.command, self.problem)
    }
}

impl std::error::Error for BatchError {}

/// What a batch did: its receipt. Only `apply_commands` makes one, from what
/// the batch did. A refused batch, and a batch that fails midway, answer an
/// error instead and move no revision.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchApplied {
    /// The command ids of the objects created, in batch order, the parts of
    /// motion definitions among them.
    pub created: Vec<CommandId>,
    /// Every object the batch took out of the table, in table order: each
    /// dropped element with everything under it. Each is named as a command
    /// names it: by its loaded table index, or by the id it was created
    /// with.
    pub dropped: Vec<ObjectRef>,
    /// The boxes the batch moved, in batch order, each as its `Move` named
    /// it. A move that leaves a box where it was is not listed.
    pub moved: Vec<ObjectRef>,
    /// The instance's tree revision after the batch. A batch that creates,
    /// drops or moves anything, or starts an exit, moves it by one; a batch
    /// of sets leaves it.
    pub revision: u64,
    /// Whether the derived lists were rebuilt: the batch created, dropped
    /// or moved anything, set a property of the `Tree` class (a box's
    /// `clip`), or started a motion or an exit. A batch of other sets does
    /// not rebuild.
    pub rebuilt: bool,
    /// How many `Set`s on objects that existed before the batch changed a
    /// value: a `Set` of the value a property already holds changes
    /// nothing; inside an instance a live move carries, a number or a color
    /// counts when where it eases to moved.
    pub written: usize,
    /// The motions the batch started, in batch order.
    pub played: Vec<CommandId>,
    /// The motions the batch stopped with `End`, in batch order.
    pub ended: Vec<CommandId>,
    /// The removed objects themselves (each reads as gone), in the order of
    /// `dropped`, for the crate's own indexes of this instance's objects to
    /// prune by.
    pub(crate) removed: Vec<CoreHandle>,
    /// Whether any `BindSource` command ran in this batch, so a driver round
    /// settles and seeks the newly bound follow source on this frame.
    pub(crate) source_rebound: bool,
}

/// What commands applied to one instance keep.
type FollowingMachineWeak = std::rc::Weak<
    std::cell::RefCell<
        crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
    >,
>;

struct FollowingMachine {
    machine: FollowingMachineWeak,
    sources: Option<crate::mechanical_port::source::animation::state_machine_instance::TreeSources>,
}

#[derive(Default)]
pub(super) struct CommandTree {
    /// Each live object created by command: its handle and table slot.
    pub(super) ids: HashMap<CommandId, (CoreHandle, usize)>,
    /// The highest id given, by a `Create` or a `Play`: all the instance
    /// keeps of the ids it gave.
    pub(super) mark: IdMark,
    /// The table's length when the first batch came. Slots below it belong
    /// to the loaded file. No slot is given twice: a created object takes a
    /// slot past every slot the table has had.
    pub(super) loaded_len: usize,
    /// Moves by one with each batch that creates, drops or moves anything,
    /// or starts an exit.
    revision: u64,
    /// The motion definitions made by command, the motions playing and the
    /// exits.
    motions: artboard_motions::Motions,
    /// Our layer (UNIV-7604, stage 8): the layout boxes currently put to sleep
    /// by `Command::Sleep`, kept in sync with `LayoutComponent::is_sleeping`.
    sleeping_roots: HashSet<CoreHandle>,
    /// Our layer (UNIV-8082, UNIV-8096): per-machine `TreeSources` for state
    /// machine instances that have followed a batch on this artboard. Machine
    /// discovery itself comes from `ArtboardDirtyState::bound_machines`.
    following_machines: Vec<FollowingMachine>,
    /// Our layer (UNIV-8082): text styles served to a machine before its first
    /// command batch on a CSS-mode or command-built artboard, where
    /// `push_served_hit` may not have created a hit yet. Never populated for a
    /// non-CSS Rive-made file with no command batch.
    served_styles: Vec<(
        FollowingMachineWeak,
        CoreHandle,
        crate::mechanical_port::source::text::text_style_reference::TextStyleReferenceWeak,
    )>,
}

impl CommandTree {
    pub(super) fn record_served_style(
        &mut self,
        machine: FollowingMachineWeak,
        text: CoreHandle,
        style: crate::mechanical_port::source::text::text_style_reference::TextStyleReferenceWeak,
    ) {
        self.following_machines
            .retain(|known| known.machine.strong_count() > 0);
        if let Some(entry) = self
            .following_machines
            .iter_mut()
            .find(|known| known.machine.ptr_eq(&machine))
            && let Some(sources) = entry.sources.as_mut()
        {
            sources.served.push((text, style));
            return;
        }
        self.served_styles
            .retain(|(known, _, _)| known.strong_count() > 0);
        self.served_styles.push((machine, text, style));
    }

    pub(super) fn take_served_styles(
        &mut self,
        machine: &FollowingMachineWeak,
    ) -> Vec<(
        CoreHandle,
        crate::mechanical_port::source::text::text_style_reference::TextStyleReferenceWeak,
    )> {
        let mut taken = Vec::new();
        let mut keep = Vec::new();
        for (known, text, style) in std::mem::take(&mut self.served_styles) {
            if known.strong_count() == 0 {
                continue;
            }
            if known.ptr_eq(machine) {
                taken.push((text, style));
            } else {
                keep.push((known, text, style));
            }
        }
        self.served_styles = keep;
        taken
    }

    pub(super) fn forget_machine(
        &mut self,
        machine: &FollowingMachineWeak,
    ) -> Option<crate::mechanical_port::source::animation::state_machine_instance::TreeSources>
    {
        let mut removed = None;
        let mut keep = Vec::with_capacity(self.following_machines.len());
        for mut known in std::mem::take(&mut self.following_machines) {
            if known.machine.ptr_eq(machine) {
                removed = known.sources.take();
            } else if known.machine.strong_count() > 0 {
                keep.push(known);
            }
        }
        self.following_machines = keep;
        self.served_styles
            .retain(|(known, _, _)| known.strong_count() > 0 && !known.ptr_eq(machine));
        removed
    }

    pub(super) fn set_machine_sources(
        &mut self,
        machine: FollowingMachineWeak,
        sources: Option<
            crate::mechanical_port::source::animation::state_machine_instance::TreeSources,
        >,
    ) {
        self.following_machines
            .retain(|known| known.machine.strong_count() > 0);
        if let Some(entry) = self
            .following_machines
            .iter_mut()
            .find(|known| known.machine.ptr_eq(&machine))
        {
            entry.sources = sources;
        } else if sources.is_some() {
            self.following_machines
                .push(FollowingMachine { machine, sources });
        }
    }

    pub(super) fn machine_sources(
        &self,
        machine: &FollowingMachineWeak,
    ) -> Option<&crate::mechanical_port::source::animation::state_machine_instance::TreeSources>
    {
        self.following_machines
            .iter()
            .find(|known| known.machine.ptr_eq(machine))
            .and_then(|known| known.sources.as_ref())
    }

    pub(super) fn machine_sources_mut(
        &mut self,
        machine: &FollowingMachineWeak,
    ) -> Option<&mut crate::mechanical_port::source::animation::state_machine_instance::TreeSources>
    {
        self.following_machines
            .iter_mut()
            .find(|known| known.machine.ptr_eq(machine))
            .and_then(|known| known.sources.as_mut())
    }

    pub(super) fn take_machine_sources(
        &mut self,
        machine: &std::rc::Rc<
            std::cell::RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
    ) -> Option<crate::mechanical_port::source::animation::state_machine_instance::TreeSources>
    {
        self.following_machines
            .retain(|known| known.machine.strong_count() > 0);
        let weak = std::rc::Rc::downgrade(machine);
        self.following_machines
            .iter_mut()
            .find(|known| known.machine.ptr_eq(&weak))
            .and_then(|known| known.sources.take())
    }

    pub(super) fn put_machine_sources(
        &mut self,
        machine: &std::rc::Rc<
            std::cell::RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
        sources: Option<
            crate::mechanical_port::source::animation::state_machine_instance::TreeSources,
        >,
    ) {
        self.following_machines
            .retain(|known| known.machine.strong_count() > 0);
        let weak = std::rc::Rc::downgrade(machine);
        if let Some(entry) = self
            .following_machines
            .iter_mut()
            .find(|known| known.machine.ptr_eq(&weak))
        {
            entry.sources = sources;
        } else if sources.is_some() {
            self.following_machines.push(FollowingMachine {
                machine: weak,
                sources,
            });
        }
    }
    /// Whether the exit owner's index of leaving roots is not empty: some
    /// box of this instance is leaving. A gate; whether a given box is
    /// leaving is its flag (`LayoutComponent::is_within_leaving`).
    pub(super) fn has_exits(&self) -> bool {
        self.motions.has_exits()
    }

    /// Our layer (UNIV-7604, stage 8): whether any layout box of this instance
    /// is currently put to sleep by `Command::Sleep`.
    pub(super) fn has_sleeping(&self) -> bool {
        !self.sleeping_roots.is_empty()
    }

    /// Snapshot of currently sleeping layout-box roots for O(N) memoized scans.
    pub(super) fn sleeping_roots_cloned(&self) -> HashSet<CoreHandle> {
        self.sleeping_roots.clone()
    }

    /// Update `element`'s sleeping flag and `sleeping_roots` together. Returns
    /// whether the box's sleeping flag changed.
    pub(super) fn set_sleeping_root(
        &mut self,
        element: CoreHandle,
        asleep: bool,
        objects: &[Option<CoreHandle>],
    ) -> bool {
        let changed = element
            .with_mut(|object| {
                let layout = object.as_layout_component_mut()?;
                let was = layout.is_sleeping();
                if was == asleep {
                    return Some(false);
                }
                layout.set_sleeping(asleep);
                Some(true)
            })
            .flatten()
            .unwrap_or(false);
        if asleep {
            self.sleeping_roots.insert(element);
        } else {
            self.sleeping_roots.remove(&element);
        }
        debug_assert!(
            self.sleeping_agrees(objects),
            "the sleeping flags and sleeping_roots disagree"
        );
        changed
    }

    /// Drop any retired handles from `sleeping_roots` after `apply_drops`.
    pub(super) fn prune_dropped_sleeping(&mut self, objects: &[Option<CoreHandle>]) {
        self.sleeping_roots.retain(CoreHandle::is_alive);
        debug_assert!(
            self.sleeping_agrees(objects),
            "the sleeping flags and sleeping_roots disagree"
        );
    }

    fn sleeping_agrees(&self, objects: &[Option<CoreHandle>]) -> bool {
        let live_ok = self.sleeping_roots.iter().all(CoreHandle::is_alive);
        let flagged: HashSet<CoreHandle> = objects
            .iter()
            .flatten()
            .filter(|object| !object.is_type_of(ArtboardBase::TYPE_KEY))
            .filter(|object| LayoutComponent::is_sleeping_box(object))
            .cloned()
            .collect();
        live_ok && flagged == self.sleeping_roots
    }

    /// O(1) lookup of whether any active exit owns `(target, property_key)`
    /// (UNIV-8055, UNIV-8247).
    pub(super) fn exit_owns_property(&self, target: &CoreHandle, property_key: u32) -> bool {
        self.motions.exit_owns_property(target, property_key)
    }

    /// The leaving roots, from the exit owner: each box that is itself
    /// leaving, outermost or not, until it is dropped. What is in one is
    /// found from them (`CommandTree::objects_within`).
    pub(super) fn leaving_roots(&self) -> Vec<CoreHandle> {
        self.motions.leaving_roots()
    }

    /// Outermost leaving roots in `dirty`, from the exit owner, with their
    /// frozen layout state (UNIV-7799).
    pub(super) fn leaving_layout_roots(
        &self,
        dirty: &HashSet<CoreHandle>,
    ) -> Vec<(
        CoreHandle,
        crate::mechanical_port::source::layout::layout_tree::LeavingLayoutState,
    )> {
        self.motions.leaving_layout_roots(dirty)
    }
}

/// The highest id given on one instance, by a `Create` (an object or a part
/// of a motion's definition) or a `Play` (a motion); none before the first.
/// Ids given on an instance increase, batch to batch and in command order
/// within a batch, so this one number is all the instance keeps of the ids
/// it gave: every id live or dropped is at or below it, and an id is never
/// given twice. A gap above the mark means nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct IdMark(Option<CommandId>);

impl IdMark {
    /// Give `id`: refused unless it is above the mark, which then moves to
    /// it. The one rule every id a batch gives is held to.
    pub(super) fn give(&mut self, id: CommandId) -> Result<(), BatchProblem> {
        match self.0 {
            Some(mark) if id <= mark => Err(BatchProblem::IdNotAboveMark { id, mark }),
            _ => {
                self.0 = Some(id);
                Ok(())
            }
        }
    }

    /// Whether a later `Create` could still be given `id`: the same judge as
    /// `give`, without advancing the mark.
    pub(super) fn accepts(mut self, id: CommandId) -> bool {
        self.give(id).is_ok()
    }

    /// The highest id given, if any was.
    pub(super) fn highest(self) -> Option<CommandId> {
        self.0
    }
}

/// The name a command gives the object at table `slot`: its index while the
/// slot is the loaded file's (below `loaded_len`), otherwise the id its
/// `Create` gave it (`id`). The one rule a drop's receipt and a press report
/// name an object by.
fn command_name(
    slot: usize,
    loaded_len: usize,
    id: impl FnOnce() -> Option<CommandId>,
) -> Option<ObjectRef> {
    if slot < loaded_len {
        Some(ObjectRef::Loaded(slot as u32))
    } else {
        id().map(ObjectRef::Id)
    }
}

/// The value written to a stored id that names a slot a drop emptied: it
/// names no object, as the empty slot did.
pub(super) const MISSING_ID: u32 = u32::MAX;

/// Properties that name an object of the artboard by its table index. Other
/// properties the schema declares as ids name an asset, an artboard, a
/// view model, an animation or an input by their own index, and take a
/// plain number.
const TABLE_ID_PROPERTIES: &[&str] = &[
    "styleId",
    "sourceId",
    "drawableId",
    "drawTargetId",
    "scrollConstraintId",
    "targetId",
    "boneId",
    "runId",
    "handleSourceId",
    "activeComponentId",
    "interpolatorId",
    "objectId",
    "nestedInputId",
    "eventId",
];

/// Properties named in `TABLE_ID_PROPERTIES` that do not name an object of
/// the table on these kinds: a keyed object made by command names its
/// target by slot, a number into the targets each `Play` gives.
const NOT_TABLE_IDS: &[(&str, &str)] = &[("KeyedObject", "objectId")];

/// Id properties with names other than those in `TABLE_ID_PROPERTIES` that
/// name an object of the table: an id key frame's value, which it writes
/// into an id property of its target.
const MORE_TABLE_IDS: &[(&str, &str)] = &[("KeyFrameId", "value")];

/// How a kind reads a table-id property once its object is attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdRead {
    /// Resolved from the stored id at each use: an emptied slot reads as no
    /// object, and a new value is read at the next use.
    AtEachUse,
    /// Resolved again by the property's change callback; between changes
    /// the object keeps the handle it resolved.
    WhenSet,
    /// Resolved from the stored id at each use, so a drop of the named object
    /// leaves the link unconnected; not settable on an existing object.
    AtEachUseReadOnly,
}

impl IdRead {
    /// Whether a drop of the named object may cut this reference without
    /// refusing the batch (the holder reads the emptied slot as absent at each
    /// use).
    pub(super) fn may_be_cut_by_drop(self) -> bool {
        matches!(self, Self::AtEachUse | Self::AtEachUseReadOnly)
    }

    /// Whether a `Set` on an existing object may write this property.
    pub(super) fn settable_when_attached(self) -> bool {
        matches!(self, Self::AtEachUse | Self::WhenSet)
    }
}

/// The table-id properties a kind reads again after its object is
/// attached. Every other one in `TABLE_ID_PROPERTIES` is resolved once,
/// when the object is attached, into a handle the object keeps:
/// LayoutComponent `styleId`, ClippingShape and LayerMask
/// `sourceId`, DrawTarget `drawableId`, ScrollBarConstraint
/// `scrollConstraintId`, TargetedConstraint, TextTargetModifier and
/// TargetEffect `targetId`, Tendon `boneId`, TextModifierRange `runId`,
/// Joystick `handleSourceId`, LayoutComponentStyle `interpolatorId`, and the
/// ids of kinds that are refused. A drop that would leave such a handle
/// naming a dropped object is refused (`DropCutsReference`).
const IDS_READ_AGAIN: &[(&str, &str, IdRead)] = &[
    // Solo::active_component resolves it at each use.
    ("Solo", "activeComponentId", IdRead::AtEachUse),
    // DrawRules::draw_target_id_changed resolves it again.
    ("DrawRules", "drawTargetId", IdRead::WhenSet),
    // TextValueRun::style_id_changed resolves it again (resolve_style) and
    // marks its text's shape dirty.
    ("TextValueRun", "styleId", IdRead::WhenSet),
    // Artboard::advance_follows_handle resolves AnimationFollow.sourceId from
    // the object table at each advance, so dropping the source leaves the link
    // unconnected; existing scene-file records do not take Set writes.
    ("AnimationFollow", "sourceId", IdRead::AtEachUseReadOnly),
];

/// Table-id properties whose kind, when attached, registers itself on the
/// object the property names, in a way no drop and no failed batch takes
/// back. Such an object and the one it names are made together and dropped
/// together.
const REGISTERS_ON_NAMED: &[(&str, &str)] = &[
    // TargetEffect::on_added_clean: GroupEffect::add_target_effect and
    // add_path_provider.
    ("TargetEffect", "targetId"),
];

/// How `kind` reads table-id `property` after attach, when it reads it
/// again at all.
pub(super) fn id_read_again(kind: u16, property: u16) -> Option<IdRead> {
    let definition = nuxie_schema::definition_by_type_key(kind)?;
    let name = schema_property(kind, property)?.name;
    IDS_READ_AGAIN
        .iter()
        .find(|(owner, read, _)| definition.is_a(owner) && *read == name)
        .map(|(_, _, how)| *how)
}

/// Properties other than table ids that a kind reads only when its object
/// is attached, among them indexes into lists other than the object table
/// (animations, an n-slicer's patches). On an object created in the batch they are written before
/// it is attached and take effect; on one that existed, nothing reads them
/// again.
const READ_WHEN_ATTACHED: &[(&str, &str)] = &[
    // ScrollConstraint::on_added_clean decides the scroll mode from them;
    // a viewport in CSS mode ignores a later change.
    ("ScrollConstraint", "virtualize"),
    ("ScrollConstraint", "infinite"),
    // Joystick::on_added_clean takes its x and y animations by index and
    // makes their instances.
    ("Joystick", "xId"),
    ("Joystick", "yId"),
    // NSlicerTileMode::on_added_dirty registers its patch and style on its
    // n-slicer.
    ("NSlicerTileMode", "patchIndex"),
    ("NSlicerTileMode", "style"),
    // IKConstraint::on_added_clean walks parentBoneCount bones up from its
    // parent once and keeps that chain (src/constraints/ik_constraint.cpp:
    // 23-74 at the pin).
    ("IKConstraint", "parentBoneCount"),
    // Skin::on_added_dirty copies the bind matrix into its world transform
    // (src/bones/skin.cpp:16-28 at the pin).
    ("Skin", "xx"),
    ("Skin", "yx"),
    ("Skin", "xy"),
    ("Skin", "yy"),
    ("Skin", "tx"),
    ("Skin", "ty"),
    // Tendon::on_added_dirty inverts the bind matrix once and keeps the
    // inverse (src/bones/tendon.cpp:8-23 at the pin).
    ("Tendon", "xx"),
    ("Tendon", "yx"),
    ("Tendon", "xy"),
    ("Tendon", "yy"),
    ("Tendon", "tx"),
    ("Tendon", "ty"),
    // A created ScrollConstraint takes a clone of the physics `physicsId`
    // names before it is attached (`physics_named`), as import clones it;
    // a loaded one runs the clone it took, and a fresh one would drop the
    // state that holds (a velocity, a spring in flight).
    ("ScrollConstraint", "physicsId"),
    // AnimationFollow links are fixed at setup in a scene file and fixed
    // definition parts on the command route.
    ("AnimationFollow", "animationId"),
    ("AnimationFollow", "axis"),
    ("AnimationFollow", "rangeUnit"),
    ("AnimationFollow", "rangeStart"),
    ("AnimationFollow", "rangeEnd"),
    // Video starting attributes are read when the video is constructed;
    // changing them on a live Video is refused (UNIV-8236).
    ("Video", "autoplay"),
    ("Video", "priority"),
    ("Video", "audioPolicy"),
    ("Video", "readiness"),
    ("Video", "reentry"),
    ("Video", "captions"),
    ("Video", "drawnByScript"),
];

/// Properties read at each use whose change nothing reports: the kind has
/// no change callback for them (none at the pin either), so a change marks
/// nothing dirty and a drawn instance keeps what it drew until something
/// else dirties it. On an object created in the batch they are written
/// before it is attached and take effect; on one that existed, a `Set` is
/// refused (`NoChangeCallback`).
const NO_CHANGE_CALLBACK: &[(&str, &str)] = &[
    // Read by the path's update (`PathCells::authored_flags`, the hidden
    // flag), which only path dirt starts.
    ("Path", "pathFlags"),
    // Read by the path's update, which only path dirt starts.
    ("PointsCommonPath", "isClosed"),
    // Read by the skin's deform of each vertex, which only skin dirt
    // starts.
    ("Weight", "values"),
    ("Weight", "indices"),
    ("CubicWeight", "inValues"),
    ("CubicWeight", "inIndices"),
    ("CubicWeight", "outValues"),
    ("CubicWeight", "outIndices"),
];

/// Properties read only when the file loads: by the kind's `import`, which
/// a created object never runs, or by a pass over the loaded file. A value
/// written by command, on a created object or an existing one, is never
/// read.
pub(super) const READ_AT_LOAD: &[(&str, &str)] = &[];

/// The blend modes `Drawable::blend_mode` and a shape paint's blend mode
/// read: source over, additive, and screen through luminosity.
const BLEND_MODES: &[RangeInclusive<u32>] = &[3..=3, 12..=12, 14..=28];

/// The blend modes a shape paint takes: those of `BLEND_MODES`, and 127,
/// its parent's (`ShapePaint::inherits_blend_mode`, the paint's default).
const PAINT_BLEND_MODES: &[RangeInclusive<u32>] = &[3..=3, 12..=12, 14..=28, 127..=127];

/// Whole-number properties whose readers take only some values, by
/// property key, with the values each takes. Each is turned into an enum
/// by a reader that panics on any other value. A value outside these is
/// refused (`ValueOutOfRange`) on any object. A count a reader can hold
/// for a file and a batch alike is held there instead (a polygon's points,
/// `polygon::MAX_POINTS`).
const ACCEPTED_VALUES: &[(u16, &[RangeInclusive<u32>])] = &[
    // Drawable::blend_mode.
    (DrawableBase::BLEND_MODE_VALUE_PROPERTY_KEY, BLEND_MODES),
    // shape_paint.rs, the paint's blend mode.
    (
        ShapePaintBase::BLEND_MODE_VALUE_PROPERTY_KEY,
        PAINT_BLEND_MODES,
    ),
    // StrokeCap and StrokeJoin: butt, round, square; miter, round, bevel.
    (StrokeBase::CAP_PROPERTY_KEY, &[0..=2]),
    (StrokeBase::JOIN_PROPERTY_KEY, &[0..=2]),
    // ClippingShape::update: non-zero, even-odd, clockwise.
    (ClippingShapeBase::FILL_RULE_PROPERTY_KEY, &[0..=2]),
    // DrawTarget::placement: before, after.
    (DrawTargetBase::PLACEMENT_VALUE_PROPERTY_KEY, &[0..=1]),
    // NestedArtboardLeaf's fit: fill through layout.
    (NestedArtboardLeafBase::FIT_PROPERTY_KEY, &[0..=7]),
    // The renderer's image sampler: clamp, repeat, mirror; bilinear,
    // nearest.
    (ImageBase::SAMPLER_WRAP_X_PROPERTY_KEY, &[0..=2]),
    (ImageBase::SAMPLER_WRAP_Y_PROPERTY_KEY, &[0..=2]),
    (ImageBase::SAMPLER_FILTER_PROPERTY_KEY, &[0..=1]),
    (PaintImageBase::IMAGE_SAMPLER_WRAP_X_PROPERTY_KEY, &[0..=2]),
    (PaintImageBase::IMAGE_SAMPLER_WRAP_Y_PROPERTY_KEY, &[0..=2]),
    (PaintImageBase::IMAGE_SAMPLER_FILTER_PROPERTY_KEY, &[0..=1]),
    // layout_enums.rs and YGPositionType, read by LayoutComponentStyle.
    (
        LayoutComponentStyleBase::ANIMATION_STYLE_TYPE_PROPERTY_KEY,
        &[0..=2],
    ),
    (
        LayoutComponentStyleBase::INTERPOLATION_TYPE_PROPERTY_KEY,
        &[0..=4],
    ),
    (
        LayoutComponentStyleBase::LAYOUT_ALIGNMENT_TYPE_PROPERTY_KEY,
        &[0..=11],
    ),
    (
        LayoutComponentStyleBase::POSITION_TYPE_VALUE_PROPERTY_KEY,
        &[0..=2],
    ),
    (
        LayoutSizingStyleBase::LAYOUT_WIDTH_SCALE_TYPE_PROPERTY_KEY,
        &[0..=2],
    ),
    (
        LayoutSizingStyleBase::LAYOUT_HEIGHT_SCALE_TYPE_PROPERTY_KEY,
        &[0..=2],
    ),
    // Loop: one shot, loop, ping-pong. A batch gives only these three. A
    // file may give any other value, and the reader plays it as a one-shot
    // (`LinearAnimationCells::global_to_local_seconds`; upstream reaches
    // unreachable there, linear_animation.cpp:222).
    (LinearAnimationBase::LOOP_VALUE_PROPERTY_KEY, &[0..=2]),
    // AnimationFollow: axis (0 y, 1 x) and rangeUnit (0 points, 1 fraction).
    (crate::animation_follow::AXIS_PROPERTY_KEY, &[0..=1]),
    (crate::animation_follow::RANGE_UNIT_PROPERTY_KEY, &[0..=1]),
    // DragSource: axis (0 y, 1 x).
    (crate::drag_source::AXIS_PROPERTY_KEY, &[0..=1]),
    // A frame rate of 0 is not listed here: it is refused by the judge the
    // reader holds on (`LinearAnimationCells::hold`), which the batch asks
    // of the animation once its sets are read (`MotionPlan::check_timing`).
    // TransitionValueCondition::op: equal through greater than.
    (
        TransitionValueConditionBase::OP_VALUE_PROPERTY_KEY,
        &[0..=5],
    ),
    // DirectBlendSource: an input or the mix value. A data bind (2) is not
    // taken: an animator has no data binds, and its blend would never mix.
    (
        BlendAnimationDirectBase::BLEND_SOURCE_PROPERTY_KEY,
        &[0..=1],
    ),
    // StateMachineFireAction::occursValue: AtStart (0) or AtEnd (1).
    (
        StateMachineFireActionBase::OCCURS_VALUE_PROPERTY_KEY,
        &[0..=1],
    ),
    // LiveFlight::sizeMode: 0 scaled, 1 laid out at the flight size.
    (crate::live_move::records::RECORD_SIZE_MODE, &[0..=1]),
];

/// Whether a whole-number `value` is one `property` takes, or a number value
/// meets a property's lower bound (`DragSource.travel >= 0`).
pub(super) fn value_accepted(property: u16, value: &CommandValue) -> bool {
    match value {
        CommandValue::Unsigned(value) => whole_number_accepted(property, *value),
        CommandValue::Number(value) if property == crate::drag_source::TRAVEL_PROPERTY_KEY => {
            *value >= 0.0
        }
        _ => true,
    }
}

/// Whether `value` is one the readers of `property` take (`ACCEPTED_VALUES`),
/// for a batch's `Set` and a driver's unsigned write alike.
pub(crate) fn whole_number_accepted(property: u16, value: u32) -> bool {
    ACCEPTED_VALUES
        .iter()
        .find(|(key, _)| *key == property)
        .is_none_or(|(_, ranges)| ranges.iter().any(|range| range.contains(&value)))
}

/// Whether `property` of `kind` is listed in `list`.
pub(super) fn listed(list: &[(&str, &str)], kind: u16, property: u16) -> bool {
    let (Some(definition), Some(property)) = (
        nuxie_schema::definition_by_type_key(kind),
        schema_property(kind, property),
    ) else {
        return false;
    };
    list.iter()
        .any(|(owner, name)| definition.is_a(owner) && *name == property.name)
}

/// Whether a `Set` of `property` on an existing object of `kind` is
/// refused: a property its kind reads only when attached, a table id it
/// resolves then or one in `READ_WHEN_ATTACHED`.
pub(super) fn resolved_only_at_attach(kind: u16, property: u16) -> bool {
    (is_table_id(kind, property)
        && !id_read_again(kind, property).is_some_and(IdRead::settable_when_attached))
        || listed(READ_WHEN_ATTACHED, kind, property)
}

/// Whether a `Set` of `property` on an existing object of `kind` is
/// refused because no change callback reports it (`NO_CHANGE_CALLBACK`).
pub(super) fn no_change_callback(kind: u16, property: u16) -> bool {
    listed(NO_CHANGE_CALLBACK, kind, property)
}

/// What a `Set` on an object that existed before the batch reaches, which
/// decides what the batch does after it (UNIV-7695).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SetClass {
    /// The object's own value: its setter and change callback bring the
    /// instance up to date, and the batch does not rebuild.
    Value,
    /// What the derived lists hold: the batch rebuilds them, which reads
    /// the value (`Artboard::rebuild_derived_lists`).
    Tree,
}

/// The class of every property a `Set` takes on an object that existed
/// before the batch, by the definition that declares it: one row per
/// definition and class, kept one line each. A property no row names is
/// treated as `Tree`; the table test over the schema
/// (`every_property_a_set_on_an_existing_object_takes_has_a_class`) fails
/// for it, and for a row that names no such property.
///
/// A `Value` property's setter runs a change callback that marks what reads
/// it, as for an animation or a driver writing it; what a batch's set must
/// reach beyond that callback, `Artboard::value_set_reaches` decides (a
/// drawable's `drawableFlags`). A test sets values
/// later, with no rebuild, and compares the frame with the file loaded with
/// them, for every value its scenes show
/// (`a_value_set_later_equals_the_value_created_with`); the values whose
/// setters ran no change callback until UNIV-7695 gave them one are shown
/// the same way in a scene of their own
/// (`a_value_no_callback_reported_set_later_draws_as_one_loaded_with_it`).
/// A `Value` property whose change callback is empty is one every reader
/// reads fresh when it needs it (a paint's `isVisible` at each draw, a
/// component's `name` at each lookup, a custom property's value when asked,
/// a list's `listSource`, which nothing reads). The `Tree` rows after the
/// clip are properties not yet shown current without the rebuild's dirt
/// (UNIV-7738); an animation's or a driver's write of one, which never
/// rebuilds, is as stale as it was.
#[rustfmt::skip]
pub(super) const SET_CLASSES: &[(&str, SetClass, &[&str])] = &[
    ("ArtboardComponentList", SetClass::Value, &["listSource"]),
    ("BitmapCache", SetClass::Value, &["cacheFlags", "resolution"]),
    ("Bone", SetClass::Value, &["length"]),
    ("BoxBorder", SetClass::Value, &["sides", "style"]),
    ("BoxGradient", SetClass::Value, &["angle", "centerXPercent", "centerYPercent", "radiusX", "radiusXPercent", "radiusY", "radiusYPercent", "shape", "size", "toCorner"]),
    ("BoxPaint", SetClass::Value, &["height", "heightPercent", "width", "widthPercent"]),
    ("BoxShadow", SetClass::Value, &["spread"]),
    ("ClippingShape", SetClass::Value, &["fillRule", "isVisible"]),
    ("Component", SetClass::Value, &["name"]),
    ("ComponentOrigin", SetClass::Value, &["originX", "originY"]),
    ("Constraint", SetClass::Value, &["strength"]),
    ("CubicAsymmetricVertex", SetClass::Value, &["inDistance", "outDistance", "rotation"]),
    ("CubicDetachedVertex", SetClass::Value, &["inDistance", "inRotation", "outDistance", "outRotation"]),
    ("CubicMirroredVertex", SetClass::Value, &["distance", "rotation"]),
    ("CustomPropertyBoolean", SetClass::Value, &["propertyValue"]),
    ("CustomPropertyColor", SetClass::Value, &["propertyValue"]),
    ("CustomPropertyEnum", SetClass::Value, &["propertyValue"]),
    ("CustomPropertyNumber", SetClass::Value, &["propertyValue"]),
    ("CustomPropertyString", SetClass::Value, &["propertyValue"]),
    ("CustomPropertyTrigger", SetClass::Value, &["propertyValue"]),
    ("Dash", SetClass::Value, &["length", "lengthIsPercentage"]),
    ("DashPath", SetClass::Value, &["offset", "offsetIsPercentage"]),
    ("DistanceConstraint", SetClass::Value, &["distance", "modeValue"]),
    // No change callback, and none needed: DragSource reads these fresh on
    // drag, lift, and follow sampling.
    ("DragSource", SetClass::Value, &["armedNegative", "armedPositive", "axis", "travel"]),
    ("DraggableConstraint", SetClass::Value, &["directionValue"]),
    ("DrawRules", SetClass::Value, &["drawTargetId"]),
    ("DrawTarget", SetClass::Value, &["placementValue"]),
    ("Drawable", SetClass::Value, &["additiveAmount", "blendModeValue", "drawableFlags"]),
    ("Feather", SetClass::Value, &["inner", "offsetX", "offsetY", "spaceValue", "strength"]),
    ("Fill", SetClass::Value, &["fillRule"]),
    ("FocusData", SetClass::Value, &["edgeBehaviorValue", "focusFlags"]),
    ("FollowPathConstraint", SetClass::Value, &["distance", "orient"]),
    ("GradientStop", SetClass::Value, &["colorValue", "position"]),
    ("GridItemPlacement", SetClass::Value, &["gridColumn", "gridColumnSpan", "gridRow", "gridRowSpan"]),
    ("GridTrack", SetClass::Value, &["collection", "trackMaxType", "trackMaxValue", "trackType", "trackValue"]),
    ("IKConstraint", SetClass::Value, &["invertDirection"]),
    ("Image", SetClass::Value, &["originX", "originY"]),
    ("Joystick", SetClass::Value, &["height", "originX", "originY", "posX", "posY", "width", "x", "y"]),
    ("LayoutComponent", SetClass::Value, &["fractionalHeight", "fractionalWidth", "height", "width"]),
    ("LayoutComponentStyle", SetClass::Value, &["aspectRatio", "borderBottom", "borderBottomUnitsValue", "borderLeft", "borderLeftUnitsValue", "borderRight", "borderRightUnitsValue", "borderTop", "borderTopUnitsValue", "cornerRadiusBL", "cornerRadiusBR", "cornerRadiusTL", "cornerRadiusTR", "directionValue", "flexBasis", "flexDirectionValue", "flexWrapValue", "gapHorizontal", "gapHorizontalUnitsValue", "gapVertical", "gapVerticalUnitsValue", "interpolationTime", "intrinsicallySizedValue", "justifyItemsValue", "layoutAlignmentType", "layoutTypeValue", "linkCornerRadius", "marginBottom", "marginBottomUnitsValue", "marginLeft", "marginLeftUnitsValue", "marginRight", "marginRightUnitsValue", "marginTop", "marginTopUnitsValue", "overflowValue", "paddingBottom", "paddingBottomUnitsValue", "paddingLeft", "paddingLeftUnitsValue", "paddingRight", "paddingRightUnitsValue", "paddingTop", "paddingTopUnitsValue", "positionBottom", "positionBottomUnitsValue", "positionLeft", "positionLeftUnitsValue", "positionRight", "positionRightUnitsValue", "positionTop", "positionTopUnitsValue", "positionTypeValue"]),
    ("LayoutCssStyle", SetClass::Value, &["aboveRank", "alignContent", "alignItems", "alignSelf", "aspectRatio", "borderBottom", "borderLeft", "borderRight", "borderTop", "boxSizing", "columnGap", "columnGapPercent", "direction", "display", "fadeOutside", "flexBasis", "flexBasisKind", "flexBasisPercent", "flexDirection", "flexGrow", "flexShrink", "flexWrap", "flightKey", "gridAutoFlow", "height", "heightKind", "heightPercent", "insetBottom", "insetBottomKind", "insetBottomPercent", "insetLeft", "insetLeftKind", "insetLeftPercent", "insetRight", "insetRightKind", "insetRightPercent", "insetTop", "insetTopKind", "insetTopPercent", "justifyContent", "justifyItems", "justifySelf", "marginBottom", "marginBottomKind", "marginBottomPercent", "marginLeft", "marginLeftKind", "marginLeftPercent", "marginRight", "marginRightKind", "marginRightPercent", "marginTop", "marginTopKind", "marginTopPercent", "maxHeight", "maxHeightKind", "maxHeightPercent", "maxWidth", "maxWidthKind", "maxWidthPercent", "minHeight", "minHeightKind", "minHeightPercent", "minWidth", "minWidthKind", "minWidthPercent", "overflowX", "overflowY", "paddingBottom", "paddingBottomPercent", "paddingLeft", "paddingLeftPercent", "paddingRight", "paddingRightPercent", "paddingTop", "paddingTopPercent", "position", "pressBackgroundColor", "pressOpacity", "pressScale", "radiusBottomLeftPercent", "radiusBottomRightPercent", "radiusTopLeftPercent", "radiusTopRightPercent", "rowGap", "rowGapPercent", "visibility", "width", "widthKind", "widthPercent", "zIndex", "zIndexKind"]),
    ("LayoutNodeStyle", SetClass::Value, &["fractionalHeight", "fractionalWidth", "height", "width"]),
    ("LayoutSizingStyle", SetClass::Value, &["displayValue", "heightUnitsValue", "justifySelfValue", "layoutHeightScaleType", "layoutWidthScaleType", "maxHeight", "maxHeightUnitsValue", "maxWidth", "maxWidthUnitsValue", "minHeight", "minHeightUnitsValue", "minWidth", "minWidthUnitsValue", "widthUnitsValue"]),
    ("LinearGradient", SetClass::Value, &["endX", "endY", "opacity", "startX", "startY", "transformRotation", "transformScaleX", "transformScaleY", "transformX", "transformY"]),
    ("ListFollowPathConstraint", SetClass::Value, &["distanceEnd", "distanceOffset"]),
    ("ListPath", SetClass::Value, &["listSource"]),
    ("NSlicedNode", SetClass::Value, &["height", "width"]),
    ("Node", SetClass::Value, &["x", "y"]),
    ("ParametricPath", SetClass::Value, &["height", "originX", "originY", "width"]),
    ("Path", SetClass::Value, &["isHole"]),
    ("Polygon", SetClass::Value, &["cornerRadius", "points"]),
    // No change callback, and none needed: a driver's write finds its record
    // and reads these then (page_player/transition.rs, `record_for`,
    // `Timing::of`); a running transition keeps the numbers it started with.
    ("PropertyTransition", SetClass::Value, &["delay", "duration", "propertyKey", "reducible"]),
    ("Rectangle", SetClass::Value, &["cornerRadiusBL", "cornerRadiusBR", "cornerRadiusTL", "cornerRadiusTR"]),
    ("RootBone", SetClass::Value, &["x", "y"]),
    ("ScriptInputArtboard", SetClass::Value, &["artboardId"]),
    ("ScriptInputImage", SetClass::Value, &["assetId"]),
    ("ScriptInputVideo", SetClass::Value, &["assetId"]),
    ("ScrollConstraint", SetClass::Value, &["scrollOffsetX", "scrollOffsetY", "virtualizeBuffer"]),
    ("SemanticData", SetClass::Value, &["headingLevel", "hint", "isChecked", "isDisabled", "isHidden", "label", "role", "stateFlags", "traitFlags", "value"]),
    ("ShapePaint", SetClass::Value, &["additiveAmount", "blendModeValue", "isVisible"]),
    ("SolidColor", SetClass::Value, &["colorValue"]),
    ("Solo", SetClass::Value, &["activeComponentId"]),
    ("Star", SetClass::Value, &["innerRadius"]),
    ("StraightVertex", SetClass::Value, &["radius"]),
    ("Stroke", SetClass::Value, &["cap", "join", "position", "thickness", "transformAffectsStroke"]),
    ("Text", SetClass::Value, &["alignValue", "fitFontSizeResizesBox", "height", "originValue", "originX", "originY", "overflowValue", "paragraphSpacing", "sizingValue", "verticalTrimValue", "width", "wordBreakValue"]),
    ("TextFollowPathModifier", SetClass::Value, &["end", "offset", "orient", "radial", "start", "strength"]),
    ("TextModifierGroup", SetClass::Value, &["modifierFlags", "opacity", "originX", "originY", "rotation", "scaleX", "scaleY", "x", "y"]),
    ("TextModifierRange", SetClass::Value, &["clamp", "falloffFrom", "falloffTo", "modeValue", "modifyFrom", "modifyTo", "offset", "strength", "typeValue", "unitsValue"]),
    ("TextStyle", SetClass::Value, &["fontSize", "letterSpacing", "lineHeight"]),
    ("TextStyleAxis", SetClass::Value, &["axisValue", "tag"]),
    ("TextStyleBackground", SetClass::Value, &["cornerRadius"]),
    ("TextStyleCssText", SetClass::Value, &["textTransform", "whiteSpace"]),
    ("TextStyleDecoration", SetClass::Value, &["line"]),
    ("TextValueRun", SetClass::Value, &["styleId", "text"]),
    ("TextVariationModifier", SetClass::Value, &["axisValue"]),
    ("TransformComponent", SetClass::Value, &["rotation", "scaleX", "scaleY"]),
    ("TransformComponentConstraint", SetClass::Value, &["doesCopy", "max", "min", "minMaxSpaceValue", "offset"]),
    ("TransformComponentConstraintY", SetClass::Value, &["doesCopyY", "maxY", "minY"]),
    ("TransformConstraint", SetClass::Value, &["originX", "originY"]),
    ("TransformSpaceConstraint", SetClass::Value, &["destSpaceValue", "sourceSpaceValue"]),
    ("TrimPath", SetClass::Value, &["end", "modeValue", "offset", "start"]),
    ("Vertex", SetClass::Value, &["x", "y"]),
    ("ViewModelInstanceList", SetClass::Value, &["listSource"]),
    ("WorldTransformComponent", SetClass::Value, &["opacity"]),
    // The clip proxy the rebuild puts in the draw list decides whether the
    // box clips (src/artboard.cpp:707-745 at the pin decides it once).
    ("LayoutComponent", SetClass::Tree, &["clip"]),
    // Only a bound state machine instance's derived press groups read
    // `pressable` (animation/press_group.rs): a batch `Set` rebuilds so
    // bound machines derive their tree part again.
    ("LayoutCssStyle", SetClass::Tree, &["pressable"]),
    // The same for a text run's own `pressable` (UNIV-8235).
    ("TextValueRun", SetClass::Tree, &["pressable"]),
    // Not yet shown current without the rebuild (UNIV-7738): no change
    // callback; or an empty one with a reader that keeps what it read
    // (Artboard.viewModelId, ArtboardListMapRule, Image.fit, LayerMask,
    // LayoutSizingStyle.hugUnbounded, NestedArtboard.artboardId,
    // Rectangle.linkCornerRadius, Text.verticalAlignValue,
    // TextStyleFeature.tag, TextStyleGlobal, ViewModelInstance.viewModelId,
    // ViewModelInstanceAsset); or no scene of the set-later test reaches
    // the value on a drawn instance yet.
    ("Artboard", SetClass::Tree, &["defaultStateMachineId", "originX", "originY", "viewModelId"]),
    ("ArtboardComponentListOverride", SetClass::Tree, &["artboardId", "instanceHeight", "instanceHeightScaleType", "instanceHeightUnitsValue", "instanceWidth", "instanceWidthScaleType", "instanceWidthUnitsValue"]),
    ("ArtboardListMapRule", SetClass::Tree, &["artboardId", "viewModelId"]),
    ("AudioEvent", SetClass::Tree, &["assetId"]),
    ("Axis", SetClass::Tree, &["normalized", "offset"]),
    ("BoxGradient", SetClass::Tree, &["centerX", "centerY"]),
    ("CubicInterpolatorComponent", SetClass::Tree, &["x1", "x2", "y1", "y2"]),
    ("CustomProperty", SetClass::Tree, &["nameId"]),
    ("CustomPropertyEnum", SetClass::Tree, &["enumId"]),
    ("ElasticScrollPhysics", SetClass::Tree, &["elasticFactor", "friction", "speedMultiplier"]),
    ("Image", SetClass::Tree, &["alignmentX", "alignmentY", "assetId", "fit", "samplerFilter", "samplerWrapX", "samplerWrapY"]),
    ("Joystick", SetClass::Tree, &["joystickFlags"]),
    ("LayerMask", SetClass::Tree, &["boundsHeight", "boundsWidth", "boundsX", "boundsY", "maskFlags", "resolution"]),
    ("LayoutComponentStyle", SetClass::Tree, &["animationStyleType", "aspectRatioAxisValue", "flexBasisUnitsValue", "interpolationType"]),
    ("LayoutSizingStyle", SetClass::Tree, &["hugUnbounded"]),
    ("LiveFlight", SetClass::Tree, &["cornerBottomLeft", "cornerBottomRight", "cornerTopLeft", "cornerTopRight", "fade", "key", "pathX", "pathY", "progress", "shadowAlpha", "shadowBlue", "shadowBlur", "shadowGreen", "shadowOffsetX", "shadowOffsetY", "shadowRed", "sizeMode"]),
    ("LiveStep", SetClass::Tree, &["flightAnimationId", "fromArtboard", "name", "toArtboard"]),
    ("LiveStepUnit", SetClass::Tree, &["incomingFlightKey", "incomingUnitKey", "outgoingFlightKey", "outgoingUnitKey", "transfers", "zoom"]),
    ("MeshVertex", SetClass::Tree, &["u", "v"]),
    ("NSlicedNode", SetClass::Tree, &["initialHeight", "initialWidth"]),
    ("NestedAnimation", SetClass::Tree, &["animationId"]),
    ("NestedArtboard", SetClass::Tree, &["artboardId", "isPaused", "isStateful", "quantize", "speed"]),
    ("NestedArtboardLayout", SetClass::Tree, &["instanceHeight", "instanceHeightScaleType", "instanceHeightUnitsValue", "instanceWidth", "instanceWidthScaleType", "instanceWidthUnitsValue"]),
    ("NestedArtboardLeaf", SetClass::Tree, &["alignmentX", "alignmentY", "fit", "fitToLayoutParent"]),
    ("NestedBool", SetClass::Tree, &["nestedValue"]),
    ("NestedInput", SetClass::Tree, &["inputId"]),
    ("NestedLinearAnimation", SetClass::Tree, &["mix"]),
    ("NestedNumber", SetClass::Tree, &["nestedValue"]),
    ("NestedRemapAnimation", SetClass::Tree, &["time"]),
    ("NestedSimpleAnimation", SetClass::Tree, &["isPlaying", "speed"]),
    ("OpenUrlEvent", SetClass::Tree, &["targetValue", "url"]),
    ("PaintImage", SetClass::Tree, &["artboardId", "imageAssetId", "imageOffsetX", "imageOffsetY", "imageRotation", "imageSamplerFilter", "imageSamplerWrapX", "imageSamplerWrapY", "imageScaleX", "imageScaleY", "imageSizeMode"]),
    ("Rectangle", SetClass::Tree, &["linkCornerRadius"]),
    ("ScriptedTransition", SetClass::Tree, &["listSource"]),
    ("ScrollBarConstraint", SetClass::Tree, &["autoSize"]),
    ("ScrollConstraint", SetClass::Tree, &["dragMultiplier", "interactive", "physicsTypeValue", "scrollFlags", "snap", "threshold"]),
    ("ScrollPhysics", SetClass::Tree, &["constraintId"]),
    ("Text", SetClass::Tree, &["fitFromBaseline", "textRunListSource", "verticalAlignValue", "wrapValue"]),
    ("TextInput", SetClass::Tree, &["alignValue", "maxCharacters", "maxLines", "multiline", "obscured", "selectAllOnFocus", "selectionRadius", "text", "verticalAlignValue"]),
    ("TextStyle", SetClass::Tree, &["fontAssetId"]),
    ("TextStyleFeature", SetClass::Tree, &["featureValue", "tag"]),
    ("TextStyleGlobal", SetClass::Tree, &["artboardId"]),
    ("TextVariationModifier", SetClass::Tree, &["axisTag"]),
    ("Video", SetClass::Tree, &["duration", "ended", "loop", "loopEnd", "loopStart", "muted", "paused", "playbackRate", "position", "posterAssetId", "state", "volume"]),
    ("ViewModelInstance", SetClass::Tree, &["viewModelId"]),
    ("ViewModelInstanceArtboard", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceAsset", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceBoolean", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceColor", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceEnum", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceNumber", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceString", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceSymbolListIndex", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceTrigger", SetClass::Tree, &["propertyValue"]),
    ("ViewModelInstanceValue", SetClass::Tree, &["viewModelPropertyId"]),
    ("ViewModelInstanceViewModel", SetClass::Tree, &["propertyValue"]),
    // Bindable in a Rive file, with no change callback at the pin: ours marks
    // the constraint dirty, so a bound value shows on the next frame
    // (UNIV-7695; one commit, reverted alone if that ruling changes).
    ("FollowPathConstraint", SetClass::Value, &["offset"]),
    ("TransformComponentConstraint", SetClass::Value, &["copyFactor", "maxValue", "minValue"]),
    ("TransformComponentConstraintY", SetClass::Value, &["copyFactorY", "maxValueY", "minValueY"]),
];

/// The class of a `Set` of `property` on an existing object of `kind`, or
/// None when no row names it.
pub(super) fn set_class(kind: u16, property: u16) -> Option<SetClass> {
    let (declaring, property) = nuxie_schema::property_by_key_in_hierarchy(kind, property)?;
    SET_CLASSES
        .iter()
        .find(|(owner, _, names)| *owner == declaring && names.contains(&property.name))
        .map(|(_, class, _)| *class)
}

/// Whether a `Set` of `property` on an existing object of `kind` passes
/// every rule that does not read its value or the object: it is not the
/// parent, the file carries it, it names no asset, and it is read again
/// after load and attach, with a change callback that reports it.
/// `check_commands` applies the same rules, in its own order.
pub(super) fn settable_on_existing(kind: u16, property: u16) -> bool {
    property != ComponentBase::PARENT_ID_PROPERTY_KEY
        && is_file_property(kind, property)
        && (!names_an_asset(kind, property) || !asset_taken_at_attach(kind))
        && !listed(READ_AT_LOAD, kind, property)
        && !resolved_only_at_attach(kind, property)
        && !no_change_callback(kind, property)
}

/// SemanticData state-flag bitmask passthrough properties accepted by
/// command `Set` (UNIV-8201): `isChecked`, `isDisabled`, and `isHidden`.
/// Each writes its bits of `stateFlags` through `CoreRegistry`'s generated
/// passthrough setter rather than a separate field deserializer.
pub(super) fn is_command_passthrough_property(kind: u16, property: u16) -> bool {
    (kind == SemanticDataBase::TYPE_KEY
        || crate::mechanical_port::source::core::Core::has_ancestor(
            kind,
            SemanticDataBase::TYPE_KEY,
        ))
        && matches!(
            property,
            SemanticDataBase::IS_CHECKED_PROPERTY_KEY
                | SemanticDataBase::IS_DISABLED_PROPERTY_KEY
                | SemanticDataBase::IS_HIDDEN_PROPERTY_KEY
        )
}

/// Whether a batch's `Set` takes `property` on `object` (of `kind`): a
/// property the object supports (`CoreRegistry::object_supports_property`),
/// or one only a batch writes (`is_batch_only_property`).
pub(super) fn batch_sets_property(
    object: &dyn crate::mechanical_port::source::generated::core_registry::CoreRegistryObject,
    kind: u16,
    property: u16,
) -> bool {
    CoreRegistry::object_supports_property(object, property.into())
        || is_batch_only_property(kind, property)
}

/// Our layer (UNIV-8235, UNIV-8236): properties only a batch's `Set` writes,
/// which `CoreRegistry::object_supports_property` leaves out so keyed, bound,
/// and driver writes stay refused: a text run's `pressable` (read when bound
/// machines derive presses after the batch's rebuild) and a `Video`'s starting
/// attributes (`autoplay`, `posterAssetId`, etc., written when creating a
/// `Video` and refused on an existing one via `READ_WHEN_ATTACHED` and
/// `ASSET_TAKEN_AT_ATTACH`).
fn is_batch_only_property(kind: u16, property: u16) -> bool {
    use crate::mechanical_port::source::text::text_value_run::TextValueRun;
    if property == TextValueRun::PRESSABLE_PROPERTY_KEY
        && (kind == TextValueRun::TYPE_KEY
            || crate::mechanical_port::source::core::Core::has_ancestor(
                kind,
                TextValueRun::TYPE_KEY,
            ))
    {
        return true;
    }
    crate::video::properties::starting_field_id(i32::from(property)).is_some()
        && (kind == crate::video::Video::TYPE_KEY
            || crate::mechanical_port::source::core::Core::has_ancestor(
                kind,
                crate::video::Video::TYPE_KEY,
            ))
}

/// Whether a command `Set` can write `property` of `kind`: a property its
/// decoder reads, or an accepted bitmask passthrough
/// (`is_command_passthrough_property`). The others are the runtime's own
/// state or passthroughs not opened to command sets.
pub(super) fn is_file_property(kind: u16, property: u16) -> bool {
    schema_property(kind, property).is_none_or(|property| property.deserializes)
        || is_command_passthrough_property(kind, property)
}

/// Properties that name a file asset by its index in the file, each with
/// the kind of asset it takes. Only import resolves that index into the
/// asset, so a batch names the asset by name (`CommandValue::Asset`) and a
/// number is refused (`NamesAnAsset`).
const ASSET_ID_PROPERTIES: &[(&str, &str, &str)] = &[
    ("TextStyle", "fontAssetId", "FontAsset"),
    // Video extends Image, so match Video's VideoAsset and poster ImageAsset
    // before Image's ImageAsset (UNIV-8236).
    ("Video", "assetId", "VideoAsset"),
    ("Video", "posterAssetId", "ImageAsset"),
    ("Image", "assetId", "ImageAsset"),
    // A scripted drawable (a scripted layout is one) and a scripted path
    // effect run the script asset this names.
    ("ScriptedDrawable", "scriptAssetId", "ScriptAsset"),
    ("ScriptedPathEffect", "scriptAssetId", "ScriptAsset"),
    // Media and artboard script inputs name an ImageAsset, VideoAsset, or
    // Artboard of the file.
    ("ScriptInputArtboard", "artboardId", "Artboard"),
    ("ScriptInputImage", "assetId", "ImageAsset"),
    ("ScriptInputVideo", "assetId", "VideoAsset"),
];

/// Kinds that take the asset they name only when attached (a scripted drawable
/// or path effect its script) and do nothing when that property changes after:
/// on an existing one, a `Set` naming another asset is refused
/// (`ResolvedOnlyAtAttach`). Plain `Image` (`assetId`, UNIV-8019) and `Video`
/// (`assetId` and `posterAssetId`, UNIV-8051) are excluded here so
/// runtime-addressed pictures and videos can bind, rebind, and clear
/// (`CommandValue::Asset("")`) live.
const ASSET_TAKEN_AT_ATTACH: &[&str] = &["ScriptedDrawable", "ScriptedPathEffect"];

/// Whether `property` on `kind` accepts `CommandValue::Asset("")` to clear its
/// bound asset or artboard (leaving its id `u32::MAX`): plain `Image.assetId`
/// (UNIV-8019), `Video.assetId` and `Video.posterAssetId` (UNIV-8051), and
/// `ScriptInputArtboard.artboardId`.
pub(super) fn allows_empty_asset_clear(kind: u16, property: u16) -> bool {
    (kind == crate::mechanical_port::source::generated::shapes::image_base::ImageBase::TYPE_KEY
        && property
            == crate::mechanical_port::source::generated::shapes::image_base::ImageBase::ASSET_ID_PROPERTY_KEY)
        || (kind == crate::video::Video::TYPE_KEY
            && matches!(
                property,
                crate::mechanical_port::source::generated::shapes::image_base::ImageBase::ASSET_ID_PROPERTY_KEY
                    | crate::video::properties::POSTER_ASSET_ID
            ))
        || (kind == ScriptInputArtboardBase::TYPE_KEY
            && property == ScriptInputArtboardBase::ARTBOARD_ID_PROPERTY_KEY)
}

/// Whether an existing object of `kind` keeps the asset it took when
/// attached (`ASSET_TAKEN_AT_ATTACH`).
pub(super) fn asset_taken_at_attach(kind: u16) -> bool {
    nuxie_schema::definition_by_type_key(kind).is_some_and(|definition| {
        ASSET_TAKEN_AT_ATTACH
            .iter()
            .any(|owner| definition.is_a(owner))
    })
}

/// The type key of the asset kind `property` of `kind` names, when it
/// names a file asset.
fn asset_kind_named(kind: u16, property: u16) -> Option<u16> {
    let definition = nuxie_schema::definition_by_type_key(kind)?;
    let property = schema_property(kind, property)?;
    let (_, _, asset) = ASSET_ID_PROPERTIES
        .iter()
        .find(|(owner, name, _)| definition.is_a(owner) && *name == property.name)?;
    nuxie_schema::definition_by_name(asset).map(|asset| asset.type_key.int)
}

/// Whether `property` of `kind` names a file asset.
pub(super) fn names_an_asset(kind: u16, property: u16) -> bool {
    asset_kind_named(kind, property).is_some()
}

/// The asset of the kind `property` of `kind` takes that is named `name` in
/// the file `root` was made from, with its index in the file's assets: the
/// index a file writes for it.
pub(super) fn asset_named(
    root: &CoreHandle,
    kind: u16,
    property: u16,
    name: &str,
) -> Result<(u32, CoreHandle), BatchProblem> {
    use crate::mechanical_port::source::file::AssetLookup;
    let unknown = || BatchProblem::UnknownAsset {
        property,
        name: name.to_owned(),
    };
    let asset_kind = asset_kind_named(kind, property).ok_or_else(unknown)?;
    let file = root
        .with_downcast::<Artboard, _>(Artboard::file)
        .ok_or_else(unknown)?;
    let (lookup, has_other_kind) = file
        .with_file(|file| {
            if asset_kind == ArtboardBase::TYPE_KEY {
                return (file.lookup_artboard_named(name), false);
            }
            let lookup = file.lookup_asset_named(asset_kind, name);
            let has_other_kind = matches!(lookup, AssetLookup::Missing)
                && matches!(
                    kind,
                    crate::script_input_media::ScriptInputImage::TYPE_KEY
                        | crate::script_input_media::ScriptInputVideo::TYPE_KEY
                )
                && file.has_any_asset_named(name);
            (lookup, has_other_kind)
        })
        .ok_or_else(unknown)?;
    match lookup {
        AssetLookup::Found(index, asset) => Ok((index, asset)),
        AssetLookup::Ambiguous => Err(BatchProblem::AmbiguousAsset {
            property,
            name: name.to_owned(),
        }),
        AssetLookup::Missing => {
            if has_other_kind {
                return Err(
                    if kind == crate::script_input_media::ScriptInputImage::TYPE_KEY {
                        BatchProblem::AssetNotImage {
                            property,
                            name: name.to_owned(),
                        }
                    } else {
                        BatchProblem::AssetNotVideo {
                            property,
                            name: name.to_owned(),
                        }
                    },
                );
            }
            Err(unknown())
        }
    }
}

/// What a `Set` of `property` to `value` names among the scroll physics of
/// the file `root` was made from, when `property` is a scroll constraint's
/// `physicsId`: the physics at that index, which a created constraint
/// clones before it is attached, as import clones the one it names
/// (`ScrollConstraint::import`; upstream
/// src/constraints/scrolling/scroll_constraint.cpp:958-979), or none for
/// `u32::MAX`, the property's default. None for any other property.
pub(super) fn physics_named(
    root: &CoreHandle,
    property: u16,
    value: &CommandValue,
) -> Option<Result<Option<CoreHandle>, BatchProblem>> {
    use crate::mechanical_port::source::generated::constraints::scrolling::scroll_constraint_base::ScrollConstraintBase;
    if property != ScrollConstraintBase::PHYSICS_ID_PROPERTY_KEY {
        return None;
    }
    let CommandValue::Unsigned(index) = *value else {
        return None;
    };
    if index == u32::MAX {
        return Some(Ok(None));
    }
    let physics = root
        .with_downcast::<Artboard, _>(Artboard::file)
        .and_then(|file| {
            crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint::physics_in_file(&file, index)
        });
    Some(
        physics
            .map(Some)
            .ok_or(BatchProblem::NoSuchPhysics { index }),
    )
}

/// Whether `kind` registers itself on the object its `property` names.
pub(super) fn registers_on_named(kind: u16, property: u16) -> bool {
    let (Some(definition), Some(property)) = (
        nuxie_schema::definition_by_type_key(kind),
        schema_property(kind, property),
    ) else {
        return false;
    };
    REGISTERS_ON_NAMED
        .iter()
        .any(|(owner, name)| definition.is_a(owner) && *name == property.name)
}

/// Kinds that are components but are not created by command yet, each with
/// the reason. Kinds that are not components (animations, state machines,
/// listeners, assets, data binds, the backboard) are refused as such.
const REFUSED_KINDS: &[(&str, &str)] = &[
    (
        "Artboard",
        "an instance has one artboard, the one it was made from",
    ),
    (
        "NestedArtboard",
        "shows an artboard of the file, tied to it at import",
    ),
    (
        "NestedAnimation",
        "plays an animation of a nested artboard, tied at import",
    ),
    (
        "NestedInput",
        "drives an input of a nested state machine, tied at import",
    ),
    (
        "ArtboardComponentList",
        "makes rows from artboards of the file, tied at import",
    ),
    (
        "ArtboardComponentListOverride",
        "belongs to an artboard component list",
    ),
    (
        "ArtboardListMapRule",
        "belongs to an artboard component list",
    ),
    (
        "KeyedRowArtboard",
        "makes rows from artboards of the file, tied at import",
    ),
    (
        "LiveStep",
        "live moves are read from the file when it loads",
    ),
    (
        "LiveStepUnit",
        "live moves are read from the file when it loads",
    ),
    ("ScriptedLayout", "runs a script asset, tied at import"),
    ("ScriptedTransition", "runs a script asset, tied at import"),
    ("ScriptedPathEffect", "runs a script asset, tied at import"),
    (
        "ScriptedInterpolator",
        "runs a script asset, tied at import",
    ),
    (
        "ScriptInputViewModelProperty",
        "names a view model property, tied at import",
    ),
    ("AudioEvent", "plays an audio asset, tied at import"),
    (
        "PaintImage",
        "paints an image asset or an artboard, tied at import",
    ),
    (
        "TextStyleGlobal",
        "shares a text style of another artboard, tied at import",
    ),
];

/// Kind name prefixes refused as whole families.
const REFUSED_FAMILIES: &[(&str, &str)] = &[(
    "ViewModel",
    "data binding belongs to the file's view models",
)];

/// Why `kind` is refused, if it is.
pub(super) fn refused_kind(kind: u16) -> Option<&'static str> {
    let definition = nuxie_schema::definition_by_type_key(kind)?;
    REFUSED_KINDS
        .iter()
        .find(|(name, _)| definition.is_a(name))
        .or_else(|| {
            REFUSED_FAMILIES
                .iter()
                .find(|(prefix, _)| definition.name.starts_with(prefix))
        })
        .map(|(_, reason)| *reason)
}

pub(super) fn is_layout_kind(kind: u16) -> bool {
    kind == LayoutComponentBase::TYPE_KEY
        || crate::mechanical_port::source::core::Core::has_ancestor(
            kind,
            LayoutComponentBase::TYPE_KEY,
        )
}

pub(super) fn is_scroll_physics_kind(kind: u16) -> bool {
    use crate::mechanical_port::source::generated::constraints::scrolling::{
        clamped_scroll_physics_base::ClampedScrollPhysicsBase,
        elastic_scroll_physics_base::ElasticScrollPhysicsBase,
    };
    matches!(
        kind,
        ClampedScrollPhysicsBase::TYPE_KEY | ElasticScrollPhysicsBase::TYPE_KEY
    )
}

pub(super) fn is_script_input_kind(kind: u16) -> bool {
    matches!(
        kind,
        ScriptInputNumberBase::TYPE_KEY
            | ScriptInputBooleanBase::TYPE_KEY
            | ScriptInputStringBase::TYPE_KEY
            | ScriptInputColorBase::TYPE_KEY
            | ScriptInputTriggerBase::TYPE_KEY
            | ScriptInputArtboardBase::TYPE_KEY
            | crate::script_input_media::ScriptInputImage::TYPE_KEY
            | crate::script_input_media::ScriptInputVideo::TYPE_KEY
    )
}

/// Where a child goes among `siblings`: right after `after`, or first after a
/// leading `LayoutComponentStyle` when `after` is none. Shared by `TreeAfter`,
/// `Artboard::place_element`, and `Artboard::attach_order`.
pub(super) fn sibling_seat_index<T: PartialEq>(
    siblings: &[T],
    after: Option<&T>,
    is_leading_style: impl FnOnce(&T) -> bool,
) -> usize {
    match after {
        Some(after) => siblings
            .iter()
            .rposition(|child| child == after)
            .map_or(siblings.len(), |at| at + 1),
        None => usize::from(siblings.first().is_some_and(is_leading_style)),
    }
}

/// The property's schema entry, if the schema knows it for this kind.
fn schema_property(kind: u16, property: u16) -> Option<&'static nuxie_schema::Property> {
    nuxie_schema::property_by_key_in_hierarchy(kind, property).map(|(_, property)| property)
}

pub(super) fn is_table_id(kind: u16, property: u16) -> bool {
    schema_property(kind, property).is_some_and(|named| {
        named.declared_type == "Id"
            && ((TABLE_ID_PROPERTIES.contains(&named.name)
                && !listed(NOT_TABLE_IDS, kind, property))
                || listed(MORE_TABLE_IDS, kind, property))
    })
}

/// Every property of `kind` (with its ancestors) that names an object by
/// table index, other than `parentId`.
pub(super) fn table_id_keys(kind: u16) -> Vec<u16> {
    let Some(definition) = nuxie_schema::definition_by_type_key(kind) else {
        return Vec::new();
    };
    std::iter::once(definition)
        .chain(
            definition
                .ancestors
                .iter()
                .filter_map(|name| nuxie_schema::definition_by_name(name)),
        )
        .flat_map(|definition| definition.properties.iter())
        .map(|property| property.key.int)
        .filter(|&property| {
            property != ComponentBase::PARENT_ID_PROPERTY_KEY && is_table_id(kind, property)
        })
        .collect()
}

/// A value as the file format writes it, for `deserialize`.
fn encode(value: &CommandValue, id_slot: u32) -> Vec<u8> {
    fn var_uint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }
    let mut out = Vec::new();
    match value {
        CommandValue::Number(value) => out.extend_from_slice(&value.to_le_bytes()),
        CommandValue::Unsigned(value) => var_uint((*value).into(), &mut out),
        // An asset is written as its index in the file's assets, which the
        // check resolved from its name and passes as `id_slot`.
        CommandValue::Id(_) | CommandValue::Asset(_) => var_uint(id_slot.into(), &mut out),
        CommandValue::Bool(value) => out.push(u8::from(*value)),
        CommandValue::Color(value) => out.extend_from_slice(&value.to_le_bytes()),
        CommandValue::Text(text) => {
            var_uint(text.len() as u64, &mut out);
            out.extend_from_slice(text.as_bytes());
        }
        CommandValue::Bytes(bytes) => {
            var_uint(bytes.len() as u64, &mut out);
            out.extend_from_slice(bytes);
        }
    }
    out
}

/// Write `value` into `object` as the importer would, with no change
/// callback; or, for an accepted bitmask passthrough
/// (`is_command_passthrough_property`), through `CoreRegistry`'s generated
/// passthrough setter so it writes the same `stateFlags` bits a data bind
/// writes. Answers whether the object took it.
pub(super) fn write_field(
    object: &mut dyn CoreObject,
    property: u16,
    value: &CommandValue,
    id_slot: u32,
) -> bool {
    if is_command_passthrough_property(object.core_type(), property) {
        let field = i32::from(property);
        return match (CoreRegistry::property_field_id(field), value) {
            (4, CommandValue::Bool(value)) => {
                CoreRegistry::set_bool(object, field, *value);
                true
            }
            (0, CommandValue::Unsigned(value)) => {
                CoreRegistry::set_uint(object, field, *value);
                true
            }
            _ => false,
        };
    }
    let bytes = encode(value, id_slot);
    let mut reader = BinaryReader::new(&bytes);
    object.deserialize(property, &mut reader) && !reader.has_error()
}

/// Whether `value` fits property `property` of `kind`.
pub(super) fn value_fits(kind: u16, property: u16, value: &CommandValue) -> bool {
    let field = CoreRegistry::property_field_id(property.into());
    let declared = schema_property(kind, property).map(|property| property.declared_type);
    let table_id = is_table_id(kind, property);
    // Field kinds: uint and id 0, string and bytes 1, double 2, color 3,
    // bool 4 (core/field_types).
    match value {
        CommandValue::Unsigned(_) => field == 0 && !table_id,
        CommandValue::Id(_) => {
            field == 0
                && (table_id
                    || property
                        == crate::mechanical_port::source::generated::constraints::scrolling::scroll_constraint_base::ScrollConstraintBase::PHYSICS_ID_PROPERTY_KEY)
        }
        CommandValue::Asset(_) => field == 0 && names_an_asset(kind, property),
        CommandValue::Text(_) => field == 1 && declared != Some("Bytes"),
        CommandValue::Bytes(_) => field == 1 && declared == Some("Bytes"),
        CommandValue::Number(_) => field == 2,
        CommandValue::Color(_) => field == 3,
        CommandValue::Bool(_) => field == 4,
    }
}

/// Why `value` cannot be written to `property` of `kind`, whatever object
/// it is set on: it does not fit, is not finite, is not a value the
/// property takes, or the property is not one a batch writes.
fn value_problem(kind: u16, property: u16, value: &CommandValue) -> Option<BatchProblem> {
    if !value_fits(kind, property, value) {
        Some(BatchProblem::ValueDoesNotFit { property })
    } else if matches!(value, CommandValue::Number(number) if !number.is_finite()) {
        Some(BatchProblem::NotFinite { property })
    } else if !value_accepted(property, value) {
        Some(BatchProblem::ValueOutOfRange { property })
    } else if !is_file_property(kind, property) {
        Some(BatchProblem::NotAFileProperty { property })
    } else if names_an_asset(kind, property) {
        Some(BatchProblem::NamesAnAsset { property })
    } else if listed(READ_AT_LOAD, kind, property) {
        Some(BatchProblem::ReadOnlyAtLoad { property })
    } else {
        None
    }
}

/// A command's object, resolved at check time.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    /// Live before the batch, with its table slot.
    Existing(CoreHandle, usize),
    /// Created earlier in this batch, by position among the batch's creates.
    New(usize),
}

/// The scroll physics a created `ScrollConstraint`'s `physicsId` resolved to:
/// either a live handle (from the file's backboard with `set_limit == 0`, or an
/// existing command-created `ScrollPhysics` snapshotted after `plan.sets[..set_limit]`)
/// or a `ScrollPhysics` created in this same batch.
#[derive(Clone, Debug)]
pub(super) enum PlannedPhysics {
    Handle(CoreHandle, usize),
    New(usize),
}

pub(super) struct NewObject {
    pub(super) command: usize,
    pub(super) id: CommandId,
    pub(super) kind: u16,
    /// Made and written at check time; inserted at apply.
    pub(super) object: Option<Box<dyn CoreObject>>,
    pub(super) handle: Option<CoreHandle>,
    pub(super) slot: usize,
    /// None for a key frame interpolator, which takes a slot and no place.
    pub(super) parent: Option<Target>,
    pub(super) after: Option<Target>,
    /// The file asset a `Set` named for it, which it takes before it is
    /// attached, as import gives it one.
    pub(super) asset: Option<CoreHandle>,
    /// Whether a `Set` explicitly wrote this object's primary asset property
    /// (including `CommandValue::Asset("")` on `Video.assetId` to create an
    /// initially empty runtime-addressed video without faulting).
    pub(super) asset_explicitly_set: bool,
    /// The poster `ImageAsset` a `Set` of `Video.posterAssetId` named for it,
    /// which it takes before it is attached, as `resolve_poster` gives it one.
    pub(super) poster: Option<CoreHandle>,
    /// The scroll physics a `Set` of a scroll constraint's `physicsId` named
    /// for it (by file index via `physics_named` or by `CommandValue::Id`),
    /// of which it takes a clone before it is attached, as import gives it one.
    pub(super) physics: Option<PlannedPhysics>,
}

pub(super) struct ExistingSet {
    pub(super) object: CoreHandle,
    pub(super) property: u16,
    pub(super) value: CommandValue,
    pub(super) id_slot: u32,
    /// For `CommandValue::Asset` on an existing object: `Some(Some(handle))`
    /// binds that file asset, `Some(None)` clears `Image.assetId`, and `None`
    /// means this set is not an asset property.
    pub(super) asset: Option<Option<CoreHandle>>,
    pub(super) class: SetClass,
}

/// A shape's or a path's own path flags, read before a batch attaches.
enum PathFlagsBefore {
    Shape(CoreHandle, PathFlags),
    Path(CoreHandle, PathFlags),
}

/// A checked `Move` that changes the tree.
pub(super) struct PlannedMove {
    /// The box as the command named it.
    pub(super) id: ObjectRef,
    pub(super) element: CoreHandle,
    pub(super) parent: Target,
    pub(super) after: Option<Target>,
    /// Whether the box leaves its parent (or only its place among the
    /// parent's children).
    pub(super) new_parent: bool,
}

pub(super) struct PlannedSleep {
    pub(super) target: Target,
    pub(super) asleep: bool,
}

pub(super) struct PlannedSurfaceFlight {
    pub(super) record: Target,
    pub(super) element: Target,
    pub(super) from: Target,
    pub(super) to: Target,
    pub(super) anchor: Target,
    pub(super) from_row_root: Option<Target>,
    pub(super) to_row_root: Option<Target>,
}

pub(super) enum PlannedFlightOp {
    Begin(Vec<PlannedSurfaceFlight>),
    End,
}

pub(super) struct Plan {
    pub(super) creates: Vec<NewObject>,
    pub(super) sets: Vec<ExistingSet>,
    /// Each dropped element in batch order.
    pub(super) drops: Vec<CoreHandle>,
    /// Every object inside a dropped element, the elements included.
    pub(super) dropped: HashSet<CoreHandle>,
    /// Every object inside a box that starts leaving in this batch, the
    /// boxes included.
    pub(super) leaving_now: HashSet<CoreHandle>,
    /// Each move in batch order, no-op moves left out.
    pub(super) moves: Vec<PlannedMove>,
    /// Each element sleep/wake in batch order.
    pub(super) sleeps: Vec<PlannedSleep>,
    /// Each `BeginFlights` / `EndFlights` in batch order.
    pub(super) flight_ops: Vec<PlannedFlightOp>,
    /// The motion definitions the batch makes, and its plays and ends.
    pub(super) motions: artboard_motions::MotionPlan,
    /// The instance's id mark once the batch applies: the highest id it
    /// gives, or the mark as found.
    pub(super) mark: IdMark,
}

// The live tree helpers below are private to the side that applies a batch:
// the check (`artboard_command_check`) is a sibling module and reads
// ancestry only through the tree the batch will leave.

fn component_parent(object: &CoreHandle) -> Option<CoreHandle> {
    object
        .with(|object| object.component_parent_handle())
        .flatten()
}

fn children_of(object: &CoreHandle) -> Vec<CoreHandle> {
    object
        .with(|object| {
            object
                .as_container_component()
                .map(|container| container.children().to_vec())
        })
        .flatten()
        .unwrap_or_default()
}

/// Who made a batch: a producer, or the engine dropping the boxes whose
/// exits ended (UNIV-7710).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    Producer,
    ExitEnds,
}

#[path = "artboard_move_seating.rs"]
mod move_seating;

/// Whether `object` is `ancestor` or under it.
fn is_within(object: &CoreHandle, ancestor: &CoreHandle) -> bool {
    let mut current = Some(object.clone());
    while let Some(node) = current {
        if &node == ancestor {
            return true;
        }
        current = component_parent(&node);
    }
    false
}

/// Flat iterative min/max binary tree over a slice of `usize` values, built
/// once per batch seating pass in O(n) to answer leftmost `>` and `<` range
/// queries in O(log n) even when `object_order` is non-monotone (trailing CSS
/// records).
struct MinMaxTree {
    len: usize,
    size: usize,
    min: Vec<usize>,
    max: Vec<usize>,
}

impl MinMaxTree {
    fn new(vals: &[usize]) -> Self {
        let len = vals.len();
        let size = len.max(1).next_power_of_two();
        let mut min = vec![usize::MAX; 2 * size];
        let mut max = vec![0; 2 * size];
        for (i, &v) in vals.iter().enumerate() {
            min[size + i] = v;
            max[size + i] = v;
        }
        for i in (1..size).rev() {
            min[i] = min[2 * i].min(min[2 * i + 1]);
            max[i] = max[2 * i].max(max[2 * i + 1]);
        }
        Self {
            len,
            size,
            min,
            max,
        }
    }

    /// Smallest index `idx` in `start..self.len` with `vals[idx] > threshold`.
    fn first_gt(&self, start: usize, threshold: usize) -> Option<usize> {
        if start >= self.len {
            return None;
        }
        let mut node = self.size + start;
        loop {
            if self.max[node] > threshold {
                while node < self.size {
                    let left = node * 2;
                    node = if self.max[left] > threshold {
                        left
                    } else {
                        left + 1
                    };
                }
                let idx = node - self.size;
                return (idx < self.len).then_some(idx);
            }
            if (node & (node + 1)) == 0 {
                return None;
            }
            node = (node >> node.trailing_ones()) + 1;
        }
    }

    /// Smallest index `idx` in `start..self.len` with `vals[idx] < threshold`.
    fn first_lt(&self, start: usize, threshold: usize) -> Option<usize> {
        if start >= self.len {
            return None;
        }
        let mut node = self.size + start;
        loop {
            if self.min[node] < threshold {
                while node < self.size {
                    let left = node * 2;
                    node = if self.min[left] < threshold {
                        left
                    } else {
                        left + 1
                    };
                }
                let idx = node - self.size;
                return (idx < self.len).then_some(idx);
            }
            if (node & (node + 1)) == 0 {
                return None;
            }
            node = (node >> node.trailing_ones()) + 1;
        }
    }
}

/// What a batch-seated block sits after: nothing (first under its parent), an
/// object already in `base_order`, or an earlier item in the same batch.
enum SeatAfter {
    None,
    Existing(CoreHandle),
    BatchItem(usize),
}

/// Stack-local DFS preorder comparator between two objects under `root`
/// (UNIV-8216). Walks only the ancestor chains of the compared objects and
/// indexes a container's direct children only when that container is an LCA
/// of compared objects, avoiding a full-tree `tree_positions` walk.
struct TreeOrderCmp {
    root: CoreHandle,
    child_ranks: HashMap<CoreHandle, HashMap<CoreHandle, usize>>,
}

impl TreeOrderCmp {
    fn new(root: &CoreHandle) -> Self {
        Self {
            root: root.clone(),
            child_ranks: HashMap::new(),
        }
    }

    fn path_from_root(&self, node: &CoreHandle) -> Option<Vec<CoreHandle>> {
        let mut path = Vec::new();
        let mut current = Some(node.clone());
        while let Some(cur) = current {
            let at_root = cur == self.root;
            path.push(cur.clone());
            if at_root {
                path.reverse();
                return Some(path);
            }
            current = component_parent(&cur);
        }
        None
    }

    fn is_in_tree(&self, node: &CoreHandle) -> bool {
        let mut current = Some(node.clone());
        while let Some(cur) = current {
            if cur == self.root {
                return true;
            }
            current = component_parent(&cur);
        }
        false
    }

    fn child_rank(&mut self, parent: &CoreHandle, child: &CoreHandle) -> usize {
        let ranks = self.child_ranks.entry(parent.clone()).or_insert_with(|| {
            let mut map = HashMap::new();
            for (idx, c) in children_of(parent).into_iter().enumerate() {
                map.entry(c).or_insert(idx);
            }
            map
        });
        ranks.get(child).copied().unwrap_or(usize::MAX)
    }

    fn cmp(&mut self, a: &CoreHandle, b: &CoreHandle) -> std::cmp::Ordering {
        if a == b {
            return std::cmp::Ordering::Equal;
        }
        match (self.path_from_root(a), self.path_from_root(b)) {
            (Some(pa), Some(pb)) => {
                let common = pa.iter().zip(pb.iter()).take_while(|(x, y)| x == y).count();
                if common == pa.len() {
                    std::cmp::Ordering::Less
                } else if common == pb.len() {
                    std::cmp::Ordering::Greater
                } else {
                    let lca = &pa[common - 1];
                    let ra = self.child_rank(lca, &pa[common]);
                    let rb = self.child_rank(lca, &pb[common]);
                    ra.cmp(&rb)
                }
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    }
}

/// One top-level element and its block of objects to seat into `object_order`
/// in a single merge pass.
struct SeatingItem {
    element: CoreHandle,
    parent: CoreHandle,
    after: SeatAfter,
    block: Vec<CoreHandle>,
}

impl Artboard {
    /// Our layer (UNIV-7604): apply one batch of commands to this live
    /// instance. The batch is checked whole first, every question about
    /// ancestry against the tree as the batch will leave it
    /// (`artboard_command_check`); a refused batch changes nothing. Creates
    /// are applied first, and if attaching a created object fails,
    /// everything the batch created is removed again and the error is
    /// returned. Then drops, then moves (a move cannot fail once checked).
    /// Then `Set`s on objects that existed before the batch go through the
    /// setters, with their change callbacks, the way a driver's write does
    /// (`write_existing`, by `route`); then the motion definitions it
    /// made are finished, its motions start and stop and its exits start
    /// (`artboard_motions`); then, if the batch created, dropped or moved
    /// anything, set a property of the `Tree` class (`SET_CLASSES`), or
    /// started a motion or an exit, the derived lists are rebuilt once. A
    /// batch of `Value` sets rebuilds nothing (UNIV-7695); one that changed
    /// a value marks the artboard changed, so a kept result of it is made
    /// again. A value is
    /// written before what is derived from it, as when a file loads: a set
    /// that decides what a derived list holds (a box's `clip` decides its
    /// clip proxy in the draw list) is read by the rebuild. Last, a batch
    /// that created or moved anything fits the focus and semantic trees to
    /// its final tree, once, and one that started an exit has them read the
    /// leaving state again.
    ///
    /// A batch that applies answers its receipt: the ids it created, every
    /// object it removed and the boxes it moved, with the tree revision it
    /// moved to. Indexes of this instance's objects kept outside the
    /// artboard prune by it.
    ///
    /// Crate-only: outside the crate a batch reaches an instance through a
    /// page player's scene writer, inside a driver round, where the round's
    /// settle lays it out before the frame is drawn
    /// (`page_player::SceneWriter::apply_commands`).
    pub(crate) fn apply_commands(
        root: &CoreHandle,
        commands: &[Command],
        route: WriteRoute<'_>,
    ) -> Result<BatchApplied, BatchError> {
        Self::apply_batch(root, commands, Origin::Producer, route)
    }

    /// Our layer (UNIV-7710): the engine's own batch that drops the boxes
    /// whose exits ended (`drop_ended_exits`). It is a producer's batch in
    /// every rule but one: it may name a leaving box to drop it.
    pub(super) fn apply_exit_ends(
        root: &CoreHandle,
        drops: &[Command],
    ) -> Result<BatchApplied, BatchError> {
        Self::apply_batch(root, drops, Origin::ExitEnds, WriteRoute::default())
    }

    fn apply_batch(
        root: &CoreHandle,
        commands: &[Command],
        origin: Origin,
        route: WriteRoute<'_>,
    ) -> Result<BatchApplied, BatchError> {
        #[cfg(test)]
        let t_total = batch_timing_now();
        #[cfg(test)]
        let mut timings = BatchPhaseTimings::default();
        #[cfg(test)]
        if t_total.is_some() {
            LAST_CREATE_SEATING.with(|slot| slot.set(std::time::Duration::ZERO));
            set_record_rebuild_timings(true);
        }
        let ready = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.is_instance && artboard.component_graph.is_some()
            })
            .unwrap_or(false);
        if !ready {
            return Err(BatchError {
                command: 0,
                problem: BatchProblem::NotAnInstance,
            });
        }
        #[cfg(test)]
        let t_check = batch_timing_now();
        let mut plan = Self::check_commands(root, commands, origin)?;
        #[cfg(test)]
        if let Some(t) = t_check {
            timings.check = t.elapsed();
        }
        // A box that starts leaving goes out of layout: its parent's layout
        // children change, as for a drop. A box whose sleep state changes
        // leaves or rejoins the derived lists and parent layout.
        let exits_started = plan.motions.starts_exits();
        let element_sleep_changed = Self::preview_element_sleeps(&plan.sleeps);
        let was_sleeping_before = if Self::has_sleeping_handle(root)
            && (!plan.sleeps.is_empty() || !plan.moves.is_empty())
        {
            let pre_objects: Vec<CoreHandle> = root
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard.objects.iter().flatten().cloned().collect()
                })
                .unwrap_or_default();
            Self::collect_sleeping_objects(root, &pre_objects)
        } else {
            HashSet::new()
        };
        let tree_changed = !plan.creates.is_empty()
            || !plan.drops.is_empty()
            || !plan.moves.is_empty()
            || exits_started
            || element_sleep_changed;
        // A motion played or bound marks its targets, which the rebuild reads.
        let plays_motions = plan.motions.plays_motions();
        let binds_targets = plan.motions.binds_targets();
        // A `Value` set reaches its consumers itself and rebuilds nothing.
        let rebuilt = tree_changed
            || plan.sets.iter().any(|set| set.class == SetClass::Tree)
            || plays_motions
            || binds_targets;
        let follows = Self::needs_tree_part_derived(rebuilt, &plan.sets);
        #[cfg(test)]
        let t_create = batch_timing_now();
        if !plan.creates.is_empty() {
            Self::apply_creates(root, &mut plan)?;
        }
        #[cfg(test)]
        if let Some(t) = t_create {
            let create_total = t.elapsed();
            let create_seating = LAST_CREATE_SEATING.with(Cell::get);
            timings.seating_or_move += create_seating;
            timings.create_non_seating = create_total.saturating_sub(create_seating);
        }
        // Nothing after `apply_creates` can fail. Every live machine bound to
        // this artboard comes from its one owner (`ArtboardDirtyState::bound_machines`),
        // pruning any dropped entries on every batch. Tell each before drops
        // remove anything from the arena, paired with `follow_batch` below.
        let batch_machines = if follows {
            root.artboard_dirty_handle()
                .map(|row| row.live_bound_machines())
                .unwrap_or_default()
        } else {
            if let Some(row) = root.artboard_dirty_handle() {
                row.prune_bound_machines();
            }
            Vec::new()
        };
        let mut batch_sources = Vec::new();
        if follows && !batch_machines.is_empty() {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                batch_sources = if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    batch_machines
                        .iter()
                        .map(|machine| tree.take_machine_sources(machine))
                        .collect()
                } else {
                    (0..batch_machines.len()).map(|_| None).collect()
                };
            });
            let gone_or_leaving;
            let gone = if plan.leaving_now.is_empty() {
                &plan.dropped
            } else {
                gone_or_leaving = plan.dropped.union(&plan.leaving_now).cloned().collect();
                &gone_or_leaving
            };
            crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance::before_batch_changes(
                &batch_machines,
                &mut batch_sources,
                gone,
            );
        }
        #[cfg(test)]
        let t_drop = batch_timing_now();
        let mut removed = Vec::new();
        if !plan.drops.is_empty() {
            removed = Self::apply_drops(root, &plan);
            Self::forget_dropped_exits(root);
            Self::forget_dropped_sleeps(root);
        }
        #[cfg(test)]
        if let Some(t) = t_drop {
            timings.drop = t.elapsed();
        }
        #[cfg(test)]
        let t_move = batch_timing_now();
        let mut deformed = Vec::new();
        if !plan.moves.is_empty() {
            deformed = Self::apply_moves(root, &plan);
        }
        #[cfg(test)]
        if let Some(t) = t_move {
            timings.seating_or_move += t.elapsed();
        }
        #[cfg(test)]
        let t_set = batch_timing_now();
        let hydrated_live = if !plan.creates.is_empty() {
            Self::hydrate_created_inputs_on_live_drawables(&plan.creates)
        } else {
            HashSet::new()
        };
        let mut written = 0;
        let mut values_written = false;
        let deferred_artboard_owners = {
            let defer_guard = crate::mechanical_port::source::script_input_artboard::DeferredColdHydrationGuard::new();
            for set in &plan.sets {
                if Self::set_existing(set, route) {
                    written += 1;
                    if set.class == SetClass::Value {
                        values_written = true;
                        Self::value_set_reaches(root, set);
                    }
                }
            }
            defer_guard.take()
        };
        let (played, ended, bound, source_rebound) =
            Self::apply_motions(root, &mut plan.motions, &plan.creates);
        debug_assert_eq!(!played.is_empty(), plays_motions);
        debug_assert_eq!(bound, binds_targets);
        let (woke_roots, sleep_boundary_changed, now_sleeping) =
            Self::apply_sleeps(root, &plan, &was_sleeping_before);
        // Cancel held gestures on objects that actually entered sleep in the
        // final post-Move / post-Sleep tree (preserving gestures on children
        // moved out of a sleeping parent into an awake destination, cancelling
        // gestures on children moved into a sleeping parent, and cancelling
        // gestures inside mounted NestedArtboards under sleeping rows).
        if !now_sleeping.is_empty() {
            let newly_sleeping: HashSet<CoreHandle> = now_sleeping
                .iter()
                .filter(|handle| !was_sleeping_before.contains(*handle))
                .cloned()
                .collect();
            if !newly_sleeping.is_empty() {
                if follows && !batch_machines.is_empty() {
                    crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance::cancel_gone_for_batch(
                        &batch_machines,
                        &mut batch_sources,
                        &newly_sleeping,
                    );
                }
                Self::cancel_nested_artboard_gestures(&newly_sleeping);
            }
        }
        #[cfg(test)]
        if let Some(t) = t_set {
            timings.set_and_motion = t.elapsed();
        }
        #[cfg(test)]
        let t_rebuild = batch_timing_now();
        if rebuilt {
            let status = Self::rebuild_derived_lists(root);
            debug_assert_eq!(status, StatusCode::Ok, "a checked instance rebuilds");
        }
        #[cfg(test)]
        if let Some(t) = t_rebuild {
            timings.rebuild = t.elapsed();
            timings.rebuild_phases = last_rebuild_timings();
            set_record_rebuild_timings(false);
        }
        #[cfg(test)]
        let t_post = batch_timing_now();
        if !plan.creates.is_empty() || !deferred_artboard_owners.is_empty() {
            Self::init_created_scripted_objects(
                &plan.creates,
                &hydrated_live,
                &deferred_artboard_owners,
            );
        }
        if !woke_roots.is_empty() {
            Self::woke_after_rebuild(root, &woke_roots, &now_sleeping);
        }
        // A `Value` set that changed a value marks the artboard changed, as
        // `Artboard::changed` does (src/artboard.cpp:5104-5120): its content
        // revision and change serial move, and its parents are told. What
        // keeps an earlier result of the artboard reads those, not the
        // property's own callback: a kept image (`raster_image_handle`, for
        // a bitmap cache and a nested artboard's mesh host), an artboard
        // paint source (`did_change`), a held pose and a page player's
        // poison check (`change_serial`). A callback that brings the
        // instance up to date need not reach them (a paint's `isVisible`
        // has none), and no rebuild runs to.
        if (values_written || source_rebound || sleep_boundary_changed)
            && let Some(dirty) = root.artboard_dirty_handle()
        {
            dirty.changed();
        }
        if !plan.moves.is_empty() {
            Self::moved_after_rebuild(root, &plan, &deformed);
        }
        if tree_changed {
            Self::reconcile_focus_and_semantics(root, &plan, sleep_boundary_changed);
        }
        let revision = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                let objects_len = artboard.objects.len();
                let tree = artboard.command_tree.get_or_insert_with(|| {
                    Box::new(CommandTree {
                        loaded_len: objects_len,
                        ..CommandTree::default()
                    })
                });
                if tree_changed {
                    tree.revision += 1;
                }
                tree.mark = plan.mark;
                tree.revision
            })
            .expect("a live artboard");
        let mut created: Vec<(usize, CommandId)> = plan
            .creates
            .iter()
            .map(|created| (created.command, created.id))
            .chain(plan.motions.created())
            .collect();
        created.sort_unstable();
        let receipt = BatchApplied {
            created: created.into_iter().map(|(_, id)| id).collect(),
            dropped: removed.iter().map(|(name, _)| *name).collect(),
            moved: plan.moves.iter().map(|planned| planned.id).collect(),
            revision,
            rebuilt,
            written,
            played,
            ended,
            removed: removed.into_iter().map(|(_, object)| object).collect(),
            source_rebound,
        };
        crate::hosted_scene::batch_applied(root, &receipt);
        if !plan.flight_ops.is_empty()
            && let Some(root_instance) = root.runtime_arena_owner()
        {
            let resolve_target = |target: &Target| -> CoreHandle {
                match target {
                    Target::Existing(handle, _) => handle.clone(),
                    Target::New(index) => plan.creates[*index]
                        .handle
                        .clone()
                        .expect("created object inserted"),
                }
            };
            let mut moves = crate::live_move::LiveMoves::default();
            for op in &plan.flight_ops {
                match op {
                    PlannedFlightOp::Begin(flights) => {
                        let resolved = flights
                            .iter()
                            .map(|flight| crate::live_move::plan::ResolvedSurfaceFlight {
                                record: resolve_target(&flight.record),
                                element: resolve_target(&flight.element),
                                from: resolve_target(&flight.from),
                                to: resolve_target(&flight.to),
                                anchor: resolve_target(&flight.anchor),
                                from_row_root: flight.from_row_root.as_ref().map(&resolve_target),
                                to_row_root: flight.to_row_root.as_ref().map(&resolve_target),
                            })
                            .collect();
                        moves.begin_surface_flights(&root_instance, resolved);
                    }
                    PlannedFlightOp::End => {
                        moves.end_surface_flights(&root_instance);
                    }
                }
            }
            if let Some(dirty) = root.artboard_dirty_handle() {
                dirty.changed();
            }
        }
        if follows && !batch_machines.is_empty() {
            crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance::follow_batch(
                &batch_machines,
                &mut batch_sources,
            );
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    for (machine, sources) in batch_machines.iter().zip(batch_sources) {
                        tree.put_machine_sources(machine, sources);
                    }
                }
            });
        }
        #[cfg(test)]
        if let Some(t) = t_post {
            timings.post_rebuild = t.elapsed();
        }
        #[cfg(test)]
        if let Some(t) = t_total {
            timings.total = t.elapsed();
            timings.other = timings
                .total
                .saturating_sub(timings.seating_or_move + timings.rebuild);
            LAST_BATCH_TIMINGS.with(|slot| slot.set(timings));
        }
        Ok(receipt)
    }

    /// Our layer (UNIV-7709): `SetClass::Value` property keys whose values
    /// `StateMachineInstance::derive_tree_part` keeps. A `Value` set rebuilds
    /// nothing, so a batch that sets one of these still derives every bound
    /// machine's tree part again (`needs_tree_part_derived`). Every other
    /// `Value` key is either read live at each hit or updates hit sort order
    /// through `draw_order_change_counter`.
    const DERIVE_KEPT_VALUE_KEYS: &[u16] = &[
        // `HitDrawable::new` caches `!drawable.is_target_opaque()` in `can_early_out`.
        crate::mechanical_port::source::generated::drawable_base::DrawableBase::DRAWABLE_FLAGS_PROPERTY_KEY,
    ];

    /// Our layer (UNIV-7709): whether a batch needs the state machine
    /// instances bound to the instance to prepare before the drops
    /// (`before_batch_changes`) and derive their tree part again after
    /// (`follow_batch`). A machine derives its tree part from the lists a
    /// rebuild makes again, so every batch that rebuilds does, and also any
    /// batch that sets a `Value` key in [`Self::DERIVE_KEPT_VALUE_KEYS`]. An
    /// ordinary `Value` set (such as opacity, position or color) does not
    /// derive bound machines again (docs/PORTING.md).
    fn needs_tree_part_derived(rebuilt: bool, sets: &[ExistingSet]) -> bool {
        rebuilt
            || sets
                .iter()
                .any(|set| Self::DERIVE_KEPT_VALUE_KEYS.contains(&set.property))
    }

    /// Our layer (UNIV-7604): whether this artboard can be copied. Command-built
    /// and command-edited trees (`Create`, `Set`, `Move`, `Drop`) are copied by
    /// compacting live objects into canonical tree order and remapping stored
    /// table-id properties (`canonical_tree_order` + `remap_cloned_table_ids`).
    /// Copying is refused while an exit animation holds leaving boxes in flight
    /// so half-exited ghosts are never cloned into a fresh instance, and for
    /// tree-edited (`tree_revision() > 0`) instances whose authored animations
    /// or non-empty state machines carry slot-indexed `KeyedObject.objectId`
    /// targets that slot compaction would invalidate.
    pub fn is_copyable(&self) -> bool {
        if !self
            .command_tree
            .as_ref()
            .is_none_or(|tree| tree.leaving_roots().is_empty())
        {
            return false;
        }
        self.tree_revision() == 0 || !self.has_authored_slot_targets()
    }

    /// Collect every live object in `root.objects` in canonical parent-before-child
    /// tree order (following live `ContainerComponent::children()` order so
    /// `Create(..., after)` and `Move(..., after)` placements are preserved),
    /// skipping dropped `None` slots and any arena-only helper objects not in
    /// `root.objects`. Returns `(ordered, old_slots)`.
    pub(super) fn canonical_tree_order(
        root: &CoreHandle,
    ) -> (Vec<CoreHandle>, HashMap<CoreHandle, u32>) {
        let (objects, object_order) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (artboard.objects.clone(), artboard.object_order.clone())
            })
            .unwrap_or_default();
        let mut old_slots: HashMap<CoreHandle, u32> = HashMap::with_capacity(objects.len());
        for (slot, object) in objects.iter().enumerate() {
            if let Some(handle) = object {
                old_slots.insert(handle.clone(), slot as u32);
            }
        }
        let mut ordered = Vec::with_capacity(old_slots.len());
        let mut visited: HashSet<CoreHandle> = HashSet::with_capacity(old_slots.len());
        if old_slots.contains_key(root) {
            visited.insert(root.clone());
            ordered.push(root.clone());
        }
        fn visit_subtree(
            node: &CoreHandle,
            old_slots: &HashMap<CoreHandle, u32>,
            visited: &mut HashSet<CoreHandle>,
            ordered: &mut Vec<CoreHandle>,
        ) {
            for child in children_of(node) {
                if !old_slots.contains_key(&child) {
                    continue;
                }
                if visited.insert(child.clone()) {
                    ordered.push(child.clone());
                    visit_subtree(&child, old_slots, visited, ordered);
                }
            }
        }
        visit_subtree(root, &old_slots, &mut visited, &mut ordered);

        // Append any live objects in `objects` not reachable via
        // `ContainerComponent::children()` (e.g., placeless interpolators or
        // scroll physics), ensuring parents still precede children.
        fn visit_unattached(
            node: &CoreHandle,
            old_slots: &HashMap<CoreHandle, u32>,
            visited: &mut HashSet<CoreHandle>,
            visiting: &mut HashSet<CoreHandle>,
            ordered: &mut Vec<CoreHandle>,
        ) {
            if visited.contains(node)
                || !old_slots.contains_key(node)
                || !visiting.insert(node.clone())
            {
                return;
            }
            if let Some(parent) = component_parent(node)
                && old_slots.contains_key(&parent)
                && !visited.contains(&parent)
            {
                visit_unattached(&parent, old_slots, visited, visiting, ordered);
            }
            visiting.remove(node);
            if visited.insert(node.clone()) {
                ordered.push(node.clone());
                visit_subtree(node, old_slots, visited, ordered);
            }
        }
        let mut visiting = HashSet::new();
        if let Some(order) = &object_order {
            for handle in order {
                visit_unattached(
                    handle,
                    &old_slots,
                    &mut visited,
                    &mut visiting,
                    &mut ordered,
                );
            }
        }
        for handle in objects.iter().flatten() {
            visit_unattached(
                handle,
                &old_slots,
                &mut visited,
                &mut visiting,
                &mut ordered,
            );
        }
        (ordered, old_slots)
    }

    /// Rewrite `parentId` and every table-id property on `cloned` objects
    /// produced from `ordered_source` (whose previous slots are in `old_slots`)
    /// so every reference points to the compacted slot in `cloned`, or
    /// `MISSING_ID` if the target slot was dropped. Runs before
    /// `initialize_handle` without firing runtime change callbacks.
    pub(super) fn remap_cloned_table_ids(
        ordered_source: &[CoreHandle],
        cloned: &[CoreHandle],
        old_slots: &HashMap<CoreHandle, u32>,
    ) {
        debug_assert_eq!(ordered_source.len(), cloned.len());
        let mut slot_remap: HashMap<u32, u32> = HashMap::with_capacity(ordered_source.len());
        let mut handle_to_new_slot: HashMap<CoreHandle, u32> =
            HashMap::with_capacity(ordered_source.len());
        for (new_slot, old_handle) in ordered_source.iter().enumerate() {
            let new_slot = new_slot as u32;
            if let Some(&old_slot) = old_slots.get(old_handle) {
                slot_remap.insert(old_slot, new_slot);
            }
            handle_to_new_slot.insert(old_handle.clone(), new_slot);
        }
        for (new_slot, (old_handle, cloned_handle)) in
            ordered_source.iter().zip(cloned.iter()).enumerate()
        {
            let Some(kind) = cloned_handle.core_type() else {
                continue;
            };
            if new_slot > 0
                && let Some(current_parent_id) = CoreRegistry::get_uint_handle(
                    cloned_handle,
                    i32::from(ComponentBase::PARENT_ID_PROPERTY_KEY),
                )
            {
                let new_parent_id = component_parent(old_handle)
                    .and_then(|parent| handle_to_new_slot.get(&parent).copied())
                    .unwrap_or_else(|| {
                        if current_parent_id == MISSING_ID {
                            MISSING_ID
                        } else {
                            slot_remap
                                .get(&current_parent_id)
                                .copied()
                                .unwrap_or(MISSING_ID)
                        }
                    });
                if new_parent_id != current_parent_id {
                    cloned_handle.with_mut(|object| {
                        let _ = write_field(
                            object,
                            ComponentBase::PARENT_ID_PROPERTY_KEY,
                            &CommandValue::Unsigned(new_parent_id),
                            new_parent_id,
                        );
                    });
                }
            }
            for prop_key in table_id_keys(kind) {
                let Some(old_id) =
                    CoreRegistry::get_uint_handle(cloned_handle, i32::from(prop_key))
                else {
                    continue;
                };
                if old_id == MISSING_ID {
                    continue;
                }
                let new_id = slot_remap.get(&old_id).copied().unwrap_or(MISSING_ID);
                if new_id != old_id {
                    cloned_handle.with_mut(|object| {
                        let _ =
                            write_field(object, prop_key, &CommandValue::Unsigned(new_id), new_id);
                    });
                }
            }
        }
    }

    /// Whether `object` is currently put to sleep by `Command::Sleep`.
    pub fn is_box_sleeping(&self, object: &CoreHandle) -> bool {
        self.command_tree
            .as_ref()
            .is_some_and(|tree| tree.sleeping_roots.contains(object))
    }

    /// The tree revision of this instance: how many batches created,
    /// dropped, moved, started an exit, or changed element sleep in it.
    pub fn tree_revision(&self) -> u64 {
        self.command_tree.as_ref().map_or(0, |tree| tree.revision)
    }

    /// The object a command id names, while it is live.
    pub fn command_object(&self, id: CommandId) -> Option<CoreHandle> {
        let tree = self.command_tree.as_ref()?;
        tree.ids.get(&id).map(|(handle, _)| handle.clone())
    }

    /// The highest command id given on this instance (`IdMark`): a batch
    /// gives only ids above it.
    pub fn command_id_mark(&self) -> Option<CommandId> {
        self.command_tree
            .as_ref()
            .and_then(|tree| tree.mark.highest())
    }

    /// The table slot of the object a command id names, while it is live.
    pub fn command_slot(&self, id: CommandId) -> Option<usize> {
        let tree = self.command_tree.as_ref()?;
        tree.ids.get(&id).map(|(_, slot)| *slot)
    }

    /// Our layer (UNIV-7709, UNIV-7983): the name a command gives `object`,
    /// while it is in this instance's table: what a press or swipe report
    /// names it by (`command_name`). With no batch yet, every object is the
    /// file's.
    pub(crate) fn command_name_of(&self, object: &CoreHandle) -> Option<ObjectRef> {
        let slot = self
            .objects
            .iter()
            .position(|held| held.as_ref() == Some(object))?;
        match self.command_tree.as_deref() {
            Some(tree) => command_name(slot, tree.loaded_len, || {
                tree.ids
                    .iter()
                    .find(|(_, (_, held))| *held == slot)
                    .map(|(id, _)| *id)
            }),
            None => command_name(slot, self.objects.len(), || None),
        }
    }

    // ---- Check ----
    // `check_commands` is in the sibling module `artboard_command_check`.

    /// What import reads from a file's header, for the current version.
    pub(super) fn read_current_format_version(object: &mut dyn CoreObject) {
        let (major, minor) = (
            crate::mechanical_port::source::file::File::MAJOR_VERSION,
            crate::mechanical_port::source::file::File::MINOR_VERSION,
        );
        if let Some(text) = object.as_text_mut() {
            text.read_format_version(major, minor);
        }
        if let Some(image) = object.as_registry_any_mut().downcast_mut::<Image>() {
            image.read_format_version(major, minor);
        }
        if let Some(layout) = object.as_layout_component_mut() {
            layout.read_format_version(major, minor);
        }
    }

    // ---- Create ----

    fn apply_creates(root: &CoreHandle, plan: &mut Plan) -> Result<(), BatchError> {
        let arena = root
            .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
            .expect("a live artboard");
        let table_len = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.len())
            .expect("a live artboard");
        let max_slot = plan.creates.iter().map(|c| c.slot).max();
        for created in &mut plan.creates {
            let object = created.object.take().expect("made at check");
            let handle = arena.insert_boxed(object);
            created.handle = Some(handle);
        }
        if let Some(max_slot) = max_slot {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if artboard.objects.len() <= max_slot {
                    artboard.objects.resize(max_slot + 1, None);
                }
                for created in &plan.creates {
                    debug_assert!(
                        artboard.objects[created.slot].is_none(),
                        "a planned slot is empty"
                    );
                    artboard.objects[created.slot] = created.handle.clone();
                }
            });
        }
        // Each object a `Set` named an asset for takes it now, before it is
        // attached: an instance's objects hold their assets when they are
        // attached, which their copies of the file's carry. The asset lists
        // it among its referencers, which a drop takes back.
        let root_file = root.with_downcast::<Artboard, _>(Artboard::file);
        for created in &plan.creates {
            if let (Some(poster), Some(handle)) = (&created.poster, &created.handle) {
                let set = handle.with_downcast_mut::<crate::video::Video, _>(|video| {
                    video.set_poster(poster.clone())
                });
                debug_assert_eq!(set, Some(true), "only a Video takes a poster ImageAsset");
            }
            if created.kind == ScriptInputArtboardBase::TYPE_KEY
                && let Some(handle) = &created.handle
            {
                use crate::mechanical_port::source::artboard_referencer::ArtboardReferencerBehavior;
                let wired = handle.with_downcast_mut::<
                    crate::mechanical_port::source::script_input_artboard::ScriptInputArtboard,
                    _,
                >(|input| {
                    input.set_file(root_file.clone());
                    if let Some(source) = &created.asset {
                        input
                            .artboard_referencer_mut()
                            .set_referenced_artboard(Some(source.clone()));
                    }
                });
                debug_assert!(
                    wired.is_some(),
                    "ScriptInputArtboard handle matches its kind"
                );
                continue;
            }
            if let (Some(asset), Some(handle)) = (&created.asset, &created.handle) {
                let taken =
                    crate::mechanical_port::source::generated::core_registry::file_asset_referencer_set_asset_handle(
                        handle,
                        asset.clone(),
                    );
                debug_assert!(taken, "a kind that names an asset takes one");
            }
        }
        // Each scroll constraint a `Set` named physics for takes its own
        // clone of the named physics (from the file or from a command-created
        // `ScrollPhysics`), before it is attached, as import clones the one it
        // names. When a batch updates an existing `ScrollPhysics` template and
        // attaches a new `ScrollConstraint` to it in the same batch, advance a
        // shadow copy through `plan.sets[..set_limit]` in a single O(C + S)
        // pass so each constraint sees the template state at its own command
        // point while leaving the live template untouched if attach rolls back.
        let mut staged_by_limit: Vec<Vec<usize>> = Vec::new();
        let mut referenced_existing_physics: HashSet<CoreHandle> = HashSet::new();
        for (index, created) in plan.creates.iter().enumerate() {
            if let Some(PlannedPhysics::Handle(source, set_limit)) = &created.physics
                && *set_limit > 0
            {
                if staged_by_limit.is_empty() {
                    staged_by_limit.resize_with(plan.sets.len() + 1, Vec::new);
                }
                referenced_existing_physics.insert(source.clone());
                staged_by_limit[*set_limit].push(index);
            }
        }
        let mut shadow_physics: HashMap<CoreHandle, CoreHandle> = HashMap::new();
        if !staged_by_limit.is_empty() {
            for (set_index, set) in plan.sets.iter().enumerate() {
                if referenced_existing_physics.contains(&set.object) {
                    let shadow = shadow_physics.entry(set.object.clone()).or_insert_with(|| {
                        set.object
                            .clone_occurrence_into(&arena)
                            .expect("scroll physics is cloneable")
                    });
                    let written = shadow
                        .with_mut(|object| {
                            write_field(object, set.property, &set.value, set.id_slot)
                        })
                        .unwrap_or(false);
                    debug_assert!(written, "checked Set on ScrollPhysics must write");
                }
                for &create_index in &staged_by_limit[set_index + 1] {
                    let created = &plan.creates[create_index];
                    if let (Some(PlannedPhysics::Handle(source, _)), Some(handle)) =
                        (&created.physics, &created.handle)
                    {
                        let effective = shadow_physics.get(source).unwrap_or(source);
                        let clone = effective
                            .clone_occurrence_into(&arena)
                            .expect("scroll physics is cloneable");
                        let set = handle.with_downcast_mut::<
                            crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                            _,
                        >(|scroll| scroll.set_physics(clone));
                        debug_assert!(set.is_some(), "only a scroll constraint names physics");
                    }
                }
            }
            for (_, shadow) in shadow_physics {
                shadow.remove_occurrence();
            }
        }
        for created in &plan.creates {
            if let (Some(physics), Some(handle)) = (&created.physics, &created.handle) {
                let source = match physics {
                    PlannedPhysics::Handle(_, set_limit) if *set_limit > 0 => continue,
                    PlannedPhysics::Handle(handle, _) => handle,
                    PlannedPhysics::New(index) => plan.creates[*index]
                        .handle
                        .as_ref()
                        .expect("created scroll physics is inserted"),
                };
                let clone = source
                    .clone_occurrence_into(&arena)
                    .expect("scroll physics is cloneable");
                let set = handle.with_downcast_mut::<
                    crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                    _,
                >(|scroll| scroll.set_physics(clone));
                debug_assert!(set.is_some(), "only a scroll constraint names physics");
            }
        }
        let attach_indices = Self::attach_order(plan);
        let handles: Vec<(usize, u16, CoreHandle)> = attach_indices
            .iter()
            .map(|&index| {
                let created = &plan.creates[index];
                (
                    created.command,
                    created.kind,
                    created.handle.clone().expect("inserted"),
                )
            })
            .collect();
        let made: HashSet<CoreHandle> = handles
            .iter()
            .map(|(_, _, handle)| handle.clone())
            .collect();
        let flags_before = Self::path_flags_named_by(root, &made);
        if let Err(error) = Self::attach_created(root, &handles) {
            // Take back everything the batch made, by the drop's own code,
            // then what attaching it wrote on objects that existed before.
            let tops = Self::created_tops(root, plan);
            Self::remove_objects(root, &made, &tops);
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.objects.truncate(table_len);
            });
            Self::forget_dead_clips_and_masks(root);
            Self::restore_path_flags(&flags_before);
            return Err(error);
        }

        // Commit the ids and slots.
        if plan
            .creates
            .iter()
            .any(|created| created.kind == crate::video::Video::TYPE_KEY)
        {
            crate::video::bump_video_revision();
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            let tree = artboard.command_tree.get_or_insert_with(|| {
                Box::new(CommandTree {
                    loaded_len: table_len,
                    ..CommandTree::default()
                })
            });
            for created in &plan.creates {
                tree.ids.insert(
                    created.id,
                    (created.handle.clone().expect("inserted"), created.slot),
                );
            }
        });

        // Seat each element made under an object that existed before, in one
        // pass over the created objects and one merge pass over `object_order`.
        // Creates arrive parent before child, so every created object's top
        // element is inherited from its new parent in O(1).
        let create_count = plan.creates.len();
        let mut top_of: Vec<Option<usize>> = vec![None; create_count];
        let mut seating_items: Vec<SeatingItem> = Vec::new();
        let mut placeless: Vec<CoreHandle> = Vec::new();
        let mut parent_groups: Vec<(CoreHandle, Vec<(CoreHandle, Option<CoreHandle>)>)> =
            Vec::new();
        let mut parent_group_index: HashMap<CoreHandle, usize> = HashMap::new();
        for (index, created) in plan.creates.iter().enumerate() {
            let Some(handle) = created.handle.clone() else {
                continue;
            };
            match &created.parent {
                Some(Target::Existing(parent, _)) => {
                    let top_idx = seating_items.len();
                    top_of[index] = Some(top_idx);
                    let after_handle = created.after.as_ref().map(|after| match after {
                        Target::Existing(after_handle, _) => after_handle.clone(),
                        Target::New(after_index) => plan.creates[*after_index]
                            .handle
                            .clone()
                            .expect("inserted before"),
                    });
                    let after_seat = match &created.after {
                        None => SeatAfter::None,
                        Some(Target::Existing(after_handle, _)) => {
                            SeatAfter::Existing(after_handle.clone())
                        }
                        Some(Target::New(after_index)) => match top_of[*after_index] {
                            Some(prev_top) => SeatAfter::BatchItem(prev_top),
                            None => SeatAfter::Existing(
                                plan.creates[*after_index]
                                    .handle
                                    .clone()
                                    .expect("inserted before"),
                            ),
                        },
                    };
                    let group_idx =
                        *parent_group_index.entry(parent.clone()).or_insert_with(|| {
                            let next = parent_groups.len();
                            parent_groups.push((parent.clone(), Vec::new()));
                            next
                        });
                    parent_groups[group_idx]
                        .1
                        .push((handle.clone(), after_handle));
                    seating_items.push(SeatingItem {
                        element: handle,
                        parent: parent.clone(),
                        after: after_seat,
                        block: Vec::new(),
                    });
                }
                Some(Target::New(parent_index)) => {
                    top_of[index] = top_of[*parent_index];
                }
                None => {
                    placeless.push(handle);
                }
            }
        }
        for &index in &attach_indices {
            if let Some(top_idx) = top_of[index] {
                let handle = plan.creates[index].handle.clone().expect("inserted");
                seating_items[top_idx].block.push(handle);
            }
        }

        // Seat each existing parent's new children in one pass per parent
        // before computing tree intervals for `object_order` seating.
        #[cfg(test)]
        let t_seating = batch_timing_now();
        for (parent, placements) in &parent_groups {
            if placements.len() == 1 {
                let (element, after) = &placements[0];
                Self::place_element(parent, element, after.as_ref());
            } else {
                parent.with_mut(|object| {
                    if let Some(container) = object.as_container_component_mut() {
                        container.place_children(placements);
                    }
                });
            }
        }

        let mut base_order = root
            .with_downcast_mut::<Artboard, _>(|artboard| match artboard.object_order.take() {
                Some(order) => order,
                None => artboard
                    .objects
                    .iter()
                    .flatten()
                    .filter(|object| !made.contains(object))
                    .cloned()
                    .collect(),
            })
            .expect("a live artboard");
        Self::seat_blocks_batch(root, &mut base_order, seating_items);
        // A key frame interpolator has no place in the tree; it goes last.
        base_order.extend(placeless);
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.object_order = Some(base_order);
        });
        #[cfg(test)]
        if let Some(t) = t_seating {
            LAST_CREATE_SEATING.with(|slot| slot.set(t.elapsed()));
        }

        let mut resynced_containers: HashSet<CoreHandle> = HashSet::new();
        for (parent, _) in &parent_groups {
            if let Some(container) = Self::layout_container_of(parent)
                && resynced_containers.insert(container.clone())
            {
                LayoutComponent::sync_layout_children_occurrence(&container);
                LayoutComponent::mark_layout_tree_topology_dirty_occurrence(&container);
            }
        }
        // Newly created boxes have no previous layout; snap their first solve
        // so cascading their parent's layout transition before that solve
        // never glides them in from `(0, 0, 0, 0)` (UNIV-8206).
        for created in &plan.creates {
            if let Some(handle) = created.handle.as_ref() {
                handle.with_mut(|object| {
                    if let Some(layout) = object.as_layout_component_mut() {
                        layout.layout_data.snap_bounds_once();
                    }
                });
            }
        }
        Ok(())
    }

    /// Whether an existing `ScriptedDrawable` already has a live Luau instance
    /// whose `init(self)` (if defined) has completed.
    fn scripted_drawable_is_live(drawable: &CoreHandle) -> bool {
        use crate::mechanical_port::source::scripted::scripted_object::INITS_BIT;
        drawable
            .with(|owner| {
                owner.as_scripted_object().is_some_and(|scripted| {
                    scripted.self_ref() != 0
                        && scripted.runtime_instance().is_some()
                        && scripted.inputs_hydrated()
                        && (scripted.implemented_methods() & INITS_BIT == 0
                            || scripted.user_lua_init_done())
                })
            })
            .unwrap_or(false)
    }

    /// Hydrate newly created `ScriptInput*` children attached to existing,
    /// already-live `ScriptedDrawable`s before any `Set` in the batch reaches
    /// those scripts (UNIV-8164).
    ///
    /// Returns the existing drawables hydrated here so
    /// [`Self::init_created_scripted_objects`] skips them after the rebuild.
    fn hydrate_created_inputs_on_live_drawables(creates: &[NewObject]) -> HashSet<CoreHandle> {
        use crate::mechanical_port::source::scripted::scripted_object::ScriptedObject;
        let mut hydrated_live_order: Vec<CoreHandle> = Vec::new();
        let mut hydrated_live: HashSet<CoreHandle> = HashSet::new();
        for created in creates {
            let Some(handle) = created.handle.as_ref() else {
                continue;
            };
            if is_script_input_kind(created.kind)
                && let Some(Target::Existing(drawable, _)) = created.parent.as_ref()
                && Self::scripted_drawable_is_live(drawable)
            {
                let _ = ScriptedObject::hydrate_script_input_occurrence(handle);
                if hydrated_live.insert(drawable.clone()) {
                    hydrated_live_order.push(drawable.clone());
                }
            }
        }
        for drawable in &hydrated_live_order {
            drawable.with_mut(|owner| {
                if let Some(drawable) = owner.as_scripted_drawable_mut() {
                    drawable.did_hydrate_script_inputs();
                }
            });
        }
        hydrated_live
    }

    /// Initialize newly created `ScriptedDrawable`s and existing
    /// `ScriptedDrawable`s whose script was not yet live when new inputs were
    /// attached in this batch.
    ///
    /// Runs after `apply_creates` (which attached the script asset and wired
    /// every created input onto its drawable in `on_added_clean`), `set_existing`
    /// (which updated any existing inputs), and `rebuild_derived_lists` (which
    /// wired dependencies and advancing components), matching
    /// `Artboard::initialize_handle`: `ScriptedObject::initialize_occurrence`
    /// creates the script table, then `ScriptedObject::hydrate_occurrence`
    /// writes every attached input before calling `init(self)` at most once per
    /// drawable per batch, without re-hydrating later inputs of the same batch
    /// over `init(self)` (UNIV-8164).
    fn init_created_scripted_objects(
        creates: &[NewObject],
        hydrated_live: &HashSet<CoreHandle>,
        deferred_artboard_owners: &[CoreHandle],
    ) {
        let mut initialized: HashSet<CoreHandle> = HashSet::new();
        for created in creates {
            let Some(handle) = created.handle.as_ref() else {
                continue;
            };
            if created.kind == ScriptedDrawableBase::TYPE_KEY {
                if initialized.insert(handle.clone()) {
                    Self::init_one_scripted_object(handle);
                }
            } else if is_script_input_kind(created.kind)
                && let Some(Target::Existing(drawable, _)) = created.parent.as_ref()
                && !hydrated_live.contains(drawable)
                && !Self::scripted_drawable_is_live(drawable)
                && initialized.insert(drawable.clone())
            {
                Self::init_one_scripted_object(drawable);
            }
        }
        for drawable in deferred_artboard_owners {
            if !hydrated_live.contains(drawable)
                && !Self::scripted_drawable_is_live(drawable)
                && initialized.insert(drawable.clone())
            {
                Self::init_one_scripted_object(drawable);
            }
        }
    }

    /// Path flags a new object may set on objects that existed before the
    /// batch, read before attaching: a clipping shape sets them on the
    /// shapes under its source, a follow path constraint or modifier on its
    /// target shape and its paths. Those are objects the new objects name by
    /// a table-id property, and their subtrees.
    fn path_flags_named_by(root: &CoreHandle, made: &HashSet<CoreHandle>) -> Vec<PathFlagsBefore> {
        let mut keys_by_kind: HashMap<u16, Vec<u16>> = HashMap::new();
        let mut named: Vec<CoreHandle> = Vec::new();
        let mut seen_named: HashSet<CoreHandle> = HashSet::new();
        root.with_downcast::<Artboard, _>(|artboard| {
            for object in made {
                let Some(kind) = object.core_type() else {
                    continue;
                };
                let keys = keys_by_kind
                    .entry(kind)
                    .or_insert_with(|| table_id_keys(kind));
                for &key in keys.iter() {
                    let Some(value) = CoreRegistry::get_uint_handle(object, key.into()) else {
                        continue;
                    };
                    if let Some(Some(existing)) = artboard.objects.get(value as usize)
                        && !made.contains(existing)
                        && seen_named.insert(existing.clone())
                    {
                        named.push(existing.clone());
                    }
                }
            }
        })
        .expect("a live artboard");
        let mut before = Vec::new();
        for root in named {
            let mut read = |handle: CoreHandle| {
                let flags = handle
                    .with(|object| {
                        if let Some(shape) = object.as_shape() {
                            Some(PathFlagsBefore::Shape(handle.clone(), shape.own_flags()))
                        } else {
                            object
                                .as_path()
                                .map(|path| PathFlagsBefore::Path(handle.clone(), path.flags()))
                        }
                    })
                    .flatten();
                before.extend(flags);
                true
            };
            // A named object may be no container (a scroll constraint, a
            // group effect); then it is its whole subtree.
            if root.is_type_of(
                crate::mechanical_port::source::generated::container_component_base::ContainerComponentBase::TYPE_KEY,
            ) {
                crate::mechanical_port::source::container_component::ContainerComponent::for_all(
                    &root, read,
                );
            } else {
                read(root);
            }
        }
        before
    }

    fn restore_path_flags(before: &[PathFlagsBefore]) {
        for entry in before {
            match entry {
                PathFlagsBefore::Shape(shape, flags) => {
                    shape.with(|object| {
                        if let Some(shape) = object.as_shape() {
                            shape.restore_own_flags(*flags);
                        }
                    });
                }
                PathFlagsBefore::Path(path, flags) => {
                    path.with(|object| {
                        if let Some(path) = object.as_path() {
                            path.restore_flags(*flags);
                        }
                    });
                }
            }
        }
    }

    /// A new clipping shape or layer mask registers on drawables when it is
    /// attached, some of which (under its source) existed before the batch.
    /// Each registration is appended, so taking out the ones that name a
    /// removed object leaves each list as it was before the batch.
    fn forget_dead_clips_and_masks(root: &CoreHandle) {
        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .expect("a live artboard");
        for object in objects.iter().flatten() {
            object.with_mut(|object| {
                if let Some(drawable) = object.as_drawable_mut() {
                    drawable.forget_dead_clips_and_masks();
                }
            });
        }
    }

    /// The elements made under objects that existed before the batch, in
    /// batch order: each with its parent and the sibling it goes after.
    fn created_tops(
        root: &CoreHandle,
        plan: &Plan,
    ) -> Vec<(CoreHandle, CoreHandle, Option<CoreHandle>)> {
        plan.creates
            .iter()
            .filter_map(|created| {
                if created.parent.is_none() && created.kind == EventBase::TYPE_KEY {
                    return Some((created.handle.clone()?, root.clone(), None));
                }
                let Some(Target::Existing(parent, _)) = &created.parent else {
                    return None;
                };
                let after = created.after.as_ref().map(|after| match after {
                    Target::Existing(handle, _) => handle.clone(),
                    Target::New(index) => plan.creates[*index]
                        .handle
                        .clone()
                        .expect("inserted before"),
                });
                Some((created.handle.clone()?, parent.clone(), after))
            })
            .collect()
    }

    /// The lifecycle of `initialize_handle`, on the batch's new objects only,
    /// in batch order: validate, every `on_added_dirty`, the picture mode
    /// cache, every `on_added_clean` with its special cases. Any status
    /// other than `Ok` fails the batch. The dependency edges are not wired
    /// here: the rebuild after the batch wires the whole graph, the new
    /// objects with it, in the order list's order.
    fn attach_created(
        root: &CoreHandle,
        created: &[(usize, u16, CoreHandle)],
    ) -> Result<(), BatchError> {
        let arena = root
            .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
            .expect("a live artboard");
        let mut context = RuntimeArtboardObjectContext {
            arena,
            root: root.clone(),
            instance: None,
        };
        let failed = |command: usize, kind: u16, status: StatusCode| BatchError {
            command,
            problem: BatchProblem::Lifecycle { kind, status },
        };
        let scroll_physics_under_constraint =
            |kind: u16, object: &CoreHandle, context: &dyn CoreContext| {
                if !is_scroll_physics_kind(kind) {
                    return false;
                }
                let parent_id = object
                    .with(|o| o.as_component().map(|c| c.base.parent_id()))
                    .flatten();
                parent_id.and_then(|id| context.resolve(id)).is_some_and(|parent| {
                parent.is_type_of(
                    crate::mechanical_port::source::generated::constraints::scrolling::scroll_constraint_base::ScrollConstraintBase::TYPE_KEY,
                )
            })
            };
        for (command, kind, object) in created {
            let valid = if scroll_physics_under_constraint(*kind, object, &context) {
                true
            } else {
                object
                    .with_mut(|object| object.validate(&mut context))
                    .unwrap_or(false)
            };
            if !valid {
                return Err(failed(*command, *kind, StatusCode::InvalidObject));
            }
        }
        for (command, kind, object) in created {
            let status = if scroll_physics_under_constraint(*kind, object, &context) {
                object
                    .with_mut(|object| {
                        object
                            .as_component_mut()
                            .map(|c| c.attach_to_non_container_parent(&mut context))
                    })
                    .flatten()
                    .unwrap_or(StatusCode::MissingObject)
            } else {
                object
                    .with_mut(|object| object.on_added_dirty(&mut context))
                    .unwrap_or(StatusCode::MissingObject)
            };
            if status != StatusCode::Ok {
                return Err(failed(*command, *kind, status));
            }
        }
        for (_, _, object) in created {
            crate::source::layout::picture_layout_mode::attached(object.clone());
        }
        for (command, kind, object) in created {
            let status = if object.is_type_of(
                crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::TYPE_KEY,
            ) {
                crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::on_added_clean_occurrence(object, &mut context)
            } else {
                object
                    .with_mut(|object| object.on_added_clean(&mut context))
                    .unwrap_or(StatusCode::MissingObject)
            };
            if status != StatusCode::Ok {
                return Err(failed(*command, *kind, status));
            }
        }
        Ok(())
    }

    /// Our layer (UNIV-7604, UNIV-8199, UNIV-8250): the order in which
    /// `attach_created` attaches `plan.creates` and `seat_blocks_batch` seats
    /// each new subtree into `object_order`. A batch lists what it makes as a
    /// file does: in batch order, which keeps interleaved file layouts (a rig's
    /// parts, skins and constraints, CSS records written after the last box).
    /// Two kinds of object are instead constrained to their place in the tree,
    /// in their parent's run and never past what follows them in the tree, the
    /// rule `seat_blocks_batch` keeps for a parent that existed before:
    ///
    /// - A child seated before an earlier sibling via `sibling_seat_index`
    ///   (together with its descendants) finishes before that sibling.
    /// - A layout box (and any descendants of a box seated early) finishes
    ///   before the next sibling of every new ancestor that has one: boxes are
    ///   laid out, read aloud and focused in tree order, and a box made in a
    ///   box whose later siblings the batch made first is read before them
    ///   (UNIV-8199).
    ///
    /// Ordering is resolved as a priority topological sort (smallest batch
    /// index first) over parent-before-child edges, exact `after` sibling
    /// edges, and virtual end-of-subtree barriers, so parent-before-child,
    /// exact sibling order, and layout tree order always hold simultaneously,
    /// even when non-layout siblings or containers sit between layout boxes
    /// (UNIV-8250). Every edge strictly increases tree pre-order rank, so the
    /// graph is always acyclic.
    fn attach_order(plan: &Plan) -> Vec<usize> {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;

        let len = plan.creates.len();
        if len <= 1 {
            return (0..len).collect();
        }

        let mut parent_of: Vec<Option<usize>> = vec![None; len];
        let mut first_child: Vec<Option<usize>> = vec![None; len];
        let mut last_child: Vec<Option<usize>> = vec![None; len];
        let mut sib_prev: Vec<Option<usize>> = vec![None; len];
        let mut sib_next: Vec<Option<usize>> = vec![None; len];
        // Earliest batch index at which `sib_next[u]` became `Some(_)`.
        let mut first_later_sib_at: Vec<usize> = vec![usize::MAX; len];
        // Inside a subtree whose root was seated before an earlier-created
        // sibling, so its descendants finish before that sibling.
        let mut in_reordered = vec![false; len];
        let mut any_reordered = false;

        for (index, created) in plan.creates.iter().enumerate() {
            let Some(Target::New(parent)) = created.parent else {
                continue;
            };
            debug_assert!(parent < index, "new parent must precede child in batch");
            parent_of[index] = Some(parent);
            let insert_after_sib = match created.after {
                Some(Target::New(after)) => {
                    if after < index
                        && matches!(plan.creates[after].parent, Some(Target::New(p)) if p == parent)
                    {
                        Some(after)
                    } else {
                        last_child[parent]
                    }
                }
                _ => first_child[parent].filter(|&first| {
                    let kind = plan.creates[first].kind;
                    kind == LayoutComponentStyleBase::TYPE_KEY
                        || crate::mechanical_port::source::core::Core::has_ancestor(
                            kind,
                            LayoutComponentStyleBase::TYPE_KEY,
                        )
                }),
            };
            if let Some(anchor) = insert_after_sib {
                let right = sib_next[anchor];
                sib_prev[index] = Some(anchor);
                sib_next[index] = right;
                sib_next[anchor] = Some(index);
                first_later_sib_at[anchor] = first_later_sib_at[anchor].min(index);
                if let Some(right) = right {
                    sib_prev[right] = Some(index);
                    first_later_sib_at[index] = first_later_sib_at[index].min(index);
                } else {
                    last_child[parent] = Some(index);
                }
            } else if let Some(first) = first_child[parent] {
                sib_next[index] = Some(first);
                sib_prev[first] = Some(index);
                first_child[parent] = Some(index);
                first_later_sib_at[index] = first_later_sib_at[index].min(index);
            } else {
                first_child[parent] = Some(index);
                last_child[parent] = Some(index);
            }

            if sib_next[index].is_some() || in_reordered[parent] {
                in_reordered[index] = true;
                any_reordered = true;
            }
        }

        // Single O(N) top-down pass: a layout box `index` was seated early iff
        // some strict new ancestor `a` already had `sib_next[a].is_some()` at
        // creation time (`first_later_sib_at[a] < index`), or an ancestor was
        // already seated early (UNIV-8250, UNIV-8216).
        let mut ancestor_later_sib_at = vec![usize::MAX; len];
        let mut placed_early = vec![false; len];
        let mut bubble_to_ancestor = vec![false; len];
        let mut any_placed_early = false;
        for (index, created) in plan.creates.iter().enumerate() {
            let layout = is_layout_kind(created.kind);
            let early = match parent_of[index] {
                Some(parent) => {
                    let earliest = ancestor_later_sib_at[parent].min(first_later_sib_at[parent]);
                    ancestor_later_sib_at[index] = earliest;
                    placed_early[parent] || (layout && earliest < index)
                }
                None => false,
            };
            if early {
                placed_early[index] = true;
                any_placed_early = true;
            }
            bubble_to_ancestor[index] = layout || early;
        }

        // Fast path: when nothing was seated before an earlier sibling and no
        // layout box arrived after an ancestor's later sibling, every DAG edge
        // points forward in batch order.
        if !any_reordered && !any_placed_early {
            return (0..len).collect();
        }

        // Close `bubble_to_ancestor` upward to parents. Every new parent has
        // index < child, so one reverse pass closes the entire forest.
        for index in (0..len).rev() {
            if bubble_to_ancestor[index]
                && let Some(parent) = parent_of[index]
            {
                bubble_to_ancestor[parent] = true;
            }
        }

        // O(1) edges per node over real nodes `0..len` and virtual subtree
        // completion barriers `end[0..len]`:
        // - `parent -> first_child[parent]` and `u -> sib_next[u]` enforce
        //   parent-before-child and exact `after` sibling order;
        // - `u -> end[u]`;
        // - `end[u] -> end[parent]` when `bubble_to_ancestor[u] || in_reordered[parent]`;
        // - `end[u] -> sib_next[u]` when `bubble_to_ancestor[u] || in_reordered[u]`.
        let mut real_indeg = vec![0u8; len];
        let mut barrier_indeg = vec![1usize; len];
        for index in 0..len {
            if let Some(first) = first_child[index] {
                real_indeg[first] += 1;
            }
            if let Some(next) = sib_next[index] {
                real_indeg[next] += 1;
                if bubble_to_ancestor[index] || in_reordered[index] {
                    real_indeg[next] += 1;
                }
            }
            if let Some(parent) = parent_of[index]
                && (bubble_to_ancestor[index] || in_reordered[parent])
            {
                barrier_indeg[parent] += 1;
            }
        }

        let mut ready_real: BinaryHeap<Reverse<usize>> = BinaryHeap::with_capacity(len);
        let mut ready_barriers: Vec<usize> = Vec::with_capacity(len);
        for index in 0..len {
            if real_indeg[index] == 0 {
                ready_real.push(Reverse(index));
            }
        }

        let mut order = Vec::with_capacity(len);
        while let Some(Reverse(index)) = ready_real.pop() {
            order.push(index);
            if let Some(first) = first_child[index] {
                real_indeg[first] -= 1;
                if real_indeg[first] == 0 {
                    ready_real.push(Reverse(first));
                }
            }
            if let Some(next) = sib_next[index] {
                real_indeg[next] -= 1;
                if real_indeg[next] == 0 {
                    ready_real.push(Reverse(next));
                }
            }
            barrier_indeg[index] -= 1;
            if barrier_indeg[index] == 0 {
                ready_barriers.push(index);
            }
            while let Some(done) = ready_barriers.pop() {
                if let Some(next) = sib_next[done]
                    && (bubble_to_ancestor[done] || in_reordered[done])
                {
                    real_indeg[next] -= 1;
                    if real_indeg[next] == 0 {
                        ready_real.push(Reverse(next));
                    }
                }
                if let Some(parent) = parent_of[done]
                    && (bubble_to_ancestor[done] || in_reordered[parent])
                {
                    barrier_indeg[parent] -= 1;
                    if barrier_indeg[parent] == 0 {
                        ready_barriers.push(parent);
                    }
                }
            }
        }
        debug_assert_eq!(order.len(), len);
        order
    }

    /// `element` was appended to its parent's children (by attach, or by a
    /// move); move it to where `after` asks. With no `after` it goes first,
    /// after the parent's own style, which a box holds as its first child.
    fn place_element(parent: &CoreHandle, element: &CoreHandle, after: Option<&CoreHandle>) {
        let children = children_of(parent);
        let index = sibling_seat_index(&children, after, |first| {
            first != element && first.is_type_of(LayoutComponentStyleBase::TYPE_KEY)
        });
        parent.with_mut(|object| {
            if let Some(container) = object.as_container_component_mut() {
                container.place_child(element, index);
            }
        });
    }

    /// Seat one or more top-level blocks into `base_order` in a single merge
    /// pass, keeping every placement rule of `seat_block`: each block goes
    /// right after `after` and the objects of `after`'s subtree that follow it
    /// without a break, or right after the parent when `after` is none; but
    /// never past an object listed after the parent that follows the element in
    /// the tree. A file may write some of a subtree later (the CSS builders
    /// write every box's style and paints at the end), and those stay where
    /// they are: the element goes before what comes after `after`'s own run, as
    /// in the file, and before the parent's later children when `after` is one
    /// written at the end, so that boxes and shapes stay listed in tree order,
    /// as a file lists them.
    ///
    /// Tree intervals and the `MinMaxTree` over `base_order` are built once per
    /// batch, so each block's seat takes O(log n) and the merge takes one
    /// linear pass. Blocks landing in the same slot of `base_order` are emitted
    /// in tree preorder, which matches sequential `seat_block`.
    fn seat_blocks_batch(
        root: &CoreHandle,
        base_order: &mut Vec<CoreHandle>,
        items: Vec<SeatingItem>,
    ) {
        if items.is_empty() {
            return;
        }
        let intervals = Self::tree_intervals(root);
        let mut base_pos: HashMap<&CoreHandle, usize> = HashMap::with_capacity(base_order.len());
        for (idx, object) in base_order.iter().enumerate() {
            base_pos.entry(object).or_insert(idx);
        }
        let vals: Vec<usize> = base_order
            .iter()
            .map(|object| intervals.get(object).map_or(0, |&(enter, _)| enter + 1))
            .collect();
        let index_tree = MinMaxTree::new(&vals);

        let mut slots: Vec<usize> = Vec::with_capacity(items.len());
        let mut total_block_len = 0usize;
        for item in &items {
            total_block_len += item.block.len();
            let parent_pos = base_pos.get(&item.parent).copied();
            let element_enter = intervals.get(&item.element).map(|&(enter, _)| enter);
            let following = parent_pos
                .zip(element_enter)
                .and_then(|(parent_at, element_at)| {
                    index_tree.first_gt(parent_at + 1, element_at + 1)
                });
            let raw_at = match &item.after {
                SeatAfter::None => parent_pos.map(|at| at + 1).unwrap_or(base_order.len()),
                SeatAfter::BatchItem(prev) => slots[*prev],
                SeatAfter::Existing(after) => match base_pos.get(after).copied() {
                    None => base_order.len(),
                    Some(start) => match intervals.get(after).copied() {
                        Some((lo, hi)) => {
                            let before_end = index_tree.first_lt(start, lo + 1);
                            let after_end = index_tree.first_gt(start, hi);
                            match (before_end, after_end) {
                                (Some(a), Some(b)) => a.min(b),
                                (Some(a), None) | (None, Some(a)) => a,
                                (None, None) => base_order.len(),
                            }
                        }
                        None => {
                            start
                                + base_order[start..]
                                    .iter()
                                    .take_while(|object| is_within(object, after))
                                    .count()
                        }
                    },
                },
            };
            slots.push(following.map_or(raw_at, |following| raw_at.min(following)));
        }

        let mut scheduled: Vec<(usize, usize, usize)> = items
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let enter = intervals
                    .get(&item.element)
                    .map_or(usize::MAX, |&(enter, _)| enter);
                (slots[idx], enter, idx)
            })
            .collect();
        scheduled.sort_unstable();

        let mut merged = Vec::with_capacity(base_order.len() + total_block_len);
        let mut cursor = 0usize;
        for (slot, _, idx) in scheduled {
            if slot > cursor {
                merged.extend(base_order[cursor..slot].iter().cloned());
                cursor = slot;
            }
            merged.extend(items[idx].block.iter().cloned());
        }
        if cursor < base_order.len() {
            merged.extend(base_order[cursor..].iter().cloned());
        }
        *base_order = merged;
    }

    /// Our layer (UNIV-7604): what hangs on `element`'s parent, done again
    /// for `parent` (at table slot `parent_slot`), by the pieces attach runs,
    /// so attach and a move share them. It runs no `on_added_dirty` or
    /// `on_added_clean` on the subtree, whose own state stays; and it runs
    /// again as often as the parent changes.
    ///
    /// In order: a scroll constraint on `element` restyles the viewport it
    /// leaves; `element` leaves the old parent's children; `parentId` and
    /// the cached parent name the new one, which takes `element` among its
    /// children where `after` asks; everything in `element` reads what it
    /// keeps about its ancestors again (`derive_from_ancestors_within`);
    /// the old parent's layout children are synced, then the new parent's
    /// (the old first, so a node leaves one tree before it joins another);
    /// `element`'s layout node is marked dirty; and a scroll constraint on
    /// `element` restyles its new viewport. Layout animation and direction
    /// cascade in the rebuild that follows (`rebuild_derived_lists`). Answers
    /// the shapes whose sliced node changed.
    ///
    /// Dependency edges, collapse, scroll registration, draw order and the
    /// other derived lists are the rebuild's.
    pub(super) fn parent_changed(
        root: &CoreHandle,
        element: &CoreHandle,
        parent: &CoreHandle,
        parent_slot: usize,
        after: Option<&CoreHandle>,
    ) -> Vec<CoreHandle> {
        let below = children_of(element);
        let restyle_viewports = || {
            for child in &below {
                child.with_downcast::<
                    crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                    _,
                >(|scroll| scroll.mark_viewport_layout_style_dirty());
            }
        };
        restyle_viewports();
        let old = component_parent(element);
        if let Some(old) = &old {
            old.with_mut(|object| {
                if let Some(container) = object.as_container_component_mut() {
                    container.remove_child(element);
                }
            });
        }
        let arena = root
            .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
            .expect("a live artboard");
        let mut context = RuntimeArtboardObjectContext {
            arena,
            root: root.clone(),
            instance: None,
        };
        element.with_mut(|object| {
            let written = write_field(
                object,
                ComponentBase::PARENT_ID_PROPERTY_KEY,
                &CommandValue::Unsigned(parent_slot as u32),
                0,
            );
            debug_assert!(written, "every component reads parentId");
            if let Some(component) = object.as_component_mut() {
                component.resolve_parent(&mut context);
            }
        });
        Component::add_child_to_parent(parent, element.clone());
        Self::place_element(parent, element, after);
        let deformed = Self::derive_from_ancestors_within(element);
        if let Some(old) = &old {
            Self::resync_layout_parent(old);
        }
        Self::resync_layout_parent(parent);
        LayoutComponent::mark_layout_node_dirty_occurrence(element, false);
        restyle_viewports();
        deformed
    }

    /// Our layer (UNIV-7604): every fact an object in `element` keeps about
    /// its ancestors, read again from the tree as it stands, by the method
    /// its kind's attach hook reads it with (`derive_from_ancestors`): a
    /// transform component's transform parent, a shape's sliced node, a
    /// text input's scroll constraint and a scroll constraint's scroll mode.
    /// In tree order, `element` first. A move runs it once the box has its
    /// new parent, since every object in the box may read past that parent.
    /// What else an object keeps from attach it keeps about its own parent,
    /// which a move changes only for the box itself, or it registers once on
    /// an object a move does not change. Answers the shapes whose sliced
    /// node changed.
    fn derive_from_ancestors_within(element: &CoreHandle) -> Vec<CoreHandle> {
        use crate::mechanical_port::source::{
            constraints::scrolling::scroll_constraint::ScrollConstraint,
            text::text_input::TextInput,
        };
        let mut deformed = Vec::new();
        let mut stack = vec![element.clone()];
        while let Some(node) = stack.pop() {
            node.with_mut(|object| {
                if let Some(transform) = object.as_transform_component_mut() {
                    transform.derive_from_ancestors();
                }
            });
            let changed = node
                .with(|object| object.as_shape().map(|shape| shape.derive_from_ancestors()))
                .flatten()
                .unwrap_or(false);
            if changed {
                deformed.push(node.clone());
            }
            node.with_downcast_mut::<TextInput, _>(TextInput::derive_from_ancestors);
            node.with_downcast_mut::<ScrollConstraint, _>(ScrollConstraint::derive_from_ancestors);
            let mut children = children_of(&node);
            children.reverse();
            stack.extend(children);
        }
        deformed
    }

    /// The layout box whose layout children a change among `parent`'s
    /// children changes: `parent` when it is a box, else the nearest box
    /// above it through groups and solos, the containers a box's layout
    /// children are collected through (`is_transparent_layout_container`).
    /// Anything else (a shape, a text) stops the walk: no box lays out what
    /// is under it.
    fn layout_container_of(parent: &CoreHandle) -> Option<CoreHandle> {
        let mut current = parent.clone();
        loop {
            let is_box = current
                .with(|object| object.as_layout_component().is_some())
                .unwrap_or(false);
            if is_box {
                return Some(current);
            }
            if !is_transparent_layout_container(&current) {
                return None;
            }
            current = component_parent(&current)?;
        }
    }

    /// Our layer (UNIV-7710): `element` has started leaving (the exit owner
    /// set its flag, `Exits::start`), in the motion step of its batch,
    /// before the rebuild. The box laying out its parent's
    /// children syncs them again, as for a drop, and leaves it out
    /// (`LayoutComponent::is_leaving`), so its neighbors are laid out
    /// without it at the next layout. Hits, focus and the semantic tree read
    /// the same state where they decide (`left_focus_and_semantics`). It is
    /// drawn where it last stood, and so is every box in it, the boxes of
    /// the artboards it mounts included, for as long as it leaves: where a
    /// layout is solved, committed or moved on, a box in a leaving box is
    /// passed over (`LayoutComponent::is_within_leaving`), so nothing is
    /// done here. Leaving its parent's layout children, it keeps every
    /// solved output it had (`LayoutComponent::forget_solve_out_of_layout`
    /// says what leaving keeps), since its content is drawn from them.
    /// What it mounts plays on: only its layout holds.
    fn leave_parent_layout(element: &CoreHandle) {
        if let Some(parent) = component_parent(element) {
            Self::resync_layout_parent(&parent);
        }
    }

    /// The box laying out `parent`'s children solves its children again on
    /// the next layout: sync its layout children and mark its topology
    /// dirty. Create, Drop, Move and an exit's start all resync through
    /// here.
    fn resync_layout_parent(parent: &CoreHandle) {
        if let Some(container) = Self::layout_container_of(parent) {
            LayoutComponent::sync_layout_children_occurrence(&container);
            LayoutComponent::mark_layout_tree_topology_dirty_occurrence(&container);
        }
    }

    // ---- Move ----

    /// The handle a checked target names, once the creates are applied.
    fn handle_of(target: &Target, plan: &Plan) -> CoreHandle {
        match target {
            Target::Existing(handle, _) => handle.clone(),
            Target::New(index) => plan.creates[*index]
                .handle
                .clone()
                .expect("inserted before"),
        }
    }

    /// Apply all planned moves in batch order through one unified linear-time
    /// walk (`move_seating::apply_moves_unified`). Every check ran before the
    /// batch changed anything, so nothing here can fail. Answers the shapes
    /// whose sliced node changed.
    fn apply_moves(root: &CoreHandle, plan: &Plan) -> Vec<CoreHandle> {
        let resolved: Vec<(CoreHandle, CoreHandle, usize, Option<CoreHandle>)> = plan
            .moves
            .iter()
            .map(|planned| {
                let parent = Self::handle_of(&planned.parent, plan);
                let slot = match &planned.parent {
                    Target::Existing(_, slot) => *slot,
                    Target::New(index) => plan.creates[*index].slot,
                };
                let after = planned
                    .after
                    .as_ref()
                    .map(|after| Self::handle_of(after, plan));
                (planned.element.clone(), parent, slot, after)
            })
            .collect();
        move_seating::apply_moves_unified(root, &resolved)
    }

    /// After the rebuild, for each moved box: its transform, world
    /// transform and opacity are marked dirty through the rebuilt graph, so
    /// they reach everything under it; each box in it marks its layout node;
    /// and a box that left its parent takes its next layout at once (a
    /// transition would run from a frame measured in the old parent). Its
    /// focus and semantic nodes are `reconcile_focus_and_semantics`'s. Last,
    /// each shape in `deformed` (its sliced node changed) is marked as its
    /// sliced node marks it, so its paths, its gradients and what measures
    /// it read the new one: a world transform change alone builds the paths
    /// again only under a sliced node, so a shape moved out of one would
    /// keep its deformed paths.
    fn moved_after_rebuild(root: &CoreHandle, plan: &Plan, deformed: &[CoreHandle]) {
        for planned in &plan.moves {
            let element = &planned.element;
            crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(
                element.clone(),
            )
            .add_dirt(
                ComponentDirt::TRANSFORM
                    | ComponentDirt::WORLD_TRANSFORM
                    | ComponentDirt::RENDER_OPACITY,
                true,
            );
            let mut stack = vec![element.clone()];
            while let Some(node) = stack.pop() {
                if node.is_type_of(LayoutComponentBase::TYPE_KEY) {
                    LayoutComponent::mark_layout_node_dirty_occurrence(&node, false);
                }
                stack.extend(children_of(&node));
            }
            if planned.new_parent {
                element.with_mut(|object| {
                    if let Some(layout) = object.as_layout_component_mut() {
                        layout.layout_data.snap_bounds_once();
                    }
                });
            }
        }
        for shape in deformed {
            crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(
                shape.clone(),
            )
            .add_dirt(ComponentDirt::N_SLICER, true);
        }
    }

    /// Our layer (UNIV-7604): fit the focus and semantic trees to the
    /// batch's final tree, once per batch, after the rebuild, when every
    /// record the batch created is attached. Only records within a moved box
    /// or created by the batch can be out of place: no other object's
    /// ancestors changed. Created and moved records go through the same
    /// pass, and both trees take them in one order, `in_final_order`: by the
    /// place of the container that owns each record in the final tree, so
    /// the records of a container come before those of every container
    /// under it, whatever order the object table or the batch's commands
    /// hold them in. A node joins only under a node that has already taken
    /// its place, and a new node gets its id before any node joins under it.
    ///
    /// Each tree, in that order:
    /// - semantics, whose children have no order: a new node, or one whose
    ///   parent is not the node the final tree puts above it, is detached
    ///   (keeping its identity and its id) and registers again;
    /// - focus, whose children have an order: every node of those records
    ///   is detached first, without blur, since its place among its siblings
    ///   may have changed, and then each goes back, or in when it is new,
    ///   among its scope's nodes in tree order;
    /// - the focus flags: the chain above the focused node is cleared before
    ///   the focus step and set again, from the final tree, after it.
    ///
    /// No cycle can form. A node goes in under a node above it in the final
    /// tree, and at that point every attached node is under the node the
    /// final tree puts above it (or under a detached node), so the chain
    /// above the target leads up the final tree and never reaches the node
    /// going in.
    // ---- Sleep ----

    /// Compute before mutating the tree whether `plan.sleeps` changes any
    /// element's sleep state.
    fn preview_element_sleeps(sleeps: &[PlannedSleep]) -> bool {
        if sleeps.is_empty() {
            return false;
        }
        let mut final_existing: HashMap<CoreHandle, bool> = HashMap::new();
        let mut final_new: HashMap<usize, bool> = HashMap::new();
        for sleep in sleeps {
            match &sleep.target {
                Target::Existing(handle, _) => {
                    final_existing.insert(handle.clone(), sleep.asleep);
                }
                Target::New(index) => {
                    final_new.insert(*index, sleep.asleep);
                }
            }
        }
        if final_new.values().any(|&asleep| asleep) {
            return true;
        }
        final_existing
            .into_iter()
            .any(|(handle, asleep)| LayoutComponent::is_sleeping_box(&handle) != asleep)
    }

    /// Recursively cancel held pointer, press, drag, and scroll gestures on
    /// every live `StateMachineInstance` bound to any artboard mounted inside
    /// an `ArtboardHost` (`NestedArtboard` or `ArtboardComponentList`) that
    /// just entered sleep.
    fn cancel_nested_artboard_gestures(newly_sleeping: &HashSet<CoreHandle>) {
        use crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance;
        let mut pending_boards: Vec<CoreHandle> = Vec::new();
        let mut visited_boards: HashSet<CoreHandle> = HashSet::new();
        let enqueue_host_children =
            |host: &CoreHandle,
             visited: &mut HashSet<CoreHandle>,
             pending: &mut Vec<CoreHandle>| {
                let children: Vec<CoreHandle> = host
                    .with(|object| {
                        let host = object.as_artboard_host()?;
                        Some(
                            (0..host.artboard_count())
                                .filter_map(|i| host.artboard_instance(i as i32))
                                .map(|inst| inst.core_handle())
                                .collect(),
                        )
                    })
                    .flatten()
                    .unwrap_or_default();
                for child in children {
                    if visited.insert(child.clone()) {
                        pending.push(child);
                    }
                }
            };
        for handle in newly_sleeping {
            enqueue_host_children(handle, &mut visited_boards, &mut pending_boards);
        }
        if pending_boards.is_empty() {
            return;
        }
        let mut seen_machines: HashSet<usize> = HashSet::new();
        let mut machines: Vec<(
            RuntimeArtboardDirtyHandle,
            Rc<RefCell<StateMachineInstance>>,
        )> = Vec::new();
        while let Some(board) = pending_boards.pop() {
            if let Some(row) = board.artboard_dirty_handle() {
                for machine in row.live_bound_machines() {
                    if seen_machines.insert(Rc::as_ptr(&machine) as usize) {
                        machines.push((row.clone(), machine));
                    }
                }
            }
            let hosts: Vec<CoreHandle> = board
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard
                        .objects
                        .iter()
                        .flatten()
                        .filter(|h| h.with(|o| o.as_artboard_host().is_some()).unwrap_or(false))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            for host in &hosts {
                enqueue_host_children(host, &mut visited_boards, &mut pending_boards);
            }
        }
        for (row, machine) in machines {
            if let Ok(mut instance) = machine.try_borrow_mut() {
                instance.cancel_all_active_gestures();
            } else {
                // Machine is currently borrowed; mark it on its artboard dirty
                // handle so it drains cancellation on the next machine entry
                // or when the enclosing row wakes.
                row.defer_gesture_cancel(Rc::downgrade(&machine));
            }
        }
    }

    /// Flush any deferred sleep gesture cancels on artboards mounted under
    /// `objects` whose borrows have since been released.
    fn flush_deferred_nested_gestures(objects: &[CoreHandle]) {
        let mut pending_boards: Vec<CoreHandle> = Vec::new();
        let mut visited_boards: HashSet<CoreHandle> = HashSet::new();
        let enqueue_host_children =
            |host: &CoreHandle,
             visited: &mut HashSet<CoreHandle>,
             pending: &mut Vec<CoreHandle>| {
                let children: Vec<CoreHandle> = host
                    .with(|object| {
                        let host = object.as_artboard_host()?;
                        Some(
                            (0..host.artboard_count())
                                .filter_map(|i| host.artboard_instance(i as i32))
                                .map(|inst| inst.core_handle())
                                .collect(),
                        )
                    })
                    .flatten()
                    .unwrap_or_default();
                for child in children {
                    if visited.insert(child.clone()) {
                        pending.push(child);
                    }
                }
            };
        for handle in objects {
            enqueue_host_children(handle, &mut visited_boards, &mut pending_boards);
        }
        while let Some(board) = pending_boards.pop() {
            if let Some(row) = board.artboard_dirty_handle()
                && row.has_deferred_gesture_cancel()
            {
                row.flush_deferred_gesture_cancels();
            }
            let hosts: Vec<CoreHandle> = board
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard
                        .objects
                        .iter()
                        .flatten()
                        .filter(|h| h.with(|o| o.as_artboard_host().is_some()).unwrap_or(false))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            for host in &hosts {
                enqueue_host_children(host, &mut visited_boards, &mut pending_boards);
            }
        }
    }

    fn forget_dropped_sleeps(root: &CoreHandle) {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            if let Some(tree) = artboard.command_tree.as_mut() {
                tree.prune_dropped_sleeping(&artboard.objects);
            }
        });
    }

    /// Apply planned element `Command::Sleep` updates in batch order, resync
    /// each affected parent layout container once, and identify subtrees that
    /// woke up (either via `Sleep(_, false)` or via a `Move` out of a sleeping
    /// row into an awake parent) plus the final post-batch sleeping object set.
    fn apply_sleeps(
        root: &CoreHandle,
        plan: &Plan,
        was_sleeping_before: &HashSet<CoreHandle>,
    ) -> (Vec<CoreHandle>, bool, HashSet<CoreHandle>) {
        let mut changed_roots = Vec::new();
        let mut woke_roots = Vec::new();
        let mut per_box_initial: HashMap<CoreHandle, bool> = HashMap::new();
        let mut per_box_final: HashMap<CoreHandle, bool> = HashMap::new();
        if !plan.sleeps.is_empty() {
            let resolved: Vec<(CoreHandle, bool)> = plan
                .sleeps
                .iter()
                .map(|sleep| (Self::handle_of(&sleep.target, plan), sleep.asleep))
                // Skip boxes dropped or turned leaving later in the same batch.
                .filter(|(handle, _)| handle.is_alive() && !LayoutComponent::is_leaving_box(handle))
                .collect();
            let table_len = root
                .with_downcast::<Artboard, _>(|artboard| artboard.objects.len())
                .expect("a live artboard");
            for (handle, asleep) in &resolved {
                per_box_initial
                    .entry(handle.clone())
                    .or_insert_with(|| LayoutComponent::is_sleeping_box(handle));
                per_box_final.insert(handle.clone(), *asleep);
            }
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                let tree = artboard.command_tree.get_or_insert_with(|| {
                    Box::new(CommandTree {
                        loaded_len: table_len,
                        ..CommandTree::default()
                    })
                });
                for (handle, asleep) in resolved {
                    tree.set_sleeping_root(handle, asleep, &artboard.objects);
                }
            });
        }
        let now_sleeping = if Self::has_sleeping_handle(root)
            && (!plan.sleeps.is_empty() || !plan.moves.is_empty())
        {
            let post_objects: Vec<CoreHandle> = root
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard.objects.iter().flatten().cloned().collect()
                })
                .unwrap_or_default();
            Self::collect_sleeping_objects(root, &post_objects)
        } else {
            HashSet::new()
        };
        if !per_box_final.is_empty() {
            for (handle, final_asleep) in per_box_final {
                let was = per_box_initial.get(&handle).copied().unwrap_or(false);
                if was != final_asleep {
                    changed_roots.push(handle.clone());
                    if !final_asleep && !now_sleeping.contains(&handle) {
                        woke_roots.push(handle);
                    }
                }
            }
            // Deduplicate parent layout containers so sleeping or waking N
            // sibling rows under one container syncs its layout children once.
            let mut containers_seen: HashSet<CoreHandle> = HashSet::new();
            let mut containers: Vec<CoreHandle> = Vec::new();
            for handle in &changed_roots {
                if let Some(parent) = component_parent(handle)
                    && let Some(container) = Self::layout_container_of(&parent)
                    && containers_seen.insert(container.clone())
                {
                    containers.push(container);
                }
            }
            for container in &containers {
                LayoutComponent::sync_layout_children_occurrence(container);
                LayoutComponent::mark_layout_tree_topology_dirty_occurrence(container);
            }
        }
        let mut moved_sleep_boundary = false;
        if !plan.moves.is_empty() && (!was_sleeping_before.is_empty() || !now_sleeping.is_empty()) {
            for planned in &plan.moves {
                if !planned.element.is_alive() || LayoutComponent::is_leaving_box(&planned.element)
                {
                    continue;
                }
                let was_sleeping = was_sleeping_before.contains(&planned.element);
                let is_sleeping = now_sleeping.contains(&planned.element);
                if was_sleeping != is_sleeping {
                    moved_sleep_boundary = true;
                    if was_sleeping && !is_sleeping && !woke_roots.contains(&planned.element) {
                        woke_roots.push(planned.element.clone());
                    }
                }
            }
        }
        for handle in &woke_roots {
            handle.with_mut(|object| {
                if let Some(layout) = object.as_layout_component_mut() {
                    layout.mark_shown();
                }
            });
        }
        let sleep_boundary_changed = !changed_roots.is_empty() || moved_sleep_boundary;
        if sleep_boundary_changed {
            crate::video::bump_video_revision();
            Self::note_owed_time(root);
        }
        (woke_roots, sleep_boundary_changed, now_sleeping)
    }

    /// After `rebuild_derived_lists`, propagate any dirt accumulated inside
    /// woken subtrees while they were asleep (when their dependents were
    /// cleared) and mark their layout boxes dirty so every write made while
    /// asleep lands on the very first frame after wake.
    fn woke_after_rebuild(
        root: &CoreHandle,
        woke_roots: &[CoreHandle],
        now_sleeping: &HashSet<CoreHandle>,
    ) {
        use crate::mechanical_port::source::component::ComponentOccurrenceHandle;
        let awake_roots: Vec<CoreHandle> = woke_roots
            .iter()
            .filter(|handle| handle.is_alive() && !now_sleeping.contains(*handle))
            .cloned()
            .collect();
        if awake_roots.is_empty() {
            return;
        }
        let root_set: HashSet<CoreHandle> = awake_roots.iter().cloned().collect();
        let objects: Vec<CoreHandle> = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.objects.iter().flatten().cloned().collect()
            })
            .unwrap_or_default();
        let under_woken = Self::collect_objects_under_roots(root, &objects, &root_set);
        let woken_objects: Vec<CoreHandle> = objects
            .into_iter()
            .filter(|object| under_woken.contains(object) && !now_sleeping.contains(object))
            .collect();
        for object in &woken_objects {
            let (dirt, dependents) = object
                .with(|object| {
                    let component = object.as_component()?;
                    Some((
                        component.dirt() & !ComponentDirt::COLLAPSED,
                        component.dependents_snapshot(),
                    ))
                })
                .flatten()
                .unwrap_or((ComponentDirt::NONE, Default::default()));
            if dirt != ComponentDirt::NONE {
                for dependent in dependents.iter() {
                    dependent.add_dirt(dirt, true);
                }
            }
            if object.is_type_of(LayoutComponentBase::TYPE_KEY) {
                LayoutComponent::mark_layout_style_dirty_occurrence(object);
                LayoutComponent::mark_layout_node_dirty_occurrence(object, true);
            }
        }
        for woken in &awake_roots {
            ComponentOccurrenceHandle::Authored(woken.clone()).add_dirt(
                ComponentDirt::WORLD_TRANSFORM | ComponentDirt::RENDER_OPACITY,
                true,
            );
        }
        Self::flush_deferred_nested_gestures(&woken_objects);
    }

    fn reconcile_focus_and_semantics(root: &CoreHandle, plan: &Plan, sleep_boundary_changed: bool) {
        let (has_focus, has_semantics) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.focus_manager().is_some() && !artboard.focus_tree_deferred,
                    artboard.active_semantic_manager.is_some(),
                )
            })
            .unwrap_or((false, false));
        if !has_focus && !has_semantics {
            if plan.motions.starts_exits() || sleep_boundary_changed {
                Self::left_focus_and_semantics(root);
            }
            return;
        }
        let mut created: HashSet<CoreHandle> = HashSet::new();
        let mut records: Vec<CoreHandle> = Vec::new();
        let mut seen_records: HashSet<CoreHandle> = HashSet::new();
        let mut push_if_record = |object: &CoreHandle| {
            if (object.is_type_of(FocusData::TYPE_KEY)
                || object.is_type_of(SemanticDataBase::TYPE_KEY))
                && seen_records.insert(object.clone())
            {
                records.push(object.clone());
            }
        };
        for item in &plan.creates {
            if let Some(handle) = item.handle.as_ref() {
                if handle.is_type_of(FocusData::TYPE_KEY)
                    || handle.is_type_of(SemanticDataBase::TYPE_KEY)
                {
                    created.insert(handle.clone());
                    push_if_record(handle);
                }
            }
        }
        if !plan.moves.is_empty() {
            let mut visited: HashSet<CoreHandle> = HashSet::new();
            let mut stack: Vec<CoreHandle> = plan
                .moves
                .iter()
                .map(|planned| planned.element.clone())
                .collect();
            while let Some(node) = stack.pop() {
                if !visited.insert(node.clone()) {
                    continue;
                }
                push_if_record(&node);
                stack.extend(children_of(&node));
            }
        }
        if !records.is_empty() {
            let mut order = TreeOrderCmp::new(root);
            let records = Self::in_final_order(records, &mut order);
            if has_semantics {
                Self::reconcile_semantics(root, &records, &created);
            }
            if has_focus {
                Self::reconcile_focus(root, &records, &created, &mut order);
            }
        }
        if plan.motions.starts_exits() || sleep_boundary_changed {
            Self::left_focus_and_semantics(root);
        }
    }

    /// Our layer (UNIV-7710): after a batch that starts an exit. Focus and
    /// semantics read the leaving state where they decide what counts
    /// (`component_allows_focus_traversal`,
    /// `SemanticData::is_excluded_from_semantic_tree`), and keep their nodes
    /// until the drop; each is told to read it again here, once. Focus held
    /// in a leaving box moves as it does when its box hides
    /// (`drop_focus_if_focus_target_hidden`), and the semantic tree takes a
    /// structure refresh.
    fn left_focus_and_semantics(root: &CoreHandle) {
        let (focus, semantics) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.focus_manager(),
                    artboard.active_semantic_manager.clone(),
                )
            })
            .expect("a live artboard");
        if let Some(focus) = focus {
            focus.with_focus_manager_mut(|manager| {
                manager.mark_focusable_content_dirty();
                manager.drop_focus_if_focus_target_hidden();
            });
        }
        if let Some(semantics) = semantics {
            semantics
                .with_semantic_manager_mut(|manager| manager.mark_dirty(SemanticDirt::STRUCTURE));
        }
    }

    /// The one order the focus and semantic steps take records in: by the
    /// place of each record's container in the final tree, then by the
    /// record's own place. A container comes before every container under
    /// it, so a record comes after the records of every container above it;
    /// the place of a record alone would not do this, since a container's
    /// records can be written after the boxes it holds.
    fn in_final_order(mut records: Vec<CoreHandle>, order: &mut TreeOrderCmp) -> Vec<CoreHandle> {
        records.sort_by(|a, b| {
            let parent_ord = match (component_parent(a), component_parent(b)) {
                (Some(pa), Some(pb)) => order.cmp(&pa, &pb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            };
            parent_ord.then_with(|| order.cmp(a, b))
        });
        records
    }

    /// The semantic step of `reconcile_focus_and_semantics`. A record goes
    /// under its own semantic parent's node or, with none, where the build
    /// put the loaded ones (`register_with_manager`, as when it registered).
    fn reconcile_semantics(
        root: &CoreHandle,
        records: &[CoreHandle],
        created: &HashSet<CoreHandle>,
    ) {
        let (manager, fallback) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.active_semantic_manager.clone(),
                    artboard.semantic_tree_parent.clone(),
                )
            })
            .expect("a live artboard");
        let Some(manager) = manager else {
            return;
        };
        let boundary = root
            .with_downcast::<Artboard, _>(Artboard::semantic_boundary_node)
            .flatten();
        let semantic: Vec<&CoreHandle> = records
            .iter()
            .filter(|record| record.is_type_of(SemanticDataBase::TYPE_KEY))
            .collect();
        // In final order, a record's semantic parent has taken its place (or
        // joined, when the batch created it) before the record is looked at.
        for record in &semantic {
            // The node to detach before the record registers again: none for
            // a new record; for a loaded one, its node when it is not under
            // the node the final tree puts above it.
            let out_of_place = if created.contains(*record) {
                Some(None)
            } else {
                record
                    .with(|object| {
                        let data = object.as_semantic_data()?;
                        // A record the tree does not hold stays out of it.
                        if !data.manager_is(&manager) {
                            return None;
                        }
                        let node = data.existing_semantic_node()?;
                        let target = match data.find_parent_semantic_data_handle() {
                            Some(above) => above
                                .with(|above| {
                                    above
                                        .as_semantic_data()
                                        .and_then(SemanticData::existing_semantic_node)
                                })
                                .flatten(),
                            None => boundary.clone().or_else(|| fallback.clone()),
                        };
                        let now = node.borrow().parent();
                        let in_place = match (&now, &target) {
                            (Some(now), Some(target)) => Rc::ptr_eq(now, target),
                            (None, None) => true,
                            _ => false,
                        };
                        (!in_place).then_some(Some(node))
                    })
                    .flatten()
            };
            let Some(detach) = out_of_place else {
                continue;
            };
            if let Some(node) = detach {
                manager.remove_child(&node);
            }
            record.with_mut(|object| {
                if let Some(data) = object.as_semantic_data_mut() {
                    let node = data.register_with_manager(manager.clone(), fallback.clone());
                    debug_assert!(
                        node.borrow()
                            .parent()
                            .is_none_or(|parent| parent.borrow().id() != 0),
                        "a semantic node joins under a node that has taken its place"
                    );
                }
            });
        }
        // A move can change the written order of semantic siblings without
        // changing a parent, and a CSS artboard reads its siblings in written
        // order, which a refresh only sorts again for a change of structure.
        if !semantic.is_empty() {
            manager
                .with_semantic_manager_mut(|manager| manager.mark_dirty(SemanticDirt::STRUCTURE));
        }
    }

    /// The focus step of `reconcile_focus_and_semantics`. A focus record
    /// that is the first of its container's (the one the build gives a node)
    /// scopes the container's subtree; its node goes under the scope above
    /// the container, among that scope's nodes in tree order, as the build
    /// puts it.
    fn reconcile_focus(
        root: &CoreHandle,
        records: &[CoreHandle],
        created: &HashSet<CoreHandle>,
        order: &mut TreeOrderCmp,
    ) {
        let (manager, deferred, top) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.focus_manager(),
                    artboard.focus_tree_deferred,
                    artboard.focus_tree_parent.clone(),
                )
            })
            .expect("a live artboard");
        // A deferred tree takes created records when it is built.
        let Some(manager) = manager.filter(|_| !deferred) else {
            return;
        };
        let scopes: Vec<CoreHandle> = records
            .iter()
            .filter(|record| {
                record.is_type_of(FocusData::TYPE_KEY)
                    && component_parent(record).is_some_and(|container| {
                        children_of(&container)
                            .into_iter()
                            .find(|child| child.is_type_of(FocusData::TYPE_KEY))
                            .is_some_and(|first| &first == *record)
                    })
            })
            .cloned()
            .collect();
        if scopes.is_empty() {
            return;
        }
        let focused = manager.with_focus_manager(|manager| manager.primary_focus());
        let set_focus_above = |value: bool| {
            let mut current = focused.as_ref().and_then(|node| node.borrow().parent());
            while let Some(at) = current {
                at.borrow_mut().set_has_focus(value);
                current = at.borrow().parent();
            }
        };
        set_focus_above(false);
        // Every existing node here goes out first in one batch: a moved one
        // can keep its parent and still change its place among that parent's
        // nodes, and a sibling left where it was would misplace the nodes
        // that go in beside it.
        let to_detach: Vec<FocusNodeRef> = scopes
            .iter()
            .filter_map(|record| {
                record
                    .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                    .flatten()
            })
            .collect();
        if !to_detach.is_empty() {
            manager.with_focus_manager_mut(|manager| manager.detach_children_batch(&to_detach));
        }

        // Ensure every scope's FocusNode exists before resolving parent scopes
        // so a newly created child scope finds its newly created parent scope.
        let mut scope_nodes: Vec<(CoreHandle, FocusNodeRef)> = Vec::with_capacity(scopes.len());
        let mut known_owners: HashMap<
            *const RefCell<crate::mechanical_port::source::input::focus_node::FocusNode>,
            CoreHandle,
        > = HashMap::with_capacity(scopes.len());
        for record in &scopes {
            let node = if created.contains(record) {
                record.with_downcast_mut::<FocusData, _>(FocusData::focus_node)
            } else {
                record
                    .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                    .flatten()
            };
            if let Some(node) = node {
                known_owners.insert(Rc::as_ptr(&node), record.clone());
                scope_nodes.push((record.clone(), node));
            }
        }

        // Group incoming nodes by their target scope, preserving `in_final_order`.
        type TargetKey =
            Option<*const RefCell<crate::mechanical_port::source::input::focus_node::FocusNode>>;
        let mut groups: Vec<(Option<FocusNodeRef>, Vec<FocusNodeRef>)> = Vec::new();
        let mut group_index: HashMap<TargetKey, usize> = HashMap::new();
        for (record, node) in scope_nodes {
            let Some(container) = component_parent(&record) else {
                continue;
            };
            let target = match component_parent(&container).filter(|_| &container != root) {
                Some(above) => Self::focus_scope_above(root, &above),
                None => top.clone(),
            };
            let key = target.as_ref().map(Rc::as_ptr);
            let idx = *group_index.entry(key).or_insert_with(|| {
                let next = groups.len();
                groups.push((target.clone(), Vec::new()));
                next
            });
            groups[idx].1.push(node);
        }

        let mut fallback_owners: Option<
            HashMap<
                *const RefCell<crate::mechanical_port::source::input::focus_node::FocusNode>,
                CoreHandle,
            >,
        > = None;
        let mut owner_of = |node: &FocusNodeRef, order: &mut TreeOrderCmp| -> Option<CoreHandle> {
            let ptr = Rc::as_ptr(node);
            if let Some(owner) = known_owners.get(&ptr) {
                return Some(owner.clone());
            }
            if let Some(direct) = node
                .try_borrow()
                .ok()
                .and_then(|node| node.owner_handle().cloned())
                && order.is_in_tree(&direct)
            {
                return Some(direct);
            }
            fallback_owners
                .get_or_insert_with(|| Self::focus_node_owners(root))
                .get(&ptr)
                .cloned()
        };

        for (target, incoming) in groups {
            manager.with_focus_manager_mut(|manager| {
                manager.merge_detached_children(
                    target,
                    incoming,
                    |existing_node, incoming_node| {
                        let existing_owner = owner_of(existing_node, order)?;
                        let incoming_owner = owner_of(incoming_node, order)?;
                        Some(order.cmp(&existing_owner, &incoming_owner))
                    },
                );
            });
        }
        set_focus_above(true);
    }

    // ---- Drop ----

    /// Answers every object the drops removed from the table, in table
    /// order, each with the name a command gives it.
    fn apply_drops(root: &CoreHandle, plan: &Plan) -> Vec<(ObjectRef, CoreHandle)> {
        let (before, names) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.objects.clone(),
                    artboard
                        .command_tree
                        .as_deref()
                        .map(|tree| {
                            tree.ids
                                .iter()
                                .map(|(id, (_, slot))| (*slot, *id))
                                .collect::<HashMap<usize, CommandId>>()
                        })
                        .unwrap_or_default(),
                )
            })
            .expect("a live artboard");
        let tops: Vec<(CoreHandle, CoreHandle, Option<CoreHandle>)> = plan
            .drops
            .iter()
            .filter_map(|element| Some((element.clone(), component_parent(element)?, None)))
            .collect();
        Self::forget_focus_and_semantics(root, &plan.dropped);
        Self::forget_data_binds(root, &plan.dropped);
        let freed = Self::remove_objects(root, &plan.dropped, &tops);
        let loaded_len = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                let objects_len = artboard.objects.len();
                let tree = artboard.command_tree.get_or_insert_with(|| {
                    Box::new(CommandTree {
                        loaded_len: objects_len,
                        ..CommandTree::default()
                    })
                });
                tree.ids.retain(|_, (handle, _)| handle.is_alive());
                tree.loaded_len
            })
            .expect("a live artboard");
        let named: Vec<(ObjectRef, CoreHandle)> = freed
            .iter()
            .filter_map(|slot| {
                let object = before.get(*slot).cloned().flatten()?;
                let name = command_name(*slot, loaded_len, || names.get(slot).copied())?;
                Some((name, object))
            })
            .collect();
        Self::clear_stale_ids(
            root,
            &freed
                .into_iter()
                .filter(|slot| *slot >= loaded_len)
                .collect(),
        );
        named
    }

    /// Take `gone` out of the instance: each top element out of its
    /// parent's children, the order list, the table, the artboard's own
    /// sets, the file assets that list them, and the arena; then each old
    /// parent solves its children again. Answers the table slots it emptied.
    /// Used by `Drop` and to take back a batch whose attach failed. The
    /// graph edges and scroll content lists are the rebuild's.
    fn remove_objects(
        root: &CoreHandle,
        gone: &HashSet<CoreHandle>,
        tops: &[(CoreHandle, CoreHandle, Option<CoreHandle>)],
    ) -> Vec<usize> {
        let mut parents: Vec<CoreHandle> = Vec::new();
        for (element, parent, _) in tops {
            parent.with_mut(|object| {
                if let Some(container) = object.as_container_component_mut() {
                    container.remove_child(element);
                }
            });
            if !parents.contains(parent) {
                parents.push(parent.clone());
            }
        }
        let (freed, arena) = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(order) = artboard.object_order.as_mut() {
                    order.retain(|object| !gone.contains(object));
                }
                let mut freed = Vec::new();
                for (slot, entry) in artboard.objects.iter_mut().enumerate() {
                    if entry.as_ref().is_some_and(|object| gone.contains(object)) {
                        *entry = None;
                        freed.push(slot);
                    }
                }
                artboard
                    .dirty_layout
                    .retain(|object| !gone.contains(object));
                artboard
                    .scripted_objects
                    .erase_if(|object| gone.contains(object));
                if let Some(tree) = artboard.command_tree.as_ref() {
                    tree.motions.unbind_follow_sources(gone);
                }
                (freed, artboard.core_arena.clone())
            })
            .expect("a live artboard");
        // An image or a text style is listed on the file asset it shows; it
        // leaves that list as it leaves the instance.
        for object in gone {
            if object.is_type_of(crate::drag_source::DragSource::TYPE_KEY) {
                crate::drag_source::DragSource::clear_parent_offset_occurrence(object);
            }
            if object.is_type_of(crate::video::Video::TYPE_KEY) {
                crate::video::Video::dispose_occurrence(object);
                crate::video::bump_video_revision();
            }
            if object.is_type_of(crate::script_input_media::ScriptInputVideo::TYPE_KEY) {
                crate::script_input_media::ScriptInputVideo::dispose_playback_video_occurrence(
                    object,
                );
            }
            if object
                .with_downcast::<crate::css_layout::LayoutCssStyle, _>(|css| css.flight_key() != 0)
                .unwrap_or(false)
            {
                crate::hosted_scene::membership_changed_for(object);
            }
            object.with_mut(|core| {
                if let Some(referencer) = core.as_file_asset_referencer_mut() {
                    referencer.detach(object.clone());
                }
            });
        }
        // Drop the removed objects only once all are out of the arena. The
        // edges that survivors had to them go with the rebuild that follows,
        // which wires the graph again from what remains.
        let removed: Vec<Box<dyn CoreObject>> = gone
            .iter()
            .filter_map(|object| arena.remove(object))
            .collect();
        drop(removed);
        for parent in parents.iter().filter(|parent| parent.is_alive()) {
            Self::resync_layout_parent(parent);
        }
        freed
    }

    /// Objects that remain may hold a stored id naming a created object's
    /// slot a drop emptied. Point those at no object, as the empty slot
    /// does; the slot is never given again either.
    fn clear_stale_ids(root: &CoreHandle, freed: &HashSet<usize>) {
        if freed.is_empty() {
            return;
        }
        let remaining: Vec<CoreHandle> = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.objects.iter().flatten().cloned().collect()
            })
            .expect("a live artboard");
        let mut keys_by_kind: HashMap<u16, Vec<u16>> = HashMap::new();
        for object in remaining {
            let Some(kind) = object.core_type() else {
                continue;
            };
            let keys = keys_by_kind
                .entry(kind)
                .or_insert_with(|| table_id_keys(kind));
            for &key in keys.iter() {
                let stale = CoreRegistry::get_uint_handle(&object, key.into())
                    .is_some_and(|value| freed.contains(&(value as usize)));
                if stale {
                    object.with_mut(|object| {
                        write_field(object, key, &CommandValue::Unsigned(MISSING_ID), 0)
                    });
                }
            }
        }
    }

    /// Data binds whose target is dropped go with it, as the target's own
    /// bindings.
    fn forget_data_binds(root: &CoreHandle, gone: &HashSet<CoreHandle>) {
        let container = root
            .with_downcast::<Artboard, _>(|artboard| artboard.data_bind_container.clone())
            .expect("a live artboard");
        let binds = container.data_binds().to_vec();
        for bind in binds {
            let targets_gone = bind
                .with(|object| {
                    object
                        .as_data_bind()
                        .and_then(|bind| bind.target())
                        .is_some_and(|target| gone.contains(&target))
                })
                .unwrap_or(false);
            if targets_gone {
                container.remove_and_delete_data_bind(&bind);
                root.with_downcast_mut::<Artboard, _>(|artboard| {
                    for entry in artboard.objects.iter_mut() {
                        if entry.as_ref() == Some(&bind) {
                            *entry = None;
                        }
                    }
                });
            }
        }
    }

    /// Take the focus and semantic nodes of dropped objects out of their
    /// trees, with the trees of artboards they host, as the trees' own
    /// cleanup does for a whole artboard.
    fn forget_focus_and_semantics(root: &CoreHandle, gone: &HashSet<CoreHandle>) {
        let in_order: Vec<CoreHandle> = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .objects
                    .iter()
                    .flatten()
                    .filter(|object| gone.contains(*object))
                    .cloned()
                    .collect()
            })
            .expect("a live artboard");
        let nested: Vec<CoreHandle> = in_order
            .iter()
            .filter(|object| object.is_type_of(NestedArtboard::TYPE_KEY))
            .cloned()
            .collect();
        let lists: Vec<CoreHandle> = in_order
            .iter()
            .filter(|object| object.is_type_of(ArtboardComponentList::TYPE_KEY))
            .cloned()
            .collect();
        let (focus, semantics) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.focus_manager(),
                    artboard.active_semantic_manager.clone(),
                )
            })
            .expect("a live artboard");
        if let Some(manager) = focus {
            Self::cleanup_focus_tree_contents(
                &manager,
                in_order.iter().cloned().map(Some).collect(),
                nested.clone(),
                lists.clone(),
            );
        }
        let Some(manager) = semantics else {
            return;
        };
        for object in &in_order {
            if object.is_type_of(SemanticDataBase::TYPE_KEY) {
                object.with_mut(|object| {
                    if let Some(data) = object.as_semantic_data_mut() {
                        data.detach_if_managed_by(&manager);
                    }
                });
            }
        }
        let mut hosted = Vec::new();
        for host in &nested {
            hosted.extend(
                host.with(|host| host.nested_artboard_instance_handle())
                    .flatten(),
            );
        }
        for list in &lists {
            let rows = list
                .with(|list| {
                    let host = list.as_artboard_host()?;
                    Some(
                        (0..host.artboard_count() as i32)
                            .filter_map(|index| host.artboard_instance(index))
                            .collect::<Vec<_>>(),
                    )
                })
                .flatten()
                .unwrap_or_default();
            hosted.extend(rows);
        }
        for instance in hosted {
            if instance.with_artboard(|artboard| artboard.semantic_manager_is(&manager)) {
                instance.cleanup_semantic_tree();
            }
        }
    }

    // ---- After the rebuild ----

    /// Whether `property` of `object` is a signed integer in the schema.
    fn is_signed(object: &CoreHandle, property: u16) -> bool {
        object.core_type().is_some_and(|kind| {
            schema_property(kind, property)
                .is_some_and(|property| property.runtime_type == nuxie_schema::FieldKind::Int)
        })
    }

    /// Write a checked `Set` the one way a value reaches an object that
    /// exists (`write_existing`). Whether its value changed.
    fn set_existing(set: &ExistingSet, route: WriteRoute<'_>) -> bool {
        let object = &set.object;
        // Live Video.assetId and Video.posterAssetId rebinding and clearing
        // (`CommandValue::Asset("")`, UNIV-8051). Handled before `write_existing`
        // so `Video::set_asset_occurrence` sees the previous id/handle cleanly
        // and `posterAssetId` (a batch-only uint field) updates directly.
        if let Some(target_asset) = &set.asset
            && object.core_type() == Some(crate::video::Video::TYPE_KEY)
        {
            if set.property
                == crate::mechanical_port::source::generated::shapes::image_base::ImageBase::ASSET_ID_PROPERTY_KEY
            {
                return crate::video::Video::set_asset_occurrence(
                    object,
                    set.id_slot,
                    target_asset.clone(),
                );
            }
            if set.property == crate::video::properties::POSTER_ASSET_ID {
                return crate::video::Video::set_poster_occurrence(
                    object,
                    set.id_slot,
                    target_asset.clone(),
                );
            }
        }
        let value = match &set.value {
            CommandValue::Number(value) => ExistingValue::Number(*value),
            // A signed property takes its value by the int setter, decoded
            // as its decoder decodes the file's.
            CommandValue::Unsigned(value) if Self::is_signed(object, set.property) => {
                ExistingValue::Signed(CoreIntType::zigzag_decode(*value))
            }
            CommandValue::Unsigned(value) => ExistingValue::Unsigned(*value),
            // A text style's font by its index in the file: its change
            // callback takes the asset at that index of the style's file.
            CommandValue::Id(_) | CommandValue::Asset(_) => ExistingValue::Unsigned(set.id_slot),
            CommandValue::Bool(value) => ExistingValue::Bool(*value),
            CommandValue::Color(value) => ExistingValue::Color(*value as i32),
            CommandValue::Text(value) => ExistingValue::Text(value.clone()),
            CommandValue::Bytes(_) => {
                unreachable!("a set of bytes on an object that existed is refused")
            }
        };
        let written = write_existing(route, object, set.property, value);
        debug_assert!(written.is_some(), "a checked set reads its property");
        let mut changed = written.is_some_and(|written| written.changed);
        // Live Image.assetId rebinding is confined to the command path so
        // ordinary Rive numeric view-model bindings writing `Image.assetId`
        // keep upstream behavior. Rebind whenever the bound `ImageAsset` handle
        // differs (even if `set_asset_id_value` saw the same numeric slot).
        if let Some(target_asset) = &set.asset
            && object.core_type()
                == Some(crate::mechanical_port::source::generated::shapes::image_base::ImageBase::TYPE_KEY)
            && set.property
                == crate::mechanical_port::source::generated::shapes::image_base::ImageBase::ASSET_ID_PROPERTY_KEY
        {
            let current = object
                .with_downcast::<crate::mechanical_port::source::shapes::image::Image, _>(
                    crate::mechanical_port::source::shapes::image::Image::image_asset,
                )
                .flatten();
            if current != *target_asset {
                crate::mechanical_port::source::shapes::image::Image::set_asset_occurrence(
                    object,
                    target_asset.clone(),
                );
                changed = true;
            }
        }
        changed
    }

    /// What a `Value` set that changed its value reaches beyond its
    /// setter's change callback, on the batch path only (UNIV-7695, UNIV-8000):
    /// the one place that decides it.
    ///
    /// - A drawable's `drawableFlags` hidden bit is kept by semantic records
    ///   (`SemanticData::owner_visibility_resolved`) and layout box path
    ///   skipping (`visibility::hidden_flag_written`); at the pin the setter
    ///   has no change callback (include/rive/generated/drawable_base.hpp:55-65).
    /// - Any `LayerMask` whose content or coverage source encloses `set.object`
    ///   keeps offscreen canvases (`mask.dirty`) that a rebuild used to mark
    ///   dirty via `LayerMask::forget_registration`. Many `Value` setters
    ///   either have no runtime callback or call `add_dirt(..., false)`, which
    ///   does not cascade to dependent `LayerMask`s at the pin
    ///   (include/rive/component.hpp:216, src/component.cpp:111-133). Marking
    ///   enclosing masks here keeps every batch `Value` set current without
    ///   changing what an animation of a Rive-made file draws.
    /// - A layout style's `interpolationTime`, `directionValue`, or CSS
    ///   `direction` calls `mark_layout_style_dirty`, which clears inherited
    ///   interpolation and defers the cascade until `Artboard::update` (after
    ///   `update_pass_handle` lays out and commits bounds). Cascading the
    ///   owning layout subtree here gives children the new style before the
    ///   same frame's layout solve without needing a rebuild (UNIV-8206).
    /// Cascade layout animation and direction into `target` from the box the
    /// layout pass's own cascade reaches it from (`LayoutComponent::cascade_source_of`:
    /// for a hosted artboard root, the box that lays out its host, as when a
    /// list hosts a row), or from `target` itself when no box lays it out
    /// (UNIV-8206, UNIV-8218).
    pub(super) fn cascade_layout_style_for(target: &CoreHandle) {
        let from = LayoutComponent::cascade_source_of(target);
        LayoutComponent::cascade_layout_style_from_occurrence(&from, target);
    }

    fn value_set_reaches(root: &CoreHandle, set: &ExistingSet) {
        use crate::{
            css_layout::{keys as css_keys, visibility},
            mechanical_port::source::{
                generated::drawable_base::DrawableBase, layer_mask::LayerMask,
            },
        };
        if set.property == DrawableBase::DRAWABLE_FLAGS_PROPERTY_KEY {
            visibility::hidden_flag_written(&set.object);
        }
        if matches!(
            set.property,
            LayoutComponentStyleBase::INTERPOLATION_TIME_PROPERTY_KEY
                | LayoutComponentStyleBase::DIRECTION_VALUE_PROPERTY_KEY
                | css_keys::DIRECTION
        ) && let Some(owner) = component_parent(&set.object)
        {
            Self::cascade_layout_style_for(&owner);
        }
        LayerMask::mark_enclosing_dirty(root, &set.object);
    }

    /// The node of the nearest focus scope at or above `parent`: a container
    /// with a FocusData child scopes its subtree. At the top, the parent the
    /// tree was built under (None for a root artboard's own tree).
    fn focus_scope_above(root: &CoreHandle, parent: &CoreHandle) -> Option<FocusNodeRef> {
        let mut current = Some(parent.clone());
        while let Some(node) = current {
            let scope = children_of(&node).into_iter().find_map(|child| {
                child
                    .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                    .flatten()
            });
            if scope.is_some() {
                return scope;
            }
            if &node == root {
                break;
            }
            current = component_parent(&node);
        }
        root.with_downcast::<Artboard, _>(|artboard| artboard.focus_tree_parent.clone())
            .flatten()
    }

    /// Each focus node that can sit in one of this artboard's scopes, by
    /// node, with the object of this artboard whose place in the tree it
    /// takes: a focus record's own node; a nested artboard's scope node and
    /// every node of the artboard it shows; a component list's scope node
    /// (its rows' nodes sit under that).
    fn focus_node_owners(
        root: &CoreHandle,
    ) -> HashMap<
        *const RefCell<crate::mechanical_port::source::input::focus_node::FocusNode>,
        CoreHandle,
    > {
        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .unwrap_or_default();
        let mut owners = HashMap::new();
        for object in objects.iter().flatten() {
            let mut nodes = Vec::new();
            Self::focus_nodes_of(object, &mut nodes);
            for node in nodes {
                owners.insert(Rc::as_ptr(&node), object.clone());
            }
        }
        owners
    }

    /// The focus nodes `object` puts in a scope of its artboard: a focus
    /// record's node; a nested artboard's scope node, and the nodes of every
    /// object of the artboard it shows (which go in that scope, or in this
    /// one when the host has none); a component list's scope node.
    fn focus_nodes_of(object: &CoreHandle, nodes: &mut Vec<FocusNodeRef>) {
        nodes.extend(
            object
                .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                .flatten(),
        );
        nodes.extend(
            object
                .with_downcast::<ArtboardComponentList, _>(
                    ArtboardComponentList::list_scope_focus_node,
                )
                .flatten(),
        );
        nodes.extend(
            object
                .with_downcast::<NestedArtboard, _>(|nested| nested.focus_scope.clone())
                .flatten(),
        );
        let shown = object
            .with(|object| object.nested_artboard_instance_handle())
            .flatten()
            .and_then(|instance| {
                instance
                    .core_handle()
                    .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            })
            .unwrap_or_default();
        for inner in shown.iter().flatten() {
            Self::focus_nodes_of(inner, nodes);
        }
    }

    /// Each object's `(enter, exit)` interval in a DFS preorder walk of the
    /// tree, parents before children: `enter` equals `tree_positions`, and
    /// `object` is within `ancestor` iff `enter_a <= enter_o < exit_a`.
    fn tree_intervals(root: &CoreHandle) -> HashMap<CoreHandle, (usize, usize)> {
        let mut intervals: HashMap<CoreHandle, (usize, usize)> = HashMap::new();
        let mut stack: Vec<(CoreHandle, bool)> = vec![(root.clone(), false)];
        let mut time = 0usize;
        while let Some((node, exiting)) = stack.pop() {
            if exiting {
                if let Some(entry) = intervals.get_mut(&node) {
                    entry.1 = time;
                }
                continue;
            }
            if intervals.contains_key(&node) {
                continue;
            }
            let enter = time;
            time += 1;
            intervals.insert(node.clone(), (enter, enter));
            stack.push((node.clone(), true));
            let mut children = children_of(&node);
            children.reverse();
            for child in children {
                stack.push((child, false));
            }
        }
        intervals
    }

    /// Each object's place in a walk of the tree, parents before children.
    fn tree_positions(root: &CoreHandle) -> HashMap<CoreHandle, usize> {
        let mut positions = HashMap::new();
        let mut stack = vec![root.clone()];
        while let Some(node) = stack.pop() {
            if positions.contains_key(&node) {
                continue;
            }
            positions.insert(node.clone(), positions.len());
            let mut children = children_of(&node);
            children.reverse();
            stack.extend(children);
        }
        positions
    }
}

impl RuntimeArtboardInstanceHandle {
    /// Whether any command batch has allocated `CommandTree` on this instance.
    #[cfg(test)]
    pub(crate) fn has_command_tree(&self) -> bool {
        self.with_artboard(|artboard| artboard.command_tree.is_some())
    }

    /// Release `TreeSources` stored in `CommandTree` when a following machine
    /// drops. Never called for a file no batch has reached. Drops the removed
    /// `TreeSources` after releasing the artboard borrow so any
    /// `PressSemantic` listener unregistration cannot re-enter the artboard.
    pub(crate) fn forget_following_machine(&self, machine: &FollowingMachineWeak) {
        let removed = self.with_artboard_mut(|artboard| {
            artboard
                .command_tree
                .as_mut()
                .and_then(|tree| tree.forget_machine(machine))
        });
        drop(removed);
    }

    /// Our layer (UNIV-7709, UNIV-8082): store a machine's `TreeSources`
    /// (including press groups and semantic press registrations) on
    /// `Artboard::command_tree` at bind time when the loaded tree already
    /// holds a `pressable` `LayoutCssStyle` record. Never called for a file
    /// with no pressable records.
    pub(crate) fn store_following_machine_sources(
        &self,
        machine: FollowingMachineWeak,
        sources: crate::mechanical_port::source::animation::state_machine_instance::TreeSources,
    ) {
        self.with_artboard_mut(|artboard| {
            let objects_len = artboard.objects.len();
            let tree = artboard.command_tree.get_or_insert_with(|| {
                Box::new(CommandTree {
                    loaded_len: objects_len,
                    ..CommandTree::default()
                })
            });
            tree.set_machine_sources(machine, Some(sources));
        });
    }

    /// Our layer (UNIV-7709, UNIV-8082, UNIV-7944): record one press on
    /// `element` in `machine`'s `TreeSources` inside `CommandTree`, naming it
    /// as a command does and stamping its monotonic sequence for page-wide
    /// gathering.
    pub(crate) fn push_machine_press_report(
        &self,
        machine: &FollowingMachineWeak,
        element: &CoreHandle,
        kind: crate::mechanical_port::source::animation::press_group::PressKind,
        text: Option<crate::mechanical_port::source::animation::state_machine_instance::FieldText>,
    ) {
        static NEXT_HOST_PRESS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.with_artboard_mut(|artboard| {
            let Some(object) = artboard.command_name_of(element) else {
                return;
            };
            if let Some(tree) = artboard.command_tree.as_deref_mut()
                && let Some(sources) = tree.machine_sources_mut(machine)
            {
                let sequence = NEXT_HOST_PRESS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                sources.press_reports.push((
                    sequence,
                    crate::mechanical_port::source::animation::press_group::PressReport {
                        object,
                        path: Vec::new(),
                        rows: Vec::new(),
                        kind,
                        text,
                    },
                ));
            }
        });
    }

    /// Our layer (UNIV-7709, UNIV-8082): drain any screen-reader press taps
    /// queued for `machine` in `CommandTree`.
    pub(crate) fn take_machine_queued_semantic_presses(
        &self,
        machine: &FollowingMachineWeak,
    ) -> Vec<CoreHandle> {
        self.with_artboard(|artboard| {
            artboard
                .command_tree
                .as_deref()
                .and_then(|tree| tree.machine_sources(machine))
                .map(|sources| std::mem::take(&mut *sources.queued_semantic_presses.borrow_mut()))
                .unwrap_or_default()
        })
    }

    /// Our layer (UNIV-7709, UNIV-8082, UNIV-7944): drain `machine`'s
    /// sequenced press reports from `CommandTree`.
    pub(crate) fn take_machine_press_reports(
        &self,
        machine: &FollowingMachineWeak,
    ) -> Vec<(
        u64,
        crate::mechanical_port::source::animation::press_group::PressReport,
    )> {
        self.with_artboard_mut(|artboard| {
            artboard
                .command_tree
                .as_deref_mut()
                .and_then(|tree| tree.machine_sources_mut(machine))
                .map(|sources| std::mem::take(&mut sources.press_reports))
                .unwrap_or_default()
        })
    }

    /// Our layer (UNIV-7709, UNIV-8082): clear any screen-reader press taps
    /// queued for `machine` in `CommandTree` when resetting the machine.
    pub(crate) fn clear_machine_queued_semantic_presses(&self, machine: &FollowingMachineWeak) {
        self.with_artboard(|artboard| {
            if let Some(sources) = artboard
                .command_tree
                .as_deref()
                .and_then(|tree| tree.machine_sources(machine))
            {
                sources.queued_semantic_presses.borrow_mut().clear();
            }
        });
    }

    /// Whether `serve_text_style_weak` should record served styles on this
    /// artboard before a machine's first batch: true only for CSS-mode or
    /// command-built artboards, never for a non-CSS Rive-made file with no
    /// command batch.
    pub(crate) fn records_served_text_styles(&self) -> bool {
        self.with_artboard(|artboard| {
            artboard.command_tree.is_some() || artboard.base.base.is_css_mode()
        })
    }

    /// Our layer (UNIV-8082): record a text style served before the first batch
    /// when this artboard is CSS-mode or already has a `CommandTree`. Never
    /// records or allocates for a non-CSS Rive-made file with no command batch.
    pub(crate) fn record_served_text_style(
        &self,
        machine: std::rc::Weak<
            std::cell::RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
        text: CoreHandle,
        style: crate::mechanical_port::source::text::text_style_reference::TextStyleReferenceWeak,
    ) {
        self.with_artboard_mut(|artboard| {
            if artboard.command_tree.is_none() && !artboard.base.base.is_css_mode() {
                return;
            }
            let objects_len = artboard.objects.len();
            let tree = artboard.command_tree.get_or_insert_with(|| {
                Box::new(CommandTree {
                    loaded_len: objects_len,
                    ..CommandTree::default()
                })
            });
            tree.record_served_style(machine, text, style);
        });
    }

    /// Our layer (UNIV-8082): drain any served text styles recorded for
    /// `machine` on `CommandTree` before its first batch.
    pub(crate) fn take_served_text_styles(
        &self,
        machine: &std::rc::Weak<
            std::cell::RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
    ) -> Vec<(
        CoreHandle,
        crate::mechanical_port::source::text::text_style_reference::TextStyleReferenceWeak,
    )> {
        self.with_artboard_mut(|artboard| {
            artboard
                .command_tree
                .as_deref_mut()
                .map(|tree| tree.take_served_styles(machine))
                .unwrap_or_default()
        })
    }

    /// Our layer (UNIV-7604): apply one batch of commands to this instance;
    /// see `Artboard::apply_commands`. For the crate's tests: outside them a
    /// batch arrives through a driver round.
    #[cfg(test)]
    pub(crate) fn apply_commands(&self, commands: &[Command]) -> Result<BatchApplied, BatchError> {
        Artboard::apply_commands(&self.core_handle(), commands, WriteRoute::default())
    }

    #[cfg(test)]
    pub(crate) fn apply_commands_timed(
        &self,
        commands: &[Command],
    ) -> Result<(BatchApplied, BatchPhaseTimings), BatchError> {
        RECORD_BATCH_TIMINGS.with(|flag| flag.set(true));
        let result = Artboard::apply_commands(&self.core_handle(), commands, WriteRoute::default());
        RECORD_BATCH_TIMINGS.with(|flag| flag.set(false));
        set_record_rebuild_timings(false);
        let timings = LAST_BATCH_TIMINGS.with(Cell::get);
        result.map(|applied| (applied, timings))
    }

    /// The object a command id names, while it is live.
    pub fn command_object(&self, id: CommandId) -> Option<CoreHandle> {
        self.with_artboard(|artboard| artboard.command_object(id))
    }

    /// The tree revision of this instance; see `Artboard::tree_revision`.
    pub fn tree_revision(&self) -> u64 {
        self.with_artboard(|artboard| artboard.tree_revision())
    }
}

#[cfg(test)]
mod attach_order_tests {
    use super::*;
    use crate::mechanical_port::source::generated::{
        node_base::NodeBase, shapes::shape_base::ShapeBase,
    };

    fn new_obj(id: CommandId, kind: u16, parent: Option<usize>, after: Option<usize>) -> NewObject {
        NewObject {
            command: id as usize,
            id,
            kind,
            object: None,
            handle: None,
            slot: id as usize,
            parent: parent.map(Target::New),
            after: after.map(Target::New),
            asset: None,
            asset_explicitly_set: false,
            poster: None,
            physics: None,
        }
    }

    fn order_for(creates: Vec<NewObject>) -> Vec<usize> {
        let plan = Plan {
            creates,
            sets: Vec::new(),
            drops: Vec::new(),
            dropped: HashSet::new(),
            leaving_now: HashSet::new(),
            moves: Vec::new(),
            sleeps: Vec::new(),
            motions: artboard_motions::MotionPlan::default(),
            mark: IdMark::default(),
        };
        Artboard::attach_order(&plan)
    }

    fn pos(order: &[usize], idx: usize) -> usize {
        order
            .iter()
            .position(|&v| v == idx)
            .unwrap_or_else(|| panic!("index {idx} missing from {order:?}"))
    }

    /// UNIV-8250 case 2: a layout box `Child` created under a non-layout
    /// `Node` `H` under `A` (with or without a later layout sibling `X` after
    /// `H`) must never precede its own parent `H`, and must precede both `X`
    /// and `A`'s later sibling `B`.
    #[test]
    fn univ_8250_attach_order_never_places_child_before_non_layout_parent() {
        for with_x in [true, false] {
            let mut creates = vec![
                new_obj(1, LayoutComponentBase::TYPE_KEY, None, None),
                new_obj(2, LayoutComponentBase::TYPE_KEY, Some(0), None),
                new_obj(3, LayoutComponentBase::TYPE_KEY, Some(0), Some(1)),
                new_obj(4, NodeBase::TYPE_KEY, Some(1), None),
            ];
            let x_idx = if with_x {
                creates.push(new_obj(5, LayoutComponentBase::TYPE_KEY, Some(1), Some(3)));
                Some(4)
            } else {
                None
            };
            let child_idx = creates.len();
            creates.push(new_obj(6, LayoutComponentBase::TYPE_KEY, Some(3), None));

            let order = order_for(creates);
            assert!(
                pos(&order, 0) < pos(&order, 1)
                    && pos(&order, 1) < pos(&order, 3)
                    && pos(&order, 3) < pos(&order, child_idx)
                    && pos(&order, child_idx) < pos(&order, 2),
                "with_x={with_x}: expected P(0) < A(1) < H(3) < Child({child_idx}) < B(2), got {order:?}"
            );
            if let Some(x) = x_idx {
                assert!(
                    pos(&order, 3) < pos(&order, child_idx)
                        && pos(&order, child_idx) < pos(&order, x)
                        && pos(&order, x) < pos(&order, 2),
                    "with_x=true: expected H(3) < Child({child_idx}) < X({x}) < B(2), got {order:?}"
                );
            }
        }
    }

    /// UNIV-8250 case 1 and 3 directly on `attach_order`, plus preserving
    /// trailing non-layout batch order when nothing forces a move.
    #[test]
    fn univ_8250_attach_order_cases_and_trailing_preservation() {
        // Case 1: P, A, B, Shape H under A, Box X under A after H -> [P, A, H, X, B]
        let order1 = order_for(vec![
            new_obj(1, LayoutComponentBase::TYPE_KEY, None, None),
            new_obj(2, LayoutComponentBase::TYPE_KEY, Some(0), None),
            new_obj(3, LayoutComponentBase::TYPE_KEY, Some(0), Some(1)),
            new_obj(4, ShapeBase::TYPE_KEY, Some(1), None),
            new_obj(5, LayoutComponentBase::TYPE_KEY, Some(1), Some(3)),
        ]);
        assert_eq!(order1, vec![0, 1, 3, 4, 2]);

        // Case 3: P, A, B, Shape H under A, Box X under A after None -> A < X < B and X < H
        let order3 = order_for(vec![
            new_obj(1, LayoutComponentBase::TYPE_KEY, None, None),
            new_obj(2, LayoutComponentBase::TYPE_KEY, Some(0), None),
            new_obj(3, LayoutComponentBase::TYPE_KEY, Some(0), Some(1)),
            new_obj(4, ShapeBase::TYPE_KEY, Some(1), None),
            new_obj(5, LayoutComponentBase::TYPE_KEY, Some(1), None),
        ]);
        assert_eq!(order3, vec![0, 1, 4, 2, 3]);

        // Trailing non-layout records stay in exact batch order when unconstrained.
        let trailing = order_for(vec![
            new_obj(1, LayoutComponentBase::TYPE_KEY, None, None),
            new_obj(2, LayoutComponentBase::TYPE_KEY, Some(0), None),
            new_obj(3, LayoutComponentBase::TYPE_KEY, Some(0), Some(1)),
            new_obj(4, ShapeBase::TYPE_KEY, Some(1), None),
            new_obj(5, ShapeBase::TYPE_KEY, Some(2), None),
        ]);
        assert_eq!(trailing, vec![0, 1, 2, 3, 4]);
    }

    /// UNIV-8250: randomized invariant check over 500 mixed layout/non-layout
    /// trees with arbitrary `after: None` and `after: sibling` placements.
    /// Verifies permutation, parent-before-child, exact sibling order, and
    /// layout-box-before-ancestor-later-sibling simultaneously on every case.
    #[test]
    fn univ_8250_attach_order_preserves_all_invariants_on_random_mixed_trees() {
        let mut seed = 0x8250_u64;
        let mut next_u64 = || {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        let kinds = [
            LayoutComponentBase::TYPE_KEY,
            LayoutComponentBase::TYPE_KEY,
            NodeBase::TYPE_KEY,
            ShapeBase::TYPE_KEY,
            LayoutComponentStyleBase::TYPE_KEY,
        ];

        for case in 0..500 {
            let n = 3 + (next_u64() as usize % 24);
            let mut creates: Vec<NewObject> = Vec::with_capacity(n);
            let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
            let mut parents: Vec<Option<usize>> = vec![None; n];
            for idx in 0..n {
                let kind = kinds[next_u64() as usize % kinds.len()];
                let parent = if idx == 0 || next_u64() % 8 == 0 {
                    None
                } else {
                    Some(next_u64() as usize % idx)
                };
                let after = match parent {
                    None => None,
                    Some(p) => {
                        let sibs = &children[p];
                        if sibs.is_empty() || next_u64() % 3 == 0 {
                            None
                        } else {
                            Some(sibs[next_u64() as usize % sibs.len()])
                        }
                    }
                };
                if let Some(p) = parent {
                    let seat = sibling_seat_index(&children[p], after.as_ref(), |&first| {
                        let k = creates[first].kind;
                        k == LayoutComponentStyleBase::TYPE_KEY
                            || crate::mechanical_port::source::core::Core::has_ancestor(
                                k,
                                LayoutComponentStyleBase::TYPE_KEY,
                            )
                    });
                    children[p].insert(seat, idx);
                }
                parents[idx] = parent;
                creates.push(new_obj((idx + 1) as CommandId, kind, parent, after));
            }

            let kinds_copy: Vec<u16> = creates.iter().map(|c| c.kind).collect();
            let order = order_for(creates);
            assert_eq!(order.len(), n, "case {case}: length mismatch");
            let mut rank = vec![usize::MAX; n];
            for (r, &idx) in order.iter().enumerate() {
                assert_eq!(rank[idx], usize::MAX, "case {case}: duplicate {idx}");
                rank[idx] = r;
            }
            for idx in 0..n {
                // 1. Parent before child.
                if let Some(p) = parents[idx] {
                    assert!(
                        rank[p] < rank[idx],
                        "case {case}: child {idx} before parent {p} in {order:?}"
                    );
                }
                // 2. Exact sibling order.
                for pair in children[idx].windows(2) {
                    assert!(
                        rank[pair[0]] < rank[pair[1]],
                        "case {case}: sibling {} after {} under {idx} in {order:?}",
                        pair[0],
                        pair[1]
                    );
                }
                // 3. Layout box before every later sibling of every new ancestor.
                if is_layout_kind(kinds_copy[idx]) {
                    let mut cur = idx;
                    while let Some(p) = parents[cur] {
                        let cur_pos = children[p]
                            .iter()
                            .position(|&c| c == cur)
                            .expect("child in parent");
                        for &later in &children[p][cur_pos + 1..] {
                            assert!(
                                rank[idx] < rank[later],
                                "case {case}: layout box {idx} after ancestor {cur}'s later sibling {later} in {order:?}"
                            );
                        }
                        cur = p;
                    }
                }
            }
        }
    }

    /// UNIV-8250 / UNIV-8216: deep single-child layout chain (depth 1,000)
    /// followed by 20,000 layout children at the bottom (both appended and
    /// front-inserted with `after: None`) must stay O(N log N) without
    /// rescanning ancestors per child.
    #[test]
    fn univ_8250_attach_order_scales_linearly_on_deep_chain_with_many_bottom_children() {
        let depth = 1_000usize;
        let bottom_children = 20_000usize;

        for front_insert in [false, true] {
            let mut creates = Vec::with_capacity(depth + bottom_children);
            for i in 0..depth {
                let parent = (i > 0).then(|| i - 1);
                creates.push(new_obj(
                    (i + 1) as CommandId,
                    LayoutComponentBase::TYPE_KEY,
                    parent,
                    None,
                ));
            }
            let leaf = depth - 1;
            for j in 0..bottom_children {
                let idx = depth + j;
                let after = if front_insert || j == 0 {
                    None
                } else {
                    Some(idx - 1)
                };
                creates.push(new_obj(
                    (idx + 1) as CommandId,
                    LayoutComponentBase::TYPE_KEY,
                    Some(leaf),
                    after,
                ));
            }

            let order = order_for(creates);
            assert_eq!(order.len(), depth + bottom_children);
            assert_eq!(&order[..depth], &(0..depth).collect::<Vec<_>>()[..]);
            if front_insert {
                let expected_tail: Vec<usize> = (depth..depth + bottom_children).rev().collect();
                assert_eq!(&order[depth..], &expected_tail[..]);
            } else {
                let expected_tail: Vec<usize> = (depth..depth + bottom_children).collect();
                assert_eq!(&order[depth..], &expected_tail[..]);
            }
        }
    }

    // ---- Real batches: the plan `check_commands` makes, then the tree ----

    use super::super::artboard_commands_tests::{Live, flex_row_fixture, kind};

    /// A CSS box `id` under `parent`: the box, its style `id + 1`, and its
    /// CSS record `id + 2`.
    fn css_box(id: CommandId, parent: ObjectRef, after: Option<ObjectRef>) -> Vec<Command> {
        vec![
            Command::Create {
                id,
                kind: LayoutComponentBase::TYPE_KEY,
                parent: Some(parent),
                after,
            },
            Command::Create {
                id: id + 1,
                kind: LayoutComponentStyleBase::TYPE_KEY,
                parent: Some(ObjectRef::Id(id)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(id),
                property: LayoutComponentBase::STYLE_ID_PROPERTY_KEY,
                value: CommandValue::Id(ObjectRef::Id(id + 1)),
            },
            Command::Create {
                id: id + 2,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(id)),
                after: Some(ObjectRef::Id(id + 1)),
            },
        ]
    }

    /// What one real batch gives: `attach_order` over the plan
    /// `check_commands` makes, each create's id and new parent, and each
    /// create's object once the batch applies.
    struct Applied {
        order: Vec<usize>,
        parents: Vec<Option<usize>>,
        kinds: Vec<u16>,
        handles: Vec<CoreHandle>,
    }

    fn check_and_apply(live: &Live, commands: &[Command]) -> Result<Applied, String> {
        let root = live.loaded(0);
        let plan = Artboard::check_commands(&root, commands, Origin::Producer)
            .map_err(|error| format!("check refused the batch: {error:?}"))?;
        let order = Artboard::attach_order(&plan);
        let parents = plan
            .creates
            .iter()
            .map(|created| match created.parent {
                Some(Target::New(parent)) => Some(parent),
                _ => None,
            })
            .collect();
        let kinds = plan.creates.iter().map(|created| created.kind).collect();
        let ids: Vec<CommandId> = plan.creates.iter().map(|created| created.id).collect();
        drop(plan);
        live.apply(commands)
            .map_err(|error| format!("apply refused the batch: {error:?}"))?;
        let handles = ids.iter().map(|&id| live.object(id)).collect();
        Ok(Applied {
            order,
            parents,
            kinds,
            handles,
        })
    }

    /// The artboard's whole tree in preorder, from the artboard down, each
    /// object at its first place (a box lists its style twice).
    fn tree_preorder(live: &Live) -> Vec<CoreHandle> {
        let mut seen: HashSet<CoreHandle> = HashSet::new();
        let mut preorder = Vec::new();
        let mut stack = vec![live.loaded(0)];
        while let Some(object) = stack.pop() {
            if !seen.insert(object.clone()) {
                continue;
            }
            stack.extend(children_of(&object).into_iter().rev());
            preorder.push(object);
        }
        preorder
    }

    fn ranks(order: &[usize]) -> Vec<usize> {
        let mut rank = vec![usize::MAX; order.len()];
        for (at, &index) in order.iter().enumerate() {
            rank[index] = at;
        }
        rank
    }

    /// UNIV-8250 case 2, as the issue gives it: CSS box `P` holding `A` then
    /// `B`, a non-layout `Node` `H` under `A`, a box `X` under `A` with
    /// `after: H`, then a box `Child` under `H`.
    ///
    /// The check refuses this batch: a layout box is made only under a
    /// layout box (`ParentNotLayoutBox`), so no batch brings `attach_order` a
    /// box under a node. The test pins that refusal, then gives
    /// `attach_order` the creates the batch names, with each box's style
    /// records: `Child` is listed after its parent `H`, and `A`'s children
    /// past its style records are `[H, X]`, listed in that order.
    #[test]
    fn univ_8250_case_2_box_under_a_node_under_a_box() {
        let live = Live::load(&flex_row_fixture()).expect("flex row");
        live.frame(0.0);
        let mut commands = Vec::new();
        commands.extend(css_box(
            1000,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
        ));
        commands.extend(css_box(
            1100,
            ObjectRef::Id(1000),
            Some(ObjectRef::Id(1002)),
        ));
        commands.extend(css_box(
            1200,
            ObjectRef::Id(1000),
            Some(ObjectRef::Id(1100)),
        ));
        commands.push(Command::Create {
            id: 1300,
            kind: NodeBase::TYPE_KEY,
            parent: Some(ObjectRef::Id(1100)),
            after: None,
        });
        commands.extend(css_box(
            1400,
            ObjectRef::Id(1100),
            Some(ObjectRef::Id(1300)),
        ));
        commands.extend(css_box(1500, ObjectRef::Id(1300), None));

        let refused = Artboard::check_commands(&live.loaded(0), &commands, Origin::Producer)
            .err()
            .map(|error| error.problem);
        assert_eq!(
            refused,
            Some(BatchProblem::ParentNotLayoutBox(ObjectRef::Id(1300))),
            "the check refuses a box made under a node"
        );

        let (creates, children) = creates_and_children(&commands);
        let parents: Vec<Option<usize>> = creates
            .iter()
            .map(|created| match created.parent {
                Some(Target::New(parent)) => Some(parent),
                _ => None,
            })
            .collect();
        let index = |id: CommandId| {
            creates
                .iter()
                .position(|created| created.id == id)
                .unwrap_or_else(|| panic!("{id} among the creates"))
        };
        let (a, a_style, a_css, h, x, child) = (
            index(1100),
            index(1101),
            index(1102),
            index(1300),
            index(1400),
            index(1500),
        );
        let order = order_for(creates);
        let rank = ranks(&order);
        for (index, parent) in parents.iter().enumerate() {
            if let Some(parent) = *parent {
                assert!(
                    rank[parent] < rank[index],
                    "create {index} listed before its parent {parent}: {order:?}"
                );
            }
        }
        assert!(
            rank[h] < rank[child],
            "Child ({child}) listed before its parent H ({h}): {order:?}"
        );
        let a_children: Vec<usize> = children[a]
            .iter()
            .copied()
            .filter(|&each| each != a_style && each != a_css)
            .collect();
        assert_eq!(
            a_children,
            vec![h, x],
            "A's children past its style records are not [H, X]"
        );
        assert!(
            rank[h] < rank[x],
            "X ({x}) listed before its earlier sibling H ({h}): {order:?}"
        );
    }

    /// The creates of `commands` as `attach_order` takes them, each new
    /// parent and `after` by its position among the creates, and each new
    /// parent's final children as `sibling_seat_index` seats them.
    fn creates_and_children(commands: &[Command]) -> (Vec<NewObject>, Vec<Vec<usize>>) {
        let mut at: HashMap<CommandId, usize> = HashMap::new();
        let mut creates: Vec<NewObject> = Vec::new();
        let mut children: Vec<Vec<usize>> = Vec::new();
        for command in commands {
            let Command::Create {
                id,
                kind,
                parent,
                after,
            } = command
            else {
                continue;
            };
            let new = |reference: &Option<ObjectRef>| match reference {
                Some(ObjectRef::Id(id)) => Some(at[id]),
                _ => None,
            };
            let (parent, after) = (new(parent), new(after));
            let index = creates.len();
            if let Some(parent) = parent {
                let seat = sibling_seat_index(&children[parent], after.as_ref(), |&first| {
                    let first = creates[first].kind;
                    first == LayoutComponentStyleBase::TYPE_KEY
                        || crate::mechanical_port::source::core::Core::has_ancestor(
                            first,
                            LayoutComponentStyleBase::TYPE_KEY,
                        )
                });
                children[parent].insert(seat, index);
            }
            at.insert(*id, index);
            creates.push(new_obj(*id, *kind, parent, after));
            children.push(Vec::new());
        }
        (creates, children)
    }

    /// A small seeded generator (splitmix64), so a failing batch replays from
    /// its seed alone.
    struct Seeded(u64);

    impl Seeded {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// A place a generated object can go: an object that holds children,
    /// with the children it is known to hold for `after`, and whether it is
    /// a layout box.
    struct Holder {
        at: ObjectRef,
        children: Vec<ObjectRef>,
        is_box: bool,
    }

    /// One generated batch over `flex_row`: layout boxes, nodes and shapes,
    /// each with a random `after`, where the check takes them. A box goes
    /// under an existing box or a box made earlier in the batch
    /// (`ParentNotLayoutBox`); a node or shape goes under a box or node made
    /// earlier in the batch (`ParentNotNew`). Answers the commands, a line
    /// per object made, and whether every object made is a layout box.
    fn generated_batch(seed: u64) -> (Vec<Command>, Vec<String>, bool) {
        let mut rng = Seeded(seed);
        // The row (3) and its boxes "a" (6), "b" (11) and "c" (16), with the
        // children each holds in the fixture, fill records included.
        let mut existing = vec![
            Holder {
                at: ObjectRef::Loaded(3),
                children: [4, 5, 6, 11, 16].map(ObjectRef::Loaded).to_vec(),
                is_box: true,
            },
            Holder {
                at: ObjectRef::Loaded(6),
                children: [7, 8, 9].map(ObjectRef::Loaded).to_vec(),
                is_box: true,
            },
            Holder {
                at: ObjectRef::Loaded(11),
                children: [12, 13, 14].map(ObjectRef::Loaded).to_vec(),
                is_box: true,
            },
            Holder {
                at: ObjectRef::Loaded(16),
                children: [17, 18, 19].map(ObjectRef::Loaded).to_vec(),
                is_box: true,
            },
        ];
        let mut made: Vec<Holder> = Vec::new();
        let all_layout = rng.below(3) == 0;
        let count = 1 + rng.below(10);
        let mut next_id: CommandId = 1000;
        let mut commands = Vec::new();
        let mut lines = Vec::new();
        for _ in 0..count {
            // Nothing but a box goes under an existing object.
            let what = if all_layout || made.is_empty() {
                0
            } else {
                rng.below(4)
            };
            let is_box = what <= 1;
            let takers: Vec<usize> = (0..made.len())
                .filter(|&at| !is_box || made[at].is_box)
                .collect();
            let holder = if !is_box || (!takers.is_empty() && rng.below(4) != 0) {
                let at = takers[rng.below(takers.len())];
                &mut made[at]
            } else {
                let at = rng.below(existing.len());
                &mut existing[at]
            };
            let after = if holder.children.is_empty() || rng.below(3) == 0 {
                None
            } else {
                Some(holder.children[rng.below(holder.children.len())])
            };
            let parent = holder.at;
            let id = next_id;
            holder.children.push(ObjectRef::Id(id));
            let (name, holds) = match what {
                0 | 1 => {
                    commands.extend(css_box(id, parent, after));
                    next_id += 3;
                    (
                        "box",
                        Some(vec![ObjectRef::Id(id + 1), ObjectRef::Id(id + 2)]),
                    )
                }
                2 => {
                    commands.push(Command::Create {
                        id,
                        kind: NodeBase::TYPE_KEY,
                        parent: Some(parent),
                        after,
                    });
                    next_id += 1;
                    ("node", Some(Vec::new()))
                }
                _ => {
                    commands.push(Command::Create {
                        id,
                        kind: ShapeBase::TYPE_KEY,
                        parent: Some(parent),
                        after,
                    });
                    next_id += 1;
                    ("shape", None)
                }
            };
            if let Some(children) = holds {
                made.push(Holder {
                    at: ObjectRef::Id(id),
                    children,
                    is_box,
                });
            }
            lines.push(format!("{name} {id} under {parent:?} after {after:?}"));
        }
        (commands, lines, all_layout)
    }

    /// UNIV-8250: seeded generated mixed batches, each checked to its plan
    /// and applied to `flex_row`. `attach_order` lists every parent before
    /// its children, lists each new parent's children in the order of its
    /// final child list, and, when every object made is a layout box, lists
    /// each new top subtree in its preorder. Once the batch applies,
    /// `object_order` lists the objects made (the boxes made, in a mixed
    /// batch) in the tree's order.
    #[test]
    fn univ_8250_attach_order_holds_over_generated_mixed_batches() {
        // Every seed runs; each failure prints its seed and batch, and the
        // test fails at the end naming every failing seed.
        let mut failing: Vec<u64> = Vec::new();
        for case in 0..400u64 {
            let seed = 0x8250_0000_u64 + case;
            let run = std::panic::catch_unwind(move || check_generated_batch(seed));
            if run.is_err() {
                failing.push(seed);
            }
        }
        assert!(failing.is_empty(), "failing seeds: {failing:#x?}");
    }

    /// One seed of `univ_8250_attach_order_holds_over_generated_mixed_batches`.
    fn check_generated_batch(seed: u64) {
        let (commands, lines, all_layout) = generated_batch(seed);
        let context = || format!("seed {seed:#x}, batch:\n  {}", lines.join("\n  "));
        let live = Live::load(&flex_row_fixture()).expect("flex row");
        live.frame(0.0);
        let applied = check_and_apply(&live, &commands)
            .unwrap_or_else(|error| panic!("{}\n{error}", context()));
        let len = applied.handles.len();
        let rank = ranks(&applied.order);
        assert!(
            applied.order.len() == len && rank.iter().all(|&at| at < len),
            "{}\nattach_order is not a permutation: {:?}",
            context(),
            applied.order
        );
        let index_of: HashMap<CoreHandle, usize> = applied
            .handles
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, handle)| (handle, index))
            .collect();

        for (index, parent) in applied.parents.iter().enumerate() {
            if let Some(parent) = *parent {
                assert!(
                    rank[parent] < rank[index],
                    "{}\ncreate {index} listed before its parent {parent}: {:?}",
                    context(),
                    applied.order
                );
            }
        }

        // A box lists its style among its children twice, as upstream
        // does (`LayoutComponent::on_added_dirty` adds it again), so each
        // child counts at its first place.
        let children: Vec<Vec<usize>> = applied
            .handles
            .iter()
            .map(|handle| {
                let mut kids: Vec<usize> = Vec::new();
                for child in children_of(handle) {
                    let index = *index_of.get(&child).unwrap_or_else(|| {
                        panic!(
                            "{}\na new object holds an object it did not make",
                            context()
                        )
                    });
                    if !kids.contains(&index) {
                        kids.push(index);
                    }
                }
                kids
            })
            .collect();
        for (index, kids) in children.iter().enumerate() {
            for pair in kids.windows(2) {
                assert!(
                    rank[pair[0]] < rank[pair[1]],
                    "{}\nunder create {index}, final children {kids:?} listed out of order: {:?}",
                    context(),
                    applied.order
                );
            }
        }

        // Each new top subtree: a create whose parent existed before the
        // batch, with its descendants. Seating takes each one's run of
        // `attach_order` as its own block, so no order between them is
        // asked for.
        if all_layout {
            for top in (0..len).filter(|&index| applied.parents[index].is_none()) {
                let mut preorder = Vec::new();
                let mut stack = vec![top];
                while let Some(index) = stack.pop() {
                    preorder.push(index);
                    stack.extend(children[index].iter().rev());
                }
                let mut in_subtree = vec![false; len];
                for &index in &preorder {
                    in_subtree[index] = true;
                }
                let listed: Vec<usize> = applied
                    .order
                    .iter()
                    .copied()
                    .filter(|&index| in_subtree[index])
                    .collect();
                assert!(
                    listed == preorder,
                    "{}\nall-layout attach_order {:?} lists top subtree {top} as {listed:?}, not its preorder {preorder:?}",
                    context(),
                    applied.order
                );
            }
        }

        // What seating leaves: `object_order` lists the objects made in
        // the tree's order. In an all-layout batch that is every object
        // made; otherwise the layout boxes made, the order they are laid
        // out, read aloud and focused in (a non-layout record keeps its
        // batch place when nothing moves it, as a file writes it).
        let counted = |index: &usize| all_layout || is_layout_kind(applied.kinds[*index]);
        let seated: Vec<usize> = live
            .loaded(0)
            .with_downcast::<Artboard, _>(Artboard::ordered_objects)
            .expect("live artboard")
            .iter()
            .filter_map(|object| index_of.get(object).copied())
            .filter(counted)
            .collect();
        let in_tree: Vec<usize> = tree_preorder(&live)
            .iter()
            .filter_map(|object| index_of.get(object).copied())
            .filter(counted)
            .collect();
        assert!(
            seated == in_tree,
            "{}\nobject_order lists the objects made as {seated:?}, the tree as {in_tree:?}",
            context()
        );
    }
}
