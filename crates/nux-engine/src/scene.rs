//! Top-level DOD [`Scene`] container, atomic `NXCB` batch validation & apply,
//! and incremental `advance`.
//!
//! Disjoint struct fields replace per-object `RefCell` / `BorrowScope` entirely.

use std::collections::{HashMap, HashSet};

use nux_kernels::css_layout::style::CssRole;
use nuxie_render_api::{Factory, FillRule, Renderer, StrokeCap, StrokeJoin};

use crate::draw_order::{DrawOrder, DrawStats};
use crate::id::{
    BoxId, CommandId, NodeId, NodeIdx, ObjectRef, PaintId, PathId, ShapeId, StackingCtxId,
};
use crate::layout::{LayoutRect, LayoutSolveStats, LayoutTable};
use crate::nxcb::{BorrowedValue, CommandRecord, CommandStream, DecodeError};
use crate::shape::{PaintKind, PathKind, ShapeRebuildStats, ShapeTable, TYPE_FILL, TYPE_STROKE};
use crate::transform::TransformTable;
use crate::tree::{DirtyBits, NodeFlags, NodeKind, TreeTable};

/// Schema type key for `Artboard`.
pub const TYPE_ARTBOARD: u16 = 1;
/// Schema type key for `LayoutComponent`.
pub const TYPE_LAYOUT_COMPONENT: u16 = 409;

/// Schema property keys handled directly by Stage 0 core tables.
pub const PROP_PARENT_ID: u16 = 5;
pub const PROP_LAYOUT_WIDTH: u16 = 7;
pub const PROP_LAYOUT_HEIGHT: u16 = 8;
pub const PROP_NODE_X_ALT: u16 = 9;
pub const PROP_NODE_Y_ALT: u16 = 10;
pub const PROP_ARTBOARD_ORIGIN_X: u16 = 11;
pub const PROP_ARTBOARD_ORIGIN_Y: u16 = 12;
pub const PROP_NODE_X: u16 = 13;
pub const PROP_NODE_Y: u16 = 14;
pub const PROP_ROTATION: u16 = 15;
pub const PROP_SCALE_X: u16 = 16;
pub const PROP_SCALE_Y: u16 = 17;
pub const PROP_OPACITY: u16 = 18;
pub const PROP_DRAWABLE_FLAGS: u16 = 129;
pub const PROP_LAYOUT_CLIP: u16 = 196;

/// Receipt returned when an `NXCB` batch passes atomic validation and applies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchReceipt {
    pub created: Vec<CommandId>,
    pub dropped: Vec<ObjectRef>,
    pub moved: Vec<ObjectRef>,
    pub revision: u64,
    pub structural_changed: bool,
    pub written: usize,
    pub played: Vec<CommandId>,
    pub ended: Vec<CommandId>,
}

/// Statistics returned by [`Scene::advance`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdvanceStats {
    pub layout: LayoutSolveStats,
    pub transforms_updated: usize,
    pub owes_time: bool,
}

/// Statistics returned by [`Scene::draw`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameDrawStats {
    pub shapes: ShapeRebuildStats,
    pub draw: DrawStats,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApplyError {
    Decode(DecodeError),
    Batch(BatchError),
}

impl From<DecodeError> for ApplyError {
    fn from(value: DecodeError) -> Self {
        Self::Decode(value)
    }
}

impl From<BatchError> for ApplyError {
    fn from(value: BatchError) -> Self {
        Self::Batch(value)
    }
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode(err) => write!(f, "decode: {err}"),
            Self::Batch(err) => write!(f, "batch: {err}"),
        }
    }
}

impl std::error::Error for ApplyError {}

#[derive(Clone, Debug, PartialEq)]
pub struct BatchError {
    pub command: usize,
    pub problem: BatchProblem,
}

impl std::fmt::Display for BatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "command {}: {:?}", self.command, self.problem)
    }
}

impl std::error::Error for BatchError {}

#[derive(Clone, Debug, PartialEq)]
pub enum BatchProblem {
    IdNotAboveMark { id: CommandId, mark: CommandId },
    UnknownKind(u16),
    NotAComponent(u16),
    RefusedKind { kind: u16, reason: &'static str },
    NoSuchObject(ObjectRef),
    BeingDropped(ObjectRef),
    ParentMissing,
    ParentNotLayoutBox(ObjectRef),
    ParentNotNew(ObjectRef),
    AfterNotChild { after: ObjectRef, parent: ObjectRef },
    ParentIdNotSettable,
    PropertyNotOnKind { kind: u16, property: u16 },
    ValueDoesNotFit { property: u16 },
    NotFinite { property: u16 },
    DropNotLayoutBox(ObjectRef),
    DropRoot,
    DropNewObject(ObjectRef),
    DropInsideDrop { outer: ObjectRef },
    DropTwice(ObjectRef),
    MoveNotLayoutBox(ObjectRef),
    MoveRoot,
    MoveNewObject(ObjectRef),
    MoveTwice(ObjectRef),
    MoveUnderItself(ObjectRef),
    UnsupportedCommand(&'static str),
}

const REFUSED_KINDS: &[(&str, &str)] = &[
    (
        "NestedArtboard",
        "nested artboards are not created by command",
    ),
    (
        "ArtboardComponentList",
        "component lists are not created by command",
    ),
    ("KeyedRowHost", "keyed row hosts are not created by command"),
    ("DataBind", "data binding belongs to legacy view models"),
    (
        "DataConverter",
        "data binding belongs to legacy view models",
    ),
];

const REFUSED_FAMILIES: &[(&str, &str)] =
    &[("ViewModel", "data binding belongs to legacy view models")];

fn refused_kind(kind: u16) -> Option<&'static str> {
    let def = nuxie_schema::definition_by_type_key(kind)?;
    REFUSED_KINDS
        .iter()
        .find(|(name, _)| def.is_a(name))
        .or_else(|| {
            REFUSED_FAMILIES
                .iter()
                .find(|(prefix, _)| def.name.starts_with(prefix))
        })
        .map(|(_, reason)| *reason)
}

fn is_component_kind(kind: u16) -> bool {
    nuxie_schema::definition_by_type_key(kind).is_some_and(|def| def.is_a("Component"))
}

fn value_fits_property(kind: u16, property: u16, value: &BorrowedValue<'_>) -> bool {
    let Some((_, prop)) = nuxie_schema::property_by_key_in_hierarchy(kind, property) else {
        return false;
    };
    let is_id_prop = prop.declared_type == "Id" && nuxie_schema::is_id_property_key(property);
    match value {
        BorrowedValue::Number(_) => matches!(prop.runtime_type, nuxie_schema::FieldKind::Double),
        BorrowedValue::Unsigned(_) => matches!(
            prop.runtime_type,
            nuxie_schema::FieldKind::Uint | nuxie_schema::FieldKind::Int
        ),
        BorrowedValue::Bool(_) => matches!(prop.runtime_type, nuxie_schema::FieldKind::Bool),
        BorrowedValue::Color(_) => matches!(prop.runtime_type, nuxie_schema::FieldKind::Color),
        BorrowedValue::Text(_) => matches!(prop.runtime_type, nuxie_schema::FieldKind::String),
        BorrowedValue::Bytes(_) => matches!(prop.runtime_type, nuxie_schema::FieldKind::Bytes),
        BorrowedValue::Id(_) => {
            is_id_prop || matches!(prop.runtime_type, nuxie_schema::FieldKind::Uint)
        }
        BorrowedValue::Asset(_) => matches!(prop.runtime_type, nuxie_schema::FieldKind::Uint),
    }
}

/// Top-level DOD command-tree runtime scene.
pub struct Scene {
    pub tree: TreeTable,
    pub transforms: TransformTable,
    pub layout: LayoutTable,
    pub shapes: ShapeTable,
    pub draw_order: DrawOrder,
    id_to_node: HashMap<CommandId, NodeId>,
    id_mark: CommandId,
    revision: u64,
    walk_scratch: Vec<(NodeIdx, bool, bool)>,
    retire_scratch: Vec<(NodeIdx, Option<CommandId>)>,
}

impl Scene {
    /// Create a new command-tree scene with an empty root artboard (`Loaded(0)`).
    pub fn new() -> Self {
        Self::with_size(0.0, 0.0)
    }

    /// Create a new command-tree scene with a sized root artboard (`Loaded(0)`).
    pub fn with_size(width: f32, height: f32) -> Self {
        let mut transforms = TransformTable::new();
        if let Some(w) = transforms.width.get_mut(NodeIdx::ROOT.as_usize()) {
            *w = width;
        }
        if let Some(h) = transforms.height.get_mut(NodeIdx::ROOT.as_usize()) {
            *h = height;
        }
        Self {
            tree: TreeTable::new(TYPE_ARTBOARD),
            transforms,
            layout: LayoutTable::new(),
            shapes: ShapeTable::new(),
            draw_order: DrawOrder::new(),
            id_to_node: HashMap::new(),
            id_mark: 0,
            revision: 0,
            walk_scratch: Vec::new(),
            retire_scratch: Vec::new(),
        }
    }

    /// Attach a `LayoutCssStyle` to the root artboard and set a CSS property on it.
    pub fn set_root_css_property(&mut self, key: u16, value: BorrowedValue<'_>) -> bool {
        self.layout.attach_css_style(BoxId::ROOT);
        self.layout.set_css_property(BoxId::ROOT, key, value)
    }

    /// Read the solved border-box layout rectangle for a live box (`Root` or `LayoutComponent`).
    pub fn layout_rect(&self, reference: ObjectRef) -> Option<LayoutRect> {
        let idx = self.resolve_ref(reference)?;
        if !self.tree.kind(idx).is_layout_box() {
            return None;
        }
        let box_id = BoxId(self.tree.payload(idx));
        self.layout
            .is_alive(box_id)
            .then(|| self.layout.solved_rect(box_id))
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub fn id_mark(&self) -> CommandId {
        self.id_mark
    }

    /// Resolve an external [`ObjectRef`] to a live [`NodeIdx`].
    #[inline]
    pub fn resolve_ref(&self, reference: ObjectRef) -> Option<NodeIdx> {
        match reference {
            ObjectRef::Loaded(0) => Some(NodeIdx::ROOT),
            ObjectRef::Loaded(_) => None,
            ObjectRef::Id(id) => {
                let node_id = *self.id_to_node.get(&id)?;
                self.tree.is_alive(node_id).then_some(node_id.idx)
            }
        }
    }

    /// Check whether a stacking context has pending paint-order work.
    #[inline]
    pub fn is_stacking_ctx_dirty(&self, ctx: StackingCtxId) -> bool {
        self.draw_order.is_dirty(ctx)
    }

    /// Put a subtree to sleep (or wake it) in O(1).
    pub fn set_sleep(&mut self, reference: ObjectRef, asleep: bool) -> bool {
        let Some(idx) = self.resolve_ref(reference) else {
            return false;
        };
        let ctx = self.tree.stacking_ctx(idx);
        self.tree.set_sleep(idx, asleep);
        self.draw_order.mark_dirty(ctx);
        true
    }

    /// Rebuild dirty vector geometry/paints (O(dirty)) and emit draw commands
    /// directly into `renderer` via per-stacking-context [`DrawOrder`].
    pub fn draw(
        &mut self,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
    ) -> FrameDrawStats {
        let shapes = self
            .shapes
            .rebuild_dirty(&self.tree, &self.transforms, factory);
        let draw = self.draw_order.draw(
            &self.tree,
            &self.transforms,
            &self.layout,
            &mut self.shapes,
            renderer,
            factory,
        );
        FrameDrawStats { shapes, draw }
    }

    /// Validate and apply an `NXCB` command buffer atomically.
    ///
    /// Phase 1 validates wire format and all batch invariants in-place over
    /// `bytes` without mutating the scene. Phase 2 applies directly into the
    /// SoA tables in a second zero-alloc pass.
    pub fn apply_command_buffer(&mut self, bytes: &[u8]) -> Result<BatchReceipt, ApplyError> {
        let stream = CommandStream::validate(bytes)?;
        self.validate_stream(&stream)?;
        Ok(self.apply_validated_stream(&stream))
    }

    /// Advance the scene by `dt` seconds.
    ///
    /// Solves incremental Taffy layout only when styles/children/size changed,
    /// then updates only dirty, awake, non-collapsed transform subtrees.
    pub fn advance(&mut self, _dt: f32) -> AdvanceStats {
        let layout = self.layout.solve(&mut self.tree, &mut self.transforms);
        let transforms_updated = self
            .transforms
            .update_dirty(&mut self.tree, &mut self.walk_scratch);
        AdvanceStats {
            layout,
            transforms_updated,
            owes_time: false,
        }
    }

    fn validate_stream(&self, stream: &CommandStream<'_>) -> Result<(), BatchError> {
        let mut batch_mark = self.id_mark;
        // New objects created in this batch: CommandId -> (schema_type_key, NodeKind, parent_ref)
        let mut batch_created: HashMap<CommandId, (u16, NodeKind, ObjectRef)> = HashMap::new();
        // Existing nodes dropped by this batch (by root NodeIdx and original ObjectRef).
        let mut dropped_roots: Vec<(NodeIdx, ObjectRef)> = Vec::new();
        let mut dropped_set: HashSet<NodeIdx> = HashSet::new();
        // Existing nodes moved by this batch (NodeIdx -> new_parent).
        let mut moved_parents: HashMap<NodeIdx, ObjectRef> = HashMap::new();

        let is_dropped =
            |node: NodeIdx, dropped_roots: &[(NodeIdx, ObjectRef)]| -> Option<ObjectRef> {
                for &(root, root_ref) in dropped_roots {
                    if self.tree.is_ancestor_or_self(root, node) {
                        return Some(root_ref);
                    }
                }
                None
            };

        let resolve_existing_or_new =
            |reference: ObjectRef,
             batch_created: &HashMap<CommandId, (u16, NodeKind, ObjectRef)>,
             dropped_roots: &[(NodeIdx, ObjectRef)]|
             -> Result<(Option<NodeIdx>, u16, NodeKind, bool), BatchProblem> {
                match reference {
                    ObjectRef::Id(id) => {
                        if let Some(&(tk, kind, _)) = batch_created.get(&id) {
                            return Ok((None, tk, kind, true));
                        }
                        let Some(idx) = self.resolve_ref(reference) else {
                            return Err(BatchProblem::NoSuchObject(reference));
                        };
                        if is_dropped(idx, dropped_roots).is_some() {
                            return Err(BatchProblem::BeingDropped(reference));
                        }
                        Ok((
                            Some(idx),
                            self.tree.schema_type_key(idx),
                            self.tree.kind(idx),
                            false,
                        ))
                    }
                    ObjectRef::Loaded(_) => {
                        let Some(idx) = self.resolve_ref(reference) else {
                            return Err(BatchProblem::NoSuchObject(reference));
                        };
                        if is_dropped(idx, dropped_roots).is_some() {
                            return Err(BatchProblem::BeingDropped(reference));
                        }
                        Ok((
                            Some(idx),
                            self.tree.schema_type_key(idx),
                            self.tree.kind(idx),
                            false,
                        ))
                    }
                }
            };

        for (cmd_idx, record) in stream.iter() {
            let err = |problem: BatchProblem| BatchError {
                command: cmd_idx,
                problem,
            };
            match record {
                CommandRecord::Create {
                    id,
                    kind,
                    parent,
                    after,
                } => {
                    if id <= batch_mark {
                        return Err(err(BatchProblem::IdNotAboveMark {
                            id,
                            mark: batch_mark,
                        }));
                    }
                    let Some(node_kind) = NodeKind::from_schema_type_key(kind) else {
                        return Err(err(BatchProblem::UnknownKind(kind)));
                    };
                    if let Some(reason) = refused_kind(kind) {
                        return Err(err(BatchProblem::RefusedKind { kind, reason }));
                    }
                    if !is_component_kind(kind) {
                        return Err(err(BatchProblem::NotAComponent(kind)));
                    }
                    let Some(parent_ref) = parent else {
                        return Err(err(BatchProblem::ParentMissing));
                    };
                    let (parent_existing, _, parent_kind, parent_is_new) =
                        resolve_existing_or_new(parent_ref, &batch_created, &dropped_roots)
                            .map_err(err)?;
                    if node_kind.is_layout_box() {
                        if !parent_kind.is_layout_box() {
                            return Err(err(BatchProblem::ParentNotLayoutBox(parent_ref)));
                        }
                    } else if !parent_is_new {
                        return Err(err(BatchProblem::ParentNotNew(parent_ref)));
                    }
                    if let Some(after_ref) = after {
                        let (after_existing, _, _, after_is_new) =
                            resolve_existing_or_new(after_ref, &batch_created, &dropped_roots)
                                .map_err(err)?;
                        let same_parent = if after_is_new {
                            match after_ref {
                                ObjectRef::Id(aid) => batch_created
                                    .get(&aid)
                                    .is_some_and(|&(_, _, ap)| ap == parent_ref),
                                ObjectRef::Loaded(_) => false,
                            }
                        } else if let Some(after_idx) = after_existing {
                            if let Some(&moved_p) = moved_parents.get(&after_idx) {
                                moved_p == parent_ref
                            } else {
                                parent_existing == Some(self.tree.parent(after_idx))
                            }
                        } else {
                            false
                        };
                        if !same_parent {
                            return Err(err(BatchProblem::AfterNotChild {
                                after: after_ref,
                                parent: parent_ref,
                            }));
                        }
                    }
                    batch_mark = id;
                    batch_created.insert(id, (kind, node_kind, parent_ref));
                }
                CommandRecord::Set {
                    object,
                    property,
                    value,
                } => {
                    let (_, tk, _, _) =
                        resolve_existing_or_new(object, &batch_created, &dropped_roots)
                            .map_err(err)?;
                    if property == PROP_PARENT_ID {
                        return Err(err(BatchProblem::ParentIdNotSettable));
                    }
                    if nuxie_schema::property_by_key_in_hierarchy(tk, property).is_none() {
                        return Err(err(BatchProblem::PropertyNotOnKind { kind: tk, property }));
                    }
                    if !value_fits_property(tk, property, &value) {
                        return Err(err(BatchProblem::ValueDoesNotFit { property }));
                    }
                    if let BorrowedValue::Number(v) = value
                        && !v.is_finite()
                    {
                        return Err(err(BatchProblem::NotFinite { property }));
                    }
                    if let BorrowedValue::Id(target_ref) = value {
                        let _ = resolve_existing_or_new(target_ref, &batch_created, &dropped_roots)
                            .map_err(err)?;
                    }
                }
                CommandRecord::Drop { element, exit } => {
                    if exit.is_some() {
                        return Err(err(BatchProblem::UnsupportedCommand("Drop with exit")));
                    }
                    if let ObjectRef::Id(id) = element
                        && batch_created.contains_key(&id)
                    {
                        return Err(err(BatchProblem::DropNewObject(element)));
                    }
                    let Some(idx) = self.resolve_ref(element) else {
                        return Err(err(BatchProblem::NoSuchObject(element)));
                    };
                    if idx == NodeIdx::ROOT {
                        return Err(err(BatchProblem::DropRoot));
                    }
                    if dropped_set.contains(&idx) {
                        return Err(err(BatchProblem::DropTwice(element)));
                    }
                    if let Some(outer) = is_dropped(idx, &dropped_roots) {
                        return Err(err(BatchProblem::DropInsideDrop { outer }));
                    }
                    if !self.tree.kind(idx).is_layout_box() {
                        return Err(err(BatchProblem::DropNotLayoutBox(element)));
                    }
                    dropped_set.insert(idx);
                    dropped_roots.push((idx, element));
                }
                CommandRecord::Move { id, parent, after } => {
                    if let ObjectRef::Id(cid) = id
                        && batch_created.contains_key(&cid)
                    {
                        return Err(err(BatchProblem::MoveNewObject(id)));
                    }
                    let Some(idx) = self.resolve_ref(id) else {
                        return Err(err(BatchProblem::NoSuchObject(id)));
                    };
                    if is_dropped(idx, &dropped_roots).is_some() {
                        return Err(err(BatchProblem::BeingDropped(id)));
                    }
                    if idx == NodeIdx::ROOT {
                        return Err(err(BatchProblem::MoveRoot));
                    }
                    if !self.tree.kind(idx).is_layout_box() {
                        return Err(err(BatchProblem::MoveNotLayoutBox(id)));
                    }
                    if moved_parents.contains_key(&idx) {
                        return Err(err(BatchProblem::MoveTwice(id)));
                    }
                    let (parent_existing, _, parent_kind, _) =
                        resolve_existing_or_new(parent, &batch_created, &dropped_roots)
                            .map_err(err)?;
                    if !parent_kind.is_layout_box() {
                        return Err(err(BatchProblem::ParentNotLayoutBox(parent)));
                    }
                    // Cycle check: cannot move `id` under itself or its own descendants.
                    if let Some(p_idx) = parent_existing
                        && self.tree.is_ancestor_or_self(idx, p_idx)
                    {
                        return Err(err(BatchProblem::MoveUnderItself(id)));
                    }
                    if let Some(after_ref) = after {
                        let (after_existing, _, _, after_is_new) =
                            resolve_existing_or_new(after_ref, &batch_created, &dropped_roots)
                                .map_err(err)?;
                        let same_parent = if after_is_new {
                            match after_ref {
                                ObjectRef::Id(aid) => batch_created
                                    .get(&aid)
                                    .is_some_and(|&(_, _, ap)| ap == parent),
                                ObjectRef::Loaded(_) => false,
                            }
                        } else if let Some(after_idx) = after_existing {
                            if let Some(&moved_p) = moved_parents.get(&after_idx) {
                                moved_p == parent
                            } else {
                                parent_existing == Some(self.tree.parent(after_idx))
                            }
                        } else {
                            false
                        };
                        if !same_parent {
                            return Err(err(BatchProblem::AfterNotChild {
                                after: after_ref,
                                parent,
                            }));
                        }
                    }
                    moved_parents.insert(idx, parent);
                }
                CommandRecord::Play { .. }
                | CommandRecord::PlayFollow { .. }
                | CommandRecord::BindSource { .. }
                | CommandRecord::End { .. }
                | CommandRecord::Bind { .. }
                | CommandRecord::Input { .. }
                | CommandRecord::Fire { .. } => {
                    return Err(err(BatchProblem::UnsupportedCommand("motion")));
                }
            }
        }

        Ok(())
    }

    fn apply_validated_stream(&mut self, stream: &CommandStream<'_>) -> BatchReceipt {
        let mut receipt = BatchReceipt::default();
        let mut newly_created: HashSet<NodeIdx> = HashSet::new();

        for (_, record) in stream.iter() {
            match record {
                CommandRecord::Create {
                    id,
                    kind,
                    parent,
                    after,
                } => {
                    let Some(parent_idx) = parent.and_then(|p| self.resolve_ref(p)) else {
                        continue;
                    };
                    let after_idx = after.and_then(|a| self.resolve_ref(a));
                    let node_kind = NodeKind::from_schema_type_key(kind).unwrap_or(NodeKind::Other);
                    let stacking_ctx = self.tree.stacking_ctx(parent_idx);
                    let node_id = self.tree.create_node(
                        parent_idx,
                        after_idx,
                        node_kind,
                        kind,
                        id,
                        stacking_ctx,
                    );
                    self.transforms.ensure_and_reset_slot(node_id.idx);
                    match node_kind {
                        NodeKind::Box => {
                            let box_id = self.layout.alloc_box(node_id.idx, CssRole::Box);
                            self.tree.set_payload(node_id.idx, box_id.0);
                            if self.tree.kind(parent_idx).is_layout_box() {
                                self.layout
                                    .mark_children_dirty(BoxId(self.tree.payload(parent_idx)));
                            }
                        }
                        NodeKind::CssStyle => {
                            if self.tree.kind(parent_idx).is_layout_box() {
                                let owner_box = BoxId(self.tree.payload(parent_idx));
                                self.layout.attach_css_style(owner_box);
                                self.tree.set_payload(node_id.idx, owner_box.0);
                            }
                        }
                        NodeKind::Shape => {
                            let shape_id = self.shapes.alloc_shape(node_id.idx);
                            self.tree.set_payload(node_id.idx, shape_id.0);
                        }
                        NodeKind::Path => {
                            if let Some(owner_shape) =
                                ShapeTable::find_enclosing_shape(&self.tree, parent_idx)
                                && let Some(path_kind) = PathKind::from_type_key(kind)
                            {
                                let path_id =
                                    self.shapes.alloc_path(owner_shape, node_id.idx, path_kind);
                                self.tree.set_payload(node_id.idx, path_id.0);
                            }
                        }
                        NodeKind::Paint => {
                            if let Some(owner_shape) =
                                ShapeTable::find_enclosing_shape(&self.tree, parent_idx)
                            {
                                let paint_kind = match kind {
                                    TYPE_STROKE => PaintKind::Stroke {
                                        thickness: 1.0,
                                        cap: StrokeCap::Butt,
                                        join: StrokeJoin::Miter,
                                        transform_affects_stroke: true,
                                    },
                                    TYPE_FILL => PaintKind::Fill {
                                        fill_rule: FillRule::NonZero,
                                    },
                                    _ => PaintKind::Fill {
                                        fill_rule: FillRule::NonZero,
                                    },
                                };
                                let paint_id =
                                    self.shapes
                                        .alloc_paint(owner_shape, node_id.idx, paint_kind);
                                self.tree.set_payload(node_id.idx, paint_id.0);
                            }
                        }
                        NodeKind::PaintColor => {
                            if self.tree.kind(parent_idx) == NodeKind::Paint {
                                self.tree
                                    .set_payload(node_id.idx, self.tree.payload(parent_idx));
                            }
                        }
                        _ => {}
                    }
                    self.id_to_node.insert(id, node_id);
                    if id > self.id_mark {
                        self.id_mark = id;
                    }
                    newly_created.insert(node_id.idx);
                    self.mark_stacking_ctx_dirty(stacking_ctx);
                    receipt.created.push(id);
                    receipt.structural_changed = true;
                }
                CommandRecord::Set {
                    object,
                    property,
                    value,
                } => {
                    let Some(idx) = self.resolve_ref(object) else {
                        continue;
                    };
                    let changed = self.apply_property(idx, property, value);
                    if changed && !newly_created.contains(&idx) {
                        receipt.written = receipt.written.saturating_add(1);
                    }
                }
                CommandRecord::Drop { element, .. } => {
                    let Some(idx) = self.resolve_ref(element) else {
                        continue;
                    };
                    let parent_idx = self.tree.parent(idx);
                    let ctx = self.tree.stacking_ctx(idx);
                    self.retire_scratch.clear();
                    self.tree.drop_subtree(idx, &mut self.retire_scratch);
                    if parent_idx.is_some() && self.tree.kind(parent_idx).is_layout_box() {
                        self.layout
                            .mark_children_dirty(BoxId(self.tree.payload(parent_idx)));
                    }
                    for &(r_idx, maybe_cid) in &self.retire_scratch {
                        match self.tree.kind(r_idx) {
                            NodeKind::Box => {
                                self.layout.retire_box(BoxId(self.tree.payload(r_idx)));
                            }
                            NodeKind::Shape => {
                                self.shapes.retire_shape(ShapeId(self.tree.payload(r_idx)));
                            }
                            NodeKind::Path => {
                                self.shapes.retire_path(PathId(self.tree.payload(r_idx)));
                            }
                            NodeKind::Paint => {
                                self.shapes.retire_paint(PaintId(self.tree.payload(r_idx)));
                            }
                            _ => {}
                        }
                        if let Some(cid) = maybe_cid {
                            self.id_to_node.remove(&cid);
                            receipt.dropped.push(ObjectRef::Id(cid));
                        }
                    }
                    self.mark_stacking_ctx_dirty(ctx);
                    receipt.structural_changed = true;
                }
                CommandRecord::Move { id, parent, after } => {
                    let (Some(idx), Some(parent_idx)) =
                        (self.resolve_ref(id), self.resolve_ref(parent))
                    else {
                        continue;
                    };
                    let after_idx = after.and_then(|a| self.resolve_ref(a));
                    let old_parent = self.tree.parent(idx);
                    let old_ctx = self.tree.stacking_ctx(idx);
                    let new_ctx = self.tree.stacking_ctx(parent_idx);
                    if self.tree.move_node(idx, parent_idx, after_idx) {
                        if let Some(slot) = self.tree.stacking_ctx.get_mut(idx.as_usize()) {
                            *slot = new_ctx;
                        }
                        if self.tree.kind(idx) == NodeKind::Box {
                            if old_parent.is_some() && self.tree.kind(old_parent).is_layout_box() {
                                self.layout
                                    .mark_children_dirty(BoxId(self.tree.payload(old_parent)));
                            }
                            if self.tree.kind(parent_idx).is_layout_box() {
                                self.layout
                                    .mark_children_dirty(BoxId(self.tree.payload(parent_idx)));
                            }
                        }
                        self.mark_stacking_ctx_dirty(old_ctx);
                        self.mark_stacking_ctx_dirty(new_ctx);
                        receipt.moved.push(id);
                        receipt.structural_changed = true;
                    }
                }
                _ => {}
            }
        }

        if receipt.structural_changed {
            self.revision = self.revision.saturating_add(1);
        }
        receipt.revision = self.revision;
        receipt
    }

    fn mark_stacking_ctx_dirty(&mut self, ctx: StackingCtxId) {
        self.draw_order.mark_dirty(ctx);
    }

    fn apply_property(&mut self, idx: NodeIdx, property: u16, value: BorrowedValue<'_>) -> bool {
        match self.tree.kind(idx) {
            NodeKind::CssStyle => {
                let owner_box = BoxId(self.tree.payload(idx));
                return self.layout.set_css_property(owner_box, property, value);
            }
            NodeKind::Paint | NodeKind::PaintColor => {
                let paint_id = PaintId(self.tree.payload(idx));
                return self.shapes.set_paint_property(paint_id, property, value);
            }
            NodeKind::Path => {
                let path_id = PathId(self.tree.payload(idx));
                if self.shapes.set_path_property(path_id, property, value) {
                    return true;
                }
            }
            _ => {}
        }
        let i = idx.as_usize();
        let changed = match (property, value) {
            (PROP_NODE_X | PROP_NODE_X_ALT, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.x.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LOCAL_TRANSFORM);
                    true
                } else {
                    false
                }
            }
            (PROP_NODE_Y | PROP_NODE_Y_ALT, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.y.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LOCAL_TRANSFORM);
                    true
                } else {
                    false
                }
            }
            (PROP_ROTATION, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.rotation.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LOCAL_TRANSFORM);
                    true
                } else {
                    false
                }
            }
            (PROP_SCALE_X, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.scale_x.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LOCAL_TRANSFORM);
                    true
                } else {
                    false
                }
            }
            (PROP_SCALE_Y, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.scale_y.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LOCAL_TRANSFORM);
                    true
                } else {
                    false
                }
            }
            (PROP_ARTBOARD_ORIGIN_X, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.origin_x.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LOCAL_TRANSFORM);
                    true
                } else {
                    false
                }
            }
            (PROP_ARTBOARD_ORIGIN_Y, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.origin_y.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LOCAL_TRANSFORM);
                    true
                } else {
                    false
                }
            }
            (PROP_LAYOUT_WIDTH, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.width.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LAYOUT_STYLE);
                    if idx == NodeIdx::ROOT {
                        self.layout.mark_style_dirty(BoxId::ROOT);
                    }
                    true
                } else {
                    false
                }
            }
            (PROP_LAYOUT_HEIGHT, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.height.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::LAYOUT_STYLE);
                    if idx == NodeIdx::ROOT {
                        self.layout.mark_style_dirty(BoxId::ROOT);
                    }
                    true
                } else {
                    false
                }
            }
            (PROP_OPACITY, BorrowedValue::Number(v)) => {
                if let Some(slot) = self.transforms.opacity.get_mut(i)
                    && slot.to_bits() != v.to_bits()
                {
                    *slot = v;
                    self.tree.mark_dirty(idx, DirtyBits::OPACITY);
                    true
                } else {
                    false
                }
            }
            (PROP_LAYOUT_CLIP, BorrowedValue::Bool(v)) => {
                if let Some(flags) = self.tree.flags.get_mut(i) {
                    let was = flags.contains(NodeFlags::CLIPS);
                    if was != v {
                        flags.set(NodeFlags::CLIPS, v);
                        let ctx = self.tree.stacking_ctx(idx);
                        self.mark_stacking_ctx_dirty(ctx);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            (PROP_DRAWABLE_FLAGS, BorrowedValue::Unsigned(bits)) => {
                let hidden = (bits & 1) != 0;
                if let Some(flags) = self.tree.flags.get_mut(i) {
                    let was = flags.contains(NodeFlags::HIDDEN_IN_PLACE);
                    if was != hidden {
                        flags.set(NodeFlags::HIDDEN_IN_PLACE, hidden);
                        let ctx = self.tree.stacking_ctx(idx);
                        self.mark_stacking_ctx_dirty(ctx);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            _ => false,
        };
        if changed
            && self.tree.kind(idx) == NodeKind::Path
            && let Some(owner_shape) = ShapeTable::find_enclosing_shape(&self.tree, idx)
        {
            self.shapes.mark_shape_dirty(owner_shape);
        }
        changed
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nxcb::{DecodeProblem, NxcbBuilder};

    const ROOT: ObjectRef = ObjectRef::Loaded(0);
    const TYPE_LAYOUT_STYLE: u16 = 420;
    const TYPE_NODE: u16 = 2;

    #[test]
    fn create_move_drop_and_generational_reuse() {
        let mut scene = Scene::new();

        // Build 3 boxes under root: [1, 2, 3].
        let mut b = NxcbBuilder::new();
        b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT), None)
            .create(2, TYPE_LAYOUT_COMPONENT, Some(ROOT), Some(ObjectRef::Id(1)))
            .create(3, TYPE_LAYOUT_COMPONENT, Some(ROOT), Some(ObjectRef::Id(2)));
        let receipt = scene.apply_command_buffer(&b.finish()).expect("batch 1");
        assert_eq!(receipt.created, vec![1, 2, 3]);
        assert_eq!(receipt.revision, 1);
        assert_eq!(scene.tree.live_count(), 4);

        let children: Vec<Option<CommandId>> = scene
            .tree
            .children(NodeIdx::ROOT)
            .map(|idx| scene.tree.command_id(idx))
            .collect();
        assert_eq!(children, vec![Some(1), Some(2), Some(3)]);

        // Move box 3 to first -> [3, 1, 2].
        let mut b = NxcbBuilder::new();
        b.move_element(ObjectRef::Id(3), ROOT, None);
        let receipt = scene.apply_command_buffer(&b.finish()).expect("move 3");
        assert_eq!(receipt.moved, vec![ObjectRef::Id(3)]);
        assert_eq!(receipt.revision, 2);

        let children: Vec<Option<CommandId>> = scene
            .tree
            .children(NodeIdx::ROOT)
            .map(|idx| scene.tree.command_id(idx))
            .collect();
        assert_eq!(children, vec![Some(3), Some(1), Some(2)]);

        // No-op move leaves revision unchanged and moved empty.
        let mut b = NxcbBuilder::new();
        b.move_element(ObjectRef::Id(3), ROOT, None);
        let receipt = scene.apply_command_buffer(&b.finish()).expect("noop move");
        assert!(receipt.moved.is_empty());
        assert_eq!(receipt.revision, 2);

        // Remember generational handle for box 1, then drop it and allocate box 4.
        let idx1 = scene.resolve_ref(ObjectRef::Id(1)).expect("box 1 live");
        let id1 = scene.tree.node_id(idx1).expect("node_id 1");

        let mut b = NxcbBuilder::new();
        b.drop_element(ObjectRef::Id(1));
        let receipt = scene.apply_command_buffer(&b.finish()).expect("drop 1");
        assert_eq!(receipt.dropped, vec![ObjectRef::Id(1)]);
        assert!(!scene.tree.is_alive(id1));

        // Slot is reused with bumped generation.
        let mut b = NxcbBuilder::new();
        b.create(4, TYPE_LAYOUT_COMPONENT, Some(ROOT), Some(ObjectRef::Id(2)));
        scene.apply_command_buffer(&b.finish()).expect("create 4");
        let idx4 = scene.resolve_ref(ObjectRef::Id(4)).expect("box 4 live");
        assert_eq!(idx4, idx1);
        assert!(!scene.tree.is_alive(id1));
        let id4 = scene.tree.node_id(idx4).expect("node_id 4");
        assert!(id4.generation > id1.generation);
    }

    #[test]
    fn leading_layout_style_seating_preserved() {
        let mut scene = Scene::new();
        let mut b = NxcbBuilder::new();
        b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT), None)
            .create(2, TYPE_LAYOUT_STYLE, Some(ObjectRef::Id(1)), None)
            .create(3, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Id(1)), None);
        scene.apply_command_buffer(&b.finish()).expect("apply");

        let box1 = scene.resolve_ref(ObjectRef::Id(1)).expect("box 1");
        let children: Vec<Option<CommandId>> = scene
            .tree
            .children(box1)
            .map(|idx| scene.tree.command_id(idx))
            .collect();
        // Leading style (2) stays first; box (3) with after=None seats after it.
        assert_eq!(children, vec![Some(2), Some(3)]);
    }

    #[test]
    fn atomic_refusal_leaves_scene_untouched() {
        let mut scene = Scene::new();
        let mut b = NxcbBuilder::new();
        b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT), None);
        scene.apply_command_buffer(&b.finish()).expect("seed");

        // Batch creates id 2, then tries to drop root -> refused atomically!
        let mut b = NxcbBuilder::new();
        b.create(2, TYPE_LAYOUT_COMPONENT, Some(ROOT), None)
            .drop_element(ROOT);
        let err = scene.apply_command_buffer(&b.finish()).unwrap_err();
        assert_eq!(
            err,
            ApplyError::Batch(BatchError {
                command: 1,
                problem: BatchProblem::DropRoot,
            })
        );
        assert_eq!(scene.revision(), 1);
        assert_eq!(scene.id_mark(), 1);
        assert!(scene.resolve_ref(ObjectRef::Id(2)).is_none());
    }

    #[test]
    fn dirty_subtree_transform_and_sleep_skip() {
        let mut scene = Scene::new();
        let mut b = NxcbBuilder::new();
        b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT), None)
            .set_number(ObjectRef::Id(1), PROP_NODE_X, 10.0)
            .set_number(ObjectRef::Id(1), PROP_NODE_Y, 20.0)
            .set_number(ObjectRef::Id(1), PROP_OPACITY, 0.5)
            .create(2, TYPE_NODE, Some(ObjectRef::Id(1)), None)
            .set_number(ObjectRef::Id(2), PROP_NODE_X, 5.0)
            .set_number(ObjectRef::Id(2), PROP_NODE_Y, 3.0)
            .set_number(ObjectRef::Id(2), PROP_OPACITY, 0.5)
            .create(3, TYPE_LAYOUT_COMPONENT, Some(ROOT), Some(ObjectRef::Id(1)))
            .set_number(ObjectRef::Id(3), PROP_NODE_X, 100.0);
        scene.apply_command_buffer(&b.finish()).expect("build");

        let stats = scene.advance(1.0 / 60.0);
        assert_eq!(stats.transforms_updated, 4); // root + 1 + 2 + 3

        let n2 = scene.resolve_ref(ObjectRef::Id(2)).expect("n2");
        let w2 = scene.transforms.world(n2);
        assert_eq!(w2[4], 15.0);
        assert_eq!(w2[5], 23.0);
        assert!((scene.transforms.render_opacity(n2) - 0.25).abs() < 1e-6);

        // Settled frame touches 0 nodes!
        let idle = scene.advance(1.0 / 60.0);
        assert_eq!(idle.transforms_updated, 0);

        // Mutating box 3 updates ONLY box 3 (not box 1 or node 2).
        let mut b = NxcbBuilder::new();
        b.set_number(ObjectRef::Id(3), PROP_NODE_X, 200.0);
        let r = scene.apply_command_buffer(&b.finish()).expect("move x");
        assert_eq!(r.written, 1);
        let partial = scene.advance(1.0 / 60.0);
        assert_eq!(partial.transforms_updated, 1);

        // Putting box 1 asleep skips updates until woken.
        assert!(scene.set_sleep(ObjectRef::Id(1), true));
        let mut b = NxcbBuilder::new();
        b.set_number(ObjectRef::Id(1), PROP_NODE_X, 50.0);
        scene
            .apply_command_buffer(&b.finish())
            .expect("edit sleeping");
        let sleeping = scene.advance(1.0 / 60.0);
        assert_eq!(sleeping.transforms_updated, 0);
        assert_eq!(scene.transforms.world(n2)[4], 15.0);

        // Waking refreshes box 1 + descendant node 2.
        assert!(scene.set_sleep(ObjectRef::Id(1), false));
        let woken = scene.advance(1.0 / 60.0);
        assert_eq!(woken.transforms_updated, 2);
        assert_eq!(scene.transforms.world(n2)[4], 55.0);
    }

    #[test]
    fn rejects_malformed_nxcb_buffers() {
        let mut scene = Scene::new();
        let err = scene.apply_command_buffer(b"NOPE").unwrap_err();
        assert!(matches!(
            err,
            ApplyError::Decode(DecodeError {
                offset: 0,
                command: None,
                problem: DecodeProblem::TooShort { length: 4 }
            })
        ));
    }

    #[test]
    fn css_flexbox_layout_and_incremental_swap() {
        use nux_kernels::css_layout::keys;

        let mut scene = Scene::with_size(400.0, 800.0);
        scene.set_root_css_property(keys::DISPLAY, BorrowedValue::Unsigned(1)); // Flex
        scene.set_root_css_property(keys::FLEX_DIRECTION, BorrowedValue::Unsigned(2)); // Column

        // List container with padding=12, row_gap=8, width=100%, border-box + 3 fixed-height rows.
        let mut b = NxcbBuilder::new();
        b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT), None)
            .create(2, keys::LAYOUT_CSS_STYLE, Some(ObjectRef::Id(1)), None)
            .set_unsigned(ObjectRef::Id(2), keys::DISPLAY, 1) // Flex
            .set_unsigned(ObjectRef::Id(2), keys::BOX_SIZING, 1) // BorderBox
            .set_unsigned(ObjectRef::Id(2), keys::FLEX_DIRECTION, 2) // Column
            .set_unsigned(ObjectRef::Id(2), keys::WIDTH_KIND, 1)
            .set_number(ObjectRef::Id(2), keys::WIDTH_KIND + 2, 100.0) // 100%
            .set_number(ObjectRef::Id(2), keys::PADDING_TOP, 12.0)
            .set_number(ObjectRef::Id(2), keys::PADDING_TOP + 2, 12.0)
            .set_number(ObjectRef::Id(2), keys::PADDING_TOP + 4, 12.0)
            .set_number(ObjectRef::Id(2), keys::PADDING_TOP + 6, 12.0)
            .set_number(ObjectRef::Id(2), keys::ROW_GAP, 8.0);

        // Rows 10, 20, 30 with equal height 50px.
        let mut after: Option<ObjectRef> = None;
        for row_id in [10u64, 20, 30] {
            let css_id = row_id + 1;
            b.create(row_id, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Id(1)), after)
                .create(
                    css_id,
                    keys::LAYOUT_CSS_STYLE,
                    Some(ObjectRef::Id(row_id)),
                    None,
                )
                .set_unsigned(ObjectRef::Id(css_id), keys::DISPLAY, 1)
                .set_unsigned(ObjectRef::Id(css_id), keys::HEIGHT_KIND, 1)
                .set_number(ObjectRef::Id(css_id), keys::HEIGHT_KIND + 1, 50.0);
            after = Some(ObjectRef::Id(row_id));
        }

        scene.apply_command_buffer(&b.finish()).expect("build list");
        let stats = scene.advance(1.0 / 60.0);
        assert!(stats.layout.taffy_ran);

        let r10 = scene.layout_rect(ObjectRef::Id(10)).expect("r10");
        let r20 = scene.layout_rect(ObjectRef::Id(20)).expect("r20");
        let r30 = scene.layout_rect(ObjectRef::Id(30)).expect("r30");
        assert_eq!(
            r10,
            LayoutRect {
                x: 12.0,
                y: 12.0,
                width: 376.0,
                height: 50.0
            }
        );
        assert_eq!(
            r20,
            LayoutRect {
                x: 12.0,
                y: 70.0,
                width: 376.0,
                height: 50.0
            }
        );
        assert_eq!(
            r30,
            LayoutRect {
                x: 12.0,
                y: 128.0,
                width: 376.0,
                height: 50.0
            }
        );

        // World transform picks up layout (x, y) automatically.
        let idx30 = scene.resolve_ref(ObjectRef::Id(30)).expect("idx30");
        assert_eq!(scene.transforms.world(idx30)[4], 12.0);
        assert_eq!(scene.transforms.world(idx30)[5], 128.0);

        // Idle frame skips Taffy completely.
        let idle = scene.advance(1.0 / 60.0);
        assert!(!idle.layout.taffy_ran);
        assert_eq!(idle.transforms_updated, 0);

        // Swap row 10 and row 30 -> only 1 container children sync, 0 style syncs, 2 changed rects!
        let mut swap = NxcbBuilder::new();
        swap.move_element(ObjectRef::Id(30), ObjectRef::Id(1), None)
            .move_element(ObjectRef::Id(10), ObjectRef::Id(1), Some(ObjectRef::Id(20)));
        scene.apply_command_buffer(&swap.finish()).expect("swap");
        let s = scene.advance(1.0 / 60.0);
        assert!(s.layout.taffy_ran);
        assert_eq!(s.layout.styles_synced, 0);
        assert_eq!(s.layout.children_synced, 1);
        assert_eq!(s.layout.rects_changed, 2);
        assert_eq!(s.transforms_updated, 2);

        assert_eq!(scene.layout_rect(ObjectRef::Id(30)).expect("r30").y, 12.0);
        assert_eq!(scene.layout_rect(ObjectRef::Id(20)).expect("r20").y, 70.0);
        assert_eq!(scene.layout_rect(ObjectRef::Id(10)).expect("r10").y, 128.0);
    }

    #[test]
    fn draw_shapes_rebuilds_only_dirty_and_skips_sleeping() {
        use crate::shape::{
            PROP_PATH_HEIGHT, PROP_PATH_WIDTH, PROP_RECT_CORNER_TL, PROP_SOLID_COLOR_VALUE,
            TYPE_ELLIPSE, TYPE_FILL, TYPE_RECTANGLE, TYPE_SHAPE, TYPE_SOLID_COLOR,
        };
        use nuxie_render_api::RecordingFactory;

        let mut scene = Scene::with_size(200.0, 200.0);
        let mut b = NxcbBuilder::new();
        b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT), None)
            .create(2, TYPE_SHAPE, Some(ObjectRef::Id(1)), None)
            .create(3, TYPE_RECTANGLE, Some(ObjectRef::Id(2)), None)
            .set_number(ObjectRef::Id(3), PROP_PATH_WIDTH, 80.0)
            .set_number(ObjectRef::Id(3), PROP_PATH_HEIGHT, 40.0)
            .set_number(ObjectRef::Id(3), PROP_RECT_CORNER_TL, 6.0)
            .create(4, TYPE_FILL, Some(ObjectRef::Id(2)), None)
            .create(5, TYPE_SOLID_COLOR, Some(ObjectRef::Id(4)), None)
            .set_color(ObjectRef::Id(5), PROP_SOLID_COLOR_VALUE, 0xFFFF_0000)
            .create(6, TYPE_LAYOUT_COMPONENT, Some(ROOT), Some(ObjectRef::Id(1)))
            .create(7, TYPE_SHAPE, Some(ObjectRef::Id(6)), None)
            .create(8, TYPE_ELLIPSE, Some(ObjectRef::Id(7)), None)
            .set_number(ObjectRef::Id(8), PROP_PATH_WIDTH, 30.0)
            .set_number(ObjectRef::Id(8), PROP_PATH_HEIGHT, 30.0)
            .create(9, TYPE_FILL, Some(ObjectRef::Id(7)), None)
            .create(10, TYPE_SOLID_COLOR, Some(ObjectRef::Id(9)), None)
            .set_color(ObjectRef::Id(10), PROP_SOLID_COLOR_VALUE, 0xFF00_FF00);
        scene.apply_command_buffer(&b.finish()).expect("build");
        scene.advance(1.0 / 60.0);

        let mut factory = RecordingFactory::new();
        let mut renderer = factory.make_renderer();
        let s1 = scene.draw(&mut renderer, &mut factory);
        assert_eq!(s1.shapes.shapes_rebuilt, 2);
        assert_eq!(s1.shapes.paints_synced, 2);
        assert_eq!(s1.draw.ctxs_rebuilt, 1);
        assert_eq!(s1.draw.shapes_drawn, 2);

        // Second draw with no changes rebuilds 0 shapes, 0 paints, 0 stacking contexts!
        let s2 = scene.draw(&mut renderer, &mut factory);
        assert_eq!(s2.shapes.shapes_rebuilt, 0);
        assert_eq!(s2.shapes.paints_synced, 0);
        assert_eq!(s2.draw.ctxs_rebuilt, 0);
        assert_eq!(s2.draw.shapes_drawn, 2);

        // Editing color on shape 1 syncs ONLY 1 paint and rebuilds 0 shapes & 0 contexts!
        let mut b = NxcbBuilder::new();
        b.set_color(ObjectRef::Id(5), PROP_SOLID_COLOR_VALUE, 0xFF00_00FF);
        scene.apply_command_buffer(&b.finish()).expect("recolor");
        let s3 = scene.draw(&mut renderer, &mut factory);
        assert_eq!(s3.shapes.shapes_rebuilt, 0);
        assert_eq!(s3.shapes.paints_synced, 1);
        assert_eq!(s3.draw.ctxs_rebuilt, 0);
        assert_eq!(s3.draw.shapes_drawn, 2);

        // Putting box 6 asleep skips shape 7 at draw time!
        assert!(scene.set_sleep(ObjectRef::Id(6), true));
        let s4 = scene.draw(&mut renderer, &mut factory);
        assert_eq!(s4.draw.shapes_drawn, 1);
    }
}
