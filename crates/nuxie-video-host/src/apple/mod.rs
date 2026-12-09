//! AVFoundation playback without a native view overlay. AVPlayer owns A/V
//! timing; each frame is handed over in AVFoundation's IOSurface-backed pixel
//! buffer, which the Metal renderer samples in place. This path does not claim
//! a known hardware decode path. All methods, including Drop, run on the main
//! thread.
use nuxie_runtime::video::playback::{
    AudioPolicy, Command, DecoderAction, Playback, SuspensionReason,
};
use std::{
    ffi::{CString, c_char, c_void},
    marker::PhantomData,
    ptr::NonNull,
    rc::Rc,
};

unsafe extern "C" {
    fn nux_video_apple_is_main_thread() -> bool;
    fn nux_video_apple_open(source: *const c_char, generation: u64) -> *mut c_void;
    fn nux_video_apple_close(handle: *mut c_void);
    fn nux_video_apple_clock(
        handle: *mut c_void,
        generation: *mut u64,
        seconds: *mut f64,
        rate: *mut f64,
        playing: *mut bool,
    ) -> bool;
    fn nux_video_apple_audio_policy(handle: *mut c_void, policy: u32, managed: bool);
    fn nux_video_apple_audio_status(handle: *mut c_void) -> u32;
    fn nux_video_apple_action(handle: *mut c_void, action: i32, value: f64, generation: u64);
    fn nux_video_apple_poll(
        handle: *mut c_void,
        generation: *mut u64,
        time: *mut f64,
        width: *mut u32,
        height: *mut u32,
    ) -> i32;
    fn nux_video_apple_take_pixel_buffer(handle: *mut c_void) -> *mut c_void;
    fn nux_video_apple_pixel_buffer_release(pixel_buffer: *mut c_void);
    fn nux_video_apple_pixel_buffer_read_rgba(
        pixel_buffer: *mut c_void,
        out: *mut u8,
        capacity: usize,
    ) -> bool;
    fn nux_video_apple_pixel_buffer_first_pixel(pixel_buffer: *mut c_void, out: *mut u8) -> bool;
    fn nux_video_apple_pump(seconds: f64);
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppleError {
    MainThreadRequired,
    InvalidSource,
    UnsupportedDecodeMode,
    OpenFailed,
    DecodeFailed,
    FrameTooLarge,
    SourceMaterializationFailed,
    Disposed,
}

pub use crate::scene::{Frame, FramePixels};

/// A decoded frame in AVFoundation's IOSurface-backed 32BGRA `CVPixelBuffer`.
/// Pass it to `NativeMetalFactory::import_pixel_buffer` or
/// `nux_player_video_present_metal_pixel_buffer`, which sample it in place and
/// hold their own reference; `read_rgba` copies it to the CPU for checks.
/// Dropping it releases this reference.
pub struct PixelBuffer {
    buffer: NonNull<c_void>,
    width: u32,
    height: u32,
}

impl PixelBuffer {
    /// The `CVPixelBufferRef`, valid while this value lives.
    pub fn as_ptr(&self) -> NonNull<c_void> {
        self.buffer
    }

    /// The top-left pixel as RGBA, a color oracle that copies four bytes.
    pub fn first_pixel(&self) -> Option<[u8; 4]> {
        let mut pixel = [0; 4];
        unsafe {
            nux_video_apple_pixel_buffer_first_pixel(self.buffer.as_ptr(), pixel.as_mut_ptr())
        }
        .then_some(pixel)
    }

    /// Top-row-first RGBA bytes, the frame's pixels as the byte path reads them.
    pub fn read_rgba(&self) -> Option<Vec<u8>> {
        let mut rgba = vec![0; self.width as usize * self.height as usize * 4];
        unsafe {
            nux_video_apple_pixel_buffer_read_rgba(
                self.buffer.as_ptr(),
                rgba.as_mut_ptr(),
                rgba.len(),
            )
        }
        .then_some(rgba)
    }
}

impl Drop for PixelBuffer {
    fn drop(&mut self) {
        unsafe { nux_video_apple_pixel_buffer_release(self.buffer.as_ptr()) }
    }
}
pub enum Observation {
    Ready {
        generation: u64,
        duration: f64,
    },
    Playing(u64),
    Ended(u64),
    Frame(Frame),
    /// Actual decoded image selected by a successful seek in this generation.
    SelectedSeekFrame(Frame),
}
/// Session ownership is explicit because AVAudioSession is process-wide.
/// Apps with an existing audio engine keep ownership and implement authored
/// mix/duck/exclusive policy themselves. RuntimeManaged delegates ownership
/// while any audible video is playing; muted videos never activate a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSessionOwnership {
    HostManaged,
    RuntimeManaged,
}
pub struct ApplePlayer {
    handle: Option<NonNull<c_void>>,
    max_frame_bytes: usize,
    _main_thread: PhantomData<Rc<()>>,
}
impl ApplePlayer {
    /// `source` is a retained local filename or host-resolved URL. Embedded
    /// content is materialized by the caller's cache, not per decoded frame.
    pub fn open(source: &str, generation: u64, max_frame_bytes: usize) -> Result<Self, AppleError> {
        Self::open_with_audio(
            source,
            generation,
            max_frame_bytes,
            AudioPolicy::Automatic,
            AudioSessionOwnership::HostManaged,
        )
    }
    pub fn open_with_audio(
        source: &str,
        generation: u64,
        max_frame_bytes: usize,
        policy: AudioPolicy,
        ownership: AudioSessionOwnership,
    ) -> Result<Self, AppleError> {
        if !unsafe { nux_video_apple_is_main_thread() } {
            return Err(AppleError::MainThreadRequired);
        }
        let source = CString::new(source).map_err(|_| AppleError::InvalidSource)?;
        let handle = NonNull::new(unsafe { nux_video_apple_open(source.as_ptr(), generation) })
            .ok_or(AppleError::OpenFailed)?;
        unsafe {
            nux_video_apple_audio_policy(
                handle.as_ptr(),
                policy as u32,
                ownership == AudioSessionOwnership::RuntimeManaged,
            );
        }
        Ok(Self {
            handle: Some(handle),
            max_frame_bytes,
            _main_thread: PhantomData,
        })
    }
    pub fn apply(&mut self, action: DecoderAction) -> Result<(), AppleError> {
        let handle = self.handle.ok_or(AppleError::Disposed)?;
        let (code, value, generation) = match action {
            DecoderAction::Play => (0, 0.0, 0),
            DecoderAction::Pause => (1, 0.0, 0),
            DecoderAction::Seek {
                seconds,
                generation,
            } if seconds.is_finite() && seconds >= 0.0 => (2, seconds, generation),
            DecoderAction::Rate(rate) if rate.is_finite() && rate > 0.0 => (3, f64::from(rate), 0),
            DecoderAction::Volume(volume)
                if volume.is_finite() && (0.0..=1.0).contains(&volume) =>
            {
                (4, f64::from(volume), 0)
            }
            DecoderAction::Dispose => {
                self.close();
                return Ok(());
            }
            _ => return Err(AppleError::InvalidSource),
        };
        unsafe {
            nux_video_apple_action(handle.as_ptr(), code, value, generation);
        }
        Ok(())
    }
    pub fn clock(&self) -> Option<crate::scene::MediaClock> {
        let handle = self.handle?;
        let (mut generation, mut seconds, mut rate, mut playing) = (0, 0.0, 0.0, false);
        let valid = unsafe {
            nux_video_apple_clock(
                handle.as_ptr(),
                &mut generation,
                &mut seconds,
                &mut rate,
                &mut playing,
            )
        };
        valid.then_some(crate::scene::MediaClock {
            generation,
            seconds,
            rate,
            playing,
        })
    }
    pub fn poll(&mut self) -> Result<Option<Observation>, AppleError> {
        let handle = self.handle.ok_or(AppleError::Disposed)?;
        let (mut generation, mut time, mut width, mut height) = (0, 0.0, 0, 0);
        let kind = unsafe {
            nux_video_apple_poll(
                handle.as_ptr(),
                &mut generation,
                &mut time,
                &mut width,
                &mut height,
            )
        };
        Ok(match kind {
            0 => None,
            1 => Some(Observation::Ready {
                generation,
                duration: time,
            }),
            2 => Some(Observation::Playing(generation)),
            3 => Some(Observation::Ended(generation)),
            4 | 5 => {
                // The budget bounds the texture each frame's RGBA would need.
                (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|n| n.checked_mul(4))
                    .filter(|&n| n > 0 && n <= self.max_frame_bytes)
                    .ok_or(AppleError::FrameTooLarge)?;
                let buffer =
                    NonNull::new(unsafe { nux_video_apple_take_pixel_buffer(handle.as_ptr()) })
                        .ok_or(AppleError::DecodeFailed)?;
                let frame = Frame {
                    generation,
                    pts: time,
                    width,
                    height,
                    pixels: FramePixels::PixelBuffer(PixelBuffer {
                        buffer,
                        width,
                        height,
                    }),
                };
                Some(if kind == 5 {
                    Observation::SelectedSeekFrame(frame)
                } else {
                    Observation::Frame(frame)
                })
            }
            _ => return Err(AppleError::DecodeFailed),
        })
    }
    /// Apply queued runtime intent, then process at most one observation. The
    /// caller uploads any returned frame into the scene's persistent factory.
    pub fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, AppleError> {
        if let Some(handle) = self.handle {
            let flags = unsafe { nux_video_apple_audio_status(handle.as_ptr()) };
            // An entire interruption may occur while the host's render loop is
            // stopped. Preserve its end edge so a still-requested play retries.
            if flags & 10 != 0 {
                for action in playback.update_suspension(SuspensionReason::Interruption, true) {
                    self.apply(action)?;
                }
            }
            if flags & 2 != 0 {
                playback
                    .enqueue(Command::Pause)
                    .map_err(|_| AppleError::DecodeFailed)?;
                for action in playback.drain_actions() {
                    self.apply(action)?;
                }
            }
            for action in playback.update_suspension(SuspensionReason::Interruption, flags & 1 != 0)
            {
                self.apply(action)?;
            }
            if flags & 4 != 0 {
                playback.observed_play_blocked(playback.generation());
            }
        }
        for action in playback.drain_actions() {
            self.apply(action)?;
        }
        if self.handle.is_none() {
            return Ok(None);
        }
        let observation = match self.poll() {
            Ok(value) => value,
            Err(error) => {
                playback.failed(playback.generation());
                self.close();
                return Err(error);
            }
        };
        let actions = match observation {
            Some(Observation::Ready {
                generation,
                duration,
            }) => playback.opened(generation, duration),
            Some(Observation::Playing(generation)) => {
                playback.observed_playing(generation);
                Vec::new()
            }
            Some(Observation::Ended(generation)) => playback.ended(generation),
            Some(Observation::SelectedSeekFrame(frame) | Observation::Frame(frame)) => {
                return Ok(Some(frame));
            }
            None => Vec::new(),
        };
        for action in actions {
            self.apply(action)?;
        }
        Ok(None)
    }
    pub fn close(&mut self) {
        if let Some(handle) = self.handle.take() {
            unsafe {
                nux_video_apple_close(handle.as_ptr());
            }
        }
    }
}
impl Drop for ApplePlayer {
    fn drop(&mut self) {
        self.close();
    }
}

/// Headless qualification helper. App hosts already drive their own main loop.
pub fn pump_run_loop(seconds: f64) -> Result<(), AppleError> {
    if !unsafe { nux_video_apple_is_main_thread() } {
        return Err(AppleError::MainThreadRequired);
    }
    if !seconds.is_finite() || !(0.0..=0.1).contains(&seconds) {
        return Err(AppleError::InvalidSource);
    }
    unsafe {
        nux_video_apple_pump(seconds);
    }
    Ok(())
}

/// Connect a player to the live scene occurrence controlled by Luau/Journeys.
/// Upload must use the same persistent factory used to import the scene.
pub struct AppleScenePlayer {
    scene: crate::scene::ScenePlayer<ApplePlayer>,
    source_generation: u64,
    embedded_cache: Option<(std::path::PathBuf, usize)>,
    source_resolver: Option<crate::scene::SourceResolver>,
    policy: AudioPolicy,
    ownership: AudioSessionOwnership,
    max_frame_bytes: usize,
    clock: std::time::Instant,
    // Declared after `scene` so the decoder closes before any embedded
    // file lease inside `source` is removed.
    source: crate::source::CommittedFileSource,
}
impl AppleScenePlayer {
    pub fn clock(&self) -> Option<crate::scene::MediaClock> {
        self.scene.clock()
    }

    pub fn set_embedded_cache(
        &mut self,
        directory: impl Into<std::path::PathBuf>,
        max_source_bytes: usize,
    ) {
        self.embedded_cache = Some((directory.into(), max_source_bytes));
    }

    pub fn clear_embedded_cache(&mut self) {
        self.embedded_cache = None;
    }

    pub fn set_source_resolver(&mut self, resolver: impl FnMut(&str) -> Option<String> + 'static) {
        self.source_resolver = Some(Box::new(resolver));
    }

    pub fn clear_source_resolver(&mut self) {
        self.source_resolver = None;
    }

    pub fn open(
        video: nuxie_runtime::source::core::CoreHandle,
        source: &str,
        max_frame_bytes: usize,
    ) -> Result<Self, AppleError> {
        Self::open_with_audio(
            video,
            source,
            max_frame_bytes,
            AudioSessionOwnership::HostManaged,
        )
    }
    pub fn open_with_audio(
        video: nuxie_runtime::source::core::CoreHandle,
        source: &str,
        max_frame_bytes: usize,
        ownership: AudioSessionOwnership,
    ) -> Result<Self, AppleError> {
        let policy = video
            .with_downcast::<nuxie_runtime::video::Video, _>(|v| v.playback.settings().audio_policy)
            .ok_or(AppleError::InvalidSource)?;
        let policy = match policy {
            0 => AudioPolicy::Automatic,
            1 => AudioPolicy::Mix,
            2 => AudioPolicy::Duck,
            3 => AudioPolicy::Exclusive,
            _ => return Err(AppleError::InvalidSource),
        };
        let scene = crate::scene::ScenePlayer::new(video, 5.0, true)
            .map_err(|_| AppleError::InvalidSource)?;
        let source_generation = scene.source_generation().ok_or(AppleError::InvalidSource)?;
        let asset = crate::scene::read_video_asset_source(scene.video());
        let source = crate::source::CommittedFileSource::from_external(source.to_owned(), asset);
        Ok(Self {
            scene,
            source_generation,
            embedded_cache: None,
            source_resolver: None,
            policy,
            ownership,
            max_frame_bytes,
            clock: std::time::Instant::now(),
            source,
        })
    }
    pub fn open_embedded(
        video: nuxie_runtime::source::core::CoreHandle,
        directory: &std::path::Path,
        max_source_bytes: usize,
        max_frame_bytes: usize,
        ownership: AudioSessionOwnership,
    ) -> Result<Self, AppleError> {
        let asset = video
            .with_downcast::<nuxie_runtime::video::Video, _>(|v| v.asset())
            .flatten()
            .ok_or(AppleError::InvalidSource)?;
        let bytes = asset
            .with_downcast::<nuxie_runtime::video::VideoAsset, _>(|a| a.encoded_bytes())
            .flatten()
            .ok_or(AppleError::InvalidSource)?;
        let lease = crate::source::EmbeddedFile::materialize(directory, &bytes, max_source_bytes)
            .map_err(|_| AppleError::SourceMaterializationFailed)?;
        let committed = crate::source::CommittedFileSource::from_embedded(bytes, lease)
            .map_err(|_| AppleError::InvalidSource)?;
        let mut player =
            Self::open_with_audio(video, committed.path(), max_frame_bytes, ownership)?;
        player.embedded_cache = Some((directory.to_path_buf(), max_source_bytes));
        player.source = committed;
        Ok(player)
    }
    /// Call from lifecycle callbacks even when frame updates are stopped.
    pub fn set_suspended(
        &mut self,
        reason: nuxie_runtime::video::playback::SuspensionReason,
        suspended: bool,
    ) -> Result<(), AppleError> {
        self.scene
            .set_suspended(reason, suspended)
            .map_err(|error| match error {
                crate::scene::SceneError::Decoder(error) => error,
                _ => AppleError::InvalidSource,
            })
    }
    /// Replace a resolved external source; caller retains acquisition policy.
    pub fn replace_source(
        &mut self,
        source: &str,
        settings: nuxie_runtime::video::playback::PlaybackSettings,
    ) -> Result<u64, AppleError> {
        if source.is_empty() || source.as_bytes().contains(&0) {
            return Err(AppleError::InvalidSource);
        }
        let policy = match settings.audio_policy {
            0 => AudioPolicy::Automatic,
            1 => AudioPolicy::Mix,
            2 => AudioPolicy::Duck,
            3 => AudioPolicy::Exclusive,
            _ => return Err(AppleError::InvalidSource),
        };
        let generation = self
            .scene
            .replace_source(settings)
            .map_err(|_| AppleError::InvalidSource)?;
        let asset = crate::scene::read_video_asset_source(self.scene.video());
        // The old decoder has closed before any extracted file lease in `self.source` is removed.
        self.source = crate::source::CommittedFileSource::from_external(source.into(), asset);
        self.source_generation = self
            .scene
            .source_generation()
            .ok_or(AppleError::InvalidSource)?;
        self.policy = policy;
        Ok(generation)
    }
    fn refresh_source_if_replaced(&mut self) -> Result<(), AppleError> {
        let current = self
            .scene
            .source_generation()
            .ok_or(AppleError::InvalidSource)?;
        if current == self.source_generation {
            return Ok(());
        }
        self.scene
            .close_stale_decoder()
            .map_err(|error| match error {
                crate::scene::SceneError::Decoder(error) => error,
                _ => AppleError::InvalidSource,
            })?;
        match self.source.resolve_replacement(
            self.scene.video(),
            self.embedded_cache
                .as_ref()
                .map(|(dir, max)| (dir.as_path(), *max)),
            self.source_resolver.as_mut(),
            |path| !path.as_bytes().contains(&0),
        ) {
            Ok(Some(next)) => {
                self.source = next;
                self.source_generation = current;
                Ok(())
            }
            Ok(None) => {
                self.source_generation = current;
                Ok(())
            }
            Err(crate::source::RefreshError::MaterializationFailed) => {
                self.scene.fail_current_generation();
                self.source_generation = current;
                Err(AppleError::SourceMaterializationFailed)
            }
            Err(crate::source::RefreshError::InvalidSource) => {
                self.scene.fail_current_generation();
                self.source_generation = current;
                Err(AppleError::InvalidSource)
            }
        }
    }
    pub fn tick(
        &mut self,
        upload: impl FnMut(&Frame) -> Result<Rc<dyn nuxie_render_api::RenderImage>, AppleError>,
    ) -> Result<bool, AppleError> {
        self.tick_allocated(
            nuxie_runtime::video::resources::Allocation::PlatformManaged,
            upload,
        )
        .map(|status| status.presented)
    }
    /// AVPlayer chooses its codec implementation. Hosts must budget that
    /// platform-managed slot; requests to force hardware or software are rejected.
    pub fn tick_allocated(
        &mut self,
        allocation: nuxie_runtime::video::resources::Allocation,
        upload: impl FnMut(&Frame) -> Result<Rc<dyn nuxie_render_api::RenderImage>, AppleError>,
    ) -> Result<crate::scene::SceneStatus, AppleError> {
        if !matches!(
            allocation,
            nuxie_runtime::video::resources::Allocation::PlatformManaged
                | nuxie_runtime::video::resources::Allocation::Poster
        ) {
            return Err(AppleError::UnsupportedDecodeMode);
        }
        if allocation != nuxie_runtime::video::resources::Allocation::Poster
            && self.scene.can_decode()
        {
            self.refresh_source_if_replaced()?;
        }
        self.scene
            .tick(
                allocation,
                self.clock.elapsed().as_secs_f64(),
                |generation, _| {
                    ApplePlayer::open_with_audio(
                        self.source.path(),
                        generation,
                        self.max_frame_bytes,
                        self.policy,
                        self.ownership,
                    )
                },
                upload,
            )
            .map_err(|error| match error {
                crate::scene::SceneError::Decoder(error) => error,
                _ => AppleError::InvalidSource,
            })
    }
}

impl crate::scene::Decoder for ApplePlayer {
    type Error = AppleError;
    fn close(&mut self) -> Result<(), Self::Error> {
        ApplePlayer::close(self);
        Ok(())
    }
    fn clock(&self) -> Option<crate::scene::MediaClock> {
        ApplePlayer::clock(self)
    }
    fn apply(&mut self, action: DecoderAction) -> Result<(), Self::Error> {
        ApplePlayer::apply(self, action)
    }
    fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, Self::Error> {
        ApplePlayer::tick(self, playback)
    }
}

impl crate::pool::ManagedPlayer for AppleScenePlayer {
    type Error = AppleError;
    fn allocation(&self) -> nuxie_runtime::video::resources::Allocation {
        self.scene.allocation()
    }
    fn owns_decoder(&self) -> bool {
        self.scene.owns_decoder()
    }
    fn can_decode(&self) -> bool {
        self.scene.can_decode()
    }
    fn reclaim(&mut self) -> Result<(), Self::Error> {
        self.scene.reclaim().map_err(|error| match error {
            crate::scene::SceneError::Decoder(error) => error,
            _ => AppleError::InvalidSource,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuxie_binary::{
        FixtureProperty, FixtureRecord, FixtureValue, RuntimeFile, encode_runtime_file,
    };
    use nuxie_render_api::{PersistentFactory, RecordingFactory};
    use nuxie_runtime::{
        File, RuntimeFactoryHandle,
        video::{Video, playback::PlaybackSettings},
    };

    fn record(name: &str, values: &[(u16, FixtureValue)]) -> FixtureRecord {
        FixtureRecord {
            type_key: nuxie_schema::definition_by_name(name).unwrap().type_key.int,
            properties: values
                .iter()
                .map(|(key, value)| FixtureProperty {
                    key: *key,
                    value: value.clone(),
                })
                .collect(),
        }
    }

    #[test]
    fn apple_scene_player_refreshes_embedded_file_on_register_video_and_preserves_replace_source() {
        let runtime_file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record(
                "VideoAsset",
                &[
                    (203, FixtureValue::String("clip".into())),
                    (60000, FixtureValue::String("cdn://v1.mp4".into())),
                ],
            ),
            record("Artboard", &[]),
            record(
                "Video",
                &[
                    (5, FixtureValue::Uint(0)),
                    (206, FixtureValue::Uint(0)),
                    (60003, FixtureValue::Uint(1)),
                    (60011, FixtureValue::Uint(1)),
                ],
            ),
        ])
        .unwrap();
        let bytes = encode_runtime_file(&runtime_file).unwrap();
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-apple-v1"),
                "cdn://v1.mp4",
                "video/mp4",
                120.0,
                80.0,
            )
            .expect("register v1");
        });
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        let video = artboard.with_artboard(|b| {
            b.objects()
                .iter()
                .flatten()
                .find(|o| o.is_type_of(Video::TYPE_KEY))
                .cloned()
                .expect("video handle")
        });

        let dir = std::env::temp_dir();
        let mut player = AppleScenePlayer::open_embedded(
            video.clone(),
            &dir,
            1024,
            1024 * 1024,
            AudioSessionOwnership::HostManaged,
        )
        .unwrap();
        let v1_path = std::path::PathBuf::from(player.source.path());
        assert_eq!(std::fs::read(&v1_path).unwrap(), b"ftypmp42-apple-v1");

        // Re-registering the asset with new bytes updates source_generation.
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-apple-v2"),
                "cdn://v2.mp4",
                "video/mp4",
                120.0,
                80.0,
            )
            .expect("register v2");
        });
        player.refresh_source_if_replaced().unwrap();
        let v2_path = std::path::PathBuf::from(player.source.path());
        assert_ne!(v2_path, v1_path);
        assert!(!v1_path.exists(), "old materialized file removed");
        assert_eq!(
            std::fs::read(&v2_path).unwrap(),
            b"ftypmp42-apple-v2",
            "AppleScenePlayer materialized new asset bytes"
        );

        // Explicit replace_source updates source_generation so
        // refresh_source_if_replaced does not overwrite the explicit URL.
        player
            .replace_source(
                "https://override.example/v3.mp4",
                PlaybackSettings::default(),
            )
            .unwrap();
        assert!(!v2_path.exists());
        player.refresh_source_if_replaced().unwrap();
        assert_eq!(player.source.path(), "https://override.example/v3.mp4");
        assert!(!player.source.has_lease());
    }

    #[test]
    fn apple_scene_player_preserves_host_resolved_source_supports_resolver_and_cache_setter() {
        let runtime_file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record(
                "VideoAsset",
                &[
                    (203, FixtureValue::String("clip".into())),
                    (60000, FixtureValue::String("cdn://clip-v1".into())),
                ],
            ),
            record("Artboard", &[]),
            record(
                "Video",
                &[
                    (5, FixtureValue::Uint(0)),
                    (206, FixtureValue::Uint(0)),
                    (60003, FixtureValue::Uint(1)),
                    (60011, FixtureValue::Uint(1)),
                ],
            ),
        ])
        .unwrap();
        let bytes = encode_runtime_file(&runtime_file).unwrap();
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-ext-v1"),
                "cdn://clip-v1",
                "video/mp4",
                120.0,
                80.0,
            )
            .expect("seed v1");
        });
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        let video = artboard.with_artboard(|b| {
            b.objects()
                .iter()
                .flatten()
                .find(|o| o.is_type_of(Video::TYPE_KEY))
                .cloned()
                .expect("video handle")
        });

        // Opened externally (no embedded_cache yet) with a host-resolved file path.
        let mut player =
            AppleScenePlayer::open(video.clone(), "/app/ext/clip-v1.mp4", 1024 * 1024).unwrap();

        // 1. Re-registering identical bytes and same source_key preserves the
        // externally materialized path without failing MaterializationFailed.
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-ext-v1"),
                "cdn://clip-v1",
                "video/mp4",
                240.0,
                160.0,
            )
            .expect("re-register identical bytes");
        });
        player.refresh_source_if_replaced().unwrap();
        assert_eq!(player.source.path(), "/app/ext/clip-v1.mp4");

        // 2. Replacing with NEW bytes without embedded_cache or resolver fails
        // cleanly instead of reopening stale v1 or substituting raw source_key.
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-ext-v2"),
                "cdn://clip-v2",
                "video/mp4",
                240.0,
                160.0,
            )
            .expect("register v2 bytes");
        });
        assert!(matches!(
            player.refresh_source_if_replaced(),
            Err(AppleError::SourceMaterializationFailed)
        ));
        assert_eq!(player.source.path(), "/app/ext/clip-v1.mp4");

        // 3. Configuring embedded_cache on an externally opened player lets it
        // materialize replacement bytes cleanly!
        let dir = std::env::temp_dir();
        player.set_embedded_cache(&dir, 1024);
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-ext-v3"),
                "cdn://clip-v3",
                "video/mp4",
                240.0,
                160.0,
            )
            .expect("register v3 bytes");
        });
        player.refresh_source_if_replaced().unwrap();
        let v3_path = std::path::PathBuf::from(player.source.path());
        assert_eq!(std::fs::read(&v3_path).unwrap(), b"ftypmp42-ext-v3");
        assert!(player.source.has_lease());

        // 4. External source_key replacement without bytes uses the host
        // resolver instead of substituting raw "cdn://clip-v4", and preserves
        // the resolved URL on metadata-only re-registration!
        player.set_source_resolver(|key| {
            key.strip_prefix("cdn://")
                .map(|id| format!("https://signed.example/{id}.mp4"))
        });
        file.with_file_mut(|f| {
            f.register_video("clip", None, "cdn://clip-v4", "video/mp4", 240.0, 160.0)
                .expect("register v4 key");
        });
        player.refresh_source_if_replaced().unwrap();
        assert!(!v3_path.exists());
        assert_eq!(player.source.path(), "https://signed.example/clip-v4.mp4");
        assert!(!player.source.has_lease());

        // Metadata-only update with resolver cleared still preserves the
        // host-resolved URL instead of overwriting it with raw "cdn://clip-v4"!
        player.clear_source_resolver();
        file.with_file_mut(|f| {
            f.register_video("clip", None, "", "video/webm", 320.0, 180.0)
                .expect("metadata-only update");
        });
        player.refresh_source_if_replaced().unwrap();
        assert_eq!(player.source.path(), "https://signed.example/clip-v4.mp4");

        // New source_key with no resolver fails cleanly instead of substituting
        // raw "cdn://clip-v5".
        file.with_file_mut(|f| {
            f.register_video("clip", None, "cdn://clip-v5", "video/mp4", 320.0, 180.0)
                .expect("register v5 key");
        });
        assert!(matches!(
            player.refresh_source_if_replaced(),
            Err(AppleError::InvalidSource)
        ));
        assert_eq!(player.source.path(), "https://signed.example/clip-v4.mp4");
    }

    #[test]
    fn apple_open_with_small_embedded_cache_preserves_host_path_on_mime_only_update() {
        let runtime_file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record(
                "VideoAsset",
                &[
                    (203, FixtureValue::String("clip".into())),
                    (60000, FixtureValue::String("cdn://clip-v1".into())),
                ],
            ),
            record("Artboard", &[]),
            record(
                "Video",
                &[
                    (5, FixtureValue::Uint(0)),
                    (206, FixtureValue::Uint(0)),
                    (60003, FixtureValue::Uint(1)),
                    (60011, FixtureValue::Uint(1)),
                ],
            ),
        ])
        .unwrap();
        let bytes = encode_runtime_file(&runtime_file).unwrap();
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-larger-than-four-bytes"),
                "cdn://clip-v1",
                "video/mp4",
                120.0,
                80.0,
            )
            .expect("seed v1");
        });
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        let video = artboard.with_artboard(|b| {
            b.objects()
                .iter()
                .flatten()
                .find(|o| o.is_type_of(Video::TYPE_KEY))
                .cloned()
                .expect("video handle")
        });

        let mut player =
            AppleScenePlayer::open(video.clone(), "/app/ext/clip-v1.mp4", 1024 * 1024).unwrap();
        // Configure an embedded cache whose budget (4 bytes) is smaller than
        // the unchanged v1 payload.
        let dir = std::env::temp_dir();
        player.set_embedded_cache(&dir, 4);

        // MIME-only register_video leaves bytes and source_key unchanged:
        // must keep existing host-resolved path without materializing or failing!
        file.with_file_mut(|f| {
            f.register_video("clip", None, "", "video/webm", 120.0, 80.0)
                .expect("mime-only update");
        });
        player.refresh_source_if_replaced().unwrap();
        assert_eq!(player.source.path(), "/app/ext/clip-v1.mp4");
        assert!(!player.source.has_lease());
        assert_ne!(
            video.with_downcast::<Video, _>(|v| v.playback.state()),
            Some(nuxie_runtime::video::playback::PlaybackState::Failed)
        );
    }

    #[test]
    fn apple_nul_resolver_result_leaves_committed_source_untouched_for_retry() {
        use std::{cell::Cell, rc::Rc};

        let runtime_file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record(
                "VideoAsset",
                &[
                    (203, FixtureValue::String("clip".into())),
                    (60000, FixtureValue::String("cdn://clip-v1".into())),
                ],
            ),
            record("Artboard", &[]),
            record(
                "Video",
                &[
                    (5, FixtureValue::Uint(0)),
                    (206, FixtureValue::Uint(0)),
                    (60003, FixtureValue::Uint(1)),
                    (60011, FixtureValue::Uint(1)),
                ],
            ),
        ])
        .unwrap();
        let bytes = encode_runtime_file(&runtime_file).unwrap();
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        let video = artboard.with_artboard(|b| {
            b.objects()
                .iter()
                .flatten()
                .find(|o| o.is_type_of(Video::TYPE_KEY))
                .cloned()
                .expect("video handle")
        });

        let mut player = AppleScenePlayer::open(
            video.clone(),
            "https://signed.example/clip-v1.mp4",
            1024 * 1024,
        )
        .unwrap();

        let calls = Rc::new(Cell::new(0usize));
        let calls_for_resolver = calls.clone();
        player.set_source_resolver(move |key| {
            let attempt = calls_for_resolver.get();
            calls_for_resolver.set(attempt + 1);
            if attempt == 0 {
                // First attempt returns an invalid NUL-containing URL.
                Some(format!("https://signed.example/\0{key}.mp4"))
            } else {
                key.strip_prefix("cdn://")
                    .map(|id| format!("https://signed.example/{id}.mp4"))
            }
        });

        // 1. Register "cdn://clip-v2": resolver returns NUL URL -> fails
        // InvalidSource WITHOUT mutating committed source_key!
        file.with_file_mut(|f| {
            f.register_video("clip", None, "cdn://clip-v2", "video/mp4", 120.0, 80.0)
                .expect("register v2");
        });
        assert!(matches!(
            player.refresh_source_if_replaced(),
            Err(AppleError::InvalidSource)
        ));
        assert_eq!(calls.get(), 1);
        assert_eq!(player.source.path(), "https://signed.example/clip-v1.mp4");

        // 2. Follow-up register_video with the SAME key "cdn://clip-v2" must
        // re-invoke the resolver (not treat committed state as already v2 and
        // silently reopen v1)!
        file.with_file_mut(|f| {
            f.register_video("clip", None, "cdn://clip-v2", "video/mp4", 120.0, 80.0)
                .expect("retry register v2");
        });
        player.refresh_source_if_replaced().unwrap();
        assert_eq!(calls.get(), 2);
        assert_eq!(player.source.path(), "https://signed.example/clip-v2.mp4");
    }

    #[test]
    fn apple_host_provided_with_embedded_preserves_path_when_same_key_clears_bytes() {
        let runtime_file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record(
                "VideoAsset",
                &[
                    (203, FixtureValue::String("clip".into())),
                    (60000, FixtureValue::String("cdn://clip-v1".into())),
                ],
            ),
            record("Artboard", &[]),
            record(
                "Video",
                &[
                    (5, FixtureValue::Uint(0)),
                    (206, FixtureValue::Uint(0)),
                    (60003, FixtureValue::Uint(1)),
                    (60011, FixtureValue::Uint(1)),
                ],
            ),
        ])
        .unwrap();
        let bytes = encode_runtime_file(&runtime_file).unwrap();
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-embedded-v1"),
                "cdn://clip-v1",
                "video/mp4",
                120.0,
                80.0,
            )
            .expect("seed embedded v1");
        });
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        let video = artboard.with_artboard(|b| {
            b.objects()
                .iter()
                .flatten()
                .find(|o| o.is_type_of(Video::TYPE_KEY))
                .cloned()
                .expect("video handle")
        });

        let mut player = AppleScenePlayer::open(
            video.clone(),
            "https://signed.example/clip-v1.mp4",
            1024 * 1024,
        )
        .unwrap();
        assert!(matches!(
            player.source,
            crate::source::CommittedFileSource::HostProvidedWithEmbedded {
                host_resolved: true,
                ..
            }
        ));

        // Clearing embedded bytes via register_video(..., None, same_source_key)
        // transitions cleanly to External while preserving the host-resolved URL!
        file.with_file_mut(|f| {
            f.register_video("clip", None, "cdn://clip-v1", "video/mp4", 120.0, 80.0)
                .expect("clear embedded bytes with same key");
        });
        player.refresh_source_if_replaced().unwrap();
        assert!(matches!(
            player.source,
            crate::source::CommittedFileSource::External {
                host_resolved: true,
                ..
            }
        ));
        assert_eq!(player.source.path(), "https://signed.example/clip-v1.mp4");
        assert_ne!(
            video.with_downcast::<Video, _>(|v| v.playback.state()),
            Some(nuxie_runtime::video::playback::PlaybackState::Failed)
        );
    }
}
