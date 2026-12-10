//! Live scene occurrence ownership shared by platform adapters. Allocation is
//! supplied from host capabilities/budgets; denied occurrences own no decoder.
use nuxie_render_api::RenderImage;
use nuxie_runtime::{
    source::core::CoreHandle,
    video::{
        Video,
        playback::{DecoderAction, Playback, PlaybackSettings, PlaybackState, SuspensionReason},
        readiness::{FirstFrameGate, Readiness},
        resources::Allocation,
    },
};
use std::rc::Rc;

/// Shared monotonic domain for authored groups across independently opened players.
fn group_clock_now() -> f64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        ORIGIN
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_secs_f64()
    }
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|window| window.performance())
            .map_or(0.0, |clock| clock.now() / 1000.0)
    }
}

pub struct Frame {
    pub generation: u64,
    pub pts: f64,
    pub width: u32,
    pub height: u32,
    pub pixels: FramePixels,
}

/// Where a decoded frame's pixels are.
pub enum FramePixels {
    /// `width * height * 4` sRGB bytes, top row first, copied to the CPU by a
    /// platform adapter.
    Rgba(Vec<u8>),
    /// A browser frame drawn into its player's GPU-backed canvas. Copy it on
    /// the GPU, or read it back with `CanvasFrame::read_rgba` where the
    /// renderer cannot. Valid until the player captures its next frame.
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    Canvas(crate::browser::CanvasFrame),
    /// An Apple frame in AVFoundation's IOSurface-backed pixel buffer, which
    /// the Metal renderer samples in place.
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "visionos"
    ))]
    PixelBuffer(crate::apple::PixelBuffer),
    /// An Android frame in the decoder's hardware buffer, which the Vulkan
    /// renderer imports and converts on the GPU.
    #[cfg(target_os = "android")]
    HardwareBuffer(crate::android::HardwareBufferFrame),
}

impl Frame {
    /// The frame's bytes when the platform adapter copied them to the CPU.
    pub fn rgba(&self) -> Option<&[u8]> {
        match &self.pixels {
            FramePixels::Rgba(rgba) => Some(rgba),
            #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
            FramePixels::Canvas(_) => None,
            #[cfg(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "tvos",
                target_os = "visionos"
            ))]
            FramePixels::PixelBuffer(_) => None,
            #[cfg(target_os = "android")]
            FramePixels::HardwareBuffer(_) => None,
        }
    }
}
pub use nuxie_runtime::video::sync::MediaClock;
/// Implementations release all decoder/audio resources when dropped.
pub trait Decoder {
    type Error;
    /// None means unavailable, including while a seek is pending.
    fn clock(&self) -> Option<MediaClock> {
        None
    }
    /// Return success only after native resources are released. Failed closes
    /// are retried while the owning scene retains its allocation.
    fn close(&mut self) -> Result<(), Self::Error> {
        self.apply(DecoderAction::Dispose)
    }
    fn apply(&mut self, action: DecoderAction) -> Result<(), Self::Error>;
    fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, Self::Error>;
}
/// Host callback that resolves a `VideoAsset.source_key` (such as `"cdn://clip"`)
/// into a directly playable URL or local file path when an asset's source key
/// changes externally (for example via `File::register_video`).
pub type SourceResolver = Box<dyn FnMut(&str) -> Option<String>>;

#[cfg(any(
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    target_os = "visionos",
    all(target_arch = "wasm32", target_os = "unknown"),
    test
))]
#[derive(Clone, Debug)]
pub(crate) struct VideoAssetSource {
    pub encoded: Option<std::sync::Arc<[u8]>>,
    pub source_key: String,
    #[cfg(any(all(target_arch = "wasm32", target_os = "unknown"), test))]
    pub content_type: String,
}

#[cfg(any(
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    target_os = "visionos",
    all(target_arch = "wasm32", target_os = "unknown"),
    test
))]
pub(crate) fn read_video_asset_source(video: &CoreHandle) -> Option<VideoAssetSource> {
    use nuxie_runtime::video::VideoAsset;
    let asset = video.with_downcast::<Video, _>(|v| v.asset()).flatten()?;
    asset.with_downcast::<VideoAsset, _>(|a| VideoAssetSource {
        encoded: a.encoded_bytes(),
        source_key: a.source_key.clone(),
        #[cfg(any(all(target_arch = "wasm32", target_os = "unknown"), test))]
        content_type: a.content_type.clone(),
    })
}

#[cfg(any(all(target_arch = "wasm32", target_os = "unknown"), test))]
fn same_arc_bytes(a: &std::sync::Arc<[u8]>, b: &std::sync::Arc<[u8]>) -> bool {
    std::sync::Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref()
}

/// Validated, atomically committed media source for `BrowserScenePlayer`.
#[cfg(any(all(target_arch = "wasm32", target_os = "unknown"), test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommittedBrowserSource {
    Embedded {
        bytes: std::sync::Arc<[u8]>,
        mime: String,
    },
    HostProvidedWithEmbedded {
        url: String,
        bytes: std::sync::Arc<[u8]>,
        source_key: String,
        host_resolved: bool,
    },
    External {
        url: String,
        source_key: String,
        host_resolved: bool,
    },
}

#[cfg(any(all(target_arch = "wasm32", target_os = "unknown"), test))]
impl CommittedBrowserSource {
    pub(crate) fn from_external(url: String, asset: Option<VideoAssetSource>) -> Self {
        match asset {
            Some(asset) if asset.encoded.is_some() => {
                let bytes = asset.encoded.expect("checked is_some");
                let host_resolved = !url.is_empty() && asset.source_key != url;
                Self::HostProvidedWithEmbedded {
                    url,
                    bytes,
                    source_key: asset.source_key,
                    host_resolved,
                }
            }
            Some(asset) => {
                let host_resolved = !url.is_empty() && asset.source_key != url;
                Self::External {
                    url,
                    source_key: asset.source_key,
                    host_resolved,
                }
            }
            None => {
                let host_resolved = !url.is_empty();
                Self::External {
                    url,
                    source_key: String::new(),
                    host_resolved,
                }
            }
        }
    }

    /// Purely resolve a replacement source for `video`'s current `VideoAsset`.
    /// Never mutates `self`; callers commit `Some(next)` atomically.
    /// Returns `Ok(None)` when `self` already matches the incoming asset.
    pub(crate) fn resolve_replacement(
        &self,
        video: &CoreHandle,
        resolver: Option<&mut SourceResolver>,
    ) -> Result<Option<Self>, ()> {
        let Some(asset) = read_video_asset_source(video) else {
            return Err(());
        };

        // 1. Incoming asset carries embedded bytes.
        if let Some(new_bytes) = asset.encoded {
            match self {
                Self::HostProvidedWithEmbedded {
                    url,
                    bytes,
                    source_key,
                    host_resolved: true,
                } if !url.is_empty()
                    && same_arc_bytes(bytes, &new_bytes)
                    && *source_key == asset.source_key =>
                {
                    return Ok(None);
                }
                Self::Embedded { bytes, mime }
                    if same_arc_bytes(bytes, &new_bytes) && *mime == asset.content_type =>
                {
                    return Ok(None);
                }
                _ => {
                    return Ok(Some(Self::Embedded {
                        bytes: new_bytes,
                        mime: asset.content_type,
                    }));
                }
            }
        }

        // 2. Incoming asset is external (`encoded == None`).
        match self {
            Self::External {
                url, source_key, ..
            } if !url.is_empty()
                && (*source_key == asset.source_key || asset.source_key.is_empty()) =>
            {
                return Ok(None);
            }
            Self::HostProvidedWithEmbedded {
                url,
                source_key,
                host_resolved,
                ..
            } if !url.is_empty()
                && (*source_key == asset.source_key || asset.source_key.is_empty()) =>
            {
                return Ok(Some(Self::External {
                    url: url.clone(),
                    source_key: source_key.clone(),
                    host_resolved: *host_resolved,
                }));
            }
            _ => {}
        }

        if asset.source_key.is_empty() {
            return Err(());
        }

        if let Some(resolve) = resolver {
            let resolved = resolve(&asset.source_key)
                .filter(|u| !u.is_empty())
                .ok_or(())?;
            let host_resolved = resolved != asset.source_key;
            return Ok(Some(Self::External {
                url: resolved,
                source_key: asset.source_key,
                host_resolved,
            }));
        }

        if matches!(
            self,
            Self::External {
                host_resolved: true,
                ..
            } | Self::HostProvidedWithEmbedded {
                host_resolved: true,
                ..
            }
        ) {
            return Err(());
        }

        Ok(Some(Self::External {
            url: asset.source_key.clone(),
            source_key: asset.source_key,
            host_resolved: false,
        }))
    }
}

fn close_decoder<D: Decoder>(
    decoder: &mut Option<(u64, D)>,
) -> Result<Option<u64>, SceneError<D::Error>> {
    if let Some((_, value)) = decoder.as_mut() {
        value.close().map_err(SceneError::Decoder)?;
    }
    Ok(decoder
        .take()
        .map(|(decoder_generation, _)| decoder_generation))
}
#[derive(Debug)]
pub enum SceneError<E> {
    InvalidOccurrence,
    InvalidClock,
    Decoder(E),
}
#[derive(Debug, Clone, Copy)]
pub struct SceneStatus {
    pub presented: bool,
    pub readiness: Readiness,
    pub allocation: Allocation,
}
pub struct ScenePlayer<D: Decoder> {
    /// Open decoder paired with the `Playback::decoder_generation()` it was
    /// opened for (incremented on `replace_source` and `reclaim_decoder`,
    /// never on ordinary seeks or loop wraps).
    decoder: Option<(u64, D)>,
    video: CoreHandle,
    allocation: Allocation,
    gate: Option<FirstFrameGate>,
    gate_generation: Option<u64>,
    timeout: f64,
    optional: bool,
    fallback: bool,
}
impl<D: Decoder> ScenePlayer<D> {
    pub fn new(
        video: CoreHandle,
        timeout: f64,
        optional: bool,
    ) -> Result<Self, SceneError<D::Error>> {
        if video.with_downcast::<Video, _>(|_| ()).is_none() {
            return Err(SceneError::InvalidOccurrence);
        }
        if FirstFrameGate::new(0, 0.0, timeout, true, optional).is_none() {
            return Err(SceneError::InvalidClock);
        }
        Ok(Self {
            decoder: None,
            video,
            allocation: Allocation::Poster,
            gate: None,
            gate_generation: None,
            timeout,
            optional,
            fallback: false,
        })
    }
    /// Begin a replacement media source for this occurrence. Validate before
    /// mutation, invalidate old callbacks, close its decoder, and reset readiness.
    /// The platform owner swaps its retained URL/bytes only after this succeeds.
    pub fn replace_source(
        &mut self,
        settings: PlaybackSettings,
    ) -> Result<u64, SceneError<D::Error>> {
        let generation = self
            .video
            .with_downcast_mut::<Video, _>(|video| {
                video
                    .playback
                    .validate_source_replacement(settings)
                    .map_err(|_| SceneError::InvalidOccurrence)?;
                close_decoder(&mut self.decoder)?;
                let generation = video
                    .playback
                    .replace_source(settings)
                    .map_err(|_| SceneError::InvalidOccurrence)?;
                video.clear_frame();
                Ok(generation)
            })
            .ok_or(SceneError::InvalidOccurrence);
        Video::flush_property_changes(&self.video);
        let generation = generation??;
        self.gate = None;
        self.gate_generation = None;
        self.fallback = false;
        Ok(generation)
    }
    pub fn video(&self) -> &CoreHandle {
        &self.video
    }
    pub fn decoder_generation(&self) -> Option<u64> {
        self.video
            .with_downcast::<Video, _>(|video| video.playback.decoder_generation())
    }
    pub fn source_generation(&self) -> Option<u64> {
        self.video
            .with_downcast::<Video, _>(|video| video.playback.source_generation())
    }
    /// Close any open decoder invalidated outside `ScenePlayer` (for example
    /// via `File::register_video` or an external `Playback::reclaim_decoder`).
    pub fn close_stale_decoder(&mut self) -> Result<bool, SceneError<D::Error>> {
        let Some(current_decoder_generation) = self.decoder_generation() else {
            let _ = close_decoder(&mut self.decoder);
            return Err(SceneError::InvalidOccurrence);
        };
        if self
            .decoder
            .as_ref()
            .is_some_and(|(decoder_gen, _)| *decoder_gen != current_decoder_generation)
        {
            close_decoder(&mut self.decoder)?;
            self.fallback = false;
            self.gate = None;
            self.gate_generation = None;
            self.video.with_downcast_mut::<Video, _>(Video::clear_frame);
            Video::flush_property_changes(&self.video);
            return Ok(true);
        }
        Ok(false)
    }
    #[cfg(any(
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "visionos",
        all(target_arch = "wasm32", target_os = "unknown"),
        test
    ))]
    pub(crate) fn fail_current_generation(&mut self) {
        self.video.with_downcast_mut::<Video, _>(|video| {
            video.clear_frame();
            video.playback.failed(video.playback.generation());
        });
        Video::flush_property_changes(&self.video);
    }
    /// Deliver lifecycle changes before the host stops rendering. This never
    /// opens a decoder or consumes a frame. Suspension reasons are independent,
    /// so foregrounding cannot undo an outstanding interruption or hidden view.
    pub fn set_suspended(
        &mut self,
        reason: SuspensionReason,
        suspended: bool,
    ) -> Result<(), SceneError<D::Error>> {
        let result = self
            .video
            .with_downcast_mut::<Video, _>(|video| {
                let actions = video.playback.update_suspension(reason, suspended);
                if let Some((decoder_generation, _)) = self.decoder.as_ref()
                    && *decoder_generation != video.playback.decoder_generation()
                {
                    close_decoder(&mut self.decoder)?;
                    self.gate = None;
                    self.gate_generation = None;
                    self.fallback = false;
                } else if let Some((_, decoder)) = self.decoder.as_mut() {
                    for action in actions {
                        if let Err(error) = decoder.apply(action) {
                            video.clear_frame();
                            video.playback.failed(video.playback.generation());
                            let _ = close_decoder(&mut self.decoder);
                            return Err(SceneError::Decoder(error));
                        }
                    }
                }
                Ok(())
            })
            .ok_or_else(|| {
                let _ = close_decoder(&mut self.decoder);
                SceneError::InvalidOccurrence
            });
        Video::flush_property_changes(&self.video);
        result?
    }
    /// Close before admitting another occurrence. Safe even when the scene
    /// occurrence has been removed. A failed close retains native ownership
    /// and its allocation until a later retry acknowledges disposal.
    pub fn reclaim(&mut self) -> Result<(), SceneError<D::Error>> {
        let closed_decoder_generation = close_decoder(&mut self.decoder)?;
        self.allocation = Allocation::Poster;
        self.gate = None;
        self.gate_generation = None;
        self.fallback = false;
        let result = self
            .video
            .with_downcast_mut::<Video, _>(|video| {
                if closed_decoder_generation == Some(video.playback.decoder_generation())
                    && !matches!(
                        video.playback.state(),
                        PlaybackState::Disposed | PlaybackState::Failed
                    )
                {
                    video
                        .playback
                        .reclaim_decoder()
                        .map_err(|_| SceneError::InvalidOccurrence)?;
                }
                video.clear_frame();
                video.apply_allocation(Allocation::Poster);
                video.playback.drain_actions();
                Ok(())
            })
            .ok_or(SceneError::InvalidOccurrence);
        Video::flush_property_changes(&self.video);
        result?
    }
    pub fn allocation(&self) -> Allocation {
        self.allocation
    }
    pub fn clock(&self) -> Option<MediaClock> {
        let (decoder_gen, decoder) = self.decoder.as_ref()?;
        let clock = decoder.clock()?;
        self.video
            .with_downcast::<Video, _>(|video| {
                (*decoder_gen == video.playback.decoder_generation()
                    && clock.generation == video.playback.generation()
                    && !matches!(
                        video.playback.state(),
                        PlaybackState::Failed | PlaybackState::Disposed
                    )
                    && clock.seconds.is_finite()
                    && clock.seconds >= 0.0
                    && clock.rate.is_finite()
                    && clock.rate >= 0.0)
                    .then_some(clock)
            })
            .flatten()
    }
    #[cfg(target_os = "android")]
    pub(crate) fn decoder(&self) -> Option<&D> {
        let (decoder_gen, decoder) = self.decoder.as_ref()?;
        let current = self.decoder_generation()?;
        (*decoder_gen == current).then_some(decoder)
    }
    pub fn can_decode(&self) -> bool {
        self.video
            .with_downcast::<Video, _>(|v| {
                !matches!(
                    v.playback.state(),
                    PlaybackState::Failed | PlaybackState::Disposed
                )
            })
            .unwrap_or(false)
    }
    pub fn owns_decoder(&self) -> bool {
        self.decoder.is_some()
    }
    /// Call once per host update, after priority allocation. The opener must
    /// honor the requested decode mode or return an error; it must not silently
    /// substitute an unbudgeted software decoder. All players denied in a batch
    /// should be ticked before newly admitted players to free capacity first.
    pub fn tick(
        &mut self,
        allocation: Allocation,
        now: f64,
        mut open: impl FnMut(u64, Allocation) -> Result<D, D::Error>,
        mut upload: impl FnMut(&Frame) -> Result<Rc<dyn RenderImage>, D::Error>,
    ) -> Result<SceneStatus, SceneError<D::Error>> {
        if !now.is_finite() || now < 0.0 {
            return Err(SceneError::InvalidClock);
        }
        let result = self
            .video
            .with_downcast_mut::<Video, _>(|video| {
                let terminal = matches!(
                    video.playback.state(),
                    PlaybackState::Failed | PlaybackState::Disposed
                );
                let current_generation = video.playback.generation();
                let current_decoder_generation = video.playback.decoder_generation();
                if self
                    .gate_generation
                    .is_some_and(|g| g != current_generation)
                {
                    self.fallback = false;
                }
                if self
                    .decoder
                    .as_ref()
                    .is_some_and(|(decoder_gen, _)| *decoder_gen != current_decoder_generation)
                {
                    close_decoder(&mut self.decoder)?;
                    self.fallback = false;
                    video.clear_frame();
                    self.gate = None;
                    self.gate_generation = None;
                }
                if allocation != self.allocation || terminal {
                    if close_decoder(&mut self.decoder)? == Some(current_decoder_generation)
                        && !terminal
                    {
                        video
                            .playback
                            .reclaim_decoder()
                            .map_err(|_| SceneError::InvalidOccurrence)?;
                    }
                    self.fallback = false;
                    video.clear_frame();
                    self.allocation = allocation;
                    self.gate = None;
                    self.gate_generation = None;
                }
                // No decoder exists during a mode transition. Applying allocation
                // cannot send play before the replacement's ready observation.
                video.apply_allocation(allocation);
                let mut presented = false;
                if allocation == Allocation::Poster || terminal || self.fallback {
                    video.clear_frame();
                    // Retain commands' intent (including seeks) while no decoder
                    // exists; opened() later restores current position/settings.
                    video.playback.drain_actions();
                } else {
                    if self.decoder.is_none() {
                        let generation = video.playback.generation();
                        let decoder_generation = video.playback.decoder_generation();
                        let opened = open(generation, allocation).map_err(|error| {
                            video.playback.failed(generation);
                            SceneError::Decoder(error)
                        })?;
                        self.decoder = Some((decoder_generation, opened));
                    }
                    let result = self
                        .decoder
                        .as_mut()
                        .expect("decoder opened above")
                        .1
                        .tick(&mut video.playback);
                    match result {
                        Ok(Some(frame)) => {
                            if frame.generation == video.playback.generation()
                                && !video.holds_explicit_poster()
                            {
                                match upload(&frame) {
                                    Ok(image) => {
                                        presented =
                                            video.present(frame.generation, image, frame.pts)
                                    }
                                    Err(error) => {
                                        video.clear_frame();
                                        video.playback.failed(frame.generation);
                                        let _ = close_decoder(&mut self.decoder);
                                        return Err(SceneError::Decoder(error));
                                    }
                                }
                            }
                        }
                        Ok(None) => (),
                        Err(error) => {
                            video.clear_frame();
                            video.playback.failed(video.playback.generation());
                            let _ = close_decoder(&mut self.decoder);
                            return Err(SceneError::Decoder(error));
                        }
                    }
                }
                if matches!(
                    video.playback.state(),
                    PlaybackState::Disposed | PlaybackState::Failed
                ) {
                    close_decoder(&mut self.decoder)?;
                    video.clear_frame();
                }
                if self.gate_generation != Some(video.playback.generation()) {
                    self.gate = FirstFrameGate::new(
                        video.playback.generation(),
                        now,
                        self.timeout,
                        video.playback.settings().readiness == 1,
                        self.optional,
                    );
                    self.gate_generation = Some(video.playback.generation());
                }
                let readiness = self
                    .gate
                    .as_mut()
                    .ok_or(SceneError::InvalidClock)?
                    .evaluate(
                        video.playback.generation(),
                        now,
                        video.has_video_frame(),
                        matches!(
                            video.playback.state(),
                            PlaybackState::Disposed | PlaybackState::Failed
                        ),
                        video.has_poster(),
                    );
                if video.playback.settings().readiness == 1
                    && matches!(readiness, Readiness::Poster | Readiness::Unavailable)
                    && self.decoder.is_some()
                {
                    close_decoder(&mut self.decoder)?;
                    video.clear_frame();
                    video
                        .playback
                        .reclaim_decoder()
                        .map_err(|_| SceneError::InvalidOccurrence)?;
                    self.gate_generation = Some(video.playback.generation());
                    self.fallback = true;
                }
                Ok(SceneStatus {
                    presented,
                    readiness,
                    allocation,
                })
            })
            .ok_or_else(|| {
                let _ = close_decoder(&mut self.decoder);
                SceneError::InvalidOccurrence
            });
        // Publish observations after releasing the occurrence borrow, including
        // failure paths that cannot report a media clock.
        Video::flush_property_changes(&self.video);
        let result = result??;
        // Group correction errors remain observable through the authored group's
        // take_error interface; they do not turn an unrelated decoder into Failed.
        let _ = nuxie_runtime::video::sync::report_media_clock(
            &self.video,
            group_clock_now(),
            self.clock(),
        );
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuxie_binary::{
        FixtureProperty, FixtureRecord, FixtureValue, RuntimeFile, encode_runtime_file,
    };
    use nuxie_render_api::{PersistentFactory, RecordingFactory};
    use nuxie_runtime::{File, RuntimeFactoryHandle, video::playback::Command};
    use std::cell::Cell;

    struct CountedDecoder(Rc<Cell<usize>>);
    impl Drop for CountedDecoder {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }
    impl Decoder for CountedDecoder {
        type Error = ();
        fn apply(&mut self, _: DecoderAction) -> Result<(), ()> {
            Ok(())
        }
        fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, ()> {
            playback.drain_actions();
            playback.opened(playback.generation(), 10.0);
            Ok(None)
        }
    }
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
    fn video_occurrence() -> (
        nuxie_runtime::source::artboard::RuntimeArtboardInstanceHandle,
        CoreHandle,
    ) {
        let file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record("VideoAsset", &[]),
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
        let bytes = encode_runtime_file(&file).unwrap();
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let artboard = file.with_file(|f| f.artboard_default()).unwrap();
        let video = artboard
            .with_artboard(|a| {
                a.objects()
                    .iter()
                    .flatten()
                    .find(|o| o.core_type() == Some(Video::TYPE_KEY))
                    .cloned()
            })
            .unwrap();
        (artboard, video)
    }
    #[test]
    fn terminal_source_is_ineligible_until_explicit_replacement() {
        let (_artboard, video) = video_occurrence();
        let mut player = ScenePlayer::<CountedDecoder>::new(video.clone(), 1.0, true).unwrap();
        assert!(player.can_decode());
        video
            .with_downcast_mut::<Video, _>(|v| v.playback.failed(v.playback.generation()))
            .unwrap();
        assert!(!player.can_decode());
        player.reclaim().unwrap();
        assert!(!player.can_decode());
        player.replace_source(PlaybackSettings::default()).unwrap();
        assert!(player.can_decode());
    }
    #[test]
    fn failed_disposal_retains_the_decoder_until_reclamation_is_acknowledged() {
        struct DelayedClose {
            allow: Rc<Cell<bool>>,
        }
        impl Decoder for DelayedClose {
            type Error = &'static str;
            fn apply(&mut self, action: DecoderAction) -> Result<(), Self::Error> {
                if action == DecoderAction::Dispose {
                    if !self.allow.get() {
                        return Err("worker still closing");
                    }
                }
                Ok(())
            }
            fn tick(&mut self, p: &mut Playback) -> Result<Option<Frame>, Self::Error> {
                p.drain_actions();
                p.opened(p.generation(), 10.0);
                Ok(None)
            }
        }
        let (_artboard, video) = video_occurrence();
        let allow = Rc::new(Cell::new(false));
        let mut player = ScenePlayer::new(video.clone(), 1.0, true).unwrap();
        player
            .tick(
                Allocation::Hardware,
                0.0,
                |_, _| {
                    Ok(DelayedClose {
                        allow: allow.clone(),
                    })
                },
                |_| panic!("no frame"),
            )
            .unwrap();
        let generation = video
            .with_downcast::<Video, _>(|v| v.playback.generation())
            .unwrap();
        assert!(matches!(
            player.reclaim(),
            Err(SceneError::Decoder("worker still closing"))
        ));
        assert!(player.owns_decoder());
        assert_eq!(player.allocation(), Allocation::Hardware);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| v.playback.generation()),
            Some(generation)
        );
        assert!(matches!(
            player.replace_source(PlaybackSettings::default()),
            Err(SceneError::Decoder("worker still closing"))
        ));
        assert!(matches!(
            player.tick(
                Allocation::Poster,
                0.1,
                |_, _| panic!("must not open"),
                |_| panic!("no frame")
            ),
            Err(SceneError::Decoder("worker still closing"))
        ));
        assert!(player.owns_decoder());
        assert_eq!(player.allocation(), Allocation::Hardware);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| v.playback.generation()),
            Some(generation)
        );
        allow.set(true);
        player.reclaim().unwrap();
        assert!(!player.owns_decoder());
        assert_eq!(player.allocation(), Allocation::Poster);
    }
    #[test]
    fn denied_occurrence_releases_decoder_and_reopens_at_retained_position() {
        let (_artboard, video) = video_occurrence();
        let live = Rc::new(Cell::new(0));
        let open = |_, _| {
            live.set(live.get() + 1);
            Ok(CountedDecoder(live.clone()))
        };
        let upload = |_: &Frame| -> Result<Rc<dyn RenderImage>, ()> { panic!("no frame expected") };
        let mut player = ScenePlayer::new(video.clone(), 1.0, true).unwrap();
        assert_eq!(
            player
                .tick(Allocation::Hardware, 0.0, open, upload)
                .unwrap()
                .readiness,
            Readiness::Waiting
        );
        assert_eq!(live.get(), 1);
        video.with_downcast_mut::<Video, _>(|v| {
            v.playback.accept_frame(v.playback.generation(), 2.0);
        });
        player.tick(Allocation::Poster, 0.2, open, upload).unwrap();
        assert_eq!(live.get(), 0);
        video.with_downcast_mut::<Video, _>(|v| {
            v.playback.enqueue(Command::Seek(4.0)).unwrap();
        });
        player.tick(Allocation::Poster, 0.3, open, upload).unwrap();
        player
            .tick(Allocation::Hardware, 0.4, open, upload)
            .unwrap();
        assert_eq!(live.get(), 1);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| v.playback.position()),
            Some(4.0)
        );
        assert!(
            video
                .with_downcast::<Video, _>(|v| v.playback.wants_play())
                .unwrap()
        );
        assert_eq!(
            player
                .tick(Allocation::Hardware, 1.5, open, upload)
                .unwrap()
                .readiness,
            Readiness::Poster
        );
        assert_eq!(live.get(), 0, "readiness timeout must release decoder");
        player
            .tick(Allocation::Hardware, 2.0, open, upload)
            .unwrap();
        assert_eq!(live.get(), 0, "fallback must not reopen on each tick");
        player.tick(Allocation::Poster, 2.1, open, upload).unwrap();
        player
            .tick(Allocation::Hardware, 2.2, open, upload)
            .unwrap();
        assert_eq!(live.get(), 1);
        video.with_downcast_mut::<Video, _>(|v| {
            v.playback.enqueue(Command::Dispose).unwrap();
        });
        player
            .tick(Allocation::Hardware, 2.3, open, upload)
            .unwrap();
        assert_eq!(live.get(), 0, "dispose releases decoder in the same update");
        drop(player);
        assert_eq!(live.get(), 0);
    }
    #[test]
    fn replacement_is_atomic_releases_old_decoder_and_preserves_suspension() {
        use nuxie_runtime::video::playback::{DecoderAction, SuspensionReason};
        let (_artboard, video) = video_occurrence();
        let live = Rc::new(Cell::new(0));
        let open = |_, _| {
            live.set(live.get() + 1);
            Ok(CountedDecoder(live.clone()))
        };
        let upload = |_: &Frame| -> Result<Rc<dyn RenderImage>, ()> { panic!("no frame expected") };
        let mut player = ScenePlayer::new(video.clone(), 1.0, true).unwrap();
        player
            .tick(Allocation::Hardware, 0.0, open, upload)
            .unwrap();
        let (generation, settings) = video
            .with_downcast_mut::<Video, _>(|v| {
                v.playback
                    .update_suspension(SuspensionReason::Background, true);
                (v.playback.generation(), v.playback.settings())
            })
            .unwrap();
        assert!(
            player
                .replace_source(PlaybackSettings {
                    rate: f32::NAN,
                    ..settings
                })
                .is_err()
        );
        assert_eq!(live.get(), 1, "invalid replacement must retain old decoder");
        assert_eq!(
            video.with_downcast::<Video, _>(|v| v.playback.generation()),
            Some(generation)
        );
        let replacement = player.replace_source(settings).unwrap();
        assert!(replacement > generation);
        assert_eq!(live.get(), 0, "replacement closes old decoder immediately");
        video.with_downcast_mut::<Video, _>(|v| {
            assert!(!v.playback.accept_frame(generation, 0.5));
            assert!(v.playback.opened(generation, 10.0).is_empty());
            let actions = v.playback.opened(replacement, 10.0);
            assert!(
                !actions.contains(&DecoderAction::Play),
                "background veto survives replacement"
            );
            assert!(v.playback.wants_play());
            assert_eq!(v.playback.position(), 0.0);
        });
        player
            .tick(Allocation::Hardware, 0.1, open, upload)
            .unwrap();
        assert_eq!(live.get(), 1);
        video.with_downcast_mut::<Video, _>(|v| {
            assert!(
                v.playback
                    .update_suspension(SuspensionReason::Background, false)
                    .contains(&DecoderAction::Play)
            );
            v.playback.enqueue(Command::Dispose).unwrap();
        });
        player
            .tick(Allocation::Hardware, 0.2, open, upload)
            .unwrap();
        assert_eq!(live.get(), 0);
        assert!(
            player.replace_source(settings).is_err(),
            "disposed occurrence stays terminal"
        );
    }
    #[test]
    fn lifecycle_pauses_without_a_render_tick_and_keeps_independent_vetoes() {
        use std::cell::RefCell;
        struct ObservedDecoder(Rc<RefCell<Vec<DecoderAction>>>);
        impl Decoder for ObservedDecoder {
            type Error = ();
            fn apply(&mut self, action: DecoderAction) -> Result<(), ()> {
                self.0.borrow_mut().push(action);
                Ok(())
            }
            fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, ()> {
                let mut actions = playback.drain_actions();
                actions.extend(playback.opened(playback.generation(), 10.0));
                for action in actions {
                    self.apply(action)?;
                }
                Ok(None)
            }
        }
        let (_artboard, video) = video_occurrence();
        let actions = Rc::new(RefCell::new(Vec::new()));
        let mut player = ScenePlayer::new(video.clone(), 1.0, true).unwrap();
        player
            .tick(
                Allocation::Hardware,
                0.0,
                |_, _| Ok(ObservedDecoder(actions.clone())),
                |_| panic!("no decoded frame expected"),
            )
            .unwrap();
        assert!(actions.borrow().contains(&DecoderAction::Play));
        actions.borrow_mut().clear();
        video.with_downcast_mut::<Video, _>(|v| {
            assert!(v.playback.accept_frame(v.playback.generation(), 0.75));
            // Lifecycle delivery must work even when author commands fill the queue.
            for _ in 0..256 {
                v.playback.enqueue(Command::Play).unwrap();
            }
        });
        player
            .set_suspended(SuspensionReason::Background, true)
            .unwrap();
        assert_eq!(*actions.borrow(), vec![DecoderAction::Pause]);
        player
            .set_suspended(SuspensionReason::Hidden, true)
            .unwrap();
        player
            .set_suspended(SuspensionReason::Background, false)
            .unwrap();
        assert_eq!(*actions.borrow(), vec![DecoderAction::Pause]);
        player
            .set_suspended(SuspensionReason::Hidden, false)
            .unwrap();
        assert_eq!(
            *actions.borrow(),
            vec![DecoderAction::Pause, DecoderAction::Play]
        );
        video
            .with_downcast::<Video, _>(|v| {
                assert!(v.playback.wants_play());
                assert_eq!(v.playback.position(), 0.75);
            })
            .unwrap();
    }

    #[test]
    fn reregistering_video_asset_closes_old_decoder_and_opens_new_generation() {
        use nuxie_render_api::Factory;
        use std::cell::RefCell;

        struct TrackedDecoder {
            generation: u64,
            live: Rc<Cell<usize>>,
            closed_generations: Rc<RefCell<Vec<u64>>>,
            opened: bool,
        }
        impl Decoder for TrackedDecoder {
            type Error = ();
            fn close(&mut self) -> Result<(), ()> {
                self.closed_generations.borrow_mut().push(self.generation);
                Ok(())
            }
            fn apply(&mut self, _action: DecoderAction) -> Result<(), ()> {
                Ok(())
            }
            fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, ()> {
                if !self.opened {
                    self.opened = true;
                    playback.opened(self.generation, 8.0);
                }
                Ok(Some(Frame {
                    generation: self.generation,
                    pts: 0.25,
                    width: 2,
                    height: 2,
                    pixels: FramePixels::Rgba(vec![255; 16]),
                }))
            }
        }
        impl Drop for TrackedDecoder {
            fn drop(&mut self) {
                self.live.set(self.live.get() - 1);
            }
        }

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
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        let video = artboard.with_artboard(|b| {
            b.objects()
                .iter()
                .flatten()
                .find(|o| o.is_type_of(Video::TYPE_KEY))
                .cloned()
                .expect("video handle")
        });

        let live = Rc::new(Cell::new(0));
        let opened_generations = Rc::new(RefCell::new(Vec::new()));
        let closed_generations = Rc::new(RefCell::new(Vec::new()));
        let mut player = ScenePlayer::new(video.clone(), 1.0, false).unwrap();

        let make_frame = |factory: &mut PersistentFactory<RecordingFactory>| {
            let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            png.extend_from_slice(&2u32.to_be_bytes());
            png.extend_from_slice(&2u32.to_be_bytes());
            Rc::<dyn RenderImage>::from(
                factory
                    .borrow_mut()
                    .decode_image(&png)
                    .expect("frame image"),
            )
        };

        // Tick 1: opens generation 0 and presents a frame.
        let status0 = player
            .tick(
                Allocation::Hardware,
                0.0,
                |generation, _| {
                    live.set(live.get() + 1);
                    opened_generations.borrow_mut().push(generation);
                    Ok(TrackedDecoder {
                        generation,
                        live: live.clone(),
                        closed_generations: closed_generations.clone(),
                        opened: false,
                    })
                },
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status0.presented);
        assert_eq!(*opened_generations.borrow(), vec![0]);
        assert_eq!(live.get(), 1);

        // Re-register the video asset in-place -> bumps generation to 1 and resets to Opening.
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-v2"),
                "cdn://v2.mp4",
                "video/mp4",
                120.0,
                80.0,
            )
            .expect("re-register v2");
        });
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (v.playback.generation(), v.playback.state())),
            Some((1, PlaybackState::Opening))
        );

        // Tick 2: ScenePlayer closes stale generation-0 decoder, opens generation-1 decoder, and presents!
        let status1 = player
            .tick(
                Allocation::Hardware,
                0.1,
                |generation, _| {
                    live.set(live.get() + 1);
                    opened_generations.borrow_mut().push(generation);
                    Ok(TrackedDecoder {
                        generation,
                        live: live.clone(),
                        closed_generations: closed_generations.clone(),
                        opened: false,
                    })
                },
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status1.presented, "new generation decoder presents frame");
        assert_eq!(*closed_generations.borrow(), vec![0]);
        assert_eq!(*opened_generations.borrow(), vec![0, 1]);
        assert_eq!(live.get(), 1);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.source_generation(),
                v.has_video_frame()
            )),
            Some((1, 1, true))
        );

        // Re-registering again and calling reclaim() before tick closes the
        // stale decoder without spuriously calling reclaim_decoder() on the
        // new generation.
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-v3"),
                "cdn://v3.mp4",
                "video/mp4",
                120.0,
                80.0,
            )
            .expect("re-register v3");
        });
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.source_generation(),
                v.playback.state()
            )),
            Some((2, 2, PlaybackState::Opening))
        );
        player.reclaim().unwrap();
        assert_eq!(*closed_generations.borrow(), vec![0, 1]);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.source_generation(),
                v.playback.state()
            )),
            Some((2, 2, PlaybackState::Opening))
        );
    }

    #[test]
    fn ordinary_seek_and_loop_wrap_keep_decoder_open_and_active() {
        use nuxie_render_api::Factory;
        use nuxie_runtime::video::playback::Command;
        use std::cell::RefCell;

        struct SeekingDecoder {
            generation: u64,
            pts: f64,
            opened: bool,
            trigger_ended: bool,
            closed: Rc<Cell<usize>>,
            seeks: Rc<RefCell<Vec<(f64, u64)>>>,
            applied: Rc<RefCell<Vec<DecoderAction>>>,
        }
        impl Decoder for SeekingDecoder {
            type Error = ();
            fn close(&mut self) -> Result<(), ()> {
                self.closed.set(self.closed.get() + 1);
                Ok(())
            }
            fn apply(&mut self, action: DecoderAction) -> Result<(), ()> {
                self.applied.borrow_mut().push(action);
                if let DecoderAction::Seek {
                    seconds,
                    generation,
                } = action
                {
                    self.generation = generation;
                    self.pts = seconds;
                    self.seeks.borrow_mut().push((seconds, generation));
                }
                Ok(())
            }
            fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, ()> {
                if !self.opened {
                    self.opened = true;
                    for action in playback.opened(self.generation, 5.0) {
                        self.apply(action)?;
                    }
                    playback.observed_playing(self.generation);
                } else {
                    for action in playback.drain_actions() {
                        self.apply(action)?;
                    }
                    if self.trigger_ended {
                        self.trigger_ended = false;
                        for action in playback.ended(self.generation) {
                            self.apply(action)?;
                        }
                    }
                }
                Ok(Some(Frame {
                    generation: self.generation,
                    pts: self.pts,
                    width: 2,
                    height: 2,
                    pixels: FramePixels::Rgba(vec![255; 16]),
                }))
            }
        }

        let runtime_file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record(
                "VideoAsset",
                &[
                    (203, FixtureValue::String("loop-clip".into())),
                    (60000, FixtureValue::String("cdn://loop.mp4".into())),
                ],
            ),
            record("Artboard", &[]),
            record(
                "Video",
                &[
                    (5, FixtureValue::Uint(0)),
                    (206, FixtureValue::Uint(0)),
                    (60003, FixtureValue::Uint(1)),    // autoplay
                    (60004, FixtureValue::Bool(true)), // looping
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

        let opens = Rc::new(Cell::new(0));
        let closed = Rc::new(Cell::new(0));
        let seeks = Rc::new(RefCell::new(Vec::new()));
        let applied = Rc::new(RefCell::new(Vec::new()));
        let mut player = ScenePlayer::new(video.clone(), 1.0, false).unwrap();

        let make_frame = |factory: &mut PersistentFactory<RecordingFactory>| {
            let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            png.extend_from_slice(&2u32.to_be_bytes());
            png.extend_from_slice(&2u32.to_be_bytes());
            Rc::<dyn RenderImage>::from(
                factory
                    .borrow_mut()
                    .decode_image(&png)
                    .expect("frame image"),
            )
        };

        // Tick 1: opens decoder at generation 0.
        let status0 = player
            .tick(
                Allocation::Hardware,
                0.0,
                |generation, _| {
                    opens.set(opens.get() + 1);
                    Ok(SeekingDecoder {
                        generation,
                        pts: 0.5,
                        opened: false,
                        trigger_ended: false,
                        closed: closed.clone(),
                        seeks: seeks.clone(),
                        applied: applied.clone(),
                    })
                },
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status0.presented);
        assert_eq!(opens.get(), 1);
        assert_eq!(closed.get(), 0);

        // Enqueue an ordinary seek -> tick 2 drains it, advancing
        // playback.generation() to 1 while keeping source_generation() at 0.
        video.with_downcast_mut::<Video, _>(|v| {
            v.playback.enqueue(Command::Seek(2.25)).unwrap();
        });

        // Tick 2: healthy decoder stays open, receives Seek(2.25, gen=1), and presents!
        let status1 = player
            .tick(
                Allocation::Hardware,
                0.1,
                |_, _| panic!("ordinary seek must not reopen healthy decoder"),
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status1.presented);
        assert_eq!(opens.get(), 1);
        assert_eq!(closed.get(), 0);
        assert_eq!(*seeks.borrow(), vec![(2.25, 1)]);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.source_generation(),
                v.playback.position()
            )),
            Some((1, 0, 2.25))
        );

        // Tick 2b: next tick enters with playback.generation() == 1 and
        // source_generation() == 0 — must STILL keep the same decoder open!
        let status1b = player
            .tick(
                Allocation::Hardware,
                0.15,
                |_, _| panic!("post-seek tick must keep healthy decoder open"),
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status1b.presented);
        assert_eq!(opens.get(), 1);
        assert_eq!(closed.get(), 0);

        // Suspending/resuming after an ordinary seek forwards pause/play to the
        // live decoder instead of closing it.
        applied.borrow_mut().clear();
        player
            .set_suspended(SuspensionReason::Hidden, true)
            .unwrap();
        player
            .set_suspended(SuspensionReason::Hidden, false)
            .unwrap();
        assert_eq!(closed.get(), 0);
        assert!(applied.borrow().contains(&DecoderAction::Pause));
        assert!(applied.borrow().contains(&DecoderAction::Play));

        // Loop wrap: ended() invokes seek(0.0) internally, advancing
        // playback.generation() to 2 while keeping source_generation() at 0.
        player.decoder.as_mut().unwrap().1.trigger_ended = true;
        let status2 = player
            .tick(
                Allocation::Hardware,
                0.2,
                |_, _| panic!("loop wrap must not reopen healthy decoder"),
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status2.presented);
        assert_eq!(opens.get(), 1);
        assert_eq!(closed.get(), 0);
        assert_eq!(*seeks.borrow(), vec![(2.25, 1), (0.0, 2)]);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.source_generation(),
                v.playback.position()
            )),
            Some((2, 0, 0.0))
        );

        // Next tick after loop wrap continues using the same healthy decoder!
        let status3 = player
            .tick(
                Allocation::Hardware,
                0.3,
                |_, _| panic!("post-loop tick must keep same decoder open"),
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status3.presented);
        assert_eq!(opens.get(), 1);
        assert_eq!(closed.get(), 0);

        // Reclaiming after seeks/loops closes the decoder and calls
        // reclaim_decoder() so the next open restores position.
        player.reclaim().unwrap();
        assert_eq!(closed.get(), 1);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.source_generation(),
                v.playback.state()
            )),
            Some((3, 0, PlaybackState::Opening))
        );
    }

    #[test]
    fn reregistering_video_refreshes_adapter_media_sources_and_reopens_with_new_bytes() {
        use nuxie_render_api::Factory;
        use std::cell::RefCell;

        struct SourceCapturingDecoder {
            generation: u64,
            opened: bool,
        }
        impl Decoder for SourceCapturingDecoder {
            type Error = ();
            fn apply(&mut self, _action: DecoderAction) -> Result<(), ()> {
                Ok(())
            }
            fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, ()> {
                if !self.opened {
                    self.opened = true;
                    playback.opened(self.generation, 4.0);
                }
                Ok(Some(Frame {
                    generation: self.generation,
                    pts: 0.1,
                    width: 2,
                    height: 2,
                    pixels: FramePixels::Rgba(vec![255; 16]),
                }))
            }
        }

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        // Build a Video occurrence referencing asset 0 ("clip").
        let (file, _artboard, video) = {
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
            let imported = File::import(
                &bytes,
                RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
                None,
                None,
                None,
            )
            .unwrap();
            imported.with_file_mut(|f| {
                f.register_video(
                    "clip",
                    Some(b"ftypmp42-v1"),
                    "cdn://v1.mp4",
                    "video/mp4",
                    120.0,
                    80.0,
                )
                .expect("seed v1 bytes");
            });
            let board = imported.with_file(File::artboard_default).expect("board");
            let vid = board.with_artboard(|b| {
                b.objects()
                    .iter()
                    .flatten()
                    .find(|o| o.is_type_of(Video::TYPE_KEY))
                    .cloned()
                    .expect("video handle")
            });
            (imported, board, vid)
        };

        // 1. Browser CommittedBrowserSource refresh: starts at v1 bytes, updates to v2 bytes, then v3 external URL.
        let mut browser_source = CommittedBrowserSource::Embedded {
            bytes: std::sync::Arc::<[u8]>::from(b"ftypmp42-v1".as_slice()),
            mime: "video/mp4".into(),
        };
        let mut player = ScenePlayer::new(video.clone(), 1.0, false).unwrap();
        let mut source_generation = player.source_generation().unwrap();
        let opened_payloads = Rc::new(RefCell::new(Vec::<Vec<u8>>::new()));

        let make_frame = |factory: &mut PersistentFactory<RecordingFactory>| {
            let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            png.extend_from_slice(&2u32.to_be_bytes());
            png.extend_from_slice(&2u32.to_be_bytes());
            Rc::<dyn RenderImage>::from(
                factory
                    .borrow_mut()
                    .decode_image(&png)
                    .expect("frame image"),
            )
        };

        // Open v1 decoder.
        player
            .tick(
                Allocation::PlatformManaged,
                0.0,
                |generation, _| {
                    if let CommittedBrowserSource::Embedded { bytes, .. } = &browser_source {
                        opened_payloads.borrow_mut().push(bytes.to_vec());
                    }
                    Ok(SourceCapturingDecoder {
                        generation,
                        opened: false,
                    })
                },
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert_eq!(*opened_payloads.borrow(), vec![b"ftypmp42-v1".to_vec()]);

        // Also test file-backed source refresh (Apple / Android path) with a real temp cache dir.
        #[cfg(not(target_arch = "wasm32"))]
        let (old_file_path, mut file_source) = {
            let dir = std::env::temp_dir();
            let first = crate::source::EmbeddedFile::materialize(&dir, b"ftypmp42-v1", 1024)
                .expect("materialize v1");
            let path = first.path().to_path_buf();
            assert_eq!(std::fs::read(&path).unwrap(), b"ftypmp42-v1");
            let committed = crate::source::CommittedFileSource::from_embedded(
                std::sync::Arc::<[u8]>::from(b"ftypmp42-v1".as_slice()),
                first,
            )
            .unwrap();
            (path, committed)
        };

        // Replace asset in-place with v2 bytes + new mime type.
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-v2-new"),
                "cdn://v2.mp4",
                "video/webm",
                240.0,
                160.0,
            )
            .expect("register v2");
        });
        let current = player.source_generation().unwrap();
        assert_ne!(current, source_generation);
        assert!(player.close_stale_decoder().unwrap());
        let next_browser = browser_source
            .resolve_replacement(player.video(), None)
            .unwrap()
            .expect("browser replacement");
        browser_source = next_browser;
        source_generation = current;
        assert_eq!(
            browser_source,
            CommittedBrowserSource::Embedded {
                bytes: std::sync::Arc::<[u8]>::from(b"ftypmp42-v2-new".as_slice()),
                mime: "video/webm".into(),
            }
        );

        #[cfg(not(target_arch = "wasm32"))]
        {
            let dir = std::env::temp_dir();
            let next_file = file_source
                .resolve_replacement(player.video(), Some((&dir, 1024)), None, |_| true)
                .unwrap()
                .expect("expected file replacement for new bytes");
            file_source = next_file;
            assert!(!old_file_path.exists(), "old materialized file removed");
            assert_eq!(
                std::fs::read(file_source.path()).unwrap(),
                b"ftypmp42-v2-new",
                "reopened file-backed source contains new bytes"
            );
        }

        // Reopened decoder receives v2 bytes, not v1!
        player
            .tick(
                Allocation::PlatformManaged,
                0.1,
                |generation, _| {
                    if let CommittedBrowserSource::Embedded { bytes, .. } = &browser_source {
                        opened_payloads.borrow_mut().push(bytes.to_vec());
                    }
                    Ok(SourceCapturingDecoder {
                        generation,
                        opened: false,
                    })
                },
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert_eq!(
            *opened_payloads.borrow(),
            vec![b"ftypmp42-v1".to_vec(), b"ftypmp42-v2-new".to_vec()]
        );

        // Replacing with an external URL (bytes = None) clears old embedded
        // bytes and switches both Browser and File-backed sources to External!
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                None,
                "https://cdn.example/v3.mp4",
                "video/mp4",
                240.0,
                160.0,
            )
            .expect("register v3 external url");
        });
        assert_ne!(player.source_generation().unwrap(), source_generation);
        assert!(player.close_stale_decoder().unwrap());
        let next_browser = browser_source
            .resolve_replacement(player.video(), None)
            .unwrap()
            .expect("browser external replacement");
        browser_source = next_browser;
        assert_eq!(
            browser_source,
            CommittedBrowserSource::External {
                url: "https://cdn.example/v3.mp4".into(),
                source_key: "https://cdn.example/v3.mp4".into(),
                host_resolved: false,
            }
        );
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dir = std::env::temp_dir();
            let next_file = file_source
                .resolve_replacement(player.video(), Some((&dir, 1024)), None, |_| true)
                .unwrap()
                .expect("expected external url replacement");
            file_source = next_file;
            assert_eq!(file_source.path(), "https://cdn.example/v3.mp4");
            assert!(!file_source.has_lease());
        }
    }

    #[test]
    fn external_reclaim_decoder_closes_stale_decoder_and_reopens_cleanly() {
        use nuxie_render_api::Factory;
        use std::cell::RefCell;

        struct ReclaimTrackedDecoder {
            generation: u64,
            opened: bool,
            closed: Rc<RefCell<Vec<u64>>>,
        }
        impl Decoder for ReclaimTrackedDecoder {
            type Error = ();
            fn close(&mut self) -> Result<(), ()> {
                self.closed.borrow_mut().push(self.generation);
                Ok(())
            }
            fn apply(&mut self, _action: DecoderAction) -> Result<(), ()> {
                Ok(())
            }
            fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, ()> {
                if !self.opened {
                    self.opened = true;
                    let _ = playback.opened(self.generation, 6.0);
                    playback.observed_playing(self.generation);
                }
                Ok(Some(Frame {
                    generation: self.generation,
                    pts: 1.5,
                    width: 2,
                    height: 2,
                    pixels: FramePixels::Rgba(vec![255; 16]),
                }))
            }
        }

        let runtime_file = RuntimeFile::from_fixture_records(vec![
            record("Backboard", &[]),
            record(
                "VideoAsset",
                &[
                    (203, FixtureValue::String("clip".into())),
                    (60000, FixtureValue::String("cdn://clip.mp4".into())),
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

        let opened = Rc::new(RefCell::new(Vec::new()));
        let closed = Rc::new(RefCell::new(Vec::new()));
        let mut player = ScenePlayer::new(video.clone(), 1.0, false).unwrap();

        let make_frame = |factory: &mut PersistentFactory<RecordingFactory>| {
            let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            png.extend_from_slice(&2u32.to_be_bytes());
            png.extend_from_slice(&2u32.to_be_bytes());
            Rc::<dyn RenderImage>::from(
                factory
                    .borrow_mut()
                    .decode_image(&png)
                    .expect("frame image"),
            )
        };

        // Tick 1: opens decoder at generation 0.
        let status0 = player
            .tick(
                Allocation::Hardware,
                0.0,
                |generation, _| {
                    opened.borrow_mut().push(generation);
                    Ok(ReclaimTrackedDecoder {
                        generation,
                        opened: false,
                        closed: closed.clone(),
                    })
                },
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status0.presented);
        assert_eq!(*opened.borrow(), vec![0]);
        assert!(closed.borrow().is_empty());

        // External reclaim_decoder() bumps generation and decoder_generation
        // while leaving source_generation at 0.
        video.with_downcast_mut::<Video, _>(|v| {
            assert_eq!(v.playback.reclaim_decoder(), Ok(1));
        });
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.decoder_generation(),
                v.playback.source_generation(),
                v.playback.state()
            )),
            Some((1, 1, 0, PlaybackState::Opening))
        );

        // Tick 2: ScenePlayer closes stale decoder-0 and reopens decoder-1 cleanly!
        let status1 = player
            .tick(
                Allocation::Hardware,
                0.1,
                |generation, _| {
                    opened.borrow_mut().push(generation);
                    Ok(ReclaimTrackedDecoder {
                        generation,
                        opened: false,
                        closed: closed.clone(),
                    })
                },
                |_| Ok(make_frame(&mut factory)),
            )
            .unwrap();
        assert!(status1.presented);
        assert_eq!(*closed.borrow(), vec![0]);
        assert_eq!(*opened.borrow(), vec![0, 1]);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.decoder_generation(),
                v.playback.source_generation()
            )),
            Some((1, 1, 0))
        );

        // Calling external reclaim_decoder() followed by player.reclaim() closes
        // the stale decoder without double-reclaiming generation.
        video.with_downcast_mut::<Video, _>(|v| {
            assert_eq!(v.playback.reclaim_decoder(), Ok(2));
        });
        player.reclaim().unwrap();
        assert_eq!(*closed.borrow(), vec![0, 1]);
        assert_eq!(
            video.with_downcast::<Video, _>(|v| (
                v.playback.generation(),
                v.playback.decoder_generation(),
                v.playback.source_generation()
            )),
            Some((2, 2, 0))
        );
    }

    #[test]
    fn browser_media_source_preserves_host_resolved_url_and_uses_resolver_on_key_change() {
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

        let mut source = CommittedBrowserSource::from_external(
            "https://signed.example/clip-v1.mp4".into(),
            read_video_asset_source(&video),
        );

        // 1. Metadata-only re-registration (source_key unchanged): preserves
        // the host-resolved URL instead of clobbering with raw "cdn://clip-v1".
        file.with_file_mut(|f| {
            f.register_video("clip", None, "", "video/webm", 320.0, 180.0)
                .expect("metadata update");
        });
        assert_eq!(source.resolve_replacement(&video, None), Ok(None));
        assert_eq!(
            source,
            CommittedBrowserSource::External {
                url: "https://signed.example/clip-v1.mp4".into(),
                source_key: "cdn://clip-v1".into(),
                host_resolved: true,
            }
        );

        // 2. Changing source_key without a resolver fails cleanly rather than
        // substituting unresolved "cdn://clip-v2" and leaves `source` untouched.
        file.with_file_mut(|f| {
            f.register_video("clip", None, "cdn://clip-v2", "video/mp4", 320.0, 180.0)
                .expect("new source_key");
        });
        assert_eq!(source.resolve_replacement(&video, None), Err(()));
        assert_eq!(
            source,
            CommittedBrowserSource::External {
                url: "https://signed.example/clip-v1.mp4".into(),
                source_key: "cdn://clip-v1".into(),
                host_resolved: true,
            }
        );

        // 3. Installing a host resolver resolves "cdn://clip-v2" to its
        // playable URL!
        let mut resolver: SourceResolver = Box::new(|key| {
            key.strip_prefix("cdn://")
                .map(|id| format!("https://signed.example/{id}.mp4"))
        });
        let next = source
            .resolve_replacement(&video, Some(&mut resolver))
            .unwrap()
            .expect("resolved external source");
        source = next;
        assert_eq!(
            source,
            CommittedBrowserSource::External {
                url: "https://signed.example/clip-v2.mp4".into(),
                source_key: "cdn://clip-v2".into(),
                host_resolved: true,
            }
        );

        // 4. Starting from HostProvidedWithEmbedded { host_resolved: true },
        // clearing embedded bytes with the SAME source_key transitions cleanly
        // to External while preserving the host-resolved URL!
        file.with_file_mut(|f| {
            f.register_video(
                "clip",
                Some(b"ftypmp42-v2"),
                "cdn://clip-v2",
                "video/mp4",
                320.0,
                180.0,
            )
            .expect("seed embedded bytes");
        });
        let host_embedded = CommittedBrowserSource::from_external(
            "https://signed.example/clip-v2.mp4".into(),
            read_video_asset_source(&video),
        );
        assert!(matches!(
            host_embedded,
            CommittedBrowserSource::HostProvidedWithEmbedded {
                host_resolved: true,
                ..
            }
        ));
        file.with_file_mut(|f| {
            f.register_video("clip", None, "cdn://clip-v2", "video/mp4", 320.0, 180.0)
                .expect("clear embedded bytes with same source_key");
        });
        assert_eq!(
            host_embedded.resolve_replacement(&video, None),
            Ok(Some(CommittedBrowserSource::External {
                url: "https://signed.example/clip-v2.mp4".into(),
                source_key: "cdn://clip-v2".into(),
                host_resolved: true,
            }))
        );
    }

    #[test]
    fn explicit_poster_is_preserved_while_paused_and_omitted_poster_presents_frame_zero() {
        use nuxie_render_api::Factory;
        use nuxie_runtime::source::{assets::image_asset::ImageAsset, core::CoreArena};

        struct FrameZeroDecoder;
        impl Decoder for FrameZeroDecoder {
            type Error = ();
            fn apply(&mut self, _: DecoderAction) -> Result<(), ()> {
                Ok(())
            }
            fn tick(&mut self, playback: &mut Playback) -> Result<Option<Frame>, ()> {
                playback.drain_actions();
                playback.opened(playback.generation(), 10.0);
                Ok(Some(Frame {
                    generation: playback.generation(),
                    pts: 0.0,
                    width: 2,
                    height: 2,
                    pixels: FramePixels::Rgba(vec![255; 16]),
                }))
            }
        }

        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&2u32.to_be_bytes());
        png.extend_from_slice(&2u32.to_be_bytes());
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let uploaded: Rc<dyn RenderImage> = Rc::from(factory.decode_image(&png).unwrap());

        // 1. Omitted poster + paused: frame 0 is presented immediately on ready.
        let arena = CoreArena::default();
        let no_poster = arena.insert(Video::default());
        let mut player = ScenePlayer::new(no_poster.clone(), 5.0, true).unwrap();
        let status = player
            .tick(
                Allocation::PlatformManaged,
                0.0,
                |_, _| Ok(FrameZeroDecoder),
                |_| Ok(uploaded.clone()),
            )
            .unwrap();
        assert!(status.presented);
        assert_eq!(
            no_poster.with_downcast::<Video, _>(Video::has_video_frame),
            Some(true)
        );

        // 2. Explicit poster + paused: frame 0 is withheld until play or seek begins.
        let with_poster = arena.insert(Video::default());
        let poster_asset = arena.insert(ImageAsset::default());
        assert!(Video::set_poster_occurrence(
            &with_poster,
            1,
            Some(poster_asset)
        ));
        let mut poster_player = ScenePlayer::new(with_poster.clone(), 5.0, true).unwrap();
        let status = poster_player
            .tick(
                Allocation::PlatformManaged,
                0.0,
                |_, _| Ok(FrameZeroDecoder),
                |_| Ok(uploaded.clone()),
            )
            .unwrap();
        assert!(!status.presented);
        assert_eq!(
            with_poster.with_downcast::<Video, _>(Video::has_video_frame),
            Some(false)
        );

        // Once playback begins, decoded frames replace the poster.
        with_poster.with_downcast_mut::<Video, _>(|v| {
            v.playback.enqueue(Command::Play).unwrap();
        });
        let status = poster_player
            .tick(
                Allocation::PlatformManaged,
                0.1,
                |_, _| Ok(FrameZeroDecoder),
                |_| Ok(uploaded.clone()),
            )
            .unwrap();
        assert!(status.presented);
        assert_eq!(
            with_poster.with_downcast::<Video, _>(Video::has_video_frame),
            Some(true)
        );
    }
}
