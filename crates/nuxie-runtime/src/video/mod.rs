//! Nuxie-owned video scene objects. Rive's generated owners remain unchanged.
pub mod admission;
pub mod captions;
mod objects;
pub mod playback;
pub mod properties;
pub mod readiness;
pub mod resources;
pub mod sync;
pub mod visibility;
pub use objects::{Video, VideoAsset};

/// The hidden `Video` occurrence owned by `handle` when `handle` is a live
/// `ScriptInputVideo`, or `None` otherwise.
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
pub fn hidden_video_revision() -> u64 {
    crate::script_input_media::hidden_video_revision()
}

/// Whether `handle` is inside a row subtree currently put to sleep by
/// `Command::Sleep` in its own artboard or any enclosing mounted artboard.
pub fn is_within_sleeping(handle: &crate::source::core::CoreHandle) -> bool {
    crate::source::layout_component::LayoutComponent::is_within_sleeping(handle)
}

/// Whether `artboard` is mounted inside a sleeping row subtree in any
/// enclosing artboard.
pub fn board_is_within_sleeping(artboard: &crate::source::core::CoreHandle) -> bool {
    crate::source::layout_component::LayoutComponent::is_artboard_within_sleeping(artboard)
}

/// Every object in `objects` that sits inside a sleeping row subtree of
/// `artboard`, computed in O(1) when `artboard` has no sleeping roots and O(N)
/// memoized otherwise.
pub fn sleeping_objects_in_artboard(
    artboard: &crate::source::core::CoreHandle,
    objects: &[crate::source::core::CoreHandle],
) -> std::collections::HashSet<crate::source::core::CoreHandle> {
    crate::source::artboard::Artboard::collect_sleeping_objects(artboard, objects)
}

pub(crate) fn bump_video_revision() {
    crate::script_input_media::bump_hidden_video_revision();
}

/// Every live `Video` occurrence in `artboard`: authored `Video` scene objects
/// and hidden `Video` occurrences owned by live `ScriptInputVideo` inputs.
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
