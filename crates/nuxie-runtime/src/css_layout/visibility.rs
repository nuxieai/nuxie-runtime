//! CSS `visibility: hidden` (docs/CSS_LAYOUT.md, 4.7): `LayoutCssStyle`'s
//! `visibility` (keys::VISIBILITY). A hidden element keeps its place in
//! layout, which never reads the key, but it is not drawn, not hit and not
//! read.
//!
//! The value inherits, as CSS's does: an element's value is its own
//! record's, and an element with no record takes its parent's; the root is
//! visible. Each drawable keeps the value it resolves to as one bit
//! (`Drawable::is_hidden_in_place`), which `Drawable::is_hidden`, the one
//! answer to whether a drawable is shown, reads. This module resolves that
//! bit for a subtree: when a record loads hidden, when a record's value is
//! written, when a batch writes a drawable's own hidden flag, and when a
//! batch rebuilds the tree.
//!
//! Unlike `display: none`, which collapses, nothing here adds dirt that
//! stops update, layout or advance: a hidden element goes on moving, so it
//! shows again where it would be.
//!
//! Upstream has no such state: its hidden flag is not inherited and not
//! keyable, and collapse also leaves layout and stops advance.
use super::{keys, record::LayoutCssStyle};
use crate::source::{
    artboard_component_list::ArtboardComponentList,
    core::CoreHandle,
    generated::{
        artboard_component_list_base::ArtboardComponentListBase,
        nested_artboard_base::NestedArtboardBase, semantic::semantic_data_base::SemanticDataBase,
    },
    nested_artboard::NestedArtboard,
    semantic::semantic_data::SemanticData,
};

fn children_of(node: &CoreHandle) -> Vec<CoreHandle> {
    node.with(|object| {
        object
            .as_container_component()
            .map(|container| container.children().to_vec())
    })
    .flatten()
    .unwrap_or_default()
}

/// `node`'s own `visibility: hidden`, when one of its children is its
/// record.
fn own_value(children: &[CoreHandle]) -> Option<bool> {
    let record = super::record::find_in(children)?;
    record.with_downcast::<LayoutCssStyle, _>(|record| record.values().visibility_hidden())
}

/// Resolves the bit for `owner`, whose value is `hidden`, and everything
/// under it: each element below takes its own record's value or its
/// parent's. `owner`'s own record is not read, so its record may call this
/// while it is borrowed. Answers whether any drawable's bit changed, and
/// tells what changed: the artboard redraws, a box rebuilds the paths a
/// hidden box doesn't keep, and the reading order hears of every node whose
/// owner was shown or hidden.
pub(crate) fn resolve(owner: &CoreHandle, hidden: bool) -> bool {
    let mut changed = false;
    let mut stack = vec![(owner.clone(), hidden)];
    while let Some((node, hidden)) = stack.pop() {
        let (is_drawable, flipped) = node
            .with_mut(|object| match object.as_drawable_mut() {
                Some(drawable) => (true, drawable.set_hidden_in_place(hidden)),
                None => (false, false),
            })
            .unwrap_or((false, false));
        if flipped {
            changed = true;
            shown_or_hidden(&node);
        }
        let children = children_of(&node);
        for child in children.iter().rev() {
            // A CSS record is not an element, and it may be the caller.
            if child.is_type_of(keys::LAYOUT_CSS_STYLE) {
                continue;
            }
            if child.is_type_of(SemanticDataBase::TYPE_KEY) {
                // A node is read when its owner is: a drawable answers for
                // itself, and a group's answer is passed in.
                let owner_in_place = !is_drawable && hidden;
                child.with_downcast_mut::<SemanticData, _>(|data| {
                    data.owner_visibility_resolved(owner_in_place)
                });
                continue;
            }
            let own = own_value(&children_of(child));
            stack.push((child.clone(), own.unwrap_or(hidden)));
        }
    }
    if changed {
        super::record::mark_drawn_changed(owner);
    }
    changed
}

/// Whether `node`, which need not be drawable (a plain group keeps no
/// bit), is at `visibility: hidden`: its own record's value, else the
/// nearest drawable's resolved bit or record above it; the root is
/// visible. Focus asks it of a group, as the draw asks a drawable's bit.
pub(crate) fn is_hidden_in_place(node: &CoreHandle) -> bool {
    let mut current = Some(node.clone());
    while let Some(node) = current {
        if let Some(bit) = node
            .with(|object| {
                object
                    .as_drawable()
                    .map(|drawable| drawable.is_hidden_in_place())
            })
            .flatten()
        {
            return bit;
        }
        if let Some(own) = own_value(&children_of(&node)) {
            return own;
        }
        current = node
            .with(|object| {
                object
                    .as_component()
                    .and_then(|component| component.parent_handle())
            })
            .flatten();
    }
    false
}

/// Resolves every element of `root`'s tree, as a batch leaves it: the root
/// takes its own record's value, or visible.
pub(crate) fn resolve_tree(root: &CoreHandle) {
    let hidden = own_value(&children_of(root)).unwrap_or(false);
    resolve(root, hidden);
}

/// Resolves `node` and its descendants against `node`'s inherited visibility
/// from its current parent (UNIV-8216).
pub(crate) fn resolve_subtree(node: &CoreHandle) {
    let parent = node
        .with(|object| {
            object
                .as_component()
                .and_then(|component| component.parent_handle())
        })
        .flatten();
    if node.is_type_of(SemanticDataBase::TYPE_KEY) {
        if let Some(parent) = parent {
            let parent_is_drawable = parent
                .with(|object| object.as_drawable().is_some())
                .unwrap_or(false);
            let owner_in_place = !parent_is_drawable && is_hidden_in_place(&parent);
            node.with_downcast_mut::<SemanticData, _>(|data| {
                data.owner_visibility_resolved(owner_in_place)
            });
        }
        return;
    }
    if node.is_type_of(keys::LAYOUT_CSS_STYLE) {
        if let Some(parent) = parent {
            resolve_subtree(&parent);
        }
        return;
    }
    let inherited = parent.is_some_and(|parent| is_hidden_in_place(&parent));
    let hidden = own_value(&children_of(node)).unwrap_or(inherited);
    resolve(node, hidden);
}

/// A drawable's own hidden flag (`drawableFlags`) was written by a batch's
/// set (UNIV-7695, `Artboard::value_set_reaches`): what reads whether it is
/// shown and keeps what it found hears of it, as for its bit: a box builds
/// again the paths it skipped while hidden, a nested artboard or a list
/// tells what it holds, and each semantic record under it takes its
/// owner's answer again (`SemanticData::owner_visibility_resolved`), as
/// the rebuild's `resolve_tree` gave it.
pub(crate) fn hidden_flag_written(node: &CoreHandle) {
    shown_or_hidden(node);
    resolve(node, is_hidden_in_place(node));
}

/// A drawable's bit changed: what it drew is rebuilt or re-read.
fn shown_or_hidden(node: &CoreHandle) {
    use crate::source::{
        generated::layout_component_base::LayoutComponentBase, layout_component::LayoutComponent,
    };
    // A box builds its paint paths again when it is shown or hidden. Its
    // render path keeps updating while it is hidden, since its clip still
    // cuts what it holds (`LayoutComponent::keeps_scope_hidden`).
    if node.is_type_of(LayoutComponentBase::TYPE_KEY) {
        LayoutComponent::css_paint_changed_occurrence(node);
    }
    // What a nested artboard or a list's rows hold is read through the
    // host's boundary (`SemanticManager::is_hidden_node`).
    if node.is_type_of(NestedArtboardBase::TYPE_KEY) {
        NestedArtboard::collapse_after_super_occurrence(node, false);
    } else if node.is_type_of(ArtboardComponentListBase::TYPE_KEY) {
        ArtboardComponentList::for_each_realized_occurrence(node, |_, row| {
            row.sync_semantic_boundary()
        });
    }
}
