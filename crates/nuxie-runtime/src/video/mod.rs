//! Nuxie-owned video scene objects. Rive's generated owners remain unchanged.
#[cfg(feature = "legacy-runtime")]
pub mod admission;
pub mod captions;
#[cfg(feature = "legacy-runtime")]
mod objects;
pub mod playback;
pub mod properties;
pub mod readiness;
pub mod resources;
#[cfg(feature = "legacy-runtime")]
pub mod sync;
#[cfg(feature = "legacy-runtime")]
pub mod visibility;
#[cfg(feature = "legacy-runtime")]
pub use objects::{Video, VideoAsset};

/// The hidden `Video` occurrence owned by `handle` when `handle` is a live
/// `ScriptInputVideo`, or `None` otherwise.
#[cfg(feature = "legacy-runtime")]
pub fn script_input_video_playback(
    handle: &crate::source::core::CoreHandle,
) -> Option<crate::source::core::CoreHandle> {
    handle
        .with_downcast::<crate::script_input_media::ScriptInputVideo, _>(|input| {
            input.playback_video()
        })
        .flatten()
}

/// Monotonic per-thread counter bumped whenever a hidden `Video` owned by a
/// `ScriptInputVideo` or a command-created `Video` is created or disposed.
#[cfg(feature = "legacy-runtime")]
pub fn hidden_video_revision() -> u64 {
    crate::script_input_media::hidden_video_revision()
}

/// Whether `handle` is inside a row subtree currently put to sleep by
/// `Command::Sleep` in its own artboard or any enclosing mounted artboard.
#[cfg(feature = "legacy-runtime")]
pub fn is_within_sleeping(handle: &crate::source::core::CoreHandle) -> bool {
    crate::source::layout_component::LayoutComponent::is_within_sleeping(handle)
}

/// Whether `artboard` is mounted inside a sleeping row subtree in any
/// enclosing artboard.
#[cfg(feature = "legacy-runtime")]
pub fn board_is_within_sleeping(artboard: &crate::source::core::CoreHandle) -> bool {
    crate::source::layout_component::LayoutComponent::is_artboard_within_sleeping(artboard)
}

/// Every object in `objects` that sits inside a sleeping row subtree of
/// `artboard`, computed in O(1) when `artboard` has no sleeping roots and O(N)
/// memoized otherwise.
#[cfg(feature = "legacy-runtime")]
pub fn sleeping_objects_in_artboard(
    artboard: &crate::source::core::CoreHandle,
    objects: &[crate::source::core::CoreHandle],
) -> std::collections::HashSet<crate::source::core::CoreHandle> {
    crate::source::artboard::Artboard::collect_sleeping_objects(artboard, objects)
}

/// For a flat slice of mounted artboards, compute:
/// 1. Which boards sit inside a sleeping row subtree of any enclosing artboard,
///    memoized across host chains in O(B + N) total time (O(B) when no board
///    has sleeping roots).
/// 2. The per-board sleeping object sets already computed for boards that have
///    sleeping roots, so callers avoid recomputing them.
#[cfg(feature = "legacy-runtime")]
pub fn sleeping_boards_and_objects(
    boards: &[crate::source::core::CoreHandle],
) -> (
    std::collections::HashSet<crate::source::core::CoreHandle>,
    std::collections::HashMap<
        crate::source::core::CoreHandle,
        std::collections::HashSet<crate::source::core::CoreHandle>,
    >,
) {
    use crate::source::artboard::Artboard;
    use crate::source::core::CoreHandle;
    use std::collections::{HashMap, HashSet};

    let mut board_sleeping: HashMap<CoreHandle, bool> = HashMap::with_capacity(boards.len());
    let mut objects_cache: HashMap<CoreHandle, HashSet<CoreHandle>> = HashMap::new();
    let mut chain: Vec<(CoreHandle, CoreHandle, CoreHandle)> = Vec::new();
    let mut chain_set: HashSet<CoreHandle> = HashSet::new();

    for board in boards {
        if board_sleeping.contains_key(board) {
            continue;
        }
        chain.clear();
        let mut current = board.clone();
        let base_sleeping;
        loop {
            if let Some(&known) = board_sleeping.get(&current) {
                base_sleeping = known;
                break;
            }
            let Some(host) = current
                .artboard_dirty_handle()
                .and_then(|state| state.host())
            else {
                board_sleeping.insert(current, false);
                base_sleeping = false;
                break;
            };
            let Some(parent_board) = host
                .with(|object| object.as_component().and_then(|c| c.artboard_handle()))
                .flatten()
            else {
                board_sleeping.insert(current, false);
                base_sleeping = false;
                break;
            };
            // Break cycles defensively if host ancestry ever looped.
            if parent_board == current || chain_set.contains(&parent_board) {
                board_sleeping.insert(current, false);
                base_sleeping = false;
                break;
            }
            chain_set.insert(current.clone());
            chain.push((current, host, parent_board.clone()));
            current = parent_board;
        }
        let mut ancestor_sleeping = base_sleeping;
        for (child_board, host, parent_board) in chain.drain(..).rev() {
            chain_set.remove(&child_board);
            let is_sleeping = if ancestor_sleeping {
                true
            } else if !Artboard::has_sleeping_handle(&parent_board) {
                false
            } else {
                let sleeping_in_parent =
                    objects_cache
                        .entry(parent_board.clone())
                        .or_insert_with(|| {
                            let live_objects: Vec<CoreHandle> = parent_board
                                .with_downcast::<Artboard, _>(|b| {
                                    b.objects().iter().flatten().cloned().collect()
                                })
                                .unwrap_or_default();
                            Artboard::collect_sleeping_objects(&parent_board, &live_objects)
                        });
                sleeping_in_parent.contains(&host)
            };
            board_sleeping.insert(child_board, is_sleeping);
            ancestor_sleeping = is_sleeping;
        }
    }

    let sleeping_boards: HashSet<CoreHandle> = board_sleeping
        .into_iter()
        .filter_map(|(board, sleeping)| sleeping.then_some(board))
        .collect();
    (sleeping_boards, objects_cache)
}

#[cfg(feature = "legacy-runtime")]
pub(crate) fn bump_video_revision() {
    crate::script_input_media::bump_hidden_video_revision();
}

/// Every live `Video` occurrence in `artboard`: authored `Video` scene objects
/// and hidden `Video` occurrences owned by live `ScriptInputVideo` inputs.
#[cfg(feature = "legacy-runtime")]
pub fn artboard_videos(
    artboard: &crate::source::core::CoreHandle,
) -> Vec<crate::source::core::CoreHandle> {
    if board_is_within_sleeping(artboard) {
        return Vec::new();
    }
    let Some(objects) = artboard.with_downcast::<crate::source::artboard::Artboard, _>(|b| {
        b.objects().iter().flatten().cloned().collect::<Vec<_>>()
    }) else {
        return Vec::new();
    };
    let sleeping = sleeping_objects_in_artboard(artboard, &objects);
    let mut videos = Vec::new();
    for handle in objects {
        if sleeping.contains(&handle) {
            continue;
        }
        if handle.is_type_of(Video::TYPE_KEY) {
            videos.push(handle);
        } else if let Some(hidden) = script_input_video_playback(&handle) {
            videos.push(hidden);
        }
    }
    videos
}
