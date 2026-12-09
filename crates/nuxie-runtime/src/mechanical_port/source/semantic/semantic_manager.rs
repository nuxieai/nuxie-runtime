use crate::mechanical_port::source::core::CoreHandle;
use crate::mechanical_port::source::semantic::{
    semantic_dirt::SemanticDirt,
    semantic_node::{SemanticNode, SemanticNodeRef},
    semantic_role::is_interactive_role_value,
    semantic_snapshot::{
        SemanticsBoundsUpdate, SemanticsChildrenUpdate, SemanticsDiff, SemanticsDiffNode,
    },
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

#[derive(Clone)]
pub struct RuntimeSemanticManagerHandle(Rc<RefCell<SemanticManager>>);

impl RuntimeSemanticManagerHandle {
    pub fn new(manager: SemanticManager) -> Self {
        Self(Rc::new(RefCell::new(manager)))
    }

    pub fn with_semantic_manager<R>(&self, use_manager: impl FnOnce(&SemanticManager) -> R) -> R {
        use_manager(&self.0.borrow())
    }

    pub fn with_semantic_manager_mut<R>(
        &self,
        use_manager: impl FnOnce(&mut SemanticManager) -> R,
    ) -> R {
        use_manager(&mut self.0.borrow_mut())
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn request_focus(&self, node_id: u32) -> bool {
        let data = self.with_semantic_manager(|manager| manager.focus_data_for_node(node_id));
        request_data_focus(data)
    }

    pub fn downgrade(&self) -> RuntimeSemanticManagerWeakHandle {
        RuntimeSemanticManagerWeakHandle(Rc::downgrade(&self.0))
    }

    pub fn add_child(&self, parent: Option<SemanticNodeRef>, child: SemanticNodeRef) {
        self.0.borrow_mut().add_child(parent, child.clone());
        child.borrow_mut().manager = Some(self.downgrade());
    }

    pub fn remove_child(&self, node: &SemanticNodeRef) {
        self.0.borrow_mut().remove_child(node);
        let mut node = node.borrow_mut();
        if node
            .manager
            .as_ref()
            .and_then(RuntimeSemanticManagerWeakHandle::upgrade)
            .as_ref()
            .is_some_and(|manager| manager.ptr_eq(self))
        {
            node.manager = None;
        }
    }
}

/// Nuxie: where the objects a semantic node can be placed by (its record,
/// or the host of its artboard) are written in each CSS-mode artboard, as
/// their index in its objects, and the row each host's instances are, in
/// the list's order. Read once for each artboard and host a sort of the
/// tree reaches, and dropped with that sort.
#[derive(Default)]
struct WrittenPlaces {
    objects: HashMap<CoreHandle, Option<HashMap<CoreHandle, usize>>>,
    rows: HashMap<CoreHandle, HashMap<CoreHandle, usize>>,
}

impl WrittenPlaces {
    /// Read where `artboard`'s objects are written, once.
    fn read_objects(&mut self, artboard: &CoreHandle) {
        use crate::mechanical_port::source::{
            artboard::Artboard,
            generated::{
                artboard_component_list_base::ArtboardComponentListBase,
                nested_artboard_base::NestedArtboardBase,
                semantic::semantic_data_base::SemanticDataBase,
            },
        };
        self.objects.entry(artboard.clone()).or_insert_with(|| {
            // The table's order, or the order list of an instance edited by
            // command (UNIV-7604), whose table slots say nothing of order.
            artboard.with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .ordered_objects()
                    .iter()
                    .enumerate()
                    .filter_map(|(index, object)| {
                        [
                            SemanticDataBase::TYPE_KEY,
                            NestedArtboardBase::TYPE_KEY,
                            ArtboardComponentListBase::TYPE_KEY,
                        ]
                        .into_iter()
                        .any(|key| object.is_type_of(key))
                        .then(|| (object.clone(), index))
                    })
                    .collect()
            })
        });
    }

    /// Read which row each of `host`'s instances is, once: none for a host
    /// that is not a list.
    fn read_rows(&mut self, host: &CoreHandle) {
        use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
        self.rows.entry(host.clone()).or_insert_with(|| {
            host.with_downcast::<ArtboardComponentList, _>(|list| {
                list.row_artboards()
                    .enumerate()
                    .filter_map(|(row, artboard)| Some((artboard?, row)))
                    .collect()
            })
            .unwrap_or_default()
        });
    }
}

#[derive(Clone)]
pub struct RuntimeSemanticManagerWeakHandle(Weak<RefCell<SemanticManager>>);

impl RuntimeSemanticManagerWeakHandle {
    pub fn upgrade(&self) -> Option<RuntimeSemanticManagerHandle> {
        self.0.upgrade().map(RuntimeSemanticManagerHandle)
    }
}

pub struct SemanticManager {
    dirt: SemanticDirt,
    last_diff: SemanticsDiff,
    last_flat_snapshot: Vec<SemanticsDiffNode>,
    snapshot_ids: HashSet<u32>,
    root_id: u32,
    version: u64,
    next_local_id: u32,
    nodes_by_id: HashMap<u32, SemanticNodeRef>,
    roots: Vec<SemanticNodeRef>,
    dirty_content_nodes: HashSet<u32>,
    dirty_bounds_nodes: HashSet<u32>,
    dirty_boundary_ids: HashSet<u32>,
    derived_labels: HashMap<u32, String>,
    excluded_ids: HashSet<u32>,
}
impl Default for SemanticManager {
    fn default() -> Self {
        Self {
            dirt: SemanticDirt::ALL,
            last_diff: SemanticsDiff::default(),
            last_flat_snapshot: Vec::new(),
            snapshot_ids: HashSet::new(),
            root_id: 0,
            version: 0,
            next_local_id: 1,
            nodes_by_id: HashMap::new(),
            roots: Vec::new(),
            dirty_content_nodes: HashSet::new(),
            dirty_bounds_nodes: HashSet::new(),
            dirty_boundary_ids: HashSet::new(),
            derived_labels: HashMap::new(),
            excluded_ids: HashSet::new(),
        }
    }
}
impl SemanticManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_dirty(&mut self, dirt: SemanticDirt) {
        self.dirt |= dirt;
    }
    pub fn is_dirty(&self) -> bool {
        self.dirt != SemanticDirt::NONE
    }
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn node_by_id(&self, id: u32) -> Option<SemanticNodeRef> {
        self.nodes_by_id.get(&id).cloned()
    }

    pub fn is_in_tree(&self, node: Option<&SemanticNodeRef>) -> bool {
        node.is_some_and(|node| {
            let node = node.borrow();
            node.manager()
                .is_some_and(|manager| std::ptr::eq(self, manager.0.as_ptr()))
                && self.snapshot_ids.contains(&node.id)
        })
    }

    fn is_hidden_node(node: &SemanticNodeRef) -> bool {
        use crate::mechanical_port::source::{
            artboard::Artboard, layout_component::LayoutComponent,
            semantic::semantic_data::SemanticData,
        };
        let node = node.borrow();
        if node.is_boundary_node {
            // Our layer: a host at `visibility: hidden` is not read either
            // (css_layout/visibility.rs).
            node.boundary_artboard.as_ref().is_some_and(|artboard| {
                artboard
                    .with_downcast::<Artboard, _>(|artboard| {
                        artboard.is_host_collapsed() || artboard.is_host_hidden_in_place()
                    })
                    .unwrap_or(false)
                    // Our layer (UNIV-7710): a mounted artboard in a
                    // leaving element is out of the tree, with all it holds.
                    || LayoutComponent::is_within_leaving_or_sleeping(artboard)
            })
        } else {
            // Our layer: a node left out only by its owner's `visibility:
            // hidden` is passed through, not dropped with what it holds
            // (`is_passed_through`).
            node.semantic_data.as_ref().is_some_and(|data| {
                data.with_downcast::<SemanticData, _>(|data| {
                    data.is_excluded_from_semantic_tree() && !data.is_hidden_in_place_only()
                })
                .unwrap_or(false)
            })
        }
    }

    /// Our layer: a node whose owner is at `visibility: hidden`, and is not
    /// hidden any other way, is not read, but what it holds is read in its
    /// place, as CSS reads a visible child of a hidden element
    /// (css_layout/visibility.rs). Every node under it whose owner inherits
    /// the value is hidden in place too.
    fn is_passed_through(node: &SemanticNodeRef) -> bool {
        use crate::mechanical_port::source::semantic::semantic_data::SemanticData;
        let node = node.borrow();
        !node.is_boundary_node
            && node.semantic_data.as_ref().is_some_and(|data| {
                data.with_downcast::<SemanticData, _>(SemanticData::is_hidden_in_place_only)
                    .unwrap_or(false)
            })
    }

    pub(crate) fn contains_root(&self, node: &SemanticNodeRef) -> bool {
        self.roots.iter().any(|root| Rc::ptr_eq(root, node))
    }

    #[cfg(any(test, feature = "tools"))]
    pub fn node_count(&self) -> usize {
        self.nodes_by_id.len()
    }

    /// Each id the manager indexes, with the node it indexes there.
    #[cfg(test)]
    pub(crate) fn indexed_nodes(&self) -> Vec<(u32, SemanticNodeRef)> {
        self.nodes_by_id
            .iter()
            .map(|(id, node)| (*id, node.clone()))
            .collect()
    }
    pub fn mark_node_dirty(&mut self, id: u32, dirt: SemanticDirt) {
        if id != 0 {
            if let Some(node) = self.nodes_by_id.get(&id) {
                let skip = if node.borrow().is_boundary_node {
                    Self::is_hidden_node(node)
                } else {
                    !self.snapshot_ids.contains(&id) && !self.excluded_ids.contains(&id)
                };
                if skip {
                    return;
                }
            }
        }
        self.mark_dirty(dirt);
        if id == 0 {
            return;
        }
        if dirt.contains(SemanticDirt::CONTENT) {
            self.dirty_content_nodes.insert(id);
        }
        if dirt.contains(SemanticDirt::BOUNDS) {
            self.dirty_bounds_nodes.insert(id);
        }
    }
    pub fn mark_boundary_dirty(&mut self, id: u32) {
        self.dirty_boundary_ids.insert(id);
        self.mark_dirty(SemanticDirt::BOUNDS);
    }
    fn reconcile_bounds_for_subtree(&mut self, node: &SemanticNodeRef) {
        use crate::mechanical_port::source::{
            artboard::Artboard,
            generated::component_base::ComponentBase,
            semantic::{
                semantic_provider::{root_transform_aabb, semantic_bounds},
                semantic_snapshot::Bounds,
            },
        };
        let (boundary, artboard, owner) = {
            let node = node.borrow();
            (
                node.is_boundary_node,
                node.boundary_artboard.clone(),
                node.core_owner.clone(),
            )
        };
        let bounds = if boundary {
            artboard.and_then(|artboard| {
                let rect = artboard.with_downcast::<Artboard, _>(|artboard| Bounds {
                    min_x: 0.0,
                    min_y: 0.0,
                    max_x: artboard.width(),
                    max_y: artboard.height(),
                })?;
                Some(root_transform_aabb(&artboard, rect))
            })
        } else {
            owner
                .filter(|owner| owner.is_type_of(ComponentBase::TYPE_KEY))
                .map(|owner| semantic_bounds(Some(&owner)))
        };
        if let Some(bounds) = bounds {
            let mut node = node.borrow_mut();
            if node.bounds != bounds {
                node.bounds = bounds;
                self.dirty_bounds_nodes.insert(node.id);
            }
        }
        let children = node.borrow().children.clone();
        for child in children {
            self.reconcile_bounds_for_subtree(&child);
        }
    }
    fn ensure_node_id(&mut self, node: &mut SemanticNode) {
        if node.id == 0 {
            while self.nodes_by_id.contains_key(&self.next_local_id) {
                self.next_local_id = self.next_local_id.wrapping_add(1);
            }
            node.id = self.next_local_id;
            self.next_local_id = self.next_local_id.wrapping_add(1);
        } else if node.id >= self.next_local_id {
            self.next_local_id = node.id.wrapping_add(1);
        }
    }
    fn add_child(&mut self, parent: Option<SemanticNodeRef>, child: SemanticNodeRef) {
        let id = child.borrow().id;
        if id != 0
            && self
                .nodes_by_id
                .get(&id)
                .is_some_and(|n| !Rc::ptr_eq(n, &child))
        {
            child.borrow_mut().id = 0;
        }
        self.ensure_node_id(&mut child.borrow_mut());
        let id = child.borrow().id;
        self.nodes_by_id.entry(id).or_insert_with(|| child.clone());
        if let Some(parent) = parent {
            // Our layer (UNIV-7604): a parent with no id has not joined yet,
            // and its own `add_child` gives it one and indexes it. Indexed
            // here it would sit under 0, where a request for 0 reaches it and
            // no removal takes it out. Upstream indexes it under its id, 0
            // included (src/semantic/semantic_manager.cpp, addChild), and
            // registers records in table order, so a file that writes a box's
            // record after a box it holds reaches it on load. A parent from
            // another artboard's tree has its id already.
            let parent_id = parent.borrow().id;
            if parent_id != 0 {
                self.nodes_by_id
                    .entry(parent_id)
                    .or_insert_with(|| parent.clone());
            }
            child.borrow_mut().parent = Rc::downgrade(&parent);
            parent.borrow_mut().children.push(child);
        } else {
            child.borrow_mut().parent = std::rc::Weak::new();
            self.roots.push(child);
        }
        self.mark_dirty(SemanticDirt::STRUCTURE);
    }
    fn remove_child(&mut self, node: &SemanticNodeRef) {
        if let Some(parent) = node.borrow().parent() {
            parent
                .borrow_mut()
                .children
                .retain(|n| !Rc::ptr_eq(n, node));
        } else {
            self.roots.retain(|n| !Rc::ptr_eq(n, node));
        }
        node.borrow_mut().parent = std::rc::Weak::new();
        self.nodes_by_id.remove(&node.borrow().id);
        self.mark_dirty(SemanticDirt::STRUCTURE);
    }
    fn normalize_label(input: &str) -> String {
        let mut result = String::with_capacity(input.len());
        let mut last_was_space = true;
        for character in input.chars() {
            if u32::from(character) <= u32::from(b' ') {
                if !last_was_space && !result.is_empty() {
                    result.push(' ');
                    last_was_space = true;
                }
            } else {
                result.push(character);
                last_was_space = false;
            }
        }
        if result.ends_with(' ') {
            result.pop();
        }
        result
    }
    fn collect_labels(
        node: &SemanticNodeRef,
        text: &mut String,
        image: &mut String,
        absorbed: &mut HashSet<u32>,
    ) {
        if Self::is_hidden_node(node) {
            return;
        }
        if Self::is_passed_through(node) {
            let children = node.borrow().children.clone();
            for child in children {
                Self::collect_labels(&child, text, image, absorbed);
            }
            return;
        }
        let n = node.borrow();
        if is_interactive_role_value(n.role) {
            return;
        }
        absorbed.insert(n.id);
        if n.role == 7 && !n.label.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&n.label);
        } else if n.role == 8 && image.is_empty() && !n.label.is_empty() {
            image.push_str(&n.label);
        }
        let children = n.children.clone();
        drop(n);
        for child in children {
            Self::collect_labels(&child, text, image, absorbed);
        }
    }
    fn derive_visit(&mut self, node: &SemanticNodeRef) {
        if Self::is_hidden_node(node) {
            return;
        }
        let passed_through = Self::is_passed_through(node);
        let n = node.borrow();
        let children = n.children.clone();
        let derives = !passed_through && is_interactive_role_value(n.role) && n.label.is_empty();
        let id = n.id;
        drop(n);
        if derives {
            let mut text = String::new();
            let mut image = String::new();
            let mut absorbed = HashSet::new();
            for child in &children {
                Self::collect_labels(child, &mut text, &mut image, &mut absorbed);
            }
            let text = Self::normalize_label(&text);
            let label = if text.is_empty() {
                Self::normalize_label(&image)
            } else {
                text
            };
            if !label.is_empty() {
                self.derived_labels.insert(id, label);
                self.excluded_ids.extend(absorbed);
            }
        }
        for child in children {
            if !self.excluded_ids.contains(&child.borrow().id) {
                self.derive_visit(&child);
            }
        }
    }
    fn flatten_node(
        &self,
        node: &SemanticNodeRef,
        parent_id: i32,
        sibling: &mut u32,
        out: &mut Vec<SemanticsDiffNode>,
    ) {
        if Self::is_hidden_node(node) {
            return;
        }
        let passed_through = Self::is_passed_through(node);
        let n = node.borrow();
        let children = n.children.clone();
        if self.excluded_ids.contains(&n.id) || n.is_boundary_node || passed_through {
            drop(n);
            for child in children {
                self.flatten_node(&child, parent_id, sibling, out);
            }
            return;
        }
        let flat = SemanticsDiffNode {
            id: n.id,
            role: n.role,
            label: self
                .derived_labels
                .get(&n.id)
                .cloned()
                .unwrap_or_else(|| n.label.clone()),
            value: n.value.clone(),
            hint: n.hint.clone(),
            state_flags: n.state_flags,
            trait_flags: n.trait_flags,
            heading_level: n.heading_level,
            min_x: n.bounds.min_x,
            min_y: n.bounds.min_y,
            max_x: n.bounds.max_x,
            max_y: n.bounds.max_y,
            parent_id,
            sibling_index: *sibling,
        };
        *sibling = (*sibling).wrapping_add(1);
        let id = n.id;
        drop(n);
        out.push(flat);
        let mut child_sibling = 0;
        for child in children {
            self.flatten_node(&child, id as i32, &mut child_sibling, out);
        }
    }
    /// Put each sibling list of `nodes` and beneath it in reading order.
    /// `artboard` is the artboard that holds where `nodes` are written. A
    /// list held by a CSS-mode artboard is read in the order it is written
    /// ([`Self::sort_written`]); any other list in upstream's visual order,
    /// top edge then left edge. Each list is asked on its own, so a
    /// Rive-made artboard nested in a CSS-mode one sorts its inside by
    /// position while its boundary takes its written place among the
    /// host's siblings, and the reverse the same way.
    fn sort_nodes(
        nodes: &mut [SemanticNodeRef],
        artboard: Option<CoreHandle>,
        written: &mut WrittenPlaces,
    ) {
        match artboard.filter(Self::is_css_artboard) {
            Some(artboard) => Self::sort_written(nodes, &artboard, written),
            None => Self::sort_visual(nodes),
        }
        for node in nodes {
            if !Self::is_hidden_node(node) {
                let artboard = Self::children_artboard(&node.borrow());
                Self::sort_nodes(&mut node.borrow_mut().children, artboard, written);
            }
        }
    }

    /// Nuxie: whether `artboard` is CSS-mode content, whose semantics are
    /// read in written order.
    fn is_css_artboard(artboard: &CoreHandle) -> bool {
        use crate::mechanical_port::source::artboard::Artboard;
        artboard
            .with_downcast::<Artboard, _>(|artboard| artboard.base.base.is_css_mode())
            .unwrap_or(false)
    }

    /// Nuxie: the artboard that holds where `node` is written: a record's
    /// own artboard, and for a boundary the artboard of the host that
    /// places it (a nested artboard's host, or the list it is a row of).
    fn place_artboard(node: &SemanticNode) -> Option<CoreHandle> {
        let written = if node.is_boundary_node {
            Self::boundary_host(node)?
        } else {
            node.semantic_data.clone()?
        };
        written
            .with(|object| object.as_component()?.artboard_handle())
            .flatten()
    }

    /// Nuxie: the artboard that holds where `node`'s children are written.
    /// Every child of one parent belongs to one artboard, since a record
    /// finds its parent without leaving its artboard: a boundary's
    /// children are its artboard's, a record's its own artboard's.
    fn children_artboard(node: &SemanticNode) -> Option<CoreHandle> {
        if node.is_boundary_node {
            node.boundary_artboard.clone()
        } else {
            Self::place_artboard(node)
        }
    }

    /// Nuxie: the artboard that holds where the roots are written, the
    /// root artboard, as any root's place gives it.
    fn roots_artboard(&self) -> Option<CoreHandle> {
        self.roots
            .first()
            .and_then(|root| Self::place_artboard(&root.borrow()))
    }

    /// Nuxie: whether the siblings under `parent` (the roots for `None`)
    /// are read in written order, so a change of bounds never moves them.
    fn reads_written(&self, parent: Option<&SemanticNode>) -> bool {
        let artboard = match parent {
            Some(parent) => Self::children_artboard(parent),
            None => self.roots_artboard(),
        };
        artboard.as_ref().is_some_and(Self::is_css_artboard)
    }

    /// Nuxie: the host object that places a boundary's artboard.
    fn boundary_host(node: &SemanticNode) -> Option<CoreHandle> {
        use crate::mechanical_port::source::artboard::Artboard;
        node.boundary_artboard
            .as_ref()?
            .with_downcast::<Artboard, _>(Artboard::host)
            .flatten()
    }

    /// Nuxie: sort one sibling list of `artboard`, a CSS-mode artboard, by
    /// where each node is written in it: a record by its index in the
    /// artboard's objects; a boundary by its host's index, and a list
    /// row's boundary by its list's index, then its row in the list's
    /// order. A node whose place is not found keeps its place after the
    /// rest. The sort is stable and reads no bounds.
    fn sort_written(
        nodes: &mut [SemanticNodeRef],
        artboard: &CoreHandle,
        written: &mut WrittenPlaces,
    ) {
        if nodes.len() < 2 {
            return;
        }
        written.read_objects(artboard);
        for node in nodes.iter() {
            let node = node.borrow();
            if !node.is_boundary_node {
                continue;
            }
            if let Some(host) = Self::boundary_host(&node) {
                written.read_rows(&host);
            }
        }
        let Some(places) = written.objects.get(artboard).and_then(Option::as_ref) else {
            return;
        };
        let rows = &written.rows;
        let place = |node: &SemanticNodeRef| -> Option<(usize, usize)> {
            let node = node.borrow();
            if !node.is_boundary_node {
                return places
                    .get(node.semantic_data.as_ref()?)
                    .map(|&index| (index, 0));
            }
            let host = Self::boundary_host(&node)?;
            let index = *places.get(&host)?;
            let shown = node.boundary_artboard.as_ref()?;
            let row = rows
                .get(&host)
                .and_then(|rows| rows.get(shown))
                .copied()
                .unwrap_or(0);
            Some((index, row))
        };
        nodes.sort_by_cached_key(|node| {
            place(node).map_or((true, 0, 0), |(index, row)| (false, index, row))
        });
    }

    /// Upstream's `sortChildrenByVisualPosition`: by top edge, then left
    /// edge, a node with empty bounds after the rest.
    fn sort_visual(nodes: &mut [SemanticNodeRef]) {
        nodes.sort_by(|a, b| {
            let a = a.borrow().bounds;
            let b = b.borrow().bounds;
            let a_empty = a.is_empty_or_nan();
            let b_empty = b.is_empty_or_nan();
            if a_empty != b_empty {
                return if b_empty {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            if a_empty {
                return std::cmp::Ordering::Equal;
            }
            if a.min_y != b.min_y {
                return if a.min_y < b.min_y {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            if a.min_x < b.min_x {
                std::cmp::Ordering::Less
            } else if b.min_x < a.min_x {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
    }
    fn flatten(&self) -> Vec<SemanticsDiffNode> {
        let mut out = Vec::with_capacity(self.last_flat_snapshot.len());
        let mut sibling = 0;
        for root in &self.roots {
            self.flatten_node(root, -1, &mut sibling, &mut out);
        }
        out
    }
    fn children_map(nodes: &[SemanticsDiffNode]) -> HashMap<i32, Vec<u32>> {
        let mut grouped: HashMap<i32, Vec<(u32, u32)>> = HashMap::new();
        for n in nodes {
            grouped
                .entry(n.parent_id)
                .or_default()
                .push((n.sibling_index, n.id));
        }
        grouped
            .into_iter()
            .map(|(p, mut v)| {
                v.sort_by_key(|v| v.0);
                (p, v.into_iter().map(|v| v.1).collect())
            })
            .collect()
    }
    fn build_diff(
        current: &[SemanticsDiffNode],
        previous: &[SemanticsDiffNode],
        version: u64,
        frame: u64,
    ) -> SemanticsDiff {
        let mut d = SemanticsDiff {
            frame_number: frame,
            tree_version: version,
            ..Default::default()
        };
        let roots: Vec<_> = current.iter().filter(|n| n.parent_id == -1).collect();
        if roots.len() == 1 {
            d.root_id = roots[0].id;
        }
        let cm = Self::children_map(current);
        if previous.is_empty() {
            let mut seen = HashSet::new();
            for n in current {
                if seen.insert(n.parent_id) {
                    if let Some(ids) = cm.get(&n.parent_id) {
                        d.children_updated.push(SemanticsChildrenUpdate {
                            parent_id: n.parent_id,
                            child_ids: ids.clone(),
                        });
                    }
                }
                d.added.push(n.clone());
            }
            return d;
        }
        let ci: HashMap<_, _> = current.iter().map(|n| (n.id, n)).collect();
        let pi: HashMap<_, _> = previous.iter().map(|n| (n.id, n)).collect();
        let pm = Self::children_map(previous);
        for n in previous {
            if !ci.contains_key(&n.id) {
                d.removed.push(n.id);
            }
        }
        for n in current {
            let Some(p) = pi.get(&n.id) else {
                d.added.push(n.clone());
                continue;
            };
            if p.parent_id != n.parent_id || p.sibling_index != n.sibling_index {
                d.moved.push(n.clone());
            }
            if p.role != n.role
                || p.label != n.label
                || p.value != n.value
                || p.hint != n.hint
                || p.heading_level != n.heading_level
                || p.state_flags != n.state_flags
                || p.trait_flags != n.trait_flags
            {
                d.updated_semantic.push(n.clone());
            }
            if p.min_x != n.min_x || p.min_y != n.min_y || p.max_x != n.max_x || p.max_y != n.max_y
            {
                d.updated_geometry.push(SemanticsBoundsUpdate {
                    id: n.id,
                    min_x: n.min_x,
                    min_y: n.min_y,
                    max_x: n.max_x,
                    max_y: n.max_y,
                });
            }
        }
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        for n in current.iter().chain(previous) {
            if seen.insert(n.parent_id) {
                order.push(n.parent_id);
            }
        }
        for p in order {
            let c = cm.get(&p).cloned().unwrap_or_default();
            let old = pm.get(&p).cloned().unwrap_or_default();
            if c != old {
                d.children_updated.push(SemanticsChildrenUpdate {
                    parent_id: p,
                    child_ids: c,
                });
            }
        }
        d
    }
    fn patch_incremental(&mut self) -> SemanticsDiff {
        let mut d = SemanticsDiff {
            frame_number: crate::mechanical_port::source::artboard::Artboard::frame_id(),
            ..Default::default()
        };
        for entry in &mut self.last_flat_snapshot {
            if let Some(node) = self.nodes_by_id.get(&entry.id) {
                let n = node.borrow();
                if self.dirty_bounds_nodes.contains(&entry.id) && (entry.bounds() != n.bounds) {
                    entry.set_bounds(n.bounds);
                    d.updated_geometry.push(SemanticsBoundsUpdate {
                        id: entry.id,
                        min_x: entry.min_x,
                        min_y: entry.min_y,
                        max_x: entry.max_x,
                        max_y: entry.max_y,
                    });
                }
                if self.dirty_content_nodes.contains(&entry.id) {
                    let label = self.derived_labels.get(&entry.id).unwrap_or(&n.label);
                    if entry.role != n.role
                        || &entry.label != label
                        || entry.value != n.value
                        || entry.hint != n.hint
                        || entry.state_flags != n.state_flags
                        || entry.trait_flags != n.trait_flags
                        || entry.heading_level != n.heading_level
                    {
                        entry.role = n.role;
                        entry.label = label.clone();
                        entry.value = n.value.clone();
                        entry.hint = n.hint.clone();
                        entry.state_flags = n.state_flags;
                        entry.trait_flags = n.trait_flags;
                        entry.heading_level = n.heading_level;
                        d.updated_semantic.push(entry.clone());
                    }
                }
            }
        }
        d.root_id = self.root_id;
        d
    }
    fn refresh(&mut self) {
        let structure = self.dirt.contains(SemanticDirt::STRUCTURE);
        let mut bounds = self.dirt.contains(SemanticDirt::BOUNDS);
        let content = self.dirt.contains(SemanticDirt::CONTENT);
        if !self.dirty_boundary_ids.is_empty() {
            for id in self.dirty_boundary_ids.iter().copied().collect::<Vec<_>>() {
                if let Some(node) = self.nodes_by_id.get(&id).cloned() {
                    self.reconcile_bounds_for_subtree(&node);
                }
            }
            self.dirty_boundary_ids.clear();
            if !self.dirty_bounds_nodes.is_empty() {
                bounds = true;
            }
        }
        if !structure && !bounds && !content {
            return;
        }
        let mut needs_reorder = false;
        if bounds && !structure && !self.last_flat_snapshot.is_empty() {
            let mut parents = Vec::new();
            let mut root_moved = false;
            for id in &self.dirty_bounds_nodes {
                let Some(node) = self.nodes_by_id.get(id) else {
                    continue;
                };
                if let Some(parent) = node.borrow().parent() {
                    if !parents
                        .iter()
                        .any(|candidate| Rc::ptr_eq(candidate, &parent))
                    {
                        parents.push(parent);
                    }
                } else {
                    root_moved = true;
                }
            }
            // A list read in written order keeps its order whatever moves.
            needs_reorder = parents.iter().any(|parent| {
                let parent = parent.borrow();
                parent.children.len() > 1
                    && !Self::nodes_in_visual_order(&parent.children)
                    && !self.reads_written(Some(&*parent))
            }) || (root_moved
                && self.roots.len() > 1
                && !Self::nodes_in_visual_order(&self.roots)
                && !self.reads_written(None));
        }
        // Content changes can invalidate absorbed children, a derived label,
        // or an interactive node whose explicit label has been cleared. The
        // incremental path reuses the previous derivation, so flatten again.
        let rederive = content
            && self.dirty_content_nodes.iter().any(|id| {
                if self.excluded_ids.contains(id) || self.derived_labels.contains_key(id) {
                    return true;
                }
                self.nodes_by_id.get(id).is_some_and(|node| {
                    let node = node.borrow();
                    is_interactive_role_value(node.role)
                        && node.label.is_empty()
                        && !node.children.is_empty()
                })
            });
        if structure || rederive || needs_reorder || self.last_flat_snapshot.is_empty() {
            if structure || needs_reorder || self.last_flat_snapshot.is_empty() {
                let artboard = self.roots_artboard();
                Self::sort_nodes(&mut self.roots, artboard, &mut WrittenPlaces::default());
            }
            self.derived_labels.clear();
            self.excluded_ids.clear();
            for root in self.roots.clone() {
                self.derive_visit(&root);
            }
            let flat = self.flatten();
            let diff = Self::build_diff(
                &flat,
                &self.last_flat_snapshot,
                self.version.wrapping_add(1),
                crate::mechanical_port::source::artboard::Artboard::frame_id(),
            );
            if !diff.is_empty() {
                self.version = self.version.wrapping_add(1);
                self.last_diff = diff;
                self.last_flat_snapshot = flat;
                self.index_snapshot();
            }
        } else {
            let mut diff = self.patch_incremental();
            if !diff.is_empty() {
                self.version = self.version.wrapping_add(1);
                diff.tree_version = self.version;
                self.last_diff = diff;
            }
        }
        self.dirt = SemanticDirt::NONE;
        self.dirty_content_nodes.clear();
        self.dirty_bounds_nodes.clear();
        self.dirty_boundary_ids.clear();
    }

    fn nodes_in_visual_order(nodes: &[SemanticNodeRef]) -> bool {
        let mut previous: Option<
            crate::mechanical_port::source::semantic::semantic_snapshot::Bounds,
        > = None;
        for node in nodes {
            let bounds = node.borrow().bounds;
            if bounds.is_empty_or_nan() {
                continue;
            }
            if let Some(previous_bounds) = previous {
                if bounds.min_y < previous_bounds.min_y
                    || (bounds.min_y == previous_bounds.min_y
                        && bounds.min_x < previous_bounds.min_x)
                {
                    return false;
                }
            }
            previous = Some(bounds);
        }
        true
    }
    fn focus_data_for_node(
        &self,
        node_id: u32,
    ) -> Option<crate::mechanical_port::source::core::CoreHandle> {
        let node = self.node_by_id(node_id)?;
        if !self.is_in_tree(Some(&node)) {
            return None;
        }
        node.borrow().semantic_data.clone()
    }

    pub fn request_focus(&self, node_id: u32) -> bool {
        request_data_focus(self.focus_data_for_node(node_id))
    }

    /// Refresh and borrow the complete current tree without consuming the latest diff.
    /// Hosts capture this after advancing their owned runtime occurrence; presentation
    /// ownership and publication of that capture remain the host's responsibility.
    pub fn snapshot(&mut self) -> &[SemanticsDiffNode] {
        self.refresh();
        &self.last_flat_snapshot
    }

    pub fn drain_diff(&mut self) -> SemanticsDiff {
        self.refresh();
        std::mem::take(&mut self.last_diff)
    }

    /// The unique semantic root ID, or zero for an empty/multiple-root tree.
    pub fn root_id(&self) -> u32 {
        self.root_id
    }

    fn index_snapshot(&mut self) {
        self.snapshot_ids.clear();
        self.root_id = 0;
        let mut roots = 0;
        for node in &self.last_flat_snapshot {
            self.snapshot_ids.insert(node.id);
            if node.parent_id == -1 {
                self.root_id = node.id;
                roots += 1;
            }
        }
        if roots != 1 {
            self.root_id = 0;
        }
    }

    /// Artboard-space geometry from the current flat snapshot, without refresh.
    pub fn bounds_snapshot(&self) -> Vec<SemanticsBoundsUpdate> {
        self.last_flat_snapshot
            .iter()
            .map(|node| SemanticsBoundsUpdate {
                id: node.id,
                min_x: node.min_x,
                min_y: node.min_y,
                max_x: node.max_x,
                max_y: node.max_y,
            })
            .collect()
    }
}

fn request_data_focus(data: Option<crate::mechanical_port::source::core::CoreHandle>) -> bool {
    data.is_some_and(|data| {
        crate::mechanical_port::source::semantic::semantic_data::SemanticData::request_focus_handle(
            &data,
        )
    })
}

#[cfg(test)]
#[path = "semantic_reading_order_tests.rs"]
mod semantic_reading_order_tests;
