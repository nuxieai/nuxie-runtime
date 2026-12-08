//! Nuxie-owned script inputs for image and video assets (`ScriptInputImage`,
//! type 60008, and `ScriptInputVideo`, type 60009).
//!
//! Both extend `CustomProperty` and attach as children of a scripted object in
//! file or command order like the upstream `ScriptInput*` kinds.
//! - `ScriptInputImage` names an `ImageAsset` of the file (`assetId`, 60048)
//!   and supplies the same picture userdata `context:image` returns.
//! - `ScriptInputVideo` names a `VideoAsset` of the file (`assetId`, 60049),
//!   owns one hidden `Video` playback occurrence (`drawn_by_script = true`) in
//!   the owning artboard's arena while live on an artboard instance with the
//!   parent scripted object registered as its script reader, and supplies the
//!   same video userdata `context:video` returns.
use std::any::Any;

use crate::mechanical_port::source::{
    artboard::Artboard,
    assets::{
        file_asset_referencer::FileAssetReferencer,
        image_asset::ImageAsset,
        script_asset::{ScriptAsset, ScriptInput, ScriptInputBehavior},
    },
    component::Component,
    core::{
        Core, CoreArena, CoreHandle, CoreObject, CoreType, PropertySetterCompletion,
        binary_reader::BinaryReader,
        field_types::{core_callback_type::CallbackData, core_uint_type::CoreUintType},
    },
    core_context::CoreContext,
    custom_property::CustomProperty,
    file::RuntimeFileWeakHandle,
    generated::{
        assets::image_asset_base::ImageAssetBase,
        backboard_base::BackboardBase,
        component_base::{ComponentBase, ComponentBaseCallbacks},
        core_registry::{CoreCapabilities, CoreField, CoreRegistryObject},
        custom_property_base::CustomPropertyBase,
    },
    importers::{backboard_importer::BackboardImporter, import_stack::ImportStack},
    scripted::scripted_object::ScriptedObject,
    status_code::StatusCode,
};
use crate::video::{Video, VideoAsset, playback::Command as VideoCommand};

/// Property key for `ScriptInputImage.assetId`.
pub const SCRIPT_INPUT_IMAGE_ASSET_ID_PROPERTY_KEY: u16 = 60048;
/// Property key for `ScriptInputVideo.assetId`.
pub const SCRIPT_INPUT_VIDEO_ASSET_ID_PROPERTY_KEY: u16 = 60049;

/// Resolve the owning `File` for a media script input on either an artboard
/// component (imported or command-built) or a non-component scripted owner
/// (such as `ScriptedDataConverter`).
fn resolve_file(
    artboard: Option<&CoreHandle>,
    stored_file: Option<&RuntimeFileWeakHandle>,
    scripted_object: Option<&CoreHandle>,
) -> Option<RuntimeFileWeakHandle> {
    artboard
        .and_then(|board| board.with_downcast::<Artboard, _>(Artboard::file))
        .or_else(|| stored_file.cloned())
        .or_else(|| {
            scripted_object
                .and_then(|owner| {
                    owner
                        .with(|owner| {
                            owner
                                .as_scripted_object()
                                .and_then(ScriptedObject::script_asset)
                        })
                        .flatten()
                })
                .and_then(|asset| {
                    asset
                        .with_downcast::<ScriptAsset, _>(ScriptAsset::file)
                        .flatten()
                })
        })
}

/// Script input supplying an `ImageAsset` of the file to `self[name]`.
pub struct ScriptInputImage {
    pub base: CustomProperty,
    script_input: ScriptInput,
    file_asset_referencer: FileAssetReferencer,
    file: Option<RuntimeFileWeakHandle>,
    asset_id: u32,
}

impl Default for ScriptInputImage {
    fn default() -> Self {
        Self {
            base: CustomProperty::default(),
            script_input: ScriptInput::default(),
            file_asset_referencer: FileAssetReferencer::default(),
            file: None,
            asset_id: u32::MAX,
        }
    }
}

impl ScriptInputImage {
    pub const TYPE_KEY: u16 = 60008;
    pub const ASSET_ID_PROPERTY_KEY: u16 = SCRIPT_INPUT_IMAGE_ASSET_ID_PROPERTY_KEY;

    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || CustomPropertyBase::is_type_of(key)
    }

    pub fn claims_artboard_slot(&self, _import_stack: &mut ImportStack) -> bool {
        ScriptInput::takes_artboard_slot(&self.base)
    }

    pub fn asset_id(&self) -> u32 {
        self.asset_id
    }

    pub fn asset(&self) -> Option<CoreHandle> {
        self.file_asset_referencer.asset()
    }

    pub fn set_file(&mut self, value: Option<RuntimeFileWeakHandle>) {
        self.file = value;
    }

    fn name(&self) -> &str {
        self.base.base.base.base.name()
    }

    fn render_image(&self) -> Option<std::rc::Rc<dyn nuxie_render_api::RenderImage>> {
        self.file_asset_referencer
            .asset()?
            .with_downcast::<ImageAsset, _>(|asset| asset.render_image().cloned())
            .flatten()
    }

    pub fn field_id(property_key: i32) -> Option<i32> {
        (property_key == i32::from(Self::ASSET_ID_PROPERTY_KEY)).then_some(CoreUintType::ID)
    }

    pub fn uint_property(object: &dyn Any, property_key: i32) -> Option<u32> {
        let input = object.downcast_ref::<Self>()?;
        (property_key == i32::from(Self::ASSET_ID_PROPERTY_KEY)).then_some(input.asset_id)
    }

    pub fn validate_for_script_init(&self) -> bool {
        true
    }

    pub fn import(&mut self, import_stack: &mut ImportStack) -> StatusCode {
        if import_stack
            .latest::<BackboardImporter>(BackboardBase::TYPE_KEY)
            .is_none()
        {
            return StatusCode::MissingObject;
        }
        let Some(this) = self.base.handle() else {
            return StatusCode::MissingObject;
        };
        let Some(importer) = ScriptInput::owner_importer(import_stack, &self.base) else {
            return StatusCode::MissingObject;
        };
        importer.add_input(this.clone(), Self::TYPE_KEY.into(), &mut self.script_input);

        if self.script_input.scripted_object().is_some_and(|object| {
            object
                .with(|object| object.as_component().is_some())
                .unwrap_or(false)
        }) {
            let code = self.base.base.base.import(import_stack);
            if code != StatusCode::Ok {
                return code;
            }
        }
        import_stack
            .latest::<BackboardImporter>(BackboardBase::TYPE_KEY)
            .expect("super import preserves the backboard importer")
            .add_file_asset_referencer(this);
        StatusCode::Ok
    }

    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_clean(context);
        if code != StatusCode::Ok {
            return code;
        }
        if let (Some(this), Some(parent)) = (self.base.handle(), self.base.parent_handle()) {
            parent.with_mut(|parent| {
                parent.scripted_object_add_property_from_input(this, &mut self.script_input)
            });
        }
        StatusCode::Ok
    }

    /// Hydrate `self[name]` with this input's picture userdata outside any
    /// borrow of `property`. Returns `None` when `property` is not a
    /// `ScriptInputImage`.
    pub(crate) fn hydrate_occurrence(property: &CoreHandle) -> Option<bool> {
        let sync = property.with_downcast::<Self, _>(|input| {
            let object = input.script_input.scripted_object()?;
            Some((object, input.name().to_owned(), input.render_image()))
        })?;
        if let Some((object, name, image)) = sync {
            ScriptedObject::set_image_input_occurrence(&object, name, image);
        }
        Some(true)
    }

    /// Update `assetId` on a live `ScriptInputImage`, rebind its `ImageAsset`,
    /// write the new picture userdata into `self[name]`, and mark the owning
    /// scripted object dirty without rebuilding.
    pub fn set_asset_id_handle(owner: &CoreHandle, value: u32) -> bool {
        let _retained = owner.retain_arena();
        let Some((current_id, artboard, stored_file, scripted_object)) = owner
            .with_downcast::<Self, _>(|input| {
                (
                    input.asset_id,
                    input.base.artboard_handle(),
                    input.file.clone(),
                    input.script_input.scripted_object(),
                )
            })
        else {
            return false;
        };
        if current_id == value {
            return true;
        }
        let resolved_asset = resolve_file(
            artboard.as_ref(),
            stored_file.as_ref(),
            scripted_object.as_ref(),
        )
        .and_then(|file| file.with_file(|file| file.asset(value as usize)))
        .flatten()
        .filter(|asset| asset.is_type_of(ImageAssetBase::TYPE_KEY));
        let Some(sync) = owner.with_downcast_mut::<Self, _>(|input| {
            input.asset_id = value;
            input
                .file_asset_referencer
                .set_asset(owner.clone(), resolved_asset);
            input
                .script_input
                .scripted_object()
                .map(|object| (object, input.name().to_owned(), input.render_image()))
        }) else {
            return false;
        };
        if let Some((object, name, image)) = sync {
            ScriptedObject::set_image_input_occurrence(&object, name, image);
        }
        owner.notify_property_changed(Self::ASSET_ID_PROPERTY_KEY);
        true
    }
}

impl ScriptInputBehavior for ScriptInputImage {
    fn script_input(&self) -> &ScriptInput {
        &self.script_input
    }

    fn script_input_mut(&mut self) -> &mut ScriptInput {
        &mut self.script_input
    }

    fn validate_for_script_init(&self) -> bool {
        ScriptInputImage::validate_for_script_init(self)
    }

    fn init_scripted_value(&mut self) {
        let name = self.name().to_owned();
        let image = self.render_image();
        if let Some(object) = self.script_input.scripted_object() {
            ScriptedObject::set_image_input_occurrence(&object, name, image);
        }
    }
}

impl Drop for ScriptInputImage {
    fn drop(&mut self) {
        if let (Some(this), Some(object)) =
            (self.base.handle(), self.script_input.scripted_object())
        {
            object.with_mut(|object| object.scripted_object_remove_property(&this));
        }
    }
}

impl CoreType for ScriptInputImage {
    const TYPE_KEY: u16 = ScriptInputImage::TYPE_KEY;
}

impl CoreObject for ScriptInputImage {
    fn core(&self) -> &Core {
        &self.base.base.base.base.base
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.base.base.base.base.base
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
        let mut cloned = Self::default();
        cloned.asset_id = self.asset_id;
        cloned.file = self.file.clone();
        let mut callbacks = Component::default();
        cloned.base.base.copy(&self.base.base, &mut callbacks);
        if let Some(asset) = self.file_asset_referencer.asset() {
            cloned
                .file_asset_referencer
                .set_asset_unattached(Some(asset));
        }
        Some(Box::new(cloned))
    }

    fn deserialize(&mut self, property_key: u16, reader: &mut BinaryReader<'_>) -> bool {
        if property_key == Self::ASSET_ID_PROPERTY_KEY {
            self.asset_id = CoreUintType::deserialize(reader);
            true
        } else {
            let mut base = std::mem::take(&mut self.base.base);
            let mut callbacks = Component::default();
            let handled = base.deserialize(property_key, reader, &mut callbacks);
            self.base.base = base;
            handled
        }
    }
}

impl CoreRegistryObject for ScriptInputImage {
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
        field: CoreField,
        value: u32,
        completion: &mut PropertySetterCompletion,
    ) {
        match field {
            CoreField::ComponentParentId => {
                if self.base.base.base.base.set_parent_id_value(value) {
                    completion.record(
                        CoreObject::core(self),
                        ComponentBase::PARENT_ID_PROPERTY_KEY,
                    );
                }
            }
            CoreField::CustomPropertyNameId => {
                if self.base.base.set_name_id_value(value) {
                    completion.record(
                        CoreObject::core(self),
                        CustomPropertyBase::NAME_ID_PROPERTY_KEY,
                    );
                }
            }
            _ => {}
        }
    }

    fn set_string_with_completion(
        &mut self,
        field: CoreField,
        value: String,
        completion: &mut PropertySetterCompletion,
    ) {
        if field == CoreField::ComponentName && self.base.base.base.base.set_name_value(value) {
            completion.record(CoreObject::core(self), ComponentBase::NAME_PROPERTY_KEY);
        }
    }

    fn set_color_with_completion(
        &mut self,
        _field: CoreField,
        _value: i32,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_bool_with_completion(
        &mut self,
        _field: CoreField,
        _value: bool,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_double_with_completion(
        &mut self,
        _field: CoreField,
        _value: f32,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_int_with_completion(
        &mut self,
        _field: CoreField,
        _value: i32,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_callback_with_completion(
        &mut self,
        _field: CoreField,
        _value: CallbackData<'_>,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn get_uint(&mut self, field: CoreField) -> u32 {
        match field {
            CoreField::ComponentParentId => self.base.base.base.base.parent_id(),
            CoreField::CustomPropertyNameId => self.base.base.name_id(),
            _ => 0,
        }
    }

    fn get_string(&mut self, field: CoreField) -> String {
        match field {
            CoreField::ComponentName => self.base.base.base.base.name().to_owned(),
            _ => String::new(),
        }
    }

    fn get_color(&mut self, _field: CoreField) -> i32 {
        0
    }

    fn get_bool(&mut self, _field: CoreField) -> bool {
        false
    }

    fn get_double(&mut self, _field: CoreField) -> f32 {
        0.0
    }

    fn get_int(&mut self, _field: CoreField) -> i32 {
        0
    }
}

impl CoreCapabilities for ScriptInputImage {
    fn component_on_dirty(
        &mut self,
        _dirt: crate::mechanical_port::source::component_dirt::ComponentDirt,
    ) -> bool {
        true
    }

    fn component_on_dirty_is_noop(&self) -> bool {
        true
    }

    fn lifecycle_validate(&mut self, context: &mut dyn CoreContext) -> Option<bool> {
        Some(Component::validate(&mut self.base.base.base, context))
    }

    fn lifecycle_on_added_dirty(&mut self, context: &mut dyn CoreContext) -> Option<StatusCode> {
        Some(Component::on_added_dirty(&mut self.base.base.base, context))
    }

    fn lifecycle_on_added_clean(&mut self, context: &mut dyn CoreContext) -> Option<StatusCode> {
        Some(Self::on_added_clean(self, context))
    }

    fn lifecycle_import(&mut self, stack: &mut ImportStack) -> Option<StatusCode> {
        Some(Self::import(self, stack))
    }

    fn script_input_data_bind(&self) -> Option<CoreHandle> {
        self.script_input.data_bind()
    }

    fn script_input_set_scripted_object(&mut self, object: Option<CoreHandle>) -> bool {
        self.script_input.set_scripted_object(object);
        true
    }

    fn script_input_set_data_bind(
        &mut self,
        data_bind: Option<CoreHandle>,
        owns_data_bind: bool,
    ) -> bool {
        self.script_input.set_data_bind(data_bind, owns_data_bind);
        true
    }

    fn as_file_asset_referencer_mut(&mut self) -> Option<&mut FileAssetReferencer> {
        Some(&mut self.file_asset_referencer)
    }

    fn file_asset_referencer_asset_id(&self) -> Option<u32> {
        Some(self.asset_id)
    }

    fn file_asset_referencer_set_asset(&mut self, asset: CoreHandle) -> bool {
        if asset.is_type_of(ImageAssetBase::TYPE_KEY)
            && let Some(owner) = self.base.handle()
        {
            self.file_asset_referencer.set_asset(owner, Some(asset));
        }
        true
    }

    fn file_asset_referencer_asset_updated(&mut self) -> bool {
        let name = self.name().to_owned();
        let image = self.render_image();
        if let Some(object) = self.script_input.scripted_object() {
            ScriptedObject::set_image_input_occurrence(&object, name, image);
        }
        true
    }

    fn as_component(&self) -> Option<&Component> {
        Some(&self.base.base.base)
    }

    fn as_component_mut(&mut self) -> Option<&mut Component> {
        Some(&mut self.base.base.base)
    }
}

/// Script input supplying a `VideoAsset` of the file to `self[name]` as the
/// same video userdata `context:video` returns.
///
/// While live on an artboard instance, this input owns one hidden `Video`
/// occurrence allocated in the owning artboard's arena (never inserted into
/// `artboard.objects()`), with `drawn_by_script = true`, the `VideoAsset`
/// bound, and the parent scripted object registered as its script reader.
pub struct ScriptInputVideo {
    pub base: CustomProperty,
    script_input: ScriptInput,
    file_asset_referencer: FileAssetReferencer,
    file: Option<RuntimeFileWeakHandle>,
    asset_id: u32,
    playback_video: Option<CoreHandle>,
}

impl Default for ScriptInputVideo {
    fn default() -> Self {
        Self {
            base: CustomProperty::default(),
            script_input: ScriptInput::default(),
            file_asset_referencer: FileAssetReferencer::default(),
            file: None,
            asset_id: u32::MAX,
            playback_video: None,
        }
    }
}

thread_local! {
    static HIDDEN_VIDEO_REVISION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn bump_hidden_video_revision() {
    let _ = HIDDEN_VIDEO_REVISION.try_with(|rev| rev.set(rev.get().wrapping_add(1)));
}

/// Monotonic per-thread counter bumped whenever a hidden `Video` owned by a
/// `ScriptInputVideo` or a command-created `Video` is created or disposed, so
/// video-listing caches refresh within the same scene step without waiting for
/// an advance.
pub(crate) fn hidden_video_revision() -> u64 {
    HIDDEN_VIDEO_REVISION
        .try_with(std::cell::Cell::get)
        .unwrap_or(0)
}

fn spawn_hidden_video(
    arena: &CoreArena,
    input_name: &str,
    asset_id: u32,
    asset: CoreHandle,
    reader: CoreHandle,
) -> CoreHandle {
    let mut video = Video::default();
    video.drawn_by_script = true;
    video.set_asset_id(asset_id);
    video
        .as_component_mut()
        .expect("Video is a Component")
        .base
        .set_name_value(input_name.to_owned());
    let handle = arena.insert(video);
    handle.with_downcast_mut::<Video, _>(|video| {
        let bound = video.file_asset_referencer_set_asset(asset);
        debug_assert!(bound, "ScriptInputVideo only binds a VideoAsset");
        video.add_script_reader(reader);
    });
    bump_hidden_video_revision();
    handle
}

fn dispose_hidden_video(video: CoreHandle, arena: Option<&CoreArena>) {
    video.with_downcast_mut::<Video, _>(|v| {
        v.clear_script_readers();
        v.clear_frame();
        let _ = v.playback.enqueue(VideoCommand::Dispose);
    });
    video.with_mut(|core| {
        if let Some(referencer) = core.as_file_asset_referencer_mut() {
            referencer.detach(video.clone());
        }
    });
    let fallback_arena = arena.is_none().then(|| video.retain_arena()).flatten();
    if let Some(arena) = arena.or(fallback_arena.as_ref()) {
        drop(arena.remove(&video));
    }
    bump_hidden_video_revision();
}

impl ScriptInputVideo {
    pub const TYPE_KEY: u16 = 60009;
    pub const ASSET_ID_PROPERTY_KEY: u16 = SCRIPT_INPUT_VIDEO_ASSET_ID_PROPERTY_KEY;

    fn subtype(key: u16) -> bool {
        key == Self::TYPE_KEY || CustomPropertyBase::is_type_of(key)
    }

    pub fn claims_artboard_slot(&self, _import_stack: &mut ImportStack) -> bool {
        ScriptInput::takes_artboard_slot(&self.base)
    }

    pub fn asset_id(&self) -> u32 {
        self.asset_id
    }

    pub fn asset(&self) -> Option<CoreHandle> {
        self.file_asset_referencer.asset()
    }

    pub fn set_file(&mut self, value: Option<RuntimeFileWeakHandle>) {
        self.file = value;
    }

    /// The hidden `Video` occurrence owned by this input while live on an
    /// artboard instance, if a `VideoAsset` is bound.
    pub fn playback_video(&self) -> Option<CoreHandle> {
        self.playback_video
            .as_ref()
            .filter(|handle| handle.is_alive())
            .cloned()
    }

    fn name(&self) -> &str {
        self.base.base.base.base.name()
    }

    pub fn field_id(property_key: i32) -> Option<i32> {
        (property_key == i32::from(Self::ASSET_ID_PROPERTY_KEY)).then_some(CoreUintType::ID)
    }

    pub fn uint_property(object: &dyn Any, property_key: i32) -> Option<u32> {
        let input = object.downcast_ref::<Self>()?;
        (property_key == i32::from(Self::ASSET_ID_PROPERTY_KEY)).then_some(input.asset_id)
    }

    pub fn validate_for_script_init(&self) -> bool {
        true
    }

    fn ensure_playback_video(&mut self) -> Option<CoreHandle> {
        if let Some(existing) = self.playback_video.as_ref().filter(|h| h.is_alive()) {
            return Some(existing.clone());
        }
        self.playback_video = None;
        let asset = self.file_asset_referencer.asset()?;
        let reader = self.script_input.scripted_object()?;
        // Hidden Video playback is scoped to live artboard instances, which
        // expose it to host video scanners via `artboard_videos`. Non-artboard
        // scripted owners (such as `ScriptedDataConverter`) have no artboard or
        // draw phase and must not allocate undiscoverable hidden videos.
        let artboard = self.base.artboard_handle()?;
        let (is_instance, arena) = artboard.with_downcast::<Artboard, _>(|artboard| {
            (artboard.is_instance(), artboard.core_arena().clone())
        })?;
        if !is_instance {
            return None;
        }
        let video = spawn_hidden_video(&arena, self.name(), self.asset_id, asset, reader);
        self.playback_video = Some(video.clone());
        Some(video)
    }

    pub fn import(&mut self, import_stack: &mut ImportStack) -> StatusCode {
        if import_stack
            .latest::<BackboardImporter>(BackboardBase::TYPE_KEY)
            .is_none()
        {
            return StatusCode::MissingObject;
        }
        let Some(this) = self.base.handle() else {
            return StatusCode::MissingObject;
        };
        let Some(importer) = ScriptInput::owner_importer(import_stack, &self.base) else {
            return StatusCode::MissingObject;
        };
        importer.add_input(this.clone(), Self::TYPE_KEY.into(), &mut self.script_input);

        if self.script_input.scripted_object().is_some_and(|object| {
            object
                .with(|object| object.as_component().is_some())
                .unwrap_or(false)
        }) {
            let code = self.base.base.base.import(import_stack);
            if code != StatusCode::Ok {
                return code;
            }
        }
        import_stack
            .latest::<BackboardImporter>(BackboardBase::TYPE_KEY)
            .expect("super import preserves the backboard importer")
            .add_file_asset_referencer(this);
        StatusCode::Ok
    }

    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_clean(context);
        if code != StatusCode::Ok {
            return code;
        }
        if let (Some(this), Some(parent)) = (self.base.handle(), self.base.parent_handle()) {
            parent.with_mut(|parent| {
                parent.scripted_object_add_property_from_input(this, &mut self.script_input)
            });
        }
        let _ = self.ensure_playback_video();
        StatusCode::Ok
    }

    /// Hydrate `self[name]` with this input's video userdata outside any borrow
    /// of `property`. Returns `None` when `property` is not a `ScriptInputVideo`.
    pub(crate) fn hydrate_occurrence(property: &CoreHandle) -> Option<bool> {
        let sync = property.with_downcast_mut::<Self, _>(|input| {
            let video = input.ensure_playback_video();
            let object = input.script_input.scripted_object()?;
            Some((object, input.name().to_owned(), video))
        })?;
        if let Some((object, name, video)) = sync {
            ScriptedObject::set_video_input_occurrence(&object, name, video);
        }
        Some(true)
    }

    /// Dispose and remove this input's hidden `Video` occurrence from the
    /// owning artboard's arena when the input is dropped by command.
    pub(crate) fn dispose_playback_video_occurrence(owner: &CoreHandle) {
        let Some((old_video, artboard)) = owner.with_downcast_mut::<Self, _>(|input| {
            (input.playback_video.take(), input.base.artboard_handle())
        }) else {
            return;
        };
        if let Some(video) = old_video {
            let arena = artboard
                .and_then(|board| board.with_downcast::<Artboard, _>(|b| b.core_arena().clone()));
            dispose_hidden_video(video, arena.as_ref());
        }
    }

    /// Update `assetId` on a live `ScriptInputVideo`, dispose and replace its
    /// hidden `Video` occurrence, write the new video userdata into
    /// `self[name]`, and mark the owning scripted object dirty without
    /// rebuilding.
    pub fn set_asset_id_handle(owner: &CoreHandle, value: u32) -> bool {
        let _retained = owner.retain_arena();
        let Some((current_id, artboard, stored_file, scripted_object)) = owner
            .with_downcast::<Self, _>(|input| {
                (
                    input.asset_id,
                    input.base.artboard_handle(),
                    input.file.clone(),
                    input.script_input.scripted_object(),
                )
            })
        else {
            return false;
        };
        if current_id == value {
            return true;
        }
        let arena = artboard
            .as_ref()
            .and_then(|board| board.with_downcast::<Artboard, _>(|b| b.core_arena().clone()));
        let resolved_asset = resolve_file(
            artboard.as_ref(),
            stored_file.as_ref(),
            scripted_object.as_ref(),
        )
        .and_then(|file| file.with_file(|file| file.asset(value as usize)))
        .flatten()
        .filter(|asset| asset.is_type_of(VideoAsset::TYPE_KEY));
        let Some((old_video, sync)) = owner.with_downcast_mut::<Self, _>(|input| {
            let old_video = input.playback_video.take();
            input.asset_id = value;
            input
                .file_asset_referencer
                .set_asset(owner.clone(), resolved_asset);
            let new_video = input.ensure_playback_video();
            let sync = input
                .script_input
                .scripted_object()
                .map(|object| (object, input.name().to_owned(), new_video));
            (old_video, sync)
        }) else {
            return false;
        };
        if let Some(old_video) = old_video {
            dispose_hidden_video(old_video, arena.as_ref());
        }
        if let Some((object, name, video)) = sync {
            ScriptedObject::set_video_input_occurrence(&object, name, video);
        }
        owner.notify_property_changed(Self::ASSET_ID_PROPERTY_KEY);
        true
    }
}

impl ScriptInputBehavior for ScriptInputVideo {
    fn script_input(&self) -> &ScriptInput {
        &self.script_input
    }

    fn script_input_mut(&mut self) -> &mut ScriptInput {
        &mut self.script_input
    }

    fn validate_for_script_init(&self) -> bool {
        ScriptInputVideo::validate_for_script_init(self)
    }

    fn init_scripted_value(&mut self) {
        let video = self.ensure_playback_video();
        let name = self.name().to_owned();
        if let Some(object) = self.script_input.scripted_object() {
            ScriptedObject::set_video_input_occurrence(&object, name, video);
        }
    }
}

impl Drop for ScriptInputVideo {
    fn drop(&mut self) {
        if let (Some(this), Some(object)) =
            (self.base.handle(), self.script_input.scripted_object())
        {
            object.with_mut(|object| object.scripted_object_remove_property(&this));
        }
        if let Some(video) = self.playback_video.take() {
            // `dispose_hidden_video` falls back to `video.retain_arena()`, which
            // returns `None` during arena teardown and removes the hidden slot
            // when dropped individually from a still-live arena.
            dispose_hidden_video(video, None);
        }
    }
}

impl CoreType for ScriptInputVideo {
    const TYPE_KEY: u16 = ScriptInputVideo::TYPE_KEY;
}

impl CoreObject for ScriptInputVideo {
    fn core(&self) -> &Core {
        &self.base.base.base.base.base
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.base.base.base.base.base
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
        let mut cloned = Self::default();
        cloned.asset_id = self.asset_id;
        cloned.file = self.file.clone();
        let mut callbacks = Component::default();
        cloned.base.base.copy(&self.base.base, &mut callbacks);
        if let Some(asset) = self.file_asset_referencer.asset() {
            cloned
                .file_asset_referencer
                .set_asset_unattached(Some(asset));
        }
        Some(Box::new(cloned))
    }

    fn deserialize(&mut self, property_key: u16, reader: &mut BinaryReader<'_>) -> bool {
        if property_key == Self::ASSET_ID_PROPERTY_KEY {
            self.asset_id = CoreUintType::deserialize(reader);
            true
        } else {
            let mut base = std::mem::take(&mut self.base.base);
            let mut callbacks = Component::default();
            let handled = base.deserialize(property_key, reader, &mut callbacks);
            self.base.base = base;
            handled
        }
    }
}

impl CoreRegistryObject for ScriptInputVideo {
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
        field: CoreField,
        value: u32,
        completion: &mut PropertySetterCompletion,
    ) {
        match field {
            CoreField::ComponentParentId => {
                if self.base.base.base.base.set_parent_id_value(value) {
                    completion.record(
                        CoreObject::core(self),
                        ComponentBase::PARENT_ID_PROPERTY_KEY,
                    );
                }
            }
            CoreField::CustomPropertyNameId => {
                if self.base.base.set_name_id_value(value) {
                    completion.record(
                        CoreObject::core(self),
                        CustomPropertyBase::NAME_ID_PROPERTY_KEY,
                    );
                }
            }
            _ => {}
        }
    }

    fn set_string_with_completion(
        &mut self,
        field: CoreField,
        value: String,
        completion: &mut PropertySetterCompletion,
    ) {
        if field == CoreField::ComponentName && self.base.base.base.base.set_name_value(value) {
            completion.record(CoreObject::core(self), ComponentBase::NAME_PROPERTY_KEY);
        }
    }

    fn set_color_with_completion(
        &mut self,
        _field: CoreField,
        _value: i32,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_bool_with_completion(
        &mut self,
        _field: CoreField,
        _value: bool,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_double_with_completion(
        &mut self,
        _field: CoreField,
        _value: f32,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_int_with_completion(
        &mut self,
        _field: CoreField,
        _value: i32,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn set_callback_with_completion(
        &mut self,
        _field: CoreField,
        _value: CallbackData<'_>,
        _completion: &mut PropertySetterCompletion,
    ) {
    }

    fn get_uint(&mut self, field: CoreField) -> u32 {
        match field {
            CoreField::ComponentParentId => self.base.base.base.base.parent_id(),
            CoreField::CustomPropertyNameId => self.base.base.name_id(),
            _ => 0,
        }
    }

    fn get_string(&mut self, field: CoreField) -> String {
        match field {
            CoreField::ComponentName => self.base.base.base.base.name().to_owned(),
            _ => String::new(),
        }
    }

    fn get_color(&mut self, _field: CoreField) -> i32 {
        0
    }

    fn get_bool(&mut self, _field: CoreField) -> bool {
        false
    }

    fn get_double(&mut self, _field: CoreField) -> f32 {
        0.0
    }

    fn get_int(&mut self, _field: CoreField) -> i32 {
        0
    }
}

impl CoreCapabilities for ScriptInputVideo {
    fn component_on_dirty(
        &mut self,
        _dirt: crate::mechanical_port::source::component_dirt::ComponentDirt,
    ) -> bool {
        true
    }

    fn component_on_dirty_is_noop(&self) -> bool {
        true
    }

    fn lifecycle_validate(&mut self, context: &mut dyn CoreContext) -> Option<bool> {
        Some(Component::validate(&mut self.base.base.base, context))
    }

    fn lifecycle_on_added_dirty(&mut self, context: &mut dyn CoreContext) -> Option<StatusCode> {
        Some(Component::on_added_dirty(&mut self.base.base.base, context))
    }

    fn lifecycle_on_added_clean(&mut self, context: &mut dyn CoreContext) -> Option<StatusCode> {
        Some(Self::on_added_clean(self, context))
    }

    fn lifecycle_import(&mut self, stack: &mut ImportStack) -> Option<StatusCode> {
        Some(Self::import(self, stack))
    }

    fn script_input_data_bind(&self) -> Option<CoreHandle> {
        self.script_input.data_bind()
    }

    fn script_input_set_scripted_object(&mut self, object: Option<CoreHandle>) -> bool {
        self.script_input.set_scripted_object(object);
        true
    }

    fn script_input_set_data_bind(
        &mut self,
        data_bind: Option<CoreHandle>,
        owns_data_bind: bool,
    ) -> bool {
        self.script_input.set_data_bind(data_bind, owns_data_bind);
        true
    }

    fn as_file_asset_referencer_mut(&mut self) -> Option<&mut FileAssetReferencer> {
        Some(&mut self.file_asset_referencer)
    }

    fn file_asset_referencer_asset_id(&self) -> Option<u32> {
        Some(self.asset_id)
    }

    fn file_asset_referencer_set_asset(&mut self, asset: CoreHandle) -> bool {
        if asset.is_type_of(VideoAsset::TYPE_KEY)
            && let Some(owner) = self.base.handle()
        {
            self.file_asset_referencer.set_asset(owner, Some(asset));
        }
        true
    }

    fn file_asset_referencer_asset_updated(&mut self) -> bool {
        true
    }

    fn as_component(&self) -> Option<&Component> {
        Some(&self.base.base.base)
    }

    fn as_component_mut(&mut self) -> Option<&mut Component> {
        Some(&mut self.base.base.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mechanical_port::source::scripted::scripted_data_converter::ScriptedDataConverter;

    #[test]
    fn dispose_hidden_video_removes_slot_when_arena_is_none() {
        let arena = CoreArena::default();
        let asset = arena.insert(VideoAsset::default());
        let reader = arena.insert(ScriptedDataConverter::default());
        let len_before = arena.len();
        let video = spawn_hidden_video(&arena, "clip", 0, asset, reader);
        assert!(video.is_alive());
        assert_eq!(arena.len(), len_before + 1);

        dispose_hidden_video(video.clone(), None);
        assert!(
            !video.is_alive(),
            "dispose_hidden_video must remove the hidden Video from its arena even when arena=None"
        );
        assert_eq!(
            arena.len(),
            len_before,
            "arena must not retain leaked hidden Video slots after dispose_hidden_video(..., None)"
        );
    }
}
