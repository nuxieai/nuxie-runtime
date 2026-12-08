//! Our layer (UNIV-8209): one unified, linear-time move walk for
//! `Artboard::apply_moves`.
//!
//! Moves in one batch can interact in ways that depend on sequential order:
//! nested boxes moving together or reversing ancestry, cross-parent swaps whose
//! layout containers must detach old layout ownership before any container
//! re-attaches, or a move seated after a sibling whose trailing CSS record is
//! separated from it by a box moved later in the batch.
//!
//! This module executes every move batch through one path that matches
//! sequential one-move-at-a-time semantics in O(N + M log^2 K) time (where N is
//! artboard objects, M is moves, and K is compressed runs):
//! - Objects not named by any move collapse into contiguous runs under their
//!   owning compressed tree node (`cnode`), so untouched subtrees (such as the
//!   inner objects of a row) move as a single run.
//! - `EulerTree` maintains the live DFS preorder of compressed nodes under
//!   O(log K) subtree cuts and splices.
//! - `OrderTree` maintains `object_order` as runs augmented with `min_euler`,
//!   `max_euler`, and `has_placeless`, answering both `after`-run end and
//!   `following` clamp queries in O(log^2 K) without ever rebuilding the full
//!   tree or cloning `object_order` per move.
//! - Touched parents update their `children` in O(1) per move on index
//!   doubly-linked lists and rebuild `component_children` once per parent via
//!   `ContainerComponent::commit_reordered_children` (matching repeated style
//!   anchors by occurrence index).
//! - Touched layout containers detach all old `layout_children` first, then
//!   re-sync all containers, then mark topology dirty, preventing both
//!   cross-parent ownership clobbering and transient cycles on ancestry
//!   reversals.
use super::{
    Artboard, CommandValue, CoreHandle, LayoutComponent, PreorderState, PreorderTrack,
    RuntimeArtboardObjectContext, children_of, component_parent, write_field,
};
use crate::mechanical_port::source::generated::{
    component_base::ComponentBase, layout::layout_component_style_base::LayoutComponentStyleBase,
};
use std::collections::{HashMap, HashSet};

/// Splay tree over `0..n` nodes representing the live DFS Euler tour of
/// compressed tree nodes (`enter = 2 * cid`, `exit = 2 * cid + 1`).
struct EulerTree {
    root: Option<usize>,
    left: Vec<Option<usize>>,
    right: Vec<Option<usize>>,
    parent: Vec<Option<usize>>,
    size: Vec<usize>,
}

impl EulerTree {
    fn build(order: &[usize], node_count: usize) -> Self {
        let mut tree = Self {
            root: None,
            left: vec![None; node_count],
            right: vec![None; node_count],
            parent: vec![None; node_count],
            size: vec![1; node_count],
        };
        tree.root = tree.build_slice(order, None);
        tree
    }

    fn build_slice(&mut self, slice: &[usize], parent: Option<usize>) -> Option<usize> {
        if slice.is_empty() {
            return None;
        }
        let mid = slice.len() / 2;
        let node = slice[mid];
        self.parent[node] = parent;
        let l = self.build_slice(&slice[..mid], Some(node));
        let r = self.build_slice(&slice[mid + 1..], Some(node));
        self.left[node] = l;
        self.right[node] = r;
        self.pull(node);
        Some(node)
    }

    fn size_of(&self, node: Option<usize>) -> usize {
        node.map_or(0, |n| self.size[n])
    }

    fn pull(&mut self, node: usize) {
        self.size[node] = 1 + self.size_of(self.left[node]) + self.size_of(self.right[node]);
    }

    fn rotate(&mut self, x: usize) {
        let p = self.parent[x].expect("rotate requires parent");
        let g = self.parent[p];
        if self.left[p] == Some(x) {
            let b = self.right[x];
            self.left[p] = b;
            if let Some(b) = b {
                self.parent[b] = Some(p);
            }
            self.right[x] = Some(p);
        } else {
            let b = self.left[x];
            self.right[p] = b;
            if let Some(b) = b {
                self.parent[b] = Some(p);
            }
            self.left[x] = Some(p);
        }
        self.parent[p] = Some(x);
        self.parent[x] = g;
        if let Some(g) = g {
            if self.left[g] == Some(p) {
                self.left[g] = Some(x);
            } else {
                self.right[g] = Some(x);
            }
        }
        self.pull(p);
        self.pull(x);
    }

    fn splay(&mut self, x: usize, goal: Option<usize>) {
        while self.parent[x] != goal {
            let p = self.parent[x].expect("not at goal");
            let g = self.parent[p];
            if g != goal {
                let g = g.expect("grandparent");
                let zig_zig = (self.left[g] == Some(p)) == (self.left[p] == Some(x));
                if zig_zig {
                    self.rotate(p);
                } else {
                    self.rotate(x);
                }
            }
            self.rotate(x);
        }
        if goal.is_none() {
            self.root = Some(x);
        }
    }

    fn rightmost(&mut self, mut x: usize) -> usize {
        while let Some(r) = self.right[x] {
            x = r;
        }
        x
    }

    fn rank(&mut self, x: usize) -> usize {
        self.splay(x, None);
        self.size_of(self.left[x])
    }

    /// Cut the contiguous interval `[lo..=hi]` from the tree and return the
    /// root of the detached subtree.
    fn cut_range(&mut self, lo: usize, hi: usize) -> usize {
        self.splay(lo, None);
        let left_part = self.left[lo].take();
        if let Some(l) = left_part {
            self.parent[l] = None;
        }
        self.pull(lo);

        self.splay(hi, None);
        let right_part = self.right[hi].take();
        if let Some(r) = right_part {
            self.parent[r] = None;
        }
        self.pull(hi);

        self.root = match (left_part, right_part) {
            (None, r) => r,
            (Some(l), None) => Some(l),
            (Some(l), Some(r)) => {
                let max_l = self.rightmost(l);
                self.splay(max_l, None);
                self.right[max_l] = Some(r);
                self.parent[r] = Some(max_l);
                self.pull(max_l);
                Some(max_l)
            }
        };
        hi
    }

    /// Splice a detached subtree `sub` immediately after `anchor`.
    fn splice_after(&mut self, anchor: usize, sub: usize) {
        self.splay(anchor, None);
        let right_part = self.right[anchor].take();
        if let Some(r) = right_part {
            self.parent[r] = None;
        }
        self.right[anchor] = Some(sub);
        self.parent[sub] = Some(anchor);
        self.pull(anchor);

        if let Some(r) = right_part {
            let max_sub = self.rightmost(sub);
            self.splay(max_sub, None);
            self.right[max_sub] = Some(r);
            self.parent[r] = Some(max_sub);
            self.pull(max_sub);
        }
    }
}

/// Splay tree over `0..r` compressed `object_order` runs, augmented with
/// `min_euler`, `max_euler`, and `has_placeless` relative to `EulerTree`.
///
/// Invariant: while `block_i` (all runs within the moving box) is removed from
/// `OrderTree`, cutting and splicing `element_i` in `EulerTree` preserves the
/// relative `EulerTree` order of every remaining run, so `min_euler` and
/// `max_euler` on every remaining subtree stay exact with zero invalidation.
struct OrderTree {
    root: Option<usize>,
    left: Vec<Option<usize>>,
    right: Vec<Option<usize>>,
    parent: Vec<Option<usize>>,
    size: Vec<usize>,
    euler_enter: Vec<Option<usize>>,
    min_euler: Vec<Option<usize>>,
    max_euler: Vec<Option<usize>>,
    has_placeless: Vec<bool>,
}

impl OrderTree {
    fn build(euler_enter: Vec<Option<usize>>, initial_euler_rank: &[usize]) -> Self {
        let n = euler_enter.len();
        let mut tree = Self {
            root: None,
            left: vec![None; n],
            right: vec![None; n],
            parent: vec![None; n],
            size: vec![1; n],
            min_euler: euler_enter.clone(),
            max_euler: euler_enter.clone(),
            has_placeless: euler_enter.iter().map(Option::is_none).collect(),
            euler_enter,
        };
        tree.root = tree.build_range(0, n, None, initial_euler_rank);
        tree
    }

    fn build_range(
        &mut self,
        lo: usize,
        hi: usize,
        parent: Option<usize>,
        initial_euler_rank: &[usize],
    ) -> Option<usize> {
        if lo >= hi {
            return None;
        }
        let mid = lo + (hi - lo) / 2;
        self.parent[mid] = parent;
        let l = self.build_range(lo, mid, Some(mid), initial_euler_rank);
        let r = self.build_range(mid + 1, hi, Some(mid), initial_euler_rank);
        self.left[mid] = l;
        self.right[mid] = r;
        self.pull_with_ranks(mid, initial_euler_rank);
        Some(mid)
    }

    fn pull_with_ranks(&mut self, node: usize, ranks: &[usize]) {
        let l = self.left[node];
        let r = self.right[node];
        self.size[node] = 1 + l.map_or(0, |x| self.size[x]) + r.map_or(0, |x| self.size[x]);
        self.has_placeless[node] = self.euler_enter[node].is_none()
            || l.is_some_and(|x| self.has_placeless[x])
            || r.is_some_and(|x| self.has_placeless[x]);
        let mut min_e = self.euler_enter[node];
        let mut max_e = self.euler_enter[node];
        for child in [l, r].into_iter().flatten() {
            if let Some(c_min) = self.min_euler[child] {
                min_e = Some(match min_e {
                    Some(cur) if ranks[cur] <= ranks[c_min] => cur,
                    _ => c_min,
                });
            }
            if let Some(c_max) = self.max_euler[child] {
                max_e = Some(match max_e {
                    Some(cur) if ranks[cur] >= ranks[c_max] => cur,
                    _ => c_max,
                });
            }
        }
        self.min_euler[node] = min_e;
        self.max_euler[node] = max_e;
    }

    fn pull(&mut self, node: usize, euler: &mut EulerTree) {
        let l = self.left[node];
        let r = self.right[node];
        self.size[node] = 1 + l.map_or(0, |x| self.size[x]) + r.map_or(0, |x| self.size[x]);
        self.has_placeless[node] = self.euler_enter[node].is_none()
            || l.is_some_and(|x| self.has_placeless[x])
            || r.is_some_and(|x| self.has_placeless[x]);
        let mut min_e = self.euler_enter[node];
        let mut max_e = self.euler_enter[node];
        for child in [l, r].into_iter().flatten() {
            if let Some(c_min) = self.min_euler[child] {
                min_e = Some(match min_e {
                    Some(cur) if cur == c_min || euler.rank(cur) <= euler.rank(c_min) => cur,
                    _ => c_min,
                });
            }
            if let Some(c_max) = self.max_euler[child] {
                max_e = Some(match max_e {
                    Some(cur) if cur == c_max || euler.rank(cur) >= euler.rank(c_max) => cur,
                    _ => c_max,
                });
            }
        }
        self.min_euler[node] = min_e;
        self.max_euler[node] = max_e;
    }

    fn rotate(&mut self, x: usize, euler: &mut EulerTree) {
        let p = self.parent[x].expect("rotate requires parent");
        let g = self.parent[p];
        if self.left[p] == Some(x) {
            let b = self.right[x];
            self.left[p] = b;
            if let Some(b) = b {
                self.parent[b] = Some(p);
            }
            self.right[x] = Some(p);
        } else {
            let b = self.left[x];
            self.right[p] = b;
            if let Some(b) = b {
                self.parent[b] = Some(p);
            }
            self.left[x] = Some(p);
        }
        self.parent[p] = Some(x);
        self.parent[x] = g;
        if let Some(g) = g {
            if self.left[g] == Some(p) {
                self.left[g] = Some(x);
            } else {
                self.right[g] = Some(x);
            }
        }
        self.pull(p, euler);
        self.pull(x, euler);
    }

    fn splay(&mut self, x: usize, goal: Option<usize>, euler: &mut EulerTree) {
        while self.parent[x] != goal {
            let p = self.parent[x].expect("not at goal");
            let g = self.parent[p];
            if g != goal {
                let g = g.expect("grandparent");
                let zig_zig = (self.left[g] == Some(p)) == (self.left[p] == Some(x));
                if zig_zig {
                    self.rotate(p, euler);
                } else {
                    self.rotate(x, euler);
                }
            }
            self.rotate(x, euler);
        }
        if goal.is_none() {
            self.root = Some(x);
        }
    }

    fn leftmost(&self, mut x: usize) -> usize {
        while let Some(l) = self.left[x] {
            x = l;
        }
        x
    }

    fn rightmost(&self, mut x: usize) -> usize {
        while let Some(r) = self.right[x] {
            x = r;
        }
        x
    }

    fn rank(&mut self, x: usize, euler: &mut EulerTree) -> usize {
        self.splay(x, None, euler);
        self.left[x].map_or(0, |l| self.size[l])
    }

    fn next(&mut self, x: usize, euler: &mut EulerTree) -> Option<usize> {
        self.splay(x, None, euler);
        let r = self.right[x]?;
        let succ = self.leftmost(r);
        self.splay(succ, None, euler);
        Some(succ)
    }

    fn remove(&mut self, x: usize, euler: &mut EulerTree) {
        self.splay(x, None, euler);
        let l = self.left[x].take();
        let r = self.right[x].take();
        if let Some(l) = l {
            self.parent[l] = None;
        }
        if let Some(r) = r {
            self.parent[r] = None;
        }
        self.parent[x] = None;
        self.size[x] = 1;
        self.min_euler[x] = self.euler_enter[x];
        self.max_euler[x] = self.euler_enter[x];
        self.has_placeless[x] = self.euler_enter[x].is_none();

        self.root = match (l, r) {
            (None, r) => r,
            (Some(l), None) => Some(l),
            (Some(l), Some(r)) => {
                let max_l = self.rightmost(l);
                self.splay(max_l, None, euler);
                self.right[max_l] = Some(r);
                self.parent[r] = Some(max_l);
                self.pull(max_l, euler);
                Some(max_l)
            }
        };
    }

    fn insert_before(&mut self, target: Option<usize>, x: usize, euler: &mut EulerTree) {
        self.left[x] = None;
        self.right[x] = None;
        self.parent[x] = None;
        match target {
            Some(t) => {
                self.splay(t, None, euler);
                let l = self.left[t].take();
                self.left[x] = l;
                if let Some(l) = l {
                    self.parent[l] = Some(x);
                }
                self.right[x] = Some(t);
                self.parent[t] = Some(x);
                self.pull(t, euler);
                self.pull(x, euler);
                self.root = Some(x);
            }
            None => match self.root {
                None => {
                    self.pull(x, euler);
                    self.root = Some(x);
                }
                Some(root) => {
                    let max_r = self.rightmost(root);
                    self.splay(max_r, None, euler);
                    self.right[max_r] = Some(x);
                    self.parent[x] = Some(max_r);
                    self.pull(x, euler);
                    self.pull(max_r, euler);
                }
            },
        }
    }

    /// Leftmost run strictly after `start_run` whose `euler_enter` is outside
    /// `[lo, hi]` (or `None` for placeless runs).
    fn first_outside_subtree(
        &mut self,
        start_run: usize,
        lo: usize,
        hi: usize,
        euler: &mut EulerTree,
    ) -> Option<usize> {
        self.splay(start_run, None, euler);
        let sub = self.right[start_run]?;
        let matches_sub = |tree: &Self, node: usize, euler: &mut EulerTree| -> bool {
            tree.has_placeless[node]
                || tree.min_euler[node].is_some_and(|e| euler.rank(e) < lo)
                || tree.max_euler[node].is_some_and(|e| euler.rank(e) > hi)
        };
        if !matches_sub(self, sub, euler) {
            return None;
        }
        let mut cur = sub;
        loop {
            if let Some(l) = self.left[cur]
                && matches_sub(self, l, euler)
            {
                cur = l;
                continue;
            }
            let cur_outside = match self.euler_enter[cur] {
                None => true,
                Some(e) => {
                    let r = euler.rank(e);
                    r < lo || r > hi
                }
            };
            if cur_outside {
                self.splay(cur, None, euler);
                return Some(cur);
            }
            cur = self.right[cur].expect("augmentation guaranteed match");
        }
    }

    /// Leftmost run strictly after `after_run` and strictly before `before_run`
    /// (or to the end when `before_run` is `None`) whose `euler_enter` has rank
    /// strictly greater than `threshold`.
    fn first_gt_in_open_range(
        &mut self,
        after_run: usize,
        before_run: Option<usize>,
        threshold: usize,
        euler: &mut EulerTree,
    ) -> Option<usize> {
        let sub = match before_run {
            None => {
                self.splay(after_run, None, euler);
                self.right[after_run]?
            }
            Some(b) => {
                if b == after_run {
                    return None;
                }
                let r_after = self.rank(after_run, euler);
                let r_before = self.rank(b, euler);
                if r_before <= r_after + 1 {
                    return None;
                }
                self.splay(after_run, None, euler);
                self.splay(b, Some(after_run), euler);
                self.left[b]?
            }
        };
        if !self.max_euler[sub].is_some_and(|e| euler.rank(e) > threshold) {
            return None;
        }
        let mut cur = sub;
        loop {
            if let Some(l) = self.left[cur]
                && self.max_euler[l].is_some_and(|e| euler.rank(e) > threshold)
            {
                cur = l;
                continue;
            }
            if self.euler_enter[cur].is_some_and(|e| euler.rank(e) > threshold) {
                self.splay(cur, None, euler);
                return Some(cur);
            }
            cur = self.right[cur].expect("max_euler guaranteed match");
        }
    }

    fn collect_in_order(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.euler_enter.len());
        let mut stack = Vec::new();
        let mut cur = self.root;
        while cur.is_some() || !stack.is_empty() {
            while let Some(node) = cur {
                stack.push(node);
                cur = self.left[node];
            }
            if let Some(node) = stack.pop() {
                out.push(node);
                cur = self.right[node];
            }
        }
        out
    }
}

/// Live doubly-linked child list for one touched parent during `apply_moves`.
struct ParentChildList {
    parent: CoreHandle,
    handles: Vec<CoreHandle>,
    cnodes: Vec<Option<usize>>,
    is_dup: Vec<bool>,
    prev: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    head: Option<usize>,
    tail: Option<usize>,
    /// Last occurrence of each child handle currently in this parent's list
    /// (matching `rposition` in `sibling_seat_index`).
    last_node_of: HashMap<CoreHandle, usize>,
    placed_in: HashSet<CoreHandle>,
    moved_out: HashSet<CoreHandle>,
    /// When tracking preorder style displacement: the leading
    /// `LayoutComponentStyle` node (`Some(0)`) and the adjacent non-style nodes
    /// it sits between in `object_order`.
    style_node: Option<usize>,
    style_prev: Option<usize>,
    style_next: Option<usize>,
}

impl ParentChildList {
    fn new(
        parent: CoreHandle,
        initial: Vec<CoreHandle>,
        cnode_of_marked: &HashMap<CoreHandle, usize>,
        cnode_of_unmarked_child: &HashMap<CoreHandle, usize>,
    ) -> Self {
        let len = initial.len();
        let mut prev = vec![None; len];
        let mut next = vec![None; len];
        let mut cnodes = Vec::with_capacity(len);
        let mut is_dup = Vec::with_capacity(len);
        let mut seen: HashSet<CoreHandle> = HashSet::with_capacity(len);
        let mut last_node_of: HashMap<CoreHandle, usize> = HashMap::with_capacity(len);
        for (i, handle) in initial.iter().enumerate() {
            if i > 0 {
                prev[i] = Some(i - 1);
            }
            if i + 1 < len {
                next[i] = Some(i + 1);
            }
            let dup = !seen.insert(handle.clone());
            is_dup.push(dup);
            let cid = if dup {
                None
            } else {
                cnode_of_marked
                    .get(handle)
                    .or_else(|| cnode_of_unmarked_child.get(handle))
                    .copied()
            };
            cnodes.push(cid);
            last_node_of.insert(handle.clone(), i);
        }
        Self {
            parent,
            handles: initial,
            cnodes,
            is_dup,
            prev,
            next,
            head: (len > 0).then_some(0),
            tail: len.checked_sub(1),
            last_node_of,
            placed_in: HashSet::new(),
            moved_out: HashSet::new(),
            style_node: None,
            style_prev: None,
            style_next: None,
        }
    }

    fn init_style_gap(&mut self, style_order_k: usize) -> bool {
        if !self
            .handles
            .first()
            .is_some_and(|first| first.is_type_of(LayoutComponentStyleBase::TYPE_KEY))
        {
            return style_order_k == 0;
        }
        self.style_node = Some(0);
        let mut non_style_count = 0usize;
        let mut prev_ns: Option<usize> = None;
        let mut next_ns: Option<usize> = None;
        let mut cur = self.next[0];
        while let Some(node) = cur {
            if !self.is_dup[node] {
                if non_style_count < style_order_k {
                    prev_ns = Some(node);
                } else if next_ns.is_none() {
                    next_ns = Some(node);
                }
                non_style_count += 1;
            }
            cur = self.next[node];
        }
        if style_order_k > non_style_count {
            return false;
        }
        self.style_prev = prev_ns;
        self.style_next = next_ns;
        true
    }

    fn prev_non_style(&self, mut node: Option<usize>) -> Option<usize> {
        while let Some(idx) = node {
            if Some(idx) != self.style_node && !self.is_dup[idx] {
                return Some(idx);
            }
            node = self.prev[idx];
        }
        None
    }

    fn next_non_style(&self, mut node: Option<usize>) -> Option<usize> {
        while let Some(idx) = node {
            if Some(idx) != self.style_node && !self.is_dup[idx] {
                return Some(idx);
            }
            node = self.next[idx];
        }
        None
    }

    fn unlink_with_style(&mut self, node: usize) {
        if self.style_node.is_some() {
            let p_non_style = self.prev_non_style(self.prev[node]);
            let n_non_style = self.next_non_style(self.next[node]);
            if self.style_prev == Some(node) {
                self.style_prev = p_non_style;
            } else if self.style_next == Some(node) {
                self.style_next = n_non_style;
            }
        }
        self.unlink(node);
    }

    fn insert_with_style(&mut self, handle: CoreHandle, after: Option<&CoreHandle>) -> usize {
        let old_first_non_style = match self.style_node {
            Some(style) => self.next_non_style(self.next[style]),
            None => self.head,
        };
        let (new_node, _) = self.insert(handle, None, after);
        if let Some(style) = self.style_node {
            match after {
                None => {
                    if self.style_prev.is_none() {
                        self.style_prev = Some(new_node);
                        self.style_next = old_first_non_style;
                    }
                }
                Some(after_handle) if after_handle == &self.handles[style] => {
                    if self.style_prev.is_none() {
                        self.style_next = Some(new_node);
                    }
                }
                Some(_) => {
                    let anchor_node = self.prev_non_style(self.prev[new_node]);
                    if self.style_prev == anchor_node {
                        self.style_prev = Some(new_node);
                    }
                }
            }
        }
        new_node
    }

    fn final_style_order_k(&self) -> usize {
        let Some(style) = self.style_node else {
            return 0;
        };
        if self.style_prev.is_none() {
            return 0;
        }
        let mut k = 0usize;
        let mut cur = self.next[style];
        while let Some(node) = cur {
            if self.style_next == Some(node) {
                break;
            }
            if !self.is_dup[node] {
                k += 1;
            }
            cur = self.next[node];
        }
        k
    }

    fn unlink(&mut self, node: usize) {
        let p = self.prev[node].take();
        let n = self.next[node].take();
        if let Some(p) = p {
            self.next[p] = n;
        } else {
            self.head = n;
        }
        if let Some(n) = n {
            self.prev[n] = p;
        } else {
            self.tail = p;
        }
        let handle = &self.handles[node];
        if self.last_node_of.get(handle) == Some(&node) {
            self.last_node_of.remove(handle);
        }
        self.moved_out.insert(handle.clone());
    }

    /// Insert `handle` (with `cid`) after `after` (or after a leading
    /// `LayoutComponentStyle` when `after` is `None`). Returns `(new_node_idx,
    /// nearest_preceding_non_dup_cnode)`.
    fn insert(
        &mut self,
        handle: CoreHandle,
        cid: Option<usize>,
        after: Option<&CoreHandle>,
    ) -> (usize, Option<usize>) {
        let node = self.handles.len();
        self.handles.push(handle.clone());
        self.cnodes.push(cid);
        self.is_dup.push(false);
        self.prev.push(None);
        self.next.push(None);

        let anchor = match after {
            Some(after) => self.last_node_of.get(after).copied().or(self.tail),
            None => self.head.filter(|&first| {
                self.handles[first].is_type_of(LayoutComponentStyleBase::TYPE_KEY)
            }),
        };
        if let Some(anchor) = anchor {
            let right = self.next[anchor];
            self.prev[node] = Some(anchor);
            self.next[node] = right;
            self.next[anchor] = Some(node);
            if let Some(right) = right {
                self.prev[right] = Some(node);
            } else {
                self.tail = Some(node);
            }
        } else if let Some(first) = self.head {
            self.next[node] = Some(first);
            self.prev[first] = Some(node);
            self.head = Some(node);
        } else {
            self.head = Some(node);
            self.tail = Some(node);
        }
        self.last_node_of.insert(handle.clone(), node);
        self.placed_in.insert(handle);

        let mut cur = self.prev[node];
        let mut prev_cid = None;
        while let Some(idx) = cur {
            if !self.is_dup[idx] {
                prev_cid = self.cnodes[idx];
                break;
            }
            cur = self.prev[idx];
        }
        (node, prev_cid)
    }

    fn collect_handles(&self) -> Vec<CoreHandle> {
        let mut out = Vec::new();
        let mut cur = self.head;
        while let Some(idx) = cur {
            out.push(self.handles[idx].clone());
            cur = self.next[idx];
        }
        out
    }
}

/// Dynamic child lists on compressed tree nodes so collecting every run under a
/// moved box walks only the compressed subtree.
struct CompressedTree {
    parent: Vec<Option<usize>>,
    first_child: Vec<Option<usize>>,
    prev_sib: Vec<Option<usize>>,
    next_sib: Vec<Option<usize>>,
    runs: Vec<Vec<usize>>,
}

impl CompressedTree {
    fn new() -> Self {
        Self {
            parent: Vec::new(),
            first_child: Vec::new(),
            prev_sib: Vec::new(),
            next_sib: Vec::new(),
            runs: Vec::new(),
        }
    }

    fn alloc(&mut self, parent: Option<usize>) -> usize {
        let id = self.parent.len();
        self.parent.push(None);
        self.first_child.push(None);
        self.prev_sib.push(None);
        self.next_sib.push(None);
        self.runs.push(Vec::new());
        if let Some(p) = parent {
            self.link_under(id, p);
        }
        id
    }

    fn link_under(&mut self, node: usize, parent: usize) {
        self.parent[node] = Some(parent);
        let old_first = self.first_child[parent];
        self.prev_sib[node] = None;
        self.next_sib[node] = old_first;
        if let Some(old_first) = old_first {
            self.prev_sib[old_first] = Some(node);
        }
        self.first_child[parent] = Some(node);
    }

    fn reparent(&mut self, node: usize, new_parent: usize) {
        if let Some(old_parent) = self.parent[node] {
            let p = self.prev_sib[node].take();
            let n = self.next_sib[node].take();
            if let Some(p) = p {
                self.next_sib[p] = n;
            } else {
                self.first_child[old_parent] = n;
            }
            if let Some(n) = n {
                self.prev_sib[n] = p;
            }
        }
        self.link_under(node, new_parent);
    }

    fn collect_runs_within(&self, root_cid: usize, out: &mut Vec<usize>) {
        let mut stack = vec![root_cid];
        while let Some(cid) = stack.pop() {
            out.extend(self.runs[cid].iter().copied());
            let mut child = self.first_child[cid];
            while let Some(c) = child {
                stack.push(c);
                child = self.next_sib[c];
            }
        }
    }
}

/// Fast path for non-nested moves when `object_order` is in tracked
/// subtree-contiguous preorder (`PreorderTrack::Strict`). Returns `None` to
/// fall back to the Euler/OrderTree walk without mutating the artboard.
fn try_apply_moves_preorder(
    root: &CoreHandle,
    moves: &[(CoreHandle, CoreHandle, usize, Option<CoreHandle>)],
) -> Option<Vec<CoreHandle>> {
    Artboard::ensure_preorder_tracked(root);
    let mut state: PreorderState = root
        .with_downcast_mut::<Artboard, _>(|artboard| {
            let tree = artboard.command_tree.as_deref_mut()?;
            match std::mem::replace(&mut tree.preorder, PreorderTrack::Unchecked) {
                PreorderTrack::Strict(state) => Some(state),
                other => {
                    tree.preorder = other;
                    None
                }
            }
        })
        .flatten()?;

    let mut moved_set: HashSet<CoreHandle> = HashSet::with_capacity(moves.len());
    for (element, new_parent, _, after) in moves {
        if element.is_type_of(LayoutComponentStyleBase::TYPE_KEY)
            || !moved_set.insert(element.clone())
            || !state.subtree_sizes.contains_key(element)
            || !state.subtree_sizes.contains_key(new_parent)
        {
            return None;
        }
        if let Some(after) = after
            && !state.subtree_sizes.contains_key(after)
        {
            return None;
        }
    }

    let mut touched_parents: Vec<CoreHandle> = Vec::new();
    let mut touched_parent_index: HashMap<CoreHandle, usize> = HashMap::new();
    let mut register_parent = |parent: &CoreHandle| {
        if !touched_parent_index.contains_key(parent) {
            let idx = touched_parents.len();
            touched_parent_index.insert(parent.clone(), idx);
            touched_parents.push(parent.clone());
        }
    };
    let mut old_parents: Vec<CoreHandle> = Vec::with_capacity(moves.len());
    for (element, new_parent, _, _) in moves {
        let old_p = component_parent(element)?;
        // Reject nested moves (an ancestor of `element` is also moved).
        let mut cur = Some(old_p.clone());
        while let Some(anc) = cur {
            if moved_set.contains(&anc) {
                return None;
            }
            cur = component_parent(&anc);
        }
        // Reject moves whose destination is inside a moved subtree.
        let mut cur = Some(new_parent.clone());
        while let Some(anc) = cur {
            if moved_set.contains(&anc) {
                return None;
            }
            cur = component_parent(&anc);
        }
        register_parent(&old_p);
        register_parent(new_parent);
        old_parents.push(old_p);
    }

    // Compute pre-move `(old_start, old_len)` grouped by `old_parent`.
    let mut by_old_parent: Vec<Vec<usize>> = vec![Vec::new(); touched_parents.len()];
    for (idx, old_p) in old_parents.iter().enumerate() {
        by_old_parent[touched_parent_index[old_p]].push(idx);
    }
    let mut old_starts: Vec<usize> = vec![0; moves.len()];
    let mut old_lens: Vec<usize> = vec![0; moves.len()];
    for (p_idx, group) in by_old_parent.iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        if group.len() <= 4 {
            for &idx in group {
                let element = &moves[idx].0;
                old_starts[idx] = state.preorder_pos(root, element)?;
                old_lens[idx] = *state.subtree_sizes.get(element)?;
            }
        } else {
            let pos_map = state.child_preorder_positions(root, &touched_parents[p_idx])?;
            for &idx in group {
                let element = &moves[idx].0;
                old_starts[idx] = *pos_map.get(element)?;
                old_lens[idx] = *state.subtree_sizes.get(element)?;
            }
        }
    }

    // Build touched parents' doubly-linked child lists and replay moves in
    // exact batch order before mutating any tree object.
    let empty_map: HashMap<CoreHandle, usize> = HashMap::new();
    let mut parent_lists: Vec<ParentChildList> = Vec::with_capacity(touched_parents.len());
    for parent in &touched_parents {
        let mut list =
            ParentChildList::new(parent.clone(), children_of(parent), &empty_map, &empty_map);
        // Every `LayoutComponent` lists its leading `LayoutComponentStyle`
        // twice (once from `on_added_dirty`, once from the style's `parentId`).
        // Allow only that duplicate; reject any other duplicated child.
        let leading_style = list
            .handles
            .first()
            .filter(|first| first.is_type_of(LayoutComponentStyleBase::TYPE_KEY))
            .cloned();
        let has_other_dup = list
            .is_dup
            .iter()
            .enumerate()
            .any(|(idx, &dup)| dup && leading_style.as_ref() != Some(&list.handles[idx]));
        if has_other_dup {
            return None;
        }
        let style_k = state.style_order_pos.get(parent).copied().unwrap_or(0);
        if !list.init_style_gap(style_k) {
            return None;
        }
        parent_lists.push(list);
    }
    let mut element_loc: HashMap<CoreHandle, (usize, usize)> = HashMap::with_capacity(moves.len());
    for ((element, _, _, _), old_p) in moves.iter().zip(&old_parents) {
        let p_idx = touched_parent_index[old_p];
        let &node_idx = parent_lists[p_idx].last_node_of.get(element)?;
        element_loc.insert(element.clone(), (p_idx, node_idx));
    }
    for (element, new_parent, _, after) in moves {
        let (old_p_idx, old_node_idx) = element_loc.remove(element)?;
        parent_lists[old_p_idx].unlink_with_style(old_node_idx);
        let new_p_idx = touched_parent_index[new_parent];
        if let Some(after_handle) = after {
            let Some(&after_node) = parent_lists[new_p_idx].last_node_of.get(after_handle) else {
                return None;
            };
            // If `after` explicitly names a duplicated leading style,
            // `last_node_of` points to its duplicate second entry rather than
            // index 0; fall back to the general walk.
            if parent_lists[new_p_idx].is_dup[after_node] {
                return None;
            }
        }
        let new_node_idx =
            parent_lists[new_p_idx].insert_with_style(element.clone(), after.as_ref());
        element_loc.insert(element.clone(), (new_p_idx, new_node_idx));
    }

    // All preconditions passed: commit `style_order_pos`, tree links,
    // `subtree_sizes`, and `object_order`.
    for list in &parent_lists {
        let new_k = list.final_style_order_k();
        if new_k == 0 {
            state.style_order_pos.remove(&list.parent);
        } else {
            state.style_order_pos.insert(list.parent.clone(), new_k);
        }
    }

    // Restyle scroll viewports on leaving boxes before changing parents.
    let mut restyle_lists: Vec<Vec<CoreHandle>> = Vec::with_capacity(moves.len());
    for (element, _, _, _) in moves {
        let below = children_of(element);
        for child in &below {
            child.with_downcast::<
                crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                _,
            >(|scroll| scroll.mark_viewport_layout_style_dirty());
        }
        restyle_lists.push(below);
    }

    let arena = root
        .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
        .expect("a live artboard");
    let mut context = RuntimeArtboardObjectContext {
        arena,
        root: root.clone(),
        instance: None,
    };
    for ((element, new_parent, slot, _), old_p) in moves.iter().zip(&old_parents) {
        if old_p != new_parent {
            element.with_mut(|object| {
                let written = write_field(
                    object,
                    ComponentBase::PARENT_ID_PROPERTY_KEY,
                    &CommandValue::Unsigned(*slot as u32),
                    0,
                );
                debug_assert!(written, "every component reads parentId");
                if let Some(component) = object.as_component_mut() {
                    component.resolve_parent(&mut context);
                }
            });
        }
    }

    for list in &parent_lists {
        let new_children = list.collect_handles();
        list.parent.with_mut(|object| {
            if let Some(container) = object.as_container_component_mut() {
                container.commit_reordered_children(new_children, &list.placed_in, &list.moved_out);
            }
        });
    }

    for (idx, (_, new_parent, _, _)) in moves.iter().enumerate() {
        let old_p = &old_parents[idx];
        if old_p != new_parent {
            let len = old_lens[idx] as isize;
            state.adjust_ancestors(root, old_p, -len);
            state.adjust_ancestors(root, new_parent, len);
        }
    }

    let mut by_new_parent: Vec<Vec<usize>> = vec![Vec::new(); touched_parents.len()];
    for (idx, (_, new_parent, _, _)) in moves.iter().enumerate() {
        by_new_parent[touched_parent_index[new_parent]].push(idx);
    }
    let mut final_pos: Vec<usize> = vec![0; moves.len()];
    for (p_idx, group) in by_new_parent.iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        if group.len() <= 4 {
            for &idx in group {
                final_pos[idx] = state
                    .preorder_pos(root, &moves[idx].0)
                    .expect("tracked moved element");
            }
        } else {
            let pos_map = state
                .child_preorder_positions(root, &touched_parents[p_idx])
                .expect("tracked new parent");
            for &idx in group {
                final_pos[idx] = *pos_map.get(&moves[idx].0).expect("tracked moved element");
            }
        }
    }

    let any_moved = (0..moves.len()).any(|i| old_starts[i] != final_pos[i]);
    root.with_downcast_mut::<Artboard, _>(|artboard| {
        if artboard.object_order.is_none() {
            artboard.seed_object_order();
        }
        if any_moved && let Some(order) = artboard.object_order.as_mut() {
            if moves.len() == 2
                && old_lens[0] == old_lens[1]
                && final_pos[0] == old_starts[1]
                && final_pos[1] == old_starts[0]
            {
                let (lo, hi) = if old_starts[0] < old_starts[1] {
                    (old_starts[0], old_starts[1])
                } else {
                    (old_starts[1], old_starts[0])
                };
                let len = old_lens[0];
                let (left, right) = order.split_at_mut(hi);
                left[lo..lo + len].swap_with_slice(&mut right[..len]);
            } else if moves.len() <= 8 {
                let mut by_old: Vec<(usize, usize, usize)> = (0..moves.len())
                    .map(|i| (old_starts[i], old_lens[i], i))
                    .collect();
                by_old.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                let mut blocks: Vec<Vec<CoreHandle>> = vec![Vec::new(); moves.len()];
                for (start, len, idx) in by_old {
                    blocks[idx] = order.drain(start..start + len).collect();
                }
                let mut by_final: Vec<(usize, usize)> =
                    (0..moves.len()).map(|i| (final_pos[i], i)).collect();
                by_final.sort_unstable();
                for (pos, idx) in by_final {
                    order.splice(pos..pos, std::mem::take(&mut blocks[idx]));
                }
            } else {
                let total_len = order.len();
                let mut old_ranges: Vec<(usize, usize)> = (0..moves.len())
                    .map(|i| (old_starts[i], old_starts[i] + old_lens[i]))
                    .collect();
                old_ranges.sort_unstable();
                let mut gaps: Vec<(usize, usize)> = Vec::with_capacity(old_ranges.len() + 1);
                let mut prev_end = 0usize;
                for (s, e) in old_ranges {
                    if s > prev_end {
                        gaps.push((prev_end, s));
                    }
                    prev_end = e;
                }
                if prev_end < total_len {
                    gaps.push((prev_end, total_len));
                }
                let mut by_final: Vec<(usize, usize, usize)> = (0..moves.len())
                    .map(|i| (final_pos[i], old_starts[i], old_lens[i]))
                    .collect();
                by_final.sort_unstable();

                let mut next_order = Vec::with_capacity(total_len);
                let mut gap_idx = 0usize;
                let mut gap_cursor = gaps.first().map_or(0, |g| g.0);
                for (target_pos, old_start, len) in by_final {
                    while next_order.len() < target_pos {
                        let need = target_pos - next_order.len();
                        let (_, gap_end) = gaps[gap_idx];
                        let avail = gap_end - gap_cursor;
                        let take = need.min(avail);
                        next_order.extend_from_slice(&order[gap_cursor..gap_cursor + take]);
                        gap_cursor += take;
                        if gap_cursor == gap_end {
                            gap_idx += 1;
                            if gap_idx < gaps.len() {
                                gap_cursor = gaps[gap_idx].0;
                            }
                        }
                    }
                    next_order.extend_from_slice(&order[old_start..old_start + len]);
                }
                while gap_idx < gaps.len() {
                    let (_, gap_end) = gaps[gap_idx];
                    if gap_cursor < gap_end {
                        next_order.extend_from_slice(&order[gap_cursor..gap_end]);
                    }
                    gap_idx += 1;
                    if gap_idx < gaps.len() {
                        gap_cursor = gaps[gap_idx].0;
                    }
                }
                debug_assert_eq!(next_order.len(), total_len);
                *order = next_order;
            }
        }
        if let Some(tree) = artboard.command_tree.as_deref_mut() {
            tree.preorder = PreorderTrack::Strict(state);
        }
    });

    let mut deformed = Vec::new();
    for (((element, new_parent, _, _), old_p), below) in
        moves.iter().zip(&old_parents).zip(&restyle_lists)
    {
        if old_p != new_parent {
            deformed.extend(Artboard::derive_from_ancestors_within(element));
        }
        LayoutComponent::mark_layout_node_dirty_occurrence(element, false);
        for child in below {
            child.with_downcast::<
                crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                _,
            >(|scroll| scroll.mark_viewport_layout_style_dirty());
        }
    }

    let mut containers: Vec<CoreHandle> = Vec::new();
    let mut seen_containers: HashSet<CoreHandle> = HashSet::new();
    for parent in &touched_parents {
        if let Some(container) = Artboard::layout_container_of(parent)
            && seen_containers.insert(container.clone())
        {
            containers.push(container);
        }
    }
    for container in &containers {
        container.with_mut(|object| {
            if let Some(layout) = object.as_layout_component_mut() {
                layout.clear_layout_children();
            }
        });
    }
    for container in &containers {
        LayoutComponent::sync_layout_children_occurrence(container);
    }
    for container in &containers {
        LayoutComponent::mark_layout_tree_topology_dirty_occurrence(container);
    }

    Some(deformed)
}

/// Apply all planned moves in one unified path. Returns the shapes whose sliced
/// node changed.
pub(super) fn apply_moves_unified(
    root: &CoreHandle,
    moves: &[(CoreHandle, CoreHandle, usize, Option<CoreHandle>)],
) -> Vec<CoreHandle> {
    if moves.is_empty() {
        return Vec::new();
    }
    if let Some(deformed) = try_apply_moves_preorder(root, moves) {
        return deformed;
    }

    // 1. Collect touched parents (old parents first, then new parents,
    //    preserving first-seen order) and marked nodes (every moved element,
    //    parent, `after`, and all their ancestors up to `root`).
    let mut touched_parents: Vec<CoreHandle> = Vec::new();
    let mut touched_parent_index: HashMap<CoreHandle, usize> = HashMap::new();
    let mut register_parent = |parent: &CoreHandle| {
        if !touched_parent_index.contains_key(parent) {
            let idx = touched_parents.len();
            touched_parent_index.insert(parent.clone(), idx);
            touched_parents.push(parent.clone());
        }
    };
    let mut old_parents: Vec<Option<CoreHandle>> = Vec::with_capacity(moves.len());
    let mut marked: HashSet<CoreHandle> = HashSet::new();
    let mark_with_ancestors = |start: &CoreHandle, marked: &mut HashSet<CoreHandle>| {
        let mut cur = Some(start.clone());
        while let Some(node) = cur {
            if !marked.insert(node.clone()) {
                break;
            }
            cur = component_parent(&node);
        }
    };
    marked.insert(root.clone());
    for (element, new_parent, _, after) in moves {
        let old = component_parent(element);
        if let Some(old_p) = &old {
            register_parent(old_p);
        }
        register_parent(new_parent);
        old_parents.push(old);
        mark_with_ancestors(element, &mut marked);
        mark_with_ancestors(new_parent, &mut marked);
        if let Some(after) = after {
            mark_with_ancestors(after, &mut marked);
        }
    }

    // 2. Build the compressed tree and initial Euler tour in one DFS over the
    //    pre-move tree.
    let mut ctree = CompressedTree::new();
    let mut cnode_of_marked: HashMap<CoreHandle, usize> = HashMap::with_capacity(marked.len());
    let mut cnode_of_unmarked_child: HashMap<CoreHandle, usize> = HashMap::new();
    let mut owner_cnode: HashMap<CoreHandle, usize> = HashMap::new();
    let mut euler_seq: Vec<usize> = Vec::new();
    let mut visited: HashSet<CoreHandle> = HashSet::new();

    #[allow(clippy::too_many_arguments)]
    fn visit_marked(
        node: &CoreHandle,
        parent_cid: Option<usize>,
        marked: &HashSet<CoreHandle>,
        touched_parent_index: &HashMap<CoreHandle, usize>,
        ctree: &mut CompressedTree,
        cnode_of_marked: &mut HashMap<CoreHandle, usize>,
        cnode_of_unmarked_child: &mut HashMap<CoreHandle, usize>,
        owner_cnode: &mut HashMap<CoreHandle, usize>,
        euler_seq: &mut Vec<usize>,
        visited: &mut HashSet<CoreHandle>,
    ) {
        if !visited.insert(node.clone()) {
            return;
        }
        let cid = ctree.alloc(parent_cid);
        cnode_of_marked.insert(node.clone(), cid);
        owner_cnode.insert(node.clone(), cid);
        euler_seq.push(2 * cid);

        let split_unmarked = touched_parent_index.contains_key(node);
        let mut current_shared: Option<usize> = None;
        for child in children_of(node) {
            if visited.contains(&child) {
                continue;
            }
            if marked.contains(&child) {
                if let Some(shared) = current_shared.take() {
                    euler_seq.push(2 * shared + 1);
                }
                visit_marked(
                    &child,
                    Some(cid),
                    marked,
                    touched_parent_index,
                    ctree,
                    cnode_of_marked,
                    cnode_of_unmarked_child,
                    owner_cnode,
                    euler_seq,
                    visited,
                );
            } else if split_unmarked {
                let ucid = ctree.alloc(Some(cid));
                cnode_of_unmarked_child.insert(child.clone(), ucid);
                euler_seq.push(2 * ucid);
                mark_unmarked_subtree(&child, ucid, owner_cnode, visited);
                euler_seq.push(2 * ucid + 1);
            } else {
                let scid = *current_shared.get_or_insert_with(|| {
                    let s = ctree.alloc(Some(cid));
                    euler_seq.push(2 * s);
                    s
                });
                mark_unmarked_subtree(&child, scid, owner_cnode, visited);
            }
        }
        if let Some(shared) = current_shared.take() {
            euler_seq.push(2 * shared + 1);
        }
        euler_seq.push(2 * cid + 1);
    }

    fn mark_unmarked_subtree(
        root_child: &CoreHandle,
        cid: usize,
        owner_cnode: &mut HashMap<CoreHandle, usize>,
        visited: &mut HashSet<CoreHandle>,
    ) {
        let mut stack = vec![root_child.clone()];
        while let Some(node) = stack.pop() {
            if !visited.insert(node.clone()) {
                continue;
            }
            owner_cnode.insert(node.clone(), cid);
            let mut kids = children_of(&node);
            kids.reverse();
            stack.extend(kids);
        }
    }

    visit_marked(
        root,
        None,
        &marked,
        &touched_parent_index,
        &mut ctree,
        &mut cnode_of_marked,
        &mut cnode_of_unmarked_child,
        &mut owner_cnode,
        &mut euler_seq,
        &mut visited,
    );

    let euler_node_count = ctree.parent.len() * 2;
    let mut initial_euler_rank = vec![0usize; euler_node_count];
    for (rank, &node) in euler_seq.iter().enumerate() {
        initial_euler_rank[node] = rank;
    }
    let mut euler = EulerTree::build(&euler_seq, euler_node_count);

    // 3. Coalesce `object_order` into compressed runs and build `OrderTree`.
    let initial_order = root
        .with_downcast_mut::<Artboard, _>(|artboard| {
            if artboard.object_order.is_none() {
                artboard.seed_object_order();
            }
            artboard.object_order.take().expect("seeded")
        })
        .expect("a live artboard");
    let total_objects = initial_order.len();

    let mut run_objects: Vec<Vec<CoreHandle>> = Vec::new();
    let mut run_cnode: Vec<Option<usize>> = Vec::new();
    let mut run_euler_enter: Vec<Option<usize>> = Vec::new();
    let mut marked_run: HashMap<CoreHandle, usize> = HashMap::with_capacity(marked.len());
    let mut prev_can_coalesce = false;
    for object in initial_order {
        let is_marked = marked.contains(&object);
        let cid = owner_cnode.get(&object).copied();
        if !is_marked && prev_can_coalesce && run_cnode.last().copied() == Some(cid) {
            run_objects.last_mut().expect("non-empty").push(object);
        } else {
            let run_id = run_objects.len();
            if is_marked {
                marked_run.entry(object.clone()).or_insert(run_id);
            }
            if let Some(cid) = cid {
                ctree.runs[cid].push(run_id);
            }
            run_cnode.push(cid);
            run_euler_enter.push(cid.map(|c| 2 * c));
            run_objects.push(vec![object]);
            prev_can_coalesce = !is_marked;
        }
    }
    let mut order_tree = OrderTree::build(run_euler_enter, &initial_euler_rank);

    // 4. Build live doubly-linked child lists for every touched parent.
    let mut parent_lists: Vec<ParentChildList> = touched_parents
        .iter()
        .map(|parent| {
            ParentChildList::new(
                parent.clone(),
                children_of(parent),
                &cnode_of_marked,
                &cnode_of_unmarked_child,
            )
        })
        .collect();
    // Locate each moved box's initial node in its initial parent's child list.
    let mut element_loc: HashMap<CoreHandle, (usize, usize)> = HashMap::with_capacity(moves.len());
    for ((element, _, _, _), old_parent) in moves.iter().zip(&old_parents) {
        if let Some(old_p) = old_parent {
            let p_idx = touched_parent_index[old_p];
            if let Some(&node_idx) = parent_lists[p_idx].last_node_of.get(element) {
                element_loc.insert(element.clone(), (p_idx, node_idx));
            }
        }
    }

    // 5. Replay each move in exact batch order on `parent_lists`, `ctree`,
    //    `euler`, and `order_tree`.
    let mut block_runs: Vec<usize> = Vec::new();
    for (element, new_parent, _, after) in moves {
        let Some(&el_cid) = cnode_of_marked.get(element) else {
            continue;
        };
        let Some(&new_parent_cid) = cnode_of_marked.get(new_parent) else {
            continue;
        };

        // Extract all runs currently within `element`'s subtree in their
        // current `object_order` relative order.
        block_runs.clear();
        ctree.collect_runs_within(el_cid, &mut block_runs);
        if block_runs.len() > 1 {
            let mut keyed: Vec<(usize, usize)> = block_runs
                .iter()
                .map(|&run_id| (order_tree.rank(run_id, &mut euler), run_id))
                .collect();
            keyed.sort_unstable();
            block_runs.clear();
            block_runs.extend(keyed.into_iter().map(|(_, run_id)| run_id));
        }
        for &run_id in &block_runs {
            order_tree.remove(run_id, &mut euler);
        }

        // Update child lists and compressed tree parent link.
        if let Some((old_p_idx, old_node_idx)) = element_loc.remove(element) {
            parent_lists[old_p_idx].unlink(old_node_idx);
        }
        let new_p_idx = touched_parent_index[new_parent];
        let (new_node_idx, prev_sib_cid) =
            parent_lists[new_p_idx].insert(element.clone(), Some(el_cid), after.as_ref());
        element_loc.insert(element.clone(), (new_p_idx, new_node_idx));
        ctree.reparent(el_cid, new_parent_cid);

        // Move `[enter(el) ..= exit(el)]` in `EulerTree`.
        let sub = euler.cut_range(2 * el_cid, 2 * el_cid + 1);
        let euler_anchor = match prev_sib_cid {
            Some(prev_cid) => 2 * prev_cid + 1,
            None => 2 * new_parent_cid,
        };
        euler.splice_after(euler_anchor, sub);

        // Find seat position in `OrderTree`, matching `seat_block` exactly.
        let parent_run = marked_run.get(new_parent).copied();
        let raw_before = match after {
            None => parent_run.and_then(|p_run| order_tree.next(p_run, &mut euler)),
            Some(after) => match (
                marked_run.get(after).copied(),
                cnode_of_marked.get(after).copied(),
            ) {
                (Some(start_run), Some(after_cid)) => {
                    let lo = euler.rank(2 * after_cid);
                    let hi = euler.rank(2 * after_cid + 1);
                    order_tree.first_outside_subtree(start_run, lo, hi, &mut euler)
                }
                _ => None,
            },
        };
        let el_rank = euler.rank(2 * el_cid);
        let following = parent_run.and_then(|p_run| {
            order_tree.first_gt_in_open_range(p_run, raw_before, el_rank, &mut euler)
        });
        let insert_before = following.or(raw_before);
        for &run_id in &block_runs {
            order_tree.insert_before(insert_before, run_id, &mut euler);
        }
    }

    // 6. Write back final `object_order`, viewport restyles, `parentId`, child
    //    lists, ancestor-derived state, and 3-phase layout container resync.
    let final_runs = order_tree.collect_in_order();
    let mut final_order = Vec::with_capacity(total_objects);
    for run_id in final_runs {
        final_order.extend(std::mem::take(&mut run_objects[run_id]));
    }
    root.with_downcast_mut::<Artboard, _>(|artboard| {
        artboard.object_order = Some(final_order);
    });

    // Restyle scroll viewports on leaving boxes before changing parents.
    let mut restyle_lists: Vec<Vec<CoreHandle>> = Vec::with_capacity(moves.len());
    for (element, _, _, _) in moves {
        let below = children_of(element);
        for child in &below {
            child.with_downcast::<
                crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                _,
            >(|scroll| scroll.mark_viewport_layout_style_dirty());
        }
        restyle_lists.push(below);
    }

    let arena = root
        .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
        .expect("a live artboard");
    let mut context = RuntimeArtboardObjectContext {
        arena,
        root: root.clone(),
        instance: None,
    };
    for (element, _, slot, _) in moves {
        element.with_mut(|object| {
            let written = write_field(
                object,
                ComponentBase::PARENT_ID_PROPERTY_KEY,
                &CommandValue::Unsigned(*slot as u32),
                0,
            );
            debug_assert!(written, "every component reads parentId");
            if let Some(component) = object.as_component_mut() {
                component.resolve_parent(&mut context);
            }
        });
    }

    for list in &parent_lists {
        let new_children = list.collect_handles();
        list.parent.with_mut(|object| {
            if let Some(container) = object.as_container_component_mut() {
                container.commit_reordered_children(new_children, &list.placed_in, &list.moved_out);
            }
        });
    }

    // Derive ancestor facts top-down once per maximal moved subtree in the
    // final tree so nested moves do not walk the same descendants twice.
    let moved_set: HashSet<CoreHandle> = moves.iter().map(|(el, _, _, _)| el.clone()).collect();
    let mut deformed = Vec::new();
    for ((element, _, _, _), below) in moves.iter().zip(&restyle_lists) {
        let mut has_moved_ancestor = false;
        let mut cur = component_parent(element);
        while let Some(anc) = cur {
            if moved_set.contains(&anc) {
                has_moved_ancestor = true;
                break;
            }
            cur = component_parent(&anc);
        }
        if !has_moved_ancestor {
            deformed.extend(Artboard::derive_from_ancestors_within(element));
        }
        // Do not call `mark_layout_style_dirty_occurrence(element)` here: it
        // clears `inherited_interpolation` until `Artboard::update(LAYOUT_STYLE)`,
        // which runs after `update_pass_handle` lays out and commits bounds.
        // `Artboard::rebuild_derived_lists` cascades layout styles from the
        // final tree right after this batch instead (UNIV-8206).
        LayoutComponent::mark_layout_node_dirty_occurrence(element, false);
        for child in below {
            child.with_downcast::<
                crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint,
                _,
            >(|scroll| scroll.mark_viewport_layout_style_dirty());
        }
    }

    // Three-phase layout container resync (UNIV-8209):
    // 1. Detach every touched container's old `layout_children` before any
    //    container attaches its new children, so `clear_detached_layout_ownership`
    //    never clears an owner already given to another container (cross-parent
    //    swaps) and no transient ownership cycle forms (ancestry reversals).
    // 2. Sync each touched container's final `layout_children`.
    // 3. Mark each touched container's layout topology dirty once all final
    //    owners are wired.
    let mut containers: Vec<CoreHandle> = Vec::new();
    let mut seen_containers: HashSet<CoreHandle> = HashSet::new();
    for parent in &touched_parents {
        if let Some(container) = Artboard::layout_container_of(parent)
            && seen_containers.insert(container.clone())
        {
            containers.push(container);
        }
    }
    for container in &containers {
        container.with_mut(|object| {
            if let Some(layout) = object.as_layout_component_mut() {
                layout.clear_layout_children();
            }
        });
    }
    for container in &containers {
        LayoutComponent::sync_layout_children_occurrence(container);
    }
    for container in &containers {
        LayoutComponent::mark_layout_tree_topology_dirty_occurrence(container);
    }

    deformed
}
