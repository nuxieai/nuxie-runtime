//! Our layer (UNIV-7604): build and edit a live artboard instance's tree by
//! command. A batch of `Create`, `Set`, `Drop` and `Move` commands is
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
        component_base::ComponentBase,
        draw_target_base::DrawTargetBase,
        drawable_base::DrawableBase,
        layout::{
            layout_component_style_base::LayoutComponentStyleBase,
            layout_sizing_style_base::LayoutSizingStyleBase,
        },
        nested_artboard_leaf_base::NestedArtboardLeafBase,
        semantic::semantic_data_base::SemanticDataBase,
        shapes::{
            clipping_shape_base::ClippingShapeBase,
            image_base::ImageBase,
            paint::{
                paint_image_base::PaintImageBase, shape_paint_base::ShapePaintBase,
                stroke_base::StrokeBase,
            },
            shape_base::ShapeBase,
        },
    },
    layout_component::{is_transparent_layout_container, layout_reaches},
    semantic::semantic_dirt::SemanticDirt,
    shapes::{image::Image, path_flags::PathFlags},
};
use std::ops::RangeInclusive;

/// An object a command names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectRef {
    /// An object created by command, by the id its `Create` gave it.
    Id(u32),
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Make an object of `kind` (a type key) under `parent`, right after its
    /// sibling `after`, or first when `after` is none.
    Create {
        id: u32,
        kind: u16,
        parent: ObjectRef,
        after: Option<ObjectRef>,
    },
    /// Write one property. On an object created in the same batch the value
    /// is written before the object is attached, as a file's would be.
    Set {
        object: ObjectRef,
        property: u16,
        value: CommandValue,
    },
    /// Take a layout box and everything under it out of the instance.
    Drop { element: ObjectRef },
    /// Place the layout box `id` (with everything under it) under the
    /// layout box `parent`, right after its child `after`, or first when
    /// `after` is none. The same objects move: their ids, slots and state
    /// stay.
    Move {
        id: ObjectRef,
        parent: ObjectRef,
        after: Option<ObjectRef>,
    },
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
    /// The id names an object that is live.
    IdInUse(u32),
    /// The id was given before and that object was dropped. Ids are never
    /// given twice.
    IdDropped(u32),
    /// No object of this type key can be made.
    UnknownKind(u16),
    /// The kind is not a component, so it has no place in the tree (every
    /// animation, state machine, listener, asset, data bind and the
    /// backboard).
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
    /// Under an object created in this batch, children go in batch order:
    /// `after` must be the last object created under it so far.
    AfterNotLast {
        after: Option<ObjectRef>,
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
    /// A `Set` would name a file asset (an image's or a text style's font):
    /// a file names its assets by index, and only import resolves that index
    /// into the asset, so a value written by command would never be read.
    /// Assets named by name come in stage 1d.
    NamesAnAsset {
        property: u16,
    },
    /// Only a layout box other than the artboard can be dropped.
    DropNotLayoutBox(ObjectRef),
    /// Nothing is dropped while a state machine instance is bound to this
    /// instance. A bound instance keeps the objects it was built from: its
    /// hit components, the targets its listeners act on and hold during a
    /// gesture, and the resets of the transitions it runs; a later advance
    /// or pointer event would read a dropped one (some of those reads expect
    /// a live object). Rebuilding them after a batch comes in stage 2. A
    /// create is applied: the new objects are not hit-tested until then.
    DropWhileStateMachineBound,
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
    /// Nothing is moved while a state machine instance is bound to this
    /// instance: each hit drawable it built keeps facts about its ancestors
    /// from when it was bound, so hover and bubbling would run through the
    /// old ones. Rebuilding them after a batch comes in stage 2
    /// (UNIV-7709), as for a drop.
    MoveWhileStateMachineBound,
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
}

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
    /// The command ids of the objects created, in batch order.
    pub created: Vec<u32>,
    /// Every object the batch took out of the table, in table order: each
    /// dropped element with everything under it. Each is named as a command
    /// names it: by its loaded table index, or by the id it was created
    /// with.
    pub dropped: Vec<ObjectRef>,
    /// The boxes the batch moved, in batch order, each as its `Move` named
    /// it. A move that leaves a box where it was is not listed.
    pub moved: Vec<ObjectRef>,
    /// The instance's tree revision after the batch. A batch that creates,
    /// drops or moves anything moves it by one; a batch of sets leaves it.
    pub revision: u64,
    /// Whether the derived lists were rebuilt: anything created, dropped,
    /// moved or set.
    pub rebuilt: bool,
    /// The removed objects themselves (each reads as gone), in the order of
    /// `dropped`, for the crate's own indexes of this instance's objects to
    /// prune by.
    pub(crate) removed: Vec<CoreHandle>,
}

/// What commands applied to one instance keep.
#[derive(Debug, Default)]
pub(super) struct CommandTree {
    /// Each live object created by command: its handle and table slot.
    ids: HashMap<u32, (CoreHandle, usize)>,
    /// Every id ever given, live or dropped.
    given: HashSet<u32>,
    /// The table's length when the first batch came. Slots below it belong
    /// to the loaded file. No slot is given twice: a created object takes a
    /// slot past every slot the table has had.
    loaded_len: usize,
    /// Moves by one with each batch that creates, drops or moves anything.
    revision: u64,
}

/// The value written to a stored id that names a slot a drop emptied: it
/// names no object, as the empty slot did.
const MISSING_ID: u32 = u32::MAX;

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
];

/// How a kind reads a table-id property once its object is attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdRead {
    /// Resolved from the stored id at each use: an emptied slot reads as no
    /// object, and a new value is read at the next use.
    AtEachUse,
    /// Resolved again by the property's change callback; between changes
    /// the object keeps the handle it resolved.
    WhenSet,
}

/// The table-id properties a kind reads again after its object is
/// attached. Every other one in `TABLE_ID_PROPERTIES` is resolved once,
/// when the object is attached, into a handle the object keeps:
/// LayoutComponent and TextValueRun `styleId`, ClippingShape and LayerMask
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
fn id_read_again(kind: u16, property: u16) -> Option<IdRead> {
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
const READ_AT_LOAD: &[(&str, &str)] = &[
    // The live move plan reads each box's flight key when the file loads.
    ("LayoutCssStyle", "flightKey"),
    // ScrollConstraint::import clones the backboard's physics it names.
    ("ScrollConstraint", "physicsId"),
];

/// The blend modes `Drawable::blend_mode` and a shape paint's blend mode
/// read: source over, additive, and screen through luminosity.
const BLEND_MODES: &[RangeInclusive<u32>] = &[3..=3, 12..=12, 14..=28];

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
    (ShapePaintBase::BLEND_MODE_VALUE_PROPERTY_KEY, BLEND_MODES),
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
];

/// Whether a whole-number `value` is one `property` takes.
fn value_accepted(property: u16, value: &CommandValue) -> bool {
    let CommandValue::Unsigned(value) = value else {
        return true;
    };
    ACCEPTED_VALUES
        .iter()
        .find(|(key, _)| *key == property)
        .is_none_or(|(_, ranges)| ranges.iter().any(|range| range.contains(value)))
}

/// Whether `property` of `kind` is listed in `list`.
fn listed(list: &[(&str, &str)], kind: u16, property: u16) -> bool {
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
    (is_table_id(kind, property) && id_read_again(kind, property).is_none())
        || listed(READ_WHEN_ATTACHED, kind, property)
}

/// Whether a `Set` of `property` on an existing object of `kind` is
/// refused because no change callback reports it (`NO_CHANGE_CALLBACK`).
pub(super) fn no_change_callback(kind: u16, property: u16) -> bool {
    listed(NO_CHANGE_CALLBACK, kind, property)
}

/// Whether the file format carries `property` of `kind`: a property its
/// decoder reads. The others are the runtime's own state.
fn is_file_property(kind: u16, property: u16) -> bool {
    schema_property(kind, property).is_none_or(|property| property.deserializes)
}

/// Properties that name a file asset by its index in the file. Only import
/// resolves that index into the asset (`NamesAnAsset`).
const ASSET_ID_PROPERTIES: &[(&str, &str)] = &[("TextStyle", "fontAssetId"), ("Image", "assetId")];

/// Whether `property` of `kind` names a file asset.
fn names_an_asset(kind: u16, property: u16) -> bool {
    let (Some(definition), Some(property)) = (
        nuxie_schema::definition_by_type_key(kind),
        schema_property(kind, property),
    ) else {
        return false;
    };
    ASSET_ID_PROPERTIES
        .iter()
        .any(|(owner, name)| definition.is_a(owner) && *name == property.name)
}

/// Whether `kind` registers itself on the object its `property` names.
fn registers_on_named(kind: u16, property: u16) -> bool {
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
    (
        "LiveFlight",
        "live moves are read from the file when it loads",
    ),
    ("ScriptedDrawable", "runs a script asset, tied at import"),
    ("ScriptedLayout", "runs a script asset, tied at import"),
    ("ScriptedPathEffect", "runs a script asset, tied at import"),
    (
        "ScrollPhysics",
        "belongs to the backboard; a scroll constraint takes it at import",
    ),
    ("AudioEvent", "plays an audio asset, tied at import"),
    (
        "Image",
        "shows an image asset, which a file names by index and only import \
         resolves; assets by name come in stage 1d",
    ),
    ("Video", "plays a media asset, tied at import"),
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
const REFUSED_FAMILIES: &[(&str, &str)] = &[
    (
        "ScriptInput",
        "an input of a script, which needs a script asset",
    ),
    (
        "ViewModel",
        "data binding belongs to the file's view models",
    ),
];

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

fn is_layout_kind(kind: u16) -> bool {
    kind == LayoutComponentBase::TYPE_KEY
        || crate::mechanical_port::source::core::Core::has_ancestor(
            kind,
            LayoutComponentBase::TYPE_KEY,
        )
}

/// The property's schema entry, if the schema knows it for this kind.
fn schema_property(kind: u16, property: u16) -> Option<&'static nuxie_schema::Property> {
    nuxie_schema::property_by_key_in_hierarchy(kind, property).map(|(_, property)| property)
}

pub(super) fn is_table_id(kind: u16, property: u16) -> bool {
    schema_property(kind, property).is_some_and(|property| {
        property.declared_type == "Id" && TABLE_ID_PROPERTIES.contains(&property.name)
    })
}

/// Every property of `kind` (with its ancestors) that names an object by
/// table index, other than `parentId`.
fn table_id_keys(kind: u16) -> Vec<u16> {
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
        .filter(|property| {
            property.declared_type == "Id"
                && property.key.int != ComponentBase::PARENT_ID_PROPERTY_KEY
                && TABLE_ID_PROPERTIES.contains(&property.name)
        })
        .map(|property| property.key.int)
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
        CommandValue::Id(_) => var_uint(id_slot.into(), &mut out),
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
/// callback. Answers whether the object's decoder took it.
fn write_field(
    object: &mut dyn CoreObject,
    property: u16,
    value: &CommandValue,
    id_slot: u32,
) -> bool {
    let bytes = encode(value, id_slot);
    let mut reader = BinaryReader::new(&bytes);
    object.deserialize(property, &mut reader) && !reader.has_error()
}

/// Whether `value` fits property `property` of `kind`.
fn value_fits(kind: u16, property: u16, value: &CommandValue) -> bool {
    let field = CoreRegistry::property_field_id(property.into());
    let declared = schema_property(kind, property).map(|property| property.declared_type);
    let table_id = is_table_id(kind, property);
    // Field kinds: uint and id 0, string and bytes 1, double 2, color 3,
    // bool 4 (core/field_types).
    match value {
        CommandValue::Unsigned(_) => field == 0 && !table_id,
        CommandValue::Id(_) => field == 0 && table_id,
        CommandValue::Text(_) => field == 1 && declared != Some("Bytes"),
        CommandValue::Bytes(_) => field == 1 && declared == Some("Bytes"),
        CommandValue::Number(_) => field == 2,
        CommandValue::Color(_) => field == 3,
        CommandValue::Bool(_) => field == 4,
    }
}

/// A command's object, resolved at check time.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// Live before the batch, with its table slot.
    Existing(CoreHandle, usize),
    /// Created earlier in this batch, by position among the batch's creates.
    New(usize),
}

struct NewObject {
    command: usize,
    id: u32,
    kind: u16,
    /// Made and written at check time; inserted at apply.
    object: Option<Box<dyn CoreObject>>,
    handle: Option<CoreHandle>,
    slot: usize,
    parent: Target,
    after: Option<Target>,
}

struct ExistingSet {
    object: CoreHandle,
    property: u16,
    value: CommandValue,
    id_slot: u32,
}

/// A shape's or a path's own path flags, read before a batch attaches.
enum PathFlagsBefore {
    Shape(CoreHandle, PathFlags),
    Path(CoreHandle, PathFlags),
}

/// A checked `Move` that changes the tree.
struct PlannedMove {
    /// The box as the command named it.
    id: ObjectRef,
    element: CoreHandle,
    parent: Target,
    after: Option<Target>,
    /// Whether the box leaves its parent (or only its place among the
    /// parent's children).
    new_parent: bool,
}

struct Plan {
    creates: Vec<NewObject>,
    sets: Vec<ExistingSet>,
    /// Each dropped element in batch order.
    drops: Vec<CoreHandle>,
    /// Every object inside a dropped element, the elements included.
    dropped: HashSet<CoreHandle>,
    /// Each move in batch order, no-op moves left out.
    moves: Vec<PlannedMove>,
}

/// A place in the tree as the batch will leave it: an object that existed
/// before the batch, or one it creates (by position among its creates).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Place {
    Old(CoreHandle),
    New(usize),
}

impl Place {
    fn of(target: &Target) -> Self {
        match target {
            Target::Existing(handle, _) => Self::Old(handle.clone()),
            Target::New(index) => Self::New(*index),
        }
    }
}

/// The tree as the batch will leave it, for checking moves before anything
/// changes: the live tree with the batch's creates placed and its drops
/// taken out, then each move applied in batch order. A parent's children
/// are read from the live tree the first time they are asked for.
struct TreeAfter<'a> {
    creates: &'a [NewObject],
    dropped: &'a HashSet<CoreHandle>,
    children: HashMap<Place, Vec<Place>>,
    parents: HashMap<Place, Option<Place>>,
}

impl<'a> TreeAfter<'a> {
    fn new(creates: &'a [NewObject], dropped: &'a HashSet<CoreHandle>) -> Self {
        Self {
            creates,
            dropped,
            children: HashMap::new(),
            parents: HashMap::new(),
        }
    }

    fn is_style(&self, place: &Place) -> bool {
        match place {
            Place::Old(handle) => handle.is_type_of(LayoutComponentStyleBase::TYPE_KEY),
            Place::New(index) => {
                let kind = self.creates[*index].kind;
                kind == LayoutComponentStyleBase::TYPE_KEY
                    || crate::mechanical_port::source::core::Core::has_ancestor(
                        kind,
                        LayoutComponentStyleBase::TYPE_KEY,
                    )
            }
        }
    }

    /// Where `place_element` puts a child: right after `after`, or first
    /// after a leading style.
    fn place_index(&self, children: &[Place], after: Option<&Place>) -> usize {
        match after {
            Some(after) => children
                .iter()
                .rposition(|child| child == after)
                .map_or(children.len(), |at| at + 1),
            None => usize::from(children.first().is_some_and(|first| self.is_style(first))),
        }
    }

    fn children(&mut self, parent: &Place) -> &mut Vec<Place> {
        if !self.children.contains_key(parent) {
            let mut children: Vec<Place> = match parent {
                Place::Old(handle) => children_of(handle)
                    .into_iter()
                    .filter(|child| !self.dropped.contains(child))
                    .map(Place::Old)
                    .collect(),
                Place::New(_) => Vec::new(),
            };
            for (index, created) in self.creates.iter().enumerate() {
                if &Place::of(&created.parent) != parent {
                    continue;
                }
                let at = match parent {
                    Place::Old(_) => {
                        let after = created.after.as_ref().map(Place::of);
                        self.place_index(&children, after.as_ref())
                    }
                    Place::New(_) => children.len(),
                };
                children.insert(at, Place::New(index));
            }
            self.children.insert(parent.clone(), children);
        }
        self.children.get_mut(parent).expect("just read")
    }

    fn parent(&self, place: &Place) -> Option<Place> {
        if let Some(parent) = self.parents.get(place) {
            return parent.clone();
        }
        match place {
            Place::Old(handle) => component_parent(handle).map(Place::Old),
            Place::New(index) => Some(Place::of(&self.creates[*index].parent)),
        }
    }

    fn is_within(&self, place: &Place, ancestor: &Place) -> bool {
        let mut current = Some(place.clone());
        while let Some(node) = current {
            if &node == ancestor {
                return true;
            }
            current = self.parent(&node);
        }
        false
    }

    /// Move `element` under `parent` after `after`; answers whether that
    /// changed the tree.
    fn apply_move(&mut self, element: &Place, parent: &Place, after: Option<&Place>) -> bool {
        let old_parent = self.parent(element).expect("a moved box has a parent");
        let old_children = self.children(&old_parent);
        let was = old_children
            .iter()
            .position(|child| child == element)
            .expect("a child of its parent");
        old_children.remove(was);
        let mut children = std::mem::take(self.children(parent));
        let at = self.place_index(&children, after);
        children.insert(at, element.clone());
        self.children.insert(parent.clone(), children);
        self.parents.insert(element.clone(), Some(parent.clone()));
        old_parent != *parent || at != was
    }
}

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

impl Artboard {
    /// Our layer (UNIV-7604): apply one batch of commands to this live
    /// instance. The batch is checked whole first, moves against the tree
    /// as the batch will leave it; a refused batch changes nothing. Creates
    /// are applied first, and if attaching a created object fails,
    /// everything the batch created is removed again and the error is
    /// returned. Then drops, then moves (a move cannot fail once checked).
    /// Then `Set`s on objects that existed before the batch go through the
    /// setters, with their change callbacks; then, if the batch created,
    /// dropped, moved or set anything, the derived lists are rebuilt once. A
    /// value is written before what is derived from it, as when a file
    /// loads: a set that decides what a derived list holds (a box's `clip`
    /// decides its clip proxy in the draw list) is read by the rebuild.
    /// Last, a batch that created or moved anything fits the focus and
    /// semantic trees to its final tree, once.
    ///
    /// A batch that applies answers its receipt: the ids it created, every
    /// object it removed and the boxes it moved, with the tree revision it
    /// moved to. Indexes of this instance's objects kept outside the
    /// artboard prune by it.
    pub fn apply_commands(
        root: &CoreHandle,
        commands: &[Command],
    ) -> Result<BatchApplied, BatchError> {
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
        let mut plan = Self::check_commands(root, commands)?;
        if !plan.creates.is_empty() {
            Self::apply_creates(root, &mut plan)?;
        }
        let mut removed = Vec::new();
        if !plan.drops.is_empty() {
            removed = Self::apply_drops(root, &plan);
        }
        let mut deformed = Vec::new();
        if !plan.moves.is_empty() {
            deformed = Self::apply_moves(root, &plan);
        }
        for set in &plan.sets {
            Self::set_existing(set);
        }
        let tree_changed =
            !plan.creates.is_empty() || !plan.drops.is_empty() || !plan.moves.is_empty();
        let rebuilt = tree_changed || !plan.sets.is_empty();
        if rebuilt {
            let status = Self::rebuild_derived_lists(root);
            debug_assert_eq!(status, StatusCode::Ok, "a checked instance rebuilds");
        }
        if !plan.moves.is_empty() {
            Self::moved_after_rebuild(root, &plan, &deformed);
        }
        if tree_changed {
            Self::reconcile_focus_and_semantics(root, &plan);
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
                tree.revision
            })
            .expect("a live artboard");
        let receipt = BatchApplied {
            created: plan.creates.iter().map(|created| created.id).collect(),
            dropped: removed.iter().map(|(name, _)| *name).collect(),
            moved: plan.moves.iter().map(|planned| planned.id).collect(),
            revision,
            rebuilt,
            removed: removed.into_iter().map(|(_, object)| object).collect(),
        };
        crate::hosted_scene::batch_applied(root, &receipt);
        Ok(receipt)
    }

    /// Our layer (UNIV-7604): whether this artboard can be copied. A copy
    /// is made from the table, in table order, and an instance whose tree
    /// a batch changed (it created, dropped or moved something) has a table
    /// whose order is not its tree's: what it created sits at the end and
    /// what it moved where it was loaded, seated in its tree by the order
    /// list. Copying it is refused.
    pub fn is_copyable(&self) -> bool {
        self.tree_revision() == 0
    }

    /// The tree revision of this instance: how many batches created,
    /// dropped or moved anything in it.
    pub fn tree_revision(&self) -> u64 {
        self.command_tree.as_ref().map_or(0, |tree| tree.revision)
    }

    /// The object a command id names, while it is live.
    pub fn command_object(&self, id: u32) -> Option<CoreHandle> {
        let tree = self.command_tree.as_ref()?;
        tree.ids.get(&id).map(|(handle, _)| handle.clone())
    }

    /// The table slot of the object a command id names, while it is live.
    pub fn command_slot(&self, id: u32) -> Option<usize> {
        let tree = self.command_tree.as_ref()?;
        tree.ids.get(&id).map(|(_, slot)| *slot)
    }

    // ---- Check ----

    fn check_commands(root: &CoreHandle, commands: &[Command]) -> Result<Plan, BatchError> {
        let (objects, loaded_len, ids, given) = root
            .with_downcast::<Artboard, _>(|artboard| {
                let tree = artboard.command_tree.as_deref();
                (
                    artboard.objects.clone(),
                    tree.map_or(artboard.objects.len(), |tree| tree.loaded_len),
                    tree.map(|tree| tree.ids.clone()).unwrap_or_default(),
                    tree.map(|tree| tree.given.clone()).unwrap_or_default(),
                )
            })
            .expect("a live artboard");
        let live = |reference: ObjectRef| -> Option<(CoreHandle, usize)> {
            match reference {
                ObjectRef::Loaded(index) => {
                    let index = index as usize;
                    (index < loaded_len)
                        .then(|| objects.get(index).cloned().flatten())
                        .flatten()
                        .filter(CoreHandle::is_alive)
                        .map(|handle| (handle, index))
                }
                ObjectRef::Id(id) => ids.get(&id).cloned(),
            }
        };
        let created_ids: HashSet<u32> = commands
            .iter()
            .filter_map(|command| match command {
                Command::Create { id, .. } => Some(*id),
                _ => None,
            })
            .collect();

        // Drops first: every other check needs to know what is dropped.
        let mut first_error: Option<BatchError> = None;
        let note = |error: BatchError, first: &mut Option<BatchError>| {
            if first
                .as_ref()
                .is_none_or(|first| error.command < first.command)
            {
                *first = Some(error);
            }
        };
        let mut drops: Vec<(usize, ObjectRef, CoreHandle)> = Vec::new();
        for (position, command) in commands.iter().enumerate() {
            let Command::Drop { element } = command else {
                continue;
            };
            let refuse = |problem| BatchError {
                command: position,
                problem,
            };
            let Some((handle, _)) = live(*element) else {
                let problem = match element {
                    ObjectRef::Id(id) if created_ids.contains(id) && !ids.contains_key(id) => {
                        BatchProblem::DropNewObject(*element)
                    }
                    _ => BatchProblem::NoSuchObject(*element),
                };
                note(refuse(problem), &mut first_error);
                continue;
            };
            if &handle == root {
                note(refuse(BatchProblem::DropRoot), &mut first_error);
            } else if !handle.is_type_of(LayoutComponentBase::TYPE_KEY) {
                note(
                    refuse(BatchProblem::DropNotLayoutBox(*element)),
                    &mut first_error,
                );
            } else if Self::shape_above(&handle) {
                note(
                    refuse(BatchProblem::ShapeAboveBox {
                        element: *element,
                        instead: INSTEAD_OF_A_BOX_UNDER_A_SHAPE,
                    }),
                    &mut first_error,
                );
            } else if drops.iter().any(|(_, _, other)| other == &handle) {
                note(refuse(BatchProblem::DropTwice(*element)), &mut first_error);
            } else {
                drops.push((position, *element, handle));
            }
        }
        if let Some((position, ..)) = drops.first()
            && root
                .artboard_dirty_handle()
                .is_some_and(|row| row.has_bound_state_machine())
        {
            note(
                BatchError {
                    command: *position,
                    problem: BatchProblem::DropWhileStateMachineBound,
                },
                &mut first_error,
            );
        }
        let mut kept_drops = Vec::new();
        let mut kept_positions = Vec::new();
        for (position, element, handle) in &drops {
            let outer = drops.iter().find(|(_, _, other)| {
                other != handle && component_parent(handle).is_some_and(|p| is_within(&p, other))
            });
            match outer {
                Some((_, outer, _)) => note(
                    BatchError {
                        command: *position,
                        problem: BatchProblem::DropInsideDrop { outer: *outer },
                    },
                    &mut first_error,
                ),
                None => {
                    kept_drops.push(handle.clone());
                    kept_positions.push((*position, handle.clone()));
                }
            }
        }
        let dropped = Self::objects_within(&objects, &kept_drops);
        if let Some(error) =
            Self::check_cut_references(&objects, loaded_len, &ids, &dropped, &kept_positions)
        {
            note(error, &mut first_error);
        }

        // Then every command in order.
        let mut creates: Vec<NewObject> = Vec::new();
        let mut new_by_id: HashMap<u32, usize> = HashMap::new();
        let mut last_child: HashMap<usize, usize> = HashMap::new();
        let mut sets = Vec::new();
        let mut next_slot = objects.len();
        let result: Result<(), BatchError> = (|| {
            for (position, command) in commands.iter().enumerate() {
                let refuse = |problem| BatchError {
                    command: position,
                    problem,
                };
                let resolve = |reference: ObjectRef,
                               new_by_id: &HashMap<u32, usize>|
                 -> Result<Target, BatchError> {
                    if let ObjectRef::Id(id) = reference
                        && let Some(&index) = new_by_id.get(&id)
                    {
                        return Ok(Target::New(index));
                    }
                    let Some((handle, slot)) = live(reference) else {
                        return Err(refuse(BatchProblem::NoSuchObject(reference)));
                    };
                    if dropped.contains(&handle) {
                        return Err(refuse(BatchProblem::BeingDropped(reference)));
                    }
                    Ok(Target::Existing(handle, slot))
                };
                let slot_of = |target: &Target, creates: &[NewObject]| match target {
                    Target::Existing(_, slot) => *slot,
                    Target::New(index) => creates[*index].slot,
                };
                match command {
                    Command::Create {
                        id,
                        kind,
                        parent,
                        after,
                    } => {
                        if ids.contains_key(id) || new_by_id.contains_key(id) {
                            return Err(refuse(BatchProblem::IdInUse(*id)));
                        }
                        if given.contains(id) {
                            return Err(refuse(BatchProblem::IdDropped(*id)));
                        }
                        let Some(mut object) = crate::make_core((*kind).into()) else {
                            return Err(refuse(BatchProblem::UnknownKind(*kind)));
                        };
                        if object.as_component().is_none() {
                            return Err(refuse(BatchProblem::NotAComponent(*kind)));
                        }
                        if let Some(reason) = refused_kind(*kind) {
                            return Err(refuse(BatchProblem::RefusedKind {
                                kind: *kind,
                                reason,
                            }));
                        }
                        let parent_target = resolve(*parent, &new_by_id)?;
                        if is_layout_kind(*kind) {
                            let parent_is_box = match &parent_target {
                                Target::Existing(handle, _) => {
                                    handle.is_type_of(LayoutComponentBase::TYPE_KEY)
                                }
                                Target::New(index) => is_layout_kind(creates[*index].kind),
                            };
                            if !parent_is_box {
                                return Err(refuse(BatchProblem::ParentNotLayoutBox(*parent)));
                            }
                        } else if matches!(parent_target, Target::Existing(..)) {
                            return Err(refuse(BatchProblem::ParentNotNew(*parent)));
                        }
                        let after_target = match (&parent_target, after) {
                            (_, None) => None,
                            (_, Some(after)) => Some(resolve(*after, &new_by_id)?),
                        };
                        match &parent_target {
                            Target::Existing(parent_handle, _) => {
                                if let Some(after_target) = &after_target {
                                    let is_child = match after_target {
                                        Target::Existing(handle, _) => {
                                            children_of(parent_handle).contains(handle)
                                        }
                                        Target::New(index) => {
                                            creates[*index].parent == parent_target
                                        }
                                    };
                                    if !is_child {
                                        return Err(refuse(BatchProblem::AfterNotChild {
                                            after: after.expect("after is given"),
                                            parent: *parent,
                                        }));
                                    }
                                }
                            }
                            Target::New(parent_index) => {
                                let last = last_child.get(parent_index).copied();
                                let fits = match (&after_target, last) {
                                    (None, None) => true,
                                    (Some(Target::New(index)), Some(last)) => *index == last,
                                    _ => false,
                                };
                                if !fits {
                                    return Err(refuse(BatchProblem::AfterNotLast {
                                        after: *after,
                                        parent: *parent,
                                    }));
                                }
                            }
                        }
                        let parent_slot = slot_of(&parent_target, &creates) as u32;
                        let written = write_field(
                            object.as_mut(),
                            ComponentBase::PARENT_ID_PROPERTY_KEY,
                            &CommandValue::Unsigned(parent_slot),
                            0,
                        );
                        debug_assert!(written, "every component reads parentId");
                        Self::read_current_format_version(object.as_mut());
                        // A new object takes a slot past every slot the table
                        // has had: a slot a drop emptied is never given again,
                        // so a slot held from before names nothing new.
                        let slot = next_slot;
                        next_slot += 1;
                        let index = creates.len();
                        if let Target::New(parent_index) = parent_target {
                            last_child.insert(parent_index, index);
                        }
                        new_by_id.insert(*id, index);
                        creates.push(NewObject {
                            command: position,
                            id: *id,
                            kind: *kind,
                            object: Some(object),
                            handle: None,
                            slot,
                            parent: parent_target,
                            after: after_target,
                        });
                    }
                    Command::Set {
                        object,
                        property,
                        value,
                    } => {
                        let target = resolve(*object, &new_by_id)?;
                        if *property == ComponentBase::PARENT_ID_PROPERTY_KEY {
                            return Err(refuse(BatchProblem::ParentIdNotSettable));
                        }
                        let kind = match &target {
                            Target::Existing(handle, _) => handle.core_type().unwrap_or_default(),
                            Target::New(index) => creates[*index].kind,
                        };
                        let supported = match &target {
                            Target::Existing(handle, _) => handle
                                .with(|object| {
                                    CoreRegistry::object_supports_property(
                                        object,
                                        (*property).into(),
                                    )
                                })
                                .unwrap_or(false),
                            Target::New(index) => CoreRegistry::object_supports_property(
                                creates[*index].object.as_deref().expect("made at check"),
                                (*property).into(),
                            ),
                        };
                        if !supported {
                            return Err(refuse(BatchProblem::PropertyNotOnKind {
                                kind,
                                property: *property,
                            }));
                        }
                        if !value_fits(kind, *property, value) {
                            return Err(refuse(BatchProblem::ValueDoesNotFit {
                                property: *property,
                            }));
                        }
                        if matches!(value, CommandValue::Number(number) if !number.is_finite()) {
                            return Err(refuse(BatchProblem::NotFinite {
                                property: *property,
                            }));
                        }
                        if !value_accepted(*property, value) {
                            return Err(refuse(BatchProblem::ValueOutOfRange {
                                property: *property,
                            }));
                        }
                        if !is_file_property(kind, *property) {
                            return Err(refuse(BatchProblem::NotAFileProperty {
                                property: *property,
                            }));
                        }
                        if names_an_asset(kind, *property) {
                            return Err(refuse(BatchProblem::NamesAnAsset {
                                property: *property,
                            }));
                        }
                        if listed(READ_AT_LOAD, kind, *property) {
                            return Err(refuse(BatchProblem::ReadOnlyAtLoad {
                                property: *property,
                            }));
                        }
                        let id_slot = match value {
                            CommandValue::Id(reference) => {
                                let named = resolve(*reference, &new_by_id)?;
                                if named == target {
                                    return Err(refuse(BatchProblem::NamesItself {
                                        property: *property,
                                    }));
                                }
                                if matches!(target, Target::New(_))
                                    && matches!(named, Target::Existing(..))
                                    && registers_on_named(kind, *property)
                                {
                                    return Err(refuse(BatchProblem::RegistersOnExisting {
                                        property: *property,
                                    }));
                                }
                                slot_of(&named, &creates) as u32
                            }
                            _ => 0,
                        };
                        // Checked after the value so a value that does not fit, or names
                        // nothing, is reported as that first.
                        if matches!(target, Target::Existing(..))
                            && resolved_only_at_attach(kind, *property)
                        {
                            return Err(refuse(BatchProblem::ResolvedOnlyAtAttach {
                                kind,
                                property: *property,
                            }));
                        }
                        if matches!(target, Target::Existing(..))
                            && no_change_callback(kind, *property)
                        {
                            return Err(refuse(BatchProblem::NoChangeCallback {
                                kind,
                                property: *property,
                            }));
                        }
                        match target {
                            Target::New(index) => {
                                let object = creates[index].object.as_deref_mut().expect("made");
                                if !write_field(object, *property, value, id_slot) {
                                    return Err(refuse(BatchProblem::ValueNotRead {
                                        property: *property,
                                    }));
                                }
                            }
                            Target::Existing(handle, _) => {
                                if matches!(value, CommandValue::Bytes(_)) {
                                    return Err(refuse(BatchProblem::BytesOnExistingObject {
                                        property: *property,
                                    }));
                                }
                                sets.push(ExistingSet {
                                    object: handle,
                                    property: *property,
                                    value: value.clone(),
                                    id_slot,
                                });
                            }
                        }
                    }
                    Command::Drop { .. } | Command::Move { .. } => {}
                }
            }
            Ok(())
        })();
        // Moves are checked against the tree as the creates and drops leave
        // it, so after every create is known; those after a refused command
        // are not reached, as the other commands after it are not.
        let reached = result
            .as_ref()
            .err()
            .map_or(commands.len(), |error| error.command);
        if let Err(error) = result {
            note(error, &mut first_error);
        }
        let moves = match Self::check_moves(
            root,
            &commands[..reached],
            &live,
            &ids,
            &created_ids,
            &dropped,
            &creates,
            &new_by_id,
        ) {
            Ok(moves) => moves,
            Err(error) => {
                note(error, &mut first_error);
                Vec::new()
            }
        };
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(Plan {
            creates,
            sets,
            drops: kept_drops,
            dropped,
            moves,
        })
    }

    /// Check each `Move` in batch order against the tree as the batch will
    /// leave it (`TreeAfter`): the creates placed, the drops taken out and
    /// the earlier moves applied. A move that leaves its box where it is
    /// changes nothing and is left out of the plan. An object this batch
    /// creates is named only by a command after its `Create`.
    #[allow(clippy::too_many_arguments)]
    fn check_moves(
        root: &CoreHandle,
        commands: &[Command],
        live: &dyn Fn(ObjectRef) -> Option<(CoreHandle, usize)>,
        ids: &HashMap<u32, (CoreHandle, usize)>,
        created_ids: &HashSet<u32>,
        dropped: &HashSet<CoreHandle>,
        creates: &[NewObject],
        new_by_id: &HashMap<u32, usize>,
    ) -> Result<Vec<PlannedMove>, BatchError> {
        let first_move = commands
            .iter()
            .position(|command| matches!(command, Command::Move { .. }));
        let Some(first_move) = first_move else {
            return Ok(Vec::new());
        };
        if root
            .artboard_dirty_handle()
            .is_some_and(|row| row.has_bound_state_machine())
        {
            return Err(BatchError {
                command: first_move,
                problem: BatchProblem::MoveWhileStateMachineBound,
            });
        }
        let mut tree = TreeAfter::new(creates, dropped);
        let mut named: HashSet<CoreHandle> = HashSet::new();
        let mut moves = Vec::new();
        for (position, command) in commands.iter().enumerate() {
            let Command::Move { id, parent, after } = command else {
                continue;
            };
            let refuse = |problem| BatchError {
                command: position,
                problem,
            };
            let resolve = |reference: ObjectRef| -> Result<Target, BatchError> {
                if let ObjectRef::Id(id) = reference
                    && let Some(&index) = new_by_id.get(&id)
                {
                    return if creates[index].command < position {
                        Ok(Target::New(index))
                    } else {
                        Err(refuse(BatchProblem::NoSuchObject(reference)))
                    };
                }
                let Some((handle, slot)) = live(reference) else {
                    return Err(refuse(BatchProblem::NoSuchObject(reference)));
                };
                if dropped.contains(&handle) {
                    return Err(refuse(BatchProblem::BeingDropped(reference)));
                }
                Ok(Target::Existing(handle, slot))
            };
            let created_here =
                matches!(id, ObjectRef::Id(n) if created_ids.contains(n) && !ids.contains_key(n));
            if created_here {
                return Err(refuse(BatchProblem::MoveNewObject(*id)));
            }
            let Target::Existing(element, _) = resolve(*id)? else {
                return Err(refuse(BatchProblem::MoveNewObject(*id)));
            };
            if &element == root {
                return Err(refuse(BatchProblem::MoveRoot));
            }
            if !element.is_type_of(LayoutComponentBase::TYPE_KEY) {
                return Err(refuse(BatchProblem::MoveNotLayoutBox(*id)));
            }
            // Before the parent's kind: a box right under a shape is
            // refused with what to do instead.
            let under_shape = || BatchProblem::ShapeAboveBox {
                element: *id,
                instead: INSTEAD_OF_A_BOX_UNDER_A_SHAPE,
            };
            if Self::shape_above(&element) {
                return Err(refuse(under_shape()));
            }
            if !component_parent(&element)
                .is_some_and(|parent| parent.is_type_of(LayoutComponentBase::TYPE_KEY))
            {
                return Err(refuse(BatchProblem::MoveFromNonLayoutBox(*id)));
            }
            if !named.insert(element.clone()) {
                return Err(refuse(BatchProblem::MoveTwice(*id)));
            }
            if let Some(host_kind) = Self::host_within(&element) {
                return Err(refuse(BatchProblem::MoveHoldsHost {
                    element: *id,
                    host_kind,
                }));
            }
            let parent_target = resolve(*parent)?;
            let parent_is_box = match &parent_target {
                Target::Existing(handle, _) => handle.is_type_of(LayoutComponentBase::TYPE_KEY),
                Target::New(index) => is_layout_kind(creates[*index].kind),
            };
            if !parent_is_box {
                return Err(refuse(BatchProblem::ParentNotLayoutBox(*parent)));
            }
            // A new box sits under the boxes the batch creates above it, and
            // they under a box that was live before it: that box answers
            // for all of them.
            let mut above = parent_target.clone();
            let live_box = loop {
                match above {
                    Target::Existing(handle, _) => break handle,
                    Target::New(index) => above = creates[index].parent.clone(),
                }
            };
            if Self::shape_above(&live_box) {
                return Err(refuse(under_shape()));
            }
            if !layout_reaches(&live_box) {
                return Err(refuse(BatchProblem::MoveOutsideLayout {
                    element: *id,
                    instead: INSTEAD_OF_A_MOVE_OUTSIDE_LAYOUT,
                }));
            }
            let element_place = Place::Old(element.clone());
            let parent_place = Place::of(&parent_target);
            if tree.is_within(&parent_place, &element_place) {
                return Err(refuse(BatchProblem::MoveUnderItself(*parent)));
            }
            let after_target = (*after).map(&resolve).transpose()?;
            let after_place = after_target.as_ref().map(Place::of);
            if let (Some(after), Some(after_place)) = (after, &after_place)
                && (after_place == &element_place
                    || !tree.children(&parent_place).contains(after_place))
            {
                return Err(refuse(BatchProblem::AfterNotChild {
                    after: *after,
                    parent: *parent,
                }));
            }
            let new_parent = tree.parent(&element_place) != Some(parent_place.clone());
            if tree.apply_move(&element_place, &parent_place, after_place.as_ref()) {
                moves.push(PlannedMove {
                    id: *id,
                    element,
                    parent: parent_target,
                    after: after_target,
                    new_parent,
                });
            }
        }
        Ok(moves)
    }

    /// Whether a shape sits above `object` (`ShapeAboveBox`).
    fn shape_above(object: &CoreHandle) -> bool {
        let mut current = component_parent(object);
        while let Some(node) = current {
            if node.is_type_of(ShapeBase::TYPE_KEY) {
                return true;
            }
            current = component_parent(&node);
        }
        false
    }

    /// The kind of the first nested artboard, component list or keyed row
    /// host at or under `element`, if any.
    fn host_within(element: &CoreHandle) -> Option<u16> {
        let mut stack = vec![element.clone()];
        while let Some(node) = stack.pop() {
            if node.is_type_of(NestedArtboard::TYPE_KEY)
                || node.is_type_of(ArtboardComponentList::TYPE_KEY)
                || node.is_type_of(crate::keyed_row_artboard::KeyedRowArtboard::TYPE_KEY)
            {
                return node.core_type();
            }
            stack.extend(children_of(&node));
        }
        None
    }

    /// A drop must not cut a reference an object resolved when attached
    /// (`DropCutsReference`): a survivor whose table-id property names a
    /// dropped object, unless its kind reads that id at each use, or a
    /// dropped object that registered itself on a survivor it names. The
    /// error is for the drop that takes the dropped side.
    fn check_cut_references(
        objects: &[Option<CoreHandle>],
        loaded_len: usize,
        ids: &HashMap<u32, (CoreHandle, usize)>,
        dropped: &HashSet<CoreHandle>,
        drops: &[(usize, CoreHandle)],
    ) -> Option<BatchError> {
        if dropped.is_empty() {
            return None;
        }
        let name = |slot: usize| {
            if slot < loaded_len {
                return ObjectRef::Loaded(slot as u32);
            }
            ids.iter()
                .find(|(_, (_, at))| *at == slot)
                .map_or(ObjectRef::Loaded(slot as u32), |(id, _)| ObjectRef::Id(*id))
        };
        let position_of = |object: &CoreHandle| {
            drops
                .iter()
                .find(|(_, element)| is_within(object, element))
                .map_or(0, |(position, _)| *position)
        };
        let mut keys_by_kind: HashMap<u16, Vec<u16>> = HashMap::new();
        let mut first: Option<BatchError> = None;
        for (slot, holder) in objects.iter().enumerate() {
            let Some(holder) = holder.as_ref().filter(|holder| holder.is_alive()) else {
                continue;
            };
            let Some(kind) = holder.core_type() else {
                continue;
            };
            let holder_dropped = dropped.contains(holder);
            let keys = keys_by_kind
                .entry(kind)
                .or_insert_with(|| table_id_keys(kind));
            for &key in keys.iter() {
                let Some(value) = CoreRegistry::get_uint_handle(holder, key.into()) else {
                    continue;
                };
                let Some(Some(named)) = objects.get(value as usize) else {
                    continue;
                };
                let named_dropped = dropped.contains(named);
                let cut = if holder_dropped {
                    !named_dropped && registers_on_named(kind, key)
                } else {
                    named_dropped && id_read_again(kind, key) != Some(IdRead::AtEachUse)
                };
                if !cut {
                    continue;
                }
                let (survivor, survivor_slot, dropped, dropped_slot) = if holder_dropped {
                    (named, value as usize, holder, slot)
                } else {
                    (holder, slot, named, value as usize)
                };
                let error = BatchError {
                    command: position_of(dropped),
                    problem: BatchProblem::DropCutsReference {
                        survivor: name(survivor_slot),
                        survivor_kind: survivor.core_type().unwrap_or_default(),
                        property: key,
                        dropped: name(dropped_slot),
                    },
                };
                if first
                    .as_ref()
                    .is_none_or(|first| error.command < first.command)
                {
                    first = Some(error);
                }
            }
        }
        first
    }

    /// Every live table object inside one of `elements`, the elements too.
    fn objects_within(
        objects: &[Option<CoreHandle>],
        elements: &[CoreHandle],
    ) -> HashSet<CoreHandle> {
        if elements.is_empty() {
            return HashSet::new();
        }
        let mut inside: HashMap<CoreHandle, bool> = elements
            .iter()
            .map(|element| (element.clone(), true))
            .collect();
        for object in objects.iter().flatten() {
            let mut chain = Vec::new();
            let mut current = Some(object.clone());
            let answer = loop {
                let Some(node) = current else {
                    break false;
                };
                if let Some(&known) = inside.get(&node) {
                    break known;
                }
                current = component_parent(&node);
                chain.push(node);
            };
            for node in chain {
                inside.insert(node, answer);
            }
        }
        inside
            .into_iter()
            .filter_map(|(object, inside)| inside.then_some(object))
            .collect()
    }

    /// What import reads from a file's header, for the current version.
    fn read_current_format_version(object: &mut dyn CoreObject) {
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
        for created in &mut plan.creates {
            let object = created.object.take().expect("made at check");
            let handle = arena.insert_boxed(object);
            let slot = created.slot;
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if artboard.objects.len() <= slot {
                    artboard.objects.resize(slot + 1, None);
                }
                debug_assert!(artboard.objects[slot].is_none(), "a planned slot is empty");
                artboard.objects[slot] = Some(handle.clone());
            });
            created.handle = Some(handle);
        }
        let handles: Vec<(usize, u16, CoreHandle)> = plan
            .creates
            .iter()
            .map(|created| {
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
            let tops = Self::created_tops(plan);
            Self::remove_objects(root, &made, &tops);
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.objects.truncate(table_len);
            });
            Self::forget_dead_clips_and_masks(root);
            Self::restore_path_flags(&flags_before);
            return Err(error);
        }

        // Commit the ids and slots.
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            let tree = artboard.command_tree.get_or_insert_with(|| {
                Box::new(CommandTree {
                    loaded_len: table_len,
                    ..CommandTree::default()
                })
            });
            for created in &plan.creates {
                tree.given.insert(created.id);
                tree.ids.insert(
                    created.id,
                    (created.handle.clone().expect("inserted"), created.slot),
                );
            }
        });

        // Seat each element made under an object that existed before.
        let new_handles: HashSet<CoreHandle> = handles
            .iter()
            .map(|(_, _, handle)| handle.clone())
            .collect();
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            if artboard.object_order.is_none() {
                artboard.object_order = Some(
                    artboard
                        .objects
                        .iter()
                        .flatten()
                        .filter(|object| !new_handles.contains(object))
                        .cloned()
                        .collect(),
                );
            }
        });
        let mut resync: Vec<CoreHandle> = Vec::new();
        for (element, parent, after) in Self::created_tops(plan) {
            Self::place_element(&parent, &element, after.as_ref());
            let block: Vec<CoreHandle> = handles
                .iter()
                .map(|(_, _, handle)| handle.clone())
                .filter(|handle| is_within(handle, &element))
                .collect();
            Self::seat_block(root, &parent, &element, after.as_ref(), &block);
            if !resync.contains(&parent) {
                resync.push(parent);
            }
        }
        for parent in resync {
            Self::resync_layout_parent(&parent);
        }
        Ok(())
    }

    /// Path flags a new object may set on objects that existed before the
    /// batch, read before attaching: a clipping shape sets them on the
    /// shapes under its source, a follow path constraint or modifier on its
    /// target shape and its paths. Those are objects the new objects name by
    /// a table-id property, and their subtrees.
    fn path_flags_named_by(root: &CoreHandle, made: &HashSet<CoreHandle>) -> Vec<PathFlagsBefore> {
        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .expect("a live artboard");
        let mut named: Vec<CoreHandle> = Vec::new();
        for object in made {
            let Some(kind) = object.core_type() else {
                continue;
            };
            for key in table_id_keys(kind) {
                let Some(value) = CoreRegistry::get_uint_handle(object, key.into()) else {
                    continue;
                };
                if let Some(Some(existing)) = objects.get(value as usize)
                    && !made.contains(existing)
                    && !named.contains(existing)
                {
                    named.push(existing.clone());
                }
            }
        }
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
    fn created_tops(plan: &Plan) -> Vec<(CoreHandle, CoreHandle, Option<CoreHandle>)> {
        plan.creates
            .iter()
            .filter_map(|created| {
                let Target::Existing(parent, _) = &created.parent else {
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
        for (command, kind, object) in created {
            if !object
                .with_mut(|object| object.validate(&mut context))
                .unwrap_or(false)
            {
                return Err(failed(*command, *kind, StatusCode::InvalidObject));
            }
        }
        for (command, kind, object) in created {
            let status = object
                .with_mut(|object| object.on_added_dirty(&mut context))
                .unwrap_or(StatusCode::MissingObject);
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

    /// `element` was appended to its parent's children (by attach, or by a
    /// move); move it to where `after` asks. With no `after` it goes first,
    /// after the parent's own style, which a box holds as its first child.
    fn place_element(parent: &CoreHandle, element: &CoreHandle, after: Option<&CoreHandle>) {
        let children = children_of(parent);
        let index = match after {
            Some(after) => children
                .iter()
                .rposition(|child| child == after)
                .map_or(children.len(), |at| at + 1),
            None => usize::from(children.first().is_some_and(|first| {
                first != element && first.is_type_of(LayoutComponentStyleBase::TYPE_KEY)
            })),
        };
        parent.with_mut(|object| {
            if let Some(container) = object.as_container_component_mut() {
                container.place_child(element, index);
            }
        });
    }

    /// Seat an element's objects (`block`, out of the list) in the order
    /// list as one block: right after `after` and the objects of its
    /// subtree that follow it without a break, or right after the parent
    /// when the element is first; but never past an object listed after the
    /// parent that follows the element in the tree. A file may write some of
    /// a subtree later (the CSS builders write every box's style and paints
    /// at the end), and those stay where they are: the element goes before
    /// what comes after `after`'s own run, as in the file, and before the
    /// parent's later children when `after` is one written at the end, so
    /// that boxes and shapes stay listed in tree order, as a file lists
    /// them.
    fn seat_block(
        root: &CoreHandle,
        parent: &CoreHandle,
        element: &CoreHandle,
        after: Option<&CoreHandle>,
        block: &[CoreHandle],
    ) {
        // Walking up to a parent reads the artboard, so find the place
        // before borrowing it to write.
        let order = root
            .with_downcast::<Artboard, _>(|artboard| artboard.object_order.clone())
            .flatten()
            .expect("seeded");
        let tree = Self::tree_positions(root);
        let following = order
            .iter()
            .position(|object| object == parent)
            .zip(tree.get(element))
            .and_then(|(parent_at, element_at)| {
                order
                    .iter()
                    .enumerate()
                    .skip(parent_at + 1)
                    .find(|(_, object)| tree.get(*object).is_some_and(|at| at > element_at))
                    .map(|(at, _)| at)
            });
        let at = match after {
            Some(after) => order
                .iter()
                .position(|object| object == after)
                .map(|start| {
                    start
                        + order[start..]
                            .iter()
                            .take_while(|object| is_within(object, after))
                            .count()
                }),
            None => order
                .iter()
                .position(|object| object == parent)
                .map(|at| at + 1),
        }
        .unwrap_or(order.len());
        let at = following.map_or(at, |following| at.min(following));
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            let order = artboard.object_order.as_mut().expect("seeded");
            order.splice(at..at, block.iter().cloned());
        });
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
    /// `element` restyles, which takes its layout context and inherited
    /// animation from the new parent on the next update; and a scroll
    /// constraint on `element` restyles its new viewport. Answers the
    /// shapes whose sliced node changed.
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
        LayoutComponent::mark_layout_style_dirty_occurrence(element);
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

    /// The box laying out `parent`'s children solves its children again on
    /// the next layout: sync its layout children and mark its topology
    /// dirty. Create, Drop and Move all resync through here.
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

    /// Apply each move in batch order: the parent-changed step, then the
    /// box's objects leave their places in the order list and are seated
    /// again as one block, as a created element is. Every check ran before
    /// the batch changed anything, so nothing here can fail. Answers the
    /// shapes whose sliced node changed.
    fn apply_moves(root: &CoreHandle, plan: &Plan) -> Vec<CoreHandle> {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            if artboard.object_order.is_none() {
                artboard.seed_object_order();
            }
        });
        let mut deformed = Vec::new();
        for planned in &plan.moves {
            let parent = Self::handle_of(&planned.parent, plan);
            let slot = match &planned.parent {
                Target::Existing(_, slot) => *slot,
                Target::New(index) => plan.creates[*index].slot,
            };
            let after = planned
                .after
                .as_ref()
                .map(|after| Self::handle_of(after, plan));
            deformed.extend(Self::parent_changed(
                root,
                &planned.element,
                &parent,
                slot,
                after.as_ref(),
            ));
            // Walking up to a parent reads the artboard, so find the block
            // before borrowing it to write.
            let order = root
                .with_downcast::<Artboard, _>(|artboard| artboard.object_order.clone())
                .flatten()
                .expect("seeded");
            let block: Vec<CoreHandle> = order
                .iter()
                .filter(|object| is_within(object, &planned.element))
                .cloned()
                .collect();
            let leaving: HashSet<&CoreHandle> = block.iter().collect();
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                let order = artboard.object_order.as_mut().expect("seeded");
                order.retain(|object| !leaving.contains(object));
            });
            Self::seat_block(root, &parent, &planned.element, after.as_ref(), &block);
        }
        deformed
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
    fn reconcile_focus_and_semantics(root: &CoreHandle, plan: &Plan) {
        let moved: Vec<&CoreHandle> = plan.moves.iter().map(|planned| &planned.element).collect();
        let created: HashSet<CoreHandle> = plan
            .creates
            .iter()
            .filter_map(|created| created.handle.clone())
            .collect();
        let tree_order = Self::tree_positions(root);
        let records: Vec<CoreHandle> = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .filter(|object| {
                (object.is_type_of(FocusData::TYPE_KEY)
                    || object.is_type_of(SemanticDataBase::TYPE_KEY))
                    && (created.contains(object)
                        || moved.iter().any(|element| is_within(object, element)))
            })
            .collect();
        let records = Self::in_final_order(records, &tree_order);
        Self::reconcile_semantics(root, &records, &created);
        Self::reconcile_focus(root, &records, &created, &tree_order);
    }

    /// The one order the focus and semantic steps take records in: by the
    /// place of each record's container in the final tree, then by the
    /// record's own place. A container comes before every container under
    /// it, so a record comes after the records of every container above it;
    /// the place of a record alone would not do this, since a container's
    /// records can be written after the boxes it holds.
    fn in_final_order(
        mut records: Vec<CoreHandle>,
        tree_order: &HashMap<CoreHandle, usize>,
    ) -> Vec<CoreHandle> {
        let place = |object: &CoreHandle| tree_order.get(object).copied().unwrap_or(usize::MAX);
        records.sort_by_key(|record| {
            (
                component_parent(record).map_or(usize::MAX, |container| place(&container)),
                place(record),
            )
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
        tree_order: &HashMap<CoreHandle, usize>,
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
        // Every node here goes out first: a moved one can keep its parent and
        // still change its place among that parent's nodes, and a sibling
        // left where it was would misplace the nodes that go in beside it.
        for record in &scopes {
            if let Some(node) = record
                .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                .flatten()
            {
                manager.with_focus_manager_mut(|manager| manager.detach_child(&node));
            }
        }
        let mut owners = Self::focus_node_owners(root);
        // In final order, the scope above a record's container has taken its
        // place, or made its node when the batch created it.
        for record in &scopes {
            let Some(container) = component_parent(record) else {
                continue;
            };
            // A new scope makes its node now, when the scope above it has
            // taken its place; a loaded one goes back with the node it had.
            let node = if created.contains(record) {
                record.with_downcast_mut::<FocusData, _>(FocusData::focus_node)
            } else {
                record
                    .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                    .flatten()
            };
            let Some(node) = node else {
                continue;
            };
            owners.insert(Rc::as_ptr(&node), record.clone());
            let target = match component_parent(&container).filter(|_| &container != root) {
                Some(above) => Self::focus_scope_above(root, &above),
                None => top.clone(),
            };
            let at = tree_order.get(record).copied().unwrap_or(usize::MAX);
            let siblings: Vec<FocusNodeRef> = match &target {
                Some(target) => target.borrow().children().to_vec(),
                None => manager.with_focus_manager(|manager| manager.root_nodes().to_vec()),
            };
            let index = siblings
                .iter()
                .position(|sibling| {
                    owners
                        .get(&Rc::as_ptr(sibling))
                        .and_then(|owner| tree_order.get(owner))
                        .is_some_and(|sibling_at| *sibling_at > at)
                })
                .unwrap_or(siblings.len());
            manager.with_focus_manager_mut(|manager| manager.add_child(target, node, Some(index)));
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
                                .collect::<HashMap<usize, u32>>()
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
                let name = if *slot < loaded_len {
                    ObjectRef::Loaded(*slot as u32)
                } else {
                    ObjectRef::Id(*names.get(slot)?)
                };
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
                (freed, artboard.core_arena.clone())
            })
            .expect("a live artboard");
        // An image or a text style is listed on the file asset it shows; it
        // leaves that list as it leaves the instance.
        for object in gone {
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

    fn set_existing(set: &ExistingSet) {
        let key = i32::from(set.property);
        let object = &set.object;
        let applied = match &set.value {
            CommandValue::Number(value) => CoreRegistry::set_double_handle(object, key, *value),
            // A signed property takes its value by the int setter, decoded
            // as its decoder decodes the file's.
            CommandValue::Unsigned(value) if Self::is_signed(object, set.property) => {
                CoreRegistry::set_int_handle(object, key, CoreIntType::zigzag_decode(*value))
            }
            CommandValue::Unsigned(value) => CoreRegistry::set_uint_handle(object, key, *value),
            CommandValue::Id(_) => CoreRegistry::set_uint_handle(object, key, set.id_slot),
            CommandValue::Bool(value) => CoreRegistry::set_bool_handle(object, key, *value),
            CommandValue::Color(value) => {
                CoreRegistry::set_color_handle(object, key, *value as i32)
            }
            CommandValue::Text(value) => {
                CoreRegistry::set_string_handle(object, key, value.clone())
            }
            CommandValue::Bytes(_) => false,
        };
        debug_assert!(applied, "a checked set has a setter");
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
    /// Our layer (UNIV-7604): apply one batch of commands to this instance;
    /// see `Artboard::apply_commands`.
    pub fn apply_commands(&self, commands: &[Command]) -> Result<BatchApplied, BatchError> {
        Artboard::apply_commands(&self.core_handle(), commands)
    }

    /// The object a command id names, while it is live.
    pub fn command_object(&self, id: u32) -> Option<CoreHandle> {
        self.with_artboard(|artboard| artboard.command_object(id))
    }

    /// The tree revision of this instance; see `Artboard::tree_revision`.
    pub fn tree_revision(&self) -> u64 {
        self.with_artboard(|artboard| artboard.tree_revision())
    }
}
