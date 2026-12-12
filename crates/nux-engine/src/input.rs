//! Reverse paint-order hit-testing, pressable state + pressed look overrides,
//! keyboard focus management, and flat `TextInput` editing (`InputTable`).

use nux_kernels::css_layout::paint::overflow_clip_contains;
use nux_kernels::math::{aabb::Aabb, mat2d::Mat2D, vec2d::Vec2D};
use nuxie_render_api::ColorInt;

use crate::id::{BoxId, DragId, NodeIdx, ScrollId, TextId, TextInputId};
use crate::layout::LayoutTable;
use crate::nxcb::BorrowedValue;
use crate::scroll::{ScrollTable, SwipeReport, held_displacement};
use crate::semantics::SemanticsTable;
use crate::text::TextTable;
use crate::transform::TransformTable;
use crate::tree::{NodeFlags, NodeKind, TreeTable};

/// Schema type key for `TextInput`.
pub const TYPE_TEXT_INPUT: u16 = 569;

/// Schema property keys for `TextInput` (569).
pub const PROP_TEXT_INPUT_ALIGN: u16 = 222;
pub const PROP_TEXT_INPUT_MAX_CHARS: u16 = 489;
pub const PROP_TEXT_INPUT_MAX_LINES: u16 = 490;
pub const PROP_TEXT_INPUT_TEXT: u16 = 817;
pub const PROP_TEXT_INPUT_MULTILINE: u16 = 979;
pub const PROP_TEXT_INPUT_OBSCURED: u16 = 1095;
pub const PROP_TEXT_INPUT_SELECT_ALL_ON_FOCUS: u16 = 1099;

/// Visual overrides applied while a pressable box is actively held down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PressedLook {
    pub background_color: Option<ColorInt>,
    pub opacity: Option<f32>,
    pub scale: Option<f32>,
}

/// Result returned by pointer dispatch (`pointer_down`, `pointer_move`, `pointer_up`, `pointer_cancel`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointerOutcome {
    pub hit: Option<NodeIdx>,
    pub pressed_node: Option<NodeIdx>,
    pub clicked_node: Option<NodeIdx>,
    pub focused_node: Option<NodeIdx>,
    pub tapped_text_input: Option<(NodeIdx, Vec2D)>,
    pub scroll_active: Option<ScrollId>,
    pub drag_active: Option<DragId>,
    pub swipe: Option<SwipeReport>,
}

impl PointerOutcome {
    /// Returns `true` when the pointer event landed on or engaged an interactive
    /// target (pressable, text input, scroll container, drag source, or swipe)
    /// rather than an inert background node.
    #[inline]
    pub fn is_interactive_hit(&self) -> bool {
        self.pressed_node.is_some()
            || self.clicked_node.is_some()
            || self.tapped_text_input.is_some()
            || self.scroll_active.is_some()
            || self.drag_active.is_some()
            || self.swipe.is_some()
    }
}

pub struct TextInputEntry {
    pub alive: bool,
    pub node: NodeIdx,
    pub text: String,
    pub cursor_byte: usize,
    pub selection_anchor_byte: usize,
    pub max_characters: u32,
    pub max_lines: u32,
    pub align_value: u32,
    pub multiline: bool,
    pub obscured: bool,
    pub select_all_on_focus: bool,
    undo_stack: Vec<(String, usize, usize)>,
    redo_stack: Vec<(String, usize, usize)>,
}

impl TextInputEntry {
    /// Returns the ordered `(lo, hi)` byte range of the current selection.
    #[inline]
    pub fn selection_byte_range(&self) -> (usize, usize) {
        let a = self.cursor_byte.min(self.text.len());
        let b = self.selection_anchor_byte.min(self.text.len());
        (a.min(b), a.max(b))
    }

    fn push_undo(&mut self) {
        self.undo_stack.push((
            self.text.clone(),
            self.cursor_byte,
            self.selection_anchor_byte,
        ));
        if self.undo_stack.len() > 64 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn insert_str(&mut self, s: &str) -> bool {
        if s.is_empty() {
            return false;
        }
        let filtered: String = if self.multiline {
            s.to_string()
        } else {
            s.chars().filter(|&c| c != '\n' && c != '\r').collect()
        };
        if filtered.is_empty() {
            return false;
        }
        let (sel_lo, sel_hi) = self.selection_byte_range();
        let has_selection = sel_lo < sel_hi;
        let to_insert: String = if self.max_characters > 0 {
            // HTML / web `maxlength` counts UTF-16 code units, keeping whole
            // scalar values while they fit (matching `lengths.tsv`).
            let before_utf16: usize = self.text[..sel_lo].encode_utf16().count();
            let after_utf16: usize = self.text[sel_hi..].encode_utf16().count();
            let mut room =
                (self.max_characters as usize).saturating_sub(before_utf16 + after_utf16);
            let mut kept = String::new();
            for ch in filtered.chars() {
                let u16_len = ch.len_utf16();
                if u16_len > room {
                    break;
                }
                room -= u16_len;
                kept.push(ch);
            }
            kept
        } else {
            filtered
        };
        if to_insert.is_empty() && !has_selection {
            return false;
        }
        self.push_undo();
        if has_selection {
            self.text.drain(sel_lo..sel_hi);
            self.cursor_byte = sel_lo;
            self.selection_anchor_byte = sel_lo;
        }
        self.text.insert_str(self.cursor_byte, &to_insert);
        self.cursor_byte += to_insert.len();
        self.selection_anchor_byte = self.cursor_byte;
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor_byte != self.selection_anchor_byte {
            self.push_undo();
            return self.delete_selection();
        }
        if self.cursor_byte == 0 {
            return false;
        }
        self.push_undo();
        let prev = prev_char_boundary(&self.text, self.cursor_byte);
        self.text.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        self.selection_anchor_byte = prev;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        if self.cursor_byte != self.selection_anchor_byte {
            self.push_undo();
            return self.delete_selection();
        }
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        self.push_undo();
        let next = next_char_boundary(&self.text, self.cursor_byte);
        self.text.drain(self.cursor_byte..next);
        true
    }

    pub fn select_all(&mut self) {
        self.selection_anchor_byte = 0;
        self.cursor_byte = self.text.len();
    }

    pub fn move_caret(&mut self, direction: i8, to_boundary: bool, extend_selection: bool) {
        let next = if to_boundary {
            if direction < 0 { 0 } else { self.text.len() }
        } else if direction < 0 {
            if !extend_selection && self.cursor_byte != self.selection_anchor_byte {
                self.cursor_byte.min(self.selection_anchor_byte)
            } else {
                prev_char_boundary(&self.text, self.cursor_byte)
            }
        } else if !extend_selection && self.cursor_byte != self.selection_anchor_byte {
            self.cursor_byte.max(self.selection_anchor_byte)
        } else {
            next_char_boundary(&self.text, self.cursor_byte)
        };
        self.cursor_byte = next;
        if !extend_selection {
            self.selection_anchor_byte = next;
        }
    }

    pub fn set_caret_char_index(&mut self, char_index: usize) {
        let byte = self
            .text
            .char_indices()
            .nth(char_index)
            .map_or(self.text.len(), |(b, _)| b);
        self.cursor_byte = byte;
        self.selection_anchor_byte = byte;
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_cursor, prev_anchor)) = self.undo_stack.pop() else {
            return false;
        };
        let changed = prev_text != self.text;
        self.redo_stack.push((
            std::mem::replace(&mut self.text, prev_text),
            self.cursor_byte,
            self.selection_anchor_byte,
        ));
        self.cursor_byte = prev_cursor.min(self.text.len());
        self.selection_anchor_byte = prev_anchor.min(self.text.len());
        changed
    }

    pub fn redo(&mut self) -> bool {
        let Some((next_text, next_cursor, next_anchor)) = self.redo_stack.pop() else {
            return false;
        };
        let changed = next_text != self.text;
        self.undo_stack.push((
            std::mem::replace(&mut self.text, next_text),
            self.cursor_byte,
            self.selection_anchor_byte,
        ));
        self.cursor_byte = next_cursor.min(self.text.len());
        self.selection_anchor_byte = next_anchor.min(self.text.len());
        changed
    }

    pub fn move_cursor_left(&mut self, extend_selection: bool) {
        self.move_caret(-1, false, extend_selection);
    }

    pub fn move_cursor_right(&mut self, extend_selection: bool) {
        self.move_caret(1, false, extend_selection);
    }

    fn delete_selection(&mut self) -> bool {
        if self.cursor_byte == self.selection_anchor_byte {
            return false;
        }
        let lo = self.cursor_byte.min(self.selection_anchor_byte);
        let hi = self.cursor_byte.max(self.selection_anchor_byte);
        self.text.drain(lo..hi);
        self.cursor_byte = lo;
        self.selection_anchor_byte = lo;
        true
    }
}

/// Active pointer/gesture/focus/text-input state table.
pub struct InputTable {
    text_inputs: Vec<TextInputEntry>,
    free_text_inputs: Vec<TextInputId>,

    /// Currently pressed pressable node (if pointer is down and inside bounds).
    pressed_node: Option<NodeIdx>,
    /// Press target latched on `pointer_down`.
    press_origin: Option<NodeIdx>,
    /// Active drag-to-scroll container latched on `pointer_down` / `pointer_move`.
    active_scroll: Option<ScrollId>,
    /// Full ancestor chain of interactive scroll containers (innermost first) for nested arbitration.
    scroll_chain: Vec<ScrollId>,
    /// Active drag source latched on `pointer_down` / `pointer_move`.
    active_drag: Option<DragId>,
    pointer_down_pos: Vec2D,
    last_pointer_pos: Vec2D,
    scroll_drag_started: bool,

    /// Currently focused node (`TextInput` or focusable box).
    focused_node: Option<NodeIdx>,
}

impl InputTable {
    pub fn new() -> Self {
        Self {
            text_inputs: Vec::new(),
            free_text_inputs: Vec::new(),
            pressed_node: None,
            press_origin: None,
            active_scroll: None,
            scroll_chain: Vec::new(),
            active_drag: None,
            pointer_down_pos: Vec2D::default(),
            last_pointer_pos: Vec2D::default(),
            scroll_drag_started: false,
            focused_node: None,
        }
    }

    #[inline]
    pub fn pressed_node(&self) -> Option<NodeIdx> {
        self.pressed_node
    }

    #[inline]
    pub fn clear_press(&mut self) {
        self.pressed_node = None;
        self.press_origin = None;
    }

    #[inline]
    pub fn focused_node(&self) -> Option<NodeIdx> {
        self.focused_node
    }

    #[inline]
    pub fn text_input(&self, id: TextInputId) -> Option<&TextInputEntry> {
        self.text_inputs.get(id.as_usize()).filter(|t| t.alive)
    }

    #[inline]
    pub fn text_input_mut(&mut self, id: TextInputId) -> Option<&mut TextInputEntry> {
        self.text_inputs.get_mut(id.as_usize()).filter(|t| t.alive)
    }

    /// Iterate over all alive `(TextInputId, &TextInputEntry)` slots in flat table order.
    pub fn live_text_inputs(&self) -> impl Iterator<Item = (TextInputId, &TextInputEntry)> {
        self.text_inputs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.alive)
            .map(|(i, t)| (TextInputId(i as u32), t))
    }

    pub fn alloc_text_input(&mut self, node: NodeIdx) -> TextInputId {
        if let Some(reused) = self.free_text_inputs.pop() {
            if let Some(entry) = self.text_inputs.get_mut(reused.as_usize()) {
                *entry = TextInputEntry {
                    alive: true,
                    node,
                    text: String::new(),
                    cursor_byte: 0,
                    selection_anchor_byte: 0,
                    max_characters: 0,
                    max_lines: 0,
                    align_value: 0,
                    multiline: true,
                    obscured: false,
                    select_all_on_focus: false,
                    undo_stack: Vec::new(),
                    redo_stack: Vec::new(),
                };
            }
            reused
        } else {
            let id = TextInputId(self.text_inputs.len() as u32);
            self.text_inputs.push(TextInputEntry {
                alive: true,
                node,
                text: String::new(),
                cursor_byte: 0,
                selection_anchor_byte: 0,
                max_characters: 0,
                max_lines: 0,
                align_value: 0,
                multiline: true,
                obscured: false,
                select_all_on_focus: false,
                undo_stack: Vec::new(),
                redo_stack: Vec::new(),
            });
            id
        }
    }

    pub fn retire_text_input(&mut self, id: TextInputId) {
        if let Some(entry) = self.text_inputs.get_mut(id.as_usize())
            && entry.alive
        {
            if self.focused_node == Some(entry.node) {
                self.focused_node = None;
            }
            entry.alive = false;
            entry.text.clear();
            self.free_text_inputs.push(id);
        }
    }

    pub fn on_node_retired(&mut self, node: NodeIdx) {
        if self.pressed_node == Some(node) {
            self.pressed_node = None;
        }
        if self.press_origin == Some(node) {
            self.press_origin = None;
        }
        if self.focused_node == Some(node) {
            self.focused_node = None;
        }
    }

    pub fn set_text_input_property(
        &mut self,
        id: TextInputId,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let Some(entry) = self.text_inputs.get_mut(id.as_usize()) else {
            return false;
        };
        if !entry.alive {
            return false;
        }
        match (property, value) {
            (PROP_TEXT_INPUT_TEXT, BorrowedValue::Text(s)) => {
                if entry.text != s {
                    entry.text.clear();
                    entry.text.push_str(s);
                    entry.cursor_byte = entry.text.len();
                    entry.selection_anchor_byte = entry.cursor_byte;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_INPUT_MAX_CHARS, BorrowedValue::Unsigned(v)) => {
                entry.max_characters = v;
                true
            }
            (PROP_TEXT_INPUT_MAX_LINES, BorrowedValue::Unsigned(v)) => {
                entry.max_lines = v;
                true
            }
            (PROP_TEXT_INPUT_ALIGN, BorrowedValue::Unsigned(v)) => {
                entry.align_value = v;
                true
            }
            (PROP_TEXT_INPUT_MULTILINE, BorrowedValue::Bool(b)) => {
                entry.multiline = b;
                true
            }
            (PROP_TEXT_INPUT_OBSCURED, BorrowedValue::Bool(b)) => {
                entry.obscured = b;
                true
            }
            (PROP_TEXT_INPUT_SELECT_ALL_ON_FOCUS, BorrowedValue::Bool(b)) => {
                entry.select_all_on_focus = b;
                true
            }
            _ => false,
        }
    }

    /// Set keyboard focus to `node` (or clear with `None`).
    pub fn set_focus(&mut self, tree: &TreeTable, node: Option<NodeIdx>) -> Option<NodeIdx> {
        let valid = node.filter(|&n| {
            tree.is_idx_alive(n)
                && !tree.any_in_ancestry_has_flag(
                    n,
                    NodeFlags(NodeFlags::ASLEEP.0 | NodeFlags::COLLAPSED.0 | NodeFlags::LEAVING.0),
                )
                && tree.node_is_css_visible(n)
        });
        self.focused_node = valid;
        if let Some(n) = valid
            && tree.kind(n) == NodeKind::TextInput
            && let Some(ti) = self.text_input_mut(TextInputId(tree.payload(n)))
            && ti.select_all_on_focus
        {
            ti.select_all();
        }
        self.focused_node
    }

    /// Move focus to the next (or previous) focusable node (`HAS_FOCUS` or `TextInput`).
    pub fn advance_focus(
        &mut self,
        tree: &TreeTable,
        semantics: &SemanticsTable,
        reverse: bool,
    ) -> Option<NodeIdx> {
        let mut focusables = Vec::new();
        collect_focusables(tree, semantics, NodeIdx::ROOT, &mut focusables);
        if focusables.is_empty() {
            self.focused_node = None;
            return None;
        }
        let next = match self
            .focused_node
            .and_then(|cur| focusables.iter().position(|&n| n == cur))
        {
            Some(pos) => {
                if reverse {
                    if pos == 0 {
                        focusables[focusables.len() - 1]
                    } else {
                        focusables[pos - 1]
                    }
                } else {
                    focusables[(pos + 1) % focusables.len()]
                }
            }
            None => {
                if reverse {
                    focusables[focusables.len() - 1]
                } else {
                    focusables[0]
                }
            }
        };
        self.set_focus(tree, Some(next))
    }

    /// Reverse paint-order hit-test at artboard point `(x, y)`.
    ///
    /// Respects CSS elliptical rounded clips and skips sleeping, collapsed,
    /// hidden-in-place, and leaving subtrees.
    pub fn hit_test(
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        texts: &TextTable,
        x: f32,
        y: f32,
    ) -> Option<NodeIdx> {
        hit_test_subtree(
            tree,
            transforms,
            layout,
            texts,
            NodeIdx::ROOT,
            Vec2D::new(x, y),
        )
    }

    /// Front-to-back reverse paint-order hit-test collecting every drawn node
    /// whose geometry or layout box contains `(x, y)`, along with its world AABB.
    pub fn hit_test_all_with_bounds(
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        texts: &TextTable,
        x: f32,
        y: f32,
    ) -> Vec<(NodeIdx, Aabb)> {
        let mut out = Vec::new();
        collect_hits_subtree(
            tree,
            transforms,
            layout,
            texts,
            NodeIdx::ROOT,
            Vec2D::new(x, y),
            &mut out,
        );
        out
    }

    /// Handle pointer down at `(x, y)`.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_down(
        &mut self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        texts: &TextTable,
        semantics: &SemanticsTable,
        scrolls: &mut ScrollTable,
        x: f32,
        y: f32,
    ) -> PointerOutcome {
        let pos = Vec2D::new(x, y);
        self.pointer_down_pos = pos;
        self.last_pointer_pos = pos;
        self.scroll_drag_started = false;
        self.active_scroll = None;
        self.scroll_chain.clear();
        self.active_drag = None;

        let hit = Self::hit_test(tree, transforms, layout, texts, x, y);
        let pressable = hit
            .and_then(|n| find_ancestor_with_flag(tree, n, NodeFlags::PRESSABLE))
            .filter(|&p| !semantics.nearest_disabled(tree, p));
        self.press_origin = pressable;
        self.pressed_node = pressable;

        // Latch ancestor chain of interactive scroll containers (innermost -> outermost) & nearest drag source.
        if let Some(hit_node) = hit {
            let mut cursor = hit_node;
            while cursor.is_some() {
                if let Some(sid) = scrolls.scroll_for_node(cursor)
                    && scrolls.scroll(sid).is_some_and(|s| s.interactive)
                {
                    if self.active_scroll.is_none() {
                        self.active_scroll = Some(sid);
                    }
                    self.scroll_chain.push(sid);
                }
                if self.active_drag.is_none()
                    && let Some(did) = scrolls.drag_for_node(cursor)
                {
                    self.active_drag = Some(did);
                    if let Some(d) = scrolls.drag_mut(did) {
                        d.active = true;
                        d.raw_delta = 0.0;
                        d.presented = 0.0;
                    }
                }
                cursor = tree.parent(cursor);
            }
        }

        // Update focus if a focusable node (`TextInput` or `HAS_FOCUS`) was tapped.
        // An `<input>` box wraps `TextInput` as `input_box -> content_box (HAS_SCROLL) -> words_box -> TextInput`,
        // so tapping anywhere inside the input box (including its placeholder or content box) focuses its `TextInput`.
        let focus_target = hit.and_then(|n| {
            let mut cursor = n;
            while cursor.is_some() && cursor != NodeIdx::ROOT {
                if let Some(ti) = find_input_box_text_input(tree, cursor) {
                    if tree.flags(ti).contains(NodeFlags::HAS_FOCUS)
                        && !semantics.nearest_disabled(tree, ti)
                    {
                        return Some(ti);
                    }
                    return None;
                }
                if tree.flags(cursor).contains(NodeFlags::HAS_FOCUS)
                    && !semantics.nearest_disabled(tree, cursor)
                {
                    return Some(cursor);
                }
                cursor = tree.parent(cursor);
            }
            None
        });
        let tapped_text_input = if let Some(target) = focus_target {
            let focused = self.set_focus(tree, Some(target));
            focused
                .filter(|&f| tree.kind(f) == NodeKind::TextInput)
                .map(|f| (f, pos))
        } else {
            None
        };

        PointerOutcome {
            hit,
            pressed_node: self.pressed_node,
            clicked_node: None,
            focused_node: self.focused_node,
            tapped_text_input,
            scroll_active: self.active_scroll,
            drag_active: self.active_drag,
            swipe: None,
        }
    }

    /// Handle pointer move at `(x, y)` with frame step `dt` (for scroll velocity).
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_move(
        &mut self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        texts: &TextTable,
        scrolls: &mut ScrollTable,
        x: f32,
        y: f32,
        dt: f32,
    ) -> PointerOutcome {
        let pos = Vec2D::new(x, y);
        let dx = pos.x - self.last_pointer_pos.x;
        let dy = pos.y - self.last_pointer_pos.y;
        self.last_pointer_pos = pos;

        if !self.scroll_chain.is_empty() {
            let total_dx = pos.x - self.pointer_down_pos.x;
            let total_dy = pos.y - self.pointer_down_pos.y;
            let abs_dx = total_dx.abs();
            let abs_dy = total_dy.abs();
            let mut just_started = false;
            if !self.scroll_drag_started {
                // Find whether any scroll ancestor exceeded its drag threshold, then latch
                // ONE scroll owner for the whole gesture (matching FindNodeToLatch / UIKit):
                // innermost scroller that has scroll room in the drag direction, or if none
                // can move in that direction, the outermost scroller allowing that axis.
                let mut axis_hint: Option<u8> = None;
                for &sid in &self.scroll_chain {
                    if let Some(s) = scrolls.scroll(sid) {
                        if s.direction.allows_x()
                            && abs_dx >= s.threshold
                            && (!s.direction.allows_y() || abs_dx >= abs_dy)
                        {
                            axis_hint = Some(1);
                            break;
                        }
                        if s.direction.allows_y()
                            && abs_dy >= s.threshold
                            && (!s.direction.allows_x() || abs_dy >= abs_dx)
                        {
                            axis_hint = Some(0);
                            break;
                        }
                    }
                }
                if let Some(axis) = axis_hint {
                    let delta_offset = if axis == 1 { -total_dx } else { -total_dy };
                    let mut picked: Option<ScrollId> = None;
                    for &sid in &self.scroll_chain {
                        if scrolls
                            .scroll(sid)
                            .is_some_and(|s| s.has_scroll_room(axis, delta_offset))
                        {
                            picked = Some(sid);
                            break;
                        }
                    }
                    if picked.is_none() {
                        for &sid in self.scroll_chain.iter().rev() {
                            if let Some(s) = scrolls.scroll(sid)
                                && ((axis == 1 && s.direction.allows_x())
                                    || (axis == 0 && s.direction.allows_y()))
                            {
                                picked = Some(sid);
                                break;
                            }
                        }
                    }
                    if let Some(sid) = picked {
                        self.scroll_drag_started = true;
                        self.active_scroll = Some(sid);
                        just_started = true;
                        if let Some(s) = scrolls.scroll_mut(sid) {
                            s.active_drag = true;
                        }
                        // Scrolling cancels any pending press.
                        self.pressed_node = None;
                        self.press_origin = None;
                    }
                }
            }
            if self.scroll_drag_started
                && let Some(sid) = self.active_scroll
                && let Some(s) = scrolls.scroll_mut(sid)
            {
                // On the threshold-crossing frame, apply the full displacement from
                // `pointer_down_pos` so content moves 1:1 with the finger from press.
                let move_x = if just_started { -total_dx } else { -dx };
                let move_y = if just_started { -total_dy } else { -dy };
                let mult = s.drag_multiplier;
                let step_x = if s.direction.allows_x() {
                    move_x * mult
                } else {
                    0.0
                };
                let step_y = if s.direction.allows_y() {
                    move_y * mult
                } else {
                    0.0
                };
                s.active_drag = true;
                // Velocity on the threshold-crossing frame uses only the incremental frame delta
                // `(-dx, -dy)` rather than the accumulated threshold jump.
                let vel_dx = if s.direction.allows_x() {
                    -dx * mult
                } else {
                    0.0
                };
                let vel_dy = if s.direction.allows_y() {
                    -dy * mult
                } else {
                    0.0
                };
                let _ = s.apply_scroll_delta_with_vel(step_x, step_y, vel_dx, vel_dy, dt, true);
            }
        }

        if let Some(did) = self.active_drag
            && let Some(d) = scrolls.drag_mut(did)
        {
            if d.is_drag_source {
                let axis_delta = if d.axis == 1 { dx } else { dy };
                d.raw_delta += axis_delta;
                d.presented = held_displacement(d.raw_delta);
                if d.axis == 1 {
                    d.offset_x = d.presented;
                } else {
                    d.offset_y = d.presented;
                }
                if d.raw_delta.abs() >= 4.0 {
                    self.pressed_node = None;
                    self.press_origin = None;
                }
            } else {
                if d.direction.allows_x() {
                    d.offset_x += dx;
                }
                if d.direction.allows_y() {
                    d.offset_y += dy;
                }
            }
        }

        let hit = Self::hit_test(tree, transforms, layout, texts, x, y);
        if let Some(origin) = self.press_origin {
            let still_inside = hit
                .and_then(|n| find_ancestor_with_flag(tree, n, NodeFlags::PRESSABLE))
                .is_some_and(|p| p == origin);
            self.pressed_node = still_inside.then_some(origin);
        }

        PointerOutcome {
            hit,
            pressed_node: self.pressed_node,
            clicked_node: None,
            focused_node: self.focused_node,
            tapped_text_input: None,
            scroll_active: self
                .scroll_drag_started
                .then_some(self.active_scroll)
                .flatten(),
            drag_active: self.active_drag,
            swipe: None,
        }
    }

    /// Handle pointer up at `(x, y)`. Emits `clicked_node` if released over the pressed origin,
    /// triggers snap-to-child on snapped scroll containers, and emits `swipe` for armed 64pt `DragSource`s.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_up(
        &mut self,
        tree: &TreeTable,
        transforms: &TransformTable,
        layout: &LayoutTable,
        texts: &TextTable,
        scrolls: &mut ScrollTable,
        x: f32,
        y: f32,
    ) -> PointerOutcome {
        let hit = Self::hit_test(tree, transforms, layout, texts, x, y);
        let clicked = self.press_origin.filter(|&origin| {
            !self.scroll_drag_started
                && hit
                    .and_then(|n| find_ancestor_with_flag(tree, n, NodeFlags::PRESSABLE))
                    .is_some_and(|p| p == origin)
        });
        for &sid in &self.scroll_chain {
            let was_dragging = scrolls.scroll(sid).is_some_and(|s| s.active_drag);
            if let Some(s) = scrolls.scroll_mut(sid) {
                s.active_drag = false;
            }
            if was_dragging {
                scrolls.latch_snap_target(sid, tree, layout);
            }
        }
        self.active_scroll = None;
        self.scroll_chain.clear();

        let mut swipe = None;
        if let Some(did) = self.active_drag.take()
            && let Some(d) = scrolls.drag_mut(did)
        {
            swipe = d.evaluate_swipe_on_release();
            d.active = false;
            if d.is_drag_source {
                d.raw_delta = 0.0;
                d.presented = 0.0;
                d.offset_x = 0.0;
                d.offset_y = 0.0;
            }
        }
        self.pressed_node = None;
        self.press_origin = None;
        self.scroll_drag_started = false;

        PointerOutcome {
            hit,
            pressed_node: None,
            clicked_node: clicked,
            focused_node: self.focused_node,
            tapped_text_input: None,
            scroll_active: None,
            drag_active: None,
            swipe,
        }
    }

    /// Cancel any active pointer gesture without firing click or swipe.
    pub fn pointer_cancel(&mut self, scrolls: &mut ScrollTable) -> PointerOutcome {
        for &sid in &self.scroll_chain {
            if let Some(s) = scrolls.scroll_mut(sid) {
                s.active_drag = false;
                s.velocity_x = 0.0;
                s.velocity_y = 0.0;
            }
        }
        self.active_scroll = None;
        self.scroll_chain.clear();
        if let Some(did) = self.active_drag.take()
            && let Some(d) = scrolls.drag_mut(did)
        {
            d.active = false;
            d.raw_delta = 0.0;
            d.presented = 0.0;
            d.offset_x = 0.0;
            d.offset_y = 0.0;
        }
        self.pressed_node = None;
        self.press_origin = None;
        self.scroll_drag_started = false;
        PointerOutcome {
            focused_node: self.focused_node,
            ..PointerOutcome::default()
        }
    }
}

impl Default for InputTable {
    fn default() -> Self {
        Self::new()
    }
}

fn find_ancestor_with_flag(
    tree: &TreeTable,
    mut cursor: NodeIdx,
    flag: NodeFlags,
) -> Option<NodeIdx> {
    while cursor.is_some() {
        if tree.flags(cursor).contains(flag) {
            return Some(cursor);
        }
        cursor = tree.parent(cursor);
    }
    None
}

/// Locate the `TextInput` owned by `node` when `node` is a `TextInput`, its
/// `words_box` parent, its `content_box` scroll parent, or its outer `<input>`
/// box (`input_box -> content_box (HAS_SCROLL) -> words_box -> TextInput`).
pub(crate) fn find_input_box_text_input(tree: &TreeTable, node: NodeIdx) -> Option<NodeIdx> {
    let skip = NodeFlags(NodeFlags::ASLEEP.0 | NodeFlags::COLLAPSED.0 | NodeFlags::LEAVING.0);
    if tree.flags(node).intersects(skip) {
        return None;
    }
    if tree.kind(node) == NodeKind::TextInput {
        return Some(node);
    }
    for c in tree.children(node) {
        if !tree.flags(c).intersects(skip) && tree.kind(c) == NodeKind::TextInput {
            return Some(c);
        }
    }
    if tree.flags(node).contains(NodeFlags::HAS_SCROLL) {
        for c in tree.children(node) {
            if !tree.flags(c).intersects(skip) && tree.kind(c) == NodeKind::Box {
                for gc in tree.children(c) {
                    if !tree.flags(gc).intersects(skip) && tree.kind(gc) == NodeKind::TextInput {
                        return Some(gc);
                    }
                }
            }
        }
    }
    for c in tree.children(node) {
        if !tree.flags(c).intersects(skip)
            && tree.kind(c) == NodeKind::Box
            && tree.flags(c).contains(NodeFlags::HAS_SCROLL)
        {
            for gc in tree.children(c) {
                if !tree.flags(gc).intersects(skip) && tree.kind(gc) == NodeKind::Box {
                    for ggc in tree.children(gc) {
                        if !tree.flags(ggc).intersects(skip)
                            && tree.kind(ggc) == NodeKind::TextInput
                        {
                            return Some(ggc);
                        }
                    }
                }
            }
        }
    }
    None
}

fn hit_test_subtree(
    tree: &TreeTable,
    transforms: &TransformTable,
    layout: &LayoutTable,
    texts: &TextTable,
    node: NodeIdx,
    point: Vec2D,
) -> Option<NodeIdx> {
    let flags = tree.flags(node);
    if flags.intersects(NodeFlags(
        NodeFlags::ASLEEP.0 | NodeFlags::COLLAPSED.0 | NodeFlags::LEAVING.0,
    )) {
        return None;
    }

    let kind = tree.kind(node);
    // Clip test for clipping boxes before descending into children.
    if kind == NodeKind::Box {
        let box_id = BoxId(tree.payload(node));
        if flags.intersects(NodeFlags(NodeFlags::CLIPS.0 | NodeFlags::HAS_SCROLL.0))
            || layout.box_clips_overflow(box_id)
        {
            let local = world_to_local(transforms.world(node), point)?;
            let rect = layout.solved_rect(box_id);
            let bounds = Aabb::new(0.0, 0.0, rect.width, rect.height);
            let radii = layout.box_radii(box_id);
            if !overflow_clip_contains(local, bounds, radii, (true, true)) {
                return None;
            }
        }
    }

    // Visit children in reverse sibling (front-to-back paint) order.
    let mut child = tree.last_child(node);
    while child.is_some() {
        if let Some(hit) = hit_test_subtree(tree, transforms, layout, texts, child, point) {
            return Some(hit);
        }
        child = tree.prev_sibling(child);
    }

    // Self hit test for pressable text runs, boxes, and text inputs.
    if !tree.node_is_css_visible(node) {
        return None;
    }
    match kind {
        NodeKind::Text => {
            let text_id = TextId(tree.payload(node));
            let local = world_to_local(transforms.world(node), point)?;
            if let Some(run_node) = texts.hit_test_pressable_run(text_id, local) {
                return Some(run_node);
            }
        }
        NodeKind::Box => {
            let box_id = BoxId(tree.payload(node));
            let local = world_to_local(transforms.world(node), point)?;
            let rect = layout.solved_rect(box_id);
            let bounds = Aabb::new(0.0, 0.0, rect.width, rect.height);
            let radii = layout.box_radii(box_id);
            if overflow_clip_contains(local, bounds, radii, (true, true)) {
                return Some(node);
            }
        }
        NodeKind::TextInput => {
            let local = world_to_local(transforms.world(node), point)?;
            let rect = layout.leaf_solved_rect(node);
            let (w, h) = if rect.width > 0.0 || rect.height > 0.0 {
                (rect.width, rect.height)
            } else {
                let ni = node.as_usize();
                (
                    transforms.width.get(ni).copied().unwrap_or(0.0),
                    transforms.height.get(ni).copied().unwrap_or(0.0),
                )
            };
            if w > 0.0
                && h > 0.0
                && local.x >= 0.0
                && local.y >= 0.0
                && local.x <= w
                && local.y <= h
            {
                return Some(node);
            }
        }
        _ => {}
    }
    None
}

#[inline]
fn transform_local_bounds(world: Mat2D, width: f32, height: f32) -> Aabb {
    let corners = [
        world * Vec2D::new(0.0, 0.0),
        world * Vec2D::new(width, 0.0),
        world * Vec2D::new(0.0, height),
        world * Vec2D::new(width, height),
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for c in corners {
        min_x = min_x.min(c.x);
        min_y = min_y.min(c.y);
        max_x = max_x.max(c.x);
        max_y = max_y.max(c.y);
    }
    Aabb::new(min_x, min_y, max_x, max_y)
}

fn collect_hits_subtree(
    tree: &TreeTable,
    transforms: &TransformTable,
    layout: &LayoutTable,
    texts: &TextTable,
    node: NodeIdx,
    point: Vec2D,
    out: &mut Vec<(NodeIdx, Aabb)>,
) {
    let flags = tree.flags(node);
    if flags.intersects(NodeFlags(
        NodeFlags::ASLEEP.0 | NodeFlags::COLLAPSED.0 | NodeFlags::LEAVING.0,
    )) {
        return;
    }
    let ni = node.as_usize();
    if transforms.opacity.get(ni).copied().unwrap_or(1.0) <= 0.0 {
        return;
    }

    let kind = tree.kind(node);
    if kind == NodeKind::Box {
        let box_id = BoxId(tree.payload(node));
        if flags.intersects(NodeFlags(NodeFlags::CLIPS.0 | NodeFlags::HAS_SCROLL.0))
            || layout.box_clips_overflow(box_id)
        {
            let Some(local) = world_to_local(transforms.world(node), point) else {
                return;
            };
            let rect = layout.solved_rect(box_id);
            let bounds = Aabb::new(0.0, 0.0, rect.width, rect.height);
            let radii = layout.box_radii(box_id);
            if !overflow_clip_contains(local, bounds, radii, (true, true)) {
                return;
            }
        }
    }

    // Visit children in reverse sibling (front-to-back paint) order.
    let mut child = tree.last_child(node);
    while child.is_some() {
        collect_hits_subtree(tree, transforms, layout, texts, child, point, out);
        child = tree.prev_sibling(child);
    }

    if !tree.node_is_css_visible(node) {
        return;
    }
    match kind {
        NodeKind::Text => {
            let text_id = TextId(tree.payload(node));
            let world = transforms.world(node);
            if let Some(local) = world_to_local(world, point) {
                let rect = layout.leaf_solved_rect(node);
                let (w, h) = if rect.width > 0.0 || rect.height > 0.0 {
                    (rect.width, rect.height)
                } else if let Some(entry) = texts.text(text_id) {
                    (entry.width.max(0.0), entry.height.max(0.0))
                } else {
                    (0.0, 0.0)
                };
                if let Some(run_node) = texts.hit_test_pressable_run(text_id, local) {
                    out.push((run_node, transform_local_bounds(world, w, h)));
                }
                if w > 0.0
                    && h > 0.0
                    && local.x >= 0.0
                    && local.y >= 0.0
                    && local.x <= w
                    && local.y <= h
                {
                    out.push((node, transform_local_bounds(world, w, h)));
                }
            }
        }
        NodeKind::Box => {
            let box_id = BoxId(tree.payload(node));
            let world = transforms.world(node);
            if let Some(local) = world_to_local(world, point) {
                let rect = layout.solved_rect(box_id);
                if rect.width > 0.0 && rect.height > 0.0 {
                    let bounds = Aabb::new(0.0, 0.0, rect.width, rect.height);
                    let radii = layout.box_radii(box_id);
                    if overflow_clip_contains(local, bounds, radii, (true, true)) {
                        out.push((node, transform_local_bounds(world, rect.width, rect.height)));
                    }
                }
            }
        }
        NodeKind::Image | NodeKind::Video | NodeKind::TextInput | NodeKind::ScriptedLayout => {
            let world = transforms.world(node);
            if let Some(local) = world_to_local(world, point) {
                let rect = layout.leaf_solved_rect(node);
                let (w, h) = if rect.width > 0.0 || rect.height > 0.0 {
                    (rect.width, rect.height)
                } else {
                    (
                        transforms.width.get(ni).copied().unwrap_or(0.0),
                        transforms.height.get(ni).copied().unwrap_or(0.0),
                    )
                };
                if w > 0.0
                    && h > 0.0
                    && local.x >= 0.0
                    && local.y >= 0.0
                    && local.x <= w
                    && local.y <= h
                {
                    out.push((node, transform_local_bounds(world, w, h)));
                }
            }
        }
        _ => {}
    }
}

#[inline]
fn world_to_local(world: Mat2D, point: Vec2D) -> Option<Vec2D> {
    let mut inv = Mat2D::default();
    if !world.invert(&mut inv) {
        return None;
    }
    Some(inv * point)
}

fn collect_focusables(
    tree: &TreeTable,
    semantics: &SemanticsTable,
    node: NodeIdx,
    out: &mut Vec<NodeIdx>,
) {
    let flags = tree.flags(node);
    if flags.intersects(NodeFlags(
        NodeFlags::ASLEEP.0 | NodeFlags::COLLAPSED.0 | NodeFlags::LEAVING.0,
    )) {
        return;
    }
    if flags.contains(NodeFlags::HAS_FOCUS)
        && tree.node_is_css_visible(node)
        && !semantics.nearest_disabled(tree, node)
    {
        out.push(node);
    }
    let mut child = tree.first_child(node);
    while child.is_some() {
        collect_focusables(tree, semantics, child, out);
        child = tree.next_sibling(child);
    }
}

fn prev_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    if byte_idx == 0 {
        return 0;
    }
    byte_idx = byte_idx.min(s.len()).saturating_sub(1);
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

fn next_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    if byte_idx >= s.len() {
        return s.len();
    }
    byte_idx += 1;
    while byte_idx < s.len() && !s.is_char_boundary(byte_idx) {
        byte_idx += 1;
    }
    byte_idx
}
