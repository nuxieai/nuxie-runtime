//! Flat DOD pools for scroll containers (`ScrollConstraint`) and drag sources
//! (`DraggableConstraint`), including inertia physics, child scroll-offset
//! propagation, and direct `AnimationFollow` source sampling.

use std::collections::HashMap;

use crate::id::{BoxId, DragId, NodeIdx, ScrollId};
use crate::layout::LayoutTable;
use crate::nxcb::BorrowedValue;
use crate::transform::TransformTable;
use crate::tree::{DirtyBits, NodeFlags, NodeKind, TreeTable};

/// Schema type keys.
pub const TYPE_DRAGGABLE_CONSTRAINT: u16 = 520;
pub const TYPE_SCROLL_CONSTRAINT: u16 = 521;
pub const TYPE_DRAG_SOURCE: u16 = 60007;

/// `DraggableConstraint` (520) / `ScrollConstraint` (521) property keys.
pub const PROP_DRAG_DIRECTION: u16 = 722;
pub const PROP_SCROLL_SNAP: u16 = 724;
pub const PROP_SCROLL_OFFSET_X: u16 = 759;
pub const PROP_SCROLL_OFFSET_Y: u16 = 760;
pub const PROP_SCROLL_PERCENT_X: u16 = 761;
pub const PROP_SCROLL_PERCENT_Y: u16 = 762;
pub const PROP_SCROLL_INTERACTIVE: u16 = 891;
pub const PROP_SCROLL_THRESHOLD: u16 = 894;
pub const PROP_SCROLL_VELOCITY_X: u16 = 1023;
pub const PROP_SCROLL_VELOCITY_Y: u16 = 1024;
pub const PROP_SCROLL_DRAG_MULTIPLIER: u16 = 1029;
pub const PROP_SCROLL_WHEEL_INTERACTIVE: u16 = 467;

/// `DragSource` (60007) property keys.
pub const PROP_DRAG_SOURCE_AXIS: u16 = 60044;
pub const PROP_DRAG_SOURCE_ARMED_POS: u16 = 60045;
pub const PROP_DRAG_SOURCE_ARMED_NEG: u16 = 60046;
pub const PROP_DRAG_SOURCE_TRAVEL: u16 = 60047;

/// Exponential velocity decay rate per second for inertial scrolling.
const SCROLL_FRICTION: f32 = 6.0;
const SCROLL_STOP_VELOCITY: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ScrollDirection {
    Horizontal = 0,
    Vertical = 1,
    Both = 2,
}

impl ScrollDirection {
    fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Horizontal,
            1 => Self::Vertical,
            _ => Self::Both,
        }
    }

    #[inline]
    pub fn allows_x(self) -> bool {
        matches!(self, Self::Both | Self::Horizontal)
    }

    #[inline]
    pub fn allows_y(self) -> bool {
        matches!(self, Self::Both | Self::Vertical)
    }
}

pub struct ScrollEntry {
    pub alive: bool,
    pub node: NodeIdx,
    pub owner_box: BoxId,
    pub owner_node: NodeIdx,
    pub direction: ScrollDirection,
    pub offset_x: f32,
    pub offset_y: f32,
    pub velocity_x: f32,
    pub velocity_y: f32,
    pub content_width: f32,
    pub content_height: f32,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub interactive: bool,
    pub wheel_interactive: bool,
    pub snap: bool,
    pub threshold: f32,
    pub drag_multiplier: f32,
    pub active_drag: bool,
    last_applied_x: f32,
    last_applied_y: f32,
}

impl ScrollEntry {
    #[inline]
    pub fn max_scroll_x(&self) -> f32 {
        (self.content_width - self.viewport_width).max(0.0)
    }

    #[inline]
    pub fn max_scroll_y(&self) -> f32 {
        (self.content_height - self.viewport_height).max(0.0)
    }

    pub fn clamp_offsets(&mut self) {
        let max_x = self.max_scroll_x();
        let max_y = self.max_scroll_y();
        self.offset_x = self.offset_x.clamp(0.0, max_x);
        self.offset_y = self.offset_y.clamp(0.0, max_y);
    }
}

pub struct DragEntry {
    pub alive: bool,
    pub node: NodeIdx,
    pub owner_node: NodeIdx,
    pub direction: ScrollDirection,
    pub offset_x: f32,
    pub offset_y: f32,
    pub travel_x: f32,
    pub travel_y: f32,
    pub active: bool,
}

/// Statistics returned by [`ScrollTable::advance`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollAdvanceStats {
    pub active_scrolls: usize,
    pub offsets_applied: usize,
    pub owes_time: bool,
}

/// Flat pools for scroll containers and drag sources.
pub struct ScrollTable {
    scrolls: Vec<ScrollEntry>,
    free_scrolls: Vec<ScrollId>,
    box_to_scroll: HashMap<NodeIdx, ScrollId>,

    drags: Vec<DragEntry>,
    free_drags: Vec<DragId>,
    node_to_drag: HashMap<NodeIdx, DragId>,
}

impl ScrollTable {
    pub fn new() -> Self {
        Self {
            scrolls: Vec::new(),
            free_scrolls: Vec::new(),
            box_to_scroll: HashMap::new(),
            drags: Vec::new(),
            free_drags: Vec::new(),
            node_to_drag: HashMap::new(),
        }
    }

    #[inline]
    pub fn scroll(&self, id: ScrollId) -> Option<&ScrollEntry> {
        self.scrolls.get(id.as_usize()).filter(|s| s.alive)
    }

    #[inline]
    pub fn scroll_mut(&mut self, id: ScrollId) -> Option<&mut ScrollEntry> {
        self.scrolls.get_mut(id.as_usize()).filter(|s| s.alive)
    }

    #[inline]
    pub fn scroll_for_node(&self, owner_node: NodeIdx) -> Option<ScrollId> {
        self.box_to_scroll.get(&owner_node).copied()
    }

    #[inline]
    pub fn drag(&self, id: DragId) -> Option<&DragEntry> {
        self.drags.get(id.as_usize()).filter(|d| d.alive)
    }

    #[inline]
    pub fn drag_mut(&mut self, id: DragId) -> Option<&mut DragEntry> {
        self.drags.get_mut(id.as_usize()).filter(|d| d.alive)
    }

    #[inline]
    pub fn drag_for_node(&self, owner_node: NodeIdx) -> Option<DragId> {
        self.node_to_drag.get(&owner_node).copied()
    }

    pub fn alloc_scroll(
        &mut self,
        node: NodeIdx,
        owner_box: BoxId,
        owner_node: NodeIdx,
    ) -> ScrollId {
        let id = if let Some(reused) = self.free_scrolls.pop() {
            if let Some(entry) = self.scrolls.get_mut(reused.as_usize()) {
                *entry = ScrollEntry {
                    alive: true,
                    node,
                    owner_box,
                    owner_node,
                    direction: ScrollDirection::Vertical,
                    offset_x: 0.0,
                    offset_y: 0.0,
                    velocity_x: 0.0,
                    velocity_y: 0.0,
                    content_width: 0.0,
                    content_height: 0.0,
                    viewport_width: 0.0,
                    viewport_height: 0.0,
                    interactive: true,
                    wheel_interactive: true,
                    snap: false,
                    threshold: 4.0,
                    drag_multiplier: 1.0,
                    active_drag: false,
                    last_applied_x: f32::NAN,
                    last_applied_y: f32::NAN,
                };
            }
            reused
        } else {
            let id = ScrollId(self.scrolls.len() as u32);
            self.scrolls.push(ScrollEntry {
                alive: true,
                node,
                owner_box,
                owner_node,
                direction: ScrollDirection::Vertical,
                offset_x: 0.0,
                offset_y: 0.0,
                velocity_x: 0.0,
                velocity_y: 0.0,
                content_width: 0.0,
                content_height: 0.0,
                viewport_width: 0.0,
                viewport_height: 0.0,
                interactive: true,
                wheel_interactive: true,
                snap: false,
                threshold: 4.0,
                drag_multiplier: 1.0,
                active_drag: false,
                last_applied_x: f32::NAN,
                last_applied_y: f32::NAN,
            });
            id
        };
        self.box_to_scroll.insert(owner_node, id);
        id
    }

    pub fn retire_scroll(&mut self, id: ScrollId) {
        if let Some(entry) = self.scrolls.get_mut(id.as_usize())
            && entry.alive
        {
            entry.alive = false;
            self.box_to_scroll.remove(&entry.owner_node);
            self.free_scrolls.push(id);
        }
    }

    pub fn alloc_drag(&mut self, node: NodeIdx, owner_node: NodeIdx) -> DragId {
        let id = if let Some(reused) = self.free_drags.pop() {
            if let Some(entry) = self.drags.get_mut(reused.as_usize()) {
                *entry = DragEntry {
                    alive: true,
                    node,
                    owner_node,
                    direction: ScrollDirection::Both,
                    offset_x: 0.0,
                    offset_y: 0.0,
                    travel_x: 1.0,
                    travel_y: 1.0,
                    active: false,
                };
            }
            reused
        } else {
            let id = DragId(self.drags.len() as u32);
            self.drags.push(DragEntry {
                alive: true,
                node,
                owner_node,
                direction: ScrollDirection::Both,
                offset_x: 0.0,
                offset_y: 0.0,
                travel_x: 1.0,
                travel_y: 1.0,
                active: false,
            });
            id
        };
        self.node_to_drag.insert(owner_node, id);
        id
    }

    pub fn retire_drag(&mut self, id: DragId) {
        if let Some(entry) = self.drags.get_mut(id.as_usize())
            && entry.alive
        {
            entry.alive = false;
            self.node_to_drag.remove(&entry.owner_node);
            self.free_drags.push(id);
        }
    }

    pub fn set_scroll_property(
        &mut self,
        id: ScrollId,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let Some(entry) = self.scrolls.get_mut(id.as_usize()) else {
            return false;
        };
        if !entry.alive {
            return false;
        }
        match (property, value) {
            (PROP_DRAG_DIRECTION, BorrowedValue::Unsigned(v)) => {
                entry.direction = ScrollDirection::from_u32(v);
                true
            }
            (PROP_SCROLL_OFFSET_X, BorrowedValue::Number(v)) => {
                entry.offset_x = v;
                entry.velocity_x = 0.0;
                true
            }
            (PROP_SCROLL_OFFSET_Y, BorrowedValue::Number(v)) => {
                entry.offset_y = v;
                entry.velocity_y = 0.0;
                true
            }
            (PROP_SCROLL_PERCENT_X, BorrowedValue::Number(p)) => {
                entry.offset_x = p.clamp(0.0, 1.0) * entry.max_scroll_x();
                entry.velocity_x = 0.0;
                true
            }
            (PROP_SCROLL_PERCENT_Y, BorrowedValue::Number(p)) => {
                entry.offset_y = p.clamp(0.0, 1.0) * entry.max_scroll_y();
                entry.velocity_y = 0.0;
                true
            }
            (PROP_SCROLL_INTERACTIVE, BorrowedValue::Bool(b)) => {
                entry.interactive = b;
                true
            }
            (PROP_SCROLL_WHEEL_INTERACTIVE, BorrowedValue::Bool(b)) => {
                entry.wheel_interactive = b;
                true
            }
            (PROP_SCROLL_SNAP, BorrowedValue::Bool(b)) => {
                entry.snap = b;
                true
            }
            (PROP_SCROLL_THRESHOLD, BorrowedValue::Number(v)) => {
                entry.threshold = v.max(0.0);
                true
            }
            (PROP_SCROLL_DRAG_MULTIPLIER, BorrowedValue::Number(v)) => {
                entry.drag_multiplier = v;
                true
            }
            (PROP_SCROLL_VELOCITY_X, BorrowedValue::Number(v)) => {
                entry.velocity_x = v;
                true
            }
            (PROP_SCROLL_VELOCITY_Y, BorrowedValue::Number(v)) => {
                entry.velocity_y = v;
                true
            }
            _ => false,
        }
    }

    pub fn set_drag_property(
        &mut self,
        id: DragId,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let Some(entry) = self.drags.get_mut(id.as_usize()) else {
            return false;
        };
        if !entry.alive {
            return false;
        }
        match (property, value) {
            (PROP_DRAG_DIRECTION, BorrowedValue::Unsigned(v)) => {
                entry.direction = ScrollDirection::from_u32(v);
                true
            }
            (PROP_DRAG_SOURCE_AXIS, BorrowedValue::Unsigned(v)) => {
                // DragSource axis: 0 = y (vertical), 1 = x (horizontal).
                entry.direction = if v == 1 {
                    ScrollDirection::Horizontal
                } else {
                    ScrollDirection::Vertical
                };
                true
            }
            (PROP_DRAG_SOURCE_TRAVEL, BorrowedValue::Number(v)) => {
                let travel = v.max(0.0);
                entry.travel_x = travel;
                entry.travel_y = travel;
                true
            }
            (PROP_DRAG_SOURCE_ARMED_POS | PROP_DRAG_SOURCE_ARMED_NEG, BorrowedValue::Bool(_)) => {
                true
            }
            _ => false,
        }
    }

    /// Apply a wheel scroll delta `(dx, dy)` in points to `id`.
    pub fn scroll_wheel(&mut self, id: ScrollId, dx: f32, dy: f32) -> bool {
        let Some(entry) = self.scrolls.get_mut(id.as_usize()) else {
            return false;
        };
        if !entry.alive || !entry.wheel_interactive {
            return false;
        }
        let prev = (entry.offset_x, entry.offset_y);
        if entry.direction.allows_x() {
            entry.offset_x += dx;
            entry.velocity_x = 0.0;
        }
        if entry.direction.allows_y() {
            entry.offset_y += dy;
            entry.velocity_y = 0.0;
        }
        entry.clamp_offsets();
        entry.offset_x.to_bits() != prev.0.to_bits() || entry.offset_y.to_bits() != prev.1.to_bits()
    }

    /// Sample `(position, travel)` for an `AnimationFollow` source node (either
    /// a `ScrollConstraint`, its owning scroll box, or a `DraggableConstraint`).
    pub fn sample_follow_source(&self, source_node: NodeIdx, axis: u8) -> Option<(f32, f32)> {
        if let Some(scroll_id) = self.box_to_scroll.get(&source_node).copied()
            && let Some(s) = self.scroll(scroll_id)
        {
            return if axis == 1 {
                Some((s.offset_x, s.max_scroll_x()))
            } else {
                Some((s.offset_y, s.max_scroll_y()))
            };
        }
        if let Some(s) = self
            .scrolls
            .iter()
            .find(|s| s.alive && s.node == source_node)
        {
            return if axis == 1 {
                Some((s.offset_x, s.max_scroll_x()))
            } else {
                Some((s.offset_y, s.max_scroll_y()))
            };
        }
        if let Some(drag_id) = self.node_to_drag.get(&source_node).copied()
            && let Some(d) = self.drag(drag_id)
        {
            return if axis == 1 {
                Some((d.offset_x, d.travel_x))
            } else {
                Some((d.offset_y, d.travel_y))
            };
        }
        if let Some(d) = self.drags.iter().find(|d| d.alive && d.node == source_node) {
            return if axis == 1 {
                Some((d.offset_x, d.travel_x))
            } else {
                Some((d.offset_y, d.travel_y))
            };
        }
        None
    }

    /// Update viewport & content extents from solved `LayoutTable` rects,
    /// step scroll inertia physics, and apply scroll offsets to scrolled children.
    pub fn sync_and_advance(
        &mut self,
        dt: f32,
        tree: &mut TreeTable,
        layout: &LayoutTable,
        transforms: &mut TransformTable,
    ) -> ScrollAdvanceStats {
        if self.scrolls.is_empty() {
            return ScrollAdvanceStats::default();
        }
        let mut stats = ScrollAdvanceStats::default();
        let decay = (-SCROLL_FRICTION * dt.max(0.0)).exp();

        for s in &mut self.scrolls {
            if !s.alive || !tree.is_idx_alive(s.owner_node) {
                continue;
            }
            if tree.flags(s.owner_node).intersects(NodeFlags::ASLEEP) {
                continue;
            }
            // Refresh viewport & content extents from solved LayoutTable rects.
            let vp = layout.solved_rect(s.owner_box);
            s.viewport_width = vp.width;
            s.viewport_height = vp.height;

            let mut max_right = 0.0f32;
            let mut max_bottom = 0.0f32;
            let mut child = tree.first_child(s.owner_node);
            while child.is_some() {
                if !tree.flags(child).intersects(NodeFlags::COLLAPSED) {
                    let r = match tree.kind(child) {
                        NodeKind::Box => Some(layout.solved_rect(BoxId(tree.payload(child)))),
                        NodeKind::Text | NodeKind::Image => Some(layout.leaf_solved_rect(child)),
                        _ => None,
                    };
                    if let Some(r) = r {
                        max_right = max_right.max(r.x + r.width);
                        max_bottom = max_bottom.max(r.y + r.height);
                    }
                }
                child = tree.next_sibling(child);
            }
            s.content_width = max_right;
            s.content_height = max_bottom;

            // Step inertial velocity when not actively dragging.
            if !s.active_drag {
                if s.velocity_x.abs() > SCROLL_STOP_VELOCITY {
                    s.offset_x += s.velocity_x * dt;
                    s.velocity_x *= decay;
                    stats.owes_time = true;
                } else {
                    s.velocity_x = 0.0;
                }
                if s.velocity_y.abs() > SCROLL_STOP_VELOCITY {
                    s.offset_y += s.velocity_y * dt;
                    s.velocity_y *= decay;
                    stats.owes_time = true;
                } else {
                    s.velocity_y = 0.0;
                }
            }
            s.clamp_offsets();
            if s.offset_x == 0.0 || s.offset_x == s.max_scroll_x() {
                s.velocity_x = 0.0;
            }
            if s.offset_y == 0.0 || s.offset_y == s.max_scroll_y() {
                s.velocity_y = 0.0;
            }

            stats.active_scrolls = stats.active_scrolls.saturating_add(1);

            // Apply scroll translation `(-offset_x, -offset_y)` to direct layout children
            // whenever the scroll offset changed or children were just laid out.
            let changed = s.offset_x.to_bits() != s.last_applied_x.to_bits()
                || s.offset_y.to_bits() != s.last_applied_y.to_bits();
            if changed || s.offset_x != 0.0 || s.offset_y != 0.0 {
                let mut child = tree.first_child(s.owner_node);
                while child.is_some() {
                    let kind = tree.kind(child);
                    if matches!(kind, NodeKind::Box | NodeKind::Text | NodeKind::Image) {
                        let base = if kind == NodeKind::Box {
                            layout.solved_rect(BoxId(tree.payload(child)))
                        } else {
                            layout.leaf_solved_rect(child)
                        };
                        let target_x = base.x - s.offset_x;
                        let target_y = base.y - s.offset_y;
                        let ci = child.as_usize();
                        let mut moved = false;
                        if let Some(lx) = transforms.layout_x.get_mut(ci)
                            && lx.to_bits() != target_x.to_bits()
                        {
                            *lx = target_x;
                            moved = true;
                        }
                        if let Some(ly) = transforms.layout_y.get_mut(ci)
                            && ly.to_bits() != target_y.to_bits()
                        {
                            *ly = target_y;
                            moved = true;
                        }
                        if moved {
                            tree.mark_dirty(child, DirtyBits::WORLD_TRANSFORM);
                            stats.offsets_applied = stats.offsets_applied.saturating_add(1);
                        }
                    }
                    child = tree.next_sibling(child);
                }
                s.last_applied_x = s.offset_x;
                s.last_applied_y = s.offset_y;
            }
        }
        stats
    }
}

impl Default for ScrollTable {
    fn default() -> Self {
        Self::new()
    }
}
