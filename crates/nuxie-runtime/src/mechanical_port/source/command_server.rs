use std::{
    cell::{Cell, RefCell, RefMut},
    collections::HashMap,
    fmt,
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard},
    thread::{self, ThreadId},
};

use crate::RuntimeBlobAsset;
use crate::mechanical_port::source::{
    animation::semantic_listener_group::SemanticActionType,
    animation::state_machine_instance::{RuntimeStateMachineInstanceHandle, StateMachineInstance},
    assets::{audio_asset::AudioAsset, font_asset::FontAsset, image_asset::ImageAsset},
    audio::audio_source::{AudioSource, AudioSourceRef},
    bindable_artboard::RuntimeBindableArtboardHandle,
    command_queue::{
        ArtboardHandle, AudioSourceHandle, BlobAssetHandle, Command, CommandQueue,
        CommandServerCallback, CommandServerDrawCallback, DataType, DrawKey, FileHandle,
        FocusState, FocusTraversalResult, FontHandle, Message, PointerEvent, PropertyData,
        RenderImageHandle, StateMachineHandle, ViewModelInstanceData, ViewModelInstanceHandle,
        ViewModelInstanceValue,
    },
    core::{CoreArena, CoreHandle},
    factory::RuntimeFactoryHandle,
    file::{File, RuntimeFileHandle},
    file_asset_loader::{FileAssetLoader, FileAssetLoaderRef},
    generated::assets::{
        blob_asset_base::BlobAssetBase, manifest_asset_base::ManifestAssetBase,
        text_asset_base::TextAssetBase,
    },
    generated::core_registry::CoreCapabilities,
    hit_result::HitResult,
    input::{
        focus_manager::Direction,
        focusable::{Key, KeyModifiers},
    },
    layout::Alignment,
    math::{aabb::Aabb, mat2d::Mat2D, vec2d::Vec2D},
    renderer::RenderImageRef,
    renderer::compute_alignment,
    semantic::semantic_snapshot::{SemanticsBoundsUpdate, SemanticsDiff, SemanticsDiffNode},
    text::font_hb::HbFont,
    text_engine::FontRef,
    viewmodel::runtime::viewmodel_instance_runtime::{
        RuntimeViewModelInstanceHandle, ViewModelInstanceRuntime,
    },
};

pub struct Subscription {
    pub request_id: u64,
    pub data: PropertyData,
    pub root_view_model: ViewModelInstanceHandle,
}

#[derive(Default)]
struct CommandAssetRegistry {
    image_assets: TypedGlobalAssetRegistry<RenderImageHandle>,
    audio_assets: TypedGlobalAssetRegistry<AudioSourceHandle>,
    font_assets: TypedGlobalAssetRegistry<FontHandle>,
    images: HashMap<RenderImageHandle, RenderImageRef>,
    audio_sources: HashMap<AudioSourceHandle, AudioSourceRef>,
    fonts: HashMap<FontHandle, FontRef>,
}

// CoreHandle is weak: retain its arena for the lifetime of the upstream rcp.
#[derive(Clone)]
struct RetainedFileAsset {
    asset: CoreHandle,
    _arena: CoreArena,
}

#[derive(Default)]
struct GlobalAssetEntry<H> {
    resource_handle: H,
    assets_by_file_handle: HashMap<FileHandle, RetainedFileAsset>,
}

#[derive(Default)]
struct TypedGlobalAssetRegistry<H> {
    entries: HashMap<String, GlobalAssetEntry<H>>,
}

impl<H: Copy + Default + PartialEq> TypedGlobalAssetRegistry<H> {
    fn add_file_asset(&mut self, file: FileHandle, asset: &RetainedFileAsset) {
        self.entries
            .entry(file_asset_name(&asset.asset))
            .or_default()
            .assets_by_file_handle
            .insert(file, asset.clone());
    }

    fn remove_file_asset(&mut self, file: FileHandle, name: &str) {
        if let Some(entry) = self.entries.get_mut(name) {
            entry.assets_by_file_handle.remove(&file);
            if entry.resource_handle == H::default() && entry.assets_by_file_handle.is_empty() {
                self.entries.remove(name);
            }
        }
    }

    fn get_resource_handle(&self, name: &str) -> H {
        self.entries
            .get(name)
            .map(|entry| entry.resource_handle)
            .unwrap_or_default()
    }

    fn set_resource(&mut self, name: String, handle: H) {
        self.entries.entry(name).or_default().resource_handle = handle;
    }

    fn unregister_resource_by_name(&mut self, name: &str) {
        if let Some(entry) = self.entries.get_mut(name) {
            entry.resource_handle = H::default();
            if entry.assets_by_file_handle.is_empty() {
                self.entries.remove(name);
            }
        }
    }

    fn unregister_resource_by_handle(&mut self, handle: H) -> Vec<String> {
        let mut names = Vec::new();
        self.entries.retain(|name, entry| {
            if entry.resource_handle != handle {
                return true;
            }
            entry.resource_handle = H::default();
            if entry.assets_by_file_handle.is_empty() {
                return false;
            }
            names.push(name.clone());
            true
        });
        names
    }

    fn apply_to_file_assets(&self, name: &str, mut apply: impl FnMut(&CoreHandle)) {
        if let Some(entry) = self.entries.get(name) {
            for asset in entry.assets_by_file_handle.values() {
                apply(&asset.asset);
            }
        }
    }
}

fn file_asset_name(asset: &CoreHandle) -> String {
    asset
        .with(|asset| {
            CoreCapabilities::as_file_asset(asset)
                .expect("registered file asset")
                .file_asset_base()
                .unique_name()
        })
        .expect("retained file asset")
}

impl CommandAssetRegistry {
    fn add_file_assets(&mut self, file: FileHandle, assets: &[RetainedFileAsset]) {
        for asset in assets {
            if asset.asset.with_downcast::<ImageAsset, _>(|_| ()).is_some() {
                self.image_assets.add_file_asset(file, asset);
            } else if asset.asset.with_downcast::<AudioAsset, _>(|_| ()).is_some() {
                self.audio_assets.add_file_asset(file, asset);
            } else if asset.asset.with_downcast::<FontAsset, _>(|_| ()).is_some() {
                self.font_assets.add_file_asset(file, asset);
            }
        }
    }

    fn apply_resources_to_file_assets(&self, assets: &[RetainedFileAsset]) {
        for retained in assets {
            let asset = &retained.asset;
            let name = file_asset_name(asset);
            if asset.with_downcast::<ImageAsset, _>(|_| ()).is_some() {
                let handle = self.image_assets.get_resource_handle(&name);
                ImageAsset::set_render_image_occurrence(asset, self.images.get(&handle).cloned());
            } else if asset.with_downcast::<AudioAsset, _>(|_| ()).is_some() {
                let handle = self.audio_assets.get_resource_handle(&name);
                asset.with_downcast_mut::<AudioAsset, _>(|asset| {
                    asset.set_audio_source(self.audio_sources.get(&handle).cloned())
                });
            } else if asset.with_downcast::<FontAsset, _>(|_| ()).is_some() {
                let handle = self.font_assets.get_resource_handle(&name);
                FontAsset::set_font_occurrence(asset, self.fonts.get(&handle).cloned());
            }
        }
    }

    fn remove_file_assets(&mut self, file: FileHandle, assets: &[CoreHandle]) {
        for asset in assets {
            let name = file_asset_name(asset);
            if asset.with_downcast::<ImageAsset, _>(|_| ()).is_some() {
                self.image_assets.remove_file_asset(file, &name);
            } else if asset.with_downcast::<AudioAsset, _>(|_| ()).is_some() {
                self.audio_assets.remove_file_asset(file, &name);
            } else if asset.with_downcast::<FontAsset, _>(|_| ()).is_some() {
                self.font_assets.remove_file_asset(file, &name);
            }
        }
    }

    fn apply_render_image(&self, name: &str, image: Option<RenderImageRef>) {
        self.image_assets.apply_to_file_assets(name, |asset| {
            ImageAsset::set_render_image_occurrence(asset, image.clone())
        });
    }
    fn apply_audio_source(&self, name: &str, audio: Option<AudioSourceRef>) {
        self.audio_assets.apply_to_file_assets(name, |asset| {
            asset.with_downcast_mut::<AudioAsset, _>(|asset| asset.set_audio_source(audio.clone()));
        });
    }
    fn apply_font(&self, name: &str, font: Option<FontRef>) {
        self.font_assets.apply_to_file_assets(name, |asset| {
            FontAsset::set_font_occurrence(asset, font.clone())
        });
    }
}

struct CommandFileAssetLoader {
    file_assets: Rc<RefCell<Vec<RetainedFileAsset>>>,
    internal_loader: Option<FileAssetLoaderRef>,
}

impl FileAssetLoader for CommandFileAssetLoader {
    fn load_contents(
        &mut self,
        asset: CoreHandle,
        in_band_bytes: &[u8],
        factory: &RuntimeFactoryHandle,
    ) -> bool {
        if self.internal_loader.as_ref().is_some_and(|loader| {
            loader.with_loader_mut(|loader| {
                loader.load_contents(asset.clone(), in_band_bytes, factory)
            })
        }) {
            return true;
        }

        if !in_band_bytes.is_empty() {
            return false;
        }
        if asset.with_downcast::<ImageAsset, _>(|_| ()).is_some()
            || asset.with_downcast::<AudioAsset, _>(|_| ()).is_some()
            || asset.with_downcast::<FontAsset, _>(|_| ()).is_some()
        {
            self.file_assets.borrow_mut().push(RetainedFileAsset {
                _arena: asset.retain_arena().expect("live importing file asset"),
                asset,
            });
            return false;
        }

        let Some(unique_filename) = asset
            .with(|asset| {
                CoreCapabilities::as_file_asset(asset).map(|asset| {
                    asset
                        .file_asset_base()
                        .unique_filename(asset.file_extension())
                })
            })
            .flatten()
        else {
            return false;
        };

        // These assets cannot be registered externally. Leave in-band decoding
        // to the importer. TextAsset includes both ScriptAsset and ShaderAsset.
        if asset.is_type_of(TextAssetBase::TYPE_KEY)
            || asset.is_type_of(crate::mechanical_port::source::generated::assets::script_module_asset_base::ScriptModuleAssetBase::TYPE_KEY)
            || asset.is_type_of(BlobAssetBase::TYPE_KEY)
            || asset.is_type_of(ManifestAssetBase::TYPE_KEY)
        {
            return false;
        }
        eprintln!(
            "ERROR: CommandFileAssetLoader::loadContents - Unsupported asset type for asset: '{unique_filename}'"
        );
        false
    }
}

fn data_type_name(value: DataType) -> &'static str {
    match value {
        DataType::None => "None",
        DataType::String => "String",
        DataType::Number => "Number",
        DataType::Boolean => "Boolean",
        DataType::Color => "Color",
        DataType::List => "List",
        DataType::Enum => "Enum",
        DataType::Trigger => "Trigger",
        DataType::ViewModel => "View Model",
        DataType::Integer => "Integer",
        DataType::SymbolListIndex => "Symbol List Index",
        DataType::AssetImage => "Asset Image",
        DataType::AssetFont => "Asset Font",
        DataType::AssetBlob => "Asset Blob",
        _ => "Unknown DataType",
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(data_type_name(*self))
    }
}

struct SynchronizedStateMachine {
    instance: RuntimeStateMachineInstanceHandle,
    last_semantics_transform: Cell<Mat2D>,
    has_last_semantics_transform: Cell<bool>,
    gate: Mutex<()>,
}

impl SynchronizedStateMachine {
    fn new(instance: RuntimeStateMachineInstanceHandle) -> Self {
        Self {
            instance,
            last_semantics_transform: Cell::new(Mat2D::identity()),
            has_last_semantics_transform: Cell::new(false),
            gate: Mutex::new(()),
        }
    }

    fn replace(&mut self, other: Self) {
        *self = other;
    }

    fn lock(&self) -> SynchronizedStateMachineGuard<'_> {
        let gate = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SynchronizedStateMachineGuard {
            instance: self.instance.borrow_instance_mut(),
            handle: &self.instance,
            _gate: gate,
        }
    }
}

struct SynchronizedStateMachineGuard<'a> {
    instance: RefMut<'a, StateMachineInstance>,
    handle: &'a RuntimeStateMachineInstanceHandle,
    _gate: MutexGuard<'a, ()>,
}

impl SynchronizedStateMachineGuard<'_> {
    fn key_input(
        self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        let Self {
            instance,
            handle,
            _gate,
        } = self;
        // Listener actions re-enter this machine synchronously. Keep command
        // serialization while releasing only the instance's RefMut.
        drop(instance);
        let handled = handle.key_input(key, modifiers, is_pressed, is_repeat);
        drop(_gate);
        handled
    }

    fn text_input(self, text: &str) -> bool {
        let Self {
            instance,
            handle,
            _gate,
        } = self;
        drop(instance);
        let handled = handle.text_input(text);
        drop(_gate);
        handled
    }

    fn fire_semantic_action(self, node_id: u32, action: u8) {
        let Self {
            instance,
            handle,
            _gate,
        } = self;
        drop(instance);
        handle.fire_semantic_action(node_id, action);
        drop(_gate);
    }

    fn advance_and_apply(self, seconds: f32) -> bool {
        let Self {
            instance,
            handle,
            _gate,
        } = self;
        // Keep the command mutex for the entire source operation, but release
        // the owner borrow before nested machines synchronously report events.
        drop(instance);
        let result = handle.advance_and_apply(seconds);
        drop(_gate);
        result
    }
}

impl std::ops::Deref for SynchronizedStateMachineGuard<'_> {
    type Target = StateMachineInstance;
    fn deref(&self) -> &Self::Target {
        &self.instance
    }
}

impl std::ops::DerefMut for SynchronizedStateMachineGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.instance
    }
}

impl Drop for SynchronizedStateMachine {
    fn drop(&mut self) {
        self.instance
            .with_instance_mut(|instance| instance.dispose());
    }
}

pub struct CommandServer {
    was_disconnect_received: bool,
    command_queue: CommandQueue,
    factory: RuntimeFactoryHandle,
    internal_loader: Option<FileAssetLoaderRef>,
    #[cfg(debug_assertions)]
    thread_id: ThreadId,
    property_subscriptions: Vec<Subscription>,
    file_dependencies: HashMap<FileHandle, Vec<ArtboardHandle>>,
    artboard_dependencies: HashMap<ArtboardHandle, Vec<StateMachineHandle>>,
    files: HashMap<FileHandle, RuntimeFileHandle>,
    assets: CommandAssetRegistry,
    blobs: HashMap<BlobAssetHandle, Arc<RuntimeBlobAsset>>,
    artboards: HashMap<ArtboardHandle, RuntimeBindableArtboardHandle>,
    view_models: HashMap<ViewModelInstanceHandle, RuntimeViewModelInstanceHandle>,
    state_machines: Mutex<HashMap<StateMachineHandle, Arc<SynchronizedStateMachine>>>,
    unique_draws: HashMap<DrawKey, CommandServerDrawCallback>,
}

impl CommandServer {
    /// Post opaque runtime-owned data, including from run_once or draw work.
    /// The queue forwards it when process_messages runs without interpreting it.
    pub fn post_runtime_message(&self, tag: u32, payload: Vec<u8>) {
        let mut messages = self.command_queue.message_lock();
        messages.write(Message::RuntimeMessage);
        messages.write(tag);
        messages.write_byte_vector(payload);
    }

    /// Execute commands with the supplied resource factory. The optional
    /// internal loader runs first and should return true for assets it owns;
    /// those assets are excluded from command-queue global registrations.
    /// Leave it absent to handle out-of-band images, audio and fonts through
    /// the command queue.
    pub fn new(
        command_queue: CommandQueue,
        factory: RuntimeFactoryHandle,
        internal_loader: Option<FileAssetLoaderRef>,
    ) -> Box<Self> {
        Box::new(Self {
            was_disconnect_received: false,
            command_queue,
            factory,
            internal_loader,
            #[cfg(debug_assertions)]
            thread_id: thread::current().id(),
            property_subscriptions: Vec::new(),
            file_dependencies: HashMap::new(),
            artboard_dependencies: HashMap::new(),
            files: HashMap::new(),
            assets: CommandAssetRegistry::default(),
            blobs: HashMap::new(),
            artboards: HashMap::new(),
            view_models: HashMap::new(),
            state_machines: Mutex::new(HashMap::new()),
            unique_draws: HashMap::new(),
        })
    }

    pub fn factory(&self) -> RuntimeFactoryHandle {
        self.factory.clone()
    }

    fn assert_thread(&self) {
        #[cfg(debug_assertions)]
        assert_eq!(thread::current().id(), self.thread_id);
    }

    pub fn get_file(&self, handle: FileHandle) -> Option<RuntimeFileHandle> {
        self.assert_thread();
        self.files.get(&handle).cloned()
    }

    pub fn get_image(&self, handle: RenderImageHandle) -> Option<RenderImageRef> {
        self.assert_thread();
        self.assets.images.get(&handle).cloned()
    }

    pub fn get_audio_source(&self, handle: AudioSourceHandle) -> Option<AudioSourceRef> {
        self.assert_thread();
        self.assets.audio_sources.get(&handle).cloned()
    }

    pub fn get_font(&self, handle: FontHandle) -> Option<FontRef> {
        self.assert_thread();
        self.assets.fonts.get(&handle).cloned()
    }

    pub fn get_blob(&self, handle: BlobAssetHandle) -> Option<Arc<RuntimeBlobAsset>> {
        self.assert_thread();
        self.blobs.get(&handle).cloned()
    }

    pub fn with_artboard_instance<R>(
        &self,
        handle: ArtboardHandle,
        use_artboard: impl FnOnce(&crate::mechanical_port::source::artboard::ArtboardInstance) -> R,
    ) -> Option<R> {
        self.assert_thread();
        self.artboards
            .get(&handle)
            .map(|value| value.with_artboard(use_artboard))
    }

    pub fn with_artboard_instance_mut<R>(
        &self,
        handle: ArtboardHandle,
        use_artboard: impl FnOnce(&mut crate::mechanical_port::source::artboard::ArtboardInstance) -> R,
    ) -> Option<R> {
        self.assert_thread();
        self.artboards
            .get(&handle)
            .map(|value| value.with_artboard_mut(use_artboard))
    }

    pub fn get_bindable_artboard(
        &self,
        handle: ArtboardHandle,
    ) -> Option<RuntimeBindableArtboardHandle> {
        self.assert_thread();
        self.artboards.get(&handle).cloned()
    }

    fn get_state_machine_wrapper(
        &self,
        handle: StateMachineHandle,
    ) -> Option<Arc<SynchronizedStateMachine>> {
        self.assert_thread();
        self.state_machines.lock().unwrap().get(&handle).cloned()
    }

    fn get_state_machine_wrapper_synchronized(
        &self,
        handle: StateMachineHandle,
    ) -> Option<Arc<SynchronizedStateMachine>> {
        self.state_machines.lock().unwrap().get(&handle).cloned()
    }

    pub fn with_state_machine_instance_mut<R>(
        &self,
        handle: StateMachineHandle,
        use_instance: impl FnOnce(&mut StateMachineInstance) -> R,
    ) -> Option<R> {
        let wrapper = self.get_state_machine_wrapper(handle)?;
        let mut instance = wrapper.lock();
        Some(use_instance(&mut instance))
    }

    pub fn get_view_model_instance(
        &self,
        handle: ViewModelInstanceHandle,
    ) -> Option<RuntimeViewModelInstanceHandle> {
        self.assert_thread();
        self.view_models.get(&handle).cloned()
    }

    pub fn get_handle_for_instance(
        &self,
        instance: &ViewModelInstanceRuntime,
    ) -> ViewModelInstanceHandle {
        self.assert_thread();
        self.view_models
            .iter()
            .find_map(|(handle, candidate)| {
                (candidate.instance() == instance.instance()).then_some(*handle)
            })
            .unwrap_or(ViewModelInstanceHandle::NULL)
    }

    pub fn get_was_disconnected(&self) -> bool {
        self.was_disconnect_received
    }

    fn cursor_pos_for_pointer_event(
        &self,
        instance: &StateMachineInstance,
        event: &PointerEvent,
    ) -> Vec2D {
        let artboard_bounds = instance
            .artboard()
            .with_artboard(|artboard| artboard.bounds())
            .expect("CommandServer retains the state machine artboard");
        let surface_bounds = Aabb::from_min_max(Vec2D::new(0.0, 0.0), event.screen_bounds);
        if surface_bounds == artboard_bounds
            || surface_bounds.width() == 0.0
            || surface_bounds.height() == 0.0
        {
            return event.position;
        }
        let forward = compute_alignment(
            event.fit,
            event.alignment,
            &surface_bounds,
            &artboard_bounds,
            event.scale_factor,
        );
        forward.invert_or_identity() * event.position
    }

    pub fn pointer_down_synchronized(
        &self,
        handle: StateMachineHandle,
        event: &PointerEvent,
    ) -> HitResult {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return HitResult::None;
        };
        let position = wrapper
            .instance
            .with_instance(|instance| self.cursor_pos_for_pointer_event(instance, event));
        let mut instance = wrapper.lock();
        let result = instance.pointer_down(position, event.pointer_id, event.button);
        if result != HitResult::None {
            instance.advance_and_apply(0.0);
        }
        result
    }

    pub fn focus_next_synchronized(&self, handle: StateMachineHandle) -> bool {
        self.focus_next_with_result_synchronized(handle).moved
    }

    pub fn focus_previous_synchronized(&self, handle: StateMachineHandle) -> bool {
        self.focus_previous_with_result_synchronized(handle).moved
    }

    pub fn focus_next_with_result_synchronized(
        &self,
        handle: StateMachineHandle,
    ) -> FocusTraversalResult {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return FocusTraversalResult::default();
        };
        let mut instance = wrapper.lock();
        let moved = instance.focus_next();
        let state = instance.focus_state();
        FocusTraversalResult {
            moved,
            focus_state: FocusState {
                has_focus: state.has_focus,
                expects_keyboard_input: state.expects_keyboard_input,
            },
        }
    }

    pub fn focus_previous_with_result_synchronized(
        &self,
        handle: StateMachineHandle,
    ) -> FocusTraversalResult {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return FocusTraversalResult::default();
        };
        let mut instance = wrapper.lock();
        let moved = instance.focus_previous();
        let state = instance.focus_state();
        FocusTraversalResult {
            moved,
            focus_state: FocusState {
                has_focus: state.has_focus,
                expects_keyboard_input: state.expects_keyboard_input,
            },
        }
    }

    pub fn key_input_synchronized(
        &self,
        handle: StateMachineHandle,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return false;
        };
        wrapper
            .lock()
            .key_input(key, modifiers, is_pressed, is_repeat)
    }

    pub fn focus_in_direction_synchronized(
        &self,
        handle: StateMachineHandle,
        direction: Direction,
    ) -> bool {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return false;
        };
        let instance = wrapper.lock();
        let Some(manager) = instance.focus_manager() else {
            return false;
        };
        manager.with_focus_manager_mut(|manager| match direction {
            Direction::Left => manager.focus_left(),
            Direction::Right => manager.focus_right(),
            Direction::Up => manager.focus_up(),
            Direction::Down => manager.focus_down(),
        })
    }

    pub fn pointer_move_synchronized(
        &self,
        handle: StateMachineHandle,
        event: &PointerEvent,
    ) -> HitResult {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return HitResult::None;
        };
        let position = wrapper
            .instance
            .with_instance(|instance| self.cursor_pos_for_pointer_event(instance, event));
        let mut instance = wrapper.lock();
        instance.pointer_move(position, 0.0, event.pointer_id)
    }

    pub fn pointer_up_synchronized(
        &self,
        handle: StateMachineHandle,
        event: &PointerEvent,
    ) -> HitResult {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return HitResult::None;
        };
        let position = wrapper
            .instance
            .with_instance(|instance| self.cursor_pos_for_pointer_event(instance, event));
        let mut instance = wrapper.lock();
        let result = instance.pointer_up(position, event.pointer_id, event.button);
        if result != HitResult::None {
            instance.advance_and_apply(0.0);
        }
        result
    }

    /// Whether a listener under the event position responds to its button.
    pub fn listens_to_button_at_synchronized(
        &self,
        handle: StateMachineHandle,
        event: &PointerEvent,
    ) -> bool {
        let Some(wrapper) = self.get_state_machine_wrapper_synchronized(handle) else {
            return false;
        };
        let position = wrapper
            .instance
            .with_instance(|instance| self.cursor_pos_for_pointer_event(instance, event));
        let mut instance = wrapper.lock();
        instance.listens_to_button_at(position, event.button)
    }

    fn error<H: Copy + Send + fmt::Display + 'static>(
        &self,
        handle: H,
        request_id: u64,
        message: Message,
        text: String,
    ) {
        eprintln!("{text}");
        let mut messages = self.command_queue.message_lock();
        messages.write(message);
        messages.write(handle);
        messages.write(request_id);
        messages.write_name(text);
    }

    fn cleanup_artboard(&mut self, handle: ArtboardHandle, request_id: u64) {
        if self.artboards.contains_key(&handle) {
            if let Some(state_machines) = self.artboard_dependencies.remove(&handle) {
                for state_machine in state_machines {
                    if self
                        .state_machines
                        .lock()
                        .unwrap()
                        .remove(&state_machine)
                        .is_some()
                    {
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::StateMachineDeleted);
                        messages.write(state_machine);
                        messages.write(request_id);
                    }
                }
            }
            self.artboards.remove(&handle);
            let mut messages = self.command_queue.message_lock();
            messages.write(Message::ArtboardDeleted);
            messages.write(handle);
            messages.write(request_id);
        }
    }

    fn map_semantics_bounds(
        value: crate::mechanical_port::source::semantic::semantic_snapshot::Bounds,
        transform: &Mat2D,
    ) -> crate::mechanical_port::source::semantic::semantic_snapshot::Bounds {
        let mapped = transform.map_bounding_box(Aabb::new(
            value.min_x,
            value.min_y,
            value.max_x,
            value.max_y,
        ));
        crate::mechanical_port::source::semantic::semantic_snapshot::Bounds {
            min_x: mapped.min_x,
            min_y: mapped.min_y,
            max_x: mapped.max_x,
            max_y: mapped.max_y,
        }
    }

    fn map_semantics_diff_to_view_space(diff: &mut SemanticsDiff, transform: &Mat2D) {
        for node in &mut diff.added {
            node.set_bounds(Self::map_semantics_bounds(node.bounds(), transform));
        }
        for node in &mut diff.moved {
            node.set_bounds(Self::map_semantics_bounds(node.bounds(), transform));
        }
        for node in &mut diff.updated_semantic {
            node.set_bounds(Self::map_semantics_bounds(node.bounds(), transform));
        }
        for bounds in &mut diff.updated_geometry {
            bounds.set_bounds(Self::map_semantics_bounds(bounds.bounds(), transform));
        }
    }

    fn check_property_subscriptions(&mut self) {
        for subscription in &self.property_subscriptions {
            let request_id = subscription.request_id;
            let handle = subscription.root_view_model;
            let mut data = ViewModelInstanceData::new(subscription.data.clone());
            let Some(view_model) = self.get_view_model_instance(handle) else {
                continue;
            };
            let Some(property) = view_model.property(&data.meta_data.name) else {
                continue;
            };
            if !property.has_changed() {
                continue;
            }
            property.clear_changes();
            data.value = match data.meta_data.data_type {
                DataType::AssetImage
                | DataType::AssetFont
                | DataType::AssetBlob
                | DataType::Trigger
                | DataType::List => ViewModelInstanceValue::None,
                DataType::Boolean => ViewModelInstanceValue::Bool(
                    view_model
                        .property_boolean(&data.meta_data.name)
                        .expect("a subscribed Boolean property keeps its authored type")
                        .value(),
                ),
                DataType::Color => ViewModelInstanceValue::Color(
                    view_model
                        .property_color(&data.meta_data.name)
                        .expect("a subscribed Color property keeps its authored type")
                        .value() as u32,
                ),
                DataType::Number => ViewModelInstanceValue::Number(
                    view_model
                        .property_number(&data.meta_data.name)
                        .expect("a subscribed Number property keeps its authored type")
                        .value(),
                ),
                DataType::Enum => ViewModelInstanceValue::String(
                    view_model
                        .property_enum(&data.meta_data.name)
                        .expect("a subscribed Enum property keeps its authored type")
                        .value(),
                ),
                DataType::String => ViewModelInstanceValue::String(
                    view_model
                        .property_string(&data.meta_data.name)
                        .expect("a subscribed String property keeps its authored type")
                        .value(),
                ),
                other => {
                    self.error(
                        handle,
                        request_id,
                        Message::ViewModelError,
                        format!(
                            "ERROR : Invalid data type {{{}}} when checking subscriptions",
                            data_type_name(other)
                        ),
                    );
                    continue;
                }
            };
            let mut messages = self.command_queue.message_lock();
            messages.write(Message::ViewModelPropertyValueReceived);
            messages.write(handle);
            messages.write(data.meta_data.data_type);
            messages.write_name(data.meta_data.name.clone());
            messages.write(request_id);
            match data.value {
                ViewModelInstanceValue::None => {}
                ViewModelInstanceValue::Bool(value) => {
                    messages.write(value);
                }
                ViewModelInstanceValue::Number(value) => {
                    messages.write(value);
                }
                ViewModelInstanceValue::Color(value) => {
                    messages.write(value);
                }
                ViewModelInstanceValue::String(value) => {
                    messages.write_name(value);
                }
            }
        }
    }

    pub fn serve_until_disconnect(&mut self) {
        while self.wait_commands() {}
    }

    pub fn wait_commands(&mut self) -> bool {
        if self.command_queue.command_stream_is_empty() {
            let mut lock = self.command_queue.command_lock();
            while self.command_queue.command_stream_is_empty() {
                assert!(self.command_queue.callbacks_are_empty());
                assert!(self.command_queue.byte_vectors_are_empty());
                assert!(self.command_queue.names_are_empty());
                self.command_queue.wait_for_command(&mut lock);
            }
        }
        self.process_commands()
    }

    pub fn process_commands(&mut self) -> bool {
        assert!(!self.was_disconnect_received);
        self.assert_thread();
        let mut lock = self.command_queue.command_lock();
        if self.command_queue.command_stream_is_empty() {
            return !self.was_disconnect_received;
        }
        self.command_queue.push_command(Command::CommandLoopBreak);
        assert!(self.unique_draws.is_empty());
        let mut should_process_commands = true;
        loop {
            let command = self.command_queue.read_command();
            match command {
                Command::LoadFile => {
                    let handle: FileHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let bytes = self.command_queue.pop_bytes();
                    let scripting_factory = self.command_queue.pop_scripting_context_factory();
                    lock.unlock();
                    let file_assets = Rc::new(RefCell::new(Vec::new()));
                    let loader = FileAssetLoaderRef::new(Box::new(CommandFileAssetLoader {
                        file_assets: file_assets.clone(),
                        internal_loader: self.internal_loader.clone(),
                    }));
                    let vm = scripting_factory.and_then(|make_vm| make_vm(self.factory()));
                    let file = File::import_with_loader(&bytes, self.factory(), None, loader, vm);
                    if let Some(file) = file {
                        let file_assets = file_assets.borrow().clone();
                        self.assets.add_file_assets(handle, &file_assets);
                        self.assets.apply_resources_to_file_assets(&file_assets);
                        self.file_dependencies.insert(handle, Vec::new());
                        self.files.insert(handle, file);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::FileLoaded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FileError,
                            "failed to load Rive file.".into(),
                        );
                    }
                }
                Command::DeleteFile => {
                    let handle: FileHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(file) = self.files.get(&handle) {
                        file.with_file(|file| {
                            self.assets.remove_file_assets(handle, file.assets())
                        });
                        self.files.remove(&handle);
                    }
                    if let Some(artboards) = self.file_dependencies.remove(&handle) {
                        for artboard in artboards {
                            self.cleanup_artboard(artboard, request_id);
                        }
                    }
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::FileDeleted);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::DecodeImage => {
                    let handle: RenderImageHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let bytes = self.command_queue.pop_bytes();
                    lock.unlock();
                    let image = self
                        .factory
                        .with_factory_mut(|factory| factory.decode_image(&bytes));
                    if let Ok(image) = image {
                        let image: RenderImageRef = Rc::from(image);
                        self.assets.images.insert(handle, image);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::ImageDecoded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ImageError,
                            "Command Server failed to decode image".into(),
                        );
                    }
                }
                Command::ExternalImage => {
                    let handle: RenderImageHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let image = self.command_queue.pop_external_image();
                    lock.unlock();
                    if let Some(image) = image {
                        let image: Rc<dyn nuxie_render_api::RenderImage + Send> = Rc::from(image);
                        let image: RenderImageRef = image;
                        self.assets.images.insert(handle, image);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::ImageDecoded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ImageError,
                            "External image was empty".into(),
                        );
                    }
                }
                Command::DeleteImage => {
                    let handle: RenderImageHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    self.assets.images.remove(&handle);
                    for name in self
                        .assets
                        .image_assets
                        .unregister_resource_by_handle(handle)
                    {
                        self.assets.apply_render_image(&name, None);
                    }
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::ImageDeleted);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::DecodeBlob => {
                    let handle: BlobAssetHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let bytes = self.command_queue.pop_bytes();
                    lock.unlock();
                    self.blobs.insert(
                        handle,
                        Arc::new(RuntimeBlobAsset::new("", Arc::from(bytes))),
                    );
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::BlobDecoded);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::ExternalBlob => {
                    let handle: BlobAssetHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let blob = self.command_queue.pop_external_blob();
                    lock.unlock();
                    if let Some(blob) = blob {
                        self.blobs.insert(handle, blob);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::BlobDecoded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::BlobError,
                            "External blob was empty".into(),
                        );
                    }
                }
                Command::DeleteBlob => {
                    let handle: BlobAssetHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    self.blobs.remove(&handle);
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::BlobDeleted);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::DecodeAudio => {
                    let handle: AudioSourceHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let bytes = self.command_queue.pop_bytes();
                    lock.unlock();
                    if let Some(audio) = AudioSource::from_encoded(&bytes) {
                        self.assets.audio_sources.insert(handle, audio);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::AudioDecoded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::AudioError,
                            "Command Server failed to decode audio".into(),
                        );
                    }
                }
                Command::ExternalAudio => {
                    let handle: AudioSourceHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let audio = self.command_queue.pop_external_audio();
                    lock.unlock();
                    if let Some(audio) = audio {
                        self.assets.audio_sources.insert(handle, audio);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::AudioDecoded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::AudioError,
                            "External audio source was invalid".into(),
                        );
                    }
                }
                Command::DeleteAudio => {
                    let handle: AudioSourceHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    self.assets.audio_sources.remove(&handle);
                    for name in self
                        .assets
                        .audio_assets
                        .unregister_resource_by_handle(handle)
                    {
                        self.assets.apply_audio_source(&name, None);
                    }
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::AudioDeleted);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::DecodeFont => {
                    let handle: FontHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let bytes = self.command_queue.pop_bytes();
                    lock.unlock();
                    if let Some(font) = HbFont::decode_owned(bytes) {
                        self.assets.fonts.insert(handle, font);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::FontDecoded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FontError,
                            "Command Server failed to decode font".into(),
                        );
                    }
                }
                Command::ExternalFont => {
                    let handle: FontHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let font = self.command_queue.pop_external_font();
                    lock.unlock();
                    if let Some(font) = font.as_ref().map(|font| font.native_handle()) {
                        self.assets.fonts.insert(handle, font);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::FontDecoded);
                        messages.write(handle);
                        messages.write(request_id);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FontError,
                            "Command Server failed to decode font".into(),
                        );
                    }
                }
                Command::DeleteFont => {
                    let handle: FontHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    self.assets.fonts.remove(&handle);
                    for name in self
                        .assets
                        .font_assets
                        .unregister_resource_by_handle(handle)
                    {
                        self.assets.apply_font(&name, None);
                    }
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::FontDeleted);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::InstantiateArtboard => {
                    let handle: ArtboardHandle = self.command_queue.read();
                    let file_handle: FileHandle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(file) = self.get_file(file_handle) {
                        let artboard = file.with_file(|file| {
                            if name.is_empty() {
                                file.bindable_artboard_default()
                            } else {
                                file.bindable_artboard_named(&name)
                            }
                        });
                        if let Some(artboard) = artboard {
                            self.artboard_dependencies.insert(handle, Vec::new());
                            self.artboards.insert(handle, artboard);
                            let mut messages = self.command_queue.message_lock();
                            messages.write(Message::ArtboardInstantiated);
                            messages.write(file_handle);
                            messages.write(handle);
                            messages.write(request_id);
                        } else {
                            self.error(
                                file_handle,
                                request_id,
                                Message::FileError,
                                format!("artboard \"{name}\" not found."),
                            );
                        }
                    } else {
                        self.error(
                            file_handle,
                            request_id,
                            Message::FileError,
                            format!("file {file_handle} not found when trying to create artboard"),
                        );
                    }
                }
                Command::SetArtboardSize => {
                    let handle = self.command_queue.read();
                    let width = self.command_queue.read();
                    let height = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(artboard) = self.get_bindable_artboard(handle) {
                        artboard.artboard_handle().set_size(width, height);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ArtboardError,
                            format!("artboard {handle} not found when trying to set artboard size"),
                        );
                    }
                }
                Command::ResetArtboardSize => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(artboard) = self.get_bindable_artboard(handle) {
                        artboard.artboard_handle().reset_size();
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ArtboardError,
                            format!(
                                "artboard {handle} not found when trying to reset artboard size"
                            ),
                        );
                    }
                }
                Command::SetArtboardVolume => {
                    let handle = self.command_queue.read();
                    let volume = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if self
                        .with_artboard_instance_mut(handle, |artboard| artboard.set_volume(volume))
                        .is_none()
                    {
                        self.error(
                            handle,
                            request_id,
                            Message::ArtboardError,
                            format!(
                                "artboard {handle} not found when trying to set artboard volume"
                            ),
                        );
                    }
                }
                Command::GetArtboardVolume => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(volume) =
                        self.with_artboard_instance(handle, |artboard| artboard.volume())
                    {
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::ArtboardVolumeReceived);
                        messages.write(handle);
                        messages.write(request_id);
                        messages.write(volume);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ArtboardError,
                            format!(
                                "Invalid artboard handle {handle} when getting artboard volume"
                            ),
                        );
                    }
                }
                Command::DeleteArtboard => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    self.cleanup_artboard(handle, request_id);
                }
                Command::InstantiateViewModel
                | Command::InstantiateBlankViewModel
                | Command::InstantiateViewModelForArtboard
                | Command::InstantiateBlankViewModelForArtboard => {
                    let uses_instance_name = matches!(
                        command,
                        Command::InstantiateViewModel | Command::InstantiateViewModelForArtboard
                    );
                    let uses_artboard = matches!(
                        command,
                        Command::InstantiateViewModelForArtboard
                            | Command::InstantiateBlankViewModelForArtboard
                    );
                    let file_handle = self.command_queue.read();
                    let artboard_handle = uses_artboard.then(|| self.command_queue.read());
                    let view_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let view_model_name = if uses_artboard {
                        String::new()
                    } else {
                        self.command_queue.pop_name()
                    };
                    let instance_name = if uses_instance_name {
                        Some(self.command_queue.pop_name())
                    } else {
                        None
                    };
                    lock.unlock();
                    let Some(file) = self.get_file(file_handle) else {
                        self.error(
                            file_handle,
                            request_id,
                            Message::FileError,
                            format!(
                                "File {file_handle} not found when creating view model instance "
                            ),
                        );
                        continue;
                    };
                    let view_model = if let Some(artboard_handle) = artboard_handle {
                        if let Some(source) = self
                            .get_bindable_artboard(artboard_handle)
                            .and_then(|artboard| artboard.source_artboard_handle())
                        {
                            let view_model = file
                                .with_file(|file| file.default_artboard_view_model(Some(source)));
                            if view_model.is_none() {
                                self.error(
                                    file_handle,
                                    request_id,
                                    Message::FileError,
                                    format!("No view model found for artboard {artboard_handle}"),
                                );
                            }
                            view_model
                        } else {
                            let message = match instance_name.as_deref() {
                                Some("") => format!(
                                    "ArtboardInstance {artboard_handle} Not found when trying to create default view model with default view model instance"
                                ),
                                Some(name) => format!(
                                    "ArtboardInstance {artboard_handle} Not found when trying to create default view model with view model instance name {name}"
                                ),
                                None => format!(
                                    "ArtboardInstance {artboard_handle} Not found when trying to create default view model with blank view model instance"
                                ),
                            };
                            self.error(file_handle, request_id, Message::FileError, message);
                            None
                        }
                    } else {
                        let view_model =
                            file.with_file(|file| file.view_model_by_name(&view_model_name));
                        if view_model.is_none() {
                            self.error(
                                file_handle,
                                request_id,
                                Message::FileError,
                                format!("View model {view_model_name} not found"),
                            );
                        }
                        view_model
                    };
                    let Some(view_model) = view_model else {
                        continue;
                    };
                    let failure_message = match instance_name.as_deref() {
                        Some("") => format!(
                            "Could not create default view model instance from view model {view_model_name}"
                        ),
                        Some(name) => format!(
                            "Could not create view model instance named {name}from view model {view_model_name}"
                        ),
                        None => format!(
                            "Could not create blank view model instance from view model {view_model_name}"
                        ),
                    };
                    let instance = match instance_name.as_deref() {
                        Some("") => Some(view_model.create_default_instance()),
                        Some(name) => view_model.create_instance_from_name(name),
                        None => Some(view_model.create_instance()),
                    };
                    if let Some(instance) = instance {
                        self.view_models.insert(view_handle, instance);
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::ViewModelInstanceInstantiated);
                        messages.write(file_handle);
                        messages.write(view_handle);
                        messages.write(request_id);
                    } else {
                        self.error(file_handle, request_id, Message::FileError, failure_message);
                    }
                }
                Command::AddViewModelListValue => {
                    let root_handle = self.command_queue.read();
                    let view_handle = self.command_queue.read();
                    let index: i32 = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let path = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(root) = self.get_view_model_instance(root_handle) {
                        if let Some(view_model) = self.get_view_model_instance(view_handle) {
                            if let Some(property) = root.property_list(&path) {
                                if index >= 0 {
                                    property.add_instance_at(view_model, index);
                                } else {
                                    property.add_instance(view_model);
                                }
                            } else {
                                self.error(root_handle, request_id, Message::ViewModelError, format!("failed to find list at path {path} when trying to add to a list"));
                            }
                        } else {
                            self.error(root_handle, request_id, Message::ViewModelError, format!("failed to find value view model {view_handle} isntance for add list"));
                        }
                    } else {
                        self.error(
                            root_handle,
                            request_id,
                            Message::ViewModelError,
                            format!(
                                "failed to find root view model isntance {root_handle}for add list"
                            ),
                        );
                    }
                }
                Command::RemoveViewModelListValue => {
                    let root_handle = self.command_queue.read();
                    let view_handle = self.command_queue.read();
                    let index: i32 = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let path = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(root) = self.get_view_model_instance(root_handle) {
                        if let Some(property) = root.property_list(&path) {
                            if index >= 0 {
                                property.remove_instance_at(index);
                            } else if let Some(view_model) =
                                self.get_view_model_instance(view_handle)
                            {
                                property.remove_instance(&view_model);
                            }
                        } else {
                            self.error(root_handle, request_id, Message::ViewModelError, format!("failed to find list on view model isntance for remove at path {path}"));
                        }
                    } else {
                        self.error(
                            root_handle,
                            request_id,
                            Message::ViewModelError,
                            format!(
                                "failed to find view model instance {root_handle} for remove list"
                            ),
                        );
                    }
                }
                Command::SwapViewModelListValue => {
                    let root_handle = self.command_queue.read();
                    let index_a: i32 = self.command_queue.read();
                    let index_b: i32 = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let path = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(view_model) = self.get_view_model_instance(root_handle) {
                        if let Some(list) = view_model.property_list(&path) {
                            list.swap(index_a as u32, index_b as u32);
                        } else {
                            self.error(root_handle, request_id, Message::ViewModelError, format!("failed to find list on view model isntance for swap at path {path}"));
                        }
                    } else {
                        self.error(
                            root_handle,
                            request_id,
                            Message::ViewModelError,
                            format!("failed to find view model instance {root_handle} for swap"),
                        );
                    }
                }
                Command::SubscribeViewModelProperty | Command::UnsubscribeViewModelProperty => {
                    let root_handle = self.command_queue.read();
                    let data_type = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    let data = PropertyData {
                        name,
                        data_type,
                        enum_name: String::new(),
                    };
                    if command == Command::SubscribeViewModelProperty {
                        if let Some(view) = self.get_view_model_instance(root_handle) {
                            if !matches!(
                                data_type,
                                DataType::ViewModel
                                    | DataType::Integer
                                    | DataType::None
                                    | DataType::SymbolListIndex
                            ) {
                                if view.property(&data.name).is_some() {
                                    self.property_subscriptions.push(Subscription {
                                        request_id,
                                        data,
                                        root_view_model: root_handle,
                                    });
                                } else {
                                    self.error(
                                        root_handle,
                                        request_id,
                                        Message::ViewModelError,
                                        format!(
                                            "Property {} not found when subscribing",
                                            data.name
                                        ),
                                    );
                                }
                            } else {
                                self.error(
                                    root_handle,
                                    request_id,
                                    Message::ViewModelError,
                                    format!(
                                        "Property type {} is not valid when subscribing",
                                        data_type_name(data_type)
                                    ),
                                );
                            }
                        } else {
                            self.error(root_handle, request_id, Message::ViewModelError, format!("Root view model {root_handle} not found when subscribing to property {}", data.name));
                        }
                    } else {
                        self.property_subscriptions.retain(|value| {
                            !(value.data.name == data.name
                                && value.data.data_type == data.data_type
                                && value.root_view_model == root_handle)
                        });
                    }
                }
                Command::RefNestedViewModel => {
                    let root = self.command_queue.read();
                    let nested = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let path = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(root_view) = self.get_view_model_instance(root) {
                        if let Some(value) = root_view.property_view_model(&path) {
                            self.view_models.insert(nested, value);
                            let mut messages = self.command_queue.message_lock();
                            messages.write(Message::ViewModelInstanceInstantiated);
                            messages.write(FileHandle::NULL);
                            messages.write(nested);
                            messages.write(request_id);
                        } else {
                            self.error(nested, request_id, Message::ViewModelError, format!("Nested view not found at path{path} when refing nested view model"));
                        }
                    } else {
                        self.error(nested, request_id, Message::ViewModelError, format!("Root view model {root} not found when refing nested view model at path {path}"));
                    }
                }
                Command::RefListViewModel => {
                    let root = self.command_queue.read();
                    let index = self.command_queue.read();
                    let list_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let path = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(root_view) = self.get_view_model_instance(root) {
                        if let Some(list) = root_view.property_list(&path) {
                            if let Some(value) = list.instance_at(index) {
                                self.view_models.insert(list_handle, value);
                                let mut messages = self.command_queue.message_lock();
                                messages.write(Message::ViewModelInstanceInstantiated);
                                messages.write(FileHandle::NULL);
                                messages.write(list_handle);
                                messages.write(request_id);
                            } else {
                                self.error(
                                    root,
                                    request_id,
                                    Message::ViewModelError,
                                    format!("View model not found on list {path} at index {index}"),
                                );
                            }
                        } else {
                            self.error(root, request_id, Message::ViewModelError, format!("List not found at path {path} when refing view model at index {index}"));
                        }
                    } else {
                        self.error(root, request_id, Message::ViewModelError, format!("Root view model{root} not found when refing nested view model at path {path}"));
                    }
                }
                Command::DeleteViewModel => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    self.view_models.remove(&handle);
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::ViewModelDeleted);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::InstantiateStateMachine => {
                    let handle = self.command_queue.read();
                    let artboard_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(artboard) = self.get_bindable_artboard(artboard_handle) {
                        let artboard = artboard.artboard_handle();
                        let instance = if name.is_empty() {
                            artboard.default_state_machine()
                        } else {
                            artboard.state_machine_named(&name)
                        };
                        if let Some(instance) = instance {
                            self.state_machines
                                .lock()
                                .unwrap()
                                .insert(handle, Arc::new(SynchronizedStateMachine::new(instance)));
                            self.artboard_dependencies
                                .get_mut(&artboard_handle)
                                .unwrap()
                                .push(handle);
                            let mut messages = self.command_queue.message_lock();
                            messages.write(Message::StateMachineInstantiated);
                            messages.write(artboard_handle);
                            messages.write(handle);
                            messages.write(request_id);
                        } else {
                            self.error(artboard_handle, request_id, Message::ArtboardError, format!("Could not create state machine with name \"{name}\" because it was not found."));
                        }
                    } else {
                        self.error(artboard_handle, request_id, Message::ArtboardError, format!("Could not create state machine with name \"{name}\" because the owning artboard {artboard_handle} was not found."));
                    }
                }
                Command::BindViewModelInstance | Command::SetViewModelInstance => {
                    let handle = self.command_queue.read();
                    let view_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        if let Some(view) = self.get_view_model_instance(view_handle) {
                            let mut instance = wrapper.lock();
                            if command == Command::BindViewModelInstance {
                                instance.bind_view_model_instance(view.instance());
                            } else {
                                instance.set_view_model_instance(view.instance());
                            }
                        } else {
                            self.error(handle, request_id, Message::StateMachineError, format!("View model instance {view_handle} not found when trying to bind or set on a state machine"));
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for binding view model."),
                        );
                    }
                }
                Command::ClearViewModelInstance => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        if let Some(context) = wrapper.lock().data_context() {
                            context.set_main_view_model_instance(None);
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!(
                                "State machine {handle} not found for clearing view model instance."
                            ),
                        );
                    }
                }
                Command::SetGlobalViewModelInstance => {
                    let handle = self.command_queue.read();
                    let view_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        if let Some(view) = self.get_view_model_instance(view_handle) {
                            if !wrapper
                                .lock()
                                .set_global_view_model_instance(&name, view.instance())
                            {
                                self.error(handle, request_id, Message::StateMachineError, format!("Could not set global view model instance {view_handle} under name {name} on a state machine"));
                            }
                        } else {
                            self.error(handle, request_id, Message::StateMachineError, format!("View model instance {view_handle} not found when trying to set a global view model instance on a state machine"));
                        }
                    } else {
                        self.error(handle, request_id, Message::StateMachineError, format!("State machine {handle} not found for setting global view model instance."));
                    }
                }
                Command::ClearGlobalViewModelInstance => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        if !wrapper.lock().set_global_view_model_instance(&name, None) {
                            self.error(
                                handle,
                                request_id,
                                Message::StateMachineError,
                                format!(
                                    "Could not clear global view model instance under name {name} on a state machine"
                                ),
                            );
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!(
                                "State machine {handle} not found for clearing global view model instance."
                            ),
                        );
                    }
                }
                Command::GetGlobalViewModelInstance => {
                    let handle = self.command_queue.read();
                    let view_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let view = {
                            let instance = wrapper.lock();
                            instance.global_view_model_instance(&name)
                        };
                        if let Some(view) = view {
                            self.view_models
                                .insert(view_handle, Rc::new(ViewModelInstanceRuntime::new(view)));
                            let mut messages = self.command_queue.message_lock();
                            messages.write(Message::StateMachineViewModelInstanceReceived);
                            messages.write(handle);
                            messages.write(view_handle);
                            messages.write(request_id);
                        } else {
                            self.error(handle, request_id, Message::StateMachineError, format!("No global view model instance named {name} bound to state machine {handle}"));
                        }
                    } else {
                        self.error(handle, request_id, Message::StateMachineError, format!("State machine {handle} not found for getting global view model instance."));
                    }
                }
                Command::GetMainViewModelInstance => {
                    let handle = self.command_queue.read();
                    let view_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let view = {
                            let instance = wrapper.lock();
                            instance.data_context().and_then(|context| {
                                context.with_context(|context| context.main_view_model_instance())
                            })
                        };
                        if let Some(view) = view {
                            self.view_models
                                .insert(view_handle, Rc::new(ViewModelInstanceRuntime::new(view)));
                            let mut messages = self.command_queue.message_lock();
                            messages.write(Message::StateMachineViewModelInstanceReceived);
                            messages.write(handle);
                            messages.write(view_handle);
                            messages.write(request_id);
                        } else {
                            self.error(
                                handle,
                                request_id,
                                Message::StateMachineError,
                                format!(
                                    "No main view model instance bound to state machine {handle}"
                                ),
                            );
                        }
                    } else {
                        self.error(handle, request_id, Message::StateMachineError, format!("State machine {handle} not found for getting main view model instance."));
                    }
                }
                Command::Bind => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        wrapper.lock().bind();
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for binding data context."),
                        );
                    }
                }
                Command::AdvanceStateMachine => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let elapsed = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        if !wrapper.lock().advance_and_apply(elapsed) {
                            let mut messages = self.command_queue.message_lock();
                            messages.write(Message::StateMachineSettled);
                            messages.write(handle);
                            messages.write(request_id);
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for advance."),
                        );
                    }
                }
                Command::DeleteStateMachine => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    self.state_machines.lock().unwrap().remove(&handle);
                    let mut messages = self.command_queue.message_lock();
                    messages.write(Message::StateMachineDeleted);
                    messages.write(handle);
                    messages.write(request_id);
                }
                Command::EnableSemantics => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        wrapper.lock().enable_semantics();
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for enableSemantics."),
                        );
                    }
                }
                Command::DrainSemanticsDiff => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let fit = self.command_queue.read();
                    let ax = self.command_queue.read();
                    let ay = self.command_queue.read();
                    let scale = self.command_queue.read();
                    let view_bounds = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let mut instance = wrapper.lock();
                        if let Some(manager) = instance.semantic_manager() {
                            let mut diff =
                                manager.with_semantic_manager_mut(|manager| manager.drain_diff());
                            // Artboard bounds and viewport history are read/updated
                            // while the synchronized state-machine gate is held.
                            let mut transform = Mat2D::identity();
                            if let Some(artboard) = instance.artboard().upgrade() {
                                let surface = Aabb::from_min_max(Vec2D::new(0.0, 0.0), view_bounds);
                                if surface.width() != 0.0 && surface.height() != 0.0 {
                                    transform = compute_alignment(
                                        fit,
                                        Alignment::new(ax, ay),
                                        &surface,
                                        &artboard.with_artboard(|artboard| artboard.bounds()),
                                        scale,
                                    );
                                }
                            }
                            let transform_changed = wrapper.has_last_semantics_transform.get()
                                && wrapper.last_semantics_transform.get() != transform;
                            wrapper.last_semantics_transform.set(transform);
                            wrapper.has_last_semantics_transform.set(true);
                            if transform_changed {
                                diff.frame_number =
                                    crate::mechanical_port::source::artboard::Artboard::frame_id();
                                manager.with_semantic_manager(|manager| {
                                    diff.updated_geometry = manager.bounds_snapshot();
                                    diff.tree_version = manager.version();
                                    diff.root_id = manager.root_id();
                                });
                            }
                            if !diff.is_empty() {
                                drop(instance);
                                if transform != Mat2D::identity() {
                                    Self::map_semantics_diff_to_view_space(&mut diff, &transform);
                                }
                                let mut messages = self.command_queue.message_lock();
                                messages.write(Message::SemanticsDiffReceived);
                                messages.write(handle);
                                messages.write(request_id);
                                messages.write_semantics_diff(diff);
                            }
                        } else {
                            drop(instance);
                            self.error(handle, request_id, Message::StateMachineError, format!("Semantics not enabled on state machine {handle}; call enableSemantics before drainSemanticsDiff."));
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for drainSemanticsDiff."),
                        );
                    }
                }
                Command::FireSemanticAction => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let node_id = self.command_queue.read();
                    let action: SemanticActionType = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let instance = wrapper.lock();
                        if instance.semantic_manager().is_some() {
                            instance.fire_semantic_action(node_id, action as u8);
                        } else {
                            drop(instance);
                            self.error(handle, request_id, Message::StateMachineError, format!("Semantics not enabled on state machine {handle}; call enableSemantics before fireSemanticAction."));
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for fireSemanticAction."),
                        );
                    }
                }
                Command::RequestSemanticFocus => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let node_id = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let mut instance = wrapper.lock();
                        if let Some(manager) = instance.semantic_manager() {
                            manager.request_focus(node_id);
                        } else {
                            drop(instance);
                            self.error(handle, request_id, Message::StateMachineError, format!("Semantics not enabled on state machine {handle}; call enableSemantics before requestSemanticFocus."));
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for requestSemanticFocus."),
                        );
                    }
                }
                Command::ClearSemanticFocus => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let instance = wrapper.lock();
                        if let Some(manager) = instance.focus_manager() {
                            manager.with_focus_manager_mut(|manager| manager.clear_focus());
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for clearSemanticFocus."),
                        );
                    }
                }
                Command::RunOnce => {
                    let callback: CommandServerCallback = self.command_queue.pop_callback();
                    lock.unlock();
                    callback(self);
                }
                Command::Draw => {
                    let key = self.command_queue.read();
                    let callback = self.command_queue.pop_draw_callback();
                    lock.unlock();
                    self.unique_draws.insert(key, callback);
                }
                Command::CancelDraw => {
                    let key = self.command_queue.read();
                    lock.unlock();
                    self.unique_draws.remove(&key);
                }
                Command::CommandLoopBreak => {
                    lock.unlock();
                    should_process_commands = false;
                }
                Command::ListArtboards => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(file) = self.get_file(handle) {
                        let values = file.with_file(|file| {
                            (0..file.artboard_count())
                                .map(|index| file.artboard_name_at(index))
                                .collect::<Vec<_>>()
                        });
                        let mut m = self.command_queue.message_lock();
                        m.write(Message::ArtboardsListed);
                        m.write(handle);
                        m.write(request_id);
                        m.write(values.len());
                        for value in values {
                            m.write_name(value);
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FileError,
                            format!("Invalid file handle {handle} when getting list of artboards"),
                        );
                    }
                }
                Command::ListFileAssets => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(file) = self.get_file(handle) {
                        let values = file.with_file(|file| {
                            file.assets()
                                .iter()
                                .filter_map(|value| {
                                    let core_type = value.core_type()?;
                                    value.with(|value| {
                                        let asset = CoreCapabilities::as_file_asset(value)?;
                                        Some((
                                            asset.file_asset_base().asset_id(),
                                            core_type,
                                            asset.file_asset_base().name().to_owned(),
                                            asset.file_asset_base().unique_name(),
                                            asset.file_asset_base().cdn_uuid_str(),
                                            asset.file_asset_base().cdn_base_url().to_owned(),
                                            asset.file_extension().to_owned(),
                                        ))
                                    })?
                                })
                                .collect::<Vec<_>>()
                        });
                        let mut m = self.command_queue.message_lock();
                        m.write(Message::FileAssetsListed);
                        m.write(handle);
                        m.write(request_id);
                        m.write(values.len());
                        for (
                            asset_id,
                            core_type,
                            name,
                            unique_name,
                            cdn_uuid,
                            cdn_base_url,
                            extension,
                        ) in values
                        {
                            m.write(asset_id);
                            m.write(core_type);
                            m.write_name(name);
                            m.write_name(unique_name);
                            m.write_name(cdn_uuid);
                            m.write_name(cdn_base_url);
                            m.write_name(extension);
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FileError,
                            format!(
                                "Invalid file handle {handle} when getting list of file assets"
                            ),
                        );
                    }
                }
                Command::GetViewModelInstanceViewModelName | Command::GetViewModelInstanceName => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(value) = self.get_view_model_instance(handle) {
                        let mut m = self.command_queue.message_lock();
                        m.write(if command == Command::GetViewModelInstanceViewModelName {
                            Message::ViewModelInstanceViewModelNameReceived
                        } else {
                            Message::ViewModelInstanceNameReceived
                        });
                        m.write(handle);
                        m.write(request_id);
                        m.write_name(
                            if command == Command::GetViewModelInstanceViewModelName {
                                value.view_model_name()
                            } else {
                                value.name()
                            }
                            .to_owned(),
                        );
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ViewModelError,
                            format!("Invalid view model instance handle {handle}"),
                        );
                    }
                }
                Command::ListViewModelEnums => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(file) = self.get_file(handle) {
                        let values = file.with_file(|file| {
                            file.enums()
                                .iter()
                                .filter_map(|value| {
                                    value.with(|value| {
                                        let name = value.data_enum_name()?.to_owned();
                                        let enumerants = value
                                            .as_data_enum()?
                                            .values()
                                            .iter()
                                            .filter_map(|enumerant| {
                                                enumerant.with_downcast::<
                                                    crate::mechanical_port::source::viewmodel::data_enum_value::DataEnumValue,
                                                    _,
                                                >(|enumerant| enumerant.base.key().to_owned())
                                            })
                                            .collect::<Vec<_>>();
                                        Some((name, enumerants))
                                    })
                                    .flatten()
                                })
                                .collect::<Vec<_>>()
                        });
                        let mut m = self.command_queue.message_lock();
                        m.write(Message::ViewModelEnumsListed);
                        m.write(handle);
                        m.write(request_id);
                        m.write(values.len());
                        for (name, enumerants) in values {
                            m.write_name(name);
                            m.write(enumerants.len());
                            for enumerant in enumerants {
                                m.write_name(enumerant);
                            }
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FileError,
                            format!("Invalid file handle {handle} when getting list of enums"),
                        );
                    }
                }
                Command::ListStateMachines => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(names) = self.with_artboard_instance(handle, |artboard| {
                        (0..artboard.state_machine_count())
                            .map(|index| artboard.state_machine_name_at(index))
                            .collect::<Vec<_>>()
                    }) {
                        let mut m = self.command_queue.message_lock();
                        m.write(Message::StateMachinesListed);
                        m.write(handle);
                        m.write(request_id);
                        m.write(names.len());
                        for name in names {
                            m.write_name(name);
                        }
                    } else {
                        self.error(handle, request_id, Message::ArtboardError, format!("Invalid artboard handle {handle} when getting list of state machines"));
                    }
                }
                Command::GetArtboardSize => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some((width, height)) = self.with_artboard_instance(handle, |artboard| {
                        (artboard.width(), artboard.height())
                    }) {
                        let mut m = self.command_queue.message_lock();
                        m.write(Message::ArtboardSizeReceived);
                        m.write(handle);
                        m.write(request_id);
                        m.write(width);
                        m.write(height);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ArtboardError,
                            format!("Invalid artboard handle {handle} when getting artboard size"),
                        );
                    }
                }
                Command::GetDefaultViewModel => {
                    let file_handle = self.command_queue.read();
                    let artboard_handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(source) = self
                        .get_bindable_artboard(artboard_handle)
                        .and_then(|artboard| artboard.source_artboard_handle())
                    {
                        if let Some(file) = self.get_file(file_handle) {
                            if let Some(model) = file
                                .with_file(|file| file.default_artboard_view_model(Some(source)))
                            {
                                let instance = model.create_default_instance();
                                let mut m = self.command_queue.message_lock();
                                m.write(Message::DefaultViewModelReceived);
                                m.write(artboard_handle);
                                m.write(request_id);
                                m.write_name(model.name());
                                m.write_name(instance.name());
                            } else {
                                self.error(artboard_handle, request_id, Message::ArtboardError, "Could not find default view model for artboard when getting default view model info".into());
                            }
                        } else {
                            self.error(artboard_handle, request_id, Message::ArtboardError, format!("Invalid file handle {file_handle} when getting default view model info"));
                        }
                    } else {
                        self.error(artboard_handle, request_id, Message::ArtboardError, format!("Invalid artboard handle {artboard_handle} when getting default view model info"));
                    }
                }
                Command::ListViewModels => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(file) = self.get_file(handle) {
                        let names = file.with_file(|file| {
                            (0..file.view_model_count())
                                .filter_map(|index| file.view_model_by_index(index))
                                .map(|model| model.name())
                                .collect::<Vec<_>>()
                        });
                        let mut m = self.command_queue.message_lock();
                        m.write(Message::ViewModelsListed);
                        m.write(handle);
                        m.write(request_id);
                        m.write(names.len());
                        for name in names {
                            m.write_name(name);
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FileError,
                            format!(
                                "Invalid file handle {handle} when getting list of view models"
                            ),
                        );
                    }
                }
                Command::ListGlobalViewModelNames => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    lock.unlock();
                    if let Some(file) = self.get_file(handle) {
                        let names = file.with_file(File::global_view_model_names);
                        let mut m = self.command_queue.message_lock();
                        m.write(Message::GlobalViewModelNamesListed);
                        m.write(handle);
                        m.write(request_id);
                        m.write(names.len());
                        for name in names {
                            m.write_name(name);
                        }
                    } else {
                        self.error(handle, request_id, Message::FileError, format!("Invalid file handle {handle} when getting list of global view models"));
                    }
                }
                Command::ListViewModelInstanceNames => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let model_name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(file) = self.get_file(handle) {
                        if let Some(model) =
                            file.with_file(|file| file.view_model_by_name(&model_name))
                        {
                            let names = model.instance_names();
                            let mut m = self.command_queue.message_lock();
                            m.write(Message::ViewModelInstanceNamesListed);
                            m.write(handle);
                            m.write(request_id);
                            m.write(names.len());
                            m.write_name(model_name);
                            for name in names {
                                m.write_name(name);
                            }
                        } else {
                            self.error(handle, request_id, Message::ViewModelError, format!("Invalid view model name {model_name} when getting list of view model instance names"));
                        }
                    } else {
                        self.error(handle, request_id, Message::ViewModelError, format!("Invalid file handle {handle} when getting list of view model instance names"));
                    }
                }
                Command::ListViewModelProperties => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let model_name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(file) = self.get_file(handle) {
                        if let Some(model) =
                            file.with_file(|file| file.view_model_by_name(&model_name))
                        {
                            let instance = model.create_default_instance();
                            let properties = model.properties();
                            let mut m = self.command_queue.message_lock();
                            m.write(Message::ViewModelPropertiesListed);
                            m.write(handle);
                            m.write(request_id);
                            m.write(properties.len());
                            m.write_name(model_name);
                            for property in properties {
                                m.write(property.data_type);
                                m.write_name(property.name.clone());
                                if property.data_type == DataType::Enum {
                                    m.write_name(
                                        instance
                                            .property_enum(&property.name)
                                            .unwrap()
                                            .enum_type()
                                            .into(),
                                    );
                                }
                                if property.data_type == DataType::ViewModel {
                                    m.write_name(
                                        instance.property_view_model(&property.name).map_or_else(
                                            || "Unkown".into(),
                                            |value| value.view_model_name(),
                                        ),
                                    );
                                }
                            }
                        } else {
                            self.error(handle, request_id, Message::FileError, format!("Invalid view model name {model_name} when getting list of view model properties"));
                        }
                    } else {
                        self.error(handle, request_id, Message::FileError, format!("Invalid file handle {handle} when getting list of view model properties"));
                    }
                }
                Command::SetViewModelInstanceValue => {
                    let handle = self.command_queue.read();
                    let data_type = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    let mut value = ViewModelInstanceData::new(PropertyData {
                        name,
                        data_type,
                        enum_name: String::new(),
                    });
                    let mut nested = ViewModelInstanceHandle::NULL;
                    let mut image = RenderImageHandle::NULL;
                    let mut font = FontHandle::NULL;
                    let mut blob = BlobAssetHandle::NULL;
                    let mut artboard = ArtboardHandle::NULL;
                    value.value = match data_type {
                        DataType::Trigger => ViewModelInstanceValue::None,
                        DataType::Boolean => {
                            ViewModelInstanceValue::Bool(self.command_queue.read())
                        }
                        DataType::Number => {
                            ViewModelInstanceValue::Number(self.command_queue.read())
                        }
                        DataType::Color => ViewModelInstanceValue::Color(self.command_queue.read()),
                        DataType::String | DataType::Enum => {
                            ViewModelInstanceValue::String(self.command_queue.pop_name())
                        }
                        DataType::ViewModel => {
                            nested = self.command_queue.read();
                            ViewModelInstanceValue::None
                        }
                        DataType::AssetImage => {
                            image = self.command_queue.read();
                            ViewModelInstanceValue::None
                        }
                        DataType::AssetFont => {
                            font = self.command_queue.read();
                            ViewModelInstanceValue::None
                        }
                        DataType::AssetBlob => {
                            blob = self.command_queue.read();
                            ViewModelInstanceValue::None
                        }
                        DataType::Artboard => {
                            artboard = self.command_queue.read();
                            ViewModelInstanceValue::None
                        }
                        _ => unreachable!(),
                    };
                    lock.unlock();
                    self.set_view_model_value(
                        handle, request_id, value, nested, image, font, blob, artboard,
                    );
                }
                Command::ListViewModelPropertyValue => {
                    let data_type = self.command_queue.read();
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    self.list_view_model_property_value(
                        handle,
                        request_id,
                        PropertyData {
                            name,
                            data_type,
                            enum_name: String::new(),
                        },
                    );
                }
                Command::GetViewModelListSize => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let path = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(view) = self.get_view_model_instance(handle) {
                        if let Some(list) = view.property_list(&path) {
                            let mut m = self.command_queue.message_lock();
                            m.write(Message::ViewModelListSizeReceived);
                            m.write(handle);
                            m.write(list.size());
                            m.write(request_id);
                            m.write_name(path);
                        } else {
                            self.error(
                                handle,
                                request_id,
                                Message::ViewModelError,
                                format!("failed to get list at path {path} when getting list size"),
                            );
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ViewModelError,
                            format!("failed to get view model {handle} when getting list size"),
                        );
                    }
                }
                Command::ClearViewModelList => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let path = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(view) = self.get_view_model_instance(handle) {
                        if let Some(list) = view.property_list(&path) {
                            list.remove_all_instances();
                            let mut m = self.command_queue.message_lock();
                            m.write(Message::ViewModelListCleared);
                            m.write(handle);
                            m.write(request_id);
                            m.write_name(path);
                        } else {
                            self.error(
                                handle,
                                request_id,
                                Message::ViewModelError,
                                format!("failed to get list at path {path} when clearing list"),
                            );
                        }
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ViewModelError,
                            format!("failed to get view model {handle} when clearing list"),
                        );
                    }
                }
                Command::PointerMove
                | Command::PointerDown
                | Command::PointerUp
                | Command::PointerExit => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let event = self.command_queue.pop_pointer_event();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let position = wrapper.instance.with_instance(|instance| {
                            self.cursor_pos_for_pointer_event(instance, &event)
                        });
                        let mut instance = wrapper.lock();
                        match command {
                            Command::PointerMove => {
                                instance.pointer_move(position, 0.0, event.pointer_id);
                            }
                            Command::PointerDown => {
                                if instance.pointer_down(position, event.pointer_id, event.button)
                                    != HitResult::None
                                {
                                    instance.advance_and_apply(0.0);
                                }
                            }
                            Command::PointerUp => {
                                if instance.pointer_up(position, event.pointer_id, event.button)
                                    != HitResult::None
                                {
                                    instance.advance_and_apply(0.0);
                                }
                            }
                            Command::PointerExit => {
                                instance.pointer_exit(position, event.pointer_id);
                            }
                            _ => unreachable!(),
                        }
                    } else {
                        let pointer_command = match command {
                            Command::PointerMove => "pointerMove",
                            Command::PointerDown => "pointerDown",
                            Command::PointerUp => "pointerUp",
                            Command::PointerExit => "pointerExit",
                            _ => unreachable!(),
                        };
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine \"{handle}\" not found for {pointer_command}."),
                        );
                    }
                }
                Command::KeyInput => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let key: Key = self.command_queue.read();
                    let modifiers: KeyModifiers = self.command_queue.read();
                    let is_pressed: bool = self.command_queue.read();
                    let is_repeat: bool = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let handled = wrapper
                            .lock()
                            .key_input(key, modifiers, is_pressed, is_repeat);
                        let mut messages = self.command_queue.message_lock();
                        messages
                            .write(Message::KeyInputHandled)
                            .write(handle)
                            .write(request_id)
                            .write(handled);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for keyInput."),
                        );
                    }
                }
                Command::TextInput => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let text = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let handled = wrapper.lock().text_input(&text);
                        let mut messages = self.command_queue.message_lock();
                        messages
                            .write(Message::TextInputHandled)
                            .write(handle)
                            .write(request_id)
                            .write(handled);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for textInput."),
                        );
                    }
                }
                Command::AddImageFileAsset => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(image) = self.get_image(handle) {
                        self.assets.image_assets.set_resource(name.clone(), handle);
                        self.assets.apply_render_image(&name, Some(image));
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::ImageError,
                            format!(
                                "Invalid image handle when adding global image asset \"{name}\""
                            ),
                        );
                    }
                }
                Command::RemoveImageFileAsset => {
                    let _request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    self.assets.image_assets.unregister_resource_by_name(&name);
                    self.assets.apply_render_image(&name, None);
                }
                Command::AddAudioFileAsset => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(audio) = self.get_audio_source(handle) {
                        self.assets.audio_assets.set_resource(name.clone(), handle);
                        self.assets.apply_audio_source(&name, Some(audio));
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::AudioError,
                            format!(
                                "Invalid audio handle when adding global audio asset \"{name}\""
                            ),
                        );
                    }
                }
                Command::RemoveAudioFileAsset => {
                    let _request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    self.assets.audio_assets.unregister_resource_by_name(&name);
                    self.assets.apply_audio_source(&name, None);
                }
                Command::AddFontFileAsset => {
                    let handle = self.command_queue.read();
                    let request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    if let Some(font) = self.get_font(handle) {
                        self.assets.font_assets.set_resource(name.clone(), handle);
                        self.assets.apply_font(&name, Some(font));
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::FontError,
                            format!("Invalid font handle when adding global font asset \"{name}\""),
                        );
                    }
                }
                Command::RemoveFontFileAsset => {
                    let _request_id: u64 = self.command_queue.read();
                    let name = self.command_queue.pop_name();
                    lock.unlock();
                    self.assets.font_assets.unregister_resource_by_name(&name);
                    self.assets.apply_font(&name, None);
                }
                Command::Disconnect => {
                    lock.unlock();
                    self.was_disconnect_received = true;
                    return false;
                }
                Command::FocusNext | Command::FocusPrevious => {
                    let move_next = command == Command::FocusNext;
                    let handle = self.command_queue.read();
                    let request_id = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let mut instance = wrapper.lock();
                        if move_next {
                            instance.focus_next();
                        } else {
                            instance.focus_previous();
                        }
                    } else {
                        let operation = if move_next {
                            "focusNext"
                        } else {
                            "focusPrevious"
                        };
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for {operation}."),
                        );
                    }
                }
                Command::RequestHasFocusNodes => {
                    let handle = self.command_queue.read();
                    let request_id = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let has_focus_nodes = wrapper.lock().has_focus_nodes();
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::HasFocusNodesReceived);
                        messages.write(handle);
                        messages.write(request_id);
                        messages.write(has_focus_nodes);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for requestHasFocusNodes."),
                        );
                    }
                }
                Command::ClearFocus => {
                    let handle = self.command_queue.read();
                    let request_id = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        wrapper.lock().clear_focus();
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for clearFocus."),
                        );
                    }
                }
                Command::RequestFocusState => {
                    let handle = self.command_queue.read();
                    let request_id = self.command_queue.read();
                    lock.unlock();
                    if let Some(wrapper) = self.get_state_machine_wrapper(handle) {
                        let focus_state = wrapper.lock().focus_state();
                        let mut messages = self.command_queue.message_lock();
                        messages.write(Message::FocusStateReceived);
                        messages.write(handle);
                        messages.write(request_id);
                        messages.write(focus_state.has_focus);
                        messages.write(focus_state.expects_keyboard_input);
                    } else {
                        self.error(
                            handle,
                            request_id,
                            Message::StateMachineError,
                            format!("State machine {handle} not found for requestFocusState."),
                        );
                    }
                }
            }
            assert!(!lock.owns_lock());
            lock.lock();
            if self.command_queue.command_stream_is_empty() || !should_process_commands {
                break;
            }
        }
        lock.unlock();
        let mut unique_draws = std::mem::take(&mut self.unique_draws);
        for (key, callback) in &mut unique_draws {
            callback(*key, self);
        }
        self.unique_draws.clear();
        self.check_property_subscriptions();
        !self.was_disconnect_received
    }

    fn set_view_model_value(
        &mut self,
        handle: ViewModelInstanceHandle,
        request_id: u64,
        value: ViewModelInstanceData,
        nested_handle: ViewModelInstanceHandle,
        image_handle: RenderImageHandle,
        font_handle: FontHandle,
        blob_handle: BlobAssetHandle,
        artboard_handle: ArtboardHandle,
    ) {
        let Some(view) = self.get_view_model_instance(handle) else {
            self.error(
                handle,
                request_id,
                Message::ViewModelError,
                format!(
                    "Could not find view model instance when setting property type {} with path {}",
                    data_type_name(value.meta_data.data_type),
                    value.meta_data.name
                ),
            );
            return;
        };
        let name = &value.meta_data.name;
        let missing = || {
            format!(
                "Could not find view model property instance when setting property type {} with path {name}",
                data_type_name(value.meta_data.data_type)
            )
        };
        match value.meta_data.data_type {
            DataType::Trigger => {
                if let Some(property) = view.property_trigger(name) {
                    property.trigger();
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                }
            }
            DataType::Boolean => {
                if let Some(property) = view.property_boolean(name) {
                    let ViewModelInstanceValue::Bool(value) = &value.value else {
                        unreachable!()
                    };
                    property.set_value(*value);
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                }
            }
            DataType::Number => {
                if let Some(property) = view.property_number(name) {
                    let ViewModelInstanceValue::Number(value) = &value.value else {
                        unreachable!()
                    };
                    property.set_value(*value);
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                }
            }
            DataType::Color => {
                if let Some(property) = view.property_color(name) {
                    let ViewModelInstanceValue::Color(value) = &value.value else {
                        unreachable!()
                    };
                    property.set_value(*value as i32);
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                }
            }
            DataType::String => {
                if let Some(property) = view.property_string(name) {
                    let ViewModelInstanceValue::String(value) = &value.value else {
                        unreachable!()
                    };
                    property.set_value(value);
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                }
            }
            DataType::Enum => {
                if let Some(property) = view.property_enum(name) {
                    let ViewModelInstanceValue::String(value) = &value.value else {
                        unreachable!()
                    };
                    let values = property.values();
                    if values.contains(value) {
                        property.set_value(value);
                    } else {
                        self.error(handle, request_id, Message::ViewModelError, format!("Invalid enum value for property {name} when trying to set enum to {value} possible values {values:?}"));
                    }
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                }
            }
            DataType::ViewModel => {
                if let Some(nested) = self.get_view_model_instance(nested_handle) {
                    if !view.replace_view_model(name, nested) {
                        self.error(
                            handle,
                            request_id,
                            Message::ViewModelError,
                            format!("Could not replace view model at path {name}"),
                        );
                    }
                } else {
                    self.error(handle, request_id, Message::ViewModelError, format!("Could not find nested view model with handle {nested_handle} to set for view model instance when setting property with path {name}"));
                }
            }
            DataType::AssetImage => {
                if let Some(property) = view.property_image(name) {
                    if image_handle == RenderImageHandle::NULL {
                        property.set_value(None);
                    } else if let Some(image) = self.get_image(image_handle) {
                        property.set_value(Some(image));
                    } else {
                        self.error(handle, request_id, Message::ViewModelError, format!("Could not find image {image_handle} to set for view model instance when setting property with path {name}"));
                    }
                } else {
                    self.error(
                        handle,
                        request_id,
                        Message::ViewModelError,
                        format!("Could not find image property at path {name} for view model instance {handle}"),
                    );
                }
            }
            DataType::AssetFont => {
                if let Some(property) = view.property_font(name) {
                    if font_handle == FontHandle::NULL {
                        property.set_value(None);
                    } else if let Some(font) = self.get_font(font_handle) {
                        property.set_value(Some(font));
                    } else {
                        self.error(handle, request_id, Message::ViewModelError, format!("Could not find font {font_handle} to set for view model instance when setting property with path {name}"));
                    }
                } else {
                    self.error(
                        handle,
                        request_id,
                        Message::ViewModelError,
                        format!("Could not find font property at path {name} for view model instance {handle}"),
                    );
                }
            }
            DataType::AssetBlob => {
                if let Some(property) = view.property_blob(name) {
                    if blob_handle == BlobAssetHandle::NULL {
                        property.set_value(None);
                    } else if let Some(blob) = self.get_blob(blob_handle) {
                        property.set_value(Some(blob));
                    } else {
                        self.error(handle, request_id, Message::ViewModelError, format!("Could not find blob {blob_handle} to set for view model instance when setting property with path {name}"));
                    }
                } else {
                    self.error(
                        handle,
                        request_id,
                        Message::ViewModelError,
                        format!("Could not find blob property at path {name} for view model instance {handle}"),
                    );
                }
            }
            DataType::Artboard => {
                if let Some(property) = view.property_artboard(name) {
                    if artboard_handle == ArtboardHandle::NULL {
                        property.set_value(None);
                    } else if let Some(artboard) = self.get_bindable_artboard(artboard_handle) {
                        property.set_value(Some(artboard));
                    } else {
                        self.error(handle, request_id, Message::ViewModelError, format!("Could not find artboard {artboard_handle} to set for view model instance when setting property with path {name}"));
                    }
                } else {
                    self.error(
                        handle,
                        request_id,
                        Message::ViewModelError,
                        format!("Could not find artboard property at path {name} for view model instance {handle}"),
                    );
                }
            }
            _ => unreachable!(),
        }
    }

    fn list_view_model_property_value(
        &self,
        handle: ViewModelInstanceHandle,
        request_id: u64,
        data: PropertyData,
    ) {
        let Some(view) = self.get_view_model_instance(handle) else {
            self.error(
                handle,
                request_id,
                Message::ViewModelError,
                format!(
                    "Could not find view model instance when getting property type {} with path {}",
                    data_type_name(data.data_type),
                    data.name
                ),
            );
            return;
        };
        let mut value = ViewModelInstanceData::new(data);
        let name = &value.meta_data.name;
        let missing = || {
            format!(
                "Could not find view model property instance when getting property type {} with path {name}",
                data_type_name(value.meta_data.data_type)
            )
        };
        value.value = match value.meta_data.data_type {
            DataType::Boolean => {
                if let Some(property) = view.property_boolean(name) {
                    ViewModelInstanceValue::Bool(property.value())
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                    return;
                }
            }
            DataType::Number => {
                if let Some(property) = view.property_number(name) {
                    ViewModelInstanceValue::Number(property.value())
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                    return;
                }
            }
            DataType::Color => {
                if let Some(property) = view.property_color(name) {
                    ViewModelInstanceValue::Color(property.value() as u32)
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                    return;
                }
            }
            DataType::String => {
                if let Some(property) = view.property_string(name) {
                    ViewModelInstanceValue::String(property.value().into())
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                    return;
                }
            }
            DataType::Enum => {
                if let Some(property) = view.property_enum(name) {
                    ViewModelInstanceValue::String(property.value().into())
                } else {
                    self.error(handle, request_id, Message::ViewModelError, missing());
                    return;
                }
            }
            _ => unreachable!(),
        };
        let mut messages = self.command_queue.message_lock();
        messages.write(Message::ViewModelPropertyValueReceived);
        messages.write(handle);
        messages.write(value.meta_data.data_type);
        messages.write_name(value.meta_data.name);
        messages.write(request_id);
        match value.value {
            ViewModelInstanceValue::None => {}
            ViewModelInstanceValue::Bool(value) => {
                messages.write(value);
            }
            ViewModelInstanceValue::Number(value) => {
                messages.write(value);
            }
            ViewModelInstanceValue::Color(value) => {
                messages.write(value);
            }
            ViewModelInstanceValue::String(value) => {
                messages.write_name(value);
            }
        }
    }

    #[cfg(test)]
    pub fn testing_cursor_pos_for_pointer_event(
        &self,
        instance: &StateMachineInstance,
        event: PointerEvent,
    ) -> Vec2D {
        self.cursor_pos_for_pointer_event(instance, &event)
    }
    #[cfg(test)]
    pub fn testing_get_subscriptions(&self) -> &[Subscription] {
        &self.property_subscriptions
    }
    #[cfg(any(test, feature = "tools"))]
    pub fn testing_global_image_named(&self, name: &str) -> RenderImageHandle {
        self.assets.image_assets.get_resource_handle(name)
    }
    #[cfg(any(test, feature = "tools"))]
    pub fn testing_global_audio_named(&self, name: &str) -> AudioSourceHandle {
        self.assets.audio_assets.get_resource_handle(name)
    }
    #[cfg(any(test, feature = "tools"))]
    pub fn testing_global_font_named(&self, name: &str) -> FontHandle {
        self.assets.font_assets.get_resource_handle(name)
    }
    #[cfg(any(test, feature = "tools"))]
    pub fn testing_global_image_contains(&self, name: &str) -> bool {
        self.testing_global_image_named(name) != RenderImageHandle::NULL
    }
    #[cfg(any(test, feature = "tools"))]
    pub fn testing_global_audio_contains(&self, name: &str) -> bool {
        self.testing_global_audio_named(name) != AudioSourceHandle::NULL
    }
    #[cfg(any(test, feature = "tools"))]
    pub fn testing_global_font_contains(&self, name: &str) -> bool {
        self.testing_global_font_named(name) != FontHandle::NULL
    }
    #[cfg(all(test, debug_assertions))]
    pub fn testing_override_thread_id(&mut self, thread_id: ThreadId) {
        self.thread_id = thread_id;
    }
}

impl Drop for CommandServer {
    fn drop(&mut self) {}
}
