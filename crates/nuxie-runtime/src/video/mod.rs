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
/// `Command::Sleep`.
pub fn is_within_sleeping(handle: &crate::source::core::CoreHandle) -> bool {
    crate::source::layout_component::LayoutComponent::is_within_sleeping_in_artboard(handle)
}

pub(crate) fn bump_video_revision() {
    crate::script_input_media::bump_hidden_video_revision();
}

/// Every live `Video` occurrence in `artboard`: authored `Video` scene objects
/// and hidden `Video` occurrences owned by live `ScriptInputVideo` inputs.
pub fn artboard_videos(
    artboard: &crate::source::core::CoreHandle,
) -> Vec<crate::source::core::CoreHandle> {
    let Some(objects) =
        artboard.with_downcast::<crate::source::artboard::Artboard, _>(|b| b.objects().to_vec())
    else {
        return Vec::new();
    };
    let mut videos = Vec::new();
    for handle in objects.into_iter().flatten() {
        if crate::source::layout_component::LayoutComponent::is_within_sleeping_in_artboard(&handle)
        {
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
