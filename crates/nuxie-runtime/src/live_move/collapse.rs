use crate::source::generated::core_registry::CoreCapabilities;
use crate::{
    CoreHandle,
    source::{
        artboard_component_list::ArtboardComponentList, layout_component::LayoutComponent,
        nested_artboard::NestedArtboard,
    },
};
use anyhow::{Result, ensure};
#[derive(Default)]
pub(crate) struct RowState {
    pub(crate) collapsed: std::collections::HashSet<CoreHandle>,
    pub(crate) mask: Vec<u64>,
    pub(crate) active: Vec<i32>,
    pub(crate) pending_collapse: Option<bool>,
    /// The latest view-model change as of the list's last advance. A row
    /// asleep at that advance missed every change up to here.
    pub(crate) advanced_through: std::cell::Cell<u64>,
}
impl Drop for RowState {
    fn drop(&mut self) {
        #[cfg(feature = "test-support")]
        crate::hosted_scene::bookkeeping_allocation(0, false);
    }
}
impl ArtboardComponentList {
    pub(crate) fn take_live_move_collapse(&mut self) -> Option<bool> {
        self.live_move_rows
            .as_mut()
            .and_then(|s| s.pending_collapse.take())
    }
    pub(crate) fn live_move_collapse_enabled(&self) -> bool {
        self.live_move_rows.is_some()
    }
    /// Notes where an advance starts, for the rows it skips. Like upstream's
    /// collapsed-host mark (`inactiveChangeSequence`), but kept for the rows
    /// that sleep rather than set on the whole list, which keeps running.
    pub(crate) fn live_move_note_advance(&self) {
        if let Some(state) = self.live_move_rows.as_ref() {
            if !state.collapsed.is_empty() {
                state.advanced_through.set(
                    crate::source::viewmodel::viewmodel_instance_value::ViewModelInstanceValue::latest_change_sequence(),
                );
            }
        }
    }
    pub(crate) fn live_move_has_sleeping_rows(&self) -> bool {
        self.live_move_rows
            .as_ref()
            .is_some_and(|s| !s.collapsed.is_empty())
    }
    pub(crate) fn live_move_row_collapsed(&self, index: i32) -> bool {
        self.live_move_rows.as_ref().is_some_and(|s| {
            self.list_item(index)
                .is_some_and(|item| s.collapsed.contains(&item))
        })
    }
    pub(crate) fn live_move_collapsed_word(&self, word: usize) -> u64 {
        self.live_move_rows
            .as_ref()
            .and_then(|s| s.mask.get(word).copied())
            .unwrap_or(0)
    }
    pub(crate) fn live_move_rebuild_collapse_mask(&mut self) {
        // Nuxie: no temporary membership set or row walk for ordinary lists.
        if self.live_move_rows.is_none() {
            return;
        }
        let items = (0..self.artboard_count())
            .filter_map(|i| self.list_item(i as i32))
            .collect::<std::collections::HashSet<_>>();
        self.live_move_rows
            .as_mut()
            .unwrap()
            .collapsed
            .retain(|i| items.contains(i));
        let mut mask = Vec::new();
        let mut active = Vec::new();
        if self.live_move_has_sleeping_rows() {
            mask.resize(self.artboard_count().div_ceil(64), 0);
            for i in 0..self.artboard_count() {
                if self.live_move_row_collapsed(i as i32) {
                    mask[i / 64] |= 1 << (i % 64);
                } else {
                    active.push(i as i32);
                }
            }
        }
        let state = self.live_move_rows.as_mut().unwrap();
        state.mask = mask;
        state.active = active;
    }
}
/// Put row `index` of a page's list to sleep, or wake it: the root's
/// `screens` list, or a driver page's keyed list.
pub fn set_row_collapsed(list: &CoreHandle, index: i32, collapsed: bool) -> Result<()> {
    set_collapsed(list, collapsed, |_| Some(index))
}

/// Put the row mounted by `key` on a driver page's keyed list to sleep, or
/// wake it. A list that is not keyed, and a key not mounted, are refused
/// before anything runs: a driver's row operations commit once per round, so
/// the flush cannot mount one. The key's place is read after the flush, so
/// it names the row the list lays out now.
pub fn set_keyed_row_collapsed(list: &CoreHandle, key: &[u8], collapsed: bool) -> Result<()> {
    let mounted = list
        .with_downcast::<ArtboardComponentList, _>(|l| {
            ensure!(l.is_keyed(), "row sleep by key requires a keyed list");
            ensure!(l.keyed_row_index(key).is_some(), "row not found");
            Ok(())
        })
        .ok_or_else(|| anyhow::anyhow!("expected a list"))?;
    mounted?;
    set_collapsed(list, collapsed, |l| l.keyed_row_index(key))
}

/// The shared body: `find_row` finds the row's index in the flushed list,
/// None for a row the call does not name.
fn set_collapsed(
    list: &CoreHandle,
    collapsed: bool,
    find_row: impl FnOnce(&ArtboardComponentList) -> Option<i32>,
) -> Result<()> {
    let scene = crate::hosted_scene::scene_for_operation(list)
        .ok_or_else(|| anyhow::anyhow!("root is not a page"))?;
    ensure!(
        crate::hosted_scene::is_page_list(list),
        "row sleep requires the page's list"
    );
    // Apply list insertions, removals and moves before interpreting the row
    // index. This flush runs inside the caller's transaction, without playback.
    match list
        .with(|o| o.as_component().and_then(|c| c.artboard_handle()))
        .flatten()
        .and_then(|b| b.runtime_arena_owner())
    {
        Some(root) => super::LiveMoves::default().flush_membership(&root)?,
        None => scene.prepare()?,
    }
    let (index, row, parent, changed) = list
        .with_downcast_mut::<ArtboardComponentList, _>(|l| -> Result<_> {
            ensure!(
                !l.virtualization_enabled(),
                "cannot collapse a virtualised row"
            );
            let index = find_row(l).ok_or_else(|| anyhow::anyhow!("row not found"))?;
            let item = l
                .list_item(index)
                .ok_or_else(|| anyhow::anyhow!("row not found"))?;
            let state = l.live_move_rows.get_or_insert_with(|| {
                #[cfg(feature = "test-support")]
                crate::hosted_scene::bookkeeping_allocation(0, true);
                Box::default()
            });
            let changed = if collapsed {
                state.collapsed.insert(item)
            } else {
                state.collapsed.remove(&item)
            };
            if changed && !collapsed {
                // What the row slept through had its frames without it.
                let through = state.advanced_through.get();
                if let Some(row) = l.artboard_instance(index) {
                    row.with_artboard(|row| row.mark_own_inactive_through(through));
                }
            }
            if changed {
                l.live_move_rebuild_collapse_mask();
                crate::hosted_scene::membership_changed(l);
                l.reset_quiet_row(index as usize);
                l.invalidate_ordered_list_indices_cache();
                l.mark_host_transform_dirty();
            }
            Ok((
                index,
                l.artboard_instance(index),
                l.layout_parent_handle(),
                changed,
            ))
        })
        .ok_or_else(|| anyhow::anyhow!("expected a list"))??;
    if !changed {
        return Ok(());
    }
    if let Some(row) = row {
        let hidden = ArtboardComponentList::reconcile_row_collapse_occurrence(list, index, &row);
        if !hidden {
            // Settle the bindings dirt retained by upstream collapse at this
            // mutation boundary. No playback advance or semantic rebuild.
            row.update_data_binds(true);
        }
    }
    if let Some(parent) = parent {
        LayoutComponent::sync_layout_children_occurrence(&parent);
        LayoutComponent::mark_layout_style_dirty_occurrence(&parent);
    }
    // Sleep is a membership change. The plan reconciles it here, on every
    // path to this call, at this mutation boundary: its rows and its
    // validation, before any frame.
    scene.prepare()
}

/// The changes `instance` has missed where it is now: every inactive mark up
/// its hosts, and for a row asleep on the way, what its list advanced
/// through while it slept. A live move that carries the instance elsewhere
/// hands it this, so it doesn't take those changes at its new host.
pub(crate) fn missed_changes(instance: &crate::RuntimeArtboardInstanceHandle) -> u64 {
    let mut missed = 0;
    let mut board = Some(instance.clone());
    while let Some(current) = board {
        let Some((sequence, parent, host)) = current.with_artboard(|b| {
            b.host_change_context()
                .map(|(sequence, parent)| (sequence, parent, b.host()))
        }) else {
            break;
        };
        missed = missed.max(sequence);
        if let Some(host) = host {
            let asleep = host
                .with_downcast::<ArtboardComponentList, _>(|list| {
                    let index = list.index_of_artboard_instance(&current);
                    list.live_move_row_collapsed(index)
                        .then(|| {
                            list.live_move_rows
                                .as_ref()
                                .map(|s| s.advanced_through.get())
                        })
                        .flatten()
                })
                .flatten();
            missed = missed.max(asleep.unwrap_or(0));
        }
        board = parent.and_then(|parent| {
            parent
                .with(|o| o.as_artboard().map(|b| b.runtime_weak_handle().upgrade()))
                .flatten()
                .flatten()
        });
    }
    missed
}

/// Extend upstream list collapse only after the host opts into row sleep.
/// The root stays awake; virtual component collapse owns every content rule.
pub(crate) fn apply_row_collapse(row: &crate::RuntimeArtboardInstanceHandle, hidden: bool) {
    let children = row.with_artboard(|b| {
        b.as_container_component()
            .unwrap()
            .component_children()
            .to_vec()
    });
    let mut woke = false;
    for child in children {
        woke |= child.collapse(hidden) && !hidden;
    }
    if woke {
        // A row woken now was not drawn asleep: a driver write into it
        // lands at once (page_player/transition.rs).
        row.core_handle().with_mut(|o| {
            o.as_layout_component_mut()
                .map(crate::source::layout_component::LayoutComponent::mark_shown)
        });
    }
}
/// Our layer (UNIV-7604): for the root of a row whose list puts its rows to
/// sleep, the row and whether it sleeps, as `reconcile_row_collapse_occurrence`
/// reads it; `apply_row_collapse` passes that to the root's children. None for
/// any other root, whose children take its own collapse.
pub(crate) fn sleeping_row_of(
    board: &crate::source::artboard::Artboard,
) -> Option<(crate::RuntimeArtboardInstanceHandle, bool)> {
    let host = board.host()?;
    let row = board.runtime_weak_handle().upgrade()?;
    host.with(|o| {
        let list = o
            .as_registry_any()
            .downcast_ref::<ArtboardComponentList>()
            .filter(|list| list.live_move_collapse_enabled())?;
        let index = list.index_of_artboard_instance(&row);
        Some(effectively_hidden(o, Some(index)))
    })
    .flatten()
    .map(|hidden| (row, hidden))
}
/// The only feature visibility rule. `row` selects an item of `object` when it
/// is a list. At every artboard boundary, continue through its host and, for
/// a list host, that artboard's row identity. Root artboards stay uncollapsed.
/// Taking a borrowed object also supports upstream's direct &mut-self suffix.
pub(crate) fn effectively_hidden(
    object: &dyn crate::source::core::CoreObject,
    row: Option<i32>,
) -> bool {
    if object.component_is_collapsed() {
        return true;
    }
    if let Some(list) = object
        .as_registry_any()
        .downcast_ref::<ArtboardComponentList>()
    {
        if row.is_some_and(|i| list.live_move_row_collapsed(i)) {
            return true;
        }
    }
    if let Some(board) = object.as_artboard() {
        if let Some(host) = board.host() {
            let instance = board.runtime_weak_handle().upgrade();
            return host
                .with(|o| {
                    let index = o
                        .as_registry_any()
                        .downcast_ref::<ArtboardComponentList>()
                        .and_then(|list| {
                            instance
                                .as_ref()
                                .map(|b| list.index_of_artboard_instance(b))
                        });
                    effectively_hidden(o, index)
                })
                .unwrap_or(true);
        }
    }
    object
        .component_parent_handle()
        .is_some_and(|parent| parent.with(|o| effectively_hidden(o, None)).unwrap_or(true))
}
/// Use the native suffix on every attachment, even if the host bit did not change.
pub(crate) fn reconcile_slot_collapse(host: &CoreHandle) {
    let hidden = host.with(|o| effectively_hidden(o, None)).unwrap_or(true);
    NestedArtboard::collapse_after_super_occurrence(host, hidden);
    if let Some(unit) = host
        .with(|o| {
            o.as_nested_artboard()
                .and_then(NestedArtboard::artboard_instance_default)
        })
        .flatten()
    {
        reconcile_row_hosts(&unit);
    }
}
pub(crate) fn reconcile_row_hosts(board: &crate::RuntimeArtboardInstanceHandle) {
    for host in board.with_artboard(|b| b.nested_artboards().to_vec()) {
        reconcile_slot_collapse(&host);
    }
    for list in board.with_artboard(|b| b.artboard_component_lists().to_vec()) {
        let hidden = list.with(|o| effectively_hidden(o, None)).unwrap_or(true);
        ArtboardComponentList::collapse_after_super_occurrence(&list, hidden);
        let managed = list
            .with_downcast::<ArtboardComponentList, _>(|l| l.live_move_collapse_enabled())
            .unwrap_or(false);
        if !managed {
            ArtboardComponentList::for_each_realized_occurrence(&list, |_, row| {
                reconcile_row_hosts(&row);
            });
        }
    }
}
