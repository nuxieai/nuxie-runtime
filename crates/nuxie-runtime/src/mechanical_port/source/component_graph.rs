//! Data-oriented scheduling state for one initialized Artboard.
//!
//! Upstream keeps Component::m_Dirt, the dependents list and the onDirty hook
//! on each heap object and walks them through pointers. Here the graph members'
//! dirt, their dependents (by graph order) and their onDirty/update dispatch
//! live in dense arrays indexed by graph order. The edges are fixed once
//! Artboard::initialize has sorted them, so the arrays are built once per
//! sort. The addDirt cascade and the updateComponents walk run over these
//! arrays and only touch a component's payload when its type has real onDirty
//! or update work.
//!
//! Our layer (UNIV-7604): `Artboard::rebuild_derived_lists` sorts a live
//! instance again and builds a new graph, which every member binds to in
//! place of the old one.
//!
//! Members are the dependency order's entries except the Artboard root, whose
//! dirt shares a cell with its scheduling bits, and occurrences outside the
//! order (DrawTargets, cycle remnants); those keep the occurrence-handle path.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::mechanical_port::source::{
    artboard::RuntimeArtboardDirtyHandle,
    bones::{bone::Bone, root_bone::RootBone, skin::Skin},
    component::{ComponentOccurrenceHandle, DirtyHandler},
    component_dirt::ComponentDirt,
    core::CoreHandle,
    core::CoreObject,
    node::Node as NodeObject,
    shapes::{path_cells::PathCells, shape::Shape, shape_cells::ShapeCells},
    world_transform_component::{PlainTransform, TransformCells, Translation},
};
use std::any::Any;

type UpdateHandler = fn(&CoreHandle, ComponentDirt) -> bool;

/// Where a member's dirt lives and what its onDirty runs. Types whose
/// dirt-phase state lives outside the component carry the cells it runs on.
enum OnDirty {
    /// The root or another occurrence whose dirt lives outside the graph.
    Outside,
    /// An authored Component whose onDirty is Component's empty default.
    Noop,
    /// An authored Component whose onDirty runs after the payload borrow.
    Handler(DirtyHandler),
    /// An authored Component whose onDirty runs inside the payload borrow.
    Receiver,
    /// Path::onDirty, on the path's cells.
    Path(Rc<PathCells>),
    /// A Skin of a PointsPath: Skin::onDirty marks that path dirty.
    SkinnedPath(CoreHandle, Rc<PathCells>),
    /// A PathComposer, through the cells it shares with its Shape.
    Composer(Rc<ShapeCells>),
    /// Another runtime helper (a TextVariationHelper, or a composer whose
    /// Shape no longer holds it).
    Helper,
}

impl OnDirty {
    #[inline]
    fn is_outside(&self) -> bool {
        matches!(self, Self::Outside)
    }

    /// A runtime helper, whose liveness is its owner's.
    #[inline]
    fn is_helper(&self) -> bool {
        matches!(self, Self::Composer(_) | Self::Helper)
    }
}

/// How an authored member updates, so the update walk reads only the column
/// that member needs.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Update {
    // The transform cells kernel (`transforms`).
    Transform,
    // A registered handler (`update`).
    Handler,
    // The receiver's own component_update.
    Receiver,
}

/// Everything a cascade step and its onDirty read, in one record.
struct Node {
    dirt: Cell<ComponentDirt>,
    // Cleared when an authored member's occurrence retires.
    alive: Cell<bool>,
    update: Cell<Update>,
    // Component::m_collapsedRunSkip: the length of the collapsed run starting
    // here, as markCollapsedRuns last measured it.
    collapsed_run_skip: Cell<u16>,
    dependents_start: Cell<u32>,
    dependents_end: Cell<u32>,
    on_dirty: OnDirty,
}

/// Dependents are graph orders; this bit marks an index into `outside`
/// (occurrences that are not graph members, such as DrawTargets).
const OUTSIDE_DEPENDENT: u32 = 1 << 31;

/// High bit on `Node::dependents_start` marks that this node's dependent slice
/// lives in `GraphEdits::extra_dependents[start & !EXTRA_DEP_TAG]` rather than
/// `ComponentGraph::dependents`.
const EXTRA_DEP_TAG: u32 = 1 << 31;

impl Node {
    #[inline(always)]
    fn has_dependents(&self) -> bool {
        let start = self.dependents_start.get();
        let end = self.dependents_end.get();
        if (start & EXTRA_DEP_TAG) != 0 {
            end != 0
        } else {
            start != end
        }
    }
}

struct ExtraNodeMeta {
    update: Option<UpdateHandler>,
    transform: Option<PlainTransform>,
    occurrence: ComponentOccurrenceHandle,
}

/// Incremental mutation state for a `ComponentGraph` edited by commands
/// (UNIV-8216). Never allocated for a Rive-made file without incremental
/// command updates.
struct GraphEdits {
    extra_pages: Vec<Rc<[Node]>>,
    extra_loc: Vec<(u32, u32)>,
    extra_meta: Vec<Option<ExtraNodeMeta>>,
    retired_count: usize,
    extra_dependents: Vec<Rc<[u32]>>,
    walk_order: Vec<u32>,
    /// Per-slot `PlainTransform` overrides for base slots moved across parents.
    transform_overrides: HashMap<u32, Option<PlainTransform>>,
    /// Per-slot `MeasuredHosts` bindings for extra slots and cross-parent moved
    /// base slots. Host IDs `>= base_hosts_len` index `extra_hosts`.
    extra_member_host: HashMap<u32, u32>,
    extra_hosts: Vec<(CoreHandle, CoreHandle)>,
    extra_pending: Vec<Cell<bool>>,
    extra_host_index: HashMap<CoreHandle, u32>,
    extra_queue: Vec<u32>,
}

/// Cascade levels walked on the stack before the cascade recurses.
const CASCADE_DEPTH: usize = 16;

/// Artboard::onComponentDirty notifications from members without onDirty
/// work, held while no other code runs: nothing can observe the Artboard
/// between them, so they apply as one batch before the next call out.
struct PendingNotifications {
    count: u32,
    lowest_order: u32,
}

impl PendingNotifications {
    const NONE: Self = Self {
        count: 0,
        lowest_order: u32::MAX,
    };

    #[inline]
    fn add(&mut self, order: u32) {
        self.count += 1;
        self.lowest_order = self.lowest_order.min(order);
    }

    #[inline]
    fn flush(&mut self, artboard: &RuntimeArtboardDirtyHandle) {
        if self.count != 0 {
            artboard.on_components_dirty(self.count, self.lowest_order);
            *self = Self::NONE;
        }
    }
}

/// A transform input that a plain transform member's generated setter writes
/// to its TransformCells.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TransformInput {
    NodeX,
    NodeY,
    RootBoneX,
    RootBoneY,
    Rotation,
    ScaleX,
    ScaleY,
    Opacity,
}

impl TransformInput {
    #[inline]
    fn from_key(property_key: i32) -> Option<Self> {
        use crate::mechanical_port::source::generated::{
            bones::root_bone_base::RootBoneBase, node_base::NodeBase,
            transform_component_base::TransformComponentBase,
            world_transform_component_base::WorldTransformComponentBase,
        };
        let key = u16::try_from(property_key).ok()?;
        Some(match key {
            NodeBase::X_PROPERTY_KEY => Self::NodeX,
            NodeBase::Y_PROPERTY_KEY => Self::NodeY,
            RootBoneBase::X_PROPERTY_KEY => Self::RootBoneX,
            RootBoneBase::Y_PROPERTY_KEY => Self::RootBoneY,
            TransformComponentBase::ROTATION_PROPERTY_KEY => Self::Rotation,
            TransformComponentBase::SCALE_X_PROPERTY_KEY => Self::ScaleX,
            TransformComponentBase::SCALE_Y_PROPERTY_KEY => Self::ScaleY,
            WorldTransformComponentBase::OPACITY_PROPERTY_KEY => Self::Opacity,
            _ => return None,
        })
    }

    /// This input's cell accessors on a member updated by `kernel`, if the
    /// member's type has the property. Node (and Shape) own x/y under
    /// NodeBase's keys, a RootBone under its own; a Bone has no position.
    #[inline]
    fn accessors(
        self,
        kernel: &PlainTransform,
    ) -> Option<(fn(&TransformCells) -> f32, fn(&TransformCells, f32))> {
        let owns_position =
            |node: bool| kernel.translation == Translation::Own && kernel.node == node;
        Some(match self {
            Self::NodeX if owns_position(true) => (TransformCells::x, TransformCells::set_x),
            Self::NodeY if owns_position(true) => (TransformCells::y, TransformCells::set_y),
            Self::RootBoneX if owns_position(false) => (TransformCells::x, TransformCells::set_x),
            Self::RootBoneY if owns_position(false) => (TransformCells::y, TransformCells::set_y),
            Self::Rotation => (TransformCells::rotation, TransformCells::set_rotation),
            Self::ScaleX => (TransformCells::scale_x, TransformCells::set_scale_x),
            Self::ScaleY => (TransformCells::scale_y, TransformCells::set_scale_y),
            Self::Opacity => (TransformCells::opacity, TransformCells::set_opacity),
            _ => return None,
        })
    }
}

pub(crate) struct ComponentGraph {
    // Shared with each member's DirtBinding so Components read their own
    // dirt directly.
    nodes: Rc<[Node]>,
    dependents: Box<[u32]>,
    // Cold, per member: only real update work and fallbacks read these.
    update: Box<[Option<UpdateHandler>]>,
    // Members whose update runs entirely on transform cells.
    transforms: Box<[Option<PlainTransform>]>,
    occurrences: Box<[ComponentOccurrenceHandle]>,
    outside: Box<[ComponentOccurrenceHandle]>,
    artboard: RuntimeArtboardDirtyHandle,
    measured: MeasuredHosts,
    // Set when incremental command edits are active; false for all Rive-made
    // files and freshly built graphs so hot loops skip `edits` entirely.
    has_edits: Cell<bool>,
    // Active slot during `update_components_edited` so `notify_artboard` can
    // detect a dirtied predecessor without renumbering `graph_order`.
    walking_slot: Cell<Option<u32>>,
    walk_restarted: Cell<bool>,
    edits: RefCell<Option<Box<GraphEdits>>>,
}

/// The dirt whose update recomputes something a layout box can measure as
/// natural size: a local transform, a path or its vertices, an n-slice.
const MEASURED_INPUTS: ComponentDirt = ComponentDirt(
    ComponentDirt::TRANSFORM.0
        | ComponentDirt::PATH.0
        | ComponentDirt::VERTICES.0
        | ComponentDirt::N_SLICER.0,
);
const NO_HOST: u32 = u32::MAX;

/// For each member below a layout box, the box's child that contains it: the
/// host whose natural size the box measures (UNIV-4844). Fixed with the
/// graph's edges; whether the box measures drawing content stays live.
struct MeasuredHosts {
    member_host: Box<[u32]>,
    // (box, host) for each distinct host.
    hosts: Box<[(CoreHandle, CoreHandle)]>,
    pending: Box<[Cell<bool>]>,
    queue: RefCell<Vec<u32>>,
    // Content outside the dependency order (joysticks) queued by handle.
    outside: RefCell<Vec<CoreHandle>>,
}

impl MeasuredHosts {
    /// The box's child that contains `handle` (or is it), with that box: the
    /// nearest LayoutComponent ancestor. A box's own transform is layout's
    /// output, not its content.
    fn host_of(handle: &CoreHandle) -> Option<(CoreHandle, CoreHandle)> {
        use crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase;
        if handle.is_type_of(LayoutComponentBase::TYPE_KEY) {
            return None;
        }
        let mut child = handle.clone();
        let mut parent = handle
            .with(|object| object.component_parent_handle())
            .flatten();
        while let Some(current) = parent {
            if current.is_type_of(LayoutComponentBase::TYPE_KEY) {
                return Some((current, child));
            }
            parent = current
                .with(|object| object.component_parent_handle())
                .flatten();
            child = current;
        }
        None
    }

    fn build(root: &CoreHandle, order: &[ComponentOccurrenceHandle]) -> Self {
        let mut index = std::collections::HashMap::<CoreHandle, u32>::new();
        let mut hosts = Vec::new();
        let member_host = order
            .iter()
            .map(|occurrence| {
                let ComponentOccurrenceHandle::Authored(handle) = occurrence else {
                    return NO_HOST;
                };
                if handle == root {
                    return NO_HOST;
                }
                let Some((owner, host)) = Self::host_of(handle) else {
                    return NO_HOST;
                };
                *index.entry(host.clone()).or_insert_with(|| {
                    hosts.push((owner, host));
                    hosts.len() as u32 - 1
                })
            })
            .collect();
        Self {
            member_host,
            pending: (0..hosts.len()).map(|_| Cell::new(false)).collect(),
            hosts: hosts.into_boxed_slice(),
            queue: RefCell::new(Vec::new()),
            outside: RefCell::new(Vec::new()),
        }
    }

    /// Member `i` just updated with `dirt`: queue its host once per pass.
    #[inline]
    fn note(&self, i: usize, dirt: ComponentDirt) {
        if !dirt.intersects(MEASURED_INPUTS) {
            return;
        }
        let host = self.member_host[i];
        if host == NO_HOST || self.pending[host as usize].replace(true) {
            return;
        }
        self.queue.borrow_mut().push(host);
    }

    /// Compare each queued host's natural size with what its box measured.
    fn check(&self) {
        use crate::mechanical_port::source::layout_component::LayoutComponent;
        if !self.outside.borrow().is_empty() {
            let outside = std::mem::take(&mut *self.outside.borrow_mut());
            for changed in outside {
                if let Some((owner, host)) = Self::host_of(&changed) {
                    LayoutComponent::check_measured_host_occurrence(&owner, &host);
                }
            }
        }
        if self.queue.borrow().is_empty() {
            return;
        }
        let queue = std::mem::take(&mut *self.queue.borrow_mut());
        for host in queue {
            self.pending[host as usize].set(false);
            let (owner, host) = &self.hosts[host as usize];
            if owner.is_alive() && host.is_alive() {
                LayoutComponent::check_measured_host_occurrence(owner, host);
            }
        }
    }
}

impl ComponentGraph {
    /// Build from a sorted dependency order and bind every member's
    /// Component dirt to the graph, keeping its current bits.
    pub(crate) fn build(
        root: &CoreHandle,
        order: &[ComponentOccurrenceHandle],
        artboard: RuntimeArtboardDirtyHandle,
    ) -> Rc<Self> {
        let mut on_dirty = Vec::with_capacity(order.len());
        let mut transforms = Vec::with_capacity(order.len());
        let mut update = Vec::with_capacity(order.len());
        let mut dirt = Vec::with_capacity(order.len());
        for occurrence in order {
            transforms.push(match occurrence {
                ComponentOccurrenceHandle::Authored(handle) if handle != root => {
                    handle.with(plain_transform).flatten()
                }
                _ => None,
            });
            let (member_on_dirty, update_handler) = match occurrence {
                ComponentOccurrenceHandle::Authored(handle) if handle == root => {
                    (OnDirty::Outside, None)
                }
                ComponentOccurrenceHandle::Authored(handle) => handle
                    .with(|object| {
                        let update_handler = object.component_update_handler();
                        let actual: &dyn Any = object;
                        let member_on_dirty = if let Some(path) = object.as_path() {
                            // Every Path type runs Path::onDirty.
                            OnDirty::Path(Rc::clone(path.cells()))
                        } else if let Some((path, cells)) = actual
                            .downcast_ref::<Skin>()
                            .and_then(Skin::skinned_path_cells)
                        {
                            OnDirty::SkinnedPath(path, cells)
                        } else if let Some(handler) = object.component_on_dirty_handler() {
                            OnDirty::Handler(handler)
                        } else if object.component_on_dirty_is_noop() {
                            OnDirty::Noop
                        } else {
                            OnDirty::Receiver
                        };
                        (member_on_dirty, update_handler)
                    })
                    .unwrap_or((OnDirty::Outside, None)),
                ComponentOccurrenceHandle::PathComposer(composer) => (
                    composer.upgrade().map_or(OnDirty::Helper, |composer| {
                        OnDirty::Composer(Rc::clone(composer.borrow().cells_ref()))
                    }),
                    None,
                ),
                ComponentOccurrenceHandle::TextVariationHelper(_) => (OnDirty::Helper, None),
            };
            on_dirty.push(member_on_dirty);
            update.push(update_handler);
            dirt.push(
                occurrence
                    .with_component(|component| component.dirt())
                    .unwrap_or(ComponentDirt::NONE),
            );
        }
        let is_outside: Vec<bool> = on_dirty.iter().map(OnDirty::is_outside).collect();
        // Graph order is the dependency-order index for every member.
        let member_index = |occurrence: &ComponentOccurrenceHandle| -> Option<u32> {
            let index = occurrence
                .with_component(|component| component.graph_order())
                .filter(|&value| value != u32::MAX)?;
            (order.get(index as usize) == Some(occurrence) && !is_outside[index as usize])
                .then_some(index)
        };
        let mut nodes = Vec::with_capacity(order.len());
        let mut dependents = Vec::new();
        let mut outside = Vec::new();
        let mut on_dirty = on_dirty.into_iter();
        for (index, occurrence) in order.iter().enumerate() {
            let start = dependents.len() as u32;
            for dependent in occurrence
                .with_component(|component| component.dependents_snapshot())
                .unwrap_or_default()
                .iter()
            {
                dependents.push(match member_index(dependent) {
                    Some(member) => member,
                    None => {
                        outside.push(dependent.clone());
                        (outside.len() as u32 - 1) | OUTSIDE_DEPENDENT
                    }
                });
            }
            nodes.push(Node {
                dirt: Cell::new(dirt[index]),
                alive: Cell::new(true),
                on_dirty: on_dirty.next().expect("one onDirty per member"),
                update: Cell::new(if transforms[index].is_some() {
                    Update::Transform
                } else if update[index].is_some() {
                    Update::Handler
                } else {
                    Update::Receiver
                }),
                collapsed_run_skip: Cell::new(0),
                dependents_start: Cell::new(start),
                dependents_end: Cell::new(dependents.len() as u32),
            });
        }
        let graph = Rc::new(Self {
            nodes: Rc::from(nodes),
            dependents: dependents.into_boxed_slice(),
            update: update.into_boxed_slice(),
            transforms: transforms.into_boxed_slice(),
            occurrences: order.to_vec().into_boxed_slice(),
            outside: outside.into_boxed_slice(),
            artboard,
            measured: MeasuredHosts::build(root, order),
            has_edits: Cell::new(false),
            walking_slot: Cell::new(None),
            walk_restarted: Cell::new(false),
            edits: RefCell::new(None),
        });
        for (index, occurrence) in order.iter().enumerate() {
            if graph.nodes[index].on_dirty.is_outside() {
                continue;
            }
            occurrence.with_component_mut(|component| {
                component.bind_graph_dirt(Rc::clone(&graph), index as u32)
            });
            if let ComponentOccurrenceHandle::Authored(handle) = occurrence {
                handle.bind_component_graph(Rc::clone(&graph));
            }
        }
        // The nodes start with no collapsed-run skips: the first pass marks
        // them, whatever an earlier walk measured.
        graph.artboard.collapse_changed();
        graph
    }

    /// `changed` is outside the dependency order but holds content a layout
    /// box may measure; check it at the end of the next update step.
    pub(crate) fn queue_measured_content(&self, changed: CoreHandle) {
        let mut outside = self.measured.outside.borrow_mut();
        if !outside.contains(&changed) {
            outside.push(changed);
        }
    }

    /// What the next measured-content check would compare, by handle: the
    /// content queued from outside the order, then the hosts members queued.
    /// Our layer (UNIV-7604): a rebuild hands these to the graph it builds.
    pub(crate) fn pending_measured_content(&self) -> Vec<CoreHandle> {
        let measured = &self.measured;
        let mut pending = measured.outside.borrow().clone();
        pending.extend(
            measured
                .queue
                .borrow()
                .iter()
                .map(|&host| measured.hosts[host as usize].1.clone()),
        );
        if self.has_edits.get() {
            let edits = self.edits.borrow();
            if let Some(edits) = edits.as_deref() {
                for &host in &edits.extra_queue {
                    pending.push(edits.extra_hosts[host as usize].1.clone());
                }
            }
        }
        pending
    }

    /// Whether retired slots have grown large enough that a full rebuild
    /// should compact the graph.
    pub(crate) fn needs_compaction(&self) -> bool {
        if !self.has_edits.get() {
            return false;
        }
        let edits = self.edits.borrow();
        let Some(edits) = edits.as_deref() else {
            return false;
        };
        let total = self.nodes.len() + edits.extra_loc.len();
        edits.retired_count > 1024 && edits.retired_count * 2 > total
    }

    /// Lazily allocate `GraphEdits` on the first incremental edit.
    pub(crate) fn ensure_edits(&self) {
        if self.has_edits.get() {
            return;
        }
        let base_len = self.nodes.len();
        *self.edits.borrow_mut() = Some(Box::new(GraphEdits {
            extra_pages: Vec::new(),
            extra_loc: Vec::new(),
            extra_meta: Vec::new(),
            retired_count: 0,
            extra_dependents: Vec::new(),
            walk_order: (0..base_len as u32).collect(),
            transform_overrides: HashMap::new(),
            extra_member_host: HashMap::new(),
            extra_hosts: Vec::new(),
            extra_pending: Vec::new(),
            extra_host_index: HashMap::new(),
            extra_queue: Vec::new(),
        }));
        self.has_edits.set(true);
    }

    /// Resolve the live slot ID for `occurrence`, if it belongs to this graph.
    pub(crate) fn slot_of_occurrence(&self, occurrence: &ComponentOccurrenceHandle) -> Option<u32> {
        let slot = occurrence
            .with_component(|component| component.graph_order())
            .filter(|&value| value != u32::MAX)?;
        if (slot as usize) < self.nodes.len() {
            let matches = &self.occurrences[slot as usize] == occurrence
                && (self.nodes[slot as usize].on_dirty.is_outside()
                    || self.nodes[slot as usize].alive.get());
            return matches.then_some(slot);
        }
        if !self.has_edits.get() {
            return None;
        }
        let extra_idx = slot as usize - self.nodes.len();
        let edits = self.edits.borrow();
        let edits = edits.as_deref()?;
        let meta = edits.extra_meta.get(extra_idx)?.as_ref()?;
        (&meta.occurrence == occurrence).then_some(slot)
    }

    /// Read `(page, local_index)` for any valid slot (base or extra).
    fn node_page(&self, slot: u32) -> Option<(Rc<[Node]>, usize)> {
        if (slot as usize) < self.nodes.len() {
            return Some((Rc::clone(&self.nodes), slot as usize));
        }
        if !self.has_edits.get() {
            return None;
        }
        let extra_idx = slot as usize - self.nodes.len();
        let edits = self.edits.borrow();
        let edits = edits.as_deref()?;
        let &(page_idx, local_idx) = edits.extra_loc.get(extra_idx)?;
        Some((
            Rc::clone(&edits.extra_pages[page_idx as usize]),
            local_idx as usize,
        ))
    }

    /// Clone the occurrence handle for any live slot (base or extra).
    fn occurrence_at(&self, slot: u32) -> Option<ComponentOccurrenceHandle> {
        if (slot as usize) < self.nodes.len() {
            return Some(self.occurrences[slot as usize].clone());
        }
        if !self.has_edits.get() {
            return None;
        }
        let extra_idx = slot as usize - self.nodes.len();
        let edits = self.edits.borrow();
        let edits = edits.as_deref()?;
        edits
            .extra_meta
            .get(extra_idx)?
            .as_ref()
            .map(|meta| meta.occurrence.clone())
    }

    fn classify_occurrence(
        root: &CoreHandle,
        occurrence: &ComponentOccurrenceHandle,
    ) -> (
        OnDirty,
        Option<UpdateHandler>,
        Option<PlainTransform>,
        ComponentDirt,
    ) {
        let transform = match occurrence {
            ComponentOccurrenceHandle::Authored(handle) if handle != root => {
                handle.with(plain_transform).flatten()
            }
            _ => None,
        };
        let (member_on_dirty, update_handler) = match occurrence {
            ComponentOccurrenceHandle::Authored(handle) if handle == root => {
                (OnDirty::Outside, None)
            }
            ComponentOccurrenceHandle::Authored(handle) => handle
                .with(|object| {
                    let update_handler = object.component_update_handler();
                    let actual: &dyn Any = object;
                    let member_on_dirty = if let Some(path) = object.as_path() {
                        OnDirty::Path(Rc::clone(path.cells()))
                    } else if let Some((path, cells)) = actual
                        .downcast_ref::<Skin>()
                        .and_then(Skin::skinned_path_cells)
                    {
                        OnDirty::SkinnedPath(path, cells)
                    } else if let Some(handler) = object.component_on_dirty_handler() {
                        OnDirty::Handler(handler)
                    } else if object.component_on_dirty_is_noop() {
                        OnDirty::Noop
                    } else {
                        OnDirty::Receiver
                    };
                    (member_on_dirty, update_handler)
                })
                .unwrap_or((OnDirty::Outside, None)),
            ComponentOccurrenceHandle::PathComposer(composer) => (
                composer.upgrade().map_or(OnDirty::Helper, |composer| {
                    OnDirty::Composer(Rc::clone(composer.borrow().cells_ref()))
                }),
                None,
            ),
            ComponentOccurrenceHandle::TextVariationHelper(_) => (OnDirty::Helper, None),
        };
        let dirt = occurrence
            .with_component(|component| component.dirt())
            .unwrap_or(ComponentDirt::NONE);
        (member_on_dirty, update_handler, transform, dirt)
    }

    /// Allocate new extra slots for a created dependency-order subtree slice,
    /// wire internal dependent edges within `slice`, register `MeasuredHosts`,
    /// and bind each member's `DirtBinding` and `CoreHandle::component_graph`.
    pub(crate) fn add_subtree_nodes(
        self: &Rc<Self>,
        root: &CoreHandle,
        slice: &[ComponentOccurrenceHandle],
    ) -> Vec<u32> {
        if slice.is_empty() {
            return Vec::new();
        }
        self.ensure_edits();
        let base_len = self.nodes.len() as u32;
        let first_slot = {
            let edits = self.edits.borrow();
            base_len + edits.as_deref().expect("initialized").extra_loc.len() as u32
        };
        let mut slots = Vec::with_capacity(slice.len());
        let mut local_slot_of: HashMap<ComponentOccurrenceHandle, u32> =
            HashMap::with_capacity(slice.len());
        for (offset, occ) in slice.iter().enumerate() {
            let slot = first_slot + offset as u32;
            slots.push(slot);
            local_slot_of.insert(occ.clone(), slot);
        }

        let mut new_nodes = Vec::with_capacity(slice.len());
        let mut new_meta = Vec::with_capacity(slice.len());
        let mut new_deps: Vec<Option<Rc<[u32]>>> = Vec::with_capacity(slice.len());
        let mut new_measured: Vec<(u32, CoreHandle, CoreHandle)> = Vec::new();
        for (offset, occ) in slice.iter().enumerate() {
            let slot = slots[offset];
            let (on_dirty, update_handler, transform, dirt) = Self::classify_occurrence(root, occ);
            let update_kind = if transform.is_some() {
                Update::Transform
            } else if update_handler.is_some() {
                Update::Handler
            } else {
                Update::Receiver
            };
            let dep_list: Vec<u32> = occ
                .with_component(|component| component.dependents_snapshot())
                .unwrap_or_default()
                .iter()
                .filter_map(|dep| local_slot_of.get(dep).copied())
                .collect();
            let deps_rc = if dep_list.is_empty() {
                None
            } else {
                Some(Rc::<[u32]>::from(dep_list))
            };
            new_deps.push(deps_rc);
            new_nodes.push(Node {
                dirt: Cell::new(dirt),
                alive: Cell::new(true),
                update: Cell::new(update_kind),
                collapsed_run_skip: Cell::new(0),
                dependents_start: Cell::new(0),
                dependents_end: Cell::new(0),
                on_dirty,
            });
            if let ComponentOccurrenceHandle::Authored(handle) = occ
                && handle != root
                && let Some((owner, host)) = MeasuredHosts::host_of(handle)
            {
                new_measured.push((slot, owner, host));
            }
            new_meta.push(Some(ExtraNodeMeta {
                update: update_handler,
                transform,
                occurrence: occ.clone(),
            }));
        }

        let page: Rc<[Node]> = Rc::from(new_nodes);
        {
            let mut edits_ref = self.edits.borrow_mut();
            let edits = edits_ref.as_deref_mut().expect("initialized");
            let page_idx = edits.extra_pages.len() as u32;
            for (local_idx, deps_opt) in new_deps.into_iter().enumerate() {
                if let Some(deps_rc) = deps_opt {
                    let dep_idx = edits.extra_dependents.len() as u32;
                    let len = deps_rc.len() as u32;
                    edits.extra_dependents.push(deps_rc);
                    page[local_idx]
                        .dependents_start
                        .set(dep_idx | EXTRA_DEP_TAG);
                    page[local_idx].dependents_end.set(len);
                }
                edits.extra_loc.push((page_idx, local_idx as u32));
            }
            edits.extra_pages.push(Rc::clone(&page));
            edits.extra_meta.extend(new_meta);
            let base_hosts_len = self.measured.hosts.len() as u32;
            for (slot, owner, host) in new_measured {
                let host_id = *edits
                    .extra_host_index
                    .entry(host.clone())
                    .or_insert_with(|| {
                        let idx = edits.extra_hosts.len() as u32;
                        edits.extra_hosts.push((owner, host));
                        edits.extra_pending.push(Cell::new(false));
                        base_hosts_len + idx
                    });
                edits.extra_member_host.insert(slot, host_id);
            }
        }

        for (local_idx, occ) in slice.iter().enumerate() {
            let slot = slots[local_idx];
            if page[local_idx].on_dirty.is_outside() {
                continue;
            }
            occ.with_component_mut(|component| {
                component.set_graph_order(slot);
                component.bind_graph_dirt(Rc::clone(self), slot);
            });
            if let ComponentOccurrenceHandle::Authored(handle) = occ {
                handle.bind_component_graph(Rc::clone(self));
            }
        }
        slots
    }

    /// Mark dropped slots retired and release their extra metadata.
    pub(crate) fn retire_slots(&self, slots: &[u32]) {
        if slots.is_empty() {
            return;
        }
        self.ensure_edits();
        let base_len = self.nodes.len() as u32;
        let mut edits_ref = self.edits.borrow_mut();
        let edits = edits_ref.as_deref_mut().expect("initialized");
        for &slot in slots {
            if slot < base_len {
                self.nodes[slot as usize].alive.set(false);
                edits.transform_overrides.remove(&slot);
                edits.extra_member_host.remove(&slot);
            } else {
                let extra_idx = (slot - base_len) as usize;
                if let Some(&(page_idx, local_idx)) = edits.extra_loc.get(extra_idx) {
                    edits.extra_pages[page_idx as usize][local_idx as usize]
                        .alive
                        .set(false);
                }
                if let Some(meta) = edits.extra_meta.get_mut(extra_idx) {
                    *meta = None;
                }
                edits.extra_member_host.remove(&slot);
            }
            edits.retired_count += 1;
        }
    }

    /// Replace the graph-side dependent slice of `parent_slot` in place.
    pub(crate) fn update_node_dependents(
        &self,
        parent_slot: u32,
        deps: &[ComponentOccurrenceHandle],
    ) {
        self.ensure_edits();
        let mut dep_slots = Vec::with_capacity(deps.len());
        for dep in deps {
            if let Some(slot) = self.slot_of_occurrence(dep) {
                dep_slots.push(slot);
            }
        }
        let Some((page, local_idx)) = self.node_page(parent_slot) else {
            return;
        };
        let deps_rc: Rc<[u32]> = Rc::from(dep_slots);
        let len = deps_rc.len() as u32;
        let mut edits_ref = self.edits.borrow_mut();
        let edits = edits_ref.as_deref_mut().expect("initialized");
        let start = page[local_idx].dependents_start.get();
        if (start & EXTRA_DEP_TAG) != 0 {
            let tag = (start & !EXTRA_DEP_TAG) as usize;
            edits.extra_dependents[tag] = deps_rc;
            page[local_idx].dependents_end.set(len);
        } else {
            let tag = edits.extra_dependents.len() as u32;
            edits.extra_dependents.push(deps_rc);
            page[local_idx].dependents_start.set(tag | EXTRA_DEP_TAG);
            page[local_idx].dependents_end.set(len);
        }
    }

    /// Refresh `PlainTransform` and `MeasuredHosts` for a cross-parent moved
    /// subtree (not needed for same-parent reorders).
    pub(crate) fn refresh_moved_subtree(&self, root: &CoreHandle, element: &CoreHandle) {
        self.ensure_edits();
        let is_box = element.is_type_of(
            crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY,
        );
        // Walk `element` and any non-box descendants (transform parent and
        // measured host stop at the first LayoutComponent/TransformComponent).
        let mut stack = vec![element.clone()];
        let base_len = self.nodes.len() as u32;
        let base_hosts_len = self.measured.hosts.len() as u32;
        while let Some(node) = stack.pop() {
            let occ = ComponentOccurrenceHandle::Authored(node.clone());
            if let Some(slot) = self.slot_of_occurrence(&occ) {
                let new_transform = if &node != root {
                    node.with(plain_transform).flatten()
                } else {
                    None
                };
                let new_update_kind = if new_transform.is_some() {
                    Update::Transform
                } else if node
                    .with(|object| object.component_update_handler().is_some())
                    .unwrap_or(false)
                {
                    Update::Handler
                } else {
                    Update::Receiver
                };
                if let Some((page, local_idx)) = self.node_page(slot) {
                    page[local_idx].update.set(new_update_kind);
                }
                let measured_host = if &node != root {
                    MeasuredHosts::host_of(&node)
                } else {
                    None
                };
                let mut edits_ref = self.edits.borrow_mut();
                let edits = edits_ref.as_deref_mut().expect("initialized");
                if slot < base_len {
                    edits.transform_overrides.insert(slot, new_transform);
                } else if let Some(Some(meta)) =
                    edits.extra_meta.get_mut((slot - base_len) as usize)
                {
                    meta.transform = new_transform;
                }
                match measured_host {
                    Some((owner, host)) => {
                        let host_id =
                            *edits
                                .extra_host_index
                                .entry(host.clone())
                                .or_insert_with(|| {
                                    let idx = edits.extra_hosts.len() as u32;
                                    edits.extra_hosts.push((owner, host));
                                    edits.extra_pending.push(Cell::new(false));
                                    base_hosts_len + idx
                                });
                        edits.extra_member_host.insert(slot, host_id);
                    }
                    None => {
                        edits.extra_member_host.insert(slot, NO_HOST);
                    }
                }
            }
            if !is_box
                && !node.is_type_of(
                    crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY,
                )
            {
                if let Some(kids) = node
                    .with(|o| o.as_container_component().map(|c| c.children().to_vec()))
                    .flatten()
                {
                    stack.extend(kids);
                }
            }
        }
    }

    pub(crate) fn splice_walk_order(&self, pos: usize, new_slots: &[u32]) {
        self.ensure_edits();
        let mut edits_ref = self.edits.borrow_mut();
        let edits = edits_ref.as_deref_mut().expect("initialized");
        edits.walk_order.splice(pos..pos, new_slots.iter().copied());
    }

    pub(crate) fn drain_walk_order(&self, start: usize, end: usize) -> Vec<u32> {
        self.ensure_edits();
        let mut edits_ref = self.edits.borrow_mut();
        let edits = edits_ref.as_deref_mut().expect("initialized");
        edits.walk_order.drain(start..end).collect()
    }

    pub(crate) fn with_walk_order_mut<R>(&self, f: impl FnOnce(&mut Vec<u32>) -> R) -> R {
        self.ensure_edits();
        let mut edits_ref = self.edits.borrow_mut();
        let edits = edits_ref.as_deref_mut().expect("initialized");
        f(&mut edits.walk_order)
    }

    /// Member `i`'s Component dirt, wherever it lives (base graph only).
    #[inline(always)]
    fn member_dirt(&self, i: usize) -> ComponentDirt {
        let node = &self.nodes[i];
        if node.on_dirty.is_outside() {
            return self.outside_member_dirt(i);
        }
        node.dirt.get()
    }

    fn member_dirt_slot(&self, slot: u32) -> ComponentDirt {
        let Some((page, local_idx)) = self.node_page(slot) else {
            return ComponentDirt::NONE;
        };
        if page[local_idx].on_dirty.is_outside() {
            return self
                .occurrence_at(slot)
                .and_then(|occ| occ.with_component(|component| component.dirt()))
                .unwrap_or(ComponentDirt::NONE);
        }
        page[local_idx].dirt.get()
    }

    /// The dirt of an outside member (the Artboard root), which lives with its
    /// occurrence.
    #[cold]
    #[inline(never)]
    fn outside_member_dirt(&self, i: usize) -> ComponentDirt {
        self.occurrences[i]
            .with_component(|component| component.dirt())
            .unwrap_or(ComponentDirt::NONE)
    }

    /// The skip from a collapsed member at `index` to the end of its run of
    /// collapsed members, `run_end`.
    fn collapsed_run_skip(run_end: usize, index: usize) -> u16 {
        (run_end - index).min(u16::MAX as usize) as u16
    }

    /// Artboard::markCollapsedRuns: measure every collapsed run, matching the
    /// update walk's Collapsed dirt bit rather than virtual isCollapsed.
    fn mark_collapsed_runs(&self) {
        self.artboard.clear_collapsed_runs_dirty();
        let mut run_end = self.nodes.len();
        for (i, node) in self.nodes.iter().enumerate().rev() {
            if !self.member_dirt(i).contains(ComponentDirt::COLLAPSED) {
                run_end = i;
                continue;
            }
            node.collapsed_run_skip
                .set(Self::collapsed_run_skip(run_end, i));
        }
    }

    /// Artboard::verifyCollapsedRuns: a collapse change that skipped
    /// collapseChanged() leaves a stale skip, which aborts testing builds.
    #[cfg(any(test, feature = "testing"))]
    fn verify_collapsed_runs(&self) {
        let mut run_end = self.nodes.len();
        for (i, node) in self.nodes.iter().enumerate().rev() {
            if !self.member_dirt(i).contains(ComponentDirt::COLLAPSED) {
                run_end = i;
                continue;
            }
            let expected = Self::collapsed_run_skip(run_end, i);
            if node.collapsed_run_skip.get() != expected {
                let name = self.occurrences[i]
                    .with_component(|component| component.base.name().to_owned())
                    .unwrap_or_default();
                eprintln!(
                    "Collapsed '{name}' at {i} skips {}, not {expected}: a collapse change didn't reach collapseChanged()",
                    node.collapsed_run_skip.get()
                );
                std::process::abort();
            }
        }
    }

    /// Whether member `index` is still live (not retired).
    #[inline]
    pub(crate) fn is_live(&self, index: u32) -> bool {
        if (index as usize) < self.nodes.len() {
            return self.nodes[index as usize].alive.get();
        }
        self.node_page(index)
            .is_some_and(|(page, local_idx)| page[local_idx].alive.get())
    }

    pub(crate) fn mark_retired(&self, index: u32) {
        if let Some(node) = self.nodes.get(index as usize) {
            node.alive.set(false);
        } else if let Some((page, local_idx)) = self.node_page(index) {
            page[local_idx].alive.set(false);
        }
    }

    /// A member Component's handle on its own dirt in the shared node array.
    pub(crate) fn dirt_binding(&self, index: u32) -> DirtBinding {
        if (index as usize) < self.nodes.len() {
            DirtBinding {
                nodes: Rc::clone(&self.nodes),
                local_index: index,
                slot: index,
            }
        } else {
            let (page, local_idx) = self.node_page(index).expect("valid extra slot");
            DirtBinding {
                nodes: page,
                local_index: local_idx as u32,
                slot: index,
            }
        }
    }

    /// Member `index`'s Component dirt.
    #[inline]
    pub(crate) fn node_dirt(&self, index: u32) -> ComponentDirt {
        if (index as usize) < self.nodes.len() {
            return self.nodes[index as usize].dirt.get();
        }
        self.node_page(index)
            .map_or(ComponentDirt::NONE, |(page, local_idx)| {
                page[local_idx].dirt.get()
            })
    }

    #[inline]
    pub(crate) fn set_dirt(&self, index: u32, value: ComponentDirt) {
        if (index as usize) < self.nodes.len() {
            self.nodes[index as usize].dirt.set(value);
        } else if let Some((page, local_idx)) = self.node_page(index) {
            page[local_idx].dirt.set(value);
        }
    }

    /// Artboard::onComponentDirty for a member: its graph order is its index
    /// on an unedited graph, or checked against the active walk slot when
    /// incremental edits are active.
    #[inline]
    pub(crate) fn notify_artboard(&self, index: u32) {
        if !self.has_edits.get() {
            self.artboard.on_component_dirty_at(index);
            return;
        }
        self.notify_artboard_edited(index);
    }

    #[cold]
    #[inline(never)]
    fn notify_artboard_edited(&self, slot: u32) {
        self.artboard.on_component_dirty_at(u32::MAX);
        if let Some(cur) = self.walking_slot.get()
            && !self.walk_restarted.get()
            && slot != cur
            && self.slot_precedes_in_walk(slot, cur)
        {
            self.walk_restarted.set(true);
        }
    }

    /// Whether `a_slot` precedes `b_slot` in the tree-local dependency walk
    /// order `[u, slice(d_{k-1}), ..., slice(d_0)]`, without scanning the
    /// whole walk array.
    fn slot_precedes_in_walk(&self, a_slot: u32, b_slot: u32) -> bool {
        if a_slot == b_slot {
            return false;
        }
        if a_slot == 0 {
            return true;
        }
        if b_slot == 0 {
            return false;
        }
        let (Some(oa), Some(ob)) = (self.occurrence_at(a_slot), self.occurrence_at(b_slot)) else {
            return true;
        };
        let owner_of = |occ: &ComponentOccurrenceHandle| -> Option<(CoreHandle, bool)> {
            match occ {
                ComponentOccurrenceHandle::Authored(h) => Some((h.clone(), false)),
                ComponentOccurrenceHandle::PathComposer(c) => c.upgrade().map(|c| {
                    (
                        crate::mechanical_port::source::shapes::path_composer::PathComposer::shape(
                            &c.borrow(),
                        ),
                        true,
                    )
                }),
                ComponentOccurrenceHandle::TextVariationHelper(h) => h.upgrade().and_then(|h| {
                    h.borrow()
                        .component
                        .parent_handle()
                        .map(|parent| (parent, true))
                }),
            }
        };
        let (Some((ha, a_helper)), Some((hb, b_helper))) = (owner_of(&oa), owner_of(&ob)) else {
            return true;
        };
        if ha == hb {
            return !a_helper && b_helper;
        }
        let mut path_a: Vec<CoreHandle> = Vec::with_capacity(8);
        let mut cur = Some(ha);
        while let Some(node) = cur {
            if node == hb {
                // `hb` is an ancestor of `ha`: `b` precedes `a`.
                return false;
            }
            let parent = node.with(|o| o.component_parent_handle()).flatten();
            path_a.push(node);
            cur = parent;
        }
        let mut path_b: Vec<CoreHandle> = Vec::with_capacity(8);
        let mut cur = Some(hb);
        let ha_top = &path_a[0];
        while let Some(node) = cur {
            if &node == ha_top {
                // `ha` is an ancestor of `hb`: `a` precedes `b`.
                return true;
            }
            let parent = node.with(|o| o.component_parent_handle()).flatten();
            path_b.push(node);
            cur = parent;
        }
        let mut ia = path_a.len();
        let mut ib = path_b.len();
        let mut lca: Option<&CoreHandle> = None;
        while ia > 0 && ib > 0 && path_a[ia - 1] == path_b[ib - 1] {
            ia -= 1;
            ib -= 1;
            lca = Some(&path_a[ia]);
        }
        let Some(lca) = lca else {
            return true;
        };
        if ia == 0 || ib == 0 {
            return ia == 0;
        }
        let ca = ComponentOccurrenceHandle::Authored(path_a[ia - 1].clone());
        let cb = ComponentOccurrenceHandle::Authored(path_b[ib - 1].clone());
        lca.with(|o| {
            let comp = o.as_component()?;
            let deps = comp.dependents();
            let pa = deps.iter().position(|d| d == &ca)?;
            let pb = deps.iter().position(|d| d == &cb)?;
            // `dependency_order` visits dependents in reverse order.
            Some(pa > pb)
        })
        .flatten()
        .unwrap_or(true)
    }

    /// Component::addDirt for a member reached without a held payload borrow.
    /// The duplicate-bit return is inline; most adds from onDirty handlers
    /// find their bits already set.
    #[inline]
    pub(crate) fn add_dirt(&self, index: u32, value: ComponentDirt, recurse: bool) -> bool {
        #[cfg(feature = "tools")]
        trace::event(self, 'A', index, value, recurse);
        if !self.has_edits.get() {
            let node = &self.nodes[index as usize];
            if !node.on_dirty.is_outside() && node.dirt.get().contains(value) {
                return false;
            }
            return self.add_new_dirt(index, value, recurse);
        }
        self.add_dirt_edited(index, value, recurse)
    }

    #[inline(never)]
    fn add_new_dirt(&self, index: u32, value: ComponentDirt, recurse: bool) -> bool {
        let i = index as usize;
        let node = &self.nodes[i];
        if node.on_dirty.is_outside() {
            return self.occurrences[i].add_dirt(value, recurse);
        }
        if !self.mark(i, value) {
            return false;
        }
        if recurse && node.has_dependents() {
            self.cascade(index, value);
        }
        true
    }

    fn add_dirt_edited(&self, slot: u32, value: ComponentDirt, recurse: bool) -> bool {
        let Some((page, local_idx)) = self.node_page(slot) else {
            return false;
        };
        let node = &page[local_idx];
        if node.on_dirty.is_outside() {
            return self
                .occurrence_at(slot)
                .is_some_and(|occ| occ.add_dirt(value, recurse));
        }
        if node.dirt.get().contains(value) {
            return false;
        }
        if !self.mark_slot(slot, &page, local_idx, value) {
            return false;
        }
        if recurse && node.has_dependents() {
            self.cascade_edited(slot, value);
        }
        true
    }

    fn mark_slot(
        &self,
        slot: u32,
        page: &Rc<[Node]>,
        local_idx: usize,
        value: ComponentDirt,
    ) -> bool {
        let node = &page[local_idx];
        let occ = self.occurrence_at(slot);
        let live = if node.on_dirty.is_helper() {
            occ.as_ref()
                .is_some_and(ComponentOccurrenceHandle::is_live_helper)
        } else {
            node.alive.get()
        };
        if !live {
            return false;
        }
        let dirt = node.dirt.get() | value;
        node.dirt.set(dirt);
        let authored_handle = || match occ.as_ref() {
            Some(ComponentOccurrenceHandle::Authored(h)) => h,
            _ => unreachable!("authored entries hold authored occurrences"),
        };
        match &node.on_dirty {
            OnDirty::Noop => {}
            OnDirty::Handler(handler) => handler(authored_handle(), dirt, value),
            OnDirty::Receiver => {
                authored_handle().with_mut(|object| {
                    object.component_on_dirty(dirt);
                });
            }
            OnDirty::Path(path) => path.on_dirty_with(authored_handle, dirt),
            OnDirty::SkinnedPath(path, cells) => {
                if (dirt & !ComponentDirt::COLLAPSED) != ComponentDirt::RENDER_OPACITY {
                    cells.mark_path_dirty(path);
                }
            }
            OnDirty::Composer(shape) => shape.composer_on_dirty(),
            OnDirty::Helper => {
                if let Some(occ) = occ.as_ref() {
                    occ.on_dirty_helper(dirt);
                }
            }
            OnDirty::Outside => unreachable!("outside occurrences keep their own path"),
        }
        self.notify_artboard_edited(slot);
        true
    }

    /// Component::addDirt's own work for member `i` once its duplicate-bit
    /// check has passed: the liveness check, the dirt write, onDirty and the
    /// Artboard notification. Returns whether it added dirt (so the caller
    /// continues into its dependents). Only members that gain dirt get here.
    #[inline(always)]
    fn mark(&self, i: usize, value: ComponentDirt) -> bool {
        let node = &self.nodes[i];
        let live = if node.on_dirty.is_helper() {
            self.occurrences[i].is_live_helper()
        } else {
            // Retired authored members behave like a stale handle.
            node.alive.get()
        };
        if !live {
            return false;
        }
        let dirt = node.dirt.get() | value;
        node.dirt.set(dirt);
        match &node.on_dirty {
            OnDirty::Noop => {}
            OnDirty::Handler(handler) => handler(self.authored(i), dirt, value),
            OnDirty::Receiver => {
                self.authored(i).with_mut(|object| {
                    object.component_on_dirty(dirt);
                });
            }
            // The owner is read only when the path's deferred rebuild needs it.
            OnDirty::Path(path) => path.on_dirty_with(|| self.authored(i), dirt),
            OnDirty::SkinnedPath(path, cells) => {
                // Skin::onDirty: opacity cannot move bones; otherwise
                // PointsPath::markSkinDirty, i.e. Path::markPathDirty.
                if (dirt & !ComponentDirt::COLLAPSED) != ComponentDirt::RENDER_OPACITY {
                    cells.mark_path_dirty(path);
                }
            }
            OnDirty::Composer(shape) => shape.composer_on_dirty(),
            OnDirty::Helper => self.occurrences[i].on_dirty_helper(dirt),
            OnDirty::Outside => unreachable!("outside occurrences keep their own path"),
        }
        self.notify_artboard(i as u32);
        true
    }

    #[inline]
    fn authored(&self, i: usize) -> &CoreHandle {
        match &self.occurrences[i] {
            ComponentOccurrenceHandle::Authored(handle) => handle,
            _ => unreachable!("authored entries hold authored occurrences"),
        }
    }

    /// DependencyHelper::addDirtToDependents over the static edges, recursing
    /// like upstream: each dependent's whole cascade finishes before its next
    /// sibling.
    pub(crate) fn add_dirt_to_dependents(&self, index: u32, value: ComponentDirt) {
        #[cfg(feature = "tools")]
        trace::event(self, 'P', index, value, true);
        if !self.has_edits.get() {
            self.cascade(index, value);
        } else {
            self.cascade_edited(index, value);
        }
    }

    fn dependents_of_node(&self, node: &Node) -> Option<DepSlice> {
        let start = node.dependents_start.get();
        let end = node.dependents_end.get();
        if (start & EXTRA_DEP_TAG) != 0 {
            if end == 0 {
                return None;
            }
            let tag = (start & !EXTRA_DEP_TAG) as usize;
            let edits = self.edits.borrow();
            let rc = Rc::clone(&edits.as_deref()?.extra_dependents[tag]);
            Some(DepSlice::Extra(rc, 0))
        } else if start != end {
            Some(DepSlice::Base(start, end))
        } else {
            None
        }
    }

    fn cascade_edited(&self, start_slot: u32, value: ComponentDirt) {
        let Some((start_page, start_local)) = self.node_page(start_slot) else {
            return;
        };
        let Some(first_slice) = self.dependents_of_node(&start_page[start_local]) else {
            return;
        };
        let mut stack = vec![first_slice];
        let mut pending_count = 0u32;
        let check_restart = self.walking_slot.get();
        let flush_pending = |count: &mut u32| {
            if *count != 0 {
                self.artboard.on_components_dirty(*count, u32::MAX);
                *count = 0;
            }
        };
        while let Some(top) = stack.last_mut() {
            let next_dep = match top {
                DepSlice::Base(cur, end) => {
                    if *cur == *end {
                        stack.pop();
                        continue;
                    }
                    let dep = self.dependents[*cur as usize];
                    *cur += 1;
                    dep
                }
                DepSlice::Extra(rc, cur) => {
                    if *cur >= rc.len() {
                        stack.pop();
                        continue;
                    }
                    let dep = rc[*cur];
                    *cur += 1;
                    dep
                }
            };
            if (next_dep & OUTSIDE_DEPENDENT) != 0 {
                flush_pending(&mut pending_count);
                self.add_dirt_outside(next_dep, value);
                continue;
            }
            let Some((child_page, child_local)) = self.node_page(next_dep) else {
                continue;
            };
            let child = &child_page[child_local];
            debug_assert!(!child.on_dirty.is_outside());
            let dirt = child.dirt.get();
            if dirt.contains(value) {
                continue;
            }
            if matches!(child.on_dirty, OnDirty::Noop) && child.alive.get() {
                child.dirt.set(dirt | value);
                pending_count += 1;
                if let Some(cur_walk) = check_restart
                    && !self.walk_restarted.get()
                    && next_dep != cur_walk
                    && self.slot_precedes_in_walk(next_dep, cur_walk)
                {
                    self.walk_restarted.set(true);
                }
            } else {
                flush_pending(&mut pending_count);
                if !self.mark_slot(next_dep, &child_page, child_local, value) {
                    continue;
                }
            }
            if let Some(child_deps) = self.dependents_of_node(child) {
                stack.push(child_deps);
            }
        }
        flush_pending(&mut pending_count);
    }

    /// Upstream's recursion, depth first: each dependent's whole cascade
    /// finishes before its next sibling. The walk keeps the remaining
    /// dependents of each open level on a fixed stack and recurses only past
    /// CASCADE_DEPTH levels.
    fn cascade(&self, index: u32, value: ComponentDirt) {
        let node = &self.nodes[index as usize];
        let mut levels = [(0u32, 0u32); CASCADE_DEPTH];
        let mut depth = 0;
        let (mut next, mut end) = (node.dependents_start.get(), node.dependents_end.get());
        let mut pending = PendingNotifications::NONE;
        loop {
            if next == end {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                (next, end) = levels[depth];
                continue;
            }
            let dependent = self.dependents[next as usize];
            next += 1;
            // An outside dependent's index has OUTSIDE_DEPENDENT set, so it is
            // never a member index. Members here are never outside:
            // build routes those through `outside`.
            let Some(child) = self.nodes.get(dependent as usize) else {
                pending.flush(&self.artboard);
                self.add_dirt_outside(dependent, value);
                continue;
            };
            debug_assert!(!child.on_dirty.is_outside());
            let dirt = child.dirt.get();
            if dirt.contains(value) {
                continue;
            }
            // A live member with no onDirty work: Component::addDirt's write,
            // with its Artboard notification held until other code can run.
            if matches!(child.on_dirty, OnDirty::Noop) && child.alive.get() {
                child.dirt.set(dirt | value);
                pending.add(dependent);
            } else {
                pending.flush(&self.artboard);
                if !self.mark(dependent as usize, value) {
                    continue;
                }
            }
            if child.dependents_start.get() == child.dependents_end.get() {
                continue;
            }
            if depth == CASCADE_DEPTH {
                pending.flush(&self.artboard);
                self.cascade(dependent, value);
                continue;
            }
            levels[depth] = (next, end);
            depth += 1;
            (next, end) = (child.dependents_start.get(), child.dependents_end.get());
        }
        pending.flush(&self.artboard);
    }

    /// Component::addDirt(value, true) on a dependent outside the graph.
    #[cold]
    #[inline(never)]
    fn add_dirt_outside(&self, dependent: u32, value: ComponentDirt) {
        self.outside[(dependent & !OUTSIDE_DEPENDENT) as usize].add_dirt(value, true);
    }

    /// Set a plain transform member's position, rotation, scale or opacity
    /// without borrowing it. The generated setter's steps run in order on the
    /// member's cells and node: the equality test and the cell write, then the
    /// property's changed callback, then its property observers. The callback
    /// is TransformComponent::markTransformDirty, or for opacity
    /// WorldTransformComponent::opacityChanged.
    ///
    /// Returns None, having done nothing, when `handle` is not a live member
    /// updated by the plain transform kernel, or when its type has no such
    /// property under `property_key`. The caller then takes the generated
    /// setter.
    fn plain_transform_for_slot(&self, slot: u32) -> Option<PlainTransform> {
        if !self.has_edits.get() {
            return self.transforms.get(slot as usize)?.clone();
        }
        let base_len = self.nodes.len() as u32;
        if slot < base_len {
            let edits = self.edits.borrow();
            if let Some(override_opt) = edits
                .as_deref()
                .and_then(|e| e.transform_overrides.get(&slot))
            {
                return override_opt.clone();
            }
            return self.transforms.get(slot as usize)?.clone();
        }
        let edits = self.edits.borrow();
        edits
            .as_deref()?
            .extra_meta
            .get((slot - base_len) as usize)?
            .as_ref()?
            .transform
            .clone()
    }

    pub(crate) fn set_plain_transform_double(
        handle: &CoreHandle,
        property_key: i32,
        value: f32,
    ) -> Option<bool> {
        let input = TransformInput::from_key(property_key)?;
        if !kernel_candidate(handle) {
            return None;
        }
        let (graph, order) = handle.component_graph()?;
        let (get, set, cells) = if !graph.has_edits.get() {
            let kernel = graph.transforms.get(order as usize)?.as_ref()?;
            let (get, set) = input.accessors(kernel)?;
            (get, set, Rc::clone(&kernel.cells))
        } else {
            let kernel = graph.plain_transform_for_slot(order)?;
            let (get, set) = input.accessors(&kernel)?;
            (get, set, Rc::clone(&kernel.cells))
        };
        if get(&cells) == value {
            return Some(true);
        }
        set(&cells, value);
        if input == TransformInput::Opacity {
            graph.add_dirt(order, ComponentDirt::RENDER_OPACITY, true);
        } else if graph.add_dirt(order, ComponentDirt::TRANSFORM, false) {
            graph.add_dirt(order, ComponentDirt::WORLD_TRANSFORM, true);
        }
        handle.notify_property_changed(property_key as u16);
        Some(true)
    }

    /// The generated getter of a property set_plain_transform_double sets,
    /// read from the member's cells; None where that returns None.
    pub(crate) fn get_plain_transform_double(
        handle: &CoreHandle,
        property_key: i32,
    ) -> Option<f32> {
        let input = TransformInput::from_key(property_key)?;
        if !kernel_candidate(handle) {
            return None;
        }
        let (graph, order) = handle.component_graph()?;
        if !graph.has_edits.get() {
            let kernel = graph.transforms.get(order as usize)?.as_ref()?;
            let (get, _) = input.accessors(kernel)?;
            return Some(get(&kernel.cells));
        }
        let kernel = graph.plain_transform_for_slot(order)?;
        let (get, _) = input.accessors(&kernel)?;
        Some(get(&kernel.cells))
    }

    /// Artboard::updateComponents over the graph. `depth` and the root's
    /// COMPONENTS bit live in the shared dirty handle, so no Artboard borrow is
    /// held while components update.
    pub(crate) fn update_components(&self) {
        #[cfg(feature = "tools")]
        trace::event(self, 'W', 0, ComponentDirt::NONE, false);
        if self.has_edits.get() {
            self.update_components_edited();
            return;
        }
        let dirty = &self.artboard;
        let count = self.nodes.len();
        let mut step = 0;
        while step < 100 && dirty.has_component_dirt() {
            dirty.clear_components_dirt();
            if dirty.collapsed_runs_dirty() {
                self.mark_collapsed_runs();
            } else {
                #[cfg(any(test, feature = "testing"))]
                self.verify_collapsed_runs();
            }
            let mut i = 0;
            while i < count {
                // A member without dirt does nothing in upstream's walk; step
                // over it on one read. The depth only matters to a member's
                // update and its callbacks, so it is set where those can run.
                let node = &self.nodes[i];
                if node.dirt.get() == ComponentDirt::NONE && !node.on_dirty.is_outside() {
                    i += 1;
                    continue;
                }
                dirty.set_depth(i as u32);
                if self.member_dirt(i).contains(ComponentDirt::COLLAPSED) {
                    // Collapsed members aren't updated and sit in long runs (a
                    // Solo's inactive options): skip the whole run. A collapse
                    // change during this pass makes the skips stale, so step
                    // one by one until the next pass marks them again.
                    let skip = self.nodes[i].collapsed_run_skip.get();
                    if !dirty.collapsed_runs_dirty() && skip > 1 {
                        dirty.count_collapsed_run_skip();
                        i += usize::from(skip);
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if !self.update_entry(i) {
                    i += 1;
                    continue;
                }
                if dirty.depth() < i as u32 {
                    break;
                }
                i += 1;
            }
            // Natural sizes read the matrices and paths this step computed;
            // a box whose measured content moved lays out on the next pass.
            self.measured.check();
            step += 1;
        }
    }

    fn mark_collapsed_runs_edited(&self) {
        self.artboard.clear_collapsed_runs_dirty();
        let order_len = self
            .edits
            .borrow()
            .as_deref()
            .map_or(0, |e| e.walk_order.len());
        let mut run_end = order_len;
        for i in (0..order_len).rev() {
            let slot = self.edits.borrow().as_deref().expect("edits").walk_order[i];
            let Some((page, local_idx)) = self.node_page(slot) else {
                run_end = i;
                continue;
            };
            if !self
                .member_dirt_slot(slot)
                .contains(ComponentDirt::COLLAPSED)
            {
                run_end = i;
                continue;
            }
            page[local_idx]
                .collapsed_run_skip
                .set(Self::collapsed_run_skip(run_end, i));
        }
    }

    #[cfg(any(test, feature = "testing"))]
    fn verify_collapsed_runs_edited(&self) {
        let order_len = self
            .edits
            .borrow()
            .as_deref()
            .map_or(0, |e| e.walk_order.len());
        let mut run_end = order_len;
        for i in (0..order_len).rev() {
            let slot = self.edits.borrow().as_deref().expect("edits").walk_order[i];
            let Some((page, local_idx)) = self.node_page(slot) else {
                run_end = i;
                continue;
            };
            if !self
                .member_dirt_slot(slot)
                .contains(ComponentDirt::COLLAPSED)
            {
                run_end = i;
                continue;
            }
            let expected = Self::collapsed_run_skip(run_end, i);
            if page[local_idx].collapsed_run_skip.get() != expected {
                let name = self
                    .occurrence_at(slot)
                    .and_then(|occ| occ.with_component(|c| c.base.name().to_owned()))
                    .unwrap_or_default();
                eprintln!(
                    "Collapsed '{name}' at {i} (slot {slot}) skips {}, not {expected}: a collapse change didn't reach collapseChanged()",
                    page[local_idx].collapsed_run_skip.get()
                );
                std::process::abort();
            }
        }
    }

    fn note_measured_edited(&self, slot: u32, dirt: ComponentDirt) {
        if !dirt.intersects(MEASURED_INPUTS) {
            return;
        }
        let base_hosts_len = self.measured.hosts.len() as u32;
        let host_id = {
            let edits = self.edits.borrow();
            let override_host = edits
                .as_deref()
                .and_then(|e| e.extra_member_host.get(&slot).copied());
            match override_host {
                Some(h) => h,
                None if (slot as usize) < self.measured.member_host.len() => {
                    self.measured.member_host[slot as usize]
                }
                None => NO_HOST,
            }
        };
        if host_id == NO_HOST {
            return;
        }
        if host_id < base_hosts_len {
            if !self.measured.pending[host_id as usize].replace(true) {
                self.measured.queue.borrow_mut().push(host_id);
            }
        } else {
            let extra_idx = (host_id - base_hosts_len) as usize;
            let mut edits_ref = self.edits.borrow_mut();
            let edits = edits_ref.as_deref_mut().expect("edits");
            if !edits.extra_pending[extra_idx].replace(true) {
                edits.extra_queue.push(extra_idx as u32);
            }
        }
    }

    fn check_measured_edited(&self) {
        use crate::mechanical_port::source::layout_component::LayoutComponent;
        self.measured.check();
        let extra_checks: Vec<(CoreHandle, CoreHandle)> = {
            let mut edits_ref = self.edits.borrow_mut();
            let Some(edits) = edits_ref.as_deref_mut() else {
                return;
            };
            if edits.extra_queue.is_empty() {
                return;
            }
            let queue = std::mem::take(&mut edits.extra_queue);
            queue
                .into_iter()
                .map(|idx| {
                    edits.extra_pending[idx as usize].set(false);
                    edits.extra_hosts[idx as usize].clone()
                })
                .collect()
        };
        for (owner, host) in extra_checks {
            if owner.is_alive() && host.is_alive() {
                LayoutComponent::check_measured_host_occurrence(&owner, &host);
            }
        }
    }

    fn update_components_edited(&self) {
        let dirty = &self.artboard;
        let mut step = 0;
        while step < 100 && dirty.has_component_dirt() {
            dirty.clear_components_dirt();
            if dirty.collapsed_runs_dirty() {
                self.mark_collapsed_runs_edited();
            } else {
                #[cfg(any(test, feature = "testing"))]
                self.verify_collapsed_runs_edited();
            }
            let count = self
                .edits
                .borrow()
                .as_deref()
                .map_or(0, |e| e.walk_order.len());
            let mut i = 0;
            while i < count {
                let slot = self.edits.borrow().as_deref().expect("edits").walk_order[i];
                let Some((page, local_idx)) = self.node_page(slot) else {
                    i += 1;
                    continue;
                };
                let node = &page[local_idx];
                if node.dirt.get() == ComponentDirt::NONE && !node.on_dirty.is_outside() {
                    i += 1;
                    continue;
                }
                dirty.set_depth(if i == 0 { 0 } else { 1 });
                if self
                    .member_dirt_slot(slot)
                    .contains(ComponentDirt::COLLAPSED)
                {
                    let skip = node.collapsed_run_skip.get();
                    if !dirty.collapsed_runs_dirty() && skip > 1 {
                        dirty.count_collapsed_run_skip();
                        i += usize::from(skip);
                    } else {
                        i += 1;
                    }
                    continue;
                }
                self.walking_slot.set(Some(slot));
                self.walk_restarted.set(false);
                let updated = self.update_entry_edited(slot, &page, local_idx);
                self.walking_slot.set(None);
                if !updated {
                    i += 1;
                    continue;
                }
                if self.walk_restarted.get() || (i > 0 && dirty.depth() == 0) {
                    break;
                }
                i += 1;
            }
            self.check_measured_edited();
            step += 1;
        }
    }

    fn update_entry_edited(&self, slot: u32, page: &Rc<[Node]>, local_idx: usize) -> bool {
        let node = &page[local_idx];
        let Some(occ) = self.occurrence_at(slot) else {
            return false;
        };
        if node.on_dirty.is_outside() {
            return occ.update_if_dirty();
        }
        if node.on_dirty.is_helper() {
            let dirt = node.dirt.get();
            if !needs_update(dirt) {
                return false;
            }
            node.dirt.set(ComponentDirt::NONE);
            occ.update_helper(dirt);
            return true;
        }
        assert!(node.alive.get(), "live component in dependency graph");
        let dirt = node.dirt.get();
        if !needs_update(dirt) {
            return false;
        }
        node.dirt.set(ComponentDirt::NONE);
        let ComponentOccurrenceHandle::Authored(handle) = &occ else {
            unreachable!("authored entries hold authored occurrences");
        };
        match node.update.get() {
            Update::Transform => {
                let kernel = self
                    .plain_transform_for_slot(slot)
                    .expect("transform members record their kernel");
                if kernel.takes(dirt) {
                    kernel.update(handle, dirt);
                } else {
                    self.update_owner_edited(slot, handle, dirt);
                }
            }
            Update::Handler | Update::Receiver => self.update_owner_edited(slot, handle, dirt),
        }
        self.note_measured_edited(slot, dirt);
        true
    }

    fn update_owner_edited(&self, slot: u32, handle: &CoreHandle, dirt: ComponentDirt) {
        let base_len = self.nodes.len() as u32;
        let handler = if slot < base_len {
            self.update[slot as usize]
        } else {
            self.edits
                .borrow()
                .as_deref()
                .and_then(|e| e.extra_meta.get((slot - base_len) as usize))
                .and_then(|m| m.as_ref())
                .and_then(|m| m.update)
        };
        match handler {
            Some(update) => {
                update(handle, dirt);
            }
            None => {
                handle.with_mut(|object| object.component_update(dirt));
            }
        }
    }

    fn update_entry(&self, i: usize) -> bool {
        let node = &self.nodes[i];
        if node.on_dirty.is_outside() {
            return self.occurrences[i].update_if_dirty();
        }
        if node.on_dirty.is_helper() {
            let dirt = node.dirt.get();
            if !needs_update(dirt) {
                return false;
            }
            node.dirt.set(ComponentDirt::NONE);
            self.occurrences[i].update_helper(dirt);
            return true;
        }
        assert!(node.alive.get(), "live component in dependency graph");
        let dirt = node.dirt.get();
        if !needs_update(dirt) {
            return false;
        }
        node.dirt.set(ComponentDirt::NONE);
        let handle = self.authored(i);
        match node.update.get() {
            Update::Transform => {
                let kernel = self.transforms[i]
                    .as_ref()
                    .expect("transform members record their kernel");
                if kernel.takes(dirt) {
                    kernel.update(handle, dirt);
                } else {
                    self.update_owner(i, handle, dirt);
                }
            }
            Update::Handler | Update::Receiver => self.update_owner(i, handle, dirt),
        }
        self.measured.note(i, dirt);
        true
    }

    /// Member `i`'s own update: its registered handler, or its receiver's.
    fn update_owner(&self, i: usize, handle: &CoreHandle, dirt: ComponentDirt) {
        match self.update[i] {
            Some(update) => {
                update(handle, dirt);
            }
            None => {
                handle.with_mut(|object| object.component_update(dirt));
            }
        }
    }
}

/// The cells-only update of a concrete Node, Bone, RootBone, Shape (without
/// a layout participant) or Path that has no constraints and whose parent, if
/// any, is a TransformComponent (so its child opacity is
/// TransformComponent::childOpacity). A Path's kernel takes only its
/// transform-only updates (PlainTransform::takes).
fn plain_transform(object: &dyn CoreObject) -> Option<PlainTransform> {
    let actual: &dyn Any = object;
    let mut after: Option<fn(&CoreHandle, ComponentDirt)> = None;
    let mut path = None;
    let points_path =
        actual.is::<crate::mechanical_port::source::shapes::points_path::PointsPath>();
    let (translation, node) = if actual.is::<NodeObject>() {
        (Translation::Own, true)
    } else if actual.is::<RootBone>() {
        (Translation::Own, false)
    } else if actual.is::<Bone>() {
        (Translation::ParentLength, false)
    } else if let Some(shape) = actual.downcast_ref::<Shape>() {
        if shape.has_layout_participant() {
            return None;
        }
        after = Some(shape_after_transform);
        (Translation::Own, true)
    } else if is_kernel_path(actual) {
        // These paths' updates are Path::update after a prefix that acts only
        // on Path dirt, with Node's local and world transform.
        path = Some(Rc::clone(object.as_path()?.cells()));
        (Translation::Own, true)
    } else {
        return None;
    };
    let transform = object.as_transform_component()?;
    if transform.cells().has_constraints() {
        return None;
    }
    let parent = match (
        transform.parent_transform_component(),
        transform.parent_cells(),
    ) {
        (None, None) => None,
        (Some(handle), Some(cells)) => {
            let fits = handle
                .with(|parent| {
                    parent.as_transform_component().is_some()
                        && (translation == Translation::Own || parent.as_bone().is_some())
                })
                .unwrap_or(false);
            if !fits {
                return None;
            }
            Some((handle, Rc::clone(cells)))
        }
        _ => return None,
    };
    if parent.is_none() && translation == Translation::ParentLength {
        return None;
    }
    Some(PlainTransform {
        cells: Rc::clone(transform.cells()),
        parent,
        translation,
        node,
        after,
        path,
        points_path,
    })
}

/// Whether `handle` occupies its slot as one of plain_transform's concrete
/// types, read without a lease, so other types skip the graph lookup.
#[inline]
fn kernel_candidate(handle: &CoreHandle) -> bool {
    use crate::mechanical_port::source::generated::{
        bones::{bone_base::BoneBase, root_bone_base::RootBoneBase},
        node_base::NodeBase,
        shapes::{
            ellipse_base::EllipseBase, points_path_base::PointsPathBase, polygon_base::PolygonBase,
            rectangle_base::RectangleBase, shape_base::ShapeBase, star_base::StarBase,
            triangle_base::TriangleBase,
        },
    };
    matches!(
        handle.occupied_core_type(),
        Some(
            NodeBase::TYPE_KEY
                | BoneBase::TYPE_KEY
                | RootBoneBase::TYPE_KEY
                | ShapeBase::TYPE_KEY
                | PointsPathBase::TYPE_KEY
                | EllipseBase::TYPE_KEY
                | RectangleBase::TYPE_KEY
                | TriangleBase::TYPE_KEY
                | PolygonBase::TYPE_KEY
                | StarBase::TYPE_KEY
        )
    )
}

/// The concrete Path types whose update is Path::update (Node's transform
/// steps, then the rebuild) after a prefix that acts only on Path dirt.
fn is_kernel_path(actual: &dyn Any) -> bool {
    use crate::mechanical_port::source::shapes::{
        ellipse::Ellipse, points_path::PointsPath, polygon::Polygon, rectangle::Rectangle,
        star::Star, triangle::Triangle,
    };
    actual.is::<PointsPath>()
        || actual.is::<Ellipse>()
        || actual.is::<Rectangle>()
        || actual.is::<Triangle>()
        || actual.is::<Polygon>()
        || actual.is::<Star>()
}

/// Shape::update after TransformComponent::update: propagate render opacity.
fn shape_after_transform(owner: &CoreHandle, dirt: ComponentDirt) {
    if dirt.contains(ComponentDirt::RENDER_OPACITY) {
        owner.with_downcast_mut::<Shape, _>(|shape| shape.update_after_transform_super(dirt));
    }
}

#[inline]
fn needs_update(dirt: ComponentDirt) -> bool {
    dirt != ComponentDirt::NONE && !dirt.contains(ComponentDirt::COLLAPSED)
}

enum DepSlice {
    Base(u32, u32),
    Extra(Rc<[u32]>, usize),
}

/// One member's dirt in its graph's node array. `local_index` indexes `nodes`,
/// while `slot` is the member's stable global slot ID in the `ComponentGraph`.
pub(crate) struct DirtBinding {
    nodes: Rc<[Node]>,
    local_index: u32,
    slot: u32,
}

impl DirtBinding {
    // Read once per listed drawable; a call costs more than the read.
    #[inline(always)]
    pub(crate) fn get(&self) -> ComponentDirt {
        self.nodes[self.local_index as usize].dirt.get()
    }

    #[inline]
    pub(crate) fn set(&self, value: ComponentDirt) {
        self.nodes[self.local_index as usize].dirt.set(value);
    }

    #[inline]
    pub(crate) fn index(&self) -> u32 {
        self.slot
    }
}

/// Records the graphs and dirt traffic of a frame loop so the cascade can be
/// replayed in isolation (tools only). Text lines:
/// `G id nodes deps`, `N kind dirt start end` per node, `D deps...`,
/// `A|P|W graph index value recurse`, and `F` per frame.
#[cfg(feature = "tools")]
pub mod trace {
    use super::{ComponentDirt, ComponentGraph, OnDirty};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Checked before the thread-local, so an unrecorded run pays one load.
    static RECORDING: AtomicBool = AtomicBool::new(false);

    struct Recorder {
        out: String,
        graphs: HashMap<*const ComponentGraph, u32>,
    }

    thread_local! {
        static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    }

    pub fn start() {
        RECORDING.store(true, Ordering::Relaxed);
        RECORDER.with(|recorder| {
            *recorder.borrow_mut() = Some(Recorder {
                out: String::new(),
                graphs: HashMap::new(),
            })
        });
    }

    pub fn frame() {
        RECORDER.with(|recorder| {
            if let Some(recorder) = recorder.borrow_mut().as_mut() {
                recorder.out.push_str("F\n");
            }
        });
    }

    pub fn finish(path: &std::path::Path) -> std::io::Result<()> {
        let out = RECORDER.with(|recorder| recorder.borrow_mut().take().map(|r| r.out));
        RECORDING.store(false, Ordering::Relaxed);
        std::fs::write(path, out.unwrap_or_default())
    }

    #[inline]
    pub(super) fn event(
        graph: &ComponentGraph,
        kind: char,
        index: u32,
        value: ComponentDirt,
        recurse: bool,
    ) {
        if RECORDING.load(Ordering::Relaxed) {
            record(graph, kind, index, value, recurse);
        }
    }

    #[cold]
    #[inline(never)]
    fn record(graph: &ComponentGraph, kind: char, index: u32, value: ComponentDirt, recurse: bool) {
        RECORDER.with(|recorder| {
            let mut recorder = recorder.borrow_mut();
            let Some(recorder) = recorder.as_mut() else {
                return;
            };
            let key = graph as *const ComponentGraph;
            let next = recorder.graphs.len() as u32;
            let id = *recorder.graphs.entry(key).or_insert(next);
            if id == next {
                let _ = writeln!(
                    recorder.out,
                    "G {id} {} {}",
                    graph.nodes.len(),
                    graph.dependents.len()
                );
                for node in graph.nodes.iter() {
                    let kind = match node.on_dirty {
                        OnDirty::Outside => 0,
                        OnDirty::Noop => 1,
                        // Replays treat cells dispatch as a handler call.
                        OnDirty::Handler(_) | OnDirty::Path(_) | OnDirty::SkinnedPath(..) => 2,
                        OnDirty::Receiver => 3,
                        OnDirty::Composer(_) | OnDirty::Helper => 4,
                    };
                    let _ = writeln!(
                        recorder.out,
                        "N {kind} {} {} {}",
                        node.dirt.get().0,
                        node.dependents_start.get(),
                        node.dependents_end.get()
                    );
                }
                recorder.out.push('D');
                for dependent in graph.dependents.iter() {
                    let _ = write!(recorder.out, " {dependent}");
                }
                recorder.out.push('\n');
            }
            let _ = writeln!(
                recorder.out,
                "{kind} {id} {index} {} {}",
                value.0, recurse as u8
            );
        });
    }
}
