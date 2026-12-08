//! Our layer (UNIV-7604): the tree as a batch of commands will leave it,
//! the one way a batch check asks about ancestry. It starts as the live
//! tree; the check then records the batch into it in the order the batch
//! applies: the drops, the creates, each `Set` of a solo's active component
//! and each move. Every question a check asks (a parent, a child, what sits
//! above or under a box, whether a layout reaches it) is answered from the
//! tree as recorded so far.
//!
//! It is a child module of the check (`artboard_command_check`), and only
//! it reads the live tree: its live reads are private here, and the check
//! is a sibling of the module that applies a batch, so the apply side's
//! live helpers are not in its reach either.
use super::super::artboard_commands::{Target, is_layout_kind};
use crate::keyed_row_artboard::KeyedRowArtboard;
use crate::mechanical_port::source::{
    artboard_component_list::ArtboardComponentList,
    core::{Core, CoreHandle},
    generated::{
        layout::layout_component_style_base::LayoutComponentStyleBase,
        layout_component_base::LayoutComponentBase, node_base::NodeBase,
        shapes::shape_base::ShapeBase, solo_base::SoloBase,
    },
    layout_component::{LayoutAncestry, is_transparent_layout_container, layout_reaches},
    nested_artboard::NestedArtboard,
    solo::Solo,
};
use std::collections::{HashMap, HashSet};

/// A place in the tree as the batch will leave it: an object that existed
/// before the batch, or one it creates (by position among its creates).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Place {
    Old(CoreHandle),
    New(usize),
}

impl Place {
    pub(super) fn of(target: &Target) -> Self {
        match target {
            Target::Existing(handle, _) => Self::Old(handle.clone()),
            Target::New(index) => Self::New(*index),
        }
    }
}

/// An object the batch creates: its kind and where it is placed. A key
/// frame interpolator takes a slot and no place: its parent is None.
struct Created {
    kind: u16,
    parent: Option<Place>,
    after: Option<Place>,
}

/// Doubly-linked child list for one materialized parent in `TreeAfter`, so
/// `apply_move` and `place_create` unlink and insert in O(1) without scanning
/// or shifting a child vector (UNIV-8216).
#[derive(Default)]
struct ChildList {
    places: Vec<Place>,
    prev: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    alive: Vec<bool>,
    head: Option<usize>,
    tail: Option<usize>,
    /// Last live node index for each `Place` (matching `rposition` in
    /// `sibling_seat_index`).
    last_node: HashMap<Place, usize>,
}

impl ChildList {
    fn from_places(initial: Vec<Place>) -> Self {
        let len = initial.len();
        let mut list = Self {
            places: Vec::with_capacity(len),
            prev: Vec::with_capacity(len),
            next: Vec::with_capacity(len),
            alive: Vec::with_capacity(len),
            head: None,
            tail: None,
            last_node: HashMap::with_capacity(len),
        };
        for place in initial {
            list.push_back(place);
        }
        list
    }

    fn push_back(&mut self, place: Place) -> usize {
        let idx = self.places.len();
        self.places.push(place.clone());
        self.prev.push(self.tail);
        self.next.push(None);
        self.alive.push(true);
        if let Some(t) = self.tail {
            self.next[t] = Some(idx);
        } else {
            self.head = Some(idx);
        }
        self.tail = Some(idx);
        self.last_node.insert(place, idx);
        idx
    }

    fn insert_after_node(&mut self, after_idx: Option<usize>, place: Place) -> usize {
        let idx = self.places.len();
        let next_node = match after_idx {
            Some(a) => self.next[a],
            None => self.head,
        };
        self.places.push(place.clone());
        self.prev.push(after_idx);
        self.next.push(next_node);
        self.alive.push(true);
        match after_idx {
            Some(a) => self.next[a] = Some(idx),
            None => self.head = Some(idx),
        }
        match next_node {
            Some(n) => self.prev[n] = Some(idx),
            None => self.tail = Some(idx),
        }
        self.last_node.insert(place, idx);
        idx
    }

    fn seat_place(
        &mut self,
        place: Place,
        after: Option<&Place>,
        is_style: impl Fn(&Place) -> bool,
    ) -> Option<usize> {
        let after_idx = match after {
            Some(a) => match self.last_node.get(a).copied() {
                Some(idx) => Some(idx),
                None => {
                    return {
                        let prev_of_inserted = self.tail;
                        self.push_back(place);
                        prev_of_inserted
                    };
                }
            },
            None => self.head.filter(|&h| is_style(&self.places[h])),
        };
        self.insert_after_node(after_idx, place);
        after_idx
    }

    fn unlink(&mut self, place: &Place) -> Option<Option<usize>> {
        // Match `iter().position(|child| child == element)` (first live match).
        let idx = if let Some(&last) = self.last_node.get(place) {
            // Almost all children are unique; check if there is an earlier live duplicate only if needed.
            let mut cur = self.head;
            let mut found = None;
            while let Some(n) = cur {
                if &self.places[n] == place {
                    found = Some(n);
                    break;
                }
                if n == last {
                    found = Some(last);
                    break;
                }
                cur = self.next[n];
            }
            found?
        } else {
            return None;
        };
        let p = self.prev[idx];
        let n = self.next[idx];
        self.alive[idx] = false;
        match p {
            Some(pi) => self.next[pi] = n,
            None => self.head = n,
        }
        match n {
            Some(ni) => self.prev[ni] = p,
            None => self.tail = p,
        }
        if self.last_node.get(place).copied() == Some(idx) {
            self.last_node.remove(place);
            // Restore an earlier live duplicate if one exists.
            let mut back = p;
            while let Some(b) = back {
                if &self.places[b] == place {
                    self.last_node.insert(place.clone(), b);
                    break;
                }
                back = self.prev[b];
            }
        }
        Some(p)
    }

    /// Unlink the known unique node of `place` in O(1) when moving a box
    /// (every layout box appears at most once in its parent's children).
    fn unlink_last(&mut self, place: &Place) -> Option<Option<usize>> {
        let idx = self.last_node.remove(place)?;
        let p = self.prev[idx];
        let n = self.next[idx];
        self.alive[idx] = false;
        match p {
            Some(pi) => self.next[pi] = n,
            None => self.head = n,
        }
        match n {
            Some(ni) => self.prev[ni] = p,
            None => self.tail = p,
        }
        Some(p)
    }

    fn collect_places(&self) -> Vec<Place> {
        let mut out = Vec::new();
        let mut cur = self.head;
        while let Some(n) = cur {
            out.push(self.places[n].clone());
            cur = self.next[n];
        }
        out
    }
}

/// The tree as the batch will leave it, recorded so far. A parent's
/// children are read from the live tree the first time they are asked for.
#[derive(Default)]
pub(super) struct TreeAfter {
    creates: Vec<Created>,
    dropped: HashSet<CoreHandle>,
    children: HashMap<Place, ChildList>,
    parents: HashMap<Place, Option<Place>>,
    /// Each solo a `Set` of the batch shows another component of, with
    /// that component.
    shown: HashMap<Place, Place>,
}

fn live_parent(object: &CoreHandle) -> Option<CoreHandle> {
    object
        .with(|object| object.component_parent_handle())
        .flatten()
}

fn live_children(object: &CoreHandle) -> Vec<CoreHandle> {
    object
        .with(|object| {
            object
                .as_container_component()
                .map(|container| container.children().to_vec())
        })
        .flatten()
        .unwrap_or_default()
}

impl TreeAfter {
    /// The live tree, before anything of the batch is recorded.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Whether the object at `place` is of the kind `type_key` or one
    /// derived from it.
    fn is_kind(&self, place: &Place, type_key: u16) -> bool {
        match place {
            Place::Old(handle) => handle.is_type_of(type_key),
            Place::New(index) => {
                let kind = self.creates[*index].kind;
                kind == type_key || Core::has_ancestor(kind, type_key)
            }
        }
    }

    fn kind(&self, place: &Place) -> u16 {
        match place {
            Place::Old(handle) => handle.core_type().unwrap_or_default(),
            Place::New(index) => self.creates[*index].kind,
        }
    }

    fn children(&mut self, parent: &Place) -> &mut ChildList {
        if !self.children.contains_key(parent) {
            let initial: Vec<Place> = match parent {
                Place::Old(handle) => live_children(handle)
                    .into_iter()
                    .filter(|child| !self.dropped.contains(child))
                    .map(Place::Old)
                    .collect(),
                Place::New(_) => Vec::new(),
            };
            let mut list = ChildList::from_places(initial);
            for (index, created) in self.creates.iter().enumerate() {
                if created.parent.as_ref() != Some(parent) {
                    continue;
                }
                let after = created.after.clone();
                let creates = &self.creates;
                list.seat_place(Place::New(index), after.as_ref(), |first| {
                    Self::is_kind_with(creates, first, LayoutComponentStyleBase::TYPE_KEY)
                });
            }
            self.children.insert(parent.clone(), list);
        }
        self.children.get_mut(parent).expect("just read")
    }

    fn is_kind_with(creates: &[Created], place: &Place, type_key: u16) -> bool {
        match place {
            Place::Old(handle) => handle.is_type_of(type_key),
            Place::New(index) => {
                let kind = creates[*index].kind;
                kind == type_key || Core::has_ancestor(kind, type_key)
            }
        }
    }

    /// The parent of `place`, None at the artboard.
    pub(super) fn parent(&self, place: &Place) -> Option<Place> {
        if let Some(parent) = self.parents.get(place) {
            return parent.clone();
        }
        match place {
            Place::Old(handle) => live_parent(handle).map(Place::Old),
            Place::New(index) => self.creates[*index].parent.clone(),
        }
    }

    /// Whether `place` is `ancestor` or under it.
    pub(super) fn is_within(&self, place: &Place, ancestor: &Place) -> bool {
        let mut current = Some(place.clone());
        while let Some(node) = current {
            if &node == ancestor {
                return true;
            }
            current = self.parent(&node);
        }
        false
    }

    /// Whether the object at `place` is a layout box.
    pub(super) fn is_box(&self, place: &Place) -> bool {
        LayoutAncestry::is_layout_box(self, place)
    }

    /// Whether `child` is a child of `parent`. Checked directly through
    /// `child`'s parent so validating `after` on many creates under one parent
    /// stays O(1) without materializing or scanning `parent`'s child list.
    pub(super) fn is_child(&self, parent: &Place, child: &Place) -> bool {
        if let Place::Old(handle) = child
            && self.dropped.contains(handle)
        {
            return false;
        }
        if let Place::Old(handle) = parent
            && handle
                .with(|object| object.as_container_component().is_none())
                .unwrap_or(true)
        {
            return false;
        }
        self.parent(child).as_ref() == Some(parent)
    }

    /// Whether a shape sits above `place` (`ShapeAboveBox`).
    pub(super) fn shape_above(&self, place: &Place) -> bool {
        let mut current = self.parent(place);
        while let Some(node) = current {
            if self.is_kind(&node, ShapeBase::TYPE_KEY) {
                return true;
            }
            current = self.parent(&node);
        }
        false
    }

    /// The kind of the first nested artboard, component list or keyed row
    /// host at or under `place`, if any.
    pub(super) fn host_within(&mut self, place: &Place) -> Option<u16> {
        let mut stack = vec![place.clone()];
        while let Some(node) = stack.pop() {
            if self.is_kind(&node, NestedArtboard::TYPE_KEY)
                || self.is_kind(&node, ArtboardComponentList::TYPE_KEY)
                || self.is_kind(&node, KeyedRowArtboard::TYPE_KEY)
            {
                return Some(self.kind(&node));
            }
            let children = self.children(&node).collect_places();
            stack.extend(children);
        }
        None
    }

    /// Whether the layout reaches the box at `place`, so that the layout
    /// pass lays out what is placed under it: the pass's own walk
    /// (`layout_reaches`), over this tree.
    pub(super) fn layout_reaches(&self, place: &Place) -> bool {
        layout_reaches(self, place)
    }

    /// Every object of `objects` inside one of `elements`, the elements too,
    /// as the tree stands.
    pub(super) fn objects_within(
        &self,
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
            let mut current = Some(Place::Old(object.clone()));
            let answer = loop {
                let Some(Place::Old(node)) = current else {
                    break false;
                };
                if let Some(&known) = inside.get(&node) {
                    break known;
                }
                current = self.parent(&Place::Old(node.clone()));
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

    /// Record the batch's drops: `dropped` is every object inside a dropped
    /// element, the elements too. Called before any create is placed.
    pub(super) fn drop_objects(&mut self, dropped: HashSet<CoreHandle>) {
        debug_assert!(self.creates.is_empty() && self.children.is_empty());
        self.dropped = dropped;
    }

    /// Record the batch's next create, of `kind`, placed under `parent`
    /// after `after`. Called in batch order, before any move.
    pub(super) fn place_create(&mut self, kind: u16, parent: Place, after: Option<Place>) {
        let index = self.creates.len();
        if let Some(list) = self.children.get_mut(&parent) {
            let creates = &self.creates;
            list.seat_place(Place::New(index), after.as_ref(), |first| {
                Self::is_kind_with(creates, first, LayoutComponentStyleBase::TYPE_KEY)
            });
        }
        self.creates.push(Created {
            kind,
            parent: Some(parent),
            after,
        });
    }

    /// Record the batch's next create, of `kind`, which takes no place (a
    /// key frame interpolator): it keeps the creates' positions in step.
    pub(super) fn place_placeless(&mut self, kind: u16) {
        self.creates.push(Created {
            kind,
            parent: None,
            after: None,
        });
    }

    /// Record a `Set` that makes the solo at `solo` show `component`.
    pub(super) fn show(&mut self, solo: Place, component: Place) {
        self.shown.insert(solo, component);
    }

    /// Move `element` under `parent` after `after`; answers whether that
    /// changed the tree.
    pub(super) fn apply_move(
        &mut self,
        element: &Place,
        parent: &Place,
        after: Option<&Place>,
    ) -> bool {
        let old_parent = self.parent(element).expect("a moved box has a parent");
        let old_prev = self
            .children(&old_parent)
            .unlink_last(element)
            .expect("a child of its parent");
        // Ensure `parent`'s list is materialized before borrowing `creates`.
        let _ = self.children(parent);
        let creates = &self.creates;
        let list = self.children.get_mut(parent).expect("just materialized");
        let new_prev = list.seat_place(element.clone(), after, |first| {
            Self::is_kind_with(creates, first, LayoutComponentStyleBase::TYPE_KEY)
        });
        self.parents.insert(element.clone(), Some(parent.clone()));
        old_parent != *parent || new_prev != old_prev
    }
}

impl LayoutAncestry for TreeAfter {
    type Node = Place;

    fn parent(&self, node: &Place) -> Option<Place> {
        TreeAfter::parent(self, node)
    }

    fn is_layout_box(&self, node: &Place) -> bool {
        match node {
            Place::Old(handle) => handle.is_type_of(LayoutComponentBase::TYPE_KEY),
            Place::New(index) => is_layout_kind(self.creates[*index].kind),
        }
    }

    fn is_transparent(&self, node: &Place) -> bool {
        match node {
            Place::Old(handle) => is_transparent_layout_container(handle),
            Place::New(index) => {
                self.creates[*index].kind == NodeBase::TYPE_KEY
                    || self.is_kind(node, SoloBase::TYPE_KEY)
            }
        }
    }

    /// A solo's active component as the batch's sets leave it; a solo no
    /// set of the batch names shows what it shows now, and one the batch
    /// creates without such a set shows none.
    fn solo_active(&self, node: &Place) -> Option<Option<Place>> {
        if !self.is_kind(node, SoloBase::TYPE_KEY) {
            return None;
        }
        if let Some(shown) = self.shown.get(node) {
            return Some(Some(shown.clone()));
        }
        match node {
            Place::Old(handle) => {
                handle.with_downcast::<Solo, _>(|solo| solo.active_component().map(Place::Old))
            }
            Place::New(_) => Some(None),
        }
    }
}
