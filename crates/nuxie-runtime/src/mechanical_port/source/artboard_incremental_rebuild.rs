//! Our layer (UNIV-8216, UNIV-8207): incremental derived-list updates for
//! command batches on trees with purely tree-local dependencies.
//!
//! File load and any batch outside the single incremental rule run
//! `Artboard::rebuild_derived_lists` in full. Eligible batches update only the
//! subtrees created, dropped, moved, or touched by an allowed `SetClass::Tree`
//! property, keeping per-batch work proportional to what the batch changed
//! instead of the whole tree.
use super::*;
use crate::mechanical_port::source::{
    component::ComponentOccurrenceHandle,
    component_dirt::ComponentDirt,
    component_graph::ComponentGraph,
    drawable::RuntimeDrawableOccurrence,
    generated::{
        artboard_base::ArtboardBase,
        artboard_component_list_base::ArtboardComponentListBase,
        bitmap_cache_base::BitmapCacheBase,
        bones::skeletal_component_base::SkeletalComponentBase,
        constraints::constraint_base::ConstraintBase,
        draw_rules_base::DrawRulesBase,
        draw_target_base::DrawTargetBase,
        foreground_layout_drawable_base::ForegroundLayoutDrawableBase,
        joystick_base::JoystickBase,
        layout::{
            layout_component_style_base::LayoutComponentStyleBase,
            n_sliced_node_base::NSlicedNodeBase, n_slicer_base::NSlicerBase,
        },
        layout_component_base::LayoutComponentBase,
        nested_artboard_base::NestedArtboardBase,
        node_base::NodeBase,
        scripted::{
            scripted_drawable_base::ScriptedDrawableBase, scripted_layout_base::ScriptedLayoutBase,
            scripted_path_effect_base::ScriptedPathEffectBase,
            scripted_transition_base::ScriptedTransitionBase,
        },
        shapes::{
            clipping_shape_base::ClippingShapeBase,
            mesh_base::MeshBase,
            mesh_vertex_base::MeshVertexBase,
            paint::{
                feather_base::FeatherBase, group_effect_base::GroupEffectBase,
                linear_gradient_base::LinearGradientBase, paint_image_base::PaintImageBase,
                shape_paint_base::ShapePaintBase,
            },
            path_base::PathBase,
        },
        solo_base::SoloBase,
        text::{
            text_follow_path_modifier_base::TextFollowPathModifierBase,
            text_modifier_group_base::TextModifierGroupBase,
            text_style_axis_base::TextStyleAxisBase,
            text_style_background_base::TextStyleBackgroundBase, text_style_base::TextStyleBase,
            text_style_feature_base::TextStyleFeatureBase,
            text_style_global_base::TextStyleGlobalBase, text_value_run_base::TextValueRunBase,
        },
    },
    layer_mask::LayerMask,
    layout::layout_participant::LayoutParticipant,
    layout_component::LayoutComponent,
};
use std::collections::{HashMap, HashSet};

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static INCREMENTAL_REBUILD_COUNT: Cell<u64> = const { Cell::new(0) };
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn count_incremental_rebuild() {
    INCREMENTAL_REBUILD_COUNT.with(|count| count.set(count.get() + 1));
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn incremental_rebuild_count() -> u64 {
    INCREMENTAL_REBUILD_COUNT.with(Cell::get)
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn reset_incremental_rebuild_count() {
    INCREMENTAL_REBUILD_COUNT.with(|count| count.set(0));
}

/// Whether `object` belongs to a kind that creates cross-subtree dependency
/// edges, registers clips/masks/rules/hosts/joysticks, or changes collapse
/// beyond simple parent-to-child propagation. Any artboard containing one or
/// more such objects uses `Artboard::rebuild_derived_lists` in full.
pub(super) fn is_non_local_kind(object: &CoreHandle) -> bool {
    object.is_type_of(ClippingShapeBase::TYPE_KEY)
        || object.is_type_of(LayerMask::TYPE_KEY)
        || object.is_type_of(DrawRulesBase::TYPE_KEY)
        || object.is_type_of(DrawTargetBase::TYPE_KEY)
        || object.is_type_of(JoystickBase::TYPE_KEY)
        || object.is_type_of(ConstraintBase::TYPE_KEY)
        || object.is_type_of(SkeletalComponentBase::TYPE_KEY)
        || object.is_type_of(MeshBase::TYPE_KEY)
        || object.is_type_of(MeshVertexBase::TYPE_KEY)
        || object.is_type_of(NSlicerBase::TYPE_KEY)
        || object.is_type_of(NSlicedNodeBase::TYPE_KEY)
        || object.is_type_of(TextFollowPathModifierBase::TYPE_KEY)
        || object.is_type_of(TextStyleBackgroundBase::TYPE_KEY)
        || object.is_type_of(TextStyleAxisBase::TYPE_KEY)
        || object.is_type_of(TextStyleFeatureBase::TYPE_KEY)
        || object.is_type_of(TextStyleGlobalBase::TYPE_KEY)
        || object.is_type_of(SoloBase::TYPE_KEY)
        || object.is_type_of(LayoutParticipant::TYPE_KEY)
        || object.is_type_of(NestedArtboardBase::TYPE_KEY)
        || object.is_type_of(ArtboardComponentListBase::TYPE_KEY)
        || object.is_type_of(BitmapCacheBase::TYPE_KEY)
        || object.is_type_of(crate::animation_follow::AnimationFollow::TYPE_KEY)
        || object.is_type_of(PaintImageBase::TYPE_KEY)
        || object.is_type_of(ForegroundLayoutDrawableBase::TYPE_KEY)
        || object.is_type_of(ScriptedDrawableBase::TYPE_KEY)
        || object.is_type_of(ScriptedPathEffectBase::TYPE_KEY)
        || object.is_type_of(ScriptedTransitionBase::TYPE_KEY)
        || object.is_type_of(ScriptedLayoutBase::TYPE_KEY)
}

/// Whether `parent` is a pure tree container whose children attach at most one
/// `parent -> child` dependency edge (never a `Shape` path composer, paint, or
/// `Text` style container).
fn is_incremental_parent(parent: &CoreHandle) -> bool {
    parent.occupied_core_type().is_some_and(|ty| {
        ty == ArtboardBase::TYPE_KEY
            || ty == LayoutComponentBase::TYPE_KEY
            || ty == NodeBase::TYPE_KEY
    })
}

/// Whether a top-level created, dropped, or moved element has purely local
/// attachment under an incremental parent (no paint/path/text-child directly
/// mutating its parent's internal helpers or grandparent edges).
fn is_incremental_top_element(element: &CoreHandle) -> bool {
    !(element.is_type_of(ShapePaintBase::TYPE_KEY)
        || element.is_type_of(PathBase::TYPE_KEY)
        || element.is_type_of(LinearGradientBase::TYPE_KEY)
        || element.is_type_of(FeatherBase::TYPE_KEY)
        || element.is_type_of(GroupEffectBase::TYPE_KEY)
        || element.is_type_of(TextStyleBase::TYPE_KEY)
        || element.is_type_of(TextStyleBackgroundBase::TYPE_KEY)
        || element.is_type_of(TextValueRunBase::TYPE_KEY)
        || element.is_type_of(TextModifierGroupBase::TYPE_KEY)
        || element.is_type_of(LayoutComponentStyleBase::TYPE_KEY)
        || element.is_type_of(crate::css_layout::keys::LAYOUT_CSS_STYLE))
}

/// The `SetClass::Tree` property keys whose derived-list effect is strictly
/// local and handled incrementally.
fn is_incremental_tree_set(property: u16) -> bool {
    matches!(
        property,
        LayoutComponentBase::CLIP_PROPERTY_KEY
            | crate::css_layout::keys::PRESSABLE
            | LayoutComponentStyleBase::ANIMATION_STYLE_TYPE_PROPERTY_KEY
            | LayoutComponentStyleBase::INTERPOLATION_TYPE_PROPERTY_KEY
    )
}

/// Maintained dependency-order subtree sizes when the incremental path is
/// active. Every node `u` in `dependency_order` occupies a contiguous slice
/// `[pos(u) .. pos(u) + subtree_sizes[u]]`, ordered as
/// `[u, slice(d_{k-1}), ..., slice(d_0)]` for `u`'s dependents `[d_0..d_k]`.
#[derive(Default)]
pub(super) struct DepOrderState {
    pub(super) subtree_sizes: HashMap<ComponentOccurrenceHandle, usize>,
}

impl DepOrderState {
    /// Verify once that `dep_order` matches a pure DFS post-order of `root`'s
    /// dependents and record every dependency subtree size.
    pub(super) fn from_tree(
        root: &CoreHandle,
        dep_order: &[ComponentOccurrenceHandle],
    ) -> Option<Self> {
        let root_occ = ComponentOccurrenceHandle::Authored(root.clone());
        let mut perm: HashSet<ComponentOccurrenceHandle> = HashSet::with_capacity(dep_order.len());
        let mut temp: HashSet<ComponentOccurrenceHandle> = HashSet::new();
        let mut finish: Vec<ComponentOccurrenceHandle> = Vec::with_capacity(dep_order.len());
        let mut subtree_sizes: HashMap<ComponentOccurrenceHandle, usize> =
            HashMap::with_capacity(dep_order.len());

        fn visit(
            occ: ComponentOccurrenceHandle,
            perm: &mut HashSet<ComponentOccurrenceHandle>,
            temp: &mut HashSet<ComponentOccurrenceHandle>,
            finish: &mut Vec<ComponentOccurrenceHandle>,
            subtree_sizes: &mut HashMap<ComponentOccurrenceHandle, usize>,
        ) -> bool {
            if perm.contains(&occ) {
                return true;
            }
            if !temp.insert(occ.clone()) {
                return false;
            }
            let enter = finish.len();
            let deps: Vec<ComponentOccurrenceHandle> = occ
                .with_component(|c| c.dependents().to_vec())
                .unwrap_or_default();
            for dep in deps {
                if !visit(dep, perm, temp, finish, subtree_sizes) {
                    return false;
                }
            }
            temp.remove(&occ);
            perm.insert(occ.clone());
            finish.push(occ.clone());
            subtree_sizes.insert(occ, finish.len() - enter);
            true
        }

        if !visit(
            root_occ,
            &mut perm,
            &mut temp,
            &mut finish,
            &mut subtree_sizes,
        ) {
            return None;
        }
        if finish.len() != dep_order.len() {
            return None;
        }
        finish.reverse();
        if finish != dep_order {
            return None;
        }
        Some(Self { subtree_sizes })
    }

    /// Sort one newly created subtree rooted at `element` locally and record
    /// its subtree sizes.
    fn sort_local_subtree(&mut self, element: &CoreHandle) -> Vec<ComponentOccurrenceHandle> {
        let occ = ComponentOccurrenceHandle::Authored(element.clone());
        let mut perm: HashSet<ComponentOccurrenceHandle> = HashSet::new();
        let mut temp: HashSet<ComponentOccurrenceHandle> = HashSet::new();
        let mut finish: Vec<ComponentOccurrenceHandle> = Vec::new();

        fn visit(
            occ: ComponentOccurrenceHandle,
            perm: &mut HashSet<ComponentOccurrenceHandle>,
            temp: &mut HashSet<ComponentOccurrenceHandle>,
            finish: &mut Vec<ComponentOccurrenceHandle>,
            subtree_sizes: &mut HashMap<ComponentOccurrenceHandle, usize>,
        ) {
            if perm.contains(&occ) || !temp.insert(occ.clone()) {
                return;
            }
            let enter = finish.len();
            let deps: Vec<ComponentOccurrenceHandle> = occ
                .with_component(|c| c.dependents().to_vec())
                .unwrap_or_default();
            for dep in deps {
                visit(dep, perm, temp, finish, subtree_sizes);
            }
            temp.remove(&occ);
            perm.insert(occ.clone());
            finish.push(occ.clone());
            subtree_sizes.insert(occ, finish.len() - enter);
        }

        visit(
            occ,
            &mut perm,
            &mut temp,
            &mut finish,
            &mut self.subtree_sizes,
        );
        finish.reverse();
        finish
    }

    /// Exact start index of `target` in `dependency_order` in
    /// O(depth + min(idx, len - idx)).
    pub(super) fn dep_pos(&self, root: &CoreHandle, target: &CoreHandle) -> Option<usize> {
        let mut offset = 0usize;
        let mut cur = target.clone();
        while cur != *root {
            let parent = component_parent(&cur)?;
            let cur_occ = ComponentOccurrenceHandle::Authored(cur.clone());
            let deps: Vec<ComponentOccurrenceHandle> = parent
                .with(|o| o.as_component().map(|c| c.dependents().to_vec()))
                .flatten()?;
            let idx = deps.iter().position(|d| d == &cur_occ)?;
            let after_count = deps.len() - 1 - idx;
            if after_count <= idx {
                offset += 1;
                for dep in &deps[idx + 1..] {
                    offset += *self.subtree_sizes.get(dep)?;
                }
            } else {
                let parent_size = *self
                    .subtree_sizes
                    .get(&ComponentOccurrenceHandle::Authored(parent.clone()))?;
                let mut tail = 0usize;
                for dep in &deps[..=idx] {
                    tail += *self.subtree_sizes.get(dep)?;
                }
                offset += parent_size - tail;
            }
            cur = parent;
        }
        Some(offset)
    }

    /// Exact start index in `dependency_order` for every dependent of `parent`
    /// in one O(dependents) reverse pass.
    pub(super) fn child_dep_positions(
        &self,
        root: &CoreHandle,
        parent: &CoreHandle,
    ) -> Option<HashMap<ComponentOccurrenceHandle, usize>> {
        let parent_pos = self.dep_pos(root, parent)?;
        let deps: Vec<ComponentOccurrenceHandle> = parent
            .with(|o| o.as_component().map(|c| c.dependents().to_vec()))
            .flatten()?;
        let mut out = HashMap::with_capacity(deps.len());
        let mut cursor = parent_pos + 1;
        for dep in deps.iter().rev() {
            out.insert(dep.clone(), cursor);
            cursor += *self.subtree_sizes.get(dep)?;
        }
        Some(out)
    }

    pub(super) fn adjust_ancestors(&mut self, root: &CoreHandle, start: &CoreHandle, delta: isize) {
        let mut cur = Some(start.clone());
        while let Some(node) = cur {
            let key = ComponentOccurrenceHandle::Authored(node.clone());
            if let Some(size) = self.subtree_sizes.get_mut(&key) {
                *size = (*size as isize + delta) as usize;
            }
            if &node == root {
                break;
            }
            cur = component_parent(&node);
        }
    }
}

/// Maintained raw `artboard.drawables` subtree sizes when `artboard.drawables`
/// has not been reordered by `apply_css_paint_order` (non-CSS artboards, or
/// CSS artboards before their first `advance`).
#[derive(Default)]
pub(super) struct DrawableOrderState {
    pub(super) subtree_sizes: HashMap<CoreHandle, usize>,
}

fn layout_proxy_for(layout: &CoreHandle) -> Option<RuntimeDrawableOccurrence> {
    layout
        .with_mut(|object| {
            object.as_layout_component_mut().and_then(|layout| {
                if layout.needs_drawable_proxy() {
                    layout.proxy()
                } else {
                    None
                }
            })
        })
        .flatten()
}

fn layout_needs_proxy(handle: &CoreHandle) -> bool {
    handle
        .with(|object| {
            object
                .as_layout_component()
                .is_some_and(LayoutComponent::needs_drawable_proxy)
        })
        .unwrap_or(false)
}

fn is_authored_drawable(root: &CoreHandle, handle: &CoreHandle) -> bool {
    handle != root
        && handle
            .with(|object| object.as_drawable().is_some())
            .unwrap_or(false)
}

fn drawable_matches_authored(entry: &RuntimeDrawableOccurrence, handle: &CoreHandle) -> bool {
    matches!(entry, RuntimeDrawableOccurrence::Authored(h) if h == handle)
}

fn drawable_matches_proxy(entry: &RuntimeDrawableOccurrence, owner: &CoreHandle) -> bool {
    matches!(entry, RuntimeDrawableOccurrence::RuntimeProxy(proxy) if &proxy.borrow().owner_handle() == owner)
}

impl DrawableOrderState {
    pub(super) fn from_tree(
        root: &CoreHandle,
        drawables: &[RuntimeDrawableOccurrence],
        preorder: &PreorderState,
        skip: &HashSet<CoreHandle>,
    ) -> Option<Self> {
        let mut subtree_sizes: HashMap<CoreHandle, usize> =
            HashMap::with_capacity(preorder.subtree_sizes.len());
        let mut pos = 0usize;

        fn walk(
            root: &CoreHandle,
            node: &CoreHandle,
            drawables: &[RuntimeDrawableOccurrence],
            preorder: &PreorderState,
            skip: &HashSet<CoreHandle>,
            pos: &mut usize,
            subtree_sizes: &mut HashMap<CoreHandle, usize>,
        ) -> bool {
            let enter = *pos;
            if is_authored_drawable(root, node) {
                if !drawables
                    .get(*pos)
                    .is_some_and(|entry| drawable_matches_authored(entry, node))
                {
                    return false;
                }
                *pos += 1;
            }
            let kids = unique_children_of(node);
            let style_k = preorder.style_order_pos.get(node).copied().unwrap_or(0);
            if style_k == 0 || style_k >= kids.len() {
                for kid in &kids {
                    if skip.contains(kid) {
                        continue;
                    }
                    if !walk(root, kid, drawables, preorder, skip, pos, subtree_sizes) {
                        return false;
                    }
                }
            } else {
                for kid in &kids[1..=style_k] {
                    if skip.contains(kid) {
                        continue;
                    }
                    if !walk(root, kid, drawables, preorder, skip, pos, subtree_sizes) {
                        return false;
                    }
                }
                if !skip.contains(&kids[0])
                    && !walk(
                        root,
                        &kids[0],
                        drawables,
                        preorder,
                        skip,
                        pos,
                        subtree_sizes,
                    )
                {
                    return false;
                }
                for kid in &kids[1 + style_k..] {
                    if skip.contains(kid) {
                        continue;
                    }
                    if !walk(root, kid, drawables, preorder, skip, pos, subtree_sizes) {
                        return false;
                    }
                }
            }
            if node != root && layout_needs_proxy(node) {
                if !drawables
                    .get(*pos)
                    .is_some_and(|entry| drawable_matches_proxy(entry, node))
                {
                    return false;
                }
                *pos += 1;
            }
            subtree_sizes.insert(node.clone(), *pos - enter);
            true
        }

        if !walk(
            root,
            root,
            drawables,
            preorder,
            skip,
            &mut pos,
            &mut subtree_sizes,
        ) {
            return None;
        }
        if pos != drawables.len() {
            return None;
        }
        Some(Self { subtree_sizes })
    }

    pub(super) fn draw_pos(
        &self,
        root: &CoreHandle,
        target: &CoreHandle,
        preorder: &PreorderState,
    ) -> Option<usize> {
        let mut offset = 0usize;
        let mut cur = target.clone();
        while cur != *root {
            let parent = component_parent(&cur)?;
            let parent_own = usize::from(is_authored_drawable(root, &parent));
            let parent_proxy = usize::from(&parent != root && layout_needs_proxy(&parent));
            let kids = unique_children_of(&parent);
            let idx = kids.iter().position(|c| c == &cur)?;
            let style_k = preorder.style_order_pos.get(&parent).copied().unwrap_or(0);
            if style_k == 0 || idx > style_k {
                if idx <= kids.len() / 2 {
                    offset += parent_own;
                    for sib in &kids[..idx] {
                        offset += *self.subtree_sizes.get(sib)?;
                    }
                } else {
                    let parent_size = *self.subtree_sizes.get(&parent)?;
                    let mut tail = parent_proxy;
                    for sib in &kids[idx..] {
                        tail += *self.subtree_sizes.get(sib)?;
                    }
                    offset += parent_size - tail;
                }
            } else if idx == 0 {
                offset += parent_own;
                for sib in &kids[1..=style_k] {
                    offset += *self.subtree_sizes.get(sib)?;
                }
            } else if idx - 1 <= kids.len() - idx {
                offset += parent_own;
                for sib in &kids[1..idx] {
                    offset += *self.subtree_sizes.get(sib)?;
                }
            } else {
                let parent_size = *self.subtree_sizes.get(&parent)?;
                let mut tail = parent_proxy + *self.subtree_sizes.get(&kids[0])?;
                for sib in &kids[idx..] {
                    tail += *self.subtree_sizes.get(sib)?;
                }
                offset += parent_size - tail;
            }
            cur = parent;
        }
        Some(offset)
    }

    pub(super) fn child_draw_positions(
        &self,
        root: &CoreHandle,
        parent: &CoreHandle,
        preorder: &PreorderState,
    ) -> Option<HashMap<CoreHandle, usize>> {
        let parent_pos = self.draw_pos(root, parent, preorder)?;
        let kids = unique_children_of(parent);
        let style_k = preorder.style_order_pos.get(parent).copied().unwrap_or(0);
        let mut out = HashMap::with_capacity(kids.len());
        let mut cursor = parent_pos + usize::from(is_authored_drawable(root, parent));
        if style_k == 0 || style_k >= kids.len() {
            for kid in &kids {
                out.insert(kid.clone(), cursor);
                cursor += *self.subtree_sizes.get(kid)?;
            }
        } else {
            for kid in &kids[1..=style_k] {
                out.insert(kid.clone(), cursor);
                cursor += *self.subtree_sizes.get(kid)?;
            }
            out.insert(kids[0].clone(), cursor);
            cursor += *self.subtree_sizes.get(&kids[0])?;
            for kid in &kids[1 + style_k..] {
                out.insert(kid.clone(), cursor);
                cursor += *self.subtree_sizes.get(kid)?;
            }
        }
        Some(out)
    }

    pub(super) fn adjust_ancestors(&mut self, root: &CoreHandle, start: &CoreHandle, delta: isize) {
        let mut cur = Some(start.clone());
        while let Some(node) = cur {
            if let Some(size) = self.subtree_sizes.get_mut(&node) {
                *size = (*size as isize + delta) as usize;
            }
            if &node == root {
                break;
            }
            cur = component_parent(&node);
        }
    }
}

/// Build the local bracketed drawable list (and per-node drawable subtree
/// sizes) for a created subtree rooted at `element`.
fn build_local_drawables(
    root: &CoreHandle,
    element: &CoreHandle,
) -> (Vec<RuntimeDrawableOccurrence>, Vec<(CoreHandle, usize)>) {
    let mut out = Vec::new();
    let mut sizes = Vec::new();

    fn walk(
        root: &CoreHandle,
        node: &CoreHandle,
        out: &mut Vec<RuntimeDrawableOccurrence>,
        sizes: &mut Vec<(CoreHandle, usize)>,
    ) {
        let enter = out.len();
        if is_authored_drawable(root, node) {
            node.with_mut(|object| {
                if let Some(drawable) = object.as_drawable_mut() {
                    drawable.flattened_draw_rules = None;
                }
            });
            out.push(RuntimeDrawableOccurrence::authored(node.clone()));
        }
        for kid in unique_children_of(node) {
            walk(root, &kid, out, sizes);
        }
        if node != root
            && let Some(proxy) = layout_proxy_for(node)
        {
            out.push(proxy);
        }
        sizes.push((node.clone(), out.len() - enter));
    }

    walk(root, element, &mut out, &mut sizes);
    (out, sizes)
}

/// Move disjoint slices of `vec` from `(old_starts[i], old_lens[i])` to
/// `final_pos[i]` using the 3-tier strategy: in-place `swap_with_slice` for
/// equal-size 2-way swaps, drain/splice for small batches, and a single linear
/// gather pass for large batches.
fn reorder_slices<T: Clone>(
    vec: &mut Vec<T>,
    old_starts: &[usize],
    old_lens: &[usize],
    final_pos: &[usize],
) {
    let count = old_starts.len();
    if count == 0 || (0..count).all(|i| old_starts[i] == final_pos[i]) {
        return;
    }
    if count == 2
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
        let (left, right) = vec.split_at_mut(hi);
        left[lo..lo + len].swap_with_slice(&mut right[..len]);
        return;
    }
    if count <= 8 {
        let mut by_old: Vec<(usize, usize, usize)> = (0..count)
            .map(|i| (old_starts[i], old_lens[i], i))
            .collect();
        by_old.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let mut blocks: Vec<Vec<T>> = vec![Vec::new(); count];
        for (start, len, idx) in by_old {
            blocks[idx] = vec.drain(start..start + len).collect();
        }
        let mut by_final: Vec<(usize, usize)> = (0..count).map(|i| (final_pos[i], i)).collect();
        by_final.sort_unstable();
        for (pos, idx) in by_final {
            vec.splice(pos..pos, std::mem::take(&mut blocks[idx]));
        }
        return;
    }
    let total_len = vec.len();
    let mut old_ranges: Vec<(usize, usize)> = (0..count)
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
    let mut by_final: Vec<(usize, usize, usize)> = (0..count)
        .map(|i| (final_pos[i], old_starts[i], old_lens[i]))
        .collect();
    by_final.sort_unstable();

    let mut next_vec = Vec::with_capacity(total_len);
    let mut gap_idx = 0usize;
    let mut gap_cursor = gaps.first().map_or(0, |g| g.0);
    for (target_pos, old_start, len) in by_final {
        while next_vec.len() < target_pos {
            let need = target_pos - next_vec.len();
            let (_, gap_end) = gaps[gap_idx];
            let avail = gap_end - gap_cursor;
            let take = need.min(avail);
            next_vec.extend_from_slice(&vec[gap_cursor..gap_cursor + take]);
            gap_cursor += take;
            if gap_cursor == gap_end {
                gap_idx += 1;
                if gap_idx < gaps.len() {
                    gap_cursor = gaps[gap_idx].0;
                }
            }
        }
        next_vec.extend_from_slice(&vec[old_start..old_start + len]);
    }
    while gap_idx < gaps.len() {
        let (_, gap_end) = gaps[gap_idx];
        if gap_cursor < gap_end {
            next_vec.extend_from_slice(&vec[gap_cursor..gap_end]);
        }
        gap_idx += 1;
        if gap_idx < gaps.len() {
            gap_cursor = gaps[gap_idx].0;
        }
    }
    debug_assert_eq!(next_vec.len(), total_len);
    *vec = next_vec;
}

/// Reorder `parent.dependents()` to match `parent`'s `object_order` child
/// order (from `PreorderState`), using a fast path for single-append or
/// 2-element swaps and an O(children) sort otherwise. Returns the updated
/// dependent slice so `ComponentGraph` can sync it in place.
fn sync_parent_dependents(
    parent: &CoreHandle,
    preorder: &PreorderState,
    swapped_pair: Option<(&CoreHandle, &CoreHandle)>,
) -> Vec<ComponentOccurrenceHandle> {
    if let Some((a, b)) = swapped_pair {
        let occ_a = ComponentOccurrenceHandle::Authored(a.clone());
        let occ_b = ComponentOccurrenceHandle::Authored(b.clone());
        let mut swapped = None;
        parent.with_mut(|object| {
            if let Some(comp) = object.as_component_mut() {
                let mut deps = comp.dependents().to_vec();
                if let (Some(ia), Some(ib)) = (
                    deps.iter().position(|d| d == &occ_a),
                    deps.iter().position(|d| d == &occ_b),
                ) {
                    deps.swap(ia, ib);
                    comp.set_dependents(deps.clone());
                    swapped = Some(deps);
                }
            }
        });
        if let Some(deps) = swapped {
            return deps;
        }
    }
    let kids = unique_children_of(parent);
    let style_k = preorder.style_order_pos.get(parent).copied().unwrap_or(0);
    let mut rank: HashMap<CoreHandle, usize> = HashMap::with_capacity(kids.len());
    let mut r = 0usize;
    if style_k == 0 || style_k >= kids.len() {
        for kid in &kids {
            rank.insert(kid.clone(), r);
            r += 1;
        }
    } else {
        for kid in &kids[1..=style_k] {
            rank.insert(kid.clone(), r);
            r += 1;
        }
        rank.insert(kids[0].clone(), r);
        r += 1;
        for kid in &kids[1 + style_k..] {
            rank.insert(kid.clone(), r);
            r += 1;
        }
    }
    let rank_of = |dep: &ComponentOccurrenceHandle| -> usize {
        let Some(handle) = dep.authored() else {
            return usize::MAX;
        };
        if let Some(&pos) = rank.get(handle) {
            return pos;
        }
        // A grandchild dependent (e.g. LinearGradient under a Fill directly
        // under a LayoutComponent) orders by its direct child ancestor.
        let mut cur = component_parent(handle);
        while let Some(anc) = cur {
            if let Some(&pos) = rank.get(&anc) {
                return pos;
            }
            if &anc == parent {
                break;
            }
            cur = component_parent(&anc);
        }
        usize::MAX
    };
    let mut updated = Vec::new();
    parent.with_mut(|object| {
        if let Some(comp) = object.as_component_mut() {
            let mut deps = comp.dependents().to_vec();
            let already_sorted = deps.windows(2).all(|w| rank_of(&w[0]) <= rank_of(&w[1]));
            if !already_sorted {
                deps.sort_by_key(rank_of);
                comp.set_dependents(deps.clone());
            }
            updated = deps;
        }
    });
    updated
}

/// Pass `parent`'s collapse state to `element` and cascade through `element`'s
/// subtree only.
fn collapse_subtree(element: &CoreHandle, parent: &CoreHandle) {
    if element.is_type_of(crate::css_layout::keys::LAYOUT_CSS_STYLE)
        || element.is_type_of(LayoutComponentStyleBase::TYPE_KEY)
    {
        ComponentOccurrenceHandle::pass_collapse_down(parent);
        return;
    }
    let parent_collapsed = parent
        .with(|object| {
            if let Some(layout) = object.as_layout_component() {
                Some(layout.is_collapsed() || object.component_is_collapsed())
            } else {
                object.as_component().map(Component::is_collapsed)
            }
        })
        .flatten()
        .unwrap_or(false);
    ComponentOccurrenceHandle::Authored(element.clone()).collapse(parent_collapsed);
    let mut stack = vec![element.clone()];
    while let Some(node) = stack.pop() {
        ComponentOccurrenceHandle::pass_collapse_down(&node);
        let mut kids = children_of(&node);
        kids.reverse();
        stack.extend(kids);
    }
}

/// Cascade layout animation and direction into `element` and its layout
/// subtree via `Artboard::cascade_layout_style_for` (which takes its source
/// from `LayoutComponent::cascade_source_of`, UNIV-8218). When `element` is a
/// transparent layout container (`Node`) rather than a layout box itself,
/// walks through transparent containers to each top-level layout box inside
/// `element` so boxes nested under a created or moved `Node` inherit from
/// their enclosing layout parent.
fn cascade_layout_style_subtree(element: &CoreHandle) {
    if element.is_type_of(LayoutComponentBase::TYPE_KEY) {
        Artboard::cascade_layout_style_for(element);
        return;
    }
    if !crate::mechanical_port::source::layout_component::is_transparent_layout_container(element) {
        return;
    }
    let mut stack = children_of(element);
    while let Some(node) = stack.pop() {
        if node.is_type_of(LayoutComponentBase::TYPE_KEY) {
            Artboard::cascade_layout_style_for(&node);
        } else if crate::mechanical_port::source::layout_component::is_transparent_layout_container(
            &node,
        ) {
            stack.extend(children_of(&node));
        }
    }
}

/// Active incremental derived-list session for one `apply_batch` call.
///
/// Follows the exact mutation order of `apply_batch`:
/// 1. `try_begin` (right after `apply_creates` succeeds): checks the one rule
///    and applies incremental updates for creates.
/// 2. `before_drops` / `after_drops` (around `apply_drops`): captures pre-drop
///    slices, updates dependents, `dependency_order`, `ComponentGraph`,
///    `drawables`, and special lists.
/// 3. `before_moves` / `after_moves` (around `apply_moves`): captures pre-move
///    slices, updates dependents, `dependency_order`, `ComponentGraph`,
///    `drawables`, and cross-parent cascades.
/// 4. `finish` (where `rebuild_derived_lists` would run): handles allowed Tree
///    sets, `owes_build` on touched objects, and dirty marks.
pub(super) struct IncrementalSession {
    root: CoreHandle,
    graph: Rc<ComponentGraph>,
    drawables_css_sorted: bool,
    had_structural_change: bool,
    created_top_pairs: Vec<(CoreHandle, CoreHandle)>,
    drop_dep_ranges: Vec<(usize, usize, CoreHandle)>,
    drop_draw_ranges: Vec<(usize, usize, CoreHandle)>,
    drop_advancing: bool,
    drop_prop_transitions: bool,
    drop_host_consumers: bool,
    drop_has_drawable: bool,
    move_old_parents: Vec<CoreHandle>,
    move_new_parents: Vec<CoreHandle>,
    move_dep_indices: Vec<usize>,
    move_dep_old_starts: Vec<usize>,
    move_dep_old_lens: Vec<usize>,
    move_draw_indices: Vec<usize>,
    move_draw_old_starts: Vec<usize>,
    move_draw_old_lens: Vec<usize>,
    clip_had_proxy_before: Vec<(CoreHandle, bool)>,
    #[cfg(test)]
    elapsed: std::time::Duration,
}

impl IncrementalSession {
    #[cfg(test)]
    pub(super) fn elapsed(&self) -> std::time::Duration {
        self.elapsed
    }

    #[cfg(test)]
    fn record_duration(&mut self, t: Option<std::time::Instant>) {
        if let Some(t) = t {
            self.elapsed += t.elapsed();
        }
    }

    /// Evaluate the one rule right after `apply_creates` succeeds. Returns
    /// `Some(session)` (with create updates applied) if the batch qualifies
    /// for incremental derived-list updates, or `None` to run full
    /// `Artboard::rebuild_derived_lists`.
    pub(super) fn try_begin(
        root: &CoreHandle,
        plan: &Plan,
        plays_motions: bool,
        binds_targets: bool,
        exits_started: bool,
    ) -> Option<Self> {
        #[cfg(test)]
        let t_start = batch_timing_now();

        if plays_motions || binds_targets || exits_started {
            return None;
        }
        if plan
            .sets
            .iter()
            .any(|set| set.class == SetClass::Tree && !is_incremental_tree_set(set.property))
        {
            return None;
        }

        // Check created objects and top-level create/drop/move shapes.
        let mut created_top_pairs: Vec<(CoreHandle, CoreHandle)> = Vec::new();
        for created in &plan.creates {
            let handle = created.handle.as_ref()?;
            if is_non_local_kind(handle) {
                return None;
            }
            if let Some(Target::Existing(parent, _)) = &created.parent {
                if !is_incremental_parent(parent) || !is_incremental_top_element(handle) {
                    return None;
                }
                created_top_pairs.push((handle.clone(), parent.clone()));
            }
        }
        for dropped_top in &plan.drops {
            let parent = component_parent(dropped_top)?;
            if !is_incremental_parent(&parent) || !is_incremental_top_element(dropped_top) {
                return None;
            }
        }
        // Check moves are disjoint, non-nested, and on incremental parents/tops.
        let mut moved_set: HashSet<CoreHandle> = HashSet::with_capacity(plan.moves.len());
        let mut move_new_parents: Vec<CoreHandle> = Vec::with_capacity(plan.moves.len());
        for planned in &plan.moves {
            if !moved_set.insert(planned.element.clone()) {
                return None;
            }
            let new_parent = match &planned.parent {
                Target::Existing(h, _) => h.clone(),
                Target::New(idx) => plan.creates[*idx].handle.clone()?,
            };
            if !is_incremental_top_element(&planned.element) || !is_incremental_parent(&new_parent)
            {
                return None;
            }
            let old_parent = component_parent(&planned.element)?;
            if !is_incremental_parent(&old_parent) {
                return None;
            }
            if planned
                .element
                .is_type_of(LayoutComponentStyleBase::TYPE_KEY)
            {
                return None;
            }
            move_new_parents.push(new_parent);
        }
        if !plan.moves.is_empty() {
            for (planned, new_parent) in plan.moves.iter().zip(&move_new_parents) {
                let mut cur = component_parent(&planned.element);
                while let Some(anc) = cur {
                    if moved_set.contains(&anc) {
                        return None;
                    }
                    cur = component_parent(&anc);
                }
                let mut cur = Some(new_parent.clone());
                while let Some(anc) = cur {
                    if moved_set.contains(&anc) {
                        return None;
                    }
                    cur = component_parent(&anc);
                }
            }
        }

        // Ensure preorder tracking is initialized (even for set-only batches).
        Artboard::ensure_preorder_tracked(root);

        // Check artboard-level eligibility and lazily initialize `non_local_count`,
        // `dep_order`, and (when not CSS-sorted) `drawable_order`.
        let (graph, drawables_css_sorted, needs_non_local_scan, needs_dep_init, needs_draw_init) =
            root.with_downcast::<Artboard, _>(|artboard| {
                if !artboard.is_instance {
                    return None;
                }
                let graph = artboard.component_graph.clone()?;
                if graph.needs_compaction() {
                    return None;
                }
                if !artboard.data_bind_container.data_binds().is_empty() {
                    return None;
                }
                if crate::live_move::sleeping_row_of(artboard).is_some() {
                    return None;
                }
                let tree = artboard.command_tree.as_deref()?;
                if !matches!(tree.preorder, PreorderTrack::Strict(_)) {
                    return None;
                }
                if let Some(count) = tree.non_local_count
                    && count != 0
                {
                    return None;
                }
                let css_sorted = artboard.dirty_state.drawables_css_sorted();
                Some((
                    graph,
                    css_sorted,
                    tree.non_local_count.is_none(),
                    tree.dep_order.is_none(),
                    !css_sorted && tree.drawable_order.is_none(),
                ))
            })??;

        if needs_non_local_scan {
            let objects: Vec<CoreHandle> = root
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard.objects.iter().flatten().cloned().collect()
                })
                .unwrap_or_default();
            let count = objects.iter().filter(|obj| is_non_local_kind(obj)).count();
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.non_local_count = Some(count);
                }
            });
            if count != 0 {
                return None;
            }
        }

        if needs_dep_init {
            let dep_order = root
                .with_downcast::<Artboard, _>(|artboard| artboard.dependency_order.clone())
                .unwrap_or_default();
            let state = DepOrderState::from_tree(root, &dep_order)?;
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.dep_order = Some(state);
                }
            });
        }

        if needs_draw_init {
            let (drawables, preorder_ok) = root
                .with_downcast::<Artboard, _>(|artboard| {
                    let ok = artboard
                        .command_tree
                        .as_deref()
                        .is_some_and(|t| matches!(t.preorder, PreorderTrack::Strict(_)));
                    (artboard.drawables.clone(), ok)
                })
                .unwrap_or_default();
            if !preorder_ok {
                return None;
            }
            let skip: HashSet<CoreHandle> =
                created_top_pairs.iter().map(|(el, _)| el.clone()).collect();
            let draw_state = root
                .with_downcast::<Artboard, _>(|artboard| {
                    let PreorderTrack::Strict(preorder) =
                        &artboard.command_tree.as_deref()?.preorder
                    else {
                        return None;
                    };
                    DrawableOrderState::from_tree(root, &drawables, preorder, &skip)
                })
                .flatten()?;
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.drawable_order = Some(draw_state);
                }
            });
        }

        let mut session = Self {
            root: root.clone(),
            graph,
            drawables_css_sorted,
            had_structural_change: !plan.creates.is_empty()
                || !plan.drops.is_empty()
                || !plan.moves.is_empty(),
            created_top_pairs,
            drop_dep_ranges: Vec::new(),
            drop_draw_ranges: Vec::new(),
            drop_advancing: false,
            drop_prop_transitions: false,
            drop_host_consumers: false,
            drop_has_drawable: false,
            move_old_parents: Vec::new(),
            move_new_parents,
            move_dep_indices: Vec::new(),
            move_dep_old_starts: Vec::new(),
            move_dep_old_lens: Vec::new(),
            move_draw_indices: Vec::new(),
            move_draw_old_starts: Vec::new(),
            move_draw_old_lens: Vec::new(),
            clip_had_proxy_before: Vec::new(),
            #[cfg(test)]
            elapsed: std::time::Duration::ZERO,
        };

        if !plan.creates.is_empty() {
            session.apply_created_derived(plan)?;
        }
        #[cfg(test)]
        session.record_duration(t_start);
        Some(session)
    }

    fn apply_created_derived(&mut self, plan: &Plan) -> Option<()> {
        let attach_indices = Artboard::attach_order(plan);

        // 1. Append advancing components, property transitions, and host data
        //    context consumers (Text) in table-slot order (`plan.creates` order).
        let mut new_advancing = Vec::new();
        let mut new_prop_transitions = Vec::new();
        let mut new_host_consumers = Vec::new();
        for created in &plan.creates {
            let Some(handle) = created.handle.as_ref() else {
                continue;
            };
            if handle.is_type_of(crate::property_transition::PropertyTransition::TYPE_KEY) {
                new_prop_transitions.push(handle.clone());
            }
            if handle
                .with(|object| object.is_advancing_component())
                .unwrap_or(false)
            {
                new_advancing.push(AdvancingComponentHandle::classified(handle));
            }
            if let Some(consumer) =
                crate::source::data_bind::host_data_context_consumer::HostDataContextConsumer::from(
                    handle,
                )
            {
                new_host_consumers.push(consumer);
            }
        }
        if !new_advancing.is_empty()
            || !new_prop_transitions.is_empty()
            || !new_host_consumers.is_empty()
        {
            self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                if !new_advancing.is_empty() {
                    Rc::make_mut(&mut artboard.advancing_components).extend(new_advancing);
                }
                if !new_prop_transitions.is_empty() {
                    artboard.property_transitions.extend(new_prop_transitions);
                }
                if !new_host_consumers.is_empty() {
                    Rc::make_mut(&mut artboard.host_data_context_consumers)
                        .extend(new_host_consumers);
                }
            });
        }

        // 2. Wire dependencies for created objects in `attach_order`.
        for &index in &attach_indices {
            if let Some(handle) = plan.creates[index].handle.as_ref() {
                handle.with_mut(|object| {
                    object.component_build_dependencies();
                });
            }
        }

        // 3. Tree cascades on created top subtrees only.
        for (element, parent) in &self.created_top_pairs {
            collapse_subtree(element, parent);
            crate::css_layout::visibility::resolve_subtree(element);
            if element.is_type_of(LayoutComponentStyleBase::TYPE_KEY) {
                Artboard::cascade_layout_style_for(parent);
            } else {
                cascade_layout_style_subtree(element);
            }
        }

        // 4. Sync touched parents' `dependents` order, sort each created
        //    subtree's local dependency slice, allocate ComponentGraph nodes,
        //    and splice into `dependency_order` + `walk_order`.
        let mut touched_parents: Vec<CoreHandle> = Vec::new();
        let mut seen_parents: HashSet<CoreHandle> = HashSet::new();
        for (_, parent) in &self.created_top_pairs {
            if seen_parents.insert(parent.clone()) {
                touched_parents.push(parent.clone());
            }
        }

        let mut dep_state = self
            .root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.command_tree.as_deref_mut()?.dep_order.take()
            })
            .flatten()?;

        // First sort each created top subtree that actually became a dependent
        // of its parent (non-dep items like LayoutCssStyle are skipped).
        let mut dep_items: Vec<(
            CoreHandle,
            CoreHandle,
            Vec<ComponentOccurrenceHandle>,
            Vec<u32>,
        )> = Vec::new();
        for (element, parent) in &self.created_top_pairs {
            let occ = ComponentOccurrenceHandle::Authored(element.clone());
            let is_dependent = parent
                .with(|o| {
                    o.as_component()
                        .is_some_and(|c| c.dependents().contains(&occ))
                })
                .unwrap_or(false);
            if !is_dependent {
                continue;
            }
            let slice = dep_state.sort_local_subtree(element);
            let slots = self.graph.add_subtree_nodes(&self.root, &slice);
            dep_state.adjust_ancestors(&self.root, parent, slice.len() as isize);
            dep_items.push((element.clone(), parent.clone(), slice, slots));
        }

        // Reorder touched parents' `dependents` to match `object_order` and
        // update `ComponentGraph` parent edges.
        let preorder_style_copy: HashMap<CoreHandle, usize> = self
            .root
            .with_downcast::<Artboard, _>(|artboard| {
                let PreorderTrack::Strict(pre) = &artboard.command_tree.as_deref()?.preorder else {
                    return None;
                };
                Some(pre.style_order_pos.clone())
            })
            .flatten()
            .unwrap_or_default();
        let temp_pre = PreorderState {
            subtree_sizes: HashMap::new(),
            style_order_pos: preorder_style_copy,
            trailing_count: HashMap::new(),
            tree_len: 0,
        };
        for parent in &touched_parents {
            let updated_deps = sync_parent_dependents(parent, &temp_pre, None);
            if let Some(parent_slot) = self
                .graph
                .slot_of_occurrence(&ComponentOccurrenceHandle::Authored(parent.clone()))
            {
                self.graph
                    .update_node_dependents(parent_slot, &updated_deps);
            }
        }

        if !dep_items.is_empty() {
            let mut by_parent: HashMap<CoreHandle, Vec<usize>> = HashMap::new();
            for (idx, (_, parent, _, _)) in dep_items.iter().enumerate() {
                by_parent.entry(parent.clone()).or_default().push(idx);
            }
            let mut scheduled: Vec<(usize, usize)> = Vec::with_capacity(dep_items.len());
            for (parent, group) in &by_parent {
                if group.len() <= 4 {
                    for &idx in group {
                        let pos = dep_state.dep_pos(&self.root, &dep_items[idx].0)?;
                        scheduled.push((pos, idx));
                    }
                } else {
                    let pos_map = dep_state.child_dep_positions(&self.root, parent)?;
                    for &idx in group {
                        let key = ComponentOccurrenceHandle::Authored(dep_items[idx].0.clone());
                        let pos = *pos_map.get(&key)?;
                        scheduled.push((pos, idx));
                    }
                }
            }
            scheduled.sort_unstable();
            if scheduled.len() == 1 {
                let (pos, idx) = scheduled[0];
                let slice = &dep_items[idx].2;
                let slots = &dep_items[idx].3;
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard
                        .dependency_order
                        .splice(pos..pos, slice.iter().cloned());
                });
                self.graph.splice_walk_order(pos, slots);
            } else {
                let total_added: usize = dep_items.iter().map(|i| i.2.len()).sum();
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    let base = &artboard.dependency_order;
                    let mut merged = Vec::with_capacity(base.len() + total_added);
                    let mut cursor = 0usize;
                    let mut inserted = 0usize;
                    for &(final_pos, idx) in &scheduled {
                        let slot = final_pos - inserted;
                        if slot > cursor {
                            merged.extend_from_slice(&base[cursor..slot]);
                            cursor = slot;
                        }
                        merged.extend_from_slice(&dep_items[idx].2);
                        inserted += dep_items[idx].2.len();
                    }
                    if cursor < base.len() {
                        merged.extend_from_slice(&base[cursor..]);
                    }
                    artboard.dependency_order = merged;
                });
                self.graph.with_walk_order_mut(|walk| {
                    let mut merged = Vec::with_capacity(walk.len() + total_added);
                    let mut cursor = 0usize;
                    let mut inserted = 0usize;
                    for &(final_pos, idx) in &scheduled {
                        let slot = final_pos - inserted;
                        if slot > cursor {
                            merged.extend_from_slice(&walk[cursor..slot]);
                            cursor = slot;
                        }
                        merged.extend_from_slice(&dep_items[idx].3);
                        inserted += dep_items[idx].3.len();
                    }
                    if cursor < walk.len() {
                        merged.extend_from_slice(&walk[cursor..]);
                    }
                    *walk = merged;
                });
            }
        }

        self.root.with_downcast_mut::<Artboard, _>(|artboard| {
            if let Some(tree) = artboard.command_tree.as_deref_mut() {
                tree.dep_order = Some(dep_state);
            }
        });

        // 5. Update `artboard.drawables`.
        if self.drawables_css_sorted {
            let mut appended = Vec::new();
            for (element, _) in &self.created_top_pairs {
                let (local, _) = build_local_drawables(&self.root, element);
                appended.extend(local);
            }
            if !appended.is_empty() {
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.drawables.extend(appended);
                });
            }
        } else {
            let mut draw_state = self
                .root
                .with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.command_tree.as_deref_mut()?.drawable_order.take()
                })
                .flatten()?;
            let mut local_blocks: Vec<(CoreHandle, CoreHandle, Vec<RuntimeDrawableOccurrence>)> =
                Vec::with_capacity(self.created_top_pairs.len());
            for (element, parent) in &self.created_top_pairs {
                let (local, sizes) = build_local_drawables(&self.root, element);
                for (h, sz) in sizes {
                    draw_state.subtree_sizes.insert(h, sz);
                }
                if !local.is_empty() {
                    draw_state.adjust_ancestors(&self.root, parent, local.len() as isize);
                }
                local_blocks.push((element.clone(), parent.clone(), local));
            }
            let scheduled: Option<Vec<(usize, usize)>> = self
                .root
                .with_downcast::<Artboard, _>(|artboard| {
                    let PreorderTrack::Strict(preorder) =
                        &artboard.command_tree.as_deref()?.preorder
                    else {
                        return None;
                    };
                    let mut by_parent: HashMap<CoreHandle, Vec<usize>> = HashMap::new();
                    for (idx, (_, parent, local)) in local_blocks.iter().enumerate() {
                        if !local.is_empty() {
                            by_parent.entry(parent.clone()).or_default().push(idx);
                        }
                    }
                    let mut out = Vec::new();
                    for (parent, group) in &by_parent {
                        if group.len() <= 4 {
                            for &idx in group {
                                let pos = draw_state.draw_pos(
                                    &self.root,
                                    &local_blocks[idx].0,
                                    preorder,
                                )?;
                                out.push((pos, idx));
                            }
                        } else {
                            let pos_map =
                                draw_state.child_draw_positions(&self.root, parent, preorder)?;
                            for &idx in group {
                                let pos = *pos_map.get(&local_blocks[idx].0)?;
                                out.push((pos, idx));
                            }
                        }
                    }
                    out.sort_unstable();
                    Some(out)
                })
                .flatten();
            let scheduled = scheduled?;
            if scheduled.len() == 1 {
                let (pos, idx) = scheduled[0];
                let slice = &local_blocks[idx].2;
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.drawables.splice(pos..pos, slice.iter().cloned());
                });
            } else if !scheduled.is_empty() {
                let total_added: usize = scheduled
                    .iter()
                    .map(|&(_, idx)| local_blocks[idx].2.len())
                    .sum();
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    let base = &artboard.drawables;
                    let mut merged = Vec::with_capacity(base.len() + total_added);
                    let mut cursor = 0usize;
                    let mut inserted = 0usize;
                    for &(final_pos, idx) in &scheduled {
                        let slot = final_pos - inserted;
                        if slot > cursor {
                            merged.extend_from_slice(&base[cursor..slot]);
                            cursor = slot;
                        }
                        merged.extend_from_slice(&local_blocks[idx].2);
                        inserted += local_blocks[idx].2.len();
                    }
                    if cursor < base.len() {
                        merged.extend_from_slice(&base[cursor..]);
                    }
                    artboard.drawables = merged;
                });
            }
            self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.drawable_order = Some(draw_state);
                }
            });
        }

        Some(())
    }

    /// Capture pre-drop slices before `apply_drops` detaches and retires them.
    /// Returns `false` if any precondition fails (caller falls back to full
    /// rebuild).
    pub(super) fn before_drops(&mut self, plan: &Plan) -> bool {
        if plan.drops.is_empty() {
            return true;
        }
        #[cfg(test)]
        let t_start = batch_timing_now();

        for obj in &plan.dropped {
            if !self.drop_advancing && obj.with(|o| o.is_advancing_component()).unwrap_or(false) {
                self.drop_advancing = true;
            }
            if !self.drop_prop_transitions
                && obj.is_type_of(crate::property_transition::PropertyTransition::TYPE_KEY)
            {
                self.drop_prop_transitions = true;
            }
            if !self.drop_host_consumers
                && crate::source::data_bind::host_data_context_consumer::HostDataContextConsumer::from(obj).is_some()
            {
                self.drop_host_consumers = true;
            }
            if !self.drop_has_drawable
                && (is_authored_drawable(&self.root, obj) || layout_needs_proxy(obj))
            {
                self.drop_has_drawable = true;
            }
        }

        let dep_ranges = self
            .root
            .with_downcast::<Artboard, _>(|artboard| {
                let dep_state = artboard.command_tree.as_deref()?.dep_order.as_ref()?;
                let mut ranges = Vec::new();
                for top in &plan.drops {
                    let parent = component_parent(top)?;
                    let occ = ComponentOccurrenceHandle::Authored(top.clone());
                    if let Some(&len) = dep_state.subtree_sizes.get(&occ) {
                        let start = dep_state.dep_pos(&self.root, top)?;
                        ranges.push((start, start + len, parent));
                    }
                }
                ranges.sort_unstable_by_key(|r| r.0);
                if !ranges.windows(2).all(|w| w[0].1 <= w[1].0) {
                    return None;
                }
                Some(ranges)
            })
            .flatten();
        let Some(dep_ranges) = dep_ranges else {
            return false;
        };
        self.drop_dep_ranges = dep_ranges;

        if !self.drawables_css_sorted {
            let draw_ranges = self
                .root
                .with_downcast::<Artboard, _>(|artboard| {
                    let tree = artboard.command_tree.as_deref()?;
                    let PreorderTrack::Strict(preorder) = &tree.preorder else {
                        return None;
                    };
                    let draw_state = tree.drawable_order.as_ref()?;
                    let mut ranges = Vec::new();
                    for top in &plan.drops {
                        let parent = component_parent(top)?;
                        let len = *draw_state.subtree_sizes.get(top)?;
                        if len > 0 {
                            let start = draw_state.draw_pos(&self.root, top, preorder)?;
                            ranges.push((start, start + len, parent));
                        }
                    }
                    ranges.sort_unstable_by_key(|r| r.0);
                    if !ranges.windows(2).all(|w| w[0].1 <= w[1].0) {
                        return None;
                    }
                    Some(ranges)
                })
                .flatten();
            let Some(draw_ranges) = draw_ranges else {
                return false;
            };
            self.drop_draw_ranges = draw_ranges;
        }

        // Remove dropped tops from their old parents' `dependents` and update
        // `ComponentGraph` parent edges before `apply_drops` removes children.
        let mut touched_parents: Vec<CoreHandle> = Vec::new();
        let mut seen_parents: HashSet<CoreHandle> = HashSet::new();
        for top in &plan.drops {
            if let Some(parent) = component_parent(top) {
                parent.with_mut(|object| {
                    if let Some(comp) = object.as_component_mut() {
                        comp.remove_dependent(top);
                    }
                });
                if seen_parents.insert(parent.clone()) {
                    touched_parents.push(parent);
                }
            }
        }
        for parent in &touched_parents {
            let deps = parent
                .with(|o| o.as_component().map(|c| c.dependents().to_vec()))
                .flatten()
                .unwrap_or_default();
            if let Some(parent_slot) = self
                .graph
                .slot_of_occurrence(&ComponentOccurrenceHandle::Authored(parent.clone()))
            {
                self.graph.update_node_dependents(parent_slot, &deps);
            }
        }

        #[cfg(test)]
        self.record_duration(t_start);
        true
    }

    /// Apply drop updates to `dependency_order`, `ComponentGraph`, `drawables`,
    /// and special lists right after `apply_drops`.
    pub(super) fn after_drops(&mut self, plan: &Plan) -> bool {
        if plan.drops.is_empty() {
            return true;
        }
        #[cfg(test)]
        let t_start = batch_timing_now();

        // 1. Drain dropped dependency slices descending and retire their slots.
        if !self.drop_dep_ranges.is_empty() {
            let mut dep_state = match self
                .root
                .with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.command_tree.as_deref_mut()?.dep_order.take()
                })
                .flatten()
            {
                Some(s) => s,
                None => return false,
            };
            let mut retired_slots: Vec<u32> = Vec::new();
            for &(start, end, ref parent) in self.drop_dep_ranges.iter().rev() {
                let len = end - start;
                dep_state.adjust_ancestors(&self.root, parent, -(len as isize));
                let drained_occs: Vec<ComponentOccurrenceHandle> = self
                    .root
                    .with_downcast_mut::<Artboard, _>(|artboard| {
                        artboard.dependency_order.drain(start..end).collect()
                    })
                    .unwrap_or_default();
                for occ in drained_occs {
                    dep_state.subtree_sizes.remove(&occ);
                }
                let drained_slots = self.graph.drain_walk_order(start, end);
                retired_slots.extend(drained_slots);
            }
            self.graph.retire_slots(&retired_slots);
            self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.dep_order = Some(dep_state);
                }
            });
        }

        // 2. Remove dropped drawables and proxies.
        if self.drawables_css_sorted {
            if self.drop_has_drawable {
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.drawables.retain(|entry| match entry {
                        RuntimeDrawableOccurrence::Authored(h) => !plan.dropped.contains(h),
                        RuntimeDrawableOccurrence::RuntimeProxy(proxy) => {
                            !plan.dropped.contains(&proxy.borrow().owner_handle())
                        }
                    });
                });
            }
        } else {
            let mut draw_state = match self
                .root
                .with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.command_tree.as_deref_mut()?.drawable_order.take()
                })
                .flatten()
            {
                Some(s) => s,
                None => return false,
            };
            for &(start, end, ref parent) in self.drop_draw_ranges.iter().rev() {
                let len = end - start;
                draw_state.adjust_ancestors(&self.root, parent, -(len as isize));
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.drawables.drain(start..end);
                });
            }
            for obj in &plan.dropped {
                draw_state.subtree_sizes.remove(obj);
            }
            self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.drawable_order = Some(draw_state);
                }
            });
        }

        // 3. Filter advancing components, property transitions, and host
        //    data context consumers only if needed.
        if self.drop_advancing || self.drop_prop_transitions || self.drop_host_consumers {
            self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                if self.drop_advancing {
                    Rc::make_mut(&mut artboard.advancing_components)
                        .retain(|c| !plan.dropped.contains(c.owner()));
                }
                if self.drop_prop_transitions {
                    artboard
                        .property_transitions
                        .retain(|h| !plan.dropped.contains(h));
                }
                if self.drop_host_consumers {
                    Rc::make_mut(&mut artboard.host_data_context_consumers)
                        .retain(|c| !plan.dropped.contains(c.owner()));
                }
            });
        }

        #[cfg(test)]
        self.record_duration(t_start);
        true
    }

    /// Capture pre-move dependency and drawable slices before `apply_moves`
    /// mutates `children` and `object_order`.
    pub(super) fn before_moves(&mut self, plan: &Plan) -> bool {
        if plan.moves.is_empty() {
            return true;
        }
        #[cfg(test)]
        let t_start = batch_timing_now();

        self.move_old_parents = Vec::with_capacity(plan.moves.len());
        let mut by_old_parent: HashMap<CoreHandle, Vec<usize>> = HashMap::new();
        for (idx, planned) in plan.moves.iter().enumerate() {
            let Some(old_p) = component_parent(&planned.element) else {
                return false;
            };
            by_old_parent.entry(old_p.clone()).or_default().push(idx);
            self.move_old_parents.push(old_p);
        }

        let dep_ok = self
            .root
            .with_downcast::<Artboard, _>(|artboard| {
                let dep_state = artboard.command_tree.as_deref()?.dep_order.as_ref()?;
                for (old_p, group) in &by_old_parent {
                    if group.len() <= 4 {
                        for &idx in group {
                            let el = &plan.moves[idx].element;
                            let occ = ComponentOccurrenceHandle::Authored(el.clone());
                            if let Some(&len) = dep_state.subtree_sizes.get(&occ) {
                                let start = dep_state.dep_pos(&self.root, el)?;
                                self.move_dep_indices.push(idx);
                                self.move_dep_old_starts.push(start);
                                self.move_dep_old_lens.push(len);
                            }
                        }
                    } else {
                        let pos_map = dep_state.child_dep_positions(&self.root, old_p)?;
                        for &idx in group {
                            let el = &plan.moves[idx].element;
                            let occ = ComponentOccurrenceHandle::Authored(el.clone());
                            if let Some(&len) = dep_state.subtree_sizes.get(&occ) {
                                let start = *pos_map.get(&occ)?;
                                self.move_dep_indices.push(idx);
                                self.move_dep_old_starts.push(start);
                                self.move_dep_old_lens.push(len);
                            }
                        }
                    }
                }
                Some(())
            })
            .flatten()
            .is_some();
        if !dep_ok {
            return false;
        }

        if !self.drawables_css_sorted {
            let draw_ok = self
                .root
                .with_downcast::<Artboard, _>(|artboard| {
                    let tree = artboard.command_tree.as_deref()?;
                    let PreorderTrack::Strict(preorder) = &tree.preorder else {
                        return None;
                    };
                    let draw_state = tree.drawable_order.as_ref()?;
                    for (old_p, group) in &by_old_parent {
                        if group.len() <= 4 {
                            for &idx in group {
                                let el = &plan.moves[idx].element;
                                let len = *draw_state.subtree_sizes.get(el)?;
                                if len > 0 {
                                    let start = draw_state.draw_pos(&self.root, el, preorder)?;
                                    self.move_draw_indices.push(idx);
                                    self.move_draw_old_starts.push(start);
                                    self.move_draw_old_lens.push(len);
                                }
                            }
                        } else {
                            let pos_map =
                                draw_state.child_draw_positions(&self.root, old_p, preorder)?;
                            for &idx in group {
                                let el = &plan.moves[idx].element;
                                let len = *draw_state.subtree_sizes.get(el)?;
                                if len > 0 {
                                    let start = *pos_map.get(el)?;
                                    self.move_draw_indices.push(idx);
                                    self.move_draw_old_starts.push(start);
                                    self.move_draw_old_lens.push(len);
                                }
                            }
                        }
                    }
                    Some(())
                })
                .flatten()
                .is_some();
            if !draw_ok {
                return false;
            }
        }

        #[cfg(test)]
        self.record_duration(t_start);
        true
    }

    /// Update `dependents`, `dependency_order`, `ComponentGraph`, `drawables`,
    /// and cross-parent cascades right after `apply_moves`.
    pub(super) fn after_moves(&mut self, plan: &Plan) -> bool {
        if plan.moves.is_empty() {
            return true;
        }
        #[cfg(test)]
        let t_start = batch_timing_now();

        // Confirm `apply_moves` kept `PreorderTrack::Strict`.
        let style_pos_copy: HashMap<CoreHandle, usize> = match self
            .root
            .with_downcast::<Artboard, _>(|artboard| {
                let PreorderTrack::Strict(pre) = &artboard.command_tree.as_deref()?.preorder else {
                    return None;
                };
                Some(pre.style_order_pos.clone())
            })
            .flatten()
        {
            Some(m) => m,
            None => return false,
        };

        // 1. Update `dependents`, `DepOrderState::subtree_sizes`, `dependency_order`,
        //    and `ComponentGraph::walk_order`.
        if !self.move_dep_indices.is_empty() {
            let mut dep_state = match self
                .root
                .with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.command_tree.as_deref_mut()?.dep_order.take()
                })
                .flatten()
            {
                Some(s) => s,
                None => return false,
            };

            let mut touched_parents: Vec<CoreHandle> = Vec::new();
            let mut seen_parents: HashSet<CoreHandle> = HashSet::new();
            let mut by_new_parent: HashMap<CoreHandle, Vec<usize>> = HashMap::new();
            for (pos_i, &move_idx) in self.move_dep_indices.iter().enumerate() {
                let planned = &plan.moves[move_idx];
                let old_p = &self.move_old_parents[move_idx];
                let new_p = &self.move_new_parents[move_idx];
                if seen_parents.insert(old_p.clone()) {
                    touched_parents.push(old_p.clone());
                }
                if seen_parents.insert(new_p.clone()) {
                    touched_parents.push(new_p.clone());
                }
                if old_p != new_p {
                    let len = self.move_dep_old_lens[pos_i] as isize;
                    old_p.with_mut(|o| {
                        if let Some(c) = o.as_component_mut() {
                            c.remove_dependent(&planned.element);
                        }
                    });
                    new_p.with_mut(|o| {
                        if let Some(c) = o.as_component_mut() {
                            c.add_dependent(planned.element.clone());
                        }
                    });
                    dep_state.adjust_ancestors(&self.root, old_p, -len);
                    dep_state.adjust_ancestors(&self.root, new_p, len);
                }
                by_new_parent.entry(new_p.clone()).or_default().push(pos_i);
            }

            // Detect exact 2-way same-parent swap to avoid building an
            // O(children) rank HashMap for `sync_parent_dependents`.
            let swapped_pair = if self.move_dep_indices.len() == 2
                && touched_parents.len() == 1
                && self.move_old_parents[self.move_dep_indices[0]]
                    == self.move_new_parents[self.move_dep_indices[0]]
                && self.move_old_parents[self.move_dep_indices[1]]
                    == self.move_new_parents[self.move_dep_indices[1]]
            {
                let a = &plan.moves[self.move_dep_indices[0]].element;
                let b = &plan.moves[self.move_dep_indices[1]].element;
                // Verify `a` and `b` swapped exact positions in `children_of(parent)`
                // by checking whether their old positions in `dependents` match the
                // swapped new positions in `order_children`.
                let parent = &touched_parents[0];
                let kids = unique_children_of(parent);
                let occ_a = ComponentOccurrenceHandle::Authored(a.clone());
                let occ_b = ComponentOccurrenceHandle::Authored(b.clone());
                let is_exact_swap = parent
                    .with(|o| {
                        let deps = o.as_component()?.dependents();
                        let old_ia = deps.iter().position(|d| d == &occ_a)?;
                        let old_ib = deps.iter().position(|d| d == &occ_b)?;
                        // Check neighbors in `kids` around `a` and `b`.
                        let new_ka = kids.iter().position(|c| c == a)?;
                        let new_kb = kids.iter().position(|c| c == b)?;
                        // If swapping `a` and `b` in `deps` puts `a` at `old_ib` and
                        // `b` at `old_ia`, verify that `deps[old_ib - 1]` / `deps[old_ib + 1]`
                        // still bracket `new_ka` in `kids`, and likewise for `new_kb`.
                        let style_k = style_pos_copy.get(parent).copied().unwrap_or(0);
                        let kid_rank = |k_idx: usize| -> usize {
                            if style_k == 0 || k_idx > style_k {
                                k_idx
                            } else if k_idx == 0 {
                                style_k
                            } else {
                                k_idx - 1
                            }
                        };
                        let dep_rank = |dep_idx: usize| -> Option<usize> {
                            let h = deps[dep_idx].authored()?;
                            let k = kids.iter().position(|c| c == h)?;
                            Some(kid_rank(k))
                        };
                        let ra = kid_rank(new_ka);
                        let rb = kid_rank(new_kb);
                        let fits = |slot: usize, r: usize| -> bool {
                            let left_ok = slot == 0 || dep_rank(slot - 1).is_some_and(|lr| lr < r);
                            let right_ok = slot + 1 >= deps.len()
                                || dep_rank(slot + 1).is_some_and(|rr| r < rr);
                            left_ok && right_ok
                        };
                        // If `old_ia` and `old_ib` are adjacent, handle the direct swap check.
                        if old_ia.abs_diff(old_ib) == 1 {
                            let lo = old_ia.min(old_ib);
                            let hi = old_ia.max(old_ib);
                            let (r_lo, r_hi) = if old_ia < old_ib { (rb, ra) } else { (ra, rb) };
                            let left_ok = lo == 0 || dep_rank(lo - 1).is_some_and(|lr| lr < r_lo);
                            let right_ok = hi + 1 >= deps.len()
                                || dep_rank(hi + 1).is_some_and(|rr| r_hi < rr);
                            Some(r_lo < r_hi && left_ok && right_ok)
                        } else {
                            Some(fits(old_ib, ra) && fits(old_ia, rb))
                        }
                    })
                    .flatten()
                    .unwrap_or(false);
                is_exact_swap.then_some((a, b))
            } else {
                None
            };

            let temp_pre = PreorderState {
                subtree_sizes: HashMap::new(),
                style_order_pos: style_pos_copy,
                trailing_count: HashMap::new(),
                tree_len: 0,
            };
            for parent in &touched_parents {
                let updated_deps = sync_parent_dependents(parent, &temp_pre, swapped_pair);
                if let Some(parent_slot) = self
                    .graph
                    .slot_of_occurrence(&ComponentOccurrenceHandle::Authored(parent.clone()))
                {
                    self.graph
                        .update_node_dependents(parent_slot, &updated_deps);
                }
            }

            let mut final_dep_pos: Vec<usize> = vec![0; self.move_dep_indices.len()];
            for (new_p, group) in &by_new_parent {
                if group.len() <= 4 {
                    for &pos_i in group {
                        let el = &plan.moves[self.move_dep_indices[pos_i]].element;
                        let Some(pos) = dep_state.dep_pos(&self.root, el) else {
                            return false;
                        };
                        final_dep_pos[pos_i] = pos;
                    }
                } else {
                    let Some(pos_map) = dep_state.child_dep_positions(&self.root, new_p) else {
                        return false;
                    };
                    for &pos_i in group {
                        let el = &plan.moves[self.move_dep_indices[pos_i]].element;
                        let occ = ComponentOccurrenceHandle::Authored(el.clone());
                        let Some(&pos) = pos_map.get(&occ) else {
                            return false;
                        };
                        final_dep_pos[pos_i] = pos;
                    }
                }
            }

            self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                reorder_slices(
                    &mut artboard.dependency_order,
                    &self.move_dep_old_starts,
                    &self.move_dep_old_lens,
                    &final_dep_pos,
                );
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.dep_order = Some(dep_state);
                }
            });
            self.graph.with_walk_order_mut(|walk| {
                reorder_slices(
                    walk,
                    &self.move_dep_old_starts,
                    &self.move_dep_old_lens,
                    &final_dep_pos,
                );
            });
        }

        // 2. Update `artboard.drawables` (zero work when CSS-sorted!).
        if !self.drawables_css_sorted && !self.move_draw_indices.is_empty() {
            let mut draw_state = match self
                .root
                .with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard.command_tree.as_deref_mut()?.drawable_order.take()
                })
                .flatten()
            {
                Some(s) => s,
                None => return false,
            };
            let mut by_new_parent: HashMap<CoreHandle, Vec<usize>> = HashMap::new();
            for (pos_i, &move_idx) in self.move_draw_indices.iter().enumerate() {
                let old_p = &self.move_old_parents[move_idx];
                let new_p = &self.move_new_parents[move_idx];
                if old_p != new_p {
                    let len = self.move_draw_old_lens[pos_i] as isize;
                    draw_state.adjust_ancestors(&self.root, old_p, -len);
                    draw_state.adjust_ancestors(&self.root, new_p, len);
                }
                by_new_parent.entry(new_p.clone()).or_default().push(pos_i);
            }
            let final_draw_pos: Option<Vec<usize>> = self
                .root
                .with_downcast::<Artboard, _>(|artboard| {
                    let PreorderTrack::Strict(preorder) =
                        &artboard.command_tree.as_deref()?.preorder
                    else {
                        return None;
                    };
                    let mut out = vec![0usize; self.move_draw_indices.len()];
                    for (new_p, group) in &by_new_parent {
                        if group.len() <= 4 {
                            for &pos_i in group {
                                let el = &plan.moves[self.move_draw_indices[pos_i]].element;
                                out[pos_i] = draw_state.draw_pos(&self.root, el, preorder)?;
                            }
                        } else {
                            let pos_map =
                                draw_state.child_draw_positions(&self.root, new_p, preorder)?;
                            for &pos_i in group {
                                let el = &plan.moves[self.move_draw_indices[pos_i]].element;
                                out[pos_i] = *pos_map.get(el)?;
                            }
                        }
                    }
                    Some(out)
                })
                .flatten();
            let Some(final_draw_pos) = final_draw_pos else {
                return false;
            };
            self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                reorder_slices(
                    &mut artboard.drawables,
                    &self.move_draw_old_starts,
                    &self.move_draw_old_lens,
                    &final_draw_pos,
                );
                if let Some(tree) = artboard.command_tree.as_deref_mut() {
                    tree.drawable_order = Some(draw_state);
                }
            });
        }

        // 3. Cross-parent cascades and ComponentGraph refresh (zero work for
        //    same-parent reorders!).
        for (idx, planned) in plan.moves.iter().enumerate() {
            let new_p = &self.move_new_parents[idx];
            if &self.move_old_parents[idx] != new_p {
                collapse_subtree(&planned.element, new_p);
                crate::css_layout::visibility::resolve_subtree(&planned.element);
                cascade_layout_style_subtree(&planned.element);
                self.graph
                    .refresh_moved_subtree(&self.root, &planned.element);
            }
        }

        #[cfg(test)]
        self.record_duration(t_start);
        true
    }

    /// Record pre-set `needs_drawable_proxy` for any `LayoutComponent::clip`
    /// set before `set_existing` runs.
    pub(super) fn before_sets(&mut self, plan: &Plan) {
        for set in &plan.sets {
            if set.class == SetClass::Tree && set.property == LayoutComponentBase::CLIP_PROPERTY_KEY
            {
                self.clip_had_proxy_before
                    .push((set.object.clone(), layout_needs_proxy(&set.object)));
            }
        }
    }

    /// Finish incremental derived-list updates where `rebuild_derived_lists`
    /// would run: apply Tree set side effects, check `owes_build` on created
    /// and set objects only, and mark dirty bits.
    pub(super) fn finish(&mut self, plan: &Plan) -> bool {
        #[cfg(test)]
        let t_start = batch_timing_now();

        // 1. Handle allowed `SetClass::Tree` sets.
        for (target, had_proxy) in &self.clip_had_proxy_before {
            let needs_proxy = layout_needs_proxy(target);
            if *had_proxy == needs_proxy {
                continue;
            }
            if self.drawables_css_sorted {
                if needs_proxy {
                    if let Some(proxy) = layout_proxy_for(target) {
                        self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                            artboard.drawables.push(proxy);
                        });
                    }
                } else {
                    self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                        artboard
                            .drawables
                            .retain(|entry| !drawable_matches_proxy(entry, target));
                    });
                }
            } else {
                let mut draw_state = match self
                    .root
                    .with_downcast_mut::<Artboard, _>(|artboard| {
                        artboard.command_tree.as_deref_mut()?.drawable_order.take()
                    })
                    .flatten()
                {
                    Some(s) => s,
                    None => return false,
                };
                let target_pos = self
                    .root
                    .with_downcast::<Artboard, _>(|artboard| {
                        let PreorderTrack::Strict(preorder) =
                            &artboard.command_tree.as_deref()?.preorder
                        else {
                            return None;
                        };
                        let start = draw_state.draw_pos(&self.root, target, preorder)?;
                        let len = *draw_state.subtree_sizes.get(target)?;
                        Some((start, len))
                    })
                    .flatten();
                let Some((start, len)) = target_pos else {
                    return false;
                };
                if needs_proxy {
                    if let Some(proxy) = layout_proxy_for(target) {
                        let insert_at = start + len;
                        self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                            artboard.drawables.insert(insert_at, proxy);
                        });
                        draw_state.adjust_ancestors(&self.root, target, 1);
                    }
                } else if len > 0 {
                    let remove_at = start + len - 1;
                    self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                        if artboard
                            .drawables
                            .get(remove_at)
                            .is_some_and(|e| drawable_matches_proxy(e, target))
                        {
                            artboard.drawables.remove(remove_at);
                        }
                    });
                    draw_state.adjust_ancestors(&self.root, target, -1);
                }
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    if let Some(tree) = artboard.command_tree.as_deref_mut() {
                        tree.drawable_order = Some(draw_state);
                    }
                });
            }
        }

        for set in &plan.sets {
            if set.class == SetClass::Tree
                && matches!(
                    set.property,
                    LayoutComponentStyleBase::ANIMATION_STYLE_TYPE_PROPERTY_KEY
                        | LayoutComponentStyleBase::INTERPOLATION_TYPE_PROPERTY_KEY
                )
                && let Some(owner_box) = component_parent(&set.object)
            {
                Artboard::cascade_layout_style_for(&owner_box);
            }
        }

        // 2. `owes_build` check on created objects and touched set targets only
        //    (and their parent paint/shape when a paint or path was set).
        let check_owes = |object: &CoreHandle| {
            if crate::mechanical_port::source::shapes::path::Path::owes_build_occurrence(object) {
                ComponentOccurrenceHandle::Authored(object.clone())
                    .add_dirt(ComponentDirt::PATH, false);
            }
            if let Some(composer) =
                crate::mechanical_port::source::shapes::shape::Shape::composer_owing_build_occurrence(
                    object,
                )
            {
                composer.add_dirt(ComponentDirt::PATH, false);
            }
            let owes_effects = object
                .with(|object| {
                    object
                        .as_shape_paint()
                        .is_some_and(|paint| paint.owes_effects())
                })
                .unwrap_or(false);
            if owes_effects {
                ComponentOccurrenceHandle::Authored(object.clone())
                    .add_dirt(ComponentDirt::PATH, false);
            }
        };
        for created in &plan.creates {
            if let Some(handle) = created.handle.as_ref() {
                check_owes(handle);
            }
        }
        for set in &plan.sets {
            check_owes(&set.object);
            if let Some(parent) = component_parent(&set.object) {
                check_owes(&parent);
                if let Some(grand) = component_parent(&parent) {
                    check_owes(&grand);
                }
            }
        }

        // 3. Mark dirty bits matching `rebuild_derived_lists`.
        self.root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.recipe_state.set(RecipeState::Unusable);
            if self.had_structural_change {
                artboard.dirty_state.collapse_changed();
            }
            artboard.dirty_state.mark_components_dirty();
            artboard.dirty_state.mark_css_draw_order_dirty();
        });

        #[cfg(any(test, feature = "testing"))]
        {
            Artboard::count_rebuild();
            count_incremental_rebuild();
        }
        #[cfg(test)]
        self.record_duration(t_start);
        true
    }
}
