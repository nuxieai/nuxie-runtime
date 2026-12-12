//! Host-neutral media bridge. Platform decoders own A/V timing; this surface
//! routes their commands and observations through the live scene occurrence.
use super::*;
#[cfg(feature = "legacy-runtime")]
use nuxie::runtime::generated::core_registry::CoreCapabilities;
#[cfg(not(feature = "legacy-runtime"))]
use nuxie::video::playback::{Command, SuspensionReason};
#[cfg(feature = "legacy-runtime")]
use nuxie::video::{
    Video, VideoAsset,
    playback::{
        Command, DecoderAction, MediaEvent, PlaybackError, PlaybackEvent, PlaybackState,
        SuspensionReason,
    },
};

#[cfg(feature = "legacy-runtime")]
const MAX_VIDEO_SCENE_OBJECTS: usize = 65_536;
#[cfg(feature = "legacy-runtime")]
const FIRST_NESTED_VIDEO_ID: usize = 1 << 30;

#[cfg(feature = "legacy-runtime")]
#[derive(Default)]
pub(super) struct VideoOccurrences {
    legacy: LegacyVideoOccurrences,
    // Nuxie: the retained lookup and frame cache exist only for record files.
    live: Option<Box<LiveVideoOccurrences>>,
}
#[cfg(feature = "legacy-runtime")]
impl VideoOccurrences {
    #[cfg(test)]
    pub(super) fn has_live_bookkeeping(&self) -> bool {
        self.live.is_some()
    }
    fn collect(&mut self, root: &ArtboardInstance, step: u64) -> Result<Vec<LiveVideo>, NuxStatus> {
        if !nuxie::hosted_scene::enabled(&root.native_handle()) {
            return self.legacy.collect(root);
        }
        let live = self.live.get_or_insert_with(Box::default);
        live.refresh(root, step, &mut nuxie::hosted_scene::HostedIndex::default())?;
        Ok(live.cached.clone())
    }
    fn lookup(
        &mut self,
        root: &ArtboardInstance,
        step: u64,
        id: usize,
    ) -> Result<nuxie::CoreHandle, NuxStatus> {
        if !nuxie::hosted_scene::enabled(&root.native_handle()) {
            return self
                .legacy
                .collect(root)?
                .into_iter()
                .find(|v| v.id == id)
                .map(|v| v.handle)
                .ok_or(NuxStatus::NotFound);
        }
        let live = self.live.get_or_insert_with(Box::default);
        live.refresh(root, step, &mut nuxie::hosted_scene::HostedIndex::default())?;
        live.by_id
            .get(&id)
            .filter(|h| h.is_alive())
            .cloned()
            .ok_or(NuxStatus::NotFound)
    }
    fn is_active(&self, id: usize) -> bool {
        self.live
            .as_ref()
            .is_none_or(|live| live.active_ids.contains(&id))
    }
}
#[cfg(feature = "legacy-runtime")]
pub(super) struct LegacyVideoOccurrences {
    ids: std::collections::BTreeMap<(usize, usize, u64), usize>,
    next_id: usize,
}

#[cfg(feature = "legacy-runtime")]
impl Default for LegacyVideoOccurrences {
    fn default() -> Self {
        Self {
            ids: Default::default(),
            next_id: FIRST_NESTED_VIDEO_ID,
        }
    }
}

#[cfg(feature = "legacy-runtime")]
impl LegacyVideoOccurrences {
    fn collect(&mut self, root: &ArtboardInstance) -> Result<Vec<LiveVideo>, NuxStatus> {
        use std::collections::BTreeSet;
        let file = root.native_file();
        let sources = file.with_file(|file| {
            (0..file.artboard_count())
                .map(|index| file.artboard_handle(index))
                .collect::<Vec<_>>()
        });
        if nuxie::video::board_is_within_sleeping(&root.native_handle().core_handle()) {
            self.ids.clear();
            return Ok(Vec::new());
        }
        let mut pending = vec![(root.native_handle(), true)];
        let mut visited = BTreeSet::new();
        let mut live = BTreeSet::new();
        let mut output = Vec::new();
        let mut new_ids = std::collections::BTreeMap::new();
        let mut object_count = 0usize;
        while let Some((artboard, is_root)) = pending.pop() {
            if !visited.insert(artboard.core_handle().identity_key()) {
                continue;
            }
            if visited.len() > MAX_VIDEO_SCENE_OBJECTS {
                return Err(NuxStatus::LimitExceeded);
            }
            let source = artboard.with_artboard(|artboard| artboard.base.artboard_source_handle());
            let source_artboard_index = sources
                .iter()
                .position(|candidate| candidate.as_ref() == source.as_ref())
                .filter(|_| source.is_some())
                .ok_or(NuxStatus::RuntimeError)?;
            let objects = artboard.with_artboard(|artboard| artboard.objects().to_vec());
            object_count = object_count
                .checked_add(objects.len())
                .ok_or(NuxStatus::LimitExceeded)?;
            if object_count > MAX_VIDEO_SCENE_OBJECTS {
                return Err(NuxStatus::LimitExceeded);
            }
            let live_objects: Vec<nuxie::CoreHandle> = objects.iter().flatten().cloned().collect();
            let sleeping =
                nuxie::video::sleeping_objects_in_artboard(&artboard.core_handle(), &live_objects);
            for (source_component_id, handle) in objects.into_iter().enumerate() {
                let Some(handle) = handle else {
                    continue;
                };
                if sleeping.contains(&handle) {
                    continue;
                }
                if handle.is_type_of(Video::TYPE_KEY) {
                    let identity = handle.identity_key();
                    live.insert(identity);
                    let id = if is_root {
                        source_component_id
                    } else if let Some(id) =
                        self.ids.get(&identity).or_else(|| new_ids.get(&identity))
                    {
                        *id
                    } else {
                        let id = self.next_id;
                        self.next_id = id
                            .checked_add(1)
                            .filter(|next| *next <= i64::MAX as usize)
                            .ok_or(NuxStatus::LimitExceeded)?;
                        new_ids.insert(identity, id);
                        id
                    };
                    output.push(LiveVideo {
                        id,
                        source_artboard_index,
                        source_component_id,
                        handle: handle.clone(),
                    });
                } else if let Some(video) = nuxie::video::script_input_video_playback(&handle) {
                    let identity = video.identity_key();
                    live.insert(identity);
                    let id = if let Some(id) =
                        self.ids.get(&identity).or_else(|| new_ids.get(&identity))
                    {
                        *id
                    } else {
                        let id = self.next_id;
                        self.next_id = id
                            .checked_add(1)
                            .filter(|next| *next <= i64::MAX as usize)
                            .ok_or(NuxStatus::LimitExceeded)?;
                        new_ids.insert(identity, id);
                        id
                    };
                    output.push(LiveVideo {
                        id,
                        source_artboard_index,
                        source_component_id,
                        handle: video,
                    });
                }
                let children = handle
                    .with(|object| {
                        let Some(host) = object.as_artboard_host() else {
                            return Ok(Vec::new());
                        };
                        if host.artboard_count() > MAX_VIDEO_SCENE_OBJECTS {
                            return Err(NuxStatus::LimitExceeded);
                        }
                        Ok((0..host.artboard_count())
                            .filter_map(|index| host.artboard_instance(index as i32))
                            .collect::<Vec<_>>())
                    })
                    .ok_or(NuxStatus::RuntimeError)??;
                if pending.len().saturating_add(children.len()) > MAX_VIDEO_SCENE_OBJECTS {
                    return Err(NuxStatus::LimitExceeded);
                }
                pending.extend(children.into_iter().map(|child| (child, false)));
            }
        }
        self.ids.retain(|identity, _| live.contains(identity));
        self.ids.extend(new_ids);
        Ok(output)
    }
}

#[cfg(feature = "legacy-runtime")]
struct LiveVideoOccurrences {
    ids: std::collections::HashMap<nuxie::CoreHandle, usize>,
    next_id: usize,
    key: Option<(u64, u64, u64)>,
    cached: Vec<LiveVideo>,
    // Control lookup covers retained videos. Enumeration and visibility use
    // only the active projection. All handles are weak identity observations.
    by_id: std::collections::HashMap<usize, nuxie::CoreHandle>,
    active_ids: std::collections::HashSet<usize>,
    sources: Option<std::collections::HashMap<nuxie::CoreHandle, usize>>,
}
#[cfg(feature = "legacy-runtime")]
impl Default for LiveVideoOccurrences {
    fn default() -> Self {
        Self {
            ids: Default::default(),
            next_id: FIRST_NESTED_VIDEO_ID,
            key: None,
            cached: Vec::new(),
            by_id: Default::default(),
            active_ids: Default::default(),
            sources: None,
        }
    }
}
#[cfg(feature = "legacy-runtime")]
#[derive(Clone)]
struct LiveVideo {
    id: usize,
    source_artboard_index: usize,
    source_component_id: usize,
    handle: nuxie::CoreHandle,
}
#[cfg(feature = "legacy-runtime")]
impl LiveVideoOccurrences {
    fn refresh(
        &mut self,
        root: &ArtboardInstance,
        step: u64,
        index: &mut nuxie::hosted_scene::HostedIndex,
    ) -> Result<(), NuxStatus> {
        let key = (
            step,
            nuxie::hosted_scene::membership_revision(&root.native_handle().core_handle()),
            nuxie::video::hidden_video_revision(),
        );
        if self.key == Some(key) && self.cached.iter().all(|v| v.handle.is_alive()) {
            return Ok(());
        }
        let membership_changed = self.key.is_none_or(|old| old.1 != key.1 || old.2 != key.2);
        if membership_changed {
            // The index already discovers every retained board on structural
            // edits. Rebuild the control table once, including sleeping rows.
            let retained = self.scan(root, &index.retained(&root.native_handle()), false)?;
            let handles = retained
                .iter()
                .map(|v| v.handle.clone())
                .collect::<std::collections::HashSet<_>>();
            self.ids.retain(|h, _| handles.contains(h));
            self.by_id = retained.into_iter().map(|v| (v.id, v.handle)).collect();
        }
        let output = self.scan(root, &index.active(&root.native_handle()), true)?;
        self.ids.retain(|handle, _| handle.is_alive());
        self.by_id.retain(|_, handle| handle.is_alive());
        self.active_ids = output.iter().map(|v| v.id).collect();
        self.by_id
            .extend(output.iter().map(|v| (v.id, v.handle.clone())));
        self.cached = output;
        self.key = Some(key);
        Ok(())
    }
    fn scan(
        &mut self,
        root: &ArtboardInstance,
        boards: &[nuxie::CoreHandle],
        _record_walk: bool,
    ) -> Result<Vec<LiveVideo>, NuxStatus> {
        let sources = self.sources.get_or_insert_with(|| {
            root.native_file().with_file(|f| {
                (0..f.artboard_count())
                    .filter_map(|i| f.artboard_handle(i).map(|h| (h, i)))
                    .collect()
            })
        });
        if boards.len() > MAX_VIDEO_SCENE_OBJECTS {
            return Err(NuxStatus::LimitExceeded);
        }
        let (sleeping_boards, mut sleeping_objects_cache) = if _record_walk {
            nuxie::video::sleeping_boards_and_objects(boards)
        } else {
            (
                std::collections::HashSet::new(),
                std::collections::HashMap::new(),
            )
        };
        let mut output = Vec::new();
        let mut count = 0usize;
        for board in boards {
            if _record_walk && sleeping_boards.contains(board) {
                continue;
            }
            #[cfg(feature = "test-support")]
            if _record_walk && *board != root.native_handle().core_handle() {
                nuxie::hosted_scene::record_walk(nuxie::hosted_scene::Walk::VideoEnumeration);
            }
            let (source, objects) = board
                .with_downcast::<nuxie::Artboard, _>(|b| {
                    (b.artboard_source_handle(), b.objects().to_vec())
                })
                .ok_or(NuxStatus::RuntimeError)?;
            let source_artboard_index = source
                .and_then(|s| sources.get(&s).copied())
                .ok_or(NuxStatus::RuntimeError)?;
            count = count
                .checked_add(objects.len())
                .ok_or(NuxStatus::LimitExceeded)?;
            if count > MAX_VIDEO_SCENE_OBJECTS {
                return Err(NuxStatus::LimitExceeded);
            }
            let sleeping = if _record_walk {
                sleeping_objects_cache.remove(board).unwrap_or_else(|| {
                    let live_objects: Vec<nuxie::CoreHandle> =
                        objects.iter().flatten().cloned().collect();
                    nuxie::video::sleeping_objects_in_artboard(board, &live_objects)
                })
            } else {
                std::collections::HashSet::new()
            };
            for (source_component_id, handle) in objects
                .into_iter()
                .enumerate()
                .filter_map(|(i, h)| h.map(|h| (i, h)))
            {
                let (video_handle, use_root_slot) = if handle.is_type_of(Video::TYPE_KEY) {
                    if _record_walk && sleeping.contains(&handle) {
                        continue;
                    }
                    (handle, *board == root.native_handle().core_handle())
                } else if let Some(video) = nuxie::video::script_input_video_playback(&handle) {
                    if _record_walk && sleeping.contains(&handle) {
                        continue;
                    }
                    (video, false)
                } else {
                    continue;
                };
                let id = if use_root_slot {
                    source_component_id
                } else if let Some(id) = self.ids.get(&video_handle) {
                    *id
                } else {
                    let id = self.next_id;
                    self.next_id = id
                        .checked_add(1)
                        .filter(|v| *v <= i64::MAX as usize)
                        .ok_or(NuxStatus::LimitExceeded)?;
                    self.ids.insert(video_handle.clone(), id);
                    id
                };
                output.push(LiveVideo {
                    id,
                    source_artboard_index,
                    source_component_id,
                    handle: video_handle,
                });
            }
        }
        Ok(output)
    }
}
#[cfg(feature = "legacy-runtime")]
fn current_videos(player: &NuxPlayer) -> Result<Vec<LiveVideo>, NuxStatus> {
    let artboard = player
        .artboard
        .legacy_instance()?
        .try_borrow()
        .map_err(|_| NuxStatus::ReentrantCall)?;
    let mut moves = nuxie::live_move::LiveMoves::default();
    moves
        .prepare(&artboard.native_handle())
        .map_err(|_| NuxStatus::InvalidArgument)?;
    let mut videos = player
        .artboard
        .video_occurrences
        .try_borrow_mut()
        .map_err(|_| NuxStatus::ReentrantCall)?;
    videos.collect(&artboard, player.artboard.scene_step.get())
}

/// Explicit assertion that the host has initialized a compatible decoder and
/// renderer. A null capabilities pointer means video is unavailable. This does
/// not perform asset authentication or select/initialize a platform decoder.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxVideoPlaybackCapabilities {
    pub struct_size: u32,
    pub playback_available: u32,
    /// Per embedded video asset; zero permits only external/empty video assets.
    pub max_embedded_bytes: usize,
}
impl Default for NuxVideoPlaybackCapabilities {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            playback_available: 0,
            max_embedded_bytes: 64 * 1024 * 1024,
        }
    }
}
pub(crate) unsafe fn import_limits(
    capabilities: *const NuxVideoPlaybackCapabilities,
) -> Result<FileImportLimits, NuxStatus> {
    if capabilities.is_null() {
        return Ok(FileImportLimits::default());
    }
    let size = unsafe { capabilities.cast::<u32>().read() };
    if !struct_size_supports(size, size_of::<NuxVideoPlaybackCapabilities>()) {
        return Err(NuxStatus::InvalidStructSize);
    }
    let capabilities = unsafe { capabilities.read() };
    if capabilities.playback_available > 1 {
        return Err(NuxStatus::InvalidArgument);
    }
    Ok(FileImportLimits::default()
        .with_video_playback(capabilities.playback_available == 1)
        .with_max_embedded_video_bytes(capabilities.max_embedded_bytes))
}

/// All views passed to this callback are valid only during the callback.
/// Copy source strings/embedded bytes before returning if retaining them.
#[repr(C)]
pub struct NuxVideoInfo {
    pub struct_size: u32,
    pub component_id: usize,
    pub asset_id: u32,
    pub generation: u64,
    /// Opening=0, ready=1, playing=2, paused=3, seeking=4, buffering=5,
    /// ended=6, failed=7, disposed=8.
    pub state: u32,
    pub position_seconds: f64,
    pub volume: f32,
    pub rate: f32,
    pub muted: u32,
    pub wants_play: u32,
    /// Authored audio policy (`Video.audioPolicy`, key `60010`):
    /// `0` = ambient (default: mixes with other audio, obeys silent switch),
    /// `1` = mix (legacy non-interrupting),
    /// `2` = duck (ducks other audio, ignores silent switch),
    /// `3` = exclusive (interrupts other audio, ignores silent switch).
    /// Muted videos never request interrupting audio focus; query
    /// `nux_player_video_state` for `effective_audio_policy`.
    pub audio_policy: u32,
    pub source_key: NuxStringView,
    pub content_type: NuxStringView,
    pub embedded_bytes: NuxByteView,
    /// Authored component name in this player's artboard. Names may be empty or
    /// repeated; hosts must reject ambiguous named targets rather than selecting
    /// the first match. The view is borrowed for the duration of the callback.
    pub component_name: NuxStringView,
    /// Higher priorities win when a host cannot admit every visible decoder.
    pub priority: u32,
    /// Show immediately with poster=0, wait for first frame=1.
    pub readiness: u32,
    /// Definition artboard index in the imported file, not a mounted-instance index.
    pub source_artboard_index: usize,
    /// Definition-local slot used by the signed authored-target inventory.
    pub source_component_id: usize,
}
pub type NuxVideoInfoCallback = Option<unsafe extern "C" fn(*mut c_void, *const NuxVideoInfo)>;

/// One decoder action. Play=0, pause=1, seek=2, rate=3, volume=4,
/// dispose=5. `value` is seconds/rate/volume; seek carries the new generation.
#[repr(C)]
pub struct NuxVideoAction {
    pub kind: u32,
    pub value: f64,
    pub generation: u64,
}
pub type NuxVideoActionCallback = Option<unsafe extern "C" fn(*mut c_void, *const NuxVideoAction)>;

#[cfg(feature = "legacy-runtime")]
fn state_id(state: PlaybackState) -> u32 {
    match state {
        PlaybackState::Opening => 0,
        PlaybackState::Ready => 1,
        PlaybackState::Playing => 2,
        PlaybackState::Paused => 3,
        PlaybackState::Seeking => 4,
        PlaybackState::Buffering => 5,
        PlaybackState::Ended => 6,
        PlaybackState::Failed => 7,
        PlaybackState::Disposed => 8,
    }
}
#[cfg(feature = "legacy-runtime")]
fn playback_status(error: PlaybackError) -> NuxStatus {
    match error {
        PlaybackError::InvalidValue => NuxStatus::InvalidArgument,
        PlaybackError::QueueFull => NuxStatus::LimitExceeded,
        PlaybackError::Disposed | PlaybackError::Failed => NuxStatus::RuntimeError,
    }
}
pub(crate) enum VideoTarget<'a> {
    Engine(
        &'a RefCell<engine_backend::EngineOccurrence>,
        nuxie::engine::VideoId,
    ),
    #[cfg(feature = "legacy-runtime")]
    Legacy(&'a nuxie::CoreHandle),
}

pub(crate) fn with_video_target<R>(
    player: *const NuxPlayer,
    component_id: usize,
    body: impl FnOnce(VideoTarget<'_>, &ArtboardOccurrence) -> Result<R, NuxStatus>,
) -> Result<R, NuxStatus> {
    let _handle = enter_handle(player, HandleKind::Player)?;
    let player = unsafe { &*player };
    let _occurrence = enter_occurrence(&player.artboard)?;
    if let Some(engine_cell) = player.artboard.engine.as_ref() {
        let vid = u32::try_from(component_id)
            .map(nuxie::engine::VideoId)
            .map_err(|_| NuxStatus::NotFound)?;
        let alive = engine_cell
            .try_borrow()
            .map_err(|_| NuxStatus::ReentrantCall)?
            .player
            .scene
            .videos
            .video(vid)
            .is_some();
        if !alive {
            return Err(NuxStatus::NotFound);
        }
        return body(VideoTarget::Engine(engine_cell, vid), &player.artboard);
    }
    #[cfg(feature = "legacy-runtime")]
    {
        let artboard = player
            .artboard
            .legacy_instance()?
            .try_borrow()
            .map_err(|_| NuxStatus::ReentrantCall)?;
        let mut moves = nuxie::live_move::LiveMoves::default();
        moves
            .prepare(&artboard.native_handle())
            .map_err(|_| NuxStatus::InvalidArgument)?;
        let mut occurrences = player
            .artboard
            .video_occurrences
            .try_borrow_mut()
            .map_err(|_| NuxStatus::ReentrantCall)?;
        let video =
            occurrences.lookup(&artboard, player.artboard.scene_step.get(), component_id)?;
        drop(occurrences);
        drop(artboard);
        body(VideoTarget::Legacy(&video), &player.artboard)
    }
    #[cfg(not(feature = "legacy-runtime"))]
    {
        Err(NuxStatus::NotFound)
    }
}

#[cfg(feature = "legacy-runtime")]
pub(crate) fn with_video<R>(
    player: *const NuxPlayer,
    component_id: usize,
    body: impl FnOnce(&nuxie::CoreHandle, &ArtboardOccurrence) -> Result<R, NuxStatus>,
) -> Result<R, NuxStatus> {
    let _handle = enter_handle(player, HandleKind::Player)?;
    let player = unsafe { &*player };
    let _occurrence = enter_occurrence(&player.artboard)?;
    let artboard = player
        .artboard
        .legacy_instance()?
        .try_borrow()
        .map_err(|_| NuxStatus::ReentrantCall)?;
    let mut moves = nuxie::live_move::LiveMoves::default();
    moves
        .prepare(&artboard.native_handle())
        .map_err(|_| NuxStatus::InvalidArgument)?;
    let mut occurrences = player
        .artboard
        .video_occurrences
        .try_borrow_mut()
        .map_err(|_| NuxStatus::ReentrantCall)?;
    let video = occurrences.lookup(&artboard, player.artboard.scene_step.get(), component_id)?;
    drop(occurrences);
    drop(artboard);
    body(&video, &player.artboard)
}
pub(crate) fn status(result: Result<(), NuxStatus>) -> NuxStatus {
    result.err().unwrap_or(NuxStatus::Ok)
}

/// Query decoder demand after advancing the scene. Viewport coordinates are in
/// root-artboard space (undo the host's fit transform first). Includes authored
/// visibility, transforms, ancestor clipping and viewport intersection, even
/// before decoding a frame. Returns 0 or 1; output is unchanged on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_is_visible(
    player: *const NuxPlayer,
    component_id: usize,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    out_visible: *mut u32,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(
            player,
            component_id,
            |target, occurrence| {
                let _ = &occurrence;
                if out_visible.is_null() {
                    return Err(NuxStatus::NullArgument);
                }
                if ![min_x, min_y, max_x, max_y]
                    .iter()
                    .all(|value| value.is_finite())
                    || min_x > max_x
                    || min_y > max_y
                {
                    return Err(NuxStatus::InvalidArgument);
                }
                let visible = match target {
                    VideoTarget::Engine(engine_cell, vid) => {
                        let engine = engine_cell
                            .try_borrow()
                            .map_err(|_| NuxStatus::ReentrantCall)?;
                        let vp = nuxie::Aabb::new(min_x, min_y, max_x, max_y);
                        engine
                            .player
                            .scene
                            .video_is_visible_in(vid, vp)
                            .ok_or(NuxStatus::NotFound)?
                    }
                    #[cfg(feature = "legacy-runtime")]
                    VideoTarget::Legacy(video) => {
                        let viewport = nuxie::runtime::semantic::semantic_snapshot::Bounds {
                            min_x,
                            min_y,
                            max_x,
                            max_y,
                        };
                        let active = occurrence
                            .video_occurrences
                            .borrow()
                            .is_active(component_id);
                        active
                            && nuxie::video::visibility::is_visible_in(video, viewport)
                                .map_err(|_| NuxStatus::RuntimeError)?
                    }
                };
                unsafe {
                    *out_visible = u32::from(visible);
                }
                Ok(())
            },
        ))
    })
}
pub(crate) fn command(kind: u32, value: f64, reason: u32) -> Result<Command, NuxStatus> {
    Ok(match kind {
        1 => Command::Pause,
        6 if value == 0.0 || value == 1.0 => Command::SuspendReason {
            reason: match reason {
                1 => SuspensionReason::Hidden,
                2 => SuspensionReason::Background,
                4 => SuspensionReason::Interruption,
                8 => SuspensionReason::Resources,
                _ => return Err(NuxStatus::InvalidArgument),
            },
            suspended: value == 1.0,
        },
        7 => Command::Reenter,
        8 => Command::Dispose,
        _ => return Err(NuxStatus::InvalidArgument),
    })
}

/// Enumerate root, nested, and materialized list video occurrences. Root IDs
/// retain their component slots; nested IDs are opaque and never reused within
/// this scene occurrence, shared by its players. Sleeping videos stay addressable
/// for control and report invisible. Removed occurrences reject commands.
/// Definition fields identify authored targets; component_id identifies a mount.
/// Calls are creator-thread affine; callbacks cannot reenter any C API.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_visit_videos(
    player: *const NuxPlayer,
    callback: NuxVideoInfoCallback,
    user_data: *mut c_void,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status((|| {
            let callback = callback.ok_or(NuxStatus::NullArgument)?;
            let _handle = enter_handle(player, HandleKind::Player)?;
            let player = unsafe { &*player };
            let _occurrence = enter_occurrence(&player.artboard)?;
            if let Some(engine_cell) = player.artboard.engine.as_ref() {
                let engine = engine_cell
                    .try_borrow()
                    .map_err(|_| NuxStatus::ReentrantCall)?;
                return engine.visit_videos(Some(callback), user_data);
            }
            #[cfg(feature = "legacy-runtime")]
            {
                let videos = current_videos(player)?;
                for video in videos {
                    let id = video.id;
                    let object = video.handle;
                    object.with_downcast::<Video, _>(|v| {
                        let component_name = v.as_component().map_or("", |c| c.name());
                        let settings = v.playback.settings();
                        let source = v.asset().and_then(|asset| {
                            asset.with_downcast::<VideoAsset, _>(|a| {
                                (
                                    a.source_key.clone(),
                                    a.content_type.clone(),
                                    a.encoded_bytes(),
                                )
                            })
                        });
                        let (source_key, content_type, bytes) = source.unwrap_or_default();
                        let info = NuxVideoInfo {
                            struct_size: std::mem::size_of::<NuxVideoInfo>() as u32,
                            component_id: id,
                            asset_id: v.asset_id(),
                            generation: v.playback.generation(),
                            state: state_id(v.playback.state()),
                            position_seconds: v.playback.position(),
                            volume: settings.volume,
                            rate: settings.rate,
                            muted: u32::from(settings.muted),
                            wants_play: u32::from(v.playback.wants_play()),
                            audio_policy: settings.audio_policy,
                            source_key: NuxStringView {
                                data: source_key.as_ptr().cast(),
                                len: source_key.len(),
                            },
                            content_type: NuxStringView {
                                data: content_type.as_ptr().cast(),
                                len: content_type.len(),
                            },
                            embedded_bytes: NuxByteView {
                                data: bytes.as_ref().map_or(ptr::null(), |b| b.as_ptr()),
                                len: bytes.as_ref().map_or(0, |b| b.len()),
                            },
                            component_name: NuxStringView {
                                data: component_name.as_ptr().cast(),
                                len: component_name.len(),
                            },
                            priority: settings.priority,
                            readiness: settings.readiness,
                            source_artboard_index: video.source_artboard_index,
                            source_component_id: video.source_component_id,
                        };
                        with_platform_callback(|| unsafe { callback(user_data, &info) });
                    });
                }
            }
            Ok(())
        })())
    })
}

/// Evaluate initial presentation against the live frame and decoded poster.
/// elapsed_seconds is monotonic time since this occurrence began waiting;
/// timeout_seconds must be within 0..=60 and optional must be 0 or 1.
/// Result: waiting=0, video frame=1, poster/optional blank=2, unavailable=3.
/// This query does not mutate playback. For authored wait-mode occurrences,
/// hosts latch the first non-waiting decision; seeks do not restart admission.
/// After choosing wait-mode fallback, stop decoding before drawing the poster.
/// Immediate-mode hosts present without this gate and continue decoding.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_readiness(
    player: *const NuxPlayer,
    component_id: usize,
    elapsed_seconds: f64,
    timeout_seconds: f64,
    optional: u32,
    out_readiness: *mut u32,
) -> NuxStatus {
    use nuxie::video::readiness::{FirstFrameGate, Readiness};
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(player, component_id, |target, _| {
            if out_readiness.is_null() {
                return Err(NuxStatus::NullArgument);
            }
            if !elapsed_seconds.is_finite() || elapsed_seconds < 0.0 || optional > 1 {
                return Err(NuxStatus::InvalidArgument);
            }
            let result = match target {
                VideoTarget::Engine(engine_cell, vid) => {
                    let engine = engine_cell
                        .try_borrow()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    let v = engine
                        .player
                        .scene
                        .videos
                        .video(vid)
                        .ok_or(NuxStatus::NotFound)?;
                    let generation = v.seek_generation;
                    let mut gate = FirstFrameGate::new(
                        generation,
                        0.0,
                        timeout_seconds,
                        v.readiness == 1,
                        optional == 1,
                    )
                    .ok_or(NuxStatus::InvalidArgument)?;
                    let failed = matches!(
                        v.state,
                        nuxie::engine::VideoPlaybackState::Failed
                            | nuxie::engine::VideoPlaybackState::Disposed
                    );
                    let has_frame = !failed && v.frame_image.is_some();
                    let has_poster = engine.player.scene.videos.has_poster_image(vid);
                    match gate.evaluate(generation, elapsed_seconds, has_frame, failed, has_poster)
                    {
                        Readiness::Waiting => 0,
                        Readiness::Frame => 1,
                        Readiness::Poster => 2,
                        Readiness::Unavailable => 3,
                    }
                }
                #[cfg(feature = "legacy-runtime")]
                VideoTarget::Legacy(video) => video
                    .with_downcast::<Video, _>(|video| {
                        let generation = video.playback.generation();
                        let mut gate = FirstFrameGate::new(
                            generation,
                            0.0,
                            timeout_seconds,
                            video.playback.settings().readiness == 1,
                            optional == 1,
                        )
                        .ok_or(NuxStatus::InvalidArgument)?;
                        let failed = matches!(
                            video.playback.state(),
                            PlaybackState::Failed | PlaybackState::Disposed
                        );
                        Ok(
                            match gate.evaluate(
                                generation,
                                elapsed_seconds,
                                !failed && video.has_video_frame(),
                                failed,
                                video.has_poster(),
                            ) {
                                Readiness::Waiting => 0,
                                Readiness::Frame => 1,
                                Readiness::Poster => 2,
                                Readiness::Unavailable => 3,
                            },
                        )
                    })
                    .ok_or(NuxStatus::NotFound)??,
            };
            unsafe {
                *out_readiness = result;
            }
            Ok(())
        }))
    })
}

/// Queue a host decision: pause=1, suspend-reason=6, reenter=7, dispose=8.
/// A suspension value must be 0 or 1. Other command kinds are invalid.
/// Suspension reasons are hidden=1, background=2, interruption=4, resources=8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_command(
    player: *const NuxPlayer,
    component_id: usize,
    kind: u32,
    value: f64,
    reason: u32,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(
            player,
            component_id,
            |target, occurrence| {
                let _cmd = command(kind, value, reason)?;
                match target {
                    VideoTarget::Engine(engine_cell, vid) => {
                        let mut engine = engine_cell
                            .try_borrow_mut()
                            .map_err(|_| NuxStatus::ReentrantCall)?;
                        engine
                            .player
                            .scene
                            .videos
                            .enqueue_host_command(vid, kind, value, reason)
                            .map_err(|()| NuxStatus::InvalidArgument)?
                            .ok_or(NuxStatus::NotFound)?;
                        occurrence.commit_runtime_change(true)
                    }
                    #[cfg(feature = "legacy-runtime")]
                    VideoTarget::Legacy(video) => {
                        video
                            .with_downcast_mut::<Video, _>(|v| {
                                v.playback.enqueue(_cmd)?;
                                v.promote_deferred_frame();
                                Ok(())
                            })
                            .ok_or(NuxStatus::NotFound)?
                            .map_err(playback_status)?;
                        Video::flush_property_changes(video);
                        occurrence.commit_runtime_change(true)
                    }
                }
            },
        ))
    })
}

/// Drain queued commands and apply one decoder observation. Observation kinds:
/// none=0, ready=1 (`value`=duration), playing=2, ended=3, buffering=4,
/// play-blocked=5, failed=6.
/// Stale generations are ignored. Deliver every action
/// synchronously in order; decode callbacks marshal back to the creator thread.
/// A callback is required even when this step happens to emit no actions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_step(
    player: *const NuxPlayer,
    component_id: usize,
    observation: u32,
    generation: u64,
    value: f64,
    callback: NuxVideoActionCallback,
    user_data: *mut c_void,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(
            player,
            component_id,
            |target, occurrence| {
                let callback = callback.ok_or(NuxStatus::NullArgument)?;
                if observation > 6 || (observation == 1 && (!value.is_finite() || value < 0.0)) {
                    return Err(NuxStatus::InvalidArgument);
                }
                #[allow(irrefutable_let_patterns)]
                if let VideoTarget::Engine(engine_cell, vid) = target {
                    let (actions, cur_gen, changed) = {
                        let mut engine = engine_cell
                            .try_borrow_mut()
                            .map_err(|_| NuxStatus::ReentrantCall)?;
                        engine
                            .player
                            .scene
                            .videos
                            .step_host_observation(vid, observation, generation, value)
                            .map_err(|()| NuxStatus::InvalidArgument)?
                            .ok_or(NuxStatus::NotFound)?
                    };
                    for action in actions {
                        let action = match action {
                            nuxie::engine::VideoDecoderAction::Play => NuxVideoAction {
                                kind: 0,
                                value: 0.0,
                                generation: cur_gen,
                            },
                            nuxie::engine::VideoDecoderAction::Pause => NuxVideoAction {
                                kind: 1,
                                value: 0.0,
                                generation: cur_gen,
                            },
                            nuxie::engine::VideoDecoderAction::Seek {
                                seconds,
                                generation,
                            } => NuxVideoAction {
                                kind: 2,
                                value: seconds,
                                generation,
                            },
                            nuxie::engine::VideoDecoderAction::Rate(rate) => NuxVideoAction {
                                kind: 3,
                                value: f64::from(rate),
                                generation: cur_gen,
                            },
                            nuxie::engine::VideoDecoderAction::Volume(volume) => NuxVideoAction {
                                kind: 4,
                                value: f64::from(volume),
                                generation: cur_gen,
                            },
                            nuxie::engine::VideoDecoderAction::Dispose => NuxVideoAction {
                                kind: 5,
                                value: 0.0,
                                generation: cur_gen,
                            },
                        };
                        with_platform_callback(|| unsafe { callback(user_data, &action) });
                    }
                    return occurrence.commit_runtime_change(changed);
                }
                #[cfg(feature = "legacy-runtime")]
                {
                    let VideoTarget::Legacy(video) = target else {
                        unreachable!()
                    };
                    let before = video
                        .with_downcast::<Video, _>(|v| {
                            (
                                v.playback.state(),
                                v.playback.generation(),
                                v.playback.position(),
                            )
                        })
                        .ok_or(NuxStatus::NotFound)?;
                    let (actions, promoted) = video
                        .with_downcast_mut::<Video, _>(|v| {
                            if observation == 6 && generation == v.playback.generation() {
                                if matches!(
                                    v.playback.state(),
                                    PlaybackState::Failed | PlaybackState::Disposed
                                ) {
                                    return (Vec::new(), false);
                                }
                                v.playback.failed(generation);
                                return (vec![DecoderAction::Dispose], false);
                            }
                            let mut actions = v.playback.drain_actions();
                            match observation {
                                1 => actions.extend(v.playback.opened(generation, value)),
                                2 => v.playback.observed_playing(generation),
                                3 => actions.extend(v.playback.ended(generation)),
                                4 => v.playback.observed_buffering(generation),
                                5 => v.playback.observed_play_blocked(generation),
                                _ => {}
                            }
                            let promoted = if v.playback.state() == PlaybackState::Disposed {
                                v.clear_frame();
                                false
                            } else {
                                v.promote_deferred_frame()
                            };
                            (actions, promoted)
                        })
                        .ok_or(NuxStatus::NotFound)?;
                    let generation = video
                        .with_downcast::<Video, _>(|v| v.playback.generation())
                        .ok_or(NuxStatus::NotFound)?;
                    for action in actions {
                        let action = match action {
                            DecoderAction::Play => NuxVideoAction {
                                kind: 0,
                                value: 0.0,
                                generation,
                            },
                            DecoderAction::Pause => NuxVideoAction {
                                kind: 1,
                                value: 0.0,
                                generation,
                            },
                            DecoderAction::Seek {
                                seconds,
                                generation,
                            } => NuxVideoAction {
                                kind: 2,
                                value: seconds,
                                generation,
                            },
                            DecoderAction::Rate(rate) => NuxVideoAction {
                                kind: 3,
                                value: f64::from(rate),
                                generation,
                            },
                            DecoderAction::Volume(volume) => NuxVideoAction {
                                kind: 4,
                                value: f64::from(volume),
                                generation,
                            },
                            DecoderAction::Dispose => NuxVideoAction {
                                kind: 5,
                                value: 0.0,
                                generation,
                            },
                        };
                        with_platform_callback(|| unsafe { callback(user_data, &action) });
                    }
                    let after = video
                        .with_downcast::<Video, _>(|v| {
                            (
                                v.playback.state(),
                                v.playback.generation(),
                                v.playback.position(),
                            )
                        })
                        .ok_or(NuxStatus::NotFound)?;
                    let properties_changed = Video::flush_property_changes(video);
                    occurrence
                        .commit_runtime_change(before != after || properties_changed || promoted)
                }
                #[cfg(not(feature = "legacy-runtime"))]
                {
                    unreachable!()
                }
            },
        ))
    })
}

/// Top-row-first opaque SDR RGBA8, or premultiplied RGBA8 sRGB. Caller storage
/// is borrowed for this call only; the renderer owns the uploaded frame.
#[repr(C)]
pub struct NuxVideoFrame {
    pub struct_size: u32,
    pub generation: u64,
    pub presentation_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub row_bytes: u32,
    pub pixels: NuxByteView,
}

/// A decoded video frame held in an Android hardware buffer.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxVideoHardwareBufferFrame {
    /// Must be initialized to `sizeof(NuxVideoHardwareBufferFrame)`.
    pub struct_size: u32,
    pub generation: u64,
    pub presentation_seconds: f64,
    /// Borrowed `AHardwareBuffer*` with `AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE`,
    /// as an `AImageReader` created with that usage hands out. Its producer
    /// must have finished writing it: images from `AImageReader_acquire*Image`
    /// (not the `Async` variants) qualify. The call has finished reading it
    /// when it returns.
    pub hardware_buffer: *mut c_void,
    /// The picture's left, top, right and bottom edges in buffer pixels, as
    /// `AImage_getCropRect` reports; all zero means the whole buffer.
    pub crop_left: u32,
    pub crop_top: u32,
    pub crop_right: u32,
    pub crop_bottom: u32,
    /// Clockwise rotation from buffer to display in degrees: 0, 90, 180 or 270,
    /// such as the video track's rotation metadata.
    pub rotation_degrees: u32,
    /// The size the picture displays at after the rotation, as
    /// `MediaPlayer`'s video size reports it; both zero for the rotated crop.
    /// Video with non-square pixels displays wider or taller than its crop,
    /// and the frame is stretched to this size.
    pub display_width: u32,
    pub display_height: u32,
    /// The Y'CbCr matrix the decoder tags its output with: 1 BT.601, 2 BT.709,
    /// 3 BT.2020, or 0 to use the driver's suggestion, which some drivers get
    /// wrong. Streams without color metadata decode with Android's defaults:
    /// BT.2020 from 4K, BT.601 up to 720x576 and BT.709 between.
    pub color_matrix: u32,
    /// 1 limited range or 2 full range; zero exactly when `color_matrix` is.
    /// Streams without color metadata are limited range.
    pub color_range: u32,
}

#[cfg(any(
    all(feature = "apple-metal", any(target_os = "ios", target_os = "macos")),
    feature = "android-vulkan"
))]
pub(crate) unsafe fn present_frame_target(
    target: VideoTarget<'_>,
    occurrence: &ArtboardOccurrence,
    frame: *const NuxVideoFrame,
    upload: impl FnOnce(u32, u32, u32, &[u8]) -> Result<Box<dyn nuxie::RenderImage>, NuxStatus>,
) -> Result<(), NuxStatus> {
    let frame = unsafe { frame.as_ref() }.ok_or(NuxStatus::NullArgument)?;
    if frame.struct_size as usize != std::mem::size_of::<NuxVideoFrame>() {
        return Err(NuxStatus::InvalidStructSize);
    }
    let required = (frame.row_bytes as usize)
        .checked_mul(frame.height as usize)
        .filter(|size| *size > 0 && *size <= 64 * 1024 * 1024)
        .ok_or(NuxStatus::LimitExceeded)?;
    if frame.width == 0
        || frame
            .width
            .checked_mul(4)
            .is_none_or(|row| row > frame.row_bytes)
        || required != frame.pixels.len
    {
        return Err(NuxStatus::InvalidArgument);
    }
    if frame.pixels.data.is_null() {
        return Err(NuxStatus::NullArgument);
    }
    present_image_target(
        target,
        occurrence,
        frame.generation,
        frame.presentation_seconds,
        || {
            let pixels = unsafe { std::slice::from_raw_parts(frame.pixels.data, frame.pixels.len) };
            upload(frame.width, frame.height, frame.row_bytes, pixels).map(Rc::from)
        },
    )
}

#[cfg(any(
    all(feature = "apple-metal", any(target_os = "ios", target_os = "macos")),
    feature = "android-vulkan"
))]
pub(crate) fn present_image_target(
    target: VideoTarget<'_>,
    occurrence: &ArtboardOccurrence,
    generation: u64,
    presentation_seconds: f64,
    make_image: impl FnOnce() -> Result<Rc<dyn nuxie::RenderImage>, NuxStatus>,
) -> Result<(), NuxStatus> {
    match target {
        #[cfg(feature = "legacy-runtime")]
        VideoTarget::Legacy(video) => present_image(
            video,
            occurrence,
            generation,
            presentation_seconds,
            make_image,
        ),
        VideoTarget::Engine(engine_cell, vid) => {
            if !presentation_seconds.is_finite() || presentation_seconds < 0.0 {
                return Err(NuxStatus::InvalidArgument);
            }
            let mut err_status: Option<NuxStatus> = None;
            let changed = {
                let mut engine = engine_cell
                    .try_borrow_mut()
                    .map_err(|_| NuxStatus::ReentrantCall)?;
                match engine.player.scene.videos.present_host_frame(
                    vid,
                    generation,
                    presentation_seconds,
                    || match make_image() {
                        Ok(img) => Ok(img),
                        Err(status) => {
                            err_status = Some(status);
                            Err(())
                        }
                    },
                ) {
                    Ok(Some(changed)) => changed,
                    Ok(None) => return Err(NuxStatus::NotFound),
                    Err(()) => return Err(err_status.unwrap_or(NuxStatus::InvalidArgument)),
                }
            };
            occurrence.commit_runtime_change(changed)
        }
    }
}

#[cfg(all(
    feature = "legacy-runtime",
    any(
        all(feature = "apple-metal", any(target_os = "ios", target_os = "macos")),
        feature = "android-vulkan"
    )
))]
pub(crate) unsafe fn present_frame(
    video: &nuxie::CoreHandle,
    occurrence: &ArtboardOccurrence,
    frame: *const NuxVideoFrame,
    upload: impl FnOnce(u32, u32, u32, &[u8]) -> Result<Box<dyn nuxie::RenderImage>, NuxStatus>,
) -> Result<(), NuxStatus> {
    let frame = unsafe { frame.as_ref() }.ok_or(NuxStatus::NullArgument)?;
    if frame.struct_size as usize != std::mem::size_of::<NuxVideoFrame>() {
        return Err(NuxStatus::InvalidStructSize);
    }
    let required = (frame.row_bytes as usize)
        .checked_mul(frame.height as usize)
        .filter(|size| *size > 0 && *size <= 64 * 1024 * 1024)
        .ok_or(NuxStatus::LimitExceeded)?;
    if frame.width == 0
        || frame
            .width
            .checked_mul(4)
            .is_none_or(|row| row > frame.row_bytes)
        || required != frame.pixels.len
    {
        return Err(NuxStatus::InvalidArgument);
    }
    if frame.pixels.data.is_null() {
        return Err(NuxStatus::NullArgument);
    }
    present_image(
        video,
        occurrence,
        frame.generation,
        frame.presentation_seconds,
        || {
            let pixels = unsafe { std::slice::from_raw_parts(frame.pixels.data, frame.pixels.len) };
            upload(frame.width, frame.height, frame.row_bytes, pixels).map(Rc::from)
        },
    )
}

/// Present the image `make_image` returns as the video's current frame.
/// Frames of an old decoder generation are ignored before any image is made.
/// When an explicit authored `poster=` is held while paused before playback or
/// a seek begins (`holds_explicit_poster()`), `Video::present` preserves the
/// explicit poster (`showing_poster = true`) and retains the decoded frame so
/// it promotes immediately once playback begins.
#[cfg(all(
    feature = "legacy-runtime",
    any(
        test,
        all(feature = "apple-metal", any(target_os = "ios", target_os = "macos")),
        feature = "android-vulkan"
    )
))]
pub(crate) fn present_image(
    video: &nuxie::CoreHandle,
    occurrence: &ArtboardOccurrence,
    generation: u64,
    presentation_seconds: f64,
    make_image: impl FnOnce() -> Result<Rc<dyn nuxie::RenderImage>, NuxStatus>,
) -> Result<(), NuxStatus> {
    if !presentation_seconds.is_finite() || presentation_seconds < 0.0 {
        return Err(NuxStatus::InvalidArgument);
    }
    let accepts = video
        .with_downcast::<Video, _>(|v| {
            v.playback.generation() == generation
                && !matches!(
                    v.playback.state(),
                    PlaybackState::Disposed | PlaybackState::Failed
                )
        })
        .unwrap_or(false);
    if !accepts {
        return Ok(());
    }
    let image = make_image()?;
    let changed = video
        .with_downcast_mut::<Video, _>(|v| v.present(generation, image, presentation_seconds))
        .ok_or(NuxStatus::NotFound)?;
    let properties_changed = Video::flush_property_changes(video);
    occurrence.commit_runtime_change(changed || properties_changed)
}

/// One event consumed from the occurrence's shared event queue. State=0
/// (`state` uses NuxVideoInfo's values), first-frame=1, looped=2,
/// play-blocked=3, error=4, resource-limited=5 (`state` is 1 when limited, 0
/// when restored). Luau nextEvent and this API consume the same queue;
/// hosts should select one event owner and fan out notifications themselves.
#[repr(C)]
pub struct NuxVideoEvent {
    pub kind: u32,
    pub state: u32,
}
/// Return NotFound when no event is pending. Output is written only on Ok.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_next_event(
    player: *const NuxPlayer,
    component_id: usize,
    out_event: *mut NuxVideoEvent,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(player, component_id, |target, _| {
            if out_event.is_null() {
                return Err(NuxStatus::NullArgument);
            }
            let event = match target {
                VideoTarget::Engine(engine_cell, vid) => {
                    let mut engine = engine_cell
                        .try_borrow_mut()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    match engine
                        .player
                        .scene
                        .videos
                        .pop_event(vid)
                        .ok_or(NuxStatus::NotFound)?
                    {
                        nuxie::engine::EngineVideoEvent::State(s) => NuxVideoEvent {
                            kind: 0,
                            state: s as u32,
                        },
                        nuxie::engine::EngineVideoEvent::FirstFrame => {
                            NuxVideoEvent { kind: 1, state: 0 }
                        }
                        nuxie::engine::EngineVideoEvent::Looped => {
                            NuxVideoEvent { kind: 2, state: 0 }
                        }
                        nuxie::engine::EngineVideoEvent::PlayBlocked => {
                            NuxVideoEvent { kind: 3, state: 0 }
                        }
                        nuxie::engine::EngineVideoEvent::Error => {
                            NuxVideoEvent { kind: 4, state: 0 }
                        }
                        nuxie::engine::EngineVideoEvent::ResourceLimited(limited) => {
                            NuxVideoEvent {
                                kind: 5,
                                state: u32::from(limited),
                            }
                        }
                    }
                }
                #[cfg(feature = "legacy-runtime")]
                VideoTarget::Legacy(video) => {
                    let event = video
                        .with_downcast_mut::<Video, _>(|v| v.playback.pop_event())
                        .flatten()
                        .ok_or(NuxStatus::NotFound)?;
                    match event {
                        PlaybackEvent::State(state) => NuxVideoEvent {
                            kind: 0,
                            state: state_id(state),
                        },
                        PlaybackEvent::FirstFrame => NuxVideoEvent { kind: 1, state: 0 },
                        PlaybackEvent::Looped => NuxVideoEvent { kind: 2, state: 0 },
                        PlaybackEvent::PlayBlocked => NuxVideoEvent { kind: 3, state: 0 },
                        PlaybackEvent::Error => NuxVideoEvent { kind: 4, state: 0 },
                        PlaybackEvent::ResourceLimited(limited) => NuxVideoEvent {
                            kind: 5,
                            state: u32::from(limited),
                        },
                    }
                }
            };
            unsafe {
                *out_event = event;
            }
            Ok(())
        }))
    })
}

/// Extended live playback, poster, audio-policy, and source-generation state
/// for one video occurrence. Strictly additive companion to `NuxVideoInfo`.
/// Initialize `struct_size = sizeof(NuxVideoState)` before calling
/// `nux_player_video_state`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxVideoState {
    pub struct_size: u32,
    /// `1` when an explicit `poster=` asset is authored/attached on this video,
    /// `0` when omitted or cleared (`""`).
    pub has_explicit_poster: u32,
    /// `1` when a decoded poster image is currently available to draw.
    pub has_poster_image: u32,
    /// `1` when a decoded video frame has been presented for the current source.
    pub has_video_frame: u32,
    /// `1` when playback or a seek has begun for the current source generation.
    pub playback_or_seek_started: u32,
    /// `1` when `poster=` is omitted and the host should decode and present
    /// frame 0 once ready even while paused (`autoplay=false` / `paused=true`).
    pub wants_paused_first_frame: u32,
    /// `1` when an explicit authored `poster=` must stay displayed while paused
    /// because playback or a seek has not begun yet.
    pub holds_explicit_poster: u32,
    /// Effective audio policy accounting for `muted` and `volume == 0`:
    /// `0` = ambient (default, non-interrupting, obeys silent switch),
    /// `1` = mix (legacy non-interrupting),
    /// `2` = duck,
    /// `3` = exclusive.
    /// Always `0` when muted or `volume == 0`.
    pub effective_audio_policy: u32,
    /// `1` when `duration_seconds` is known from metadata, `0` before metadata.
    pub has_duration: u32,
    /// `1` when a live `VideoAsset` is currently bound, `0` when cleared (`""`).
    pub has_source: u32,
    /// `1` when looping (`Video.loop`) is enabled, `0` otherwise.
    pub looping: u32,
    /// Reserved for future flags; always `0`.
    pub reserved: u32,
    /// Source duration in seconds when `has_duration == 1`, otherwise `0.0`.
    pub duration_seconds: f64,
    /// Monotonic counter incremented on `replace_source` and `reclaim_decoder`,
    /// never on ordinary seeks or loop wraps.
    pub decoder_generation: u64,
    /// Monotonic counter incremented only when the occurrence's media source
    /// changes (`replace_source` or dynamic `assetId` rebinding).
    pub source_generation: u64,
}
impl Default for NuxVideoState {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            has_explicit_poster: 0,
            has_poster_image: 0,
            has_video_frame: 0,
            playback_or_seek_started: 0,
            wants_paused_first_frame: 0,
            holds_explicit_poster: 0,
            effective_audio_policy: 0,
            has_duration: 0,
            has_source: 0,
            looping: 0,
            reserved: 0,
            duration_seconds: 0.0,
            decoder_generation: 0,
            source_generation: 0,
        }
    }
}

/// Query extended live playback, poster, first-frame, effective audio-policy,
/// duration, and source-generation state for one video occurrence.
/// Initialize `out_state->struct_size = sizeof(NuxVideoState)` before calling.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_state(
    player: *const NuxPlayer,
    component_id: usize,
    out_state: *mut NuxVideoState,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(player, component_id, |target, _| {
            if out_state.is_null() {
                return Err(NuxStatus::NullArgument);
            }
            let state = match target {
                VideoTarget::Engine(engine_cell, vid) => {
                    let engine = engine_cell
                        .try_borrow()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    let v = engine
                        .player
                        .scene
                        .videos
                        .video(vid)
                        .ok_or(NuxStatus::NotFound)?;
                    let has_duration = v.duration.is_finite() && v.duration > 0.0;
                    NuxVideoState {
                        struct_size: size_of::<NuxVideoState>() as u32,
                        has_explicit_poster: u32::from(v.has_explicit_poster()),
                        has_poster_image: u32::from(
                            engine.player.scene.videos.has_poster_image(vid),
                        ),
                        has_video_frame: u32::from(v.frame_image.is_some()),
                        playback_or_seek_started: u32::from(v.playback_or_seek_started),
                        wants_paused_first_frame: u32::from(v.wants_paused_first_frame()),
                        holds_explicit_poster: u32::from(v.holds_explicit_poster()),
                        effective_audio_policy: v.effective_audio_policy(),
                        has_duration: u32::from(has_duration),
                        has_source: u32::from(v.asset_id != u32::MAX),
                        looping: u32::from(v.looping),
                        reserved: 0,
                        duration_seconds: if has_duration { v.duration } else { 0.0 },
                        decoder_generation: v.decoder_generation,
                        source_generation: v.source_generation,
                    }
                }
                #[cfg(feature = "legacy-runtime")]
                VideoTarget::Legacy(video) => video
                    .with_downcast::<Video, _>(|v| {
                        let duration = v.playback.duration();
                        NuxVideoState {
                            struct_size: size_of::<NuxVideoState>() as u32,
                            has_explicit_poster: u32::from(v.has_explicit_poster()),
                            has_poster_image: u32::from(v.has_poster()),
                            has_video_frame: u32::from(v.has_video_frame()),
                            playback_or_seek_started: u32::from(
                                v.playback.playback_or_seek_started(),
                            ),
                            wants_paused_first_frame: u32::from(v.wants_paused_first_frame()),
                            holds_explicit_poster: u32::from(v.holds_explicit_poster()),
                            effective_audio_policy: v.playback.effective_audio_policy() as u32,
                            has_duration: u32::from(duration.is_some()),
                            has_source: u32::from(v.has_source()),
                            looping: u32::from(
                                v.property_bool(nuxie::video::properties::LOOP)
                                    .unwrap_or(v.playback.settings().looping),
                            ),
                            reserved: 0,
                            duration_seconds: duration.unwrap_or(0.0),
                            decoder_generation: v.playback.decoder_generation(),
                            source_generation: v.playback.source_generation(),
                        }
                    })
                    .ok_or(NuxStatus::NotFound)?,
            };
            unsafe { write_caller_struct(out_state, &state, size_of::<NuxVideoState>()) }
        }))
    })
}

/// Opt-in media event returned by `nux_player_video_next_media_event`.
/// Initialize `struct_size = sizeof(NuxVideoMediaEvent)` before calling.
/// `kind`: `0` = ended, `1` = pause, `2` = playing, `3` = timeupdate
/// (`value` = media time in seconds, throttled ~4 Hz / 250 ms),
/// `4` = durationchange (`value` = duration in seconds).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxVideoMediaEvent {
    pub struct_size: u32,
    pub kind: u32,
    pub value: f64,
}
impl Default for NuxVideoMediaEvent {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: 0,
            value: 0.0,
        }
    }
}

/// Configure which opt-in media events are recorded for one video occurrence.
/// Bitmask flags:
/// - `1 << 0` (`1`): `ended`
/// - `1 << 1` (`2`): `pause`
/// - `1 << 2` (`4`): `playing`
/// - `1 << 3` (`8`): `timeupdate` (throttled ~4 Hz / 250 ms, armed only when set)
/// - `1 << 4` (`16`): `durationchange`
/// Unknown bits are rejected with `NuxStatus::InvalidArgument`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_set_event_mask(
    player: *const NuxPlayer,
    component_id: usize,
    mask: u32,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(
            player,
            component_id,
            |target, _| match target {
                VideoTarget::Engine(engine_cell, vid) => {
                    let mut engine = engine_cell
                        .try_borrow_mut()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    engine
                        .player
                        .scene
                        .videos
                        .set_media_event_mask(vid, mask)
                        .map_err(|()| NuxStatus::InvalidArgument)?
                        .ok_or(NuxStatus::NotFound)
                }
                #[cfg(feature = "legacy-runtime")]
                VideoTarget::Legacy(video) => video
                    .with_downcast_mut::<Video, _>(|v| v.playback.set_media_event_mask(mask))
                    .ok_or(NuxStatus::NotFound)?
                    .map_err(playback_status),
            },
        ))
    })
}

/// Pop the next opt-in media event armed by `nux_player_video_set_event_mask`.
/// Initialize `out_event->struct_size = sizeof(NuxVideoMediaEvent)` before calling.
/// Returns `NuxStatus::NotFound` when no media event is pending; output is
/// unchanged on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_next_media_event(
    player: *const NuxPlayer,
    component_id: usize,
    out_event: *mut NuxVideoMediaEvent,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(player, component_id, |target, _| {
            if out_event.is_null() {
                return Err(NuxStatus::NullArgument);
            }
            let caller_size = unsafe { out_event.cast::<u32>().read() };
            if !struct_size_supports(caller_size, size_of::<NuxVideoMediaEvent>()) {
                return Err(NuxStatus::InvalidStructSize);
            }
            let event = match target {
                VideoTarget::Engine(engine_cell, vid) => {
                    let mut engine = engine_cell
                        .try_borrow_mut()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    match engine
                        .player
                        .scene
                        .videos
                        .pop_media_event(vid)
                        .ok_or(NuxStatus::NotFound)?
                    {
                        nuxie::engine::EngineVideoMediaEvent::Ended => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 0,
                            value: 0.0,
                        },
                        nuxie::engine::EngineVideoMediaEvent::Pause => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 1,
                            value: 0.0,
                        },
                        nuxie::engine::EngineVideoMediaEvent::Playing => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 2,
                            value: 0.0,
                        },
                        nuxie::engine::EngineVideoMediaEvent::TimeUpdate(seconds) => {
                            NuxVideoMediaEvent {
                                struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                                kind: 3,
                                value: seconds,
                            }
                        }
                        nuxie::engine::EngineVideoMediaEvent::DurationChange(seconds) => {
                            NuxVideoMediaEvent {
                                struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                                kind: 4,
                                value: seconds,
                            }
                        }
                    }
                }
                #[cfg(feature = "legacy-runtime")]
                VideoTarget::Legacy(video) => {
                    let event = video
                        .with_downcast_mut::<Video, _>(|v| v.playback.pop_media_event())
                        .flatten()
                        .ok_or(NuxStatus::NotFound)?;
                    match event {
                        MediaEvent::Ended => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 0,
                            value: 0.0,
                        },
                        MediaEvent::Pause => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 1,
                            value: 0.0,
                        },
                        MediaEvent::Playing => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 2,
                            value: 0.0,
                        },
                        MediaEvent::TimeUpdate(seconds) => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 3,
                            value: seconds,
                        },
                        MediaEvent::DurationChange(seconds) => NuxVideoMediaEvent {
                            struct_size: size_of::<NuxVideoMediaEvent>() as u32,
                            kind: 4,
                            value: seconds,
                        },
                    }
                }
            };
            unsafe { write_caller_struct(out_event, &event, size_of::<NuxVideoMediaEvent>()) }
        }))
    })
}

/// Plain text cue; [start,end) is in the video's media timeline. Text is copied
/// during installation. Markup interpretation belongs to the caption importer.
#[repr(C)]
pub struct NuxVideoCaptionCue {
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub text: NuxStringView,
}
pub type NuxVideoCaptionCallback =
    Option<unsafe extern "C" fn(*mut c_void, NuxStringView, NuxStringView)>;

/// Atomically replace captions with bounded owned cues. Empty input clears the
/// track. Validation failure preserves the old track. Supply a language tag;
/// callers render the projected plain text and expose it through accessibility.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_set_captions(
    player: *const NuxPlayer,
    component_id: usize,
    language: NuxStringView,
    cues: *const NuxVideoCaptionCue,
    count: usize,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(
            player,
            component_id,
            |target, occurrence| {
                use nuxie::video::captions::{CaptionTrack, Cue};
                if count > 100_000 || language.len > 256 {
                    return Err(NuxStatus::LimitExceeded);
                }
                if count != 0 && cues.is_null() {
                    return Err(NuxStatus::NullArgument);
                }
                let language = with_utf8_view(language, str::to_owned)?;
                let input = if count == 0 {
                    &[]
                } else {
                    unsafe { slice::from_raw_parts(cues, count) }
                };
                let mut total = 0usize;
                let mut owned = Vec::with_capacity(count);
                for cue in input {
                    total = total
                        .checked_add(cue.text.len)
                        .filter(|n| *n <= 8 * 1024 * 1024)
                        .ok_or(NuxStatus::LimitExceeded)?;
                    owned.push(Cue {
                        start: cue.start_seconds,
                        end: cue.end_seconds,
                        text: with_utf8_view(cue.text, str::to_owned)?,
                    });
                }
                match target {
                    VideoTarget::Engine(engine_cell, vid) => {
                        // Reuse CaptionTrack validation so start/end/order rules match exactly.
                        if !owned.is_empty() {
                            CaptionTrack::new(language.clone(), owned.clone())
                                .map_err(|_| NuxStatus::InvalidArgument)?;
                        }
                        let engine_cues: Vec<nuxie::engine::EngineCaptionCue> = owned
                            .into_iter()
                            .map(|c| nuxie::engine::EngineCaptionCue {
                                start: c.start,
                                end: c.end,
                                text: c.text,
                            })
                            .collect();
                        let lang = if engine_cues.is_empty() {
                            String::new()
                        } else {
                            language
                        };
                        let mut engine = engine_cell
                            .try_borrow_mut()
                            .map_err(|_| NuxStatus::ReentrantCall)?;
                        engine
                            .player
                            .scene
                            .videos
                            .set_caption_track(vid, lang, engine_cues)
                            .ok_or(NuxStatus::NotFound)?;
                        occurrence.commit_runtime_change(true)
                    }
                    #[cfg(feature = "legacy-runtime")]
                    VideoTarget::Legacy(video) => {
                        let track = if owned.is_empty() {
                            None
                        } else {
                            Some(
                                CaptionTrack::new(language, owned)
                                    .map_err(|_| NuxStatus::InvalidArgument)?,
                            )
                        };
                        video
                            .with_downcast_mut::<Video, _>(|v| v.set_captions(track))
                            .ok_or(NuxStatus::NotFound)?;
                        Video::flush_property_changes(video);
                        occurrence.commit_runtime_change(true)
                    }
                }
            },
        ))
    })
}

/// Synchronously visit the current caption language and text. Views live only
/// during the callback; copy them before returning. This never consumes cues.
/// Seek, pause and independent occurrences use the same playback clock as Luau.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_caption(
    player: *const NuxPlayer,
    component_id: usize,
    callback: NuxVideoCaptionCallback,
    user_data: *mut c_void,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(player, component_id, |target, _| {
            let callback = callback.ok_or(NuxStatus::NullArgument)?;
            let (language, text) = match target {
                VideoTarget::Engine(engine_cell, vid) => {
                    let engine = engine_cell
                        .try_borrow()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    let (lang, txt) = engine
                        .player
                        .scene
                        .videos
                        .active_caption(vid)
                        .ok_or(NuxStatus::NotFound)?;
                    (lang.to_owned(), txt)
                }
                #[cfg(feature = "legacy-runtime")]
                VideoTarget::Legacy(video) => video
                    .with_downcast::<Video, _>(|v| {
                        (v.caption_language().to_owned(), v.caption_text())
                    })
                    .ok_or(NuxStatus::NotFound)?,
            };
            with_platform_callback(|| unsafe {
                callback(
                    user_data,
                    NuxStringView {
                        data: language.as_ptr().cast(),
                        len: language.len(),
                    },
                    NuxStringView {
                        data: text.as_ptr().cast(),
                        len: text.len(),
                    },
                )
            });
            Ok(())
        }))
    })
}

/// Set the loop interval in seconds. Start is inclusive, end exclusive; zero
/// end means source duration. Loop start and end are written atomically.
/// The loop property controls whether looping is enabled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_video_set_loop_range(
    player: *const NuxPlayer,
    component_id: usize,
    start_seconds: f64,
    end_seconds: f64,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        status(with_video_target(
            player,
            component_id,
            |target, occurrence| match target {
                VideoTarget::Engine(engine_cell, vid) => {
                    let mut engine = engine_cell
                        .try_borrow_mut()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    engine
                        .player
                        .scene
                        .videos
                        .set_loop_range(vid, start_seconds, end_seconds)
                        .map_err(|()| NuxStatus::InvalidArgument)?
                        .ok_or(NuxStatus::NotFound)?;
                    occurrence.commit_runtime_change(true)
                }
                #[cfg(feature = "legacy-runtime")]
                VideoTarget::Legacy(video) => {
                    video
                        .with_downcast_mut::<Video, _>(|v| {
                            v.write_property(nuxie::video::properties::Write::LoopRange {
                                start: start_seconds,
                                end: end_seconds,
                            })
                        })
                        .ok_or(NuxStatus::NotFound)?
                        .map_err(playback_status)?;
                    Video::flush_property_changes(video);
                    occurrence.commit_runtime_change(true)
                }
            },
        ))
    })
}

#[cfg(test)]
mod occurrence_tests {
    use super::*;
    use nuxie_binary::{FixtureProperty as P, FixtureRecord as R, FixtureValue as V};
    use nuxie_runtime::source::{
        core::CoreArena, nested_artboard::NestedArtboard,
        viewmodel::viewmodel_instance_artboard::ViewModelInstanceArtboard,
    };

    #[test]
    fn list_videos_keep_surviving_ids_and_reject_removed_rows() {
        use nuxie_runtime::source::{
            artboard_component_list::ArtboardComponentList,
            viewmodel::{
                viewmodel_instance::ViewModelInstance,
                viewmodel_instance_list_item::ViewModelInstanceListItem,
            },
        };
        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            R {
                type_key: 60000,
                properties: vec![P {
                    key: 60000,
                    value: V::String("asset:clip".into()),
                }],
            },
            R {
                type_key: 1,
                properties: vec![],
            },
            R {
                type_key: 559,
                properties: vec![P {
                    key: 5,
                    value: V::Uint(0),
                }],
            },
            R {
                type_key: 1,
                properties: vec![P {
                    key: 583,
                    value: V::Uint(0),
                }],
            },
            R {
                type_key: 60001,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 206,
                        value: V::Uint(0),
                    },
                ],
            },
        ];
        let bytes = nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap();
        unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
            let info = unsafe { &*info };
            assert_eq!(info.source_artboard_index, 1);
            assert_eq!(info.source_component_id, 1);
            unsafe { &mut *data.cast::<Vec<usize>>() }.push(info.component_id);
        }
        unsafe fn ids(player: *const NuxPlayer) -> Vec<usize> {
            let mut ids = Vec::new();
            assert_eq!(
                unsafe {
                    nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut ids).cast())
                },
                NuxStatus::Ok
            );
            ids.sort();
            ids
        }
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
            let host = (&*player)
                .artboard
                .instance
                .borrow()
                .object_handle(1)
                .unwrap();
            let arena = CoreArena::default();
            let make_item = || {
                let instance = arena.insert(ViewModelInstance::default());
                let mut item = ViewModelInstanceListItem::default();
                item.set_view_model_instance(Some(instance));
                arena.insert(item)
            };
            let a = make_item();
            let b = make_item();
            assert!(ids(player).is_empty());
            ArtboardComponentList::update_list_occurrence(&host, &[a.clone(), b.clone()]);
            let first = ids(player);
            assert_eq!(first.len(), 2);
            assert_ne!(first[0], first[1]);
            ArtboardComponentList::update_list_occurrence(&host, &[b.clone(), a.clone()]);
            assert_eq!(ids(player), first, "reordering preserves playback owners");
            ArtboardComponentList::update_list_occurrence(&host, &[b]);
            let surviving = ids(player);
            assert_eq!(surviving.len(), 1);
            assert!(first.contains(&surviving[0]));
            let removed = *first.iter().find(|id| **id != surviving[0]).unwrap();
            assert_eq!(
                nux_player_video_command(player, removed, 1, 0.0, 0),
                NuxStatus::NotFound
            );
            assert_eq!(
                with_video(player, surviving[0], |video, _| {
                    nuxie_runtime::source::generated::core_registry::CoreRegistry::set_bool_handle(
                        video, 60016, false,
                    );
                    Ok(())
                })
                .map(|_| NuxStatus::Ok)
                .unwrap(),
                NuxStatus::Ok
            );
            ArtboardComponentList::update_list_occurrence(&host, &[]);
            assert!(ids(player).is_empty());
            ArtboardComponentList::update_list_occurrence(&host, &[make_item()]);
            let remounted = ids(player);
            assert_eq!(remounted.len(), 1);
            assert!(!first.contains(&remounted[0]));
            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    #[test]
    fn detached_nested_video_rejects_stale_commands_and_remount_gets_a_new_id() {
        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            R {
                type_key: 60000,
                properties: vec![P {
                    key: 60000,
                    value: V::String("asset:clip".into()),
                }],
            },
            R {
                type_key: 1,
                properties: vec![],
            },
            R {
                type_key: 92,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 197,
                        value: V::Uint(1),
                    },
                ],
            },
            R {
                type_key: 1,
                properties: vec![],
            },
            R {
                type_key: 60001,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 206,
                        value: V::Uint(0),
                    },
                ],
            },
        ];
        let bytes = nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap();
        unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
            unsafe { &mut *data.cast::<Vec<usize>>() }.push(unsafe { (*info).component_id });
        }
        unsafe fn ids(player: *const NuxPlayer) -> Vec<usize> {
            let mut ids = Vec::new();
            assert_eq!(
                unsafe {
                    nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut ids).cast())
                },
                NuxStatus::Ok
            );
            ids
        }
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
            let first = ids(player);
            assert_eq!(first.len(), 1);
            let host = (&*player)
                .artboard
                .instance
                .borrow()
                .object_handle(1)
                .unwrap();
            let arena = CoreArena::default();
            let mut property = ViewModelInstanceArtboard::default();
            property.set_property_value(u32::MAX);
            let property = arena.insert(property);
            NestedArtboard::update_artboard_occurrence(&host, Some(property.clone()));
            assert!(ids(player).is_empty());
            assert_eq!(
                nux_player_video_command(player, first[0], 1, 0.0, 0),
                NuxStatus::NotFound
            );
            property.with_downcast_mut::<ViewModelInstanceArtboard, _>(|property| {
                property.set_property_value(1)
            });
            NestedArtboard::update_artboard_occurrence(&host, Some(property));
            let second = ids(player);
            assert_eq!(second.len(), 1);
            assert_ne!(first[0], second[0]);
            assert_eq!(
                nux_player_video_command(player, first[0], 1, 0.0, 0),
                NuxStatus::NotFound
            );
            assert_eq!(
                with_video(player, second[0], |video, _| {
                    nuxie_runtime::source::generated::core_registry::CoreRegistry::set_bool_handle(
                        video, 60016, false,
                    );
                    Ok(())
                })
                .map(|_| NuxStatus::Ok)
                .unwrap(),
                NuxStatus::Ok
            );
            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    #[test]
    fn script_input_video_is_enumerated_and_visible_where_its_drawable_is() {
        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            R {
                type_key: 60000,
                properties: vec![P {
                    key: 60000,
                    value: V::String("asset:clip".into()),
                }],
            },
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 7,
                        value: V::Double(200.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(120.0),
                    },
                ],
            },
            R {
                type_key: 603,
                properties: vec![P {
                    key: 5,
                    value: V::Uint(0),
                }],
            },
            R {
                type_key: 60009,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(1),
                    },
                    P {
                        key: 4,
                        value: V::String("clip".into()),
                    },
                    P {
                        key: 60049,
                        value: V::Uint(0),
                    },
                ],
            },
        ];
        let bytes = nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap();
        unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
            unsafe { &mut *data.cast::<Vec<usize>>() }.push(unsafe { (*info).component_id });
        }
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
            (&*player)
                .artboard
                .instance
                .borrow()
                .native_handle()
                .advance_default(0.0);
            let mut ids = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut ids).cast()),
                NuxStatus::Ok
            );
            assert_eq!(ids.len(), 1);
            let mut visible = 0u32;
            assert_eq!(
                nux_player_video_is_visible(player, ids[0], 0.0, 0.0, 200.0, 120.0, &mut visible),
                NuxStatus::Ok
            );
            assert_eq!(visible, 1);
            assert_eq!(
                nux_player_video_is_visible(
                    player,
                    ids[0],
                    300.0,
                    300.0,
                    400.0,
                    400.0,
                    &mut visible
                ),
                NuxStatus::Ok
            );
            assert_eq!(visible, 0);
            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    fn two_video_asset_script_input_file() -> Vec<u8> {
        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(0),
                    },
                    P {
                        key: 203,
                        value: V::String("reel".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:reel".into()),
                    },
                ],
            },
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(1),
                    },
                    P {
                        key: 203,
                        value: V::String("trailer".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:trailer".into()),
                    },
                ],
            },
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 7,
                        value: V::Double(200.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(120.0),
                    },
                ],
            },
            R {
                type_key: 603,
                properties: vec![P {
                    key: 5,
                    value: V::Uint(0),
                }],
            },
            R {
                type_key: 60009,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(1),
                    },
                    P {
                        key: 4,
                        value: V::String("clip".into()),
                    },
                    P {
                        key: 60049,
                        value: V::Uint(0),
                    },
                ],
            },
        ];
        nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn script_input_video_visit_videos_reports_asset_id_and_updates_on_swap() {
        let bytes = two_video_asset_script_input_file();
        unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
            let info = unsafe { &*info };
            unsafe { &mut *data.cast::<Vec<(usize, u32)>>() }
                .push((info.component_id, info.asset_id));
        }
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);

            let mut initial: Vec<(usize, u32)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut initial).cast()),
                NuxStatus::Ok
            );
            assert_eq!(initial.len(), 1);
            assert_eq!(
                initial[0].1, 0,
                "nux_player_visit_videos must report initial VideoAsset id 0"
            );

            let root = (&*player)
                .artboard
                .instance
                .borrow()
                .native_handle()
                .core_handle();
            let rust_initial = nuxie::video::artboard_videos(&root);
            assert_eq!(rust_initial.len(), 1);
            assert_eq!(
                rust_initial[0].with_downcast::<Video, _>(Video::asset_id),
                Some(0),
                "artboard_videos must report initial VideoAsset id 0"
            );

            // Mid-life swap to VideoAsset 1 ("trailer").
            let input = (&*player)
                .artboard
                .instance
                .borrow()
                .object_handle(2)
                .expect("ScriptInputVideo handle");
            assert!(
                nuxie_runtime::source::generated::core_registry::CoreRegistry::set_uint_handle(
                    &input, 60049, 1
                )
            );

            let mut swapped: Vec<(usize, u32)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut swapped).cast()),
                NuxStatus::Ok
            );
            assert_eq!(swapped.len(), 1);
            assert_ne!(swapped[0].0, initial[0].0);
            assert_eq!(
                swapped[0].1, 1,
                "nux_player_visit_videos must report updated VideoAsset id 1"
            );

            let rust_swapped = nuxie::video::artboard_videos(&root);
            assert_eq!(rust_swapped.len(), 1);
            assert_eq!(
                rust_swapped[0].with_downcast::<Video, _>(Video::asset_id),
                Some(1),
                "artboard_videos must report updated VideoAsset id 1"
            );

            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    #[test]
    fn script_input_video_swap_prunes_retired_hidden_video_ids() {
        let bytes = two_video_asset_script_input_file();
        unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
            let info = unsafe { &*info };
            unsafe { &mut *data.cast::<Vec<(usize, u32)>>() }
                .push((info.component_id, info.asset_id));
        }
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);

            let input = (&*player)
                .artboard
                .instance
                .borrow()
                .object_handle(2)
                .expect("ScriptInputVideo handle");
            let mut live = LiveVideoOccurrences::default();
            let mut hosted_index = nuxie::hosted_scene::HostedIndex::default();
            {
                let instance = (&*player).artboard.instance.borrow();
                assert_eq!(live.refresh(&instance, 0, &mut hosted_index), Ok(()));
            }
            assert_eq!(live.ids.len(), 1);
            assert_eq!(live.by_id.len(), 1);

            let mut retired_ids = Vec::new();
            let mut first: Vec<(usize, u32)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut first).cast()),
                NuxStatus::Ok
            );
            retired_ids.push(first[0].0);

            const SWITCHES: u32 = 10;
            for step in 1..=SWITCHES {
                let target_asset = step % 2;
                assert!(
                    nuxie_runtime::source::generated::core_registry::CoreRegistry::set_uint_handle(
                        &input,
                        60049,
                        target_asset
                    )
                );
                // Refresh LiveVideoOccurrences (simulating record-file visits
                // across steps where membership_revision stays unchanged on a
                // SetClass::Value asset swap).
                {
                    let instance = (&*player).artboard.instance.borrow();
                    assert_eq!(
                        live.refresh(&instance, u64::from(step), &mut hosted_index),
                        Ok(())
                    );
                }
                let mut current: Vec<(usize, u32)> = Vec::new();
                assert_eq!(
                    nux_player_visit_videos(
                        player,
                        Some(collect),
                        ptr::from_mut(&mut current).cast()
                    ),
                    NuxStatus::Ok
                );
                assert_eq!(current.len(), 1);
                if step < SWITCHES {
                    retired_ids.push(current[0].0);
                }
            }

            assert_eq!(
                live.ids.len(),
                1,
                "LiveVideoOccurrences::ids must drop retired hidden videos after {SWITCHES} swaps"
            );
            assert_eq!(
                live.by_id.len(),
                1,
                "LiveVideoOccurrences::by_id must drop retired hidden videos after {SWITCHES} swaps"
            );
            assert_eq!(
                (&*player)
                    .artboard
                    .video_occurrences
                    .borrow()
                    .legacy
                    .ids
                    .len(),
                1,
                "LegacyVideoOccurrences::ids must stay at 1 entry after {SWITCHES} swaps"
            );
            for retired in retired_ids {
                assert_eq!(
                    nux_player_video_command(player, retired, 1, 0.0, 0),
                    NuxStatus::NotFound
                );
            }

            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    #[test]
    fn script_input_video_bound_after_listing_is_listed_immediately_without_advance() {
        // Hosted-scene root ("$nuxie.page" + "screens" ArtboardComponentList) so
        // nux_player_visit_videos goes through LiveVideoOccurrences' cache.
        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(0),
                    },
                    P {
                        key: 203,
                        value: V::String("reel".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:reel".into()),
                    },
                ],
            },
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(1),
                    },
                    P {
                        key: 203,
                        value: V::String("trailer".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:trailer".into()),
                    },
                ],
            },
            // 0: Artboard "$nuxie.page"
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 4,
                        value: V::String("$nuxie.page".into()),
                    },
                    P {
                        key: 7,
                        value: V::Double(200.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(120.0),
                    },
                ],
            },
            // 1: ArtboardComponentList "screens" (opts root into hosted_scene)
            R {
                type_key: 559,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 4,
                        value: V::String("screens".into()),
                    },
                ],
            },
            // 2: ScriptedDrawable
            R {
                type_key: 603,
                properties: vec![P {
                    key: 5,
                    value: V::Uint(0),
                }],
            },
            // 3: ScriptInputVideo with no asset bound initially (assetId = u32::MAX)
            R {
                type_key: 60009,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(2),
                    },
                    P {
                        key: 4,
                        value: V::String("clip".into()),
                    },
                    P {
                        key: 60049,
                        value: V::Uint(u64::from(u32::MAX)),
                    },
                ],
            },
        ];
        let bytes = nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap();
        unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
            let info = unsafe { &*info };
            unsafe { &mut *data.cast::<Vec<(usize, u32)>>() }
                .push((info.component_id, info.asset_id));
        }
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);

            // First listing in step 0: no video asset is bound yet.
            let mut before: Vec<(usize, u32)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut before).cast()),
                NuxStatus::Ok
            );
            assert!(
                (&*player)
                    .artboard
                    .video_occurrences
                    .borrow()
                    .has_live_bookkeeping(),
                "hosted scene must exercise LiveVideoOccurrences cache"
            );
            assert!(before.is_empty(), "unbound video input must not list yet");

            // Bind VideoAsset 0 in the same scene step (no advance).
            let input = (&*player)
                .artboard
                .instance
                .borrow()
                .object_handle(3)
                .expect("ScriptInputVideo handle");
            assert!(
                nuxie_runtime::script_input_media::ScriptInputVideo::set_asset_id_handle(&input, 0)
            );

            // Listing again in the same step must immediately include the newly bound video.
            let mut after_bind: Vec<(usize, u32)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut after_bind).cast()
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                after_bind.len(),
                1,
                "newly bound ScriptInputVideo must be listed without waiting for an advance"
            );
            assert_eq!(after_bind[0].1, 0);

            let mut visible = 0u32;
            assert_eq!(
                nux_player_video_is_visible(
                    player,
                    after_bind[0].0,
                    0.0,
                    0.0,
                    200.0,
                    120.0,
                    &mut visible
                ),
                NuxStatus::Ok
            );
            assert_eq!(visible, 1);

            // Unbind in the same step: must disappear immediately and reject commands.
            assert!(
                nuxie_runtime::script_input_media::ScriptInputVideo::set_asset_id_handle(
                    &input,
                    u32::MAX
                )
            );
            let mut after_unbind: Vec<(usize, u32)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut after_unbind).cast()
                ),
                NuxStatus::Ok
            );
            assert!(after_unbind.is_empty());
            assert_eq!(
                nux_player_video_command(player, after_bind[0].0, 1, 0.0, 0),
                NuxStatus::NotFound
            );

            // Re-bind to VideoAsset 1 in the same step: must appear immediately with asset_id 1.
            assert!(
                nuxie_runtime::script_input_media::ScriptInputVideo::set_asset_id_handle(&input, 1)
            );
            let mut after_rebind: Vec<(usize, u32)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut after_rebind).cast()
                ),
                NuxStatus::Ok
            );
            assert_eq!(after_rebind.len(), 1);
            assert_eq!(after_rebind[0].1, 1);
            assert_ne!(after_rebind[0].0, after_bind[0].0);

            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    #[test]
    fn command_created_video_lists_plays_and_drops_in_same_step() {
        use crate::player_driver::{
            NUX_SCENE_COMMAND_OBJECT_LOADED, NuxPlayerDriver, NuxPlayerDriverRound,
            NuxSceneCommandOutcome, NuxSceneObject, NuxSceneWriter, nux_player_driver_set,
            nux_scene_writer_apply_commands,
        };
        use nuxie::page_player::command_buffer::encode_commands;
        use nuxie::page_player::{Command, CommandValue, ObjectRef};
        use nuxie_binary::{FixtureProperty as P, FixtureRecord as R, FixtureValue as V};

        // Hosted-scene root ("$nuxie.page" + "screens" ArtboardComponentList) so
        // nux_player_visit_videos goes through LiveVideoOccurrences' cache.
        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            // Asset 0: VideoAsset "clip"
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(0),
                    },
                    P {
                        key: 203,
                        value: V::String("clip".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:clip".into()),
                    },
                ],
            },
            R {
                type_key: 106,
                properties: vec![P {
                    key: 212,
                    value: V::Bytes(b"clipbytes".to_vec()),
                }],
            },
            // Asset 1: ImageAsset "poster"
            R {
                type_key: 105,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(1),
                    },
                    P {
                        key: 203,
                        value: V::String("poster".into()),
                    },
                ],
            },
            // 0: Artboard "$nuxie.page"
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 4,
                        value: V::String("$nuxie.page".into()),
                    },
                    P {
                        key: 7,
                        value: V::Double(200.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(120.0),
                    },
                ],
            },
            // 1: ArtboardComponentList "screens" (opts root into hosted_scene)
            R {
                type_key: 559,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 4,
                        value: V::String("screens".into()),
                    },
                ],
            },
        ];
        let bytes = nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap();

        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            max_embedded_bytes: 1024,
            ..Default::default()
        };
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );

        unsafe extern "C" fn collect(user_data: *mut c_void, info: *const NuxVideoInfo) {
            let info = unsafe { &*info };
            let out = unsafe { &mut *(user_data as *mut Vec<(usize, u32, u32, usize)>) };
            out.push((
                info.component_id,
                info.asset_id,
                info.wants_play,
                info.embedded_bytes.len,
            ));
        }

        unsafe extern "C" fn collect_action(user_data: *mut c_void, action: *const NuxVideoAction) {
            let action = unsafe { &*action };
            let out = unsafe { &mut *(user_data as *mut Vec<u32>) };
            out.push(action.kind);
        }

        struct DriverState {
            pending: Option<Vec<u8>>,
        }

        unsafe extern "C" fn drive(
            user_data: *mut c_void,
            _round: *const NuxPlayerDriverRound,
            writer: *mut NuxSceneWriter,
        ) -> NuxStatus {
            let state = unsafe { &mut *user_data.cast::<DriverState>() };
            let Some(cmd_bytes) = state.pending.take() else {
                return NuxStatus::Ok;
            };
            let target = NuxSceneObject {
                struct_size: u32::try_from(size_of::<NuxSceneObject>()).unwrap(),
                local_id: 0,
                path: ptr::null(),
                path_len: 0,
                row_keys: ptr::null(),
                row_key_count: 0,
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                created_id: 0,
            };
            let mut outcome: NuxSceneCommandOutcome = unsafe { std::mem::zeroed() };
            outcome.struct_size = u32::try_from(size_of::<NuxSceneCommandOutcome>()).unwrap();
            unsafe {
                nux_scene_writer_apply_commands(
                    writer,
                    &target,
                    cmd_bytes.as_ptr(),
                    cmd_bytes.len(),
                    &mut outcome,
                )
            }
        }

        let key = |kind_name: &str, prop_name: &str| {
            let def = nuxie_schema::definition_by_name(kind_name).expect("kind");
            std::iter::once(def)
                .chain(
                    def.ancestors
                        .iter()
                        .filter_map(|name| nuxie_schema::definition_by_name(name)),
                )
                .flat_map(|d| d.properties.iter())
                .find(|p| p.name == prop_name)
                .expect("property")
                .key
                .int
        };
        let kind_id = |kind_name: &str| {
            nuxie_schema::definition_by_name(kind_name)
                .expect("kind")
                .type_key
                .int
        };

        let create_bytes = encode_commands(&[
            Command::Create {
                id: 100,
                kind: kind_id("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 101,
                kind: kind_id("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(100)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(100),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(101)),
            },
            Command::Create {
                id: 102,
                kind: kind_id("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(100)),
                after: Some(ObjectRef::Id(101)),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("LayoutCssStyle", "width"),
                value: CommandValue::Number(40.0),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("LayoutCssStyle", "height"),
                value: CommandValue::Number(24.0),
            },
            Command::Create {
                id: 103,
                kind: Video::TYPE_KEY,
                parent: Some(ObjectRef::Id(100)),
                after: Some(ObjectRef::Id(102)),
            },
            Command::Set {
                object: ObjectRef::Id(103),
                property: key("Video", "assetId"),
                value: CommandValue::Asset("clip".into()),
            },
            Command::Set {
                object: ObjectRef::Id(103),
                property: key("Video", "posterAssetId"),
                value: CommandValue::Asset("poster".into()),
            },
            Command::Set {
                object: ObjectRef::Id(103),
                property: key("Video", "autoplay"),
                value: CommandValue::Unsigned(1),
            },
        ])
        .expect("create batch encodes");
        let sleep_bytes = encode_commands(&[Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: true,
        }])
        .expect("sleep batch encodes");
        let wake_bytes = encode_commands(&[Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: false,
        }])
        .expect("wake batch encodes");
        let drop_bytes = encode_commands(&[Command::Drop {
            element: ObjectRef::Id(100),
            exit: None,
        }])
        .expect("drop batch encodes");

        let mut driver_state = DriverState { pending: None };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
            let driver = NuxPlayerDriver {
                struct_size: u32::try_from(size_of::<NuxPlayerDriver>()).unwrap(),
                context: ptr::from_mut(&mut driver_state).cast(),
                drive: Some(drive),
                release: None,
            };
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);

            // Initial listing populates LiveVideoOccurrences' empty cache.
            let mut before: Vec<(usize, u32, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut before).cast()),
                NuxStatus::Ok
            );
            assert!(
                (&*player)
                    .artboard
                    .video_occurrences
                    .borrow()
                    .has_live_bookkeeping(),
                "hosted scene must exercise LiveVideoOccurrences cache"
            );
            assert!(before.is_empty());

            // Apply Video create batch through nux_scene_writer_apply_commands
            // while holding scene_step constant to verify video revision refresh.
            let step_before = (&*player).artboard.scene_step.get();
            driver_state.pending = Some(create_bytes);
            let step = NuxPlayerStep {
                elapsed_seconds: 0.0,
                ..NuxPlayerStep::default()
            };
            let mut step_result = ptr::null_mut();
            assert_eq!(
                nux_player_step(player, &step, &mut step_result),
                NuxStatus::Ok
            );
            nux_player_step_result_free(step_result);
            (&*player).artboard.scene_step.set(step_before);

            let mut after_create: Vec<(usize, u32, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut after_create).cast()
                ),
                NuxStatus::Ok
            );
            assert_eq!(after_create.len(), 1);
            let (occurrence_id, asset_id, wants_play, encoded_len) = after_create[0];
            assert_eq!(asset_id, 0);
            assert_eq!(wants_play, 1);
            assert_eq!(encoded_len, b"clipbytes".len());

            // Observing opened through CAPI emits Play (kind 0) because autoplay was set.
            let mut action_kinds: Vec<u32> = Vec::new();
            assert_eq!(
                nux_player_video_step(
                    player,
                    occurrence_id,
                    1,
                    0,
                    3.0,
                    Some(collect_action),
                    ptr::from_mut(&mut action_kinds).cast(),
                ),
                NuxStatus::Ok
            );
            assert!(
                action_kinds.contains(&0),
                "autoplay video must emit Play action on opened: {action_kinds:?}"
            );

            // Sleep the owning box: the video leaves active listings and reports
            // invisible while staying addressable for host control, then returns
            // under the same occurrence id when woken.
            driver_state.pending = Some(sleep_bytes);
            let mut step_result = ptr::null_mut();
            assert_eq!(
                nux_player_step(player, &step, &mut step_result),
                NuxStatus::Ok
            );
            nux_player_step_result_free(step_result);
            (&*player).artboard.scene_step.set(step_before);

            let mut while_sleeping: Vec<(usize, u32, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut while_sleeping).cast()
                ),
                NuxStatus::Ok
            );
            assert!(
                while_sleeping.is_empty(),
                "sleeping video must leave active listing: {while_sleeping:?}"
            );
            let mut visible = 99u32;
            assert_eq!(
                nux_player_video_is_visible(
                    player,
                    occurrence_id,
                    0.0,
                    0.0,
                    400.0,
                    400.0,
                    &mut visible
                ),
                NuxStatus::Ok
            );
            assert_eq!(visible, 0, "sleeping video must report invisible");
            assert_eq!(
                nux_player_video_command(player, occurrence_id, 1, 0.0, 0),
                NuxStatus::Ok,
                "sleeping video must remain addressable for control"
            );

            driver_state.pending = Some(wake_bytes);
            let mut step_result = ptr::null_mut();
            assert_eq!(
                nux_player_step(player, &step, &mut step_result),
                NuxStatus::Ok
            );
            nux_player_step_result_free(step_result);
            (&*player).artboard.scene_step.set(step_before);

            let mut after_wake: Vec<(usize, u32, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut after_wake).cast()
                ),
                NuxStatus::Ok
            );
            assert_eq!(after_wake.len(), 1);
            assert_eq!(after_wake[0].0, occurrence_id);

            // Drop the owning box through nux_scene_writer_apply_commands, still
            // holding scene_step constant, and verify immediate removal.
            driver_state.pending = Some(drop_bytes);
            let mut step_result = ptr::null_mut();
            assert_eq!(
                nux_player_step(player, &step, &mut step_result),
                NuxStatus::Ok
            );
            nux_player_step_result_free(step_result);
            (&*player).artboard.scene_step.set(step_before);

            let mut after_drop: Vec<(usize, u32, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut after_drop).cast()
                ),
                NuxStatus::Ok
            );
            assert!(after_drop.is_empty());
            assert_eq!(
                nux_player_video_command(player, occurrence_id, 1, 0.0, 0),
                NuxStatus::NotFound
            );

            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    #[test]
    fn nested_artboard_video_inside_sleeping_row_hides_and_wakes() {
        use crate::player_driver::{
            NUX_SCENE_COMMAND_OBJECT_LOADED, NuxPlayerDriver, NuxPlayerDriverRound,
            NuxSceneCommandOutcome, NuxSceneObject, NuxSceneWriter, nux_player_driver_set,
            nux_scene_writer_apply_commands,
        };
        use nuxie::page_player::command_buffer::encode_commands;
        use nuxie::page_player::{Command, ObjectRef};
        use nuxie_binary::{FixtureProperty as P, FixtureRecord as R, FixtureValue as V};

        // Hosted-scene root ("$nuxie.page" + "screens") with a LayoutComponent
        // row (slot 2) holding a NestedArtboard (slot 4) that mounts artboard 1,
        // which contains a Video (type 60001) referencing VideoAsset 0.
        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            // Asset 0: VideoAsset "clip"
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(0),
                    },
                    P {
                        key: 203,
                        value: V::String("clip".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:clip".into()),
                    },
                    P {
                        key: 207,
                        value: V::Double(120.0),
                    },
                    P {
                        key: 208,
                        value: V::Double(200.0),
                    },
                ],
            },
            R {
                type_key: 106,
                properties: vec![P {
                    key: 212,
                    value: V::Bytes(b"nestedclip".to_vec()),
                }],
            },
            // Artboard 0: "$nuxie.page"
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 4,
                        value: V::String("$nuxie.page".into()),
                    },
                    P {
                        key: 7,
                        value: V::Double(200.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(120.0),
                    },
                ],
            },
            // 1: ArtboardComponentList "screens"
            R {
                type_key: 559,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 4,
                        value: V::String("screens".into()),
                    },
                ],
            },
            // 2: LayoutComponent row_a
            R {
                type_key: 409,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 4,
                        value: V::String("row_a".into()),
                    },
                    P {
                        key: 7,
                        value: V::Double(200.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(120.0),
                    },
                    P {
                        key: 494,
                        value: V::Uint(3),
                    },
                ],
            },
            // 3: LayoutComponentStyle for row_a
            R {
                type_key: 407,
                properties: vec![P {
                    key: 5,
                    value: V::Uint(2),
                }],
            },
            // 4: NestedArtboard inside row_a mounting artboard 1
            R {
                type_key: 92,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(2),
                    },
                    P {
                        key: 4,
                        value: V::String("nested_video_host".into()),
                    },
                    P {
                        key: 197,
                        value: V::Uint(1),
                    },
                ],
            },
            // Artboard 1: child artboard holding a Video (type 60001)
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 4,
                        value: V::String("child_video_board".into()),
                    },
                    P {
                        key: 7,
                        value: V::Double(200.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(120.0),
                    },
                ],
            },
            R {
                type_key: 60001,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 4,
                        value: V::String("nested_video".into()),
                    },
                    P {
                        key: 206,
                        value: V::Uint(0),
                    },
                ],
            },
        ];
        let bytes = nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap();

        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            max_embedded_bytes: 1024,
            ..Default::default()
        };
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );

        unsafe extern "C" fn collect(user_data: *mut c_void, info: *const NuxVideoInfo) {
            let info = unsafe { &*info };
            let out = unsafe { &mut *(user_data as *mut Vec<(usize, u32, usize)>) };
            out.push((info.component_id, info.asset_id, info.embedded_bytes.len));
        }

        struct DriverState {
            pending: Option<Vec<u8>>,
        }

        unsafe extern "C" fn drive(
            user_data: *mut c_void,
            _round: *const NuxPlayerDriverRound,
            writer: *mut NuxSceneWriter,
        ) -> NuxStatus {
            let state = unsafe { &mut *user_data.cast::<DriverState>() };
            let Some(cmd_bytes) = state.pending.take() else {
                return NuxStatus::Ok;
            };
            let target = NuxSceneObject {
                struct_size: u32::try_from(size_of::<NuxSceneObject>()).unwrap(),
                local_id: 0,
                path: ptr::null(),
                path_len: 0,
                row_keys: ptr::null(),
                row_key_count: 0,
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                created_id: 0,
            };
            let mut outcome: NuxSceneCommandOutcome = unsafe { std::mem::zeroed() };
            outcome.struct_size = u32::try_from(size_of::<NuxSceneCommandOutcome>()).unwrap();
            unsafe {
                nux_scene_writer_apply_commands(
                    writer,
                    &target,
                    cmd_bytes.as_ptr(),
                    cmd_bytes.len(),
                    &mut outcome,
                )
            }
        }

        let sleep_bytes = encode_commands(&[Command::Sleep {
            ids: vec![ObjectRef::Loaded(2)],
            asleep: true,
        }])
        .expect("sleep batch encodes");
        let wake_bytes = encode_commands(&[Command::Sleep {
            ids: vec![ObjectRef::Loaded(2)],
            asleep: false,
        }])
        .expect("wake batch encodes");

        let mut driver_state = DriverState { pending: None };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
            let driver = NuxPlayerDriver {
                struct_size: u32::try_from(size_of::<NuxPlayerDriver>()).unwrap(),
                context: ptr::from_mut(&mut driver_state).cast(),
                drive: Some(drive),
                release: None,
            };
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);

            let step = NuxPlayerStep {
                elapsed_seconds: 0.0,
                ..NuxPlayerStep::default()
            };
            let mut step_result = ptr::null_mut();
            assert_eq!(
                nux_player_step(player, &step, &mut step_result),
                NuxStatus::Ok
            );
            nux_player_step_result_free(step_result);

            // Initially awake: nested artboard's video is listed and visible.
            let mut before: Vec<(usize, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut before).cast()),
                NuxStatus::Ok
            );
            assert_eq!(before.len(), 1, "nested video must be active initially");
            let occurrence_id = before[0].0;
            assert_eq!(before[0].1, 0);
            assert_eq!(before[0].2, b"nestedclip".len());
            let mut visible = 99u32;
            assert_eq!(
                nux_player_video_is_visible(
                    player,
                    occurrence_id,
                    0.0,
                    0.0,
                    200.0,
                    120.0,
                    &mut visible
                ),
                NuxStatus::Ok
            );
            assert_eq!(visible, 1, "awake nested video must report visible");

            // Sleep row_a (holding scene_step constant to verify immediate revision refresh).
            let step_before = (&*player).artboard.scene_step.get();
            driver_state.pending = Some(sleep_bytes);
            let mut step_result = ptr::null_mut();
            assert_eq!(
                nux_player_step(player, &step, &mut step_result),
                NuxStatus::Ok
            );
            nux_player_step_result_free(step_result);
            (&*player).artboard.scene_step.set(step_before);

            let mut while_sleeping: Vec<(usize, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut while_sleeping).cast()
                ),
                NuxStatus::Ok
            );
            assert!(
                while_sleeping.is_empty(),
                "nested video under sleeping row must leave active listing: {while_sleeping:?}"
            );
            assert_eq!(
                nux_player_video_is_visible(
                    player,
                    occurrence_id,
                    0.0,
                    0.0,
                    200.0,
                    120.0,
                    &mut visible
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                visible, 0,
                "nested video under sleeping row must report invisible"
            );
            assert_eq!(
                nux_player_video_command(player, occurrence_id, 1, 0.0, 0),
                NuxStatus::Ok,
                "nested video under sleeping row must remain addressable"
            );

            // Wake row_a: nested video returns under the same occurrence_id and reports visible.
            driver_state.pending = Some(wake_bytes);
            let mut step_result = ptr::null_mut();
            assert_eq!(
                nux_player_step(player, &step, &mut step_result),
                NuxStatus::Ok
            );
            nux_player_step_result_free(step_result);
            (&*player).artboard.scene_step.set(step_before);

            let mut after_wake: Vec<(usize, u32, usize)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(
                    player,
                    Some(collect),
                    ptr::from_mut(&mut after_wake).cast()
                ),
                NuxStatus::Ok
            );
            assert_eq!(after_wake.len(), 1);
            assert_eq!(after_wake[0].0, occurrence_id);
            assert_eq!(
                nux_player_video_is_visible(
                    player,
                    occurrence_id,
                    0.0,
                    0.0,
                    200.0,
                    120.0,
                    &mut visible
                ),
                NuxStatus::Ok
            );
            assert_eq!(visible, 1, "woken nested video must report visible again");

            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }

    #[test]
    fn command_created_video_dynamic_source_poster_clear_and_metadata_layout() {
        use crate::player_driver::{
            NUX_SCENE_COMMAND_OBJECT_LOADED, NuxPlayerDriver, NuxPlayerDriverRound,
            NuxSceneCommandOutcome, NuxSceneObject, NuxSceneWriter, nux_player_driver_set,
            nux_scene_writer_apply_commands,
        };
        use nuxie::page_player::command_buffer::encode_commands;
        use nuxie::page_player::{Command, CommandValue, ObjectRef};
        use nuxie_binary::{FixtureProperty as P, FixtureRecord as R, FixtureValue as V};

        let records = vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            // Asset 0: VideoAsset "clip_a" (0x0 unknown dimensions initially)
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(0),
                    },
                    P {
                        key: 203,
                        value: V::String("clip_a".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:clip_a".into()),
                    },
                ],
            },
            // Asset 1: VideoAsset "clip_b" (320x180)
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(1),
                    },
                    P {
                        key: 203,
                        value: V::String("clip_b".into()),
                    },
                    P {
                        key: 60000,
                        value: V::String("asset:clip_b".into()),
                    },
                    P {
                        key: 207,
                        value: V::Double(180.0),
                    },
                    P {
                        key: 208,
                        value: V::Double(320.0),
                    },
                ],
            },
            // Asset 2: ImageAsset "poster_a"
            R {
                type_key: 105,
                properties: vec![
                    P {
                        key: 204,
                        value: V::Uint(2),
                    },
                    P {
                        key: 203,
                        value: V::String("poster_a".into()),
                    },
                ],
            },
            // 0: Artboard "$nuxie.page"
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 4,
                        value: V::String("$nuxie.page".into()),
                    },
                    P {
                        key: 7,
                        value: V::Double(400.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(300.0),
                    },
                ],
            },
            // 1: ArtboardComponentList "screens"
            R {
                type_key: 559,
                properties: vec![
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 4,
                        value: V::String("screens".into()),
                    },
                ],
            },
        ];
        let bytes = nuxie_binary::encode_runtime_file(
            &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
        )
        .unwrap();

        let key = |kind_name: &str, prop_name: &str| {
            let def = nuxie_schema::definition_by_name(kind_name).expect("kind");
            std::iter::once(def)
                .chain(
                    def.ancestors
                        .iter()
                        .filter_map(|name| nuxie_schema::definition_by_name(name)),
                )
                .flat_map(|d| d.properties.iter())
                .find(|p| p.name == prop_name)
                .expect("property")
                .key
                .int
        };
        let kind_id = |kind_name: &str| {
            nuxie_schema::definition_by_name(kind_name)
                .expect("kind")
                .type_key
                .int
        };

        struct DriverState {
            pending: Option<Vec<u8>>,
        }
        unsafe extern "C" fn drive(
            user_data: *mut c_void,
            _round: *const NuxPlayerDriverRound,
            writer: *mut NuxSceneWriter,
        ) -> NuxStatus {
            let state = unsafe { &mut *user_data.cast::<DriverState>() };
            let Some(cmd_bytes) = state.pending.take() else {
                return NuxStatus::Ok;
            };
            let target = NuxSceneObject {
                struct_size: u32::try_from(size_of::<NuxSceneObject>()).unwrap(),
                local_id: 0,
                path: ptr::null(),
                path_len: 0,
                row_keys: ptr::null(),
                row_key_count: 0,
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                created_id: 0,
            };
            let mut outcome: NuxSceneCommandOutcome = unsafe { std::mem::zeroed() };
            outcome.struct_size = u32::try_from(size_of::<NuxSceneCommandOutcome>()).unwrap();
            unsafe {
                nux_scene_writer_apply_commands(
                    writer,
                    &target,
                    cmd_bytes.as_ptr(),
                    cmd_bytes.len(),
                    &mut outcome,
                )
            }
        }
        unsafe extern "C" fn collect(user_data: *mut c_void, info: *const NuxVideoInfo) {
            let info = unsafe { &*info };
            let out = unsafe {
                &mut *(user_data as *mut Vec<(usize, u32, u32, u32, f32, f32, u32, f64)>)
            };
            out.push((
                info.component_id,
                info.asset_id,
                info.wants_play,
                info.muted,
                info.volume,
                info.rate,
                info.audio_policy,
                info.position_seconds,
            ));
        }
        unsafe extern "C" fn ignore_action(_: *mut c_void, _: *const NuxVideoAction) {}

        // Create Video with empty "" source and omitted poster, audioPolicy=3 (exclusive).
        let create_empty = encode_commands(&[
            Command::Create {
                id: 100,
                kind: kind_id("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 101,
                kind: kind_id("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(100)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(100),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(101)),
            },
            Command::Create {
                id: 102,
                kind: Video::TYPE_KEY,
                parent: Some(ObjectRef::Id(100)),
                after: Some(ObjectRef::Id(101)),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "assetId"),
                value: CommandValue::Asset(String::new()),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "audioPolicy"),
                value: CommandValue::Unsigned(3),
            },
        ])
        .unwrap();

        let bind_a_and_poster = encode_commands(&[
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "assetId"),
                value: CommandValue::Asset("clip_a".into()),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "posterAssetId"),
                value: CommandValue::Asset("poster_a".into()),
            },
        ])
        .unwrap();

        let mutate_reactive_props = encode_commands(&[
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "muted"),
                value: CommandValue::Bool(true),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "loop"),
                value: CommandValue::Bool(true),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "volume"),
                value: CommandValue::Number(0.6),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "playbackRate"),
                value: CommandValue::Number(2.0),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "paused"),
                value: CommandValue::Bool(false),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "position"),
                value: CommandValue::Number(1.5),
            },
        ])
        .unwrap();

        let swap_to_b = encode_commands(&[Command::Set {
            object: ObjectRef::Id(102),
            property: key("Video", "assetId"),
            value: CommandValue::Asset("clip_b".into()),
        }])
        .unwrap();

        let clear_both = encode_commands(&[
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "assetId"),
                value: CommandValue::Asset(String::new()),
            },
            Command::Set {
                object: ObjectRef::Id(102),
                property: key("Video", "posterAssetId"),
                value: CommandValue::Asset(String::new()),
            },
        ])
        .unwrap();

        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        let (mut file, mut artboard, mut player, mut result) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let mut driver_state = DriverState { pending: None };
        let step = NuxPlayerStep {
            elapsed_seconds: 0.0,
            ..NuxPlayerStep::default()
        };
        unsafe {
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                NuxStatus::Ok
            );
            nux_capi_result_free(result);
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
            let driver = NuxPlayerDriver {
                struct_size: u32::try_from(size_of::<NuxPlayerDriver>()).unwrap(),
                context: ptr::from_mut(&mut driver_state).cast(),
                drive: Some(drive),
                release: None,
            };
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);

            let run_batch = |pending: Vec<u8>, state: &mut DriverState| {
                state.pending = Some(pending);
                let mut step_result = ptr::null_mut();
                assert_eq!(
                    nux_player_step(player, &step, &mut step_result),
                    NuxStatus::Ok
                );
                nux_player_step_result_free(step_result);
            };

            // 1. Created with empty "" source and no poster: no fault, wants paused frame 0.
            run_batch(create_empty, &mut driver_state);
            let mut list: Vec<(usize, u32, u32, u32, f32, f32, u32, f64)> = Vec::new();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut list).cast()),
                NuxStatus::Ok
            );
            assert_eq!(list.len(), 1);
            let id = list[0].0;
            assert_eq!(list[0].1, u32::MAX);
            assert_eq!(list[0].6, 3); // authored audioPolicy=exclusive
            let mut vstate = NuxVideoState::default();
            assert_eq!(
                nux_player_video_state(player, id, &mut vstate),
                NuxStatus::Ok
            );
            assert_eq!(vstate.has_source, 0);
            assert_eq!(vstate.has_explicit_poster, 0);
            assert_eq!(vstate.holds_explicit_poster, 0);
            assert_eq!(vstate.wants_paused_first_frame, 1);
            assert_eq!(vstate.effective_audio_policy, 3);

            // 2. Dynamically bind clip_a + poster_a: explicit poster held while paused.
            run_batch(bind_a_and_poster, &mut driver_state);
            assert_eq!(
                nux_player_video_state(player, id, &mut vstate),
                NuxStatus::Ok
            );
            assert_eq!(vstate.has_source, 1);
            assert_eq!(vstate.has_explicit_poster, 1);
            assert_eq!(vstate.holds_explicit_poster, 1);
            assert_eq!(vstate.wants_paused_first_frame, 0);
            assert_eq!(vstate.source_generation, 1);

            // 2b. UNIV-8366 P2: presenting frame 0 via present_image while
            // holds_explicit_poster == 1 must preserve the explicit poster
            // (has_video_frame == 0) while retaining the decoded frame until play.
            assert_eq!(
                nux_player_video_step(player, id, 1, 1, 5.0, Some(ignore_action), ptr::null_mut()),
                NuxStatus::Ok
            );
            let mut frame_png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            frame_png.extend_from_slice(&4u32.to_be_bytes());
            frame_png.extend_from_slice(&4u32.to_be_bytes());
            let mut rec_factory =
                nuxie_render_api::PersistentFactory::new(nuxie_render_api::RecordingFactory::new());
            let frame_img: std::rc::Rc<dyn nuxie::RenderImage> = std::rc::Rc::from(
                nuxie_render_api::Factory::decode_image(&mut rec_factory, &frame_png).unwrap(),
            );
            with_video(player, id, |video, occurrence| {
                present_image(video, occurrence, 1, 0.0, || Ok(frame_img.clone()))
            })
            .expect("present_image succeeds while explicit poster is held");
            assert_eq!(
                nux_player_video_state(player, id, &mut vstate),
                NuxStatus::Ok
            );
            assert_eq!(vstate.holds_explicit_poster, 1);
            assert_eq!(vstate.has_video_frame, 0);

            // 3. Apply reactive props (muted=true, loop=true, volume=0.6, rate=2.0, paused=false, position=1.5).
            run_batch(mutate_reactive_props, &mut driver_state);
            assert_eq!(
                nux_player_video_state(player, id, &mut vstate),
                NuxStatus::Ok
            );
            assert_eq!(vstate.effective_audio_policy, 0); // muted => ambient (never interrupting)
            assert_eq!(vstate.looping, 1);
            assert_eq!(vstate.holds_explicit_poster, 0);
            // Retained frame 0 promoted immediately once playback started (before seek drained).
            assert_eq!(vstate.has_video_frame, 1);

            // 4. Swap source dynamically to clip_b: position resets to 0, reactive props preserved!
            run_batch(swap_to_b, &mut driver_state);
            list.clear();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut list).cast()),
                NuxStatus::Ok
            );
            assert_eq!(list[0].1, 1); // clip_b
            assert_eq!(list[0].2, 1); // wants_play preserved
            assert_eq!(list[0].3, 1); // muted preserved
            assert_eq!(list[0].4, 0.6); // volume preserved
            assert_eq!(list[0].5, 2.0); // rate preserved
            assert_eq!(list[0].6, 3); // authored audioPolicy preserved
            assert_eq!(list[0].7, 0.0); // position reset to 0
            assert_eq!(
                nux_player_video_state(player, id, &mut vstate),
                NuxStatus::Ok
            );
            assert_eq!(vstate.source_generation, 2);
            assert_eq!(vstate.has_duration, 0);
            assert_eq!(vstate.looping, 1);
            assert_eq!(vstate.effective_audio_policy, 0);

            // 5. Clear source & poster with "": renders empty without faulting.
            run_batch(clear_both, &mut driver_state);
            assert_eq!(
                nux_player_video_state(player, id, &mut vstate),
                NuxStatus::Ok
            );
            assert_eq!(vstate.has_source, 0);
            assert_eq!(vstate.has_explicit_poster, 0);
            assert_eq!(vstate.holds_explicit_poster, 0);
            assert_eq!(vstate.source_generation, 3);

            // 6. UNIV-8366 P1: Command::Create with out-of-range initial volume,
            // playbackRate, and position clamps cleanly and never enters Failed.
            let create_clamped = encode_commands(&[
                Command::Create {
                    id: 198,
                    kind: kind_id("LayoutComponent"),
                    parent: Some(ObjectRef::Loaded(0)),
                    after: Some(ObjectRef::Id(100)),
                },
                Command::Create {
                    id: 199,
                    kind: kind_id("LayoutComponentStyle"),
                    parent: Some(ObjectRef::Id(198)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(198),
                    property: key("LayoutComponent", "styleId"),
                    value: CommandValue::Id(ObjectRef::Id(199)),
                },
                Command::Create {
                    id: 200,
                    kind: Video::TYPE_KEY,
                    parent: Some(ObjectRef::Id(198)),
                    after: Some(ObjectRef::Id(199)),
                },
                Command::Set {
                    object: ObjectRef::Id(200),
                    property: key("Video", "assetId"),
                    value: CommandValue::Asset("clip_a".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(200),
                    property: key("Video", "volume"),
                    value: CommandValue::Number(-0.5),
                },
                Command::Set {
                    object: ObjectRef::Id(200),
                    property: key("Video", "playbackRate"),
                    value: CommandValue::Number(0.0),
                },
                Command::Set {
                    object: ObjectRef::Id(200),
                    property: key("Video", "position"),
                    value: CommandValue::Number(-2.0),
                },
                Command::Create {
                    id: 201,
                    kind: kind_id("LayoutComponent"),
                    parent: Some(ObjectRef::Loaded(0)),
                    after: Some(ObjectRef::Id(198)),
                },
                Command::Create {
                    id: 202,
                    kind: kind_id("LayoutComponentStyle"),
                    parent: Some(ObjectRef::Id(201)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(201),
                    property: key("LayoutComponent", "styleId"),
                    value: CommandValue::Id(ObjectRef::Id(202)),
                },
                Command::Create {
                    id: 203,
                    kind: Video::TYPE_KEY,
                    parent: Some(ObjectRef::Id(201)),
                    after: Some(ObjectRef::Id(202)),
                },
                Command::Set {
                    object: ObjectRef::Id(203),
                    property: key("Video", "assetId"),
                    value: CommandValue::Asset("clip_b".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(203),
                    property: key("Video", "volume"),
                    value: CommandValue::Number(1.75),
                },
                Command::Set {
                    object: ObjectRef::Id(203),
                    property: key("Video", "playbackRate"),
                    value: CommandValue::Number(8.0),
                },
            ])
            .unwrap();
            run_batch(create_clamped, &mut driver_state);
            list.clear();
            assert_eq!(
                nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut list).cast()),
                NuxStatus::Ok
            );
            assert_eq!(list.len(), 3);
            let low = list
                .iter()
                .find(|entry| entry.1 == 0)
                .expect("clip_a video");
            assert_eq!(low.4, 0.0); // volume clamped from -0.5 -> 0.0
            assert_eq!(low.5, 0.25); // playbackRate clamped from 0.0 -> 0.25
            assert_eq!(low.7, 0.0); // position clamped from -2.0 -> 0.0
            let high = list
                .iter()
                .find(|entry| entry.1 == 1)
                .expect("clip_b video");
            assert_eq!(high.4, 1.0); // volume clamped from 1.75 -> 1.0
            assert_eq!(high.5, 4.0); // playbackRate clamped from 8.0 -> 4.0
            for entry in [low, high] {
                with_video(player, entry.0, |video, _| {
                    let state = video
                        .with_downcast::<Video, _>(|v| v.playback.state())
                        .expect("video");
                    assert_eq!(state, PlaybackState::Opening);
                    Ok(())
                })
                .expect("clamped video is in Opening state, not Failed");
            }

            nux_player_free(player);
            nux_artboard_instance_free(artboard);
            nux_file_free(file);
        }
    }
}
