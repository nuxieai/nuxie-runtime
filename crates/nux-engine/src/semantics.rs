//! Flat DOD accessibility/semantics pool (`SemanticsTable`, `SemanticData = 668`)
//! and single-pass preorder snapshot builder.

use std::collections::HashMap;

use nux_kernels::math::{aabb::Aabb, vec2d::Vec2D};

use crate::id::{BoxId, NodeIdx, SemanticId};
use crate::input::InputTable;
use crate::layout::LayoutTable;
use crate::nxcb::BorrowedValue;
use crate::transform::TransformTable;
use crate::tree::{NodeFlags, TreeTable};

/// Schema type key for `SemanticData`.
pub const TYPE_SEMANTIC_DATA: u16 = 668;

/// Schema property keys for `SemanticData` (668).
pub const PROP_SEMANTIC_ROLE: u16 = 982;
pub const PROP_SEMANTIC_LABEL: u16 = 983;
pub const PROP_SEMANTIC_VALUE: u16 = 984;
pub const PROP_SEMANTIC_HINT: u16 = 985;
pub const PROP_SEMANTIC_HEADING_LEVEL: u16 = 986;
pub const PROP_SEMANTIC_TRAIT_FLAGS: u16 = 987;
pub const PROP_SEMANTIC_STATE_FLAGS: u16 = 988;
pub const PROP_SEMANTIC_IS_EXPANDABLE: u16 = 989;
pub const PROP_SEMANTIC_IS_SELECTABLE: u16 = 990;
pub const PROP_SEMANTIC_IS_CHECKABLE: u16 = 991;
pub const PROP_SEMANTIC_IS_TOGGLEABLE: u16 = 992;
pub const PROP_SEMANTIC_IS_REQUIRABLE: u16 = 993;
pub const PROP_SEMANTIC_IS_ENABLABLE: u16 = 994;
pub const PROP_SEMANTIC_IS_FOCUSABLE: u16 = 995;
pub const PROP_SEMANTIC_IS_EXPANDED: u16 = 996;
pub const PROP_SEMANTIC_IS_SELECTED: u16 = 997;
pub const PROP_SEMANTIC_IS_CHECKED: u16 = 998;
pub const PROP_SEMANTIC_IS_TOGGLED: u16 = 1000;
pub const PROP_SEMANTIC_IS_REQUIRED: u16 = 1001;
pub const PROP_SEMANTIC_IS_DISABLED: u16 = 1002;
pub const PROP_SEMANTIC_IS_FOCUSED: u16 = 1003;
pub const PROP_SEMANTIC_IS_HIDDEN: u16 = 1004;
pub const PROP_SEMANTIC_IS_LIVE_REGION: u16 = 1005;
pub const PROP_SEMANTIC_IS_READ_ONLY: u16 = 1006;
pub const PROP_SEMANTIC_IS_MODAL: u16 = 1007;
pub const PROP_SEMANTIC_IS_OBSCURED: u16 = 1008;
pub const PROP_SEMANTIC_IS_MULTILINE: u16 = 1009;

pub const TRAIT_BIT_FOCUSABLE: u32 = 1 << 6;
pub const STATE_BIT_DISABLED: u32 = 1 << 6;
pub const STATE_BIT_FOCUSED: u32 = 1 << 7;
pub const STATE_BIT_HIDDEN: u32 = 1 << 8;

pub struct SemanticEntry {
    pub alive: bool,
    pub semantic_id: u32,
    pub node: NodeIdx,
    pub owner_node: NodeIdx,
    pub role: u32,
    pub label: String,
    pub value: String,
    pub hint: String,
    pub heading_level: u32,
    pub trait_flags: u32,
    pub state_flags: u32,
}

/// Immutable snapshot entry emitted for platform accessibility bridges.
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticNodeSnapshot {
    pub semantic_id: u32,
    pub parent_id: u32,
    pub sibling_index: u32,
    pub node: NodeIdx,
    pub role: u32,
    pub label: String,
    pub value: String,
    pub hint: String,
    pub heading_level: u32,
    pub trait_flags: u32,
    pub state_flags: u32,
    pub actions: u32,
    pub bounds: Aabb,
    pub focused: bool,
}

/// Flat pool of `SemanticData` entries attached to scene nodes.
pub struct SemanticsTable {
    entries: Vec<SemanticEntry>,
    free_list: Vec<SemanticId>,
    owner_to_semantic: HashMap<NodeIdx, SemanticId>,
    id_to_semantic: HashMap<u32, SemanticId>,
    next_semantic_id: u32,
}

impl SemanticsTable {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            free_list: Vec::new(),
            owner_to_semantic: HashMap::new(),
            id_to_semantic: HashMap::new(),
            next_semantic_id: 1,
        }
    }

    #[inline]
    pub fn entry(&self, id: SemanticId) -> Option<&SemanticEntry> {
        self.entries.get(id.as_usize()).filter(|e| e.alive)
    }

    #[inline]
    pub fn owner_node(&self, id: SemanticId) -> Option<NodeIdx> {
        self.entry(id).map(|e| e.owner_node)
    }

    #[inline]
    pub fn semantic_id_for_owner(&self, owner: NodeIdx) -> Option<u32> {
        let &sem_id = self.owner_to_semantic.get(&owner)?;
        self.entry(sem_id).map(|e| e.semantic_id)
    }

    #[inline]
    pub fn entry_by_semantic_id(&self, semantic_id: u32) -> Option<&SemanticEntry> {
        let &sem_id = self.id_to_semantic.get(&semantic_id)?;
        self.entry(sem_id)
    }

    /// Whether the nearest `SemanticData` on `start` or an ancestor is disabled.
    pub fn nearest_disabled(&self, tree: &TreeTable, mut cursor: NodeIdx) -> bool {
        while cursor.is_some() {
            if let Some(&sem_id) = self.owner_to_semantic.get(&cursor)
                && let Some(e) = self.entry(sem_id)
            {
                return (e.state_flags & STATE_BIT_DISABLED) != 0;
            }
            cursor = tree.parent(cursor);
        }
        false
    }

    #[inline]
    pub fn is_focusable(&self, id: SemanticId) -> bool {
        self.entry(id)
            .is_some_and(|e| (e.trait_flags & TRAIT_BIT_FOCUSABLE) != 0)
    }

    pub fn alloc_semantic(&mut self, node: NodeIdx, owner_node: NodeIdx) -> SemanticId {
        let semantic_id = self.next_semantic_id;
        self.next_semantic_id = self.next_semantic_id.saturating_add(1).max(1);
        let id = if let Some(reused) = self.free_list.pop() {
            if let Some(e) = self.entries.get_mut(reused.as_usize()) {
                *e = SemanticEntry {
                    alive: true,
                    semantic_id,
                    node,
                    owner_node,
                    role: 0,
                    label: String::new(),
                    value: String::new(),
                    hint: String::new(),
                    heading_level: 0,
                    trait_flags: 0,
                    state_flags: 0,
                };
            }
            reused
        } else {
            let id = SemanticId(self.entries.len() as u32);
            self.entries.push(SemanticEntry {
                alive: true,
                semantic_id,
                node,
                owner_node,
                role: 0,
                label: String::new(),
                value: String::new(),
                hint: String::new(),
                heading_level: 0,
                trait_flags: 0,
                state_flags: 0,
            });
            id
        };
        self.owner_to_semantic.insert(owner_node, id);
        self.id_to_semantic.insert(semantic_id, id);
        id
    }

    pub fn retire_semantic(&mut self, id: SemanticId) {
        if let Some(e) = self.entries.get_mut(id.as_usize())
            && e.alive
        {
            e.alive = false;
            self.owner_to_semantic.remove(&e.owner_node);
            self.id_to_semantic.remove(&e.semantic_id);
            e.label.clear();
            e.value.clear();
            e.hint.clear();
            self.free_list.push(id);
        }
    }

    pub fn set_property(
        &mut self,
        id: SemanticId,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let Some(e) = self.entries.get_mut(id.as_usize()) else {
            return false;
        };
        if !e.alive {
            return false;
        }
        match (property, value) {
            (PROP_SEMANTIC_ROLE, BorrowedValue::Unsigned(v)) => e.role = v,
            (PROP_SEMANTIC_LABEL, BorrowedValue::Text(s)) => {
                e.label.clear();
                e.label.push_str(s);
            }
            (PROP_SEMANTIC_VALUE, BorrowedValue::Text(s)) => {
                e.value.clear();
                e.value.push_str(s);
            }
            (PROP_SEMANTIC_HINT, BorrowedValue::Text(s)) => {
                e.hint.clear();
                e.hint.push_str(s);
            }
            (PROP_SEMANTIC_HEADING_LEVEL, BorrowedValue::Unsigned(v)) => e.heading_level = v,
            (PROP_SEMANTIC_TRAIT_FLAGS, BorrowedValue::Unsigned(v)) => e.trait_flags = v,
            (PROP_SEMANTIC_STATE_FLAGS, BorrowedValue::Unsigned(v)) => e.state_flags = v,
            (PROP_SEMANTIC_IS_EXPANDABLE..=PROP_SEMANTIC_IS_FOCUSABLE, BorrowedValue::Bool(b)) => {
                let bit = 1u32 << (property - PROP_SEMANTIC_IS_EXPANDABLE);
                set_bit(&mut e.trait_flags, bit, b);
            }
            (PROP_SEMANTIC_IS_CHECKED, BorrowedValue::Unsigned(v)) => {
                e.state_flags = (e.state_flags & !(0b11 << 2)) | ((v & 0b11) << 2);
            }
            (PROP_SEMANTIC_IS_EXPANDED..=PROP_SEMANTIC_IS_MULTILINE, BorrowedValue::Bool(b))
                if property != PROP_SEMANTIC_IS_CHECKED =>
            {
                let bit = 1u32 << (property - PROP_SEMANTIC_IS_EXPANDED);
                set_bit(&mut e.state_flags, bit, b);
            }
            _ => return false,
        }
        true
    }

    /// Build a flat accessibility snapshot in preorder, skipping sleeping,
    /// collapsed, hidden-in-place, leaving, and semantically hidden subtrees.
    pub fn build_snapshot(
        &self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        input: &InputTable,
    ) -> Vec<SemanticNodeSnapshot> {
        let mut out = Vec::new();
        let mut root_sibling = 0u32;
        self.collect_preorder(
            tree,
            transforms,
            layout,
            input,
            NodeIdx::ROOT,
            0,
            &mut root_sibling,
            &mut out,
        );
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_preorder(
        &self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        input: &InputTable,
        node: NodeIdx,
        parent_semantic_id: u32,
        sibling_counter: &mut u32,
        out: &mut Vec<SemanticNodeSnapshot>,
    ) {
        let flags = tree.flags(node);
        if flags.intersects(NodeFlags(
            NodeFlags::ASLEEP.0
                | NodeFlags::COLLAPSED.0
                | NodeFlags::HIDDEN_IN_PLACE.0
                | NodeFlags::LEAVING.0,
        )) {
            return;
        }
        let mut child_parent_id = parent_semantic_id;
        let mut child_sibling_counter = 0u32;
        if let Some(&sem_id) = self.owner_to_semantic.get(&node)
            && let Some(e) = self.entry(sem_id)
        {
            if (e.state_flags & STATE_BIT_HIDDEN) != 0 {
                return;
            }
            let world = transforms.world(node);
            let rect = if tree.kind(node).is_layout_box() {
                layout.solved_rect(BoxId(tree.payload(node)))
            } else {
                layout.leaf_solved_rect(node)
            };
            let p0 = world * Vec2D::new(0.0, 0.0);
            let p1 = world * Vec2D::new(rect.width, rect.height);
            let bounds = Aabb::new(
                p0.x.min(p1.x),
                p0.y.min(p1.y),
                p0.x.max(p1.x),
                p0.y.max(p1.y),
            );
            let focused = input.focused_node() == Some(node);
            let mut state_flags = e.state_flags;
            if focused {
                state_flags |= STATE_BIT_FOCUSED;
            }
            let disabled = (state_flags & STATE_BIT_DISABLED) != 0;
            let pressable = tree.flags(node).contains(NodeFlags::PRESSABLE);
            let actions = if !disabled && pressable { 1u32 } else { 0u32 };
            let sib_idx = *sibling_counter;
            *sibling_counter = sibling_counter.saturating_add(1);
            out.push(SemanticNodeSnapshot {
                semantic_id: e.semantic_id,
                parent_id: parent_semantic_id,
                sibling_index: sib_idx,
                node,
                role: e.role,
                label: e.label.clone(),
                value: e.value.clone(),
                hint: e.hint.clone(),
                heading_level: e.heading_level,
                trait_flags: e.trait_flags,
                state_flags,
                actions,
                bounds,
                focused,
            });
            child_parent_id = e.semantic_id;
        }
        let mut child = tree.first_child(node);
        while child.is_some() {
            let counter = if child_parent_id == parent_semantic_id {
                &mut *sibling_counter
            } else {
                &mut child_sibling_counter
            };
            self.collect_preorder(
                tree,
                transforms,
                layout,
                input,
                child,
                child_parent_id,
                counter,
                out,
            );
            child = tree.next_sibling(child);
        }
    }
}

impl Default for SemanticsTable {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn set_bit(bits: &mut u32, mask: u32, on: bool) {
    if on {
        *bits |= mask;
    } else {
        *bits &= !mask;
    }
}
