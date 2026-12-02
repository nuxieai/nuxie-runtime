//! Our layer (UNIV-7604): build and edit a live artboard instance's tree by
//! command. A batch of `Create`, `Set` and `Drop` commands is checked whole,
//! then applied whole or not at all, then followed by one
//! `Artboard::rebuild_derived_lists`. The rules, and why they are as they
//! are, are in docs/PORTING.md ("Building an instance's tree by command").
//!
//! It is a child module of `artboard` so it reads the artboard's private
//! lists without widening them. Loading a file calls nothing here, and an
//! instance no batch touched never reads what this module keeps.
use super::*;
use crate::mechanical_port::source::{
    component::ComponentOccurrenceHandle,
    constraints::scrolling::{
        scroll_bar_constraint::ScrollBarConstraint, scroll_constraint::ScrollConstraint,
    },
    core::CoreObject,
    generated::{
        component_base::ComponentBase,
        constraints::scrolling::{
            scroll_bar_constraint_base::ScrollBarConstraintBase,
            scroll_constraint_base::ScrollConstraintBase,
        },
        layout::layout_component_style_base::LayoutComponentStyleBase,
        semantic::semantic_data_base::SemanticDataBase,
        shapes::shape_base::ShapeBase,
    },
    layer_mask::LayerMask,
    shapes::{
        clipping_shape::ClippingShape,
        image::Image,
        paint::{effects_container::EffectsContainer, fill::Fill},
        path_flags::PathFlags,
    },
};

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
    /// Bytes reach only an object created in the same batch.
    BytesOnExistingObject {
        property: u16,
    },
    /// A `Set` on an object that existed before the batch, of a property
    /// that names an object by table index and that its kind resolves only
    /// when the object is attached (every table-id property but those in
    /// `IDS_READ_AGAIN`). The stored id would change while the object kept
    /// the handle it resolved. Rebinding is not built.
    ResolvedOnlyAtAttach {
        kind: u16,
        property: u16,
    },
    /// The object's decoder did not take the value.
    ValueNotRead {
        property: u16,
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
    /// Attaching an object this batch created failed: `validate` (answered
    /// as `InvalidObject`), `on_added_dirty` or `on_added_clean` answered
    /// `status`. Everything the batch created was removed again.
    Lifecycle {
        kind: u16,
        status: StatusCode,
    },
}

impl std::fmt::Display for BatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "command {}: {:?}", self.command, self.problem)
    }
}

impl std::error::Error for BatchError {}

/// What a batch did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchApplied {
    /// Objects created.
    pub created: usize,
    /// Objects dropped, each element with everything under it.
    pub dropped: usize,
    /// Whether the derived lists were rebuilt (anything created or dropped).
    pub rebuilt: bool,
}

/// What commands applied to one instance keep.
#[derive(Debug, Default)]
pub(super) struct CommandTree {
    /// Each live object created by command: its handle and table slot.
    ids: HashMap<u32, (CoreHandle, usize)>,
    /// Every id ever given, live or dropped.
    given: HashSet<u32>,
    /// The table's length when the first batch came. Slots below it belong
    /// to the loaded file and are never given to a created object, even
    /// when empty: loaded animations and scene records name objects by
    /// table index.
    loaded_len: usize,
    /// Slots at or past `loaded_len` that a drop emptied, given again from
    /// the next batch on, last emptied first.
    free_slots: Vec<usize>,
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

/// Whether a `Set` of `property` on an existing object of `kind` is
/// refused: a table-id property its kind resolves only when attached.
pub(super) fn resolved_only_at_attach(kind: u16, property: u16) -> bool {
    is_table_id(kind, property) && id_read_again(kind, property).is_none()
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

struct Plan {
    creates: Vec<NewObject>,
    sets: Vec<ExistingSet>,
    /// Each dropped element in batch order.
    drops: Vec<CoreHandle>,
    /// Every object inside a dropped element, the elements included.
    dropped: HashSet<CoreHandle>,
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
    /// instance. The batch is checked whole first; a refused batch changes
    /// nothing. Creates are applied before drops, and if attaching a created
    /// object fails, everything the batch created is removed again and the
    /// error is returned. After creates and drops the derived lists are
    /// rebuilt once; then `Set`s on objects that existed before the batch go
    /// through the setters, with their change callbacks.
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
        let created = plan.creates.len();
        let dropped = plan.dropped.len();
        if created > 0 {
            Self::apply_creates(root, &mut plan)?;
        }
        if !plan.drops.is_empty() {
            Self::apply_drops(root, &plan);
        }
        let rebuilt = created > 0 || !plan.drops.is_empty();
        if rebuilt {
            let status = Self::rebuild_derived_lists(root);
            debug_assert_eq!(status, StatusCode::Ok, "a checked instance rebuilds");
        }
        for set in &plan.sets {
            Self::set_existing(set);
        }
        if created > 0 {
            Self::add_created_focus_and_semantics(root, &plan);
        }
        Ok(BatchApplied {
            created,
            dropped,
            rebuilt,
        })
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
        let (objects, loaded_len, ids, given, mut free_slots) = root
            .with_downcast::<Artboard, _>(|artboard| {
                let tree = artboard.command_tree.as_deref();
                (
                    artboard.objects.clone(),
                    tree.map_or(artboard.objects.len(), |tree| tree.loaded_len),
                    tree.map(|tree| tree.ids.clone()).unwrap_or_default(),
                    tree.map(|tree| tree.given.clone()).unwrap_or_default(),
                    tree.map(|tree| tree.free_slots.clone()).unwrap_or_default(),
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
            } else if drops.iter().any(|(_, _, other)| other == &handle) {
                note(refuse(BatchProblem::DropTwice(*element)), &mut first_error);
            } else {
                drops.push((position, *element, handle));
            }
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
                        let slot = free_slots.pop().unwrap_or_else(|| {
                            next_slot += 1;
                            next_slot - 1
                        });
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
                        let id_slot = match value {
                            CommandValue::Id(reference) => {
                                let named = resolve(*reference, &new_by_id)?;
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
                    Command::Drop { .. } => {}
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            note(error, &mut first_error);
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(Plan {
            creates,
            sets,
            drops: kept_drops,
            dropped,
        })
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
                tree.free_slots.retain(|slot| *slot != created.slot);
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
            Self::place_created_element(&parent, &element, after.as_ref());
            let block: Vec<CoreHandle> = handles
                .iter()
                .map(|(_, _, handle)| handle.clone())
                .filter(|handle| is_within(handle, &element))
                .collect();
            Self::seat_block(root, &parent, after.as_ref(), &block);
            for constraint in children_of(&parent)
                .into_iter()
                .filter(|child| child.is_type_of(ScrollConstraintBase::TYPE_KEY))
            {
                constraint.with_downcast_mut::<ScrollConstraint, _>(|constraint| {
                    constraint.add_content_child(&element)
                });
            }
            // A box passes its collapse to its children when it changes; a
            // child that comes later takes it now.
            let parent_collapsed = parent
                .with(|object| match object.as_layout_component() {
                    Some(layout) => layout.is_collapsed(),
                    None => object
                        .as_component()
                        .is_some_and(|component| component.is_collapsed()),
                })
                .unwrap_or(false);
            if parent_collapsed {
                ComponentOccurrenceHandle::Authored(element.clone()).collapse(true);
            }
            if !resync.contains(&parent) {
                resync.push(parent);
            }
        }
        for parent in resync {
            Self::resync_layout_parent(&parent);
        }
        Self::place_new_dependents(root, &new_handles);
        Self::add_mask_dependents(root, &new_handles);
        Self::add_clip_dependents(root, &new_handles);
        Ok(())
    }

    /// A clipping shape depends on the path composer of every shape under
    /// its source, and on each of their fills that has effects, wired once
    /// by its `build_dependencies`. A shape created under the source later
    /// gets those edges, as it would have had in a file, each placed among
    /// the dependents it joins by the order list. (The rebuild collects the
    /// new shape into the clip.)
    fn add_clip_dependents(root: &CoreHandle, new_handles: &HashSet<CoreHandle>) {
        let (objects, rank) = root
            .with_downcast::<Artboard, _>(|artboard| {
                let rank: HashMap<CoreHandle, usize> = artboard
                    .ordered_objects()
                    .into_iter()
                    .enumerate()
                    .map(|(at, object)| (object, at))
                    .collect();
                (artboard.objects.clone(), rank)
            })
            .expect("a live artboard");
        let clips: Vec<(CoreHandle, CoreHandle)> = objects
            .iter()
            .flatten()
            .filter(|object| !new_handles.contains(*object))
            .filter_map(|object| {
                let source = object
                    .with_downcast::<ClippingShape, _>(ClippingShape::source)
                    .flatten()?;
                Some((object.clone(), source))
            })
            .collect();
        if clips.is_empty() {
            return;
        }
        let rank_of = |dependent: &ComponentOccurrenceHandle| {
            dependent
                .authored()
                .and_then(|handle| rank.get(handle).copied())
        };
        let mut shapes: Vec<&CoreHandle> = new_handles
            .iter()
            .filter(|handle| handle.is_type_of(ShapeBase::TYPE_KEY))
            .collect();
        shapes.sort_by_key(|handle| rank.get(*handle).copied());
        for (clip, source) in clips {
            let placed =
                |dependent: &ComponentOccurrenceHandle| dependent.authored() == Some(&clip);
            for shape in shapes.iter().filter(|shape| is_within(shape, &source)) {
                let Some((composer, paints)) = shape
                    .with_mut(|object| {
                        let shape = object.as_shape_mut()?;
                        Some((
                            shape.path_composer_mut().clone(),
                            shape.paint_container.shape_paints().to_vec(),
                        ))
                    })
                    .flatten()
                else {
                    continue;
                };
                composer.add_dependent(clip.clone());
                composer.with_mut(|composer| {
                    composer.component.place_dependents(&placed, &rank_of);
                });
                // As the clip's build_dependencies: cached fill effects
                // finish updating before the clip reads them.
                for paint in paints {
                    paint.with_downcast_mut::<Fill, _>(|fill| {
                        if fill.base.base.has_effects() {
                            fill.base.add_dependent(clip.clone());
                            fill.base.place_dependents(&placed, &rank_of);
                        }
                    });
                }
            }
        }
    }

    /// A layer mask depends on every object in its parent's subtree and its
    /// source's subtree, wired once by its `build_dependencies`. An object
    /// created inside one of those subtrees later gets the mask as a
    /// dependent, as it would have had in a file.
    fn add_mask_dependents(root: &CoreHandle, new_handles: &HashSet<CoreHandle>) {
        let masks: Vec<(CoreHandle, [Option<CoreHandle>; 2])> = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .expect("a live artboard")
            .into_iter()
            .flatten()
            .filter(|object| !new_handles.contains(object))
            .filter_map(|object| {
                let roots = object
                    .with_downcast::<LayerMask, _>(LayerMask::dependency_roots)
                    .flatten()?;
                Some((object, roots))
            })
            .collect();
        for (mask, roots) in masks {
            for object in new_handles {
                if object.is_type_of(LayerMask::TYPE_KEY)
                    || !roots.iter().flatten().any(|root| is_within(object, root))
                {
                    continue;
                }
                object.with_mut(|object| {
                    if let Some(component) = object.as_component_mut() {
                        component.add_dependent(mask.clone());
                    }
                });
            }
        }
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

    /// An object that existed before the batch got its new dependents
    /// last. A file adds dependents in table order, and the dependency sort
    /// walks them in that order, so move each new one to its place by the
    /// order list.
    fn place_new_dependents(root: &CoreHandle, new_handles: &HashSet<CoreHandle>) {
        let (objects, rank) = root
            .with_downcast::<Artboard, _>(|artboard| {
                let rank: HashMap<CoreHandle, usize> = artboard
                    .ordered_objects()
                    .into_iter()
                    .enumerate()
                    .map(|(at, object)| (object, at))
                    .collect();
                (artboard.objects.clone(), rank)
            })
            .expect("a live artboard");
        let placed = |dependent: &ComponentOccurrenceHandle| {
            dependent
                .authored()
                .is_some_and(|handle| new_handles.contains(handle))
        };
        let rank_of = |dependent: &ComponentOccurrenceHandle| {
            dependent
                .authored()
                .and_then(|handle| rank.get(handle).copied())
        };
        for object in objects.iter().flatten() {
            if new_handles.contains(object) {
                continue;
            }
            object.with_mut(|object| {
                if let Some(component) = object.as_component_mut() {
                    component.place_dependents(placed, rank_of);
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
    /// cache, every `on_added_clean` with its special cases, then every
    /// `build_dependencies`. Any status other than `Ok` fails the batch.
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
        for (_, _, object) in created {
            object.with_mut(|object| object.component_build_dependencies());
        }
        Ok(())
    }

    /// Lifecycle appended `element` to its parent's children; move it to
    /// where `after` asks. With no `after` it goes first, after the
    /// parent's own style, which a box holds as its first child.
    fn place_created_element(
        parent: &CoreHandle,
        element: &CoreHandle,
        after: Option<&CoreHandle>,
    ) {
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

    /// Seat a new element's objects in the order list as one block: right
    /// after `after` and the objects of its subtree that follow it without a
    /// break, or right after the parent when the element is first. A file
    /// may write some of a subtree later (the CSS builders write every box's
    /// style at the end), and those stay where they are: the new element
    /// goes before what comes after `after`'s own run, as in the file.
    fn seat_block(
        root: &CoreHandle,
        parent: &CoreHandle,
        after: Option<&CoreHandle>,
        block: &[CoreHandle],
    ) {
        // Walking up to a parent reads the artboard, so find the place
        // before borrowing it to write.
        let order = root
            .with_downcast::<Artboard, _>(|artboard| artboard.object_order.clone())
            .flatten()
            .expect("seeded");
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
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            let order = artboard.object_order.as_mut().expect("seeded");
            order.splice(at..at, block.iter().cloned());
        });
    }

    /// A box whose children changed solves its children again on the next
    /// layout: sync its layout children and mark its topology dirty.
    fn resync_layout_parent(parent: &CoreHandle) {
        let is_box = parent
            .with(|object| object.as_layout_component().is_some())
            .unwrap_or(false);
        if is_box {
            LayoutComponent::sync_layout_children_occurrence(parent);
            LayoutComponent::mark_layout_tree_topology_dirty_occurrence(parent);
        }
    }

    // ---- Drop ----

    fn apply_drops(root: &CoreHandle, plan: &Plan) {
        let tops: Vec<(CoreHandle, CoreHandle, Option<CoreHandle>)> = plan
            .drops
            .iter()
            .filter_map(|element| Some((element.clone(), component_parent(element)?, None)))
            .collect();
        Self::forget_focus_and_semantics(root, &plan.dropped);
        Self::forget_data_binds(root, &plan.dropped);
        let freed = Self::remove_objects(root, &plan.dropped, &tops);
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            let objects_len = artboard.objects.len();
            let tree = artboard.command_tree.get_or_insert_with(|| {
                Box::new(CommandTree {
                    loaded_len: objects_len,
                    ..CommandTree::default()
                })
            });
            tree.ids.retain(|_, (handle, _)| handle.is_alive());
            let loaded_len = tree.loaded_len;
            tree.free_slots
                .extend(freed.iter().copied().filter(|slot| *slot >= loaded_len));
        });
        let reusable: HashSet<usize> = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .command_tree
                    .as_ref()
                    .map(|tree| tree.free_slots.iter().copied().collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        Self::clear_stale_ids(
            root,
            &freed
                .into_iter()
                .filter(|slot| reusable.contains(slot))
                .collect(),
        );
    }

    /// Take `gone` out of the instance: each top element out of its
    /// parent's children (and the parent's scroll constraints), every
    /// remaining object's dependents, the order list, the table, the
    /// artboard's own sets, and the arena; then each old parent solves its
    /// children again. Answers the table slots it emptied. Used by `Drop`
    /// and to take back a batch whose attach failed.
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
            for constraint in children_of(parent)
                .into_iter()
                .filter(|child| child.is_type_of(ScrollConstraintBase::TYPE_KEY))
            {
                constraint.with_downcast_mut::<ScrollConstraint, _>(|constraint| {
                    constraint.forget_content_child(element)
                });
            }
            if !parents.contains(parent) {
                parents.push(parent.clone());
            }
        }
        let (freed, arena, helpers) = root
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
                artboard
                    .scripted_interpolators
                    .borrow_mut()
                    .retain(|object, _| !gone.contains(object));
                let helpers: Vec<
                    crate::mechanical_port::source::component::ComponentOccurrenceHandle,
                > = artboard
                    .dependency_order
                    .iter()
                    .filter(|entry| entry.authored().is_none())
                    .cloned()
                    .collect();
                (freed, artboard.core_arena.clone(), helpers)
            })
            .expect("a live artboard");
        // Whether a scroll constraint or bar goes, read while it is live.
        let drops_a_drag = gone.iter().any(|object| {
            object.is_type_of(ScrollConstraintBase::TYPE_KEY)
                || object.is_type_of(ScrollBarConstraintBase::TYPE_KEY)
        });
        // Drop the removed objects only once all are out of the arena.
        let removed: Vec<Box<dyn CoreObject>> = gone
            .iter()
            .filter_map(|object| arena.remove(object))
            .collect();
        drop(removed);

        let is_gone =
            |dependent: &crate::mechanical_port::source::component::ComponentOccurrenceHandle| {
                match dependent.authored() {
                    Some(handle) => !handle.is_alive(),
                    None => !dependent.is_live_helper(),
                }
            };
        let remaining: Vec<CoreHandle> = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.objects.iter().flatten().cloned().collect()
            })
            .expect("a live artboard");
        for object in &remaining {
            object.with_mut(|object| {
                if let Some(component) = object.as_component_mut() {
                    component.forget_dependents_where(&is_gone);
                }
            });
        }
        for helper in helpers.iter().filter(|helper| helper.is_live_helper()) {
            helper.with_component_mut(|component| component.forget_dependents_where(&is_gone));
        }
        if drops_a_drag {
            Self::mark_interaction_targets_again(&remaining);
        }
        for parent in parents.iter().filter(|parent| parent.is_alive()) {
            Self::resync_layout_parent(parent);
        }
        freed
    }

    /// A box a scroll constraint or scroll bar drags keeps a drawable proxy.
    /// When a drop takes one of those away, work the marks out again from
    /// the ones that remain, so the box is as if the dropped one never was.
    fn mark_interaction_targets_again(remaining: &[CoreHandle]) {
        for object in remaining {
            object.with_mut(|object| {
                if let Some(layout) = object.as_layout_component_mut() {
                    layout.clear_interaction_target();
                }
            });
        }
        for object in remaining {
            object.with_downcast::<ScrollConstraint, _>(ScrollConstraint::mark_interaction_target);
            object.with_downcast::<ScrollBarConstraint, _>(
                ScrollBarConstraint::mark_interaction_targets,
            );
        }
    }

    /// Objects that remain may hold a stored id naming a slot a drop emptied
    /// and a later batch gives again. Point those at no object instead, as
    /// the empty slot did, so they never name the new one.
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

    fn set_existing(set: &ExistingSet) {
        let key = i32::from(set.property);
        let object = &set.object;
        let applied = match &set.value {
            CommandValue::Number(value) => CoreRegistry::set_double_handle(object, key, *value),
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

    /// Give created focus and semantic records their nodes, when this
    /// instance's trees are built. A focus node goes under the scope its
    /// element sits in, among that scope's nodes in tree order; a semantic
    /// node is placed by its own record and sorted by the manager.
    fn add_created_focus_and_semantics(root: &CoreHandle, plan: &Plan) {
        let created: Vec<CoreHandle> = plan
            .creates
            .iter()
            .filter_map(|created| created.handle.clone())
            .collect();
        let (focus, deferred, semantics, boundary) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.focus_manager(),
                    artboard.focus_tree_deferred,
                    artboard.active_semantic_manager.clone(),
                    artboard.semantic_boundary_node.clone(),
                )
            })
            .expect("a live artboard");
        if let Some(manager) = semantics {
            for object in created
                .iter()
                .filter(|object| object.is_type_of(SemanticDataBase::TYPE_KEY))
            {
                object.with_mut(|object| {
                    if let Some(data) = object.as_semantic_data_mut() {
                        data.register_with_manager(manager.clone(), boundary.clone());
                    }
                });
            }
        }
        let Some(manager) = focus.filter(|_| !deferred) else {
            return;
        };
        if !created
            .iter()
            .any(|object| object.is_type_of(FocusData::TYPE_KEY))
        {
            return;
        }
        let tree_order = Self::tree_positions(root);
        for (element, parent, _) in Self::created_tops(plan) {
            let has_focus = created.iter().any(|object| {
                object.is_type_of(FocusData::TYPE_KEY) && is_within(object, &element)
            });
            if !has_focus {
                continue;
            }
            let scope = Self::focus_scope_above(root, &parent);
            let before: Vec<FocusNodeRef> = match &scope {
                Some(scope) => scope.borrow().children().to_vec(),
                None => manager.with_focus_manager(|manager| manager.root_nodes().to_vec()),
            };
            Self::build_focus_tree_visit(&manager, element.clone(), scope.clone());
            let after: Vec<FocusNodeRef> = match &scope {
                Some(scope) => scope.borrow().children().to_vec(),
                None => manager.with_focus_manager(|manager| manager.root_nodes().to_vec()),
            };
            let added: Vec<FocusNodeRef> = after
                .into_iter()
                .filter(|node| !before.iter().any(|old| Rc::ptr_eq(old, node)))
                .collect();
            let owners = Self::focus_node_owners(root);
            let element_at = tree_order.get(&element).copied().unwrap_or(usize::MAX);
            let index = before
                .iter()
                .position(|node| {
                    owners
                        .get(&Rc::as_ptr(node))
                        .and_then(|owner| tree_order.get(owner))
                        .is_some_and(|at| *at > element_at)
                })
                .unwrap_or(before.len());
            for (offset, node) in added.into_iter().enumerate() {
                manager.with_focus_manager_mut(|manager| {
                    manager.add_child(scope.clone(), node, Some(index + offset))
                });
            }
        }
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
}
