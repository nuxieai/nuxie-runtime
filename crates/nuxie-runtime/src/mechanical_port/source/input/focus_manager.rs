use crate::mechanical_port::source::input::{
    focus_node::{EdgeBehavior, FocusNode, FocusNodeRef},
    focusable::{Key, KeyModifiers},
};
use crate::mechanical_port::source::semantic::semantic_snapshot::Bounds;
use crate::mechanical_port::source::{
    animation::listener_invocation::ListenerInvocation, artboard::Artboard, core::CoreHandle,
};
use std::cell::{Cell, Ref, RefCell};
use std::rc::{Rc, Weak};

#[derive(Clone)]
pub struct RuntimeFocusManagerHandle(Rc<RefCell<FocusManager>>, Rc<Cell<bool>>, Rc<Cell<bool>>);

#[derive(Clone, Default)]
pub struct RuntimeFocusManagerWeakHandle {
    manager: Weak<RefCell<FocusManager>>,
    focusable_content_dirty: Weak<Cell<bool>>,
    root_nodes: Weak<RefCell<Vec<FocusNodeRef>>>,
    traversing: Weak<Cell<bool>>,
}

impl RuntimeFocusManagerWeakHandle {
    pub fn upgrade(&self) -> Option<RuntimeFocusManagerHandle> {
        let manager = self.manager.upgrade()?;
        let dirty = self
            .focusable_content_dirty
            .upgrade()
            .expect("live FocusManager owns its content dirty flag");
        let traversing = self.traversing.upgrade()?;
        Some(RuntimeFocusManagerHandle(manager, dirty, traversing))
    }

    pub(crate) fn invalidate_focusable_content(&self) {
        if let Some(dirty) = self.focusable_content_dirty.upgrade() {
            dirty.set(true);
        }
    }

    pub(crate) fn is_traversing(&self) -> bool {
        self.traversing.upgrade().is_some_and(|value| value.get())
    }

    fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.root_nodes, &other.root_nodes)
    }

    fn is_attached(&self) -> bool {
        self.root_nodes.strong_count() != 0
    }

    fn erase_root(&self, child: &FocusNodeRef) {
        let Some(root_nodes) = self.root_nodes.upgrade() else {
            return;
        };
        let mut root_nodes = root_nodes.borrow_mut();
        if let Some(index) = root_nodes.iter().position(|node| Rc::ptr_eq(node, child)) {
            root_nodes.remove(index);
            self.invalidate_focusable_content();
        }
    }
}

impl RuntimeFocusManagerHandle {
    pub fn new(mut manager: FocusManager) -> Self {
        let dirty = manager.focusable_content_dirty.clone();
        let traversing = manager.traversing.clone();
        let owner = Rc::new_cyclic(|owner| {
            manager.runtime_self = RuntimeFocusManagerWeakHandle {
                manager: owner.clone(),
                focusable_content_dirty: Rc::downgrade(&dirty),
                root_nodes: Rc::downgrade(&manager.root_nodes),
                traversing: Rc::downgrade(&traversing),
            };
            RefCell::new(manager)
        });
        Self(owner, dirty, traversing)
    }

    pub fn downgrade(&self) -> RuntimeFocusManagerWeakHandle {
        let root_nodes = Rc::downgrade(&self.0.borrow().root_nodes);
        RuntimeFocusManagerWeakHandle {
            manager: Rc::downgrade(&self.0),
            focusable_content_dirty: Rc::downgrade(&self.1),
            root_nodes,
            traversing: Rc::downgrade(&self.2),
        }
    }

    pub fn with_focus_manager<R>(&self, use_manager: impl FnOnce(&FocusManager) -> R) -> R {
        use_manager(&self.0.borrow())
    }

    pub fn with_focus_manager_mut<R>(&self, use_manager: impl FnOnce(&mut FocusManager) -> R) -> R {
        use_manager(&mut self.0.borrow_mut())
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn is_traversing(&self) -> bool {
        self.2.get()
    }

    pub fn key_input_dispatch(
        &self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        let node = self.with_focus_manager_mut(|manager| {
            manager.drop_focus_if_focus_target_hidden();
            manager.primary_focus.clone()
        });
        if dispatch_capture_key_from_node(node, key, modifiers, is_pressed, is_repeat) {
            return true;
        }
        // Capture actions can change primary focus; the bubble starts there.
        let node = self.with_focus_manager(|manager| manager.primary_focus.clone());
        dispatch_key_from_node(node, key, modifiers, is_pressed, is_repeat)
    }

    pub fn capture_key_input_dispatch(
        &self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        let node = self.with_focus_manager(|manager| manager.primary_focus.clone());
        dispatch_capture_key_from_node(node, key, modifiers, is_pressed, is_repeat)
    }

    pub fn text_input_dispatch(&self, text: &str) -> bool {
        let node = self.with_focus_manager_mut(|manager| {
            manager.drop_focus_if_focus_target_hidden();
            manager.primary_focus.clone()
        });
        dispatch_text_from_node(node, text)
    }

    pub fn gamepad_dispatch(
        &self,
        invocation: &ListenerInvocation,
        output: Option<&mut Option<CoreHandle>>,
    ) -> bool {
        let node = self.with_focus_manager_mut(|manager| {
            manager.drop_focus_if_focus_target_hidden();
            manager.primary_focus.clone()
        });
        dispatch_gamepad_from_node(node, invocation, output)
    }
}

fn dispatch_capture_key_from_node(
    mut node: Option<FocusNodeRef>,
    key: Key,
    modifiers: KeyModifiers,
    is_pressed: bool,
    is_repeat: bool,
) -> bool {
    while node
        .as_ref()
        .is_some_and(|node| !node.borrow().captures_key_input())
    {
        node = node.and_then(|node| node.borrow().parent());
    }
    if node.is_none() {
        return false;
    }
    let mut path = Vec::new();
    while let Some(current) = node {
        if current.borrow().captures_key_input() {
            path.push(current.clone());
        }
        node = current.borrow().parent();
    }
    for current in path.into_iter().rev() {
        let focusable = current.borrow().focusable();
        if let Some(focusable) = focusable {
            let owner = focusable.borrow().gamepad_dispatch_owner();
            let handled = if let Some(owner) = owner {
                crate::mechanical_port::source::focus_data::FocusData::capture_key_input_occurrence(
                    &owner, key, modifiers, is_pressed, is_repeat,
                )
            } else {
                focusable
                    .borrow_mut()
                    .capture_key_input(key, modifiers, is_pressed, is_repeat)
            };
            if handled {
                return true;
            }
        }
    }
    false
}

fn dispatch_key_from_node(
    mut node: Option<FocusNodeRef>,
    key: Key,
    modifiers: KeyModifiers,
    is_pressed: bool,
    is_repeat: bool,
) -> bool {
    while let Some(current) = node {
        let focusable = current.borrow().focusable();
        if let Some(focusable) = focusable {
            let owner = focusable.borrow().gamepad_dispatch_owner();
            let handled = if let Some(owner) = owner {
                crate::mechanical_port::source::focus_data::FocusData::key_input_occurrence(
                    &owner, key, modifiers, is_pressed, is_repeat,
                )
            } else {
                focusable
                    .borrow_mut()
                    .key_input(key, modifiers, is_pressed, is_repeat)
            };
            if handled {
                return true;
            }
        }
        // Listener actions may reparent the focused node synchronously.
        node = current.borrow().parent();
    }
    false
}

fn dispatch_text_from_node(mut node: Option<FocusNodeRef>, text: &str) -> bool {
    while let Some(current) = node {
        let focusable = current.borrow().focusable();
        if let Some(focusable) = focusable {
            let owner = focusable.borrow().gamepad_dispatch_owner();
            let handled = if let Some(owner) = owner {
                crate::mechanical_port::source::focus_data::FocusData::text_input_occurrence(
                    &owner, text,
                )
            } else {
                focusable.borrow_mut().text_input(text)
            };
            if handled {
                return true;
            }
        }
        // Listener actions may reparent the focused node synchronously.
        node = current.borrow().parent();
    }
    false
}

fn dispatch_gamepad_from_node(
    mut node: Option<FocusNodeRef>,
    invocation: &ListenerInvocation,
    mut output: Option<&mut Option<CoreHandle>>,
) -> bool {
    while let Some(current) = node {
        let focusable = current.borrow().focusable();
        if let Some(focusable) = focusable {
            let owner = focusable.borrow().gamepad_dispatch_owner();
            let handled = if let Some(owner) = owner {
                crate::mechanical_port::source::focus_data::FocusData::gamepad_dispatch_occurrence(
                    &owner,
                    invocation,
                    output.as_deref_mut(),
                )
            } else {
                focusable
                    .borrow_mut()
                    .gamepad_dispatch(invocation, output.as_deref_mut())
            };
            if handled {
                return true;
            }
        }
        // A synchronous callback may reparent this node; read the live parent.
        node = current.borrow().parent();
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum PendingFocusRequestKind {
    Target,
    Clear,
    Traverse,
}

pub struct PendingFocusRequest {
    pub kind: PendingFocusRequestKind,
    pub node: Option<FocusNodeRef>,
    pub traversal_kind: u32,
    // CoreHandle carries weak arena/slot identity, matching the unowned
    // upstream Artboard pointer without retaining the independent root.
    pub root_artboard: Option<CoreHandle>,
}

#[cfg(feature = "tools")]
pub type FocusChangedCallback = fn();

#[cfg(feature = "tools")]
pub type ScrollIntoViewCallback = fn(&Bounds, &CoreHandle);

pub struct FocusManager {
    runtime_self: RuntimeFocusManagerWeakHandle,
    // Nuxie: rehome a live focus scope without blurring its focused leaf.
    pub(crate) primary_focus: Option<FocusNodeRef>,
    press_focus: Option<FocusNodeRef>,
    root_nodes: Rc<RefCell<Vec<FocusNodeRef>>>,
    pending_focus_requests: Vec<PendingFocusRequest>,
    has_focusable_content: bool,
    // The same canonical flag is reachable by attached nodes even while a
    // manager method is mutably borrowed; invalidation has no user callbacks.
    focusable_content_dirty: Rc<Cell<bool>>,
    // Shared with the handle so focused callbacks can read it while the
    // manager is mutably borrowed by the traversal that delivered focus.
    traversing: Rc<Cell<bool>>,
    #[cfg(feature = "tools")]
    focus_changed_callback: Option<FocusChangedCallback>,
    #[cfg(feature = "tools")]
    scroll_into_view_callback: Option<ScrollIntoViewCallback>,
}

impl Default for FocusManager {
    fn default() -> Self {
        Self {
            runtime_self: RuntimeFocusManagerWeakHandle::default(),
            primary_focus: None,
            press_focus: None,
            root_nodes: Rc::new(RefCell::new(Vec::new())),
            pending_focus_requests: Vec::new(),
            has_focusable_content: false,
            focusable_content_dirty: Rc::new(Cell::new(true)),
            traversing: Rc::new(Cell::new(false)),
            #[cfg(feature = "tools")]
            focus_changed_callback: None,
            #[cfg(feature = "tools")]
            scroll_into_view_callback: None,
        }
    }
}

struct TraversalScope {
    traversing: Rc<Cell<bool>>,
    previous: bool,
}

impl TraversalScope {
    fn new(traversing: &Rc<Cell<bool>>) -> Self {
        Self {
            traversing: traversing.clone(),
            previous: traversing.replace(true),
        }
    }
}

impl Drop for TraversalScope {
    fn drop(&mut self) {
        self.traversing.set(self.previous);
    }
}

fn eligible_for_focus(node: &FocusNodeRef) -> bool {
    let node = node.borrow();
    if !node.can_focus() {
        return false;
    }
    #[cfg(feature = "tools")]
    if node.is_collapsed {
        return false;
    }
    match node.focusable.as_ref() {
        Some(focusable) => focusable.borrow().is_eligible_for_focus_traversal(),
        None => !node.had_focusable(),
    }
}

// A container may be both a navigation stop and a scope. Its flags never
// decide whether its children are visited.
fn is_focus_stop(node: &FocusNodeRef) -> bool {
    node.borrow().can_traverse() && eligible_for_focus(node)
}

fn sorted_by_tab_index(children: &[FocusNodeRef]) -> Vec<FocusNodeRef> {
    let mut result = children.to_vec();
    result.sort_by_key(|node| node.borrow().tab_index());
    result
}

// Pre-order, without pruning non-stops (including defunct backed nodes).
fn first_stop_in_subtree(node: &FocusNodeRef) -> Option<FocusNodeRef> {
    if is_focus_stop(node) {
        return Some(node.clone());
    }
    first_stop_among(&sorted_by_tab_index(node.borrow().children()))
}

fn last_stop_in_subtree(node: &FocusNodeRef) -> Option<FocusNodeRef> {
    let children = sorted_by_tab_index(node.borrow().children());
    last_stop_among(&children).or_else(|| is_focus_stop(node).then(|| node.clone()))
}

fn first_stop_among(siblings: &[FocusNodeRef]) -> Option<FocusNodeRef> {
    siblings.iter().find_map(first_stop_in_subtree)
}

fn last_stop_among(siblings: &[FocusNodeRef]) -> Option<FocusNodeRef> {
    siblings.iter().rev().find_map(last_stop_in_subtree)
}

// Spatial navigation keeps hierarchy order, including containers themselves.
fn collect_focus_stops(nodes: &[FocusNodeRef], result: &mut Vec<FocusNodeRef>) {
    for node in nodes {
        if is_focus_stop(node) {
            result.push(node.clone());
        }
        let children = node.borrow().children().to_vec();
        collect_focus_stops(&children, result);
    }
}

fn subtree_has_focusable_content(nodes: &[FocusNodeRef]) -> bool {
    nodes.iter().any(|node| {
        let node = node.borrow();
        node.focusable.is_some()
            || node.can_focus()
            || subtree_has_focusable_content(node.children())
    })
}

fn cpp_max(a: f32, b: f32) -> f32 {
    if a < b { b } else { a }
}

fn cpp_min(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

fn calculate_overlap(a_min: f32, a_max: f32, b_min: f32, b_max: f32) -> f32 {
    let overlap_min = cpp_max(a_min, b_min);
    let overlap_max = cpp_min(a_max, b_max);
    cpp_max(0.0, overlap_max - overlap_min)
}

fn bounds_center(bounds: Bounds) -> (f32, f32) {
    (
        (bounds.min_x + bounds.max_x) * 0.5,
        (bounds.min_y + bounds.max_y) * 0.5,
    )
}

fn root_bounds(node: &FocusNodeRef) -> Option<Bounds> {
    let node = node.borrow();
    if let Some(bounds) = node
        .focusable
        .as_ref()
        .and_then(|focusable| focusable.borrow().world_bounds())
    {
        return Some(bounds);
    }
    if node.has_world_bounds() {
        return Some(node.world_bounds);
    }
    None
}

fn root_artboard(mut artboard: CoreHandle) -> CoreHandle {
    loop {
        let host = artboard
            .with_downcast::<Artboard, _>(Artboard::host)
            .flatten();
        let Some(host) = host else { break };
        let parent = host
            .with(|host| host.as_artboard_host()?.parent_artboard())
            .flatten();
        let Some(parent) = parent else { break };
        artboard = parent;
    }
    artboard
}

fn focus_root_artboard(node: &FocusNodeRef) -> Option<CoreHandle> {
    let mut current = Some(node.clone());
    while let Some(node) = current {
        let focusable = node.borrow().focusable();
        if let Some(artboard) =
            focusable.and_then(|focusable| focusable.borrow().focusable_artboard())
        {
            return Some(root_artboard(artboard));
        }
        current = node.borrow().parent();
    }
    None
}

fn belongs_to_another_root(node: &FocusNodeRef, root: &Option<CoreHandle>) -> bool {
    focus_root_artboard(node).is_some_and(|artboard| Some(artboard) != *root)
}

fn root_position(node: &FocusNodeRef) -> Option<(f32, f32)> {
    let node = node.borrow();
    if let Some(focusable) = node.focusable.as_ref() {
        let focusable = focusable.borrow();
        if let Some(bounds) = focusable.world_bounds() {
            return Some(bounds_center(bounds));
        }
        if let Some(position) = focusable.world_position() {
            return Some(position);
        }
    }
    if node.has_world_bounds() {
        return Some(bounds_center(node.world_bounds));
    }
    None
}

fn score_candidate_bounds(current: Bounds, candidate: Bounds, direction: Direction) -> f32 {
    let (displacement, orthogonal_distance, overlap, orthogonal_weight) = match direction {
        Direction::Left => {
            let displacement = current.min_x - candidate.max_x;
            if displacement < 0.0 {
                return f32::MAX;
            }
            (
                displacement,
                cpp_max(
                    0.0,
                    cpp_max(
                        candidate.min_y - current.max_y,
                        current.min_y - candidate.max_y,
                    ),
                ),
                calculate_overlap(
                    current.min_y,
                    current.max_y,
                    candidate.min_y,
                    candidate.max_y,
                ),
                30.0,
            )
        }
        Direction::Right => {
            let displacement = candidate.min_x - current.max_x;
            if displacement < 0.0 {
                return f32::MAX;
            }
            (
                displacement,
                cpp_max(
                    0.0,
                    cpp_max(
                        candidate.min_y - current.max_y,
                        current.min_y - candidate.max_y,
                    ),
                ),
                calculate_overlap(
                    current.min_y,
                    current.max_y,
                    candidate.min_y,
                    candidate.max_y,
                ),
                30.0,
            )
        }
        Direction::Up => {
            let displacement = current.min_y - candidate.max_y;
            if displacement < 0.0 {
                return f32::MAX;
            }
            (
                displacement,
                cpp_max(
                    0.0,
                    cpp_max(
                        candidate.min_x - current.max_x,
                        current.min_x - candidate.max_x,
                    ),
                ),
                calculate_overlap(
                    current.min_x,
                    current.max_x,
                    candidate.min_x,
                    candidate.max_x,
                ),
                2.0,
            )
        }
        Direction::Down => {
            let displacement = candidate.min_y - current.max_y;
            if displacement < 0.0 {
                return f32::MAX;
            }
            (
                displacement,
                cpp_max(
                    0.0,
                    cpp_max(
                        candidate.min_x - current.max_x,
                        current.min_x - candidate.max_x,
                    ),
                ),
                calculate_overlap(
                    current.min_x,
                    current.max_x,
                    candidate.min_x,
                    candidate.max_x,
                ),
                2.0,
            )
        }
    };
    displacement + orthogonal_weight * orthogonal_distance - overlap.sqrt()
}

fn score_candidate_point(current: (f32, f32), candidate: (f32, f32), direction: Direction) -> f32 {
    let delta = (candidate.0 - current.0, candidate.1 - current.1);
    let (primary, orthogonal, weight) = match direction {
        Direction::Left => (-delta.0, delta.1.abs(), 30.0),
        Direction::Right => (delta.0, delta.1.abs(), 30.0),
        Direction::Up => (-delta.1, delta.0.abs(), 2.0),
        Direction::Down => (delta.1, delta.0.abs(), 2.0),
    };
    if primary <= 0.0 {
        f32::MAX
    } else {
        primary + weight * orthogonal
    }
}

impl FocusManager {
    fn node_manager_handle(&self) -> RuntimeFocusManagerWeakHandle {
        RuntimeFocusManagerWeakHandle {
            manager: self.runtime_self.manager.clone(),
            focusable_content_dirty: Rc::downgrade(&self.focusable_content_dirty),
            root_nodes: Rc::downgrade(&self.root_nodes),
            traversing: Rc::downgrade(&self.traversing),
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn primary_focus(&self) -> Option<FocusNodeRef> {
        self.primary_focus.clone()
    }

    pub fn primary_focus_immediate_artboard(&self) -> Option<CoreHandle> {
        let focusable = self.primary_focus.as_ref()?.borrow().focusable()?;
        let artboard = focusable.borrow().focusable_artboard();
        artboard
    }

    pub fn primary_focus_artboard(&self) -> Option<CoreHandle> {
        self.primary_focus_immediate_artboard().map(root_artboard)
    }

    #[cfg(feature = "tools")]
    pub fn set_focus_changed_callback(&mut self, callback: Option<FocusChangedCallback>) {
        self.focus_changed_callback = callback;
    }

    #[cfg(feature = "tools")]
    pub fn set_scroll_into_view_callback(&mut self, callback: Option<ScrollIntoViewCallback>) {
        self.scroll_into_view_callback = callback;
    }

    pub fn primary_focus_bounds(&self) -> Option<Bounds> {
        self.primary_focus.as_ref().and_then(root_bounds)
    }

    pub fn has_primary_focus(&self, node: &FocusNodeRef) -> bool {
        self.primary_focus
            .as_ref()
            .is_some_and(|focus| Rc::ptr_eq(focus, node))
    }

    pub fn has_focus(&self, node: &FocusNodeRef) -> bool {
        node.borrow().has_focus()
    }

    pub fn drop_focus_if_focus_target_hidden(&mut self) {
        let Some(focus) = self.primary_focus.as_ref() else {
            return;
        };
        // canTraverse only opts out of navigation, not explicitly held focus.
        if eligible_for_focus(focus) {
            return;
        }
        // Stay in this ancestor chain; unrelated manager roots are not a
        // fallback. Each ancestor prefers a stop under its children over itself.
        let mut ancestor = focus.borrow().parent();
        while let Some(node) = ancestor {
            let children = sorted_by_tab_index(node.borrow().children());
            let stop =
                first_stop_among(&children).or_else(|| is_focus_stop(&node).then(|| node.clone()));
            if let Some(stop) = stop {
                self.set_focus(stop);
                return;
            }
            ancestor = node.borrow().parent();
        }
        self.clear_focus();
    }

    pub fn drop_focus_if_focus_target_hidden_for_root(&mut self, root: Option<CoreHandle>) {
        let Some(focus) = self.primary_focus.as_ref() else {
            return;
        };
        if belongs_to_another_root(focus, &root) {
            return;
        }
        self.drop_focus_if_focus_target_hidden();
    }

    pub fn set_focus(&mut self, node: FocusNodeRef) {
        // Focus lands exactly where requested, never on an unnamed descendant.
        if !eligible_for_focus(&node) {
            return;
        }
        if self.has_primary_focus(&node) {
            return;
        }
        let old_focus = self.primary_focus.replace(node.clone());
        self.notify_focus_change(old_focus.as_ref(), Some(&node));
    }

    pub fn clear_focus(&mut self) {
        if let Some(old_focus) = self.primary_focus.take() {
            self.notify_focus_change(Some(&old_focus), None);
        }
    }

    pub fn press_began(&mut self) {
        self.press_focus = self.primary_focus.clone();
    }

    pub fn press_ended(&mut self, position: crate::mechanical_port::source::math::vec2d::Vec2D) {
        let Some(pressed) = self.press_focus.take() else {
            return;
        };
        if !self.has_primary_focus(&pressed) {
            return;
        }
        let Some(focusable) = pressed.borrow().focusable() else {
            return;
        };
        let should_blur = {
            let mut focusable = focusable.borrow_mut();
            focusable.blurs_on_outside_press() && !focusable.hit_test_focusable(position)
        };
        if should_blur {
            self.clear_focus();
        }
    }

    pub const MAX_PENDING_FOCUS_REQUESTS: usize = 64;

    fn enqueue_focus_request(&mut self, request: PendingFocusRequest) {
        if self.pending_focus_requests.len() >= Self::MAX_PENDING_FOCUS_REQUESTS {
            self.pending_focus_requests.remove(0);
        }
        self.pending_focus_requests.push(request);
    }

    fn has_pending_focus_requests(&self, root_artboard: &Option<CoreHandle>) -> bool {
        self.pending_focus_requests
            .iter()
            .any(|request| &request.root_artboard == root_artboard)
    }

    fn apply_focus_traversal(&mut self, traversal_kind: u32) -> bool {
        match traversal_kind {
            1 => self.focus_previous(),
            2 => self.focus_up(),
            3 => self.focus_down(),
            4 => self.focus_left(),
            5 => self.focus_right(),
            _ => self.focus_next(),
        }
    }

    pub fn request_focus(&mut self, node: Option<FocusNodeRef>, root_artboard: Option<CoreHandle>) {
        let Some(node) = node else {
            return;
        };
        if !self.has_pending_focus_requests(&root_artboard) {
            self.set_focus(node.clone());
            if self.has_focus(&node) {
                return;
            }
        }
        self.enqueue_focus_request(PendingFocusRequest {
            kind: PendingFocusRequestKind::Target,
            node: Some(node),
            traversal_kind: 0,
            root_artboard,
        });
    }

    pub fn request_clear_focus(&mut self, root_artboard: Option<CoreHandle>) {
        if !self.has_pending_focus_requests(&root_artboard) {
            self.clear_focus();
            return;
        }
        self.enqueue_focus_request(PendingFocusRequest {
            kind: PendingFocusRequestKind::Clear,
            node: None,
            traversal_kind: 0,
            root_artboard,
        });
    }

    pub fn request_traversal(&mut self, traversal_kind: u32, root_artboard: Option<CoreHandle>) {
        if !self.has_pending_focus_requests(&root_artboard)
            && self.apply_focus_traversal(traversal_kind)
        {
            return;
        }
        self.enqueue_focus_request(PendingFocusRequest {
            kind: PendingFocusRequestKind::Traverse,
            node: None,
            traversal_kind,
            root_artboard,
        });
    }

    fn apply_pending_focus_request(&mut self, request: &PendingFocusRequest) -> bool {
        match request.kind {
            PendingFocusRequestKind::Target => {
                let Some(node) = &request.node else {
                    return true;
                };
                if node.borrow().focusable().is_none() {
                    return true;
                }
                self.set_focus(node.clone());
                self.has_focus(node)
            }
            PendingFocusRequestKind::Clear => {
                self.clear_focus();
                true
            }
            PendingFocusRequestKind::Traverse => self.apply_focus_traversal(request.traversal_kind),
        }
    }

    pub fn process_pending_focus_requests(&mut self, root_artboard: Option<CoreHandle>) {
        self.drain_pending_focus_requests(root_artboard, true, false);
    }
    pub fn process_all_pending_focus_requests(&mut self) {
        self.drain_pending_focus_requests(None, true, true);
    }
    pub fn finish_pending_focus_requests(&mut self, root_artboard: Option<CoreHandle>) {
        self.drain_pending_focus_requests(root_artboard, false, false);
    }
    pub fn finish_all_pending_focus_requests(&mut self) {
        self.drain_pending_focus_requests(None, false, true);
    }
    fn drain_pending_focus_requests(
        &mut self,
        root_artboard: Option<CoreHandle>,
        keep_unapplied: bool,
        all_roots: bool,
    ) {
        let requests = std::mem::take(&mut self.pending_focus_requests);
        for request in requests {
            if !all_roots && request.root_artboard != root_artboard {
                self.enqueue_focus_request(request);
                continue;
            }
            if !self.apply_pending_focus_request(&request) && keep_unapplied {
                self.enqueue_focus_request(request);
            }
        }
    }

    fn notify_focus_change(
        &mut self,
        old_focus: Option<&FocusNodeRef>,
        new_focus: Option<&FocusNodeRef>,
    ) {
        let common_ancestor = if let (Some(old_focus), Some(new_focus)) = (old_focus, new_focus) {
            let mut old_ancestors = Vec::new();
            let mut current = Some(old_focus.clone());
            while let Some(node) = current {
                old_ancestors.push(node.clone());
                current = node.borrow().parent();
            }
            let mut current = Some(new_focus.clone());
            let mut common = None;
            while let Some(node) = current {
                if old_ancestors
                    .iter()
                    .any(|ancestor| Rc::ptr_eq(ancestor, &node))
                {
                    common = Some(node);
                    break;
                }
                current = node.borrow().parent();
            }
            common
        } else {
            None
        };

        let mut current = old_focus.cloned();
        while let Some(node) = current {
            if common_ancestor
                .as_ref()
                .is_some_and(|common| Rc::ptr_eq(common, &node))
                || !node.borrow().has_focus()
            {
                break;
            }
            {
                let mut node = node.borrow_mut();
                node.set_has_focus(false);
                node.blurred();
            }
            current = node.borrow().parent();
        }

        let mut current = new_focus.cloned();
        while let Some(node) = current {
            if common_ancestor
                .as_ref()
                .is_some_and(|common| Rc::ptr_eq(common, &node))
                || node.borrow().has_focus()
            {
                break;
            }
            let focusable = {
                let mut node = node.borrow_mut();
                node.set_has_focus(true);
                node.focusable()
            };
            if let Some(focusable) = focusable {
                focusable.borrow_mut().focused();
            }
            current = node.borrow().parent();
        }

        #[cfg(feature = "tools")]
        {
            if let Some(callback) = self.focus_changed_callback {
                callback();
            }

            if let (Some(callback), Some(new_focus)) = (self.scroll_into_view_callback, new_focus)
                && let Some(bounds) = root_bounds(new_focus)
                && let Some(focusable) = new_focus.borrow().focusable()
                && let Some(artboard) = focusable.borrow().focusable_artboard()
            {
                let artboard = root_artboard(artboard);
                let is_hostless = artboard
                    .with_downcast::<Artboard, _>(|artboard| artboard.host().is_none())
                    .unwrap_or(false);
                if is_hostless {
                    callback(&bounds, &artboard);
                }
            }
        }
    }

    pub fn add_child(
        &mut self,
        parent: Option<FocusNodeRef>,
        child: FocusNodeRef,
        index: Option<usize>,
    ) {
        let manager = self.node_manager_handle();
        let index = index.unwrap_or_else(|| {
            parent.as_ref().map_or_else(
                || self.root_nodes.borrow().len(),
                |parent| parent.borrow().children().len(),
            )
        });
        self.mark_focusable_content_dirty();
        let (previous_parent, previous_manager) = {
            let child = child.borrow();
            (child.parent(), child.manager.clone())
        };
        if previous_parent.is_some() {
            FocusNode::remove_from_parent(&child);
        } else if previous_manager.is_attached() && !previous_manager.ptr_eq(&manager) {
            previous_manager.erase_root(&child);
        } else if previous_manager.is_attached() {
            self.erase_root(&child);
        }
        Self::assign_manager(&child, &manager);
        if let Some(parent) = parent {
            FocusNode::insert_child(&parent, index, child);
        } else {
            let mut root_nodes = self.root_nodes.borrow_mut();
            let index = index.min(root_nodes.len());
            root_nodes.insert(index, child);
        }
    }

    pub fn remove_child(&mut self, child: &FocusNodeRef) {
        if self.has_focus(child) {
            self.clear_focus();
        }
        self.detach_child(child);
    }

    pub fn detach_child(&mut self, child: &FocusNodeRef) {
        self.mark_focusable_content_dirty();
        Self::remove_manager(child);
        let has_parent = child.borrow().parent().is_some();
        if has_parent {
            FocusNode::remove_from_parent(child);
        } else {
            self.erase_root(child);
        }
    }

    /// Detach a batch of nodes without blurring, removing all root-level nodes
    /// from `root_nodes` in a single linear retain pass (UNIV-8216).
    pub(crate) fn detach_children_batch(&mut self, children: &[FocusNodeRef]) {
        if children.is_empty() {
            return;
        }
        self.mark_focusable_content_dirty();
        let mut root_ptrs: std::collections::HashSet<*const RefCell<FocusNode>> =
            std::collections::HashSet::new();
        for child in children {
            Self::remove_manager(child);
            if child.borrow().parent().is_some() {
                FocusNode::remove_from_parent(child);
            } else {
                root_ptrs.insert(Rc::as_ptr(child));
            }
        }
        if !root_ptrs.is_empty() {
            let mut root_nodes = self.root_nodes.borrow_mut();
            root_nodes.retain(|node| !root_ptrs.contains(&Rc::as_ptr(node)));
        }
    }

    /// Attach already-detached nodes into `parent` (or `root_nodes` when
    /// `None`) by merging `sorted_incoming` with the existing children in one
    /// pass (UNIV-8216, UNIV-8249).
    ///
    /// `cmp(existing_node, incoming_node)` returns `Some(Ordering)` when
    /// `existing_node` participates in the same sorted domain as
    /// `sorted_incoming`, or `None` when `existing_node` is unowned (such as a
    /// host-created node or another artboard's node in a shared scope). Unowned
    /// nodes keep their exact sequential-insertion boundaries: each incoming
    /// node lands immediately before the first owned existing node that
    /// compares `Greater`, or at the end when none does.
    pub(crate) fn merge_detached_children<F>(
        &mut self,
        parent: Option<FocusNodeRef>,
        sorted_incoming: Vec<FocusNodeRef>,
        mut cmp: F,
    ) where
        F: FnMut(&FocusNodeRef, &FocusNodeRef) -> Option<std::cmp::Ordering>,
    {
        if sorted_incoming.is_empty() {
            return;
        }
        let manager = self.node_manager_handle();
        self.mark_focusable_content_dirty();
        for child in &sorted_incoming {
            Self::assign_manager(child, &manager);
        }
        if let Some(parent) = parent {
            for child in &sorted_incoming {
                child.borrow_mut().parent = Rc::downgrade(&parent);
            }
            let mut parent_ref = parent.borrow_mut();
            let existing = std::mem::take(&mut parent_ref.children);
            parent_ref.children = Self::merge_sorted_nodes(existing, sorted_incoming, &mut cmp);
        } else {
            let mut root_nodes = self.root_nodes.borrow_mut();
            let existing = std::mem::take(&mut *root_nodes);
            *root_nodes = Self::merge_sorted_nodes(existing, sorted_incoming, &mut cmp);
        }
    }

    fn merge_sorted_nodes<F>(
        existing: Vec<FocusNodeRef>,
        incoming: Vec<FocusNodeRef>,
        cmp: &mut F,
    ) -> Vec<FocusNodeRef>
    where
        F: FnMut(&FocusNodeRef, &FocusNodeRef) -> Option<std::cmp::Ordering>,
    {
        if existing.is_empty() {
            return incoming;
        }
        // Fast path: the last existing node is owned and sorts <= the first
        // incoming node, so every owned existing node is <= every incoming node.
        if let (Some(last_existing), Some(first_incoming)) = (existing.last(), incoming.first())
            && matches!(
                cmp(last_existing, first_incoming),
                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
            )
        {
            let mut out = existing;
            out.extend(incoming);
            return out;
        }
        // Fast path for a few incoming nodes: binary search insertion points
        // into `existing`. Only commits when every probed slot is owned, which
        // ensures adjacent boundaries around every insertion point are owned
        // (no unowned nodes skipped). If any probe hits an unowned node
        // (`None`), fall back to the linear merge below.
        if incoming.len() * 8 < existing.len() {
            let mut positions = Vec::with_capacity(incoming.len());
            let mut lo = 0usize;
            let mut all_owned = true;
            for node in &incoming {
                let mut hi = existing.len();
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    match cmp(&existing[mid], node) {
                        Some(std::cmp::Ordering::Greater) => hi = mid,
                        Some(_) => lo = mid + 1,
                        None => {
                            all_owned = false;
                            break;
                        }
                    }
                }
                if !all_owned {
                    break;
                }
                positions.push(lo);
            }
            if all_owned {
                if positions.len() == 1 {
                    let mut out = existing;
                    out.insert(positions[0], incoming.into_iter().next().expect("one node"));
                    return out;
                }
                let mut out = Vec::with_capacity(existing.len() + incoming.len());
                let mut existing_iter = existing.into_iter();
                let mut emitted = 0usize;
                for (node, pos) in incoming.into_iter().zip(positions) {
                    if pos > emitted {
                        out.extend(existing_iter.by_ref().take(pos - emitted));
                        emitted = pos;
                    }
                    out.push(node);
                }
                out.extend(existing_iter);
                return out;
            }
        }
        let mut out = Vec::with_capacity(existing.len() + incoming.len());
        let mut a = existing.into_iter().peekable();
        let mut b = incoming.into_iter().peekable();
        while let (Some(ea), Some(eb)) = (a.peek(), b.peek()) {
            if cmp(ea, eb) == Some(std::cmp::Ordering::Greater) {
                out.push(b.next().expect("peeked"));
            } else {
                out.push(a.next().expect("peeked"));
            }
        }
        out.extend(a);
        out.extend(b);
        out
    }

    fn assign_manager(node: &FocusNodeRef, manager: &RuntimeFocusManagerWeakHandle) {
        let children = node.borrow().children().to_vec();
        for child in children {
            Self::assign_manager(&child, manager);
        }
        node.borrow_mut().manager = manager.clone();
    }

    fn remove_manager(node: &FocusNodeRef) {
        let children = node.borrow().children().to_vec();
        for child in children {
            Self::remove_manager(&child);
        }
        node.borrow_mut().manager = RuntimeFocusManagerWeakHandle::default();
    }

    fn erase_root(&mut self, child: &FocusNodeRef) {
        let removed = {
            let mut root_nodes = self.root_nodes.borrow_mut();
            if let Some(index) = root_nodes.iter().position(|node| Rc::ptr_eq(node, child)) {
                root_nodes.remove(index);
                true
            } else {
                false
            }
        };
        if removed {
            self.mark_focusable_content_dirty();
        }
    }

    pub fn root_nodes(&self) -> Ref<'_, [FocusNodeRef]> {
        Ref::map(self.root_nodes.borrow(), Vec::as_slice)
    }

    pub fn mark_focusable_content_dirty(&mut self) {
        self.focusable_content_dirty.set(true);
    }

    pub fn has_focusable_content(&mut self) -> bool {
        if self.focusable_content_dirty.get() {
            self.has_focusable_content = subtree_has_focusable_content(&self.root_nodes.borrow());
            self.focusable_content_dirty.set(false);
        }
        self.has_focusable_content
    }

    /// Sorted children that are or contain a focus stop. A parent's own flags
    /// never remove its children from navigation.
    pub fn get_traversable_nodes(&self, scope: Option<&FocusNodeRef>) -> Vec<FocusNodeRef> {
        let mut children = match scope {
            Some(scope) => sorted_by_tab_index(scope.borrow().children()),
            None => sorted_by_tab_index(&self.root_nodes.borrow()),
        };
        children.retain(|child| first_stop_in_subtree(child).is_some());
        children
    }

    fn siblings_of(&self, node: &FocusNodeRef) -> Vec<FocusNodeRef> {
        match node.borrow().parent() {
            Some(parent) => sorted_by_tab_index(parent.borrow().children()),
            None => sorted_by_tab_index(&self.root_nodes.borrow()),
        }
    }

    // Pre-order forward, reverse pre-order backward. Edges govern leaving a
    // scope's subtree, not moving between its children.
    fn next_focus_stop(
        &self,
        current: Option<&FocusNodeRef>,
        forward: bool,
    ) -> Option<FocusNodeRef> {
        // Detached scopes retain children and focus but no longer belong to
        // this manager. Check membership before descending or reading edges.
        if current.is_none_or(|node| !node.borrow().manager.ptr_eq(&self.node_manager_handle())) {
            let roots = sorted_by_tab_index(&self.root_nodes.borrow());
            return if forward {
                first_stop_among(&roots)
            } else {
                last_stop_among(&roots)
            };
        }
        let current = current.expect("manager membership requires a current node");
        if forward {
            let children = sorted_by_tab_index(current.borrow().children());
            if let Some(stop) = first_stop_among(&children) {
                return Some(stop);
            }
        }

        let mut node = current.clone();
        loop {
            if node.borrow().is_scope() {
                match node.borrow().edge_behavior() {
                    EdgeBehavior::ClosedLoop => {
                        return if forward {
                            first_stop_in_subtree(&node)
                        } else {
                            last_stop_in_subtree(&node)
                        };
                    }
                    EdgeBehavior::Stop => return Some(current.clone()),
                    // The source switch falls through for an unknown raw bit value.
                    EdgeBehavior::ParentScope | EdgeBehavior::Unknown => {}
                }
            }
            let siblings = self.siblings_of(&node);
            let index = siblings
                .iter()
                .position(|sibling| Rc::ptr_eq(sibling, &node))
                .unwrap_or(siblings.len());
            if forward {
                for sibling in siblings.iter().skip(index + 1) {
                    if let Some(stop) = first_stop_in_subtree(sibling) {
                        return Some(stop);
                    }
                }
            } else {
                for sibling in siblings[..index].iter().rev() {
                    if let Some(stop) = last_stop_in_subtree(sibling) {
                        return Some(stop);
                    }
                }
            }
            // The root list has no owner and always exits, clearing focus.
            let parent = node.borrow().parent()?;
            if !forward && is_focus_stop(&parent) {
                // Still inside the parent's subtree; its edge has no say yet.
                return Some(parent);
            }
            node = parent;
        }
    }

    fn find_next_focusable(
        &mut self,
        current: Option<FocusNodeRef>,
        forward: bool,
    ) -> Option<FocusNodeRef> {
        let next = self.next_focus_stop(current.as_ref(), forward);

        let changed = match (next.as_ref(), current.as_ref()) {
            (Some(next), Some(current)) => !Rc::ptr_eq(next, current),
            (None, None) => false,
            _ => true,
        };
        if changed {
            if let Some(next_node) = next.as_ref() {
                self.set_focus(next_node.clone());
            } else {
                // Source setFocus(nullptr) at the root edge still clears the
                // previous focus, although focusNext/Previous returns false.
                self.clear_focus();
            }
            next
        } else {
            None
        }
    }

    pub fn focus_next(&mut self) -> bool {
        self.drop_focus_if_focus_target_hidden();
        let _traversal = TraversalScope::new(&self.traversing);
        self.find_next_focusable(self.primary_focus.clone(), true)
            .is_some()
    }

    pub fn focus_previous(&mut self) -> bool {
        self.drop_focus_if_focus_target_hidden();
        let _traversal = TraversalScope::new(&self.traversing);
        self.find_next_focusable(self.primary_focus.clone(), false)
            .is_some()
    }

    fn find_node_in_direction(
        &self,
        current: &FocusNodeRef,
        direction: Direction,
    ) -> Option<FocusNodeRef> {
        let mut candidates = Vec::new();
        collect_focus_stops(&self.root_nodes.borrow(), &mut candidates);
        let current_bounds = root_bounds(current);
        let current_position = if current_bounds.is_none() {
            Some(root_position(current)?)
        } else {
            None
        };
        let mut best = None;
        let mut best_score = f32::MAX;
        for candidate in candidates {
            if Rc::ptr_eq(&candidate, current) {
                continue;
            }
            let score = if let (Some(current_bounds), Some(candidate_bounds)) =
                (current_bounds, root_bounds(&candidate))
            {
                score_candidate_bounds(current_bounds, candidate_bounds, direction)
            } else {
                let Some(candidate_position) = root_position(&candidate) else {
                    continue;
                };
                score_candidate_point(
                    current_bounds.map_or_else(
                        || current_position.expect("a current position was required"),
                        bounds_center,
                    ),
                    candidate_position,
                    direction,
                )
            };
            if score < best_score {
                best_score = score;
                best = Some(candidate);
            }
        }
        best
    }

    fn focus_direction(&mut self, direction: Direction) -> bool {
        self.drop_focus_if_focus_target_hidden();
        let _traversal = TraversalScope::new(&self.traversing);
        let Some(current) = self.primary_focus.clone() else {
            return false;
        };
        let Some(next) = self.find_node_in_direction(&current, direction) else {
            return false;
        };
        self.set_focus(next);
        true
    }

    pub fn focus_left(&mut self) -> bool {
        self.focus_direction(Direction::Left)
    }

    pub fn focus_right(&mut self) -> bool {
        self.focus_direction(Direction::Right)
    }

    pub fn focus_up(&mut self) -> bool {
        self.focus_direction(Direction::Up)
    }

    pub fn focus_down(&mut self) -> bool {
        self.focus_direction(Direction::Down)
    }

    pub fn is_traversing(&self) -> bool {
        self.traversing.get()
    }

    pub fn capture_key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        dispatch_capture_key_from_node(
            self.primary_focus.clone(),
            key,
            modifiers,
            is_pressed,
            is_repeat,
        )
    }
    pub fn key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        self.drop_focus_if_focus_target_hidden();
        if self.capture_key_input(key, modifiers, is_pressed, is_repeat) {
            return true;
        }
        dispatch_key_from_node(
            self.primary_focus.clone(),
            key,
            modifiers,
            is_pressed,
            is_repeat,
        )
    }

    pub fn text_input(&mut self, text: &str) -> bool {
        self.drop_focus_if_focus_target_hidden();
        let mut node = self.primary_focus.clone();
        while let Some(current) = node {
            if current.borrow_mut().text_input(text) {
                return true;
            }
            node = current.borrow().parent();
        }
        false
    }

    /// Whether primary focus or an ancestor consumes typed text.
    pub fn primary_focus_accepts_text(&self) -> bool {
        let mut node = self.primary_focus.clone();
        while let Some(current) = node {
            let focusable = current.borrow().focusable();
            if focusable.is_some_and(|focusable| focusable.borrow().accepts_text_input()) {
                return true;
            }
            node = current.borrow().parent();
        }
        false
    }

    pub fn selected_text(&self) -> String {
        let mut node = self.primary_focus.clone();
        while let Some(current) = node {
            let focusable = current.borrow().focusable();
            if let Some(focusable) = focusable {
                if let Some(text) = focusable.borrow().selected_text() {
                    return text;
                }
            }
            node = current.borrow().parent();
        }
        String::new()
    }

    pub fn gamepad_dispatch(
        &mut self,
        invocation: &ListenerInvocation,
        out_dispatched_scripted_drawable: Option<&mut Option<CoreHandle>>,
    ) -> bool {
        self.drop_focus_if_focus_target_hidden();
        dispatch_gamepad_from_node(
            self.primary_focus.clone(),
            invocation,
            out_dispatched_scripted_drawable,
        )
    }
}

impl Drop for FocusManager {
    fn drop(&mut self) {
        let root_nodes = self.root_nodes.borrow().clone();
        for node in &root_nodes {
            Self::remove_manager(node);
        }
        // No focus/blur notifications during destruction, as in the source.
        self.primary_focus = None;
    }
}

#[cfg(test)]
mod selected_text_tests {
    use super::*;
    use crate::mechanical_port::source::input::focusable::Focusable;

    struct Selection(&'static str);
    impl Focusable for Selection {
        fn key_input(&mut self, _: Key, _: KeyModifiers, _: bool, _: bool) -> bool {
            false
        }
        fn text_input(&mut self, _: &str) -> bool {
            false
        }
        fn selected_text(&self) -> Option<String> {
            (!self.0.is_empty()).then(|| self.0.to_owned())
        }
        fn focused(&mut self) {}
        fn blurred(&mut self) {}
    }

    #[test]
    fn selected_text_returns_first_nonempty_selection_up_focus_chain() {
        let mut manager = FocusManager::new();
        assert_eq!(manager.selected_text(), "");
        let root = FocusNode::new(Some(Rc::new(RefCell::new(Selection("ancestor")))));
        let empty = FocusNode::new(Some(Rc::new(RefCell::new(Selection("")))));
        let leaf = FocusNode::new(None);
        FocusNode::add_child(&root, empty.clone());
        FocusNode::add_child(&empty, leaf.clone());
        manager.primary_focus = Some(leaf.clone());
        assert_eq!(manager.selected_text(), "ancestor");
        leaf.borrow_mut()
            .set_focusable(Some(Rc::new(RefCell::new(Selection("nearest")))));
        assert_eq!(manager.selected_text(), "nearest");
        root.borrow_mut().clear_focusable();
        leaf.borrow_mut().clear_focusable();
        assert_eq!(manager.selected_text(), "");
    }

    #[test]
    fn secure_selection_consumes_lookup_instead_of_revealing_ancestor() {
        struct Secure;
        impl Focusable for Secure {
            fn key_input(&mut self, _: Key, _: KeyModifiers, _: bool, _: bool) -> bool {
                false
            }
            fn text_input(&mut self, _: &str) -> bool {
                false
            }
            fn selected_text(&self) -> Option<String> {
                Some(String::new())
            }
            fn focused(&mut self) {}
            fn blurred(&mut self) {}
        }
        let root = FocusNode::new(Some(Rc::new(RefCell::new(Selection("ancestor")))));
        let secure = FocusNode::new(Some(Rc::new(RefCell::new(Secure))));
        FocusNode::add_child(&root, secure.clone());
        let mut manager = FocusManager::new();
        manager.primary_focus = Some(secure.clone());
        assert_eq!(manager.selected_text(), "");
        secure.borrow_mut().clear_focusable();
        assert_eq!(manager.selected_text(), "ancestor");
    }

    #[test]
    fn pending_focus_cap_drops_oldest_and_finish_is_root_scoped() {
        let arena = crate::mechanical_port::source::core::CoreArena::default();
        let a = Some(arena.insert(Artboard::default()));
        let b = Some(arena.insert(Artboard::default()));
        let mut manager = FocusManager::new();
        for traversal_kind in 0..65 {
            manager.enqueue_focus_request(PendingFocusRequest {
                kind: PendingFocusRequestKind::Traverse,
                node: None,
                traversal_kind,
                root_artboard: a.clone(),
            });
        }
        assert_eq!(manager.pending_focus_requests.len(), 64);
        assert_eq!(manager.pending_focus_requests[0].traversal_kind, 1);
        manager.finish_pending_focus_requests(b.clone());
        assert_eq!(manager.pending_focus_requests.len(), 64);
        manager.process_pending_focus_requests(a.clone());
        assert_eq!(manager.pending_focus_requests.len(), 64);
        manager.finish_pending_focus_requests(a);
        assert!(manager.pending_focus_requests.is_empty());
        manager.request_traversal(0, b);
        manager.finish_all_pending_focus_requests();
        assert!(manager.pending_focus_requests.is_empty());
    }

    #[test]
    fn pending_focus_preserves_root_order_and_retries_after_eligibility_update() {
        let arena = crate::mechanical_port::source::core::CoreArena::default();
        let a = Some(arena.insert(Artboard::default()));
        let b = Some(arena.insert(Artboard::default()));
        let blocked = FocusNode::new(Some(Rc::new(RefCell::new(Selection("blocked")))));
        blocked.borrow_mut().set_can_focus(false);
        let eligible = FocusNode::new(Some(Rc::new(RefCell::new(Selection("ready")))));
        let mut manager = FocusManager::new();
        manager.request_focus(Some(blocked.clone()), a.clone());
        manager.request_focus(Some(eligible.clone()), a.clone());
        assert!(manager.primary_focus().is_none());
        manager.request_focus(Some(eligible.clone()), b.clone());
        assert!(manager.has_focus(&eligible));
        manager.process_pending_focus_requests(b);
        assert_eq!(manager.pending_focus_requests.len(), 2);
        blocked.borrow_mut().set_can_focus(true);
        manager.process_pending_focus_requests(a.clone());
        assert!(manager.pending_focus_requests.is_empty());
        assert!(manager.has_focus(&eligible));
        manager.request_focus(Some(blocked.clone()), a.clone());
        assert!(manager.has_focus(&blocked));
        blocked.borrow_mut().set_can_focus(false);
        manager.request_focus(Some(blocked.clone()), a.clone());
        // Existing focus counts as applied, even if the focused target became
        // ineligible, matching requestFocus's hasFocus check after setFocus.
        assert!(manager.pending_focus_requests.is_empty());
        manager.clear_focus();
        manager.request_focus(Some(blocked.clone()), a.clone());
        manager.request_clear_focus(a.clone());
        blocked.borrow_mut().set_can_focus(true);
        manager.process_all_pending_focus_requests();
        assert!(manager.primary_focus().is_none());
        blocked.borrow_mut().set_can_focus(false);
        manager.request_focus(Some(blocked.clone()), a.clone());
        blocked.borrow_mut().clear_focusable();
        manager.process_pending_focus_requests(a);
        assert!(manager.pending_focus_requests.is_empty());
    }

    #[test]
    fn merge_sorted_nodes_matches_sequential_insertion_with_unowned_nodes() {
        use std::collections::HashMap;

        fn make_node(label: &str) -> FocusNodeRef {
            let node = FocusNode::new(None);
            node.borrow_mut().name = label.to_owned();
            node
        }

        fn labels(nodes: &[FocusNodeRef]) -> Vec<String> {
            nodes.iter().map(|n| n.borrow().name.clone()).collect()
        }

        fn run_case(
            existing_spec: &[(&str, Option<usize>)],
            incoming_spec: &[(&str, usize)],
        ) -> Vec<String> {
            let mut ranks: HashMap<*const RefCell<FocusNode>, usize> = HashMap::new();
            let existing: Vec<FocusNodeRef> = existing_spec
                .iter()
                .map(|(name, rank)| {
                    let node = make_node(name);
                    if let Some(rank) = rank {
                        ranks.insert(Rc::as_ptr(&node), *rank);
                    }
                    node
                })
                .collect();
            let incoming: Vec<FocusNodeRef> = incoming_spec
                .iter()
                .map(|(name, rank)| {
                    let node = make_node(name);
                    ranks.insert(Rc::as_ptr(&node), *rank);
                    node
                })
                .collect();

            // Reference sequential-insertion oracle matching pre-#1595 behavior.
            let mut expected = existing.clone();
            for node in &incoming {
                let at = ranks[&Rc::as_ptr(node)];
                let idx = expected
                    .iter()
                    .position(|sibling| {
                        ranks
                            .get(&Rc::as_ptr(sibling))
                            .is_some_and(|&sibling_at| sibling_at > at)
                    })
                    .unwrap_or(expected.len());
                expected.insert(idx, node.clone());
            }

            let actual = FocusManager::merge_sorted_nodes(existing, incoming, &mut |a, b| {
                let ra = ranks.get(&Rc::as_ptr(a))?;
                let rb = ranks.get(&Rc::as_ptr(b))?;
                Some(ra.cmp(rb))
            });
            let actual_labels = labels(&actual);
            assert_eq!(actual_labels, labels(&expected));
            actual_labels
        }

        // Exact UNIV-8249 failing case: [A, external, C] + [B, D] -> [A, external, B, C, D]
        assert_eq!(
            run_case(
                &[("A", Some(10)), ("external", None), ("C", Some(30))],
                &[("B", 20), ("D", 40)],
            ),
            ["A", "external", "B", "C", "D"],
        );
        // Unowned at start
        assert_eq!(
            run_case(
                &[("ext1", None), ("ext2", None), ("B", Some(20))],
                &[("A", 10), ("C", 30)],
            ),
            ["ext1", "ext2", "A", "B", "C"],
        );
        // Unowned at end with incoming both smaller and larger than owned
        assert_eq!(
            run_case(
                &[("C", Some(30)), ("ext1", None), ("ext2", None)],
                &[("A", 10)],
            ),
            ["A", "C", "ext1", "ext2"],
        );
        assert_eq!(
            run_case(
                &[("A", Some(10)), ("ext1", None), ("ext2", None)],
                &[("B", 20)],
            ),
            ["A", "ext1", "ext2", "B"],
        );
        // Only unowned nodes
        assert_eq!(
            run_case(&[("ext1", None), ("ext2", None)], &[("A", 10), ("B", 20)]),
            ["ext1", "ext2", "A", "B"],
        );
        // Multiple interleaved unowned nodes
        assert_eq!(
            run_case(
                &[
                    ("ext0", None),
                    ("A", Some(10)),
                    ("ext1", None),
                    ("ext2", None),
                    ("D", Some(40)),
                    ("ext3", None),
                ],
                &[("B", 20), ("C", 30), ("E", 50)],
            ),
            ["ext0", "A", "ext1", "ext2", "B", "C", "D", "ext3", "E"],
        );
        // Binary-search fast path sizes (existing.len() > incoming.len() * 8)
        // with unowned at start, middle, end, and pure owned (1 and 2 incoming).
        assert_eq!(
            run_case(
                &[
                    ("ext0", None),
                    ("C", Some(30)),
                    ("D", Some(40)),
                    ("E", Some(50)),
                    ("F", Some(60)),
                    ("G", Some(70)),
                    ("H", Some(80)),
                    ("I", Some(90)),
                    ("J", Some(100)),
                    ("K", Some(110)),
                ],
                &[("B", 20)],
            ),
            ["ext0", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K"],
        );
        assert_eq!(
            run_case(
                &[
                    ("A", Some(10)),
                    ("ext", None),
                    ("C", Some(30)),
                    ("D", Some(40)),
                    ("E", Some(50)),
                    ("F", Some(60)),
                    ("G", Some(70)),
                    ("H", Some(80)),
                    ("I", Some(90)),
                    ("J", Some(100)),
                ],
                &[("B", 20)],
            ),
            ["A", "ext", "B", "C", "D", "E", "F", "G", "H", "I", "J"],
        );
        assert_eq!(
            run_case(
                &[
                    ("A", Some(10)),
                    ("B", Some(20)),
                    ("C", Some(30)),
                    ("D", Some(40)),
                    ("E", Some(50)),
                    ("F", Some(60)),
                    ("G", Some(70)),
                    ("H", Some(80)),
                    ("I", Some(90)),
                    ("ext_end", None),
                ],
                &[("Z", 999)],
            ),
            ["A", "B", "C", "D", "E", "F", "G", "H", "I", "ext_end", "Z"],
        );
        assert_eq!(
            run_case(
                &[
                    ("A", Some(10)),
                    ("B", Some(20)),
                    ("C", Some(30)),
                    ("ext", None),
                    ("E", Some(50)),
                    ("F", Some(60)),
                    ("G", Some(70)),
                    ("H", Some(80)),
                    ("I", Some(90)),
                    ("J", Some(100)),
                    ("K", Some(110)),
                    ("L", Some(120)),
                    ("M", Some(130)),
                    ("N", Some(140)),
                    ("O", Some(150)),
                    ("P", Some(160)),
                    ("Q", Some(170)),
                ],
                &[("D", 40), ("R", 180)],
            ),
            [
                "A", "B", "C", "ext", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O",
                "P", "Q", "R"
            ],
        );
        // Pure owned binary-search fast path with 2 incoming nodes (exercises
        // the multi-position linear emission without bailing).
        assert_eq!(
            run_case(
                &[
                    ("A", Some(10)),
                    ("C", Some(30)),
                    ("D", Some(40)),
                    ("E", Some(50)),
                    ("F", Some(60)),
                    ("G", Some(70)),
                    ("H", Some(80)),
                    ("I", Some(90)),
                    ("J", Some(100)),
                    ("K", Some(110)),
                    ("L", Some(120)),
                    ("M", Some(130)),
                    ("N", Some(140)),
                    ("O", Some(150)),
                    ("P", Some(160)),
                    ("Q", Some(170)),
                    ("S", Some(190)),
                ],
                &[("B", 20), ("R", 180)],
            ),
            [
                "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P",
                "Q", "R", "S"
            ],
        );
    }
}
