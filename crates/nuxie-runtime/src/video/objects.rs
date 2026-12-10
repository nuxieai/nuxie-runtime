use super::playback::Playback;
use crate::source::{
    assets::{file_asset::FileAsset, image_asset::ImageAsset},
    core::{
        Core, CoreHandle, CoreObject, CoreType,
        binary_reader::BinaryReader,
        field_types::{core_callback_type::CallbackData, core_string_type::CoreStringType},
    },
    factory::RuntimeFactoryHandle,
    generated::{
        assets::drawable_asset_base::DrawableAssetBase,
        core_registry::{CoreCapabilities, CoreField, CoreRegistryObject, FileAssetCapability},
        shapes::image_base::ImageBase,
    },
    importers::import_stack::ImportStack,
    renderer::Renderer,
    shapes::image::Image,
    status_code::StatusCode,
};
use nuxie_render_api::RenderImage;
use std::{any::Any, rc::Rc, sync::Arc};

/// Encoded media is shared by instances; playback and decoded frames are not.
pub struct VideoAsset {
    base: ImageAsset,
    pub source_key: String,
    pub content_type: String,
    pub duration: f32,
    encoded: Option<Arc<[u8]>>,
}
impl Default for VideoAsset {
    fn default() -> Self {
        Self {
            base: ImageAsset::default(),
            source_key: String::new(),
            content_type: "video/mp4".into(),
            duration: 0.0,
            encoded: None,
        }
    }
}
impl VideoAsset {
    pub const TYPE_KEY: u16 = 60000;
    pub fn encoded_bytes(&self) -> Option<Arc<[u8]>> {
        self.encoded.clone()
    }
    pub fn set_encoded_bytes(&mut self, bytes: Arc<[u8]>) {
        self.encoded = Some(bytes);
    }
    pub fn clear_encoded_bytes(&mut self) {
        self.encoded = None;
    }
    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || DrawableAssetBase::is_type_of(key)
    }
}

/// One scene occurrence owns one player, even when its media asset is shared.
pub struct Video {
    image: Image,
    pub playback: Playback,
    pub poster_asset_id: u32,
    captions: Option<super::captions::CaptionTrack>,
    captions_valid: bool,
    poster: Option<CoreHandle>,
    showing_poster: bool,
    /// Decoded video frame retained while an explicit authored `poster=` is
    /// held before playback or a seek begins (`holds_explicit_poster() == true`).
    deferred_frame: Option<(u64, Rc<dyn RenderImage>, f64)>,
    pub(crate) sync_clock: Option<(Option<super::sync::MediaClock>, f64)>,
    pub(crate) sync_groups: Vec<std::rc::Weak<super::sync::RegisteredSynchronizationGroup>>,
    /// Only the scripts that read this video draw it.
    pub drawn_by_script: bool,
    script_readers: Vec<CoreHandle>,
}
impl Default for Video {
    fn default() -> Self {
        Self {
            image: Image::default(),
            playback: Playback::default(),
            poster_asset_id: u32::MAX,
            captions: None,
            captions_valid: true,
            poster: None,
            showing_poster: true,
            deferred_frame: None,
            sync_clock: None,
            sync_groups: Vec::new(),
            drawn_by_script: false,
            script_readers: Vec::new(),
        }
    }
}
impl Video {
    pub const TYPE_KEY: u16 = 60001;
    pub fn property_bool(&self, key: u16) -> Option<bool> {
        (super::properties::field_id(i32::from(key)) == Some(4))
            .then(|| self.playback.property_values().get(key).unwrap() != 0.0)
    }
    pub fn property_number(&self, key: u16) -> Option<f64> {
        if super::properties::field_id(i32::from(key)) != Some(2) {
            return None;
        }
        if key == super::properties::POSITION && !self.playback.has_pending_seek() {
            if let Some((Some(clock), _)) = self.sync_clock {
                if clock.generation == self.playback.generation() {
                    return Some(clock.seconds);
                }
            }
        }
        self.playback.property_values().get(key)
    }
    pub fn write_property(
        &mut self,
        value: super::properties::Write,
    ) -> Result<(), super::playback::PlaybackError> {
        self.playback.write_property(value)?;
        self.promote_deferred_frame();
        Ok(())
    }
    pub(crate) fn set_property_bool(
        &mut self,
        key: u16,
        value: bool,
        completion: &mut crate::source::core::PropertySetterCompletion,
    ) {
        if self.property_bool(key) != Some(value)
            && self
                .write_property(super::properties::Write::Bool(key, value))
                .is_ok()
        {
            self.playback.clear_property_change(key);
            completion.record(self.core(), key);
        }
    }
    pub(crate) fn set_property_number(
        &mut self,
        key: u16,
        value: f32,
        completion: &mut crate::source::core::PropertySetterCompletion,
    ) {
        let value = match key {
            super::properties::VOLUME if value.is_finite() => value.clamp(0.0, 1.0),
            super::properties::RATE if value.is_finite() => value.clamp(0.25, 4.0),
            super::properties::POSITION if value.is_finite() => value.max(0.0),
            _ => value,
        };
        if self.property_number(key).map(|v| v as f32) != Some(value)
            && self
                .write_property(super::properties::Write::Number(key, value.into()))
                .is_ok()
        {
            self.playback.clear_property_change(key);
            completion.record(self.core(), key);
        }
    }
    /// Notify native bindings after the mutable video borrow has ended.
    pub fn flush_property_changes(owner: &CoreHandle) -> bool {
        let changes = owner
            .with_downcast_mut::<Self, _>(|video| video.playback.take_property_changes())
            .unwrap_or(0);
        for (index, key) in super::properties::KEYS.iter().enumerate() {
            if changes & (1 << index) != 0 {
                owner.notify_property_changed(*key);
            }
        }
        changes != 0
    }
    pub(crate) fn image(&self) -> &Image {
        &self.image
    }
    pub(crate) fn draw_occurrence(owner: &CoreHandle, renderer: &mut Renderer) {
        let drawn_by_script = owner
            .with_downcast_mut::<Self, _>(|video| {
                video.promote_deferred_frame();
                if video.showing_poster {
                    video.refresh_poster();
                }
                video.drawn_by_script
            })
            .unwrap_or(false);
        if drawn_by_script {
            return;
        }
        // Release the Video borrow before its mesh reads the parent's transform.
        Image::draw_occurrence(owner, renderer);
    }
    pub(crate) fn set_mesh(&mut self, mesh: Option<CoreHandle>) {
        self.image.set_mesh(mesh);
    }
    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || ImageBase::is_type_of(key)
    }
    pub fn set_captions(&mut self, track: Option<super::captions::CaptionTrack>) {
        self.captions = track;
        self.captions_valid = true;
    }
    pub(crate) fn captions_valid(&self) -> bool {
        self.captions_valid
    }
    pub fn caption_language(&self) -> &str {
        self.captions.as_ref().map_or("", |track| track.language())
    }
    pub fn caption_text(&self) -> String {
        self.captions
            .as_ref()
            .map_or_else(String::new, |track| track.text(self.playback.position()))
    }
    pub fn asset_id(&self) -> u32 {
        self.image.asset_id()
    }
    pub(crate) fn set_asset_id(&mut self, asset_id: u32) {
        self.image.base.set_asset_id_value(asset_id);
    }
    pub fn asset(&self) -> Option<CoreHandle> {
        self.image.file_asset_referencer.asset()
    }
    /// Frames must come from the same persistent renderer factory as this scene.
    /// The retained image owns any native surface until the renderer releases it.
    /// When an explicit authored `poster=` is held while paused before playback
    /// or a seek starts (`holds_explicit_poster()`), the explicit poster remains
    /// displayed (`showing_poster = true`) and the decoded frame is retained so
    /// it can be promoted immediately once playback begins.
    pub fn present(&mut self, generation: u64, image: Rc<dyn RenderImage>, pts: f64) -> bool {
        if self.holds_explicit_poster() {
            if !self.playback.can_accept_frame(generation, pts) {
                return false;
            }
            self.deferred_frame = Some((generation, image, pts));
            self.showing_poster = true;
            self.refresh_poster();
            return false;
        }
        self.deferred_frame = None;
        if !self.playback.accept_frame(generation, pts) {
            return false;
        }
        self.showing_poster = false;
        self.image.set_runtime_frame(Some(image));
        self.mark_frame_layer_masks_dirty();
        true
    }
    /// Promote any deferred decoded frame once `holds_explicit_poster()` clears.
    pub fn promote_deferred_frame(&mut self) -> bool {
        if self.holds_explicit_poster() {
            return false;
        }
        let Some((generation, image, pts)) = self.deferred_frame.take() else {
            return false;
        };
        if !self.playback.accept_frame(generation, pts) {
            return false;
        }
        self.showing_poster = false;
        self.image.set_runtime_frame(Some(image));
        self.mark_frame_layer_masks_dirty();
        true
    }
    fn mark_frame_layer_masks_dirty(&self) {
        self.image.base.base.mark_layer_masks_dirty();
        for reader in &self.script_readers {
            crate::source::drawable::Drawable::mark_owning_layer_masks_dirty(reader);
        }
    }
    /// Apply the host's current measured decoder allocation to this occurrence.
    /// The host executes returned actions. If it must reclaim the decoder, it
    /// also replaces the source generation before closing/reopening the player.
    /// Posters use the
    /// same scene drawable and preserve authored transforms and clipping.
    pub fn apply_allocation(
        &mut self,
        allocation: super::resources::Allocation,
    ) -> Vec<super::playback::DecoderAction> {
        let denied = allocation == super::resources::Allocation::Poster;
        if denied {
            self.clear_frame();
        }
        self.playback
            .update_suspension(super::playback::SuspensionReason::Resources, denied)
    }
    /// Retain the currently visible frame (or poster) for ordinary image and
    /// shader composition. This snapshot shares the renderer resource; it does
    /// not copy pixels or create another decoder. Later frames do not mutate it.
    pub fn render_image(&self) -> Option<Rc<dyn RenderImage>> {
        if matches!(
            self.playback.state(),
            super::playback::PlaybackState::Failed | super::playback::PlaybackState::Disposed
        ) {
            return None;
        }
        if self.showing_poster {
            if !self.holds_explicit_poster()
                && let Some((generation, ref image, _)) = self.deferred_frame
                && generation == self.playback.generation()
            {
                return Some(image.clone());
            }
            self.poster_image()
        } else {
            self.image.render_image()
        }
    }
    /// The drawing scripts that have asked for this video. It is decoded while
    /// one of them is on screen.
    pub fn script_readers(&self) -> Vec<CoreHandle> {
        self.script_readers.clone()
    }
    pub fn add_script_reader(&mut self, reader: CoreHandle) {
        if !self.script_readers.contains(&reader) {
            self.script_readers.push(reader);
        }
    }
    pub fn clear_script_readers(&mut self) {
        self.script_readers.clear();
    }
    pub fn has_video_frame(&self) -> bool {
        !self.showing_poster
            || (!self.holds_explicit_poster()
                && self
                    .deferred_frame
                    .as_ref()
                    .is_some_and(|(generation, _, _)| *generation == self.playback.generation()))
    }
    pub fn has_poster(&self) -> bool {
        self.poster.as_ref().is_some_and(|p| {
            p.with_downcast::<ImageAsset, _>(|a| a.render_image().is_some())
                .unwrap_or(false)
        })
    }
    /// True when an explicit `poster=` asset is authored/attached on this video
    /// (even before its image has finished decoding). False when `poster=` was
    /// omitted or cleared (`""`).
    pub fn has_explicit_poster(&self) -> bool {
        self.poster.is_some() || self.poster_asset_id != u32::MAX
    }
    /// True when the video has a live bound `VideoAsset`. False when cleared (`""`).
    pub fn has_source(&self) -> bool {
        self.asset().is_some()
    }
    /// True when an explicit authored `poster=` must stay displayed while paused
    /// because playback or a seek has not started yet for the current source.
    pub fn holds_explicit_poster(&self) -> bool {
        self.has_explicit_poster()
            && !self.playback.playback_or_seek_started()
            && !self.playback.wants_play()
            && self.property_bool(super::properties::PAUSED) != Some(false)
    }
    /// True when `poster=` is omitted and the host should decode and present
    /// frame 0 once ready even while paused (`autoplay=false` / `paused=true`).
    pub fn wants_paused_first_frame(&self) -> bool {
        !self.has_explicit_poster()
            && !self.has_video_frame()
            && !matches!(
                self.playback.state(),
                super::playback::PlaybackState::Failed | super::playback::PlaybackState::Disposed
            )
    }
    pub fn clear_frame(&mut self) {
        let had_frame = !self.showing_poster;
        self.deferred_frame = None;
        self.showing_poster = true;
        self.refresh_poster();
        if had_frame {
            self.mark_frame_layer_masks_dirty();
        }
    }
    pub(crate) fn set_poster(&mut self, asset: CoreHandle) -> bool {
        if !asset.is_type_of(ImageAsset::TYPE_KEY) {
            return false;
        }
        self.poster = Some(asset);
        self.refresh_poster();
        true
    }
    /// Dynamically rebind or clear (`None` / `u32::MAX`) a live `Video`'s
    /// `VideoAsset` source, resetting playback position to `0` while preserving
    /// active reactive properties (`paused`, `muted`, `loop`, `volume`, `rate`,
    /// `audioPolicy`), refreshing poster/frame, and updating layout bounds.
    pub fn set_asset_occurrence(
        owner: &CoreHandle,
        asset_id: u32,
        asset: Option<CoreHandle>,
    ) -> bool {
        if let Some(ref candidate) = asset
            && !candidate.is_type_of(VideoAsset::TYPE_KEY)
        {
            return false;
        }
        let changed = owner
            .with_downcast_mut::<Self, _>(|video| {
                let current_asset = video.asset();
                let current_id = video.asset_id();
                if current_asset == asset && current_id == asset_id {
                    return false;
                }
                video.set_asset_id(asset_id);
                video
                    .image
                    .file_asset_referencer
                    .set_asset(owner.clone(), asset.clone());
                let (width, height) = asset
                    .as_ref()
                    .and_then(|a| {
                        a.with_downcast::<VideoAsset, _>(|va| {
                            (va.base.base.width(), va.base.base.height())
                        })
                    })
                    .unwrap_or((0.0, 0.0));
                video.image.set_runtime_size(width, height);
                let _ = video.playback.replace_source_preserving_intent();
                video.clear_frame();
                video.image.asset_updated();
                true
            })
            .unwrap_or(false);
        if changed {
            Self::flush_property_changes(owner);
            super::bump_video_revision();
        }
        changed
    }
    /// Dynamically rebind or clear (`None` / `u32::MAX`) a live `Video`'s
    /// explicit `ImageAsset` poster without faulting.
    pub fn set_poster_occurrence(
        owner: &CoreHandle,
        poster_asset_id: u32,
        poster: Option<CoreHandle>,
    ) -> bool {
        if let Some(ref candidate) = poster
            && !candidate.is_type_of(ImageAsset::TYPE_KEY)
        {
            return false;
        }
        owner
            .with_downcast_mut::<Self, _>(|video| {
                if video.poster == poster && video.poster_asset_id == poster_asset_id {
                    return false;
                }
                video.poster_asset_id = poster_asset_id;
                video.poster = poster;
                if video.holds_explicit_poster() {
                    if !video.showing_poster {
                        if let Some(frame) = video.image.render_image() {
                            video.deferred_frame = Some((
                                video.playback.generation(),
                                frame,
                                video.playback.position(),
                            ));
                        }
                        video.showing_poster = true;
                    }
                    video.refresh_poster();
                    video.mark_frame_layer_masks_dirty();
                    video.image.asset_updated();
                } else if video.showing_poster && !video.promote_deferred_frame() {
                    video.refresh_poster();
                    video.mark_frame_layer_masks_dirty();
                    video.image.asset_updated();
                }
                true
            })
            .unwrap_or(false)
    }
    pub(crate) fn resolve_poster(&mut self, assets: &[CoreHandle]) -> bool {
        if self.poster_asset_id == u32::MAX {
            return true;
        }
        let Some(asset) = assets.get(self.poster_asset_id as usize) else {
            return false;
        };
        self.set_poster(asset.clone())
    }
    pub(crate) fn dispose_occurrence(owner: &CoreHandle) {
        owner.with_downcast_mut::<Self, _>(|video| {
            video.clear_script_readers();
            video.poster = None;
            video.clear_frame();
            let _ = video.playback.enqueue(super::playback::Command::Dispose);
        });
    }
    /// Reset playback generation, readiness, duration, and displayed frame when
    /// the underlying `VideoAsset` source is replaced in-place via host
    /// registration, preserving active reactive properties.
    pub(crate) fn reset_for_asset_update(owner: &CoreHandle) {
        owner.with_downcast_mut::<Self, _>(|video| {
            let _ = video.playback.replace_source_preserving_intent();
            video.clear_frame();
        });
        Self::flush_property_changes(owner);
    }
    fn poster_image(&self) -> Option<Rc<dyn RenderImage>> {
        self.poster
            .as_ref()
            .and_then(|p| p.with_downcast::<ImageAsset, _>(|a| a.render_image().cloned()))
            .flatten()
    }
    fn refresh_poster(&mut self) {
        self.image.set_runtime_frame(self.poster_image());
    }
    pub(crate) fn update_transform_after_super(&mut self) {
        self.image.update_transform_after_super();
    }
    pub(crate) fn try_compose_world_transform_override(&mut self) -> bool {
        self.image.try_compose_world_transform_override()
    }
    fn draw(&mut self, renderer: &mut Renderer) {
        if self.drawn_by_script {
            return;
        }
        self.promote_deferred_frame();
        if self.showing_poster {
            self.refresh_poster();
        }
        self.image.draw(renderer);
    }
}

// Delegate inherited property behavior to the existing Image owners. Extension
// values are decoded below, outside the mechanical upstream registry.
macro_rules! inherited_fields {
    ($owner:ty, $field:ident) => {
        impl CoreRegistryObject for $owner {
            fn as_registry_any(&self) -> &dyn Any {
                self
            }
            fn as_registry_any_mut(&mut self) -> &mut dyn Any {
                self
            }
            fn is_type_of(&self, key: u16) -> bool {
                Self::subtype(key)
            }
            fn set_uint_with_completion(
                &mut self,
                f: CoreField,
                v: u32,
                completion: &mut crate::source::core::PropertySetterCompletion,
            ) {
                self.$field.set_uint_with_completion(f, v, completion);
            }
            fn set_string_with_completion(
                &mut self,
                f: CoreField,
                v: String,
                completion: &mut crate::source::core::PropertySetterCompletion,
            ) {
                self.$field.set_string_with_completion(f, v, completion);
            }
            fn set_color_with_completion(
                &mut self,
                f: CoreField,
                v: i32,
                completion: &mut crate::source::core::PropertySetterCompletion,
            ) {
                self.$field.set_color_with_completion(f, v, completion);
            }
            fn set_bool_with_completion(
                &mut self,
                f: CoreField,
                v: bool,
                completion: &mut crate::source::core::PropertySetterCompletion,
            ) {
                self.$field.set_bool_with_completion(f, v, completion);
            }
            fn set_double_with_completion(
                &mut self,
                f: CoreField,
                v: f32,
                completion: &mut crate::source::core::PropertySetterCompletion,
            ) {
                self.$field.set_double_with_completion(f, v, completion);
            }
            fn set_int_with_completion(
                &mut self,
                f: CoreField,
                v: i32,
                completion: &mut crate::source::core::PropertySetterCompletion,
            ) {
                self.$field.set_int_with_completion(f, v, completion);
            }
            fn set_callback_with_completion(
                &mut self,
                f: CoreField,
                v: CallbackData<'_>,
                completion: &mut crate::source::core::PropertySetterCompletion,
            ) {
                self.$field.set_callback_with_completion(f, v, completion);
            }
            fn get_uint(&mut self, f: CoreField) -> u32 {
                self.$field.get_uint(f)
            }
            fn get_string(&mut self, f: CoreField) -> String {
                self.$field.get_string(f)
            }
            fn get_color(&mut self, f: CoreField) -> i32 {
                self.$field.get_color(f)
            }
            fn get_bool(&mut self, f: CoreField) -> bool {
                self.$field.get_bool(f)
            }
            fn get_double(&mut self, f: CoreField) -> f32 {
                self.$field.get_double(f)
            }
            fn get_int(&mut self, f: CoreField) -> i32 {
                self.$field.get_int(f)
            }
        }
        impl CoreType for $owner {
            const TYPE_KEY: u16 = <$owner>::TYPE_KEY;
        }
    };
}
inherited_fields!(VideoAsset, base);
inherited_fields!(Video, image);

impl CoreObject for VideoAsset {
    fn core(&self) -> &Core {
        CoreObject::core(&self.base)
    }
    fn core_mut(&mut self) -> &mut Core {
        CoreObject::core_mut(&mut self.base)
    }
    fn core_type(&self) -> u16 {
        Self::TYPE_KEY
    }
    fn is_type_of(&self, key: u16) -> bool {
        Self::subtype(key)
    }
    fn type_predicate(&self) -> fn(u16) -> bool {
        Self::subtype
    }
    fn deserialize(&mut self, key: u16, reader: &mut BinaryReader<'_>) -> bool {
        match key {
            60000 => self.source_key = CoreStringType::deserialize(reader),
            60001 => self.content_type = CoreStringType::deserialize(reader),
            60002 => self.duration = reader.read_float32(),
            _ => return self.base.deserialize(key, reader),
        }
        true
    }
}
impl FileAssetCapability for VideoAsset {
    fn file_asset_base(&self) -> &FileAsset {
        self.base.base.file_asset()
    }
    fn file_asset_base_mut(&mut self) -> &mut FileAsset {
        self.base.base.file_asset_mut()
    }
    fn file_asset_decode(&mut self, data: &mut Vec<u8>, _: &RuntimeFactoryHandle) -> bool {
        self.encoded = Some(Arc::from(std::mem::take(data)));
        true
    }
    fn file_extension(&self) -> &'static str {
        "mp4"
    }
    fn adds_to_backboard(&self) -> bool {
        true
    }
}
impl CoreCapabilities for VideoAsset {
    fn lifecycle_import(&mut self, stack: &mut ImportStack) -> Option<StatusCode> {
        Some(self.file_asset_base_mut().import(true, stack))
    }
    fn as_file_asset(&self) -> Option<&dyn FileAssetCapability> {
        Some(self)
    }
    fn as_file_asset_mut(&mut self) -> Option<&mut dyn FileAssetCapability> {
        Some(self)
    }
}
impl CoreObject for Video {
    fn core(&self) -> &Core {
        CoreObject::core(&self.image)
    }
    fn core_mut(&mut self) -> &mut Core {
        CoreObject::core_mut(&mut self.image)
    }
    fn core_type(&self) -> u16 {
        Self::TYPE_KEY
    }
    fn is_type_of(&self, key: u16) -> bool {
        Self::subtype(key)
    }
    fn type_predicate(&self) -> fn(u16) -> bool {
        Self::subtype
    }
    fn clone_boxed(&self) -> Option<Box<dyn CoreObject>> {
        Some(Box::new(Self {
            image: self.image.clone_definition(),
            playback: self.playback.clone_definition(),
            poster_asset_id: self.poster_asset_id,
            captions: self.captions.clone(),
            captions_valid: self.captions_valid,
            poster: self.poster.clone(),
            showing_poster: true,
            deferred_frame: None,
            sync_clock: None,
            sync_groups: Vec::new(),
            drawn_by_script: self.drawn_by_script,
            script_readers: Vec::new(),
        }))
    }
    fn deserialize(&mut self, key: u16, reader: &mut BinaryReader<'_>) -> bool {
        match key {
            super::properties::PAUSED => {
                let value = reader.read_var_uint_as::<u32>() != 0;
                let _ = self.write_property(super::properties::Write::Bool(key, value));
                return true;
            }
            super::properties::POSITION => {
                let value = f64::from(reader.read_float32());
                if value.is_finite() {
                    let _ =
                        self.write_property(super::properties::Write::Number(key, value.max(0.0)));
                }
                return true;
            }
            _ => {}
        }
        let mut settings = self.playback.settings();
        match key {
            60003 => settings.autoplay = reader.read_var_uint_as::<u32>() != 0,
            60004 => settings.looping = reader.read_var_uint_as::<u32>() != 0,
            60005 => settings.muted = reader.read_var_uint_as::<u32>() != 0,
            60006 => {
                let value = reader.read_float32();
                if value.is_finite() {
                    settings.volume = value.clamp(0.0, 1.0);
                }
            }
            60007 => {
                let value = reader.read_float32();
                if value.is_finite() {
                    settings.rate = value.clamp(0.25, 4.0);
                }
            }
            60008 => settings.priority = reader.read_var_uint_as::<u32>(),
            60009 => self.poster_asset_id = reader.read_var_uint_as::<u32>(),
            60010 => settings.audio_policy = reader.read_var_uint_as::<u32>(),
            60011 => settings.readiness = reader.read_var_uint_as::<u32>(),
            60012 => settings.reentry = reader.read_var_uint_as::<u32>(),
            60014 => settings.loop_start = f64::from(reader.read_float32()),
            60015 => settings.loop_end = f64::from(reader.read_float32()),
            super::properties::DRAWN_BY_SCRIPT => {
                self.drawn_by_script = reader.read_var_uint_as::<u32>() != 0;
                return true;
            }
            60013 => {
                let text = CoreStringType::deserialize(reader);
                if text.is_empty() {
                    self.set_captions(None);
                } else {
                    match super::captions::CaptionTrack::from_json(&text) {
                        Ok(track) => self.set_captions(Some(track)),
                        Err(_) => self.captions_valid = false,
                    }
                }
            }
            _ => return self.image.deserialize(key, reader),
        }
        self.playback.configure_starting_settings(settings);
        true
    }
}

crate::mechanical_port::source::transform_component::impl_transform_update!(
    Video,
    crate::mechanical_port::source::transform_component::update_transform_super::<Self>,
    |object: &mut Self| {
        crate::mechanical_port::source::transform_component::update_local_transform(object);
        object.update_transform_after_super();
    },
    crate::mechanical_port::source::node::Node::update_world_transform_occurrence::<Self>,
    |object: &mut Self| {
        if !object.try_compose_world_transform_override() {
            crate::mechanical_port::source::transform_component::compose_world_transform(object);
        }
    },
    crate::mechanical_port::source::transform_component::update_constraints_super::<Self>
);

impl CoreCapabilities for Video {
    fn component_on_dirty(&mut self, _dirt: crate::source::component_dirt::ComponentDirt) -> bool {
        // Video inherits Image's empty Component::onDirty implementation.
        true
    }
    fn component_update_handler(
        &self,
    ) -> Option<fn(&CoreHandle, crate::source::component_dirt::ComponentDirt) -> bool> {
        Some(crate::mechanical_port::source::transform_component::update_occurrence::<Self>)
    }
    fn component_constraints_handler(&self) -> Option<fn(&CoreHandle)> {
        Some(<Self as crate::mechanical_port::source::transform_component::TransformUpdate>::update_constraints)
    }
    fn file_asset_referencer_asset_id(&self) -> Option<u32> {
        Some(self.asset_id())
    }
    fn file_asset_referencer_set_asset(&mut self, asset: CoreHandle) -> bool {
        if !asset.is_type_of(VideoAsset::TYPE_KEY) {
            return false;
        }
        let Some(owner) = CoreObject::core(&self.image).handle() else {
            return false;
        };
        if let Some((width, height)) =
            asset.with_downcast::<VideoAsset, _>(|a| (a.base.base.width(), a.base.base.height()))
        {
            self.image.set_runtime_size(width, height);
            self.image.update_image_scale();
        }
        self.image
            .file_asset_referencer
            .set_asset(owner, Some(asset));
        true
    }
    fn as_file_asset_referencer_mut(
        &mut self,
    ) -> Option<&mut crate::source::assets::file_asset_referencer::FileAssetReferencer> {
        Some(&mut self.image.file_asset_referencer)
    }
    fn file_asset_referencer_asset_updated(&mut self) -> bool {
        if let Some((width, height)) = self.image.file_asset_referencer.asset().and_then(|asset| {
            asset.with_downcast::<VideoAsset, _>(|a| (a.base.base.width(), a.base.base.height()))
        }) {
            self.image.set_runtime_size(width, height);
        }
        self.image.asset_updated();
        true
    }
    fn drawable_draw(&mut self, renderer: &mut Renderer) -> bool {
        self.draw(renderer);
        true
    }
    fn drawable_will_draw(&self) -> bool {
        !self.drawn_by_script
            && (self.image.render_image().is_some()
                || self.poster.as_ref().is_some_and(|p| {
                    p.with_downcast::<ImageAsset, _>(|a| a.render_image().is_some())
                        .unwrap_or(false)
                }))
            && self.image.base.will_draw()
            && self.image.base.render_opacity() != 0.0
    }
    fn as_intrinsically_sizeable_mut(
        &mut self,
    ) -> Option<&mut dyn crate::source::intrinsically_sizeable::IntrinsicallySizeable> {
        Some(&mut self.image)
    }
    fn layout_provider_handle(&self) -> Option<CoreHandle> {
        self.image.layout_participant()
    }
    fn semantic_provider_local_bounds(&self) -> Option<crate::source::math::aabb::Aabb> {
        Some(self.image.local_bounds())
    }
    fn drawable_hit_test(
        &mut self,
        info: &mut crate::source::hit_info::HitInfo,
        transform: &crate::source::math::mat2d::Mat2D,
    ) -> Option<CoreHandle> {
        if self.drawn_by_script {
            return None;
        }
        self.image.hit_test(info, *transform).and_then(Core::handle)
    }
    fn as_node(&self) -> Option<&crate::source::node::Node> {
        self.image.as_node()
    }
    fn as_node_mut(&mut self) -> Option<&mut crate::source::node::Node> {
        self.image.as_node_mut()
    }
    fn as_drawable(&self) -> Option<&crate::source::drawable::Drawable> {
        self.image.as_drawable()
    }
    fn as_drawable_mut(&mut self) -> Option<&mut crate::source::drawable::Drawable> {
        self.image.as_drawable_mut()
    }
    fn as_transform_component(
        &self,
    ) -> Option<&crate::source::transform_component::TransformComponent> {
        self.image.as_transform_component()
    }
    fn as_transform_component_mut(
        &mut self,
    ) -> Option<&mut crate::source::transform_component::TransformComponent> {
        self.image.as_transform_component_mut()
    }
    fn as_component(&self) -> Option<&crate::source::component::Component> {
        self.image.as_component()
    }
    fn as_component_mut(&mut self) -> Option<&mut crate::source::component::Component> {
        self.image.as_component_mut()
    }
    fn as_container_component(
        &self,
    ) -> Option<&crate::source::container_component::ContainerComponent> {
        self.image.as_container_component()
    }
    fn as_container_component_mut(
        &mut self,
    ) -> Option<&mut crate::source::container_component::ContainerComponent> {
        self.image.as_container_component_mut()
    }
    fn component_build_dependencies(&mut self) -> bool {
        self.image.component_build_dependencies()
    }
    fn lifecycle_validate(
        &mut self,
        context: &mut dyn crate::source::core_context::CoreContext,
    ) -> Option<bool> {
        Some(
            self.playback.settings().valid()
                && self.captions_valid
                && self.image.lifecycle_validate(context).unwrap_or(true),
        )
    }
    fn lifecycle_on_added_dirty(
        &mut self,
        context: &mut dyn crate::source::core_context::CoreContext,
    ) -> Option<StatusCode> {
        self.image.lifecycle_on_added_dirty(context)
    }
    fn lifecycle_on_added_clean(
        &mut self,
        context: &mut dyn crate::source::core_context::CoreContext,
    ) -> Option<StatusCode> {
        self.image.lifecycle_on_added_clean(context)
    }
    fn lifecycle_import(&mut self, stack: &mut ImportStack) -> Option<StatusCode> {
        Some(self.image.import(stack))
    }
}
