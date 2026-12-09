use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

use crate::mechanical_port::source::{
    artboard::{Artboard, RuntimeArtboardInstanceHandle},
    assets::script_asset::ScriptAsset,
    bindable_artboard::RuntimeBindableArtboardHandle,
    core::{
        Core, CoreArena, CoreHandle,
        binary_reader::BinaryReader,
        field_types::{
            core_bool_type::CoreBoolType, core_color_type::CoreColorType,
            core_double_type::CoreDoubleType, core_string_type::CoreStringType,
            core_uint_type::CoreUintType,
        },
    },
    data_resolver::DataResolver,
    factory::RuntimeFactoryHandle,
    file_asset_loader::FileAssetLoaderRef,
    generated::{
        artboard_base::ArtboardBase, assets::file_asset_base::FileAssetBase,
        backboard_base::BackboardBase, core_registry::CoreRegistry,
    },
    importers::{
        artboard_importer::ArtboardImporter,
        backboard_importer::BackboardImporter,
        bindable_property_importer::BindablePropertyImporter,
        data_bind_path_importer::DataBindPathImporter,
        data_converter_formula_importer::DataConverterFormulaImporter,
        data_converter_group_importer::DataConverterGroupImporter,
        enum_importer::EnumImporter,
        file_asset_importer::FileAssetImporter,
        import_stack::{ImportStack, ImportStackObject},
        keyed_object_importer::KeyedObjectImporter,
        keyed_property_importer::KeyedPropertyImporter,
        layer_state_importer::LayerStateImporter,
        linear_animation_importer::LinearAnimationImporter,
        listener_input_type_gamepad_importer::ListenerInputTypeGamepadImporter,
        listener_input_type_keyboard_importer::ListenerInputTypeKeyboardImporter,
        listener_input_type_semantic_importer::ListenerInputTypeSemanticImporter,
        scripted_object_importer::ScriptedObjectImporter,
        state_machine_importer::StateMachineImporter,
        state_machine_layer_component_importer::StateMachineLayerComponentImporter,
        state_machine_layer_importer::StateMachineLayerImporter,
        state_machine_listener_importer::StateMachineListenerImporter,
        state_transition_importer::StateTransitionImporter,
        transition_viewmodel_condition_importer::TransitionViewModelConditionImporter,
        viewmodel_importer::ViewModelImporter,
        viewmodel_instance_importer::ViewModelInstanceImporter,
        viewmodel_instance_list_importer::ViewModelInstanceListImporter,
    },
    lua::scripting_vm::RuntimeScriptingVmHandle,
    runtime_header::RuntimeHeader,
    status_code::StatusCode,
    view_model_type::ViewModelType,
    viewmodel::{
        runtime::viewmodel_runtime::RuntimeViewModelHandle, viewmodel::ViewModel,
        viewmodel_instance::ViewModelInstance,
    },
};
use crate::scripting::ScriptAssetRegistration;

#[cfg(test)]
#[path = "file/data_global_registration_test.rs"]
mod data_global_registration_test;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImportResult {
    #[default]
    Success,
    UnsupportedVersion,
    Malformed,
}

/// Result of an O(1) lookup by `(kind, name)` against a file's registered or
/// imported assets.
pub enum AssetLookup {
    Found(u32, CoreHandle),
    Missing,
    Ambiguous,
}

fn for_each_asset_type_key(core_type: u16, mut visit: impl FnMut(u16)) {
    use crate::mechanical_port::source::generated::{
        assets::drawable_asset_base::DrawableAssetBase, core_type_tree::PARENT_TYPE_KEYS,
    };
    visit(core_type);
    let mut current = if core_type == crate::video::VideoAsset::TYPE_KEY {
        DrawableAssetBase::TYPE_KEY
    } else {
        PARENT_TYPE_KEYS
            .get(usize::from(core_type))
            .copied()
            .unwrap_or(0)
    };
    while current != 0 {
        visit(current);
        current = PARENT_TYPE_KEYS
            .get(usize::from(current))
            .copied()
            .unwrap_or(0);
    }
}

/// O(1) index from `(asset_kind, name)` to `{slot -> CoreHandle}` covering
/// every `is_type_of` ancestor kind (`DrawableAssetBase`, `FileAssetBase`,
/// `AssetBase`, etc.), plus cross-kind name counts for `has_any_asset_named`.
/// Kept synchronized on `AssetBase::set_name_value` without re-borrowing `File`.
#[derive(Default)]
pub(crate) struct FileAssetNameIndex {
    by_kind: HashMap<u16, HashMap<String, HashMap<u32, CoreHandle>>>,
    any_name_counts: HashMap<String, usize>,
}

impl FileAssetNameIndex {
    fn insert(&mut self, slot: u32, core_type: u16, name: &str, handle: &CoreHandle) {
        for_each_asset_type_key(core_type, |kind| {
            self.by_kind
                .entry(kind)
                .or_default()
                .entry(name.to_owned())
                .or_default()
                .insert(slot, handle.clone());
        });
        *self.any_name_counts.entry(name.to_owned()).or_insert(0) += 1;
    }

    pub(crate) fn rename(&mut self, slot: u32, core_type: u16, old_name: &str, new_name: &str) {
        let mut handle: Option<CoreHandle> = None;
        for_each_asset_type_key(core_type, |kind| {
            let Some(names) = self.by_kind.get_mut(&kind) else {
                return;
            };
            let Some(slots) = names.get_mut(old_name) else {
                return;
            };
            if let Some(removed) = slots.remove(&slot) {
                handle.get_or_insert(removed);
            }
            if slots.is_empty() {
                names.remove(old_name);
            }
        });
        let Some(handle) = handle else {
            return;
        };
        if let Some(count) = self.any_name_counts.get_mut(old_name) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.any_name_counts.remove(old_name);
            }
        }
        self.insert(slot, core_type, new_name, &handle);
    }

    fn remove(&mut self, slot: u32, core_type: u16, name: &str) {
        let mut removed_any = false;
        for_each_asset_type_key(core_type, |kind| {
            let Some(names) = self.by_kind.get_mut(&kind) else {
                return;
            };
            let Some(slots) = names.get_mut(name) else {
                return;
            };
            if slots.remove(&slot).is_some() {
                removed_any = true;
            }
            if slots.is_empty() {
                names.remove(name);
            }
        });
        if removed_any {
            if let Some(count) = self.any_name_counts.get_mut(name) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.any_name_counts.remove(name);
                }
            }
        }
    }

    fn lookup(&self, asset_kind: u16, name: &str) -> AssetLookup {
        match self
            .by_kind
            .get(&asset_kind)
            .and_then(|by_name| by_name.get(name))
        {
            None => AssetLookup::Missing,
            Some(slots) if slots.is_empty() => AssetLookup::Missing,
            Some(slots) if slots.len() == 1 => {
                let (&index, handle) = slots.iter().next().unwrap();
                AssetLookup::Found(index, handle.clone())
            }
            Some(_) => AssetLookup::Ambiguous,
        }
    }

    fn has_any(&self, name: &str) -> bool {
        self.any_name_counts.get(name).copied().unwrap_or(0) > 0
    }
}

/// Errors returned when registering host-provided assets directly on a `File`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetRegisterError {
    EmptyName,
    InvalidDimensions,
    EmptyBytes,
    DecodeFailed,
    UnverifiedAsset,
    AmbiguousAsset,
    LimitExceeded,
}

impl std::fmt::Display for AssetRegisterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => f.write_str("asset name must not be empty"),
            Self::InvalidDimensions => f.write_str("asset dimensions must be finite and valid"),
            Self::EmptyBytes => f.write_str("asset bytes must not be empty"),
            Self::DecodeFailed => f.write_str("asset bytes could not be decoded"),
            Self::UnverifiedAsset => f.write_str("asset signature did not verify"),
            Self::AmbiguousAsset => f.write_str("multiple assets of the same kind share that name"),
            Self::LimitExceeded => f.write_str("file asset table capacity exceeded"),
        }
    }
}

impl std::error::Error for AssetRegisterError {}

/// Outcome of [`File::sync_script_asset_with_rollback`].
pub struct SyncedScriptAsset {
    /// Name of the utility module (`is_module == true`) that completed during
    /// this call, if any. Pass to [`File::retry_pending_script_dependents`]
    /// once the registration is committed.
    pub completed_module: Option<String>,
    /// Previous cached module state (`_MODULES` and processor bytecode) when a
    /// utility module was replaced, allowing the caller to restore it if a
    /// post-call resource guard trips.
    pub previous_module: Option<(String, Box<dyn std::any::Any>)>,
}

/// Rollback token returned by [`File::register_script_with_rollback`] and
/// [`File::register_script_with_host_authorization_with_rollback`]. Pass to
/// [`File::rollback_script_registration`] if subsequent scripting VM
/// synchronization fails.
pub struct ScriptRegistrationRollback {
    kind: ScriptRegistrationRollbackKind,
}

enum ScriptRegistrationRollbackKind {
    Inserted {
        index: u32,
        core_type: u16,
        name: String,
    },
    Updated {
        handle: CoreHandle,
        previous: crate::mechanical_port::source::assets::script_asset::ScriptAssetSnapshot,
    },
}

/// Explicit host resource admission. Ordinary upstream imports do not install
/// this policy. Checks observe source-accepted objects and precede asset loaders
/// and decoders; rejection aborts import without registering scripts.
pub trait ImportAdmission {
    fn admit_object(&self, object: &CoreHandle) -> bool;
    fn admit_asset_bytes(&self, asset: &CoreHandle, bytes: &[u8]) -> bool;
    fn admit_loaded_asset(&self, asset: &CoreHandle) -> bool;
    fn is_rejected(&self) -> bool;
}

pub type ImportAdmissionRef = Rc<dyn ImportAdmission>;

/// Shared identity for the one non-Core File occurrence that owns an imported
/// runtime graph. Consumers may only borrow it for the duration of a closure.
#[derive(Clone)]
pub struct RuntimeFileHandle(Rc<RefCell<File>>, Rc<RefCell<Vec<CoreHandle>>>);

#[derive(Clone, Default)]
pub struct RuntimeFileWeakHandle(Weak<RefCell<File>>, Weak<RefCell<Vec<CoreHandle>>>);

impl RuntimeFileHandle {
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn new(file: File) -> Self {
        // The File's one canonical model table is also reachable during its
        // synchronous import callbacks, without reborrowing File::read.
        let models = file.view_models.clone();
        let handle = Self(Rc::new(RefCell::new(file)), models);
        handle.0.borrow_mut().self_handle = handle.downgrade();
        handle
            .0
            .borrow()
            .text_style_shares
            .borrow_mut()
            .set_file(handle.downgrade());
        handle
    }

    pub fn downgrade(&self) -> RuntimeFileWeakHandle {
        RuntimeFileWeakHandle(Rc::downgrade(&self.0), Rc::downgrade(&self.1))
    }

    pub fn with_file<R>(&self, f: impl FnOnce(&File) -> R) -> R {
        f(&self.0.borrow())
    }

    pub fn with_file_mut<R>(&self, f: impl FnOnce(&mut File) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }

    pub fn complete_view_model_properties(&self, instance: &CoreHandle) {
        File::complete_view_model_properties_in(&self.1, instance);
    }

    pub fn view_model(&self, index: usize) -> Option<CoreHandle> {
        self.1.borrow().get(index).cloned()
    }
}

impl RuntimeFileWeakHandle {
    pub fn upgrade(&self) -> Option<RuntimeFileHandle> {
        Some(RuntimeFileHandle(self.0.upgrade()?, self.1.upgrade()?))
    }

    pub fn complete_view_model_properties(&self, instance: &CoreHandle) {
        if let Some(file) = self.upgrade() {
            file.complete_view_model_properties(instance);
        }
    }

    pub fn view_model(&self, index: usize) -> Option<CoreHandle> {
        self.upgrade()?.view_model(index)
    }

    pub fn with_file<R>(&self, f: impl FnOnce(&File) -> R) -> Option<R> {
        self.upgrade().map(|file| file.with_file(f))
    }

    pub fn with_file_mut<R>(&self, f: impl FnOnce(&mut File) -> R) -> Option<R> {
        self.upgrade().map(|file| file.with_file_mut(f))
    }
}

pub static DETERMINISTIC_SEED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);

pub static DETERMINISTIC_MODE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(debug_assertions)]
pub static DEBUG_TOTAL_FILE_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "tools")]
pub trait ViewModelInstanceRegistrar {
    fn register_instance(&mut self, instance: CoreHandle);
    fn contains(&self, instance: &CoreHandle) -> bool;
    fn clear(&mut self);
}

#[cfg(feature = "tools")]
#[derive(Clone)]
pub struct ViewModelInstanceRegistrarHandle(Rc<RefCell<Box<dyn ViewModelInstanceRegistrar>>>);

#[cfg(feature = "tools")]
impl ViewModelInstanceRegistrarHandle {
    pub fn new(registrar: Box<dyn ViewModelInstanceRegistrar>) -> Self {
        Self(Rc::new(RefCell::new(registrar)))
    }

    fn with_mut<R>(
        &self,
        use_registrar: impl FnOnce(&mut dyn ViewModelInstanceRegistrar) -> R,
    ) -> R {
        use_registrar(self.0.borrow_mut().as_mut())
    }
}

// Untyped keys make the remaining stream unreadable. Distinguish that failure
// from an unknown object, whose fully typed properties remain skippable.
fn read_runtime_object(
    reader: &mut BinaryReader<'_>,
    header: &RuntimeHeader,
    malformed: &mut bool,
) -> Option<Box<dyn crate::mechanical_port::source::core::CoreObject>> {
    let core_object_key = reader.read_var_uint_as::<i32>();
    // Nuxie-owned types share the Rive record grammar and ordinary arena lifecycle.
    let mut object = crate::make_core(core_object_key);
    loop {
        let property_key = reader.read_var_uint_as::<u16>();
        if property_key == 0 {
            break;
        }
        if reader.has_error() {
            return None;
        }
        let handled = object
            .as_deref_mut()
            .is_some_and(|object| object.deserialize(property_key, reader));
        if !handled {
            let mut field_id = CoreRegistry::property_field_id(property_key as i32);
            if field_id == -1 {
                field_id = header.property_field_id(property_key as i32);
            }
            if field_id == -1 {
                eprintln!(
                    "Unknown property key {}, missing from property ToC.",
                    property_key
                );
                *malformed = true;
                return None;
            }
            match field_id {
                CoreUintType::ID => {
                    // Uint64 shares the uint field id, so skip its full range.
                    reader.read_var_uint64();
                }
                CoreBoolType::ID => {
                    // Packed-mask aliases can be typed bool but rejected by
                    // the object. Consume their byte before reading another key.
                    CoreBoolType::deserialize(reader);
                }
                CoreStringType::ID => {
                    CoreStringType::deserialize(reader);
                }
                CoreDoubleType::ID => {
                    CoreDoubleType::deserialize(reader);
                }
                CoreColorType::ID => {
                    CoreColorType::deserialize(reader);
                }
                _ => {}
            }
        }
    }
    object
}

/// What a swap does with the source it takes out of a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outgoing {
    /// Upstream's replaceArtboard: delete retired sources with no live
    /// instances, then retire the outgoing source while instances of it live
    /// and dispose it otherwise.
    RetireWhileLive,
    /// Always retire the outgoing source and delete no retired source.
    #[cfg(feature = "artboard-replace")]
    Retain,
    /// Retire the outgoing source while instances of it live, and delete no
    /// other retired source: an undo may still reinstate those.
    #[cfg(feature = "artboard-replace")]
    RetireWhileLiveKeepingOthers,
}

#[cfg(feature = "artboard-replace")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtboardByteRange {
    pub start: usize,
    pub end: usize,
}

pub struct File {
    self_handle: RuntimeFileWeakHandle,
    core_arena: CoreArena,
    backboard: Option<CoreHandle>,
    selection_styles: Vec<CoreHandle>,
    file_assets: Vec<CoreHandle>,
    /// Our layer (Stage 8, UNIV-8295): O(1) index from `(asset_kind, name)` to
    /// `{slot -> handle}` across imported and host-registered file assets,
    /// kept synchronized on asset rename.
    asset_name_index: Rc<RefCell<FileAssetNameIndex>>,
    data_converters: Vec<CoreHandle>,
    keyframe_interpolators: Vec<CoreHandle>,
    scripted_interpolators: Vec<CoreHandle>,
    scroll_physics: Vec<CoreHandle>,
    artboards: Vec<CoreHandle>,
    retired_artboards: Vec<CoreHandle>,
    #[cfg(feature = "artboard-replace")]
    artboard_byte_ranges: Vec<ArtboardByteRange>,
    #[cfg(feature = "artboard-replace")]
    header: RuntimeHeader,
    view_models: Rc<RefCell<Vec<CoreHandle>>>,
    view_model_instances: Rc<RefCell<Vec<CoreHandle>>>,
    enums: Vec<CoreHandle>,
    factory: RuntimeFactoryHandle,
    text_style_shares:
        Rc<RefCell<crate::source::text::text_style_share_cache::TextStyleShareCache>>,
    asset_loader: Option<FileAssetLoaderRef>,
    scripting_vm: Option<RuntimeScriptingVmHandle>,
    #[cfg(feature = "tools")]
    view_model_instance_registrar: Option<ViewModelInstanceRegistrarHandle>,
    manifest: Option<CoreHandle>,
    has_audio: bool,
    require_signed_scripts: bool,
    /// Our layer (Stage 8): true only for files created by
    /// `File::new_empty_surface` (zero `.riv` scene bytes), whose root artboard
    /// hosts command-built content directly without a `.riv` page list.
    is_empty_surface: bool,
}

impl Drop for File {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        DEBUG_TOTAL_FILE_COUNT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        self.cleanup_scripting_vm();
        self.text_style_shares.borrow_mut().disconnect();
        self.artboards.clear();
        self.retired_artboards.clear();
        // Upstream clears each model's raw File pointer here. Our existing
        // weak File edge is already non-upgradeable during final destruction;
        // do not reborrow a model that may itself be releasing the last File.
        self.view_models.borrow_mut().clear();
        #[cfg(feature = "tools")]
        {
            self.view_model_instance_registrar = None;
        }
        self.enums.clear();
        self.data_converters.clear();
        self.keyframe_interpolators.clear();
        self.scroll_physics.clear();
        self.backboard = None;
    }
}

impl File {
    pub fn text_style_shares(
        &self,
    ) -> Rc<RefCell<crate::source::text::text_style_share_cache::TextStyleShareCache>> {
        self.text_style_shares.clone()
    }

    pub fn testing_data_converters(&self) -> &[CoreHandle] {
        &self.data_converters
    }
    pub const MAJOR_VERSION: i32 = 7;
    // 7.4: fitFontSize text reports its fitted size to layout. Older files
    // reserve the authored-size box; Text::import gates the resize behavior.
    /// 7.5 makes images pointer listener targets, including inside targeted groups.
    /// Older files retain their original hit areas (see Image::import).
    pub const MINOR_VERSION: i32 = 5;

    pub fn set_deterministic_mode(value: bool) {
        DETERMINISTIC_MODE.store(value, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn set_deterministic_seed(value: i32) {
        DETERMINISTIC_SEED.store(value, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn deterministic_seed() -> i32 {
        DETERMINISTIC_SEED.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn deterministic_mode() -> bool {
        DETERMINISTIC_MODE.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn new(factory: RuntimeFactoryHandle, asset_loader: Option<FileAssetLoaderRef>) -> Self {
        #[cfg(debug_assertions)]
        DEBUG_TOTAL_FILE_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            self_handle: RuntimeFileWeakHandle::default(),
            core_arena: CoreArena::default(),
            backboard: None,
            selection_styles: Vec::new(),
            file_assets: Vec::new(),
            asset_name_index: Rc::new(RefCell::new(FileAssetNameIndex::default())),
            data_converters: Vec::new(),
            keyframe_interpolators: Vec::new(),
            scripted_interpolators: Vec::new(),
            scroll_physics: Vec::new(),
            artboards: Vec::new(),
            retired_artboards: Vec::new(),
            #[cfg(feature = "artboard-replace")]
            artboard_byte_ranges: Vec::new(),
            #[cfg(feature = "artboard-replace")]
            header: RuntimeHeader::default(),
            view_models: Rc::default(),
            view_model_instances: Rc::default(),
            enums: Vec::new(),
            factory,
            text_style_shares:
                crate::source::text::text_style_share_cache::TextStyleShareCache::new(
                    RuntimeFileWeakHandle::default(),
                ),
            asset_loader,
            scripting_vm: None,
            #[cfg(feature = "tools")]
            view_model_instance_registrar: None,
            manifest: None,
            has_audio: false,
            require_signed_scripts: false,
            is_empty_surface: false,
        }
    }

    pub(crate) fn is_empty_surface(&self) -> bool {
        self.is_empty_surface
    }

    fn ensure_backboard(&mut self) -> CoreHandle {
        if let Some(backboard) = self.backboard.clone() {
            return backboard;
        }
        let mut import_stack = ImportStack::default();
        import_stack.set_version(Self::MAJOR_VERSION, Self::MINOR_VERSION);
        let backboard = self
            .core_arena
            .insert_boxed(crate::make_core(BackboardBase::TYPE_KEY as i32).expect("Backboard"));
        let _ = backboard.set_source_global_id(0);
        let backboard_import = backboard
            .with_mut(|object| object.import(&mut import_stack))
            .unwrap_or(StatusCode::MissingObject);
        debug_assert_eq!(backboard_import, StatusCode::Ok);
        self.backboard = Some(backboard.clone());
        backboard
    }

    fn append_empty_css_artboard(&mut self, name: &str, width: f32, height: f32) -> u32 {
        use crate::mechanical_port::source::generated::{
            animation::{animation_base::AnimationBase, state_machine_base::StateMachineBase},
            component_base::ComponentBase,
            layout::layout_component_style_base::LayoutComponentStyleBase,
            layout_component_base::LayoutComponentBase,
        };
        let backboard = self.ensure_backboard();
        let mut import_stack = ImportStack::default();
        import_stack.set_version(Self::MAJOR_VERSION, Self::MINOR_VERSION);
        let mut backboard_importer = Box::new(BackboardImporter::new(backboard));
        backboard_importer.set_file(
            self.self_handle.clone(),
            self.view_models.clone(),
            self.view_model_instances.clone(),
        );
        let pushed = import_stack.make_latest(BackboardBase::TYPE_KEY, Some(backboard_importer));
        debug_assert_eq!(pushed, StatusCode::Ok);

        let base_global_id = (self.core_arena.len() as u32).max(1);
        let artboard = self
            .core_arena
            .insert_boxed(crate::make_core(ArtboardBase::TYPE_KEY as i32).expect("Artboard"));
        let _ = artboard.set_source_global_id(base_global_id);
        CoreRegistry::set_string_handle(
            &artboard,
            i32::from(ComponentBase::NAME_PROPERTY_KEY),
            name.to_owned(),
        );
        CoreRegistry::set_double_handle(
            &artboard,
            i32::from(LayoutComponentBase::WIDTH_PROPERTY_KEY),
            width,
        );
        CoreRegistry::set_double_handle(
            &artboard,
            i32::from(LayoutComponentBase::HEIGHT_PROPERTY_KEY),
            height,
        );
        CoreRegistry::set_uint_handle(
            &artboard,
            i32::from(LayoutComponentBase::STYLE_ID_PROPERTY_KEY),
            2,
        );
        CoreRegistry::set_uint_handle(
            &artboard,
            i32::from(ArtboardBase::DEFAULT_STATE_MACHINE_ID_PROPERTY_KEY),
            0,
        );
        let artboard_import = artboard
            .with_mut(|object| object.import(&mut import_stack))
            .unwrap_or(StatusCode::MissingObject);
        debug_assert_eq!(artboard_import, StatusCode::Ok);
        let index = self.artboards.len() as u32;
        let factory = self.factory.clone();
        artboard.with_downcast_mut::<Artboard, _>(|board| {
            board.set_core_arena(self.core_arena.clone());
            board.set_factory(factory);
            board.set_file(self.self_handle.clone());
            board.set_scripting_vm(self.scripting_vm.clone());
            #[cfg(feature = "artboard-replace")]
            board.set_artboard_id(index as u16);
            board.initialize_instance_count();
        });
        self.artboards.push(artboard.clone());
        let pushed = import_stack.make_latest(
            ArtboardBase::TYPE_KEY,
            Some(Box::new(ArtboardImporter::new(artboard))),
        );
        debug_assert_eq!(pushed, StatusCode::Ok);

        let css_style = self.core_arena.insert_boxed(
            crate::make_core(crate::css_layout::LayoutCssStyle::TYPE_KEY as i32)
                .expect("LayoutCssStyle"),
        );
        let _ = css_style.set_source_global_id(base_global_id + 1);
        CoreRegistry::set_uint_handle(
            &css_style,
            i32::from(ComponentBase::PARENT_ID_PROPERTY_KEY),
            0,
        );
        import_stack
            .latest::<ArtboardImporter>(ArtboardBase::TYPE_KEY)
            .expect("ArtboardImporter active")
            .add_component(Some(css_style.clone()));
        let css_import = css_style
            .with_mut(|object| object.import(&mut import_stack))
            .unwrap_or(StatusCode::MissingObject);
        debug_assert_eq!(css_import, StatusCode::Ok);

        let comp_style = self.core_arena.insert_boxed(
            crate::make_core(LayoutComponentStyleBase::TYPE_KEY as i32)
                .expect("LayoutComponentStyle"),
        );
        let _ = comp_style.set_source_global_id(base_global_id + 2);
        CoreRegistry::set_uint_handle(
            &comp_style,
            i32::from(ComponentBase::PARENT_ID_PROPERTY_KEY),
            0,
        );
        import_stack
            .latest::<ArtboardImporter>(ArtboardBase::TYPE_KEY)
            .expect("ArtboardImporter active")
            .add_component(Some(comp_style.clone()));
        let style_import = comp_style
            .with_mut(|object| object.import(&mut import_stack))
            .unwrap_or(StatusCode::MissingObject);
        debug_assert_eq!(style_import, StatusCode::Ok);

        let state_machine = self.core_arena.insert_boxed(
            crate::make_core(StateMachineBase::TYPE_KEY as i32).expect("StateMachine"),
        );
        let _ = state_machine.set_source_global_id(base_global_id + 3);
        CoreRegistry::set_string_handle(
            &state_machine,
            i32::from(AnimationBase::NAME_PROPERTY_KEY),
            "main".to_owned(),
        );
        let sm_import = state_machine
            .with_mut(|object| object.import(&mut import_stack))
            .unwrap_or(StatusCode::MissingObject);
        debug_assert_eq!(sm_import, StatusCode::Ok);
        let pushed = import_stack.make_latest(
            StateMachineBase::TYPE_KEY,
            Some(Box::new(StateMachineImporter::new(state_machine))),
        );
        debug_assert_eq!(pushed, StatusCode::Ok);

        let resolved = import_stack.resolve();
        debug_assert_eq!(resolved, StatusCode::Ok);
        index
    }

    /// Construct an empty CSS-mode runtime file with one default artboard
    /// ("main") and one default empty state machine ("main"), without parsing
    /// any `.riv` scene bytes. Hosts can register fonts, images, videos,
    /// scripts, shaders, blobs, and component artboards directly on the
    /// returned file and build trees via scene commands.
    pub fn new_empty_surface(
        factory: RuntimeFactoryHandle,
        width: f32,
        height: f32,
        asset_loader: Option<FileAssetLoaderRef>,
    ) -> RuntimeFileHandle {
        let width = if width.is_finite() && width > 0.0 {
            width
        } else {
            0.0
        };
        let height = if height.is_finite() && height > 0.0 {
            height
        } else {
            0.0
        };
        let file = RuntimeFileHandle::new(File::new(factory, asset_loader));
        file.with_file_mut(|file| {
            file.is_empty_surface = true;
            file.append_empty_css_artboard("main", width, height);
        });
        file
    }

    /// Register or update an empty CSS-mode component artboard by `name`
    /// directly on this file, without `.riv` bytes. Returns `(index, is_new)`.
    ///
    /// If an artboard with `name` already exists uniquely, its dimensions are
    /// updated in place and `(existing_index, false)` is returned. Newly
    /// registered artboards start with a `LayoutCssStyle`,
    /// `LayoutComponentStyle`, and default empty `"main"` state machine, and
    /// can be populated via commands and committed with
    /// [`Self::commit_artboard_instance`].
    pub fn register_empty_artboard(
        &mut self,
        name: &str,
        width: f32,
        height: f32,
    ) -> Result<(u32, bool), AssetRegisterError> {
        use crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase;
        if name.is_empty() {
            return Err(AssetRegisterError::EmptyName);
        }
        if !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0 {
            return Err(AssetRegisterError::InvalidDimensions);
        }
        match self.lookup_artboard_named(name) {
            AssetLookup::Ambiguous => return Err(AssetRegisterError::AmbiguousAsset),
            AssetLookup::Found(index, existing) => {
                CoreRegistry::set_double_handle(
                    &existing,
                    i32::from(LayoutComponentBase::WIDTH_PROPERTY_KEY),
                    width,
                );
                CoreRegistry::set_double_handle(
                    &existing,
                    i32::from(LayoutComponentBase::HEIGHT_PROPERTY_KEY),
                    height,
                );
                return Ok((index, false));
            }
            AssetLookup::Missing => {}
        }
        let Ok(next_index) = u32::try_from(self.artboards.len()) else {
            return Err(AssetRegisterError::LimitExceeded);
        };
        if next_index == u32::MAX {
            return Err(AssetRegisterError::LimitExceeded);
        }
        let index = self.append_empty_css_artboard(name, width, height);
        Ok((index, true))
    }

    /// Commit a command-built `ArtboardInstance` back into `self.artboards[index]`
    /// as a compacted, tree-ordered source `Artboard` so subsequent instances
    /// (including `ScriptInputArtboard` bindings and Luau `:instance()` calls)
    /// clone the command-built tree.
    pub fn commit_artboard_instance(
        &mut self,
        index: usize,
        instance: &RuntimeArtboardInstanceHandle,
    ) -> bool {
        let Some(existing_source) = self.artboards.get(index).cloned() else {
            return false;
        };
        let Some(self_file) = self.self_handle.upgrade() else {
            return false;
        };
        let same_file = instance.with_artboard(|board| {
            board
                .base
                .file()
                .upgrade()
                .is_some_and(|file| file.ptr_eq(&self_file))
        });
        if !same_file {
            return false;
        }
        let Some(new_source) = Artboard::canonical_source_from_handle(
            &instance.core_handle(),
            &existing_source,
            &self.core_arena,
            self.self_handle.clone(),
            self.factory.clone(),
            self.scripting_vm.clone(),
        ) else {
            return false;
        };
        if let Some(identity) = existing_source.source_global_id() {
            let _ = new_source.set_source_global_id(identity);
        }
        // Heal any `ScriptInputArtboard` whose cached handle was disposed or
        // retired before this instance was committed, using `&self.artboards`
        // directly so we never re-borrow `File`'s `RefCell`.
        let new_objects = new_source
            .with_downcast::<Artboard, _>(|board| board.objects().to_vec())
            .unwrap_or_default();
        for object in new_objects.into_iter().flatten() {
            object.with_downcast_mut::<
                crate::mechanical_port::source::script_input_artboard::ScriptInputArtboard,
                _,
            >(|input| {
                input.refresh_referenced_artboard_from_sources(
                    &self.artboards,
                    &self.retired_artboards,
                );
            });
        }
        self.swap_artboard_source(index, new_source, true, Outgoing::RetireWhileLive);
        true
    }

    pub fn import(
        bytes: &[u8],
        factory: impl Into<Option<RuntimeFactoryHandle>>,
        result: Option<&mut ImportResult>,
        asset_loader: Option<FileAssetLoaderRef>,
        scripting_vm: Option<RuntimeScriptingVmHandle>,
    ) -> Option<RuntimeFileHandle> {
        let Some(factory) = factory.into() else {
            eprintln!("File::import requires a non-null Factory.");
            if let Some(result) = result {
                *result = ImportResult::Malformed;
            }
            return None;
        };
        Self::import_internal(
            bytes,
            factory,
            result,
            asset_loader,
            scripting_vm,
            None,
            false,
            None,
        )
    }

    pub fn import_with_script_policy(
        bytes: &[u8],
        factory: RuntimeFactoryHandle,
        result: Option<&mut ImportResult>,
        asset_loader: Option<FileAssetLoaderRef>,
        scripting_vm: Option<RuntimeScriptingVmHandle>,
        require_signed_scripts: bool,
    ) -> Option<RuntimeFileHandle> {
        Self::import_internal(
            bytes,
            factory,
            result,
            asset_loader,
            scripting_vm,
            None,
            require_signed_scripts,
            None,
        )
    }

    pub(crate) fn import_decoded(
        bytes: &[u8],
        factory: RuntimeFactoryHandle,
        result: Option<&mut ImportResult>,
        make_vm: Option<&mut dyn FnMut(RuntimeFactoryHandle) -> RuntimeScriptingVmHandle>,
    ) -> Option<RuntimeFileHandle> {
        Self::import_internal(bytes, factory, result, None, None, None, true, make_vm)
    }

    pub fn import_with_loader(
        bytes: &[u8],
        factory: RuntimeFactoryHandle,
        result: Option<&mut ImportResult>,
        asset_loader: FileAssetLoaderRef,
        scripting_vm: Option<RuntimeScriptingVmHandle>,
    ) -> Option<RuntimeFileHandle> {
        Self::import_internal(
            bytes,
            factory,
            result,
            Some(asset_loader),
            scripting_vm,
            None,
            false,
            None,
        )
    }

    pub fn import_with_admission(
        bytes: &[u8],
        factory: RuntimeFactoryHandle,
        result: Option<&mut ImportResult>,
        asset_loader: Option<FileAssetLoaderRef>,
        scripting_vm: Option<RuntimeScriptingVmHandle>,
        admission: ImportAdmissionRef,
    ) -> Option<RuntimeFileHandle> {
        Self::import_internal(
            bytes,
            factory,
            result,
            asset_loader,
            scripting_vm,
            Some(admission),
            false,
            None,
        )
    }

    fn import_internal(
        bytes: &[u8],
        factory: RuntimeFactoryHandle,
        mut result: Option<&mut ImportResult>,
        asset_loader: Option<FileAssetLoaderRef>,
        scripting_vm: Option<RuntimeScriptingVmHandle>,
        admission: Option<ImportAdmissionRef>,
        require_signed_scripts: bool,
        make_vm: Option<&mut dyn FnMut(RuntimeFactoryHandle) -> RuntimeScriptingVmHandle>,
    ) -> Option<RuntimeFileHandle> {
        let mut reader = BinaryReader::new(bytes);
        let mut header = RuntimeHeader::default();
        if !RuntimeHeader::read(&mut reader, &mut header) {
            eprintln!("Bad header");
            if let Some(result) = result.as_deref_mut() {
                *result = ImportResult::Malformed;
            }
            return None;
        }
        if header.major_version() != Self::MAJOR_VERSION {
            eprintln!(
                "Unsupported version {}.{} expected {}.{}.",
                header.major_version(),
                header.minor_version(),
                Self::MAJOR_VERSION,
                Self::MINOR_VERSION
            );
            if let Some(result) = result.as_deref_mut() {
                *result = ImportResult::UnsupportedVersion;
            }
            return None;
        }

        let file = RuntimeFileHandle::new(File::new(factory, asset_loader));
        let (read_result, registration_ready) = file.with_file_mut(|file| {
            file.require_signed_scripts = require_signed_scripts;
            file.set_scripting_vm(scripting_vm);
            file.read(&mut reader, &header, admission.clone())
        });
        if registration_ready
            && !admission
                .as_ref()
                .is_some_and(|policy| policy.is_rejected())
        {
            Self::register_scripts(&file, make_vm);
        }
        if let Some(result) = result.as_deref_mut() {
            *result = read_result;
        }
        if read_result != ImportResult::Success {
            return None;
        }
        Some(file)
    }

    fn read(
        &mut self,
        reader: &mut BinaryReader<'_>,
        header: &RuntimeHeader,
        admission: Option<ImportAdmissionRef>,
    ) -> (ImportResult, bool) {
        #[cfg(feature = "artboard-replace")]
        {
            self.header = header.clone();
        }
        let mut import_stack = ImportStack::default();
        import_stack.set_version(header.major_version(), header.minor_version());
        let result = self.read_objects(reader, header, &mut import_stack, None, admission);
        if result.0 == ImportResult::Success {
            for asset in &self.file_assets {
                asset.with_downcast_mut::<crate::source::assets::shader_asset::ShaderAsset, _>(
                    |shader| shader.finish_import(),
                );
            }
        }
        result
    }

    fn read_objects(
        &mut self,
        reader: &mut BinaryReader<'_>,
        header: &RuntimeHeader,
        import_stack: &mut ImportStack,
        mut captured_artboard: Option<&mut Option<CoreHandle>>,
        admission: Option<ImportAdmissionRef>,
    ) -> (ImportResult, bool) {
        let whole_file = captured_artboard.is_none();
        let in_band_content = Rc::new(RefCell::new(Vec::new()));
        // Core has no type key, so the most recent non-bind object remains the
        // target for an immediately following DataBind.
        let mut last_bindable_object: Option<CoreHandle> = None;
        // Importers may already refer to a failed object. Keep its arena slot
        // live through resolve(), then retire it on every exit, including
        // malformed/partial-import early returns.
        struct DiscardedImports(Vec<CoreHandle>);
        impl Drop for DiscardedImports {
            fn drop(&mut self) {
                for object in &self.0 {
                    object.remove_occurrence();
                }
            }
        }
        let mut discarded = DiscardedImports(Vec::new());
        // Host source identity is the raw file-record position. Null and
        // unknown records still consume an id, while importer-created owners
        // consume arena slots but no authored id.
        let mut source_global_id = 0_u32;
        #[cfg(feature = "artboard-replace")]
        let stream_start_length = reader.position().len();

        while !reader.reached_end() {
            #[cfg(feature = "artboard-replace")]
            let object_start = stream_start_length - reader.position().len();
            let object_source_global_id = source_global_id;
            let Some(next_source_global_id) = source_global_id.checked_add(1) else {
                return (ImportResult::Malformed, false);
            };
            source_global_id = next_source_global_id;
            let mut malformed = false;
            let object = read_runtime_object(reader, header, &mut malformed);
            if malformed {
                return (ImportResult::Malformed, false);
            }
            let Some(object) = object else {
                import_stack.read_null_object();
                continue;
            };
            let object = self.core_arena.insert_boxed(object);
            if whole_file && !object.set_source_global_id(object_source_global_id) {
                return (ImportResult::Malformed, false);
            }
            let object_type = object.core_type().unwrap_or_default();
            if !object.is_type_of(
                crate::mechanical_port::source::generated::data_bind::data_bind_base::DataBindBase::TYPE_KEY,
            ) {
                last_bindable_object = Some(object.clone());
            } else if let Some(target) = last_bindable_object.as_ref() {
                object.with_mut(|object| {
                    if let Some(bind) = object.as_data_bind_mut() {
                        bind.set_target(Some(target.clone()));
                    }
                });
            }

            // Claim the stream-ordered id before import can fail. A failed
            // object leaves an empty slot rather than shifting later ids.
            let slot = if object
                .with(|object| object.claims_artboard_slot(import_stack))
                .unwrap_or(false)
            {
                import_stack
                    .latest::<ArtboardImporter>(ArtboardBase::TYPE_KEY)
                    .map(|importer| importer.add_component(Some(object.clone())))
            } else {
                None
            };

            let import_result = if object
                .with(|object| object.as_data_bind().is_some())
                .unwrap_or(false)
            {
                crate::mechanical_port::source::data_bind::data_bind::DataBind::import_handle(
                    &object,
                    import_stack,
                )
            } else if object_type
                == crate::mechanical_port::source::generated::assets::file_asset_contents_base::FileAssetContentsBase::TYPE_KEY
            {
                crate::mechanical_port::source::assets::file_asset_contents::FileAssetContents::import_handle(
                    &object,
                    import_stack,
                )
            } else {
                object
                    .with_mut(|object| object.import(import_stack))
                    .unwrap_or(StatusCode::MissingObject)
            };
            if import_result == StatusCode::Ok {
                if admission
                    .as_ref()
                    .is_some_and(|policy| !policy.admit_object(&object))
                {
                    return (ImportResult::Malformed, false);
                }
                match object_type {
                    crate::mechanical_port::source::generated::selection_style_base::SelectionStyleBase::TYPE_KEY => {
                        self.selection_styles.push(object.clone());
                    }
                    BackboardBase::TYPE_KEY => {
                        self.backboard = Some(object.clone());
                    }
                    ArtboardBase::TYPE_KEY => {
                        let factory = self.factory.clone();
                        object.with_downcast_mut::<Artboard, _>(|artboard| {
                            artboard.set_core_arena(self.core_arena.clone());
                            artboard.set_factory(factory);
                            artboard.set_file(self.self_handle.clone());
                            artboard.set_scripting_vm(self.scripting_vm.clone());
                            artboard.initialize_instance_count();
                        });
                        if whole_file {
                            #[cfg(feature = "artboard-replace")]
                            {
                                if let Some(previous) = self.artboard_byte_ranges.last_mut() {
                                    previous.end = object_start;
                                }
                                self.artboard_byte_ranges.push(ArtboardByteRange {
                                    start: object_start,
                                    end: object_start,
                                });
                            }
                            self.artboards.push(object.clone());
                        } else if let Some(captured) = captured_artboard.as_deref_mut() {
                            *captured = Some(object.clone());
                        }
                    }
                    crate::video::VideoAsset::TYPE_KEY
                    | crate::mechanical_port::source::generated::assets::image_asset_base::ImageAssetBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::assets::font_asset_base::FontAssetBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::assets::audio_asset_base::AudioAssetBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::assets::blob_asset_base::BlobAssetBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::assets::script_asset_base::ScriptAssetBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::assets::script_module_asset_base::ScriptModuleAssetBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::assets::shader_asset_base::ShaderAssetBase::TYPE_KEY => {
                        self.push_file_asset(object.clone());
                        if object_type
                            == crate::mechanical_port::source::generated::assets::audio_asset_base::AudioAssetBase::TYPE_KEY
                        {
                            self.has_audio = true;
                        }
                    }
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_base::ViewModelBase::TYPE_KEY => {
                        self.view_models.borrow_mut().push(object.clone());
                    }
                    crate::mechanical_port::source::generated::viewmodel::data_enum_base::DataEnumBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::viewmodel::data_enum_custom_base::DataEnumCustomBase::TYPE_KEY => {
                        self.enums.push(object.clone());
                    }
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_enum_custom_base::ViewModelPropertyEnumCustomBase::TYPE_KEY => {
                        object.with_downcast_mut::<crate::mechanical_port::source::viewmodel::viewmodel_property_enum_custom::ViewModelPropertyEnumCustom, _>(|property| {
                            if let Some(data_enum) = self.enums.get(property.base.enum_id() as usize) {
                                property.base.base.set_data_enum(data_enum.clone());
                            }
                        });
                    }
                    _ => {}
                }
            } else {
                if last_bindable_object.as_ref() == Some(&object) {
                    last_bindable_object = None;
                }
                eprintln!("Failed to import object of type {}", object_type);
                if let Some(slot) = slot {
                    import_stack
                        .latest::<ArtboardImporter>(ArtboardBase::TYPE_KEY)
                        .expect("import preserves the open artboard importer")
                        .release_slot(slot);
                }
                discarded.0.push(object);
                continue;
            }

            let mut stack_object: Option<Box<dyn ImportStackObject>> = None;
            let mut stack_type = object_type;
            match stack_type {
                BackboardBase::TYPE_KEY => {
                    let mut importer = Box::new(BackboardImporter::new(object.clone()));
                    importer.set_file(
                        self.self_handle.clone(),
                        self.view_models.clone(),
                        self.view_model_instances.clone(),
                    );
                    stack_object = Some(importer);
                }
                ArtboardBase::TYPE_KEY => {
                    stack_object = Some(Box::new(ArtboardImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::viewmodel::data_enum_custom_base::DataEnumCustomBase::TYPE_KEY => {
                    stack_object = Some(Box::new(EnumImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::animation::linear_animation_base::LinearAnimationBase::TYPE_KEY => {
                    stack_object = Some(Box::new(LinearAnimationImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::animation::keyed_object_base::KeyedObjectBase::TYPE_KEY => {
                    stack_object = Some(Box::new(KeyedObjectImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::animation::keyed_property_base::KeyedPropertyBase::TYPE_KEY => {
                    let Some(importer) = import_stack.latest::<LinearAnimationImporter>(
                        crate::mechanical_port::source::generated::animation::linear_animation_base::LinearAnimationBase::TYPE_KEY,
                    ) else { return (ImportResult::Malformed, false); };
                    stack_object = Some(Box::new(KeyedPropertyImporter::new(importer.animation(), object.clone())));
                }
                crate::mechanical_port::source::generated::animation::state_machine_base::StateMachineBase::TYPE_KEY => {
                    stack_object = Some(Box::new(StateMachineImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::animation::state_machine_layer_base::StateMachineLayerBase::TYPE_KEY => {
                    let Some(importer) = import_stack.latest::<ArtboardImporter>(
                        crate::mechanical_port::source::generated::artboard_base::ArtboardBase::TYPE_KEY,
                    ) else { return (ImportResult::Malformed, false); };
                    stack_object = Some(Box::new(StateMachineLayerImporter::new(object.clone(), importer.artboard())));
                }
                crate::mechanical_port::source::generated::animation::entry_state_base::EntryStateBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::exit_state_base::ExitStateBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::any_state_base::AnyStateBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::animation_state_base::AnimationStateBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::blend_state_1d_viewmodel_base::BlendState1DViewModelBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::blend_state_1d_input_base::BlendState1DInputBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::blend_state_direct_base::BlendStateDirectBase::TYPE_KEY => {
                    stack_object = Some(Box::new(LayerStateImporter::new(object.clone())));
                    stack_type = crate::mechanical_port::source::generated::animation::layer_state_base::LayerStateBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::animation::state_transition_base::StateTransitionBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::blend_state_transition_base::BlendStateTransitionBase::TYPE_KEY => {
                    stack_object = Some(Box::new(StateTransitionImporter::new(object.clone())));
                    stack_type = crate::mechanical_port::source::generated::animation::state_transition_base::StateTransitionBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::animation::state_machine_listener_base::StateMachineListenerBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::state_machine_listener_single_base::StateMachineListenerSingleBase::TYPE_KEY => {
                    stack_object = Some(Box::new(StateMachineListenerImporter::new(object.clone())));
                    stack_type = crate::mechanical_port::source::generated::animation::state_machine_listener_base::StateMachineListenerBase::TYPE_KEY;
                }
                crate::video::VideoAsset::TYPE_KEY
                | crate::mechanical_port::source::generated::assets::image_asset_base::ImageAssetBase::TYPE_KEY
                | crate::mechanical_port::source::generated::assets::font_asset_base::FontAssetBase::TYPE_KEY
                | crate::mechanical_port::source::generated::assets::audio_asset_base::AudioAssetBase::TYPE_KEY
                | crate::mechanical_port::source::generated::assets::blob_asset_base::BlobAssetBase::TYPE_KEY => {
                    stack_object = Some(Box::new(FileAssetImporter::new(
                        object.clone(),
                        self.asset_loader.clone(),
                        self.factory.clone(),
                    ).with_admission(admission.clone())));
                    stack_type = crate::mechanical_port::source::generated::assets::file_asset_base::FileAssetBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::animation::listener_types::listener_input_type_keyboard_base::ListenerInputTypeKeyboardBase::TYPE_KEY => {
                    stack_object = Some(Box::new(ListenerInputTypeKeyboardImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::animation::listener_types::listener_input_type_gamepad_base::ListenerInputTypeGamepadBase::TYPE_KEY => {
                    stack_object = Some(Box::new(ListenerInputTypeGamepadImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::animation::listener_types::listener_input_type_semantic_base::ListenerInputTypeSemanticBase::TYPE_KEY => {
                    stack_object = Some(Box::new(ListenerInputTypeSemanticImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::assets::script_asset_base::ScriptAssetBase::TYPE_KEY => {
                    object.with_downcast_mut::<ScriptAsset, _>(|script| {
                        script.set_file(Some(self.self_handle.clone()));
                        script.set_scripting_vm(self.scripting_vm.clone());
                    });
                    stack_object = Some(Box::new(
                        crate::mechanical_port::source::importers::text_asset_importer::TextAssetImporter::new(
                            object.clone(),
                            self.asset_loader.clone(),
                            self.factory.clone(),
                            in_band_content.clone(),
                        ).with_admission(admission.clone()),
                    ));
                    stack_type = crate::mechanical_port::source::generated::assets::file_asset_base::FileAssetBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::assets::script_module_asset_base::ScriptModuleAssetBase::TYPE_KEY => {
                    stack_object = Some(Box::new(FileAssetImporter::new(object.clone(), self.asset_loader.clone(), self.factory.clone()).with_admission(admission.clone())));
                    stack_type = crate::mechanical_port::source::generated::assets::file_asset_base::FileAssetBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::assets::shader_asset_base::ShaderAssetBase::TYPE_KEY => {
                    object.with_downcast_mut::<crate::source::assets::shader_asset::ShaderAsset, _>(|shader| shader.imported_with(self.require_signed_scripts));
                    stack_object = Some(Box::new(
                        crate::mechanical_port::source::importers::text_asset_importer::TextAssetImporter::new(
                            object.clone(),
                            self.asset_loader.clone(),
                            self.factory.clone(),
                            in_band_content.clone(),
                        ).with_admission(admission.clone()),
                    ));
                    stack_type = crate::mechanical_port::source::generated::assets::file_asset_base::FileAssetBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::assets::manifest_asset_base::ManifestAssetBase::TYPE_KEY => {
                    stack_object = Some(Box::new(FileAssetImporter::new(
                        object.clone(),
                        self.asset_loader.clone(),
                        self.factory.clone(),
                    ).with_admission(admission.clone())));
                    stack_type = FileAssetBase::TYPE_KEY;
                    self.manifest = Some(object.clone());
                }
                crate::mechanical_port::source::generated::viewmodel::viewmodel_base::ViewModelBase::TYPE_KEY => {
                    stack_object = Some(Box::new(ViewModelImporter::new(object.clone())));
                    stack_type = crate::mechanical_port::source::generated::viewmodel::viewmodel_base::ViewModelBase::TYPE_KEY;
                    let file = self.self_handle.clone();
                    object.with_downcast_mut::<ViewModel, _>(|view_model| view_model.set_file(file));
                }
                crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_base::ViewModelInstanceBase::TYPE_KEY => {
                    stack_object = Some(Box::new(ViewModelInstanceImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_list_base::ViewModelInstanceListBase::TYPE_KEY => {
                    stack_object = Some(Box::new(ViewModelInstanceListImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::animation::transition_viewmodel_condition_base::TransitionViewModelConditionBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::transition_artboard_condition_base::TransitionArtboardConditionBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::transition_focus_condition_base::TransitionFocusConditionBase::TYPE_KEY => {
                    stack_object = Some(Box::new(TransitionViewModelConditionImporter::new(object.clone())));
                    stack_type = crate::mechanical_port::source::generated::animation::transition_viewmodel_condition_base::TransitionViewModelConditionBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::data_bind::bindable_property_number_base::BindablePropertyNumberBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_string_base::BindablePropertyStringBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_color_base::BindablePropertyColorBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_enum_base::BindablePropertyEnumBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_boolean_base::BindablePropertyBooleanBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_asset_base::BindablePropertyAssetBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_viewmodel_base::BindablePropertyViewModelBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_artboard_base::BindablePropertyArtboardBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_trigger_base::BindablePropertyTriggerBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_integer_base::BindablePropertyIntegerBase::TYPE_KEY
                | crate::mechanical_port::source::generated::data_bind::bindable_property_list_base::BindablePropertyListBase::TYPE_KEY => {
                    stack_object = Some(Box::new(BindablePropertyImporter::new(object.clone())));
                    stack_type = crate::mechanical_port::source::generated::data_bind::bindable_property_base::BindablePropertyBase::TYPE_KEY;
                }
                crate::mechanical_port::source::generated::data_bind::converters::data_converter_group_base::DataConverterGroupBase::TYPE_KEY => {
                    stack_object = Some(Box::new(DataConverterGroupImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::data_bind::converters::data_converter_formula_base::DataConverterFormulaBase::TYPE_KEY => {
                    stack_object = Some(Box::new(DataConverterFormulaImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::data_bind::converters::data_converter_number_to_list_base::DataConverterNumberToListBase::TYPE_KEY => {
                    let file = self.self_handle.clone();
                    object.with_downcast_mut::<crate::mechanical_port::source::data_bind::converters::data_converter_number_to_list::DataConverterNumberToList, _>(|converter| converter.set_file(Some(file)));
                }
                crate::mechanical_port::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY => {
                    object.with_mut(|object| {
                        if let Some(list) = object.as_artboard_component_list_mut() {
                            list.set_file(Some(self.self_handle.clone()));
                        }
                    });
                }
                crate::mechanical_port::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY
                | crate::mechanical_port::source::generated::nested_artboard_layout_base::NestedArtboardLayoutBase::TYPE_KEY
                | crate::mechanical_port::source::generated::nested_artboard_leaf_base::NestedArtboardLeafBase::TYPE_KEY => {
                    object.with_mut(|object| {
                        if let Some(nested) = object.as_nested_artboard_mut() {
                            nested.set_file(self.self_handle.clone());
                        }
                    });
                }
                crate::source::generated::text::text_style_global_base::TextStyleGlobalBase::TYPE_KEY => {
                    object.with_downcast_mut::<crate::source::text::text_style_global::TextStyleGlobal, _>(|style| style.set_file(self.self_handle.clone()));
                }
                crate::source::generated::text::text_base::TextBase::TYPE_KEY => {
                    object.with_downcast_mut::<crate::source::text::text::Text, _>(|text| text.set_file(self.self_handle.clone()));
                }
                crate::mechanical_port::source::generated::scripted::scripted_data_converter_base::ScriptedDataConverterBase::TYPE_KEY
                | crate::mechanical_port::source::generated::scripted::scripted_drawable_base::ScriptedDrawableBase::TYPE_KEY
                | crate::mechanical_port::source::generated::scripted::scripted_layout_base::ScriptedLayoutBase::TYPE_KEY
                | crate::mechanical_port::source::generated::scripted::scripted_transition_base::ScriptedTransitionBase::TYPE_KEY
                | crate::mechanical_port::source::generated::scripted::scripted_path_effect_base::ScriptedPathEffectBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::scripted_listener_action_base::ScriptedListenerActionBase::TYPE_KEY
                | crate::mechanical_port::source::generated::animation::scripted_transition_condition_base::ScriptedTransitionConditionBase::TYPE_KEY
                | crate::mechanical_port::source::generated::scripted::scripted_interpolator_base::ScriptedInterpolatorBase::TYPE_KEY => {
                    let input_parent_id = if object
                        .with(|owner| owner.as_component().is_some())
                        .unwrap_or(false)
                    {
                        slot.unwrap_or(0) as u32
                    } else {
                        0
                    };
                    stack_object = Some(Box::new(ScriptedObjectImporter::new(object.clone(), input_parent_id)));
                    stack_type = crate::mechanical_port::source::generated::scripted::scripted_drawable_base::ScriptedDrawableBase::TYPE_KEY;
                    object.with_downcast_mut::<crate::source::scripted::scripted_transition::ScriptedTransition,_>(|transition| transition.set_file(self.self_handle.clone()));
                }
                crate::mechanical_port::source::generated::data_bind::data_bind_path_base::DataBindPathBase::TYPE_KEY => {
                    stack_object = Some(Box::new(DataBindPathImporter::new(object.clone())));
                }
                crate::mechanical_port::source::generated::script_input_artboard_base::ScriptInputArtboardBase::TYPE_KEY => {
                    object.with_downcast_mut::<crate::mechanical_port::source::script_input_artboard::ScriptInputArtboard, _>(|input| {
                        input.set_file(Some(self.self_handle.clone()));
                    });
                }
                crate::script_input_media::ScriptInputImage::TYPE_KEY => {
                    object.with_downcast_mut::<crate::script_input_media::ScriptInputImage, _>(|input| {
                        input.set_file(Some(self.self_handle.clone()));
                    });
                }
                crate::script_input_media::ScriptInputVideo::TYPE_KEY => {
                    object.with_downcast_mut::<crate::script_input_media::ScriptInputVideo, _>(|input| {
                        input.set_file(Some(self.self_handle.clone()));
                    });
                }
                _ => {}
            }

            if import_stack.make_latest(stack_type, stack_object) != StatusCode::Ok {
                return (ImportResult::Malformed, false);
            }
            if object.is_type_of(crate::mechanical_port::source::generated::animation::state_machine_layer_component_base::StateMachineLayerComponentBase::TYPE_KEY) {
                if import_stack.make_latest(
                    crate::mechanical_port::source::generated::animation::state_machine_layer_component_base::StateMachineLayerComponentBase::TYPE_KEY,
                    Some(Box::new(StateMachineLayerComponentImporter::new(object.clone()))),
                ) != StatusCode::Ok
                {
                    return (ImportResult::Malformed, false);
                }
            }
            if !whole_file {
                continue;
            }
            if object.is_type_of(crate::mechanical_port::source::generated::data_bind::converters::data_converter_base::DataConverterBase::TYPE_KEY) {
                self.data_converters.push(object.clone());
            } else if object.is_type_of(crate::mechanical_port::source::generated::animation::keyframe_interpolator_base::KeyFrameInterpolatorBase::TYPE_KEY) {
                let artboard_importer = import_stack.latest::<ArtboardImporter>(
                    crate::mechanical_port::source::generated::artboard_base::ArtboardBase::TYPE_KEY,
                );
                if artboard_importer.is_none() {
                    self.keyframe_interpolators.push(object.clone());
                }
                if object.is_type_of(crate::mechanical_port::source::generated::scripted::scripted_interpolator_base::ScriptedInterpolatorBase::TYPE_KEY) {
                    self.scripted_interpolators.push(object.clone());
                }
            } else if object.is_type_of(crate::mechanical_port::source::generated::constraints::scrolling::scroll_physics_base::ScrollPhysicsBase::TYPE_KEY) {
                self.scroll_physics.push(object.clone());
            }
        }

        #[cfg(feature = "artboard-replace")]
        if whole_file {
            if let Some(last) = self.artboard_byte_ranges.last_mut() {
                last.end = stream_start_length - reader.position().len();
            }
        }
        // Importers retain in_band_content; resolve before this frame ends.
        let resolved = import_stack.resolve();
        if !reader.has_error() && resolved == StatusCode::Ok {
            // Nuxie: declarations outside the compiler's Page/screens/Screen
            // shape are ignored by the common whole-file and tools reader.
            if crate::live_move::records::validate_import_shape(
                self,
                captured_artboard.as_deref().and_then(Option::as_ref),
            ) {
                (ImportResult::Success, true)
            } else {
                (ImportResult::Malformed, false)
            }
        } else {
            (ImportResult::Malformed, false)
        }
    }

    #[cfg(feature = "artboard-replace")]
    pub fn artboard_byte_range(&self, index: usize) -> ArtboardByteRange {
        self.artboard_byte_ranges
            .get(index)
            .copied()
            .unwrap_or_default()
    }

    /// Re-import one artboard run. The outgoing source is retired while any of
    /// its instances live; those keep its old content. The next replacement
    /// deletes retired sources with no remaining instances.
    /// The root keeps its host identity. Partial bytes do not identify canonical
    /// whole-file record offsets for replacement-local objects, so their optional
    /// authored-ID snapshots are unavailable rather than assigned invented IDs.
    #[cfg(feature = "artboard-replace")]
    pub fn replace_artboard(&mut self, index: usize, bytes: &[u8]) -> ImportResult {
        self.replace_artboard_with(index, bytes, Outgoing::RetireWhileLive)
    }

    /// `replace_artboard`, except the outgoing source is always retired, even
    /// without live instances, and no retired source is deleted. A host that
    /// may undo the replacement can then put that exact source back with
    /// `reinstate_artboard`, including changes made to it in place since its
    /// bytes were read. The host deletes unused retired sources with
    /// `delete_unused_retired_artboards` once the replacement is final. Ours,
    /// not upstream's: for hosts that roll back replacements as transactions.
    #[cfg(feature = "artboard-replace")]
    pub fn replace_artboard_retaining(&mut self, index: usize, bytes: &[u8]) -> ImportResult {
        self.replace_artboard_with(index, bytes, Outgoing::Retain)
    }

    #[cfg(feature = "artboard-replace")]
    fn replace_artboard_with(
        &mut self,
        index: usize,
        bytes: &[u8],
        outgoing: Outgoing,
    ) -> ImportResult {
        if index >= self.artboards.len() || bytes.is_empty() {
            return ImportResult::Malformed;
        }
        let mut reader = BinaryReader::new(bytes);
        let header = self.header.clone();
        let mut import_stack = ImportStack::default();
        import_stack.set_version(header.major_version(), header.minor_version());
        let mut importer = Box::new(BackboardImporter::new(
            self.backboard.clone().expect("imported file backboard"),
        ));
        importer.set_file(
            self.self_handle.clone(),
            self.view_models.clone(),
            self.view_model_instances.clone(),
        );
        for existing in &self.artboards {
            existing.with_downcast_mut::<Artboard, _>(|artboard| importer.add_artboard(artboard));
        }
        for asset in &self.file_assets {
            asset.with_mut(|asset| {
                importer.add_file_asset(
                    asset
                        .as_file_asset_mut()
                        .expect("file asset")
                        .file_asset_base_mut(),
                );
            });
        }
        for converter in &self.data_converters {
            importer.add_data_converter(converter.clone());
        }
        for interpolator in &self.keyframe_interpolators {
            importer.seed_interpolator(interpolator.clone());
        }
        for physics in &self.scroll_physics {
            importer.add_physics(physics.clone());
        }
        if import_stack.make_latest(BackboardBase::TYPE_KEY, Some(importer)) != StatusCode::Ok {
            return ImportResult::Malformed;
        }
        let mut imported = None;
        let (result, _) = self.read_objects(
            &mut reader,
            &header,
            &mut import_stack,
            Some(&mut imported),
            None,
        );
        if result != ImportResult::Success || imported.is_none() {
            if let Some(imported) = imported {
                Artboard::dispose_source_for_replacement(&imported);
            }
            return ImportResult::Malformed;
        }
        let imported = imported.expect("successful artboard capture");
        imported
            .with_downcast_mut::<Artboard, _>(|artboard| artboard.set_artboard_id(index as u16));
        if let Some(identity) = self.artboards[index].source_global_id() {
            assert!(imported.set_source_global_id(identity));
        }
        self.swap_artboard_source(index, imported, false, outgoing);
        ImportResult::Success
    }

    /// Put a source that `replace_artboard` or `replace_artboard_retaining`
    /// retired back in slot `index` (an undone replacement). The slot's
    /// current source is retired in turn while instances of it live, and is
    /// disposed otherwise; other retired sources stay, so an undo of several
    /// replacements can reinstate each of them. Returns false, changing
    /// nothing, when `source` is not among the retired artboards (it had no
    /// live instances and was disposed) or when it would close a cycle of
    /// nesting links, as an undo out of replacement order can; callers then
    /// call `replace_artboard` with its bytes. The reinstated source keeps its artboard id and source
    /// global id. Ours, not upstream's: the inverse of upstream's replacement
    /// bookkeeping, so restored instances keep running on their own source.
    #[cfg(feature = "artboard-replace")]
    pub fn reinstate_artboard(&mut self, index: usize, source: &CoreHandle) -> bool {
        if index >= self.artboards.len() {
            return false;
        }
        let Some(position) = self
            .retired_artboards
            .iter()
            .position(|retired| retired == source)
        else {
            return false;
        };
        if self.reinstatement_closes_a_cycle(index, source) {
            return false;
        }
        let reinstated = self.retired_artboards.remove(position);
        // Reinstating never changes whether a link is resolved, only which
        // source a resolved link holds: links import left unresolved to cut
        // a cycle stay cut. While retired, the source missed repoints made by
        // later swaps of the slots it nests, so point each link it holds at
        // what the slot holds now. Links to its own slot are repointed by the
        // swap below.
        let objects = reinstated
            .with_downcast::<Artboard, _>(|artboard| artboard.objects().to_vec())
            .expect("reinstated artboard");
        for object in objects.iter().flatten() {
            object.with_mut(|object| {
                if !object.artboard_referencer_is_resolved() {
                    return;
                }
                let slot = object
                    .artboard_referencer_referenced_artboard_id()
                    .and_then(|id| usize::try_from(id).ok())
                    .filter(|slot| *slot != index);
                if let Some(current) = slot.and_then(|slot| self.artboards.get(slot)) {
                    object.artboard_referencer_set_referenced_artboard(current.clone());
                }
            });
        }
        self.swap_artboard_source(
            index,
            reinstated,
            true,
            Outgoing::RetireWhileLiveKeepingOthers,
        );
        true
    }

    /// Whether putting `source` in slot `index` would leave a cycle of
    /// resolved nesting links between slots. An undo applied out of the order
    /// the replacements were made in can do that; instancing a cycle never
    /// ends, so such a reinstatement is refused.
    #[cfg(feature = "artboard-replace")]
    fn reinstatement_closes_a_cycle(&self, index: usize, source: &CoreHandle) -> bool {
        let count = self.artboards.len();
        let links = (0..count)
            .map(|slot| {
                let artboard = if slot == index {
                    source
                } else {
                    &self.artboards[slot]
                };
                let objects = artboard
                    .with_downcast::<Artboard, _>(|artboard| artboard.objects().to_vec())
                    .expect("slot artboard");
                objects
                    .iter()
                    .flatten()
                    .filter_map(|object| {
                        object
                            .with(|object| {
                                object
                                    .artboard_referencer_is_resolved()
                                    .then(|| object.artboard_referencer_referenced_artboard_id())
                                    .flatten()
                            })
                            .flatten()
                    })
                    .filter_map(|id| usize::try_from(id).ok().filter(|slot| *slot < count))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        // Depth-first search with an explicit stack: 0 unvisited, 1 on the
        // current path, 2 finished.
        let mut state = vec![0u8; count];
        for start in 0..count {
            if state[start] != 0 {
                continue;
            }
            state[start] = 1;
            let mut stack = vec![(start, 0usize)];
            while let Some((slot, next)) = stack.last_mut() {
                let Some(&target) = links[*slot].get(*next) else {
                    state[*slot] = 2;
                    stack.pop();
                    continue;
                };
                *next += 1;
                match state[target] {
                    0 => {
                        state[target] = 1;
                        stack.push((target, 0));
                    }
                    1 => return true,
                    _ => {}
                }
            }
        }
        false
    }

    /// Install `incoming` in slot `index`, then retire or dispose the outgoing
    /// source as `outgoing` says and repoint the slot's referencers, as
    /// upstream's replaceArtboard. With `resolved_only`, unresolved
    /// referencers stay unresolved.
    fn swap_artboard_source(
        &mut self,
        index: usize,
        incoming: CoreHandle,
        resolved_only: bool,
        outgoing_policy: Outgoing,
    ) {
        let outgoing = self.artboards[index].clone();
        let outgoing_objects = outgoing
            .with_downcast::<Artboard, _>(|artboard| artboard.objects().to_vec())
            .expect("outgoing artboard");
        self.scripted_interpolators.retain(|interpolator| {
            !outgoing_objects
                .iter()
                .flatten()
                .any(|object| object == interpolator)
        });
        let incoming_objects = incoming
            .with_downcast::<Artboard, _>(|artboard| artboard.objects().to_vec())
            .expect("incoming artboard");
        for object in incoming_objects.iter().flatten() {
            if object.is_type_of(crate::mechanical_port::source::generated::scripted::scripted_interpolator_base::ScriptedInterpolatorBase::TYPE_KEY) {
                self.scripted_interpolators.push(object.clone());
            }
        }
        self.text_style_shares.borrow_mut().forget(&outgoing);
        self.artboards[index] = incoming.clone();
        if outgoing_policy == Outgoing::RetireWhileLive {
            self.delete_unused_retired_artboards();
        }
        let retain_outgoing = {
            #[cfg(feature = "artboard-replace")]
            {
                outgoing_policy == Outgoing::Retain
            }
            #[cfg(not(feature = "artboard-replace"))]
            {
                false
            }
        };
        if retain_outgoing
            || outgoing
                .with_downcast::<Artboard, _>(Artboard::has_live_instances)
                .expect("outgoing artboard")
        {
            self.retired_artboards.push(outgoing);
        } else {
            Artboard::dispose_source_for_replacement(&outgoing);
        }
        for artboard in &self.artboards {
            let objects = artboard
                .with_downcast::<Artboard, _>(|artboard| artboard.objects().to_vec())
                .expect("file artboard");
            for object in objects.iter().flatten() {
                object.with_mut(|object| {
                    if resolved_only && !object.artboard_referencer_is_resolved() {
                        return;
                    }
                    if object.artboard_referencer_referenced_artboard_id() == Some(index as i32) {
                        object.artboard_referencer_set_referenced_artboard(incoming.clone());
                    }
                });
            }
        }
    }

    pub fn retired_artboard_count(&self) -> usize {
        self.retired_artboards.len()
    }

    /// Delete retired sources with no live instances. `replace_artboard`
    /// and `commit_artboard_instance` do this on every replacement; hosts that
    /// retain retired sources can also call it once live instances are dropped.
    pub fn delete_unused_retired_artboards(&mut self) {
        self.retired_artboards.retain(|artboard| {
            if artboard
                .with_downcast::<Artboard, _>(Artboard::has_live_instances)
                .expect("retired artboard")
            {
                true
            } else {
                Artboard::dispose_source_for_replacement(artboard);
                false
            }
        });
    }

    pub fn add_file_view_model_instance(&mut self, instance: CoreHandle) {
        self.view_model_instances.borrow_mut().push(instance);
    }

    /// Device pixels per layout point, passed to every script VM.
    pub fn set_display_scale(&self, scale: f32) {
        if let Some(vm) = self.scripting_vm.as_ref() {
            vm.set_display_scale(scale);
        }
        // The upstream guest-Wasm VM loop remains deferred under UNIV-3728.
    }

    fn register_scripts(
        file: &RuntimeFileHandle,
        make_vm: Option<&mut dyn FnMut(RuntimeFactoryHandle) -> RuntimeScriptingVmHandle>,
    ) {
        let _ = Self::sync_scripting_assets(file, make_vm);
    }

    /// Synchronize registered scripts and native assets (shaders, images,
    /// fonts, audio, blobs) on `file` with its scripting VM. If `file` has
    /// admitted scripts and no VM yet, invokes `make_vm` to lazily construct
    /// and install one on the file, its artboards, and its script assets.
    pub fn sync_scripting_assets(
        file: &RuntimeFileHandle,
        make_vm: Option<&mut dyn FnMut(RuntimeFactoryHandle) -> RuntimeScriptingVmHandle>,
    ) -> Result<(), String> {
        let require_signed_scripts = file.with_file(|file| file.require_signed_scripts);
        let (assets, mut vm, interpolators, models) = file.with_file(|file| {
            (
                file.file_assets.clone(),
                file.scripting_vm.clone(),
                file.scripted_interpolators.clone(),
                file.view_models.borrow().clone(),
            )
        });
        if require_signed_scripts {
            for asset in &assets {
                asset.with_downcast_mut::<ScriptAsset, _>(|script| {
                    script.set_generator_function_ref(0)
                });
            }
        }
        let scripts: Vec<_> = assets
            .iter()
            .filter(|asset| {
                asset
                    .with_downcast::<ScriptAsset, _>(|script| {
                        !require_signed_scripts
                            || Self::accepts_script(require_signed_scripts, script.verified())
                    })
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        if scripts.is_empty() {
            if let Some(vm) = vm {
                let factory = file.with_file(|file| file.factory.clone());
                vm.with_vm_mut(|vm| {
                    factory.with_factory_mut(|factory| vm.route_to_import_factory(factory))
                });
                if let Err(error) =
                    vm.with_vm_mut(|vm| vm.install_native_file_assets(file.downgrade()))
                {
                    eprintln!("{error}");
                    return Err(error.to_string());
                }
            }
            return Ok(());
        }
        if vm.is_none() {
            if let Some(make_vm) = make_vm {
                let created = make_vm(file.with_file(|file| file.factory.clone()));
                file.with_file_mut(|file| {
                    file.set_scripting_vm(Some(created.clone()));
                });
                vm = Some(created);
            }
        }
        let Some(vm) = vm else {
            return Ok(());
        };
        let factory = file.with_file(|file| file.factory.clone());
        vm.with_vm_mut(|vm| {
            factory.with_factory_mut(|factory| vm.route_to_import_factory(factory))
        });
        if let Err(error) = vm.with_vm_mut(|vm| vm.install_native_file_assets(file.downgrade())) {
            eprintln!("{error}");
            return Err(error.to_string());
        }
        if !vm.with_vm_mut(|vm| vm.initializes_data_global_externally()) {
            let mut definitions = std::collections::BTreeMap::new();
            for model in models {
                let name = model
                    .with_downcast::<ViewModel, _>(|model| model.base.name().to_owned())
                    .expect("File owns ViewModel definitions");
                // initializeLuaData uses C-string keys and preserves the first
                // definition in file order, before the map sorts those keys.
                let name = name.split('\0').next().unwrap_or_default().to_owned();
                definitions.entry(name).or_insert_with(|| {
                    crate::scripting::ScriptViewModel::from_native_file_definition(model, file)
                });
            }
            if let Err(error) = vm.with_vm_mut(|vm| vm.initialize_data_global(definitions)) {
                eprintln!("{error}");
            }
        }

        let owned_modules: Vec<(String, Vec<u8>, CoreHandle, bool, bool, Vec<String>)> = scripts
            .iter()
            .filter_map(|script| {
                script
                    .with_downcast::<ScriptAsset, _>(|script_asset| {
                        if !Self::accepts_script(require_signed_scripts, script_asset.verified()) {
                            return None;
                        }
                        if script_asset.is_script_registered() {
                            return None;
                        }
                        Some((
                            script_asset.module_name(),
                            script_asset.module_bytecode().to_vec(),
                            script.clone(),
                            script_asset.is_module(),
                            script_asset.replace_cached_module(),
                            script_asset
                                .module_details()
                                .missing_dependencies()
                                .into_iter()
                                .collect(),
                        ))
                    })
                    .flatten()
            })
            .collect();
        let mut first_error: Option<String> = None;
        if !owned_modules.is_empty() {
            let mut cleared_modules: Vec<Option<Box<dyn std::any::Any>>> =
                Vec::with_capacity(owned_modules.len());
            for (name, _, _, is_module, replace_cached_module, _) in &owned_modules {
                if *is_module && *replace_cached_module {
                    cleared_modules.push(vm.with_vm_mut(|vm| vm.clear_cached_module(name)));
                } else {
                    cleared_modules.push(None);
                }
            }
            let modules: Vec<_> = owned_modules
                .iter()
                .map(
                    |(name, bytes, _, is_module, _, dependencies)| ScriptAssetRegistration {
                        name,
                        bytecode: bytes,
                        is_protocol: !is_module,
                        missing_dependencies: dependencies.clone(),
                    },
                )
                .collect();
            let results = vm.with_vm_mut(|vm| vm.register_script_assets(&modules));
            assert_eq!(
                results.len(),
                owned_modules.len(),
                "registration returns each asset's result"
            );
            for (((name, _, script, _, _, _), result), previous_module) in owned_modules
                .iter()
                .zip(results)
                .zip(cleared_modules.into_iter())
            {
                if let Some(error) = &result.error {
                    eprintln!("{name}: {error}");
                    if result.blocking_dependency.is_none() && first_error.is_none() {
                        first_error = Some(format!("{name}: {error}"));
                    }
                }
                if !result.completed {
                    if let Some(previous) = previous_module {
                        vm.with_vm_mut(|vm| vm.restore_cached_module(name, previous));
                    }
                }
                script.with_downcast_mut::<ScriptAsset, _>(|script| {
                    for dependency in script.module_details().missing_dependencies() {
                        script
                            .module_details_mut()
                            .clear_missing_dependency(&dependency);
                    }
                    for dependency in result.missing_dependencies {
                        script
                            .module_details_mut()
                            .add_missing_dependency(dependency);
                    }
                    script
                        .module_details_mut()
                        .set_blocking_dependency(result.blocking_dependency);
                    if result.completed {
                        script.registration_complete_native(result.program);
                    }
                });
            }
        }

        for interpolator in interpolators {
            let script = interpolator
                .with(|interpolator| {
                    interpolator
                        .as_scripted_object()
                        .and_then(|interpolator| interpolator.script_asset())
                })
                .flatten();
            if script.is_some() {
                use crate::mechanical_port::source::scripted::scripted_object::{
                    ScriptUpdateRequestHost, ScriptedObject,
                };
                let properties = ScriptedObject::custom_properties(&interpolator);
                let mut host = ScriptUpdateRequestHost::default();
                // File initializes shared interpolators but does not hydrate
                // their inputs here; per-instance clones hydrate later.
                ScriptedObject::initialize_occurrence(&interpolator, &properties, &mut host);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Synchronize a single script asset at `index` on `file` with its
    /// already-attached scripting VM without executing unrelated scripts or
    /// rescanning shaders. Returns a [`SyncedScriptAsset`] containing any
    /// completed utility module name (for [`Self::retry_pending_script_dependents`])
    /// and an optional rollback token if a utility module's cached state was
    /// replaced.
    pub fn sync_script_asset_with_rollback(
        file: &RuntimeFileHandle,
        index: u32,
    ) -> Result<SyncedScriptAsset, String> {
        let (require_signed_scripts, vm, factory, script) = file.with_file(|file| {
            (
                file.require_signed_scripts,
                file.scripting_vm.clone(),
                file.factory.clone(),
                file.file_assets.get(index as usize).cloned(),
            )
        });
        let empty = || SyncedScriptAsset {
            completed_module: None,
            previous_module: None,
        };
        let Some(vm) = vm else {
            return Ok(empty());
        };
        let Some(script) = script else {
            return Ok(empty());
        };
        let Some((name, bytes, is_module, dependencies)) = script
            .with_downcast::<ScriptAsset, _>(|script_asset| {
                if !Self::accepts_script(require_signed_scripts, script_asset.verified()) {
                    return None;
                }
                if script_asset.is_script_registered() {
                    return None;
                }
                Some((
                    script_asset.module_name(),
                    script_asset.module_bytecode().to_vec(),
                    script_asset.is_module(),
                    script_asset
                        .module_details()
                        .missing_dependencies()
                        .into_iter()
                        .collect::<Vec<_>>(),
                ))
            })
            .flatten()
        else {
            return Ok(empty());
        };
        vm.with_vm_mut(|vm| {
            factory.with_factory_mut(|factory| vm.route_to_import_factory(factory))
        });
        let previous_module = if is_module {
            vm.with_vm_mut(|vm| vm.clear_cached_module(&name))
        } else {
            None
        };
        let registration = [ScriptAssetRegistration {
            name: &name,
            bytecode: &bytes,
            is_protocol: !is_module,
            missing_dependencies: dependencies,
        }];
        let mut results = vm.with_vm_mut(|vm| vm.register_script_assets(&registration));
        assert_eq!(results.len(), 1, "registration returns the asset's result");
        let result = results.pop().expect("single script result");
        if let Some(error) = &result.error {
            eprintln!("{name}: {error}");
            if result.blocking_dependency.is_none() {
                if let Some(previous) = previous_module {
                    vm.with_vm_mut(|vm| vm.restore_cached_module(&name, previous));
                }
                return Err(format!("{name}: {error}"));
            }
        }
        if !result.completed {
            if let Some(previous) = previous_module {
                vm.with_vm_mut(|vm| vm.restore_cached_module(&name, previous));
            }
            script.with_downcast_mut::<ScriptAsset, _>(|script| {
                for dependency in script.module_details().missing_dependencies() {
                    script
                        .module_details_mut()
                        .clear_missing_dependency(&dependency);
                }
                for dependency in result.missing_dependencies {
                    script
                        .module_details_mut()
                        .add_missing_dependency(dependency);
                }
                script
                    .module_details_mut()
                    .set_blocking_dependency(result.blocking_dependency);
            });
            return Ok(empty());
        }
        script.with_downcast_mut::<ScriptAsset, _>(|script| {
            for dependency in script.module_details().missing_dependencies() {
                script
                    .module_details_mut()
                    .clear_missing_dependency(&dependency);
            }
            for dependency in result.missing_dependencies {
                script
                    .module_details_mut()
                    .add_missing_dependency(dependency);
            }
            script.registration_complete_native(result.program);
        });
        Ok(SyncedScriptAsset {
            completed_module: is_module.then(|| name.clone()),
            previous_module: previous_module.map(|previous| (name, previous)),
        })
    }

    /// Best-effort retry of pending scripts whose uncaught `blocking_dependency`
    /// waited on `available_module` (and transitively on any utility modules
    /// unlocked by those retries).
    ///
    /// Waiters are indexed strictly by their single uncaught `blocking_dependency`
    /// so arriving modules that were only probed inside `pcall(require, ...)`
    /// never trigger spurious retries (strictly O(N) retries per wave).
    ///
    /// Two-phase draining keeps both replacement freshness and optional-probe
    /// ordering intact:
    /// - Phase 1 (fully ready — no remaining probed dependency is still a
    ///   pending utility module in this file): `ready_replacements` ->
    ///   `ready_replacement_prereqs` -> `ready_modules` -> `ready_protocols`.
    /// - Phase 2 (deferred — unblocked, but still has a `pcall`-probed
    ///   dependency that is a pending utility module in this file): drained
    ///   only after Phase 1 quiesces, promoting immediately back into Phase 1
    ///   if that pending module completes or terminates first.
    pub fn retry_pending_script_dependents(file: &RuntimeFileHandle, available_module: &str) {
        use std::collections::{HashSet, VecDeque};

        let (require_signed_scripts, vm, factory) = file.with_file(|file| {
            (
                file.require_signed_scripts,
                file.scripting_vm.clone(),
                file.factory.clone(),
            )
        });
        let Some(vm) = vm else {
            return;
        };
        vm.with_vm_mut(|vm| {
            factory.with_factory_mut(|factory| vm.route_to_import_factory(factory))
        });

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ReadyPhase {
            Full,
            Deferred,
        }

        /// Priority-ordered queue slot for an unblocked waiter (smaller variant
        /// = higher priority). Storing the active slot on each waiter lets
        /// promotions (`Deferred -> Full` or `Module -> ReplacementPrereq`) push
        /// a higher-priority entry and skip the superseded entry in O(1).
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum ReadySlot {
            ReadyReplacement,
            ReadyReplacementPrereq,
            DeferredReplacementPrereq,
            DeferredReplacement,
            ReadyModule,
            ReadyProtocol,
            DeferredModule,
            DeferredProtocol,
        }

        impl ReadySlot {
            fn phase(self) -> ReadyPhase {
                match self {
                    Self::ReadyReplacement
                    | Self::ReadyReplacementPrereq
                    | Self::ReadyModule
                    | Self::ReadyProtocol => ReadyPhase::Full,
                    Self::DeferredReplacementPrereq
                    | Self::DeferredReplacement
                    | Self::DeferredModule
                    | Self::DeferredProtocol => ReadyPhase::Deferred,
                }
            }
        }

        struct PendingWaiter {
            name: String,
            bytes: Vec<u8>,
            handle: CoreHandle,
            is_module: bool,
            replace_cached_module: bool,
            blocking_dependency: Option<String>,
            remaining_deps: HashSet<String>,
            indexed_probed: HashSet<String>,
            unblocked: bool,
            queued_slot: Option<ReadySlot>,
            done: bool,
        }

        let mut waiters: Vec<PendingWaiter> = Vec::new();
        let mut blocked_by: HashMap<String, Vec<usize>> = HashMap::new();
        let mut probed_by: HashMap<String, Vec<usize>> = HashMap::new();
        let mut module_waiters_by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut pending_module_names: HashMap<String, usize> = HashMap::new();
        let mut replacement_deps: HashSet<String> = HashSet::new();

        file.with_file(|file| {
            for asset in &file.file_assets {
                let Some(waiter) = asset
                    .with_downcast::<ScriptAsset, _>(|script_asset| {
                        if !Self::accepts_script(require_signed_scripts, script_asset.verified())
                            || script_asset.is_script_registered()
                        {
                            return None;
                        }
                        let blocking = script_asset
                            .module_details()
                            .blocking_dependency()
                            .map(str::to_owned)?;
                        let mut remaining_deps =
                            script_asset.module_details().missing_dependencies();
                        remaining_deps.insert(blocking.clone());
                        let indexed_probed = remaining_deps.clone();
                        Some(PendingWaiter {
                            name: script_asset.module_name(),
                            bytes: script_asset.module_bytecode().to_vec(),
                            handle: asset.clone(),
                            is_module: script_asset.is_module(),
                            replace_cached_module: script_asset.replace_cached_module(),
                            blocking_dependency: Some(blocking),
                            remaining_deps,
                            indexed_probed,
                            unblocked: false,
                            queued_slot: None,
                            done: false,
                        })
                    })
                    .flatten()
                else {
                    continue;
                };
                let idx = waiters.len();
                if let Some(blocker) = &waiter.blocking_dependency {
                    blocked_by.entry(blocker.clone()).or_default().push(idx);
                }
                for dep in &waiter.indexed_probed {
                    probed_by.entry(dep.clone()).or_default().push(idx);
                }
                if waiter.is_module {
                    module_waiters_by_name
                        .entry(waiter.name.clone())
                        .or_default()
                        .push(idx);
                    *pending_module_names.entry(waiter.name.clone()).or_default() += 1;
                    if waiter.replace_cached_module {
                        replacement_deps.extend(waiter.remaining_deps.iter().cloned());
                    }
                }
                waiters.push(waiter);
            }
        });
        if waiters.is_empty() {
            return;
        }

        // Expand `replacement_deps` transitively across pending modules in O(N + E)
        // so multi-hop prerequisite chains of a pending cached-module replacement
        // also drain before any replacement or ordinary module runs.
        let mut prereq_bfs: VecDeque<String> = replacement_deps.iter().cloned().collect();
        while let Some(dep_name) = prereq_bfs.pop_front() {
            let Some(indices) = module_waiters_by_name.get(&dep_name) else {
                continue;
            };
            for &idx in indices {
                for transitive in &waiters[idx].remaining_deps {
                    if replacement_deps.insert(transitive.clone()) {
                        prereq_bfs.push_back(transitive.clone());
                    }
                }
            }
        }

        let has_pending_probed_dep =
            |waiter: &PendingWaiter, pending_modules: &HashMap<String, usize>| {
                waiter
                    .remaining_deps
                    .iter()
                    .any(|dep| dep != &waiter.name && pending_modules.contains_key(dep))
            };

        let mut available_queue: VecDeque<String> = VecDeque::new();
        available_queue.push_back(available_module.to_owned());

        #[derive(Default)]
        struct ReadyQueues {
            // Phase 1a: fully-ready cached-module replacements and transitive
            // replacement prerequisites.
            ready_replacements: VecDeque<usize>,
            ready_replacement_prereqs: VecDeque<usize>,
            // Phase 1b: deferred replacement prereqs, then deferred replacements
            // (draining before ordinary modules so `A` never sees stale `B v1`
            // when `B v2`'s probed `D` is permanently blocked).
            deferred_replacement_prereqs: VecDeque<usize>,
            deferred_replacements: VecDeque<usize>,
            // Phase 1c: remaining fully-ready ordinary modules and protocols.
            ready_modules: VecDeque<usize>,
            ready_protocols: VecDeque<usize>,
            // Phase 2: remaining deferred ordinary modules and protocols.
            deferred_modules: VecDeque<usize>,
            deferred_protocols: VecDeque<usize>,
        }

        impl ReadyQueues {
            fn enqueue(
                &mut self,
                waiter: &mut PendingWaiter,
                idx: usize,
                phase: ReadyPhase,
                replacement_deps: &HashSet<String>,
            ) {
                let is_replacement_prereq =
                    waiter.is_module && replacement_deps.contains(&waiter.name);
                let slot = match phase {
                    ReadyPhase::Full => {
                        if waiter.is_module && waiter.replace_cached_module {
                            ReadySlot::ReadyReplacement
                        } else if is_replacement_prereq {
                            ReadySlot::ReadyReplacementPrereq
                        } else if waiter.is_module {
                            ReadySlot::ReadyModule
                        } else {
                            ReadySlot::ReadyProtocol
                        }
                    }
                    ReadyPhase::Deferred => {
                        if waiter.is_module && waiter.replace_cached_module {
                            ReadySlot::DeferredReplacement
                        } else if is_replacement_prereq {
                            ReadySlot::DeferredReplacementPrereq
                        } else if waiter.is_module {
                            ReadySlot::DeferredModule
                        } else {
                            ReadySlot::DeferredProtocol
                        }
                    }
                };
                if waiter.queued_slot.is_some_and(|current| current <= slot) {
                    return;
                }
                waiter.queued_slot = Some(slot);
                match slot {
                    ReadySlot::ReadyReplacement => self.ready_replacements.push_back(idx),
                    ReadySlot::ReadyReplacementPrereq => {
                        self.ready_replacement_prereqs.push_back(idx)
                    }
                    ReadySlot::DeferredReplacementPrereq => {
                        self.deferred_replacement_prereqs.push_back(idx)
                    }
                    ReadySlot::DeferredReplacement => self.deferred_replacements.push_back(idx),
                    ReadySlot::ReadyModule => self.ready_modules.push_back(idx),
                    ReadySlot::ReadyProtocol => self.ready_protocols.push_back(idx),
                    ReadySlot::DeferredModule => self.deferred_modules.push_back(idx),
                    ReadySlot::DeferredProtocol => self.deferred_protocols.push_back(idx),
                }
            }

            fn pop_next(&mut self) -> Option<(usize, ReadySlot)> {
                self.ready_replacements
                    .pop_front()
                    .map(|idx| (idx, ReadySlot::ReadyReplacement))
                    .or_else(|| {
                        self.ready_replacement_prereqs
                            .pop_front()
                            .map(|idx| (idx, ReadySlot::ReadyReplacementPrereq))
                    })
                    .or_else(|| {
                        self.deferred_replacement_prereqs
                            .pop_front()
                            .map(|idx| (idx, ReadySlot::DeferredReplacementPrereq))
                    })
                    .or_else(|| {
                        self.deferred_replacements
                            .pop_front()
                            .map(|idx| (idx, ReadySlot::DeferredReplacement))
                    })
                    .or_else(|| {
                        self.ready_modules
                            .pop_front()
                            .map(|idx| (idx, ReadySlot::ReadyModule))
                    })
                    .or_else(|| {
                        self.ready_protocols
                            .pop_front()
                            .map(|idx| (idx, ReadySlot::ReadyProtocol))
                    })
                    .or_else(|| {
                        self.deferred_modules
                            .pop_front()
                            .map(|idx| (idx, ReadySlot::DeferredModule))
                    })
                    .or_else(|| {
                        self.deferred_protocols
                            .pop_front()
                            .map(|idx| (idx, ReadySlot::DeferredProtocol))
                    })
            }
        }

        let mut queues = ReadyQueues::default();

        let decrement_pending_module =
            |name: &str, pending_modules: &mut HashMap<String, usize>| -> bool {
                let mut became_absent = false;
                if let Some(count) = pending_modules.get_mut(name) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        pending_modules.remove(name);
                        became_absent = true;
                    }
                }
                became_absent
            };

        // Order a batch of waiter indices in iterative DFS post-order over
        // `remaining_deps` so every prerequisite `F` in `batch` is enqueued
        // before any dependent `E` (including diamond DAGs and regardless of
        // BFS discovery or asset registration order).
        let order_dependencies_first = |batch: &[usize],
                                        waiters: &[PendingWaiter],
                                        module_waiters_by_name: &HashMap<String, Vec<usize>>|
         -> Vec<usize> {
            if batch.len() <= 1 {
                return batch.to_vec();
            }
            let member: HashSet<usize> = batch.iter().copied().collect();
            let mut visited: HashSet<usize> = HashSet::with_capacity(batch.len());
            let mut ordered: Vec<usize> = Vec::with_capacity(batch.len());
            for &root in batch {
                if visited.contains(&root) {
                    continue;
                }
                let mut stack: Vec<(usize, bool)> = vec![(root, false)];
                while let Some((node, expanded)) = stack.pop() {
                    if expanded {
                        ordered.push(node);
                        continue;
                    }
                    if !visited.insert(node) {
                        continue;
                    }
                    stack.push((node, true));
                    for dep in &waiters[node].remaining_deps {
                        let Some(dep_indices) = module_waiters_by_name.get(dep) else {
                            continue;
                        };
                        for &dep_idx in dep_indices {
                            if member.contains(&dep_idx) && !visited.contains(&dep_idx) {
                                stack.push((dep_idx, false));
                            }
                        }
                    }
                }
            }
            ordered
        };

        loop {
            let mut newly_deferred: Vec<usize> = Vec::new();
            while let Some(avail) = available_queue.pop_front() {
                if let Some(indices) = probed_by.remove(&avail) {
                    for idx in indices {
                        let waiter = &mut waiters[idx];
                        waiter.indexed_probed.remove(&avail);
                        if waiter.done || !waiter.remaining_deps.remove(&avail) {
                            continue;
                        }
                        waiter.handle.with_downcast_mut::<ScriptAsset, _>(|script| {
                            script.module_details_mut().clear_missing_dependency(&avail);
                        });
                        if waiter.unblocked
                            && waiter.queued_slot.map(ReadySlot::phase)
                                == Some(ReadyPhase::Deferred)
                            && !has_pending_probed_dep(waiter, &pending_module_names)
                        {
                            queues.enqueue(waiter, idx, ReadyPhase::Full, &replacement_deps);
                        }
                    }
                }
                if let Some(indices) = blocked_by.remove(&avail) {
                    for idx in indices {
                        let waiter = &mut waiters[idx];
                        if waiter.done
                            || waiter.blocking_dependency.as_deref() != Some(avail.as_str())
                        {
                            continue;
                        }
                        waiter.blocking_dependency = None;
                        waiter.unblocked = true;
                        waiter.remaining_deps.remove(&avail);
                        waiter.handle.with_downcast_mut::<ScriptAsset, _>(|script| {
                            script.module_details_mut().clear_missing_dependency(&avail);
                            script.module_details_mut().set_blocking_dependency(None);
                        });
                        if has_pending_probed_dep(waiter, &pending_module_names) {
                            newly_deferred.push(idx);
                        } else {
                            queues.enqueue(waiter, idx, ReadyPhase::Full, &replacement_deps);
                        }
                    }
                }
            }
            if !newly_deferred.is_empty() {
                for idx in
                    order_dependencies_first(&newly_deferred, &waiters, &module_waiters_by_name)
                {
                    if waiters[idx].done || !waiters[idx].unblocked {
                        continue;
                    }
                    let phase = if has_pending_probed_dep(&waiters[idx], &pending_module_names) {
                        ReadyPhase::Deferred
                    } else {
                        ReadyPhase::Full
                    };
                    queues.enqueue(&mut waiters[idx], idx, phase, &replacement_deps);
                }
            }

            let Some((idx, expected_slot)) = queues.pop_next() else {
                break;
            };
            let waiter = &mut waiters[idx];
            if waiter.done || waiter.queued_slot != Some(expected_slot) {
                continue;
            }
            waiter.queued_slot = None;
            waiter.unblocked = false;
            let previous_module = if waiter.is_module && waiter.replace_cached_module {
                vm.with_vm_mut(|vm| vm.clear_cached_module(&waiter.name))
            } else {
                None
            };
            let registration = [ScriptAssetRegistration {
                name: &waiter.name,
                bytecode: &waiter.bytes,
                is_protocol: !waiter.is_module,
                missing_dependencies: Vec::new(),
            }];
            let mut results = vm.with_vm_mut(|vm| vm.register_script_assets(&registration));
            assert_eq!(
                results.len(),
                1,
                "registration returns each pending dependent's result"
            );
            let dep_result = results.pop().expect("single waiter result");
            if let Some(error) = &dep_result.error {
                eprintln!("{}: {error}", waiter.name);
            }
            if dep_result.completed {
                waiter.done = true;
                waiter.replace_cached_module = false;
                let completed_name = waiter.is_module.then(|| waiter.name.clone());
                waiter.handle.with_downcast_mut::<ScriptAsset, _>(|script| {
                    for dependency in script.module_details().missing_dependencies() {
                        script
                            .module_details_mut()
                            .clear_missing_dependency(&dependency);
                    }
                    script.registration_complete_native(dep_result.program);
                });
                if let Some(module_name) = completed_name {
                    decrement_pending_module(&module_name, &mut pending_module_names);
                    available_queue.push_back(module_name);
                }
            } else {
                if let Some(previous) = previous_module {
                    vm.with_vm_mut(|vm| vm.restore_cached_module(&waiter.name, previous));
                }
                let new_blocking = dep_result.blocking_dependency;
                let mut new_deps: HashSet<String> =
                    dep_result.missing_dependencies.into_iter().collect();
                if let Some(blocker) = &new_blocking {
                    new_deps.insert(blocker.clone());
                }
                waiter.handle.with_downcast_mut::<ScriptAsset, _>(|script| {
                    for dependency in script.module_details().missing_dependencies() {
                        script
                            .module_details_mut()
                            .clear_missing_dependency(&dependency);
                    }
                    for dependency in &new_deps {
                        script
                            .module_details_mut()
                            .add_missing_dependency(dependency.clone());
                    }
                    script
                        .module_details_mut()
                        .set_blocking_dependency(new_blocking.clone());
                });
                if let Some(blocker) = new_blocking {
                    waiter.blocking_dependency = Some(blocker.clone());
                    blocked_by.entry(blocker).or_default().push(idx);
                    waiter.remaining_deps = new_deps;
                    let expand_prereqs = waiter.is_module
                        && (waiter.replace_cached_module
                            || replacement_deps.contains(&waiter.name));
                    for dep in &waiter.remaining_deps {
                        if waiter.indexed_probed.insert(dep.clone()) {
                            probed_by.entry(dep.clone()).or_default().push(idx);
                        }
                    }
                    if expand_prereqs {
                        let mut bfs: VecDeque<String> = VecDeque::new();
                        let mut newly_promoted: Vec<usize> = Vec::new();
                        let mut seen_promoted: HashSet<usize> = HashSet::new();
                        for dep in &waiters[idx].remaining_deps {
                            if replacement_deps.insert(dep.clone()) {
                                bfs.push_back(dep.clone());
                            }
                        }
                        while let Some(dep_name) = bfs.pop_front() {
                            if let Some(indices) = module_waiters_by_name.get(&dep_name) {
                                for &other_idx in indices {
                                    if waiters[other_idx].queued_slot.is_some()
                                        && !waiters[other_idx].done
                                        && seen_promoted.insert(other_idx)
                                    {
                                        newly_promoted.push(other_idx);
                                    }
                                    for transitive in &waiters[other_idx].remaining_deps {
                                        if replacement_deps.insert(transitive.clone()) {
                                            bfs.push_back(transitive.clone());
                                        }
                                    }
                                }
                            }
                        }
                        // Enqueue promoted waiters in dependency-first (DFS
                        // post-order) order so transitive deferred prereqs `F`
                        // run before dependents `E` instead of parent-first BFS
                        // order reversing them.
                        for promoted_idx in order_dependencies_first(
                            &newly_promoted,
                            &waiters,
                            &module_waiters_by_name,
                        ) {
                            if let Some(current_slot) = waiters[promoted_idx].queued_slot
                                && !waiters[promoted_idx].done
                            {
                                queues.enqueue(
                                    &mut waiters[promoted_idx],
                                    promoted_idx,
                                    current_slot.phase(),
                                    &replacement_deps,
                                );
                            }
                        }
                    }
                } else {
                    waiter.done = true;
                    let terminated_module = waiter.is_module.then(|| waiter.name.clone());
                    if let Some(module_name) = terminated_module
                        && decrement_pending_module(&module_name, &mut pending_module_names)
                        && let Some(indices) = probed_by.get(&module_name)
                    {
                        for &other_idx in indices {
                            let other = &mut waiters[other_idx];
                            if !other.done
                                && other.unblocked
                                && other.queued_slot.map(ReadySlot::phase)
                                    == Some(ReadyPhase::Deferred)
                                && !has_pending_probed_dep(other, &pending_module_names)
                            {
                                queues.enqueue(
                                    other,
                                    other_idx,
                                    ReadyPhase::Full,
                                    &replacement_deps,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// Synchronize a single script asset at `index` on `file` with its
    /// already-attached scripting VM, then retry any pending dependents
    /// unlocked if it was a utility module.
    pub fn sync_script_asset(file: &RuntimeFileHandle, index: u32) -> Result<(), String> {
        let synced = Self::sync_script_asset_with_rollback(file, index)?;
        if let Some(module_name) = synced.completed_module {
            Self::retry_pending_script_dependents(file, &module_name);
        }
        Ok(())
    }

    pub fn set_scripting_vm(&mut self, vm: Option<RuntimeScriptingVmHandle>) {
        #[cfg(feature = "tools")]
        if let Some(previous) = self.scripting_vm.as_ref() {
            previous.dispose_orphan_scripted_properties(false);
        }
        self.scripting_vm = vm.clone();
        for artboard in &self.artboards {
            artboard
                .with_downcast_mut::<Artboard, _>(|artboard| artboard.set_scripting_vm(vm.clone()));
        }
        for asset in &self.file_assets {
            asset.with_downcast_mut::<ScriptAsset, _>(|script| script.set_scripting_vm(vm.clone()));
        }
    }

    pub fn accepts_script(require_signed_scripts: bool, verified: bool) -> bool {
        if require_signed_scripts {
            !cfg!(feature = "test-script-signature") && verified
        } else {
            cfg!(feature = "tools") || verified
        }
    }

    fn cleanup_scripting_vm(&mut self) {
        #[cfg(feature = "tools")]
        if let Some(previous) = self.scripting_vm.as_ref() {
            previous.dispose_orphan_scripted_properties(false);
        }
        self.scripting_vm = None;
    }

    pub fn scripting_vm(&self) -> Option<RuntimeScriptingVmHandle> {
        self.scripting_vm.clone()
    }

    #[cfg(feature = "tools")]
    pub fn clear_scripting_vm(&mut self) {
        self.cleanup_scripting_vm();
    }

    #[cfg(feature = "tools")]
    pub fn has_vm(&self) -> bool {
        self.scripting_vm.is_some()
    }

    pub fn artboard_named_source(&self, name: &str) -> Option<CoreHandle> {
        self.artboards
            .iter()
            .find(|artboard| {
                artboard
                    .with_downcast::<Artboard, _>(|artboard| artboard.base.name() == name)
                    .unwrap_or(false)
            })
            .cloned()
    }

    pub fn artboard(&self) -> Option<CoreHandle> {
        self.artboards.first().cloned()
    }

    pub fn artboard_handle(&self, index: usize) -> Option<CoreHandle> {
        self.artboards.get(index).cloned()
    }

    pub fn artboard_at_source(&self, index: usize) -> Option<CoreHandle> {
        self.artboard_handle(index)
    }

    pub fn artboard_name_at(&self, index: usize) -> String {
        self.artboard_at_source(index)
            .and_then(|artboard| {
                artboard.with_downcast::<Artboard, _>(|artboard| artboard.base.name().to_owned())
            })
            .unwrap_or_default()
    }

    fn instance_artboard(
        &self,
        artboard: Option<CoreHandle>,
    ) -> Option<RuntimeArtboardInstanceHandle> {
        let source = artboard?;
        let instance = Artboard::instance_from_handle(&source)?;
        instance.with_artboard_mut(|instance| {
            instance.set_scripting_vm(self.scripting_vm.clone());
            instance.set_file(Some(self.self_handle.clone()));
        });
        // Root instances own the manager for their entire focus tree, before
        // any state machine is created. Nested instances adopt this manager.
        instance.build_focus_tree(Some(instance.ensure_focus_manager()), None);
        Some(instance)
    }

    pub fn artboard_default(&self) -> Option<RuntimeArtboardInstanceHandle> {
        let source = self.artboard()?;
        self.instance_artboard(Some(source))
    }

    pub fn artboard_at(&self, index: usize) -> Option<RuntimeArtboardInstanceHandle> {
        let source = self.artboard_at_source(index)?;
        self.instance_artboard(Some(source))
    }

    pub fn artboard_named(&self, name: &str) -> Option<RuntimeArtboardInstanceHandle> {
        let source = self.artboard_named_source(name)?;
        self.instance_artboard(Some(source))
    }

    pub fn bindable_artboard_named(&self, name: &str) -> Option<RuntimeBindableArtboardHandle> {
        let source = self.artboard_named_source(name)?;
        let artboard = self.instance_artboard(Some(source.clone()))?;
        Some(RuntimeBindableArtboardHandle::new(
            Some(self.self_handle.clone()),
            artboard,
            Some(source),
        ))
    }

    pub fn bindable_artboard_default(&self) -> Option<RuntimeBindableArtboardHandle> {
        let source = self.artboard()?;
        let artboard = self.instance_artboard(Some(source.clone()))?;
        Some(RuntimeBindableArtboardHandle::new(
            Some(self.self_handle.clone()),
            artboard,
            Some(source),
        ))
    }

    pub fn internal_bindable_artboard_from_artboard(
        &self,
        source: Option<CoreHandle>,
    ) -> Option<RuntimeBindableArtboardHandle> {
        let source = source?;
        let artboard = Artboard::instance_from_handle(&source)?;
        Some(RuntimeBindableArtboardHandle::new(
            None,
            artboard,
            Some(source),
        ))
    }

    pub fn complete_view_model_instance(&self, instance: &CoreHandle) {
        self.complete_view_model_instance_with_map(instance, &mut HashMap::new(), 1);
    }

    fn complete_view_model_instance_with_map(
        &self,
        instance: &CoreHandle,
        instances: &mut HashMap<CoreHandle, Option<CoreHandle>>,
        depth: usize,
    ) {
        let nest = depth < 256;
        let Some((view_model_id, values)) = instance
            .with(|instance| {
                let instance = instance.as_view_model_instance()?;
                Some((
                    instance.base.view_model_id() as usize,
                    instance.property_values().to_vec(),
                ))
            })
            .flatten()
        else {
            return;
        };
        let Some(view_model) = self.view_model_handle(view_model_id) else {
            return;
        };

        for value in values {
            let nested_index = value
                .with(|value| {
                    value
                        .as_view_model_instance_view_model()
                        .map(|nested| nested.base.property_value())
                })
                .flatten();
            if let Some(nested_index) = nested_index {
                let property = Self::view_model_property_for(&view_model, &value);
                let reference_id = property.and_then(|property| property.with_downcast::<crate::mechanical_port::source::viewmodel::viewmodel_property_viewmodel::ViewModelPropertyViewModel, _>(|property| property.base.view_model_reference_id()));
                if let Some(reference_id) = reference_id {
                    let referenced_model = self.view_model_handle(reference_id as usize);
                    value.with_mut(|value| {
                        value
                            .as_view_model_instance_view_model_mut()
                            .expect("nested VMI value")
                            .set_parent_view_model_instance(Some(instance.clone()));
                    });
                    let source = referenced_model.and_then(|model| {
                        model
                            .with_downcast::<ViewModel, _>(|model| {
                                model.instance_at(nested_index as usize)
                            })
                            .flatten()
                    });
                    if let Some(source) = source.filter(|_| nest) {
                        let copied =
                            self.copy_view_model_instance_with_map(&source, instances, depth + 1);
                        value.with_mut(|value| {
                            value
                                .as_view_model_instance_view_model_mut()
                                .expect("nested VMI value")
                                .set_reference_view_model_instance(copied);
                        });
                    }
                }
            } else {
                let items = value
                    .with_mut(|value| {
                        let list = value.as_view_model_instance_list_mut()?;
                        list.set_parent_view_model_instance(Some(instance.clone()));
                        Some(list.list_items().to_vec())
                    })
                    .flatten();
                for item in items.into_iter().flatten() {
                    let ids = item
                        .with(|item| {
                            let item = item.as_view_model_instance_list_item()?;
                            Some((
                                item.base.view_model_id() as usize,
                                item.base.view_model_instance_id() as usize,
                            ))
                        })
                        .flatten();
                    let Some((model_id, source_id)) = ids else {
                        continue;
                    };
                    let source = self.view_model_handle(model_id).and_then(|model| {
                        model
                            .with(|model| {
                                model
                                    .as_view_model()
                                    .and_then(|model| model.instance_at(source_id))
                            })
                            .flatten()
                    });
                    let Some(source) = source.filter(|_| nest) else {
                        continue;
                    };
                    let copied =
                        self.copy_view_model_instance_with_map(&source, instances, depth + 1);
                    item.with_mut(|item| {
                        if let Some(item) = item.as_view_model_instance_list_item_mut() {
                            item.set_view_model_instance(copied);
                        }
                    });
                }
            }
            let property = Self::view_model_property_for(&view_model, &value);
            value.with_mut(|value| {
                value
                    .as_view_model_instance_value_mut()
                    .expect("VMI property value")
                    .set_view_model_property(property);
            });
        }
    }

    fn view_model_property_for(model: &CoreHandle, value: &CoreHandle) -> Option<CoreHandle> {
        let property_id = value
            .with(|value| {
                value
                    .as_view_model_instance_value()
                    .expect("VMI property value")
                    .base
                    .view_model_property_id() as usize
            })
            .expect("live VMI property value");
        model
            .with_downcast::<ViewModel, _>(|model| model.property_at(property_id))
            .flatten()
    }

    pub fn complete_view_model_properties(&self, instance: &CoreHandle) {
        Self::complete_view_model_properties_in(&self.view_models, instance);
    }

    fn complete_view_model_properties_in(
        models: &Rc<RefCell<Vec<CoreHandle>>>,
        instance: &CoreHandle,
    ) {
        Self::complete_view_model_properties_visited(models, instance, &mut HashSet::new(), 1);
    }

    fn complete_view_model_properties_visited(
        models: &Rc<RefCell<Vec<CoreHandle>>>,
        instance: &CoreHandle,
        visited: &mut HashSet<CoreHandle>,
        depth: usize,
    ) {
        // Visit each authored instance once, including diamonds and cycles.
        if depth > 256 || !visited.insert(instance.clone()) {
            return;
        }
        let Some((model_id, values)) = instance.with_downcast::<ViewModelInstance, _>(|instance| {
            (
                instance.base.view_model_id() as usize,
                instance.property_values().to_vec(),
            )
        }) else {
            return;
        };
        let Some(model) = models.borrow().get(model_id).cloned() else {
            return;
        };
        for value in values {
            let nested_index = value
                .with(|value| {
                    value
                        .as_view_model_instance_view_model()
                        .map(|value| value.base.property_value())
                })
                .flatten();
            if let Some(nested_index) = nested_index {
                let property = Self::view_model_property_for(&model, &value);
                if let Some(reference_id) = property.and_then(|property| property.with_downcast::<crate::mechanical_port::source::viewmodel::viewmodel_property_viewmodel::ViewModelPropertyViewModel, _>(|property| property.base.view_model_reference_id())) {
                    let referenced_model = models.borrow().get(reference_id as usize).cloned();
                    let referenced = referenced_model.and_then(|model| model.with_downcast::<ViewModel, _>(|model| {
                        model.instance_at(nested_index as usize)
                    }).flatten());
                    if let Some(referenced) = referenced {
                        Self::complete_view_model_properties_visited(models, &referenced, visited, depth + 1);
                    }
                }
            } else if let Some(items) = value
                .with(|value| {
                    value
                        .as_view_model_instance_list()
                        .map(|list| list.list_items().to_vec())
                })
                .flatten()
            {
                for item in items {
                    let (model_id, instance_id) = item
                        .with(|item| {
                            let item = item
                                .as_view_model_instance_list_item()
                                .expect("VMI list item");
                            (
                                item.base.view_model_id() as usize,
                                item.base.view_model_instance_id() as usize,
                            )
                        })
                        .expect("live VMI list item");
                    let Some(model) = models.borrow().get(model_id).cloned() else {
                        continue;
                    };
                    let referenced = model
                        .with_downcast::<ViewModel, _>(|model| model.instance_at(instance_id))
                        .flatten();
                    if let Some(referenced) = referenced {
                        Self::complete_view_model_properties_visited(
                            models,
                            &referenced,
                            visited,
                            depth + 1,
                        );
                    }
                }
            }
            // Source binds this property's metadata after walking its nested
            // values. This operation never clones instances or installs refs.
            let property = Self::view_model_property_for(&model, &value);
            value.with_mut(|value| {
                value
                    .as_view_model_instance_value_mut()
                    .expect("VMI property value")
                    .set_view_model_property(property);
            });
        }
    }

    /// Copy and complete a graph with the root registered in the same memo as
    /// its descendants. Active back-edges become null; completed copies share.
    pub fn copy_view_model_instance(&self, instance: Option<&CoreHandle>) -> Option<CoreHandle> {
        self.copy_view_model_instance_with_map(instance?, &mut HashMap::new(), 1)
    }

    fn copy_view_model_instance_with_map(
        &self,
        instance: &CoreHandle,
        instances: &mut HashMap<CoreHandle, Option<CoreHandle>>,
        depth: usize,
    ) -> Option<CoreHandle> {
        if let Some(copied) = instances.get(instance) {
            return copied.clone();
        }
        let copied = ViewModelInstance::clone_instance(instance)?;
        // Do not install the copy itself until completion: even though arena
        // handles are weak, upstream intentionally drops an active back-edge.
        instances.insert(instance.clone(), None);
        #[cfg(feature = "tools")]
        self.register_view_model_instance(copied.clone());
        self.complete_view_model_instance_with_map(&copied, instances, depth);
        instances.insert(instance.clone(), Some(copied.clone()));
        Some(copied)
    }

    pub fn create_view_model_instance_for_name(&self, model_name: &str) -> Option<CoreHandle> {
        self.create_view_model_instance(self.view_model_named(model_name)?)
    }

    pub fn create_view_model_instance_named(
        &self,
        model_name: &str,
        instance_name: &str,
    ) -> Option<CoreHandle> {
        let model = self.view_model_named(model_name)?;
        let source = model
            .with(|model| {
                model
                    .as_view_model()
                    .and_then(|model| model.instance_named(instance_name))
            })
            .flatten()?;
        self.copy_view_model_instance(Some(&source))
    }

    pub fn create_view_model_instance_at(
        &self,
        model_index: usize,
        instance_index: usize,
    ) -> Option<CoreHandle> {
        let model = self.view_model_handle(model_index)?;
        let source = model
            .with(|model| {
                model
                    .as_view_model()
                    .and_then(|model| model.instance_at(instance_index))
            })
            .flatten()?;
        self.copy_view_model_instance(Some(&source))
    }

    fn find_view_model_id(&self, search: &CoreHandle) -> u32 {
        let models = self.view_models.borrow();
        models
            .iter()
            .position(|model| model == search)
            .unwrap_or(models.len()) as u32
    }

    #[cfg(feature = "tools")]
    pub fn set_view_model_instance_registrar(
        &mut self,
        registrar: Option<ViewModelInstanceRegistrarHandle>,
    ) {
        self.view_model_instance_registrar = registrar;
    }

    /// The registrar last installed on this file. The host may retain this
    /// handle, clear the file's registration, then release its own owner.
    #[cfg(feature = "tools")]
    pub fn view_model_instance_registrar(&self) -> Option<ViewModelInstanceRegistrarHandle> {
        self.view_model_instance_registrar.clone()
    }

    #[cfg(feature = "tools")]
    pub fn register_view_model_instance(&self, instance: CoreHandle) {
        if let Some(registrar) = &self.view_model_instance_registrar {
            registrar.with_mut(|registrar| registrar.register_instance(instance));
        }
    }

    #[cfg(feature = "tools")]
    pub fn contains_view_model_instance(&self, instance: &CoreHandle) -> bool {
        self.view_model_instance_registrar
            .as_ref()
            .is_some_and(|registrar| registrar.with_mut(|registrar| registrar.contains(instance)))
    }

    #[cfg(feature = "tools")]
    pub fn clear_runtime_view_model_instances(&mut self) {
        if let Some(registrar) = &self.view_model_instance_registrar {
            registrar.with_mut(|registrar| registrar.clear());
        }
    }

    pub fn create_view_model_instance(&self, view_model: CoreHandle) -> Option<CoreHandle> {
        self.create_bounded_view_model_instance(view_model, 100_000)
    }

    pub fn create_bounded_view_model_instance(
        &self,
        view_model: CoreHandle,
        max_instances: usize,
    ) -> Option<CoreHandle> {
        let mut remaining = max_instances;
        self.create_view_model_instance_recursive(view_model, &mut Vec::new(), &mut remaining)
    }

    fn create_view_model_instance_recursive(
        &self,
        view_model: CoreHandle,
        creating: &mut Vec<CoreHandle>,
        budget: &mut usize,
    ) -> Option<CoreHandle> {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        let instance = self.core_arena.insert(ViewModelInstance::default());
        let view_model_id = self.find_view_model_id(&view_model);
        CoreRegistry::set_uint_handle(
            &instance,
            crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_base::ViewModelInstanceBase::VIEW_MODEL_ID_PROPERTY_KEY as i32,
            view_model_id,
        );
        instance.with_downcast_mut::<ViewModelInstance, _>(|instance| {
            instance.view_model(Some(view_model.clone()));
        });
        let property_count =
            view_model.with_downcast::<ViewModel, _>(|model| model.properties().len())?;
        instance.with_downcast_mut::<ViewModelInstance, _>(|instance| {
            instance.reserve_values(property_count)
        });
        for property_id in 0..property_count {
            let property = view_model
                .with_downcast::<ViewModel, _>(|model| model.properties()[property_id].clone())?;
            let property_type = property.core_type()?;
            let value_type =
                match property_type {
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_string_base::ViewModelPropertyStringBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_string_base::ViewModelInstanceStringBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_number_base::ViewModelPropertyNumberBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_number_base::ViewModelInstanceNumberBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_boolean_base::ViewModelPropertyBooleanBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_boolean_base::ViewModelInstanceBooleanBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_color_base::ViewModelPropertyColorBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_color_base::ViewModelInstanceColorBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_list_base::ViewModelPropertyListBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_list_base::ViewModelInstanceListBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_enum_system_base::ViewModelPropertyEnumSystemBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::viewmodel::viewmodel_property_enum_custom_base::ViewModelPropertyEnumCustomBase::TYPE_KEY
                    | crate::mechanical_port::source::generated::viewmodel::viewmodel_property_enum_base::ViewModelPropertyEnumBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_enum_base::ViewModelInstanceEnumBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_trigger_base::ViewModelPropertyTriggerBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_trigger_base::ViewModelInstanceTriggerBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_viewmodel_base::ViewModelPropertyViewModelBase::TYPE_KEY => {
                        crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_viewmodel_base::ViewModelInstanceViewModelBase::TYPE_KEY
                    }
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_asset_image_base::ViewModelPropertyAssetImageBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_asset_image_base::ViewModelInstanceAssetImageBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_asset_font_base::ViewModelPropertyAssetFontBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_asset_font_base::ViewModelInstanceAssetFontBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_asset_blob_base::ViewModelPropertyAssetBlobBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_asset_blob_base::ViewModelInstanceAssetBlobBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_symbol_list_index_base::ViewModelPropertySymbolListIndexBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_symbol_list_index_base::ViewModelInstanceSymbolListIndexBase::TYPE_KEY,
                    crate::mechanical_port::source::generated::viewmodel::viewmodel_property_artboard_base::ViewModelPropertyArtboardBase::TYPE_KEY => crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_artboard_base::ViewModelInstanceArtboardBase::TYPE_KEY,
                    _ => {
                        eprintln!("Missing view model property type");
                        continue;
                    }
                };
            let value = self
                .core_arena
                .insert_boxed(CoreRegistry::make_core_box(value_type as i32)?);
            value.with_mut(|value| {
                if let Some(list) = value.as_view_model_instance_list_mut() {
                    list.set_parent_view_model_instance(Some(instance.clone()));
                }
            });
            if value
                .with(|value| value.as_view_model_instance_view_model().is_some())
                .unwrap_or(false)
            {
                let reference_id = property.with_downcast::<crate::mechanical_port::source::viewmodel::viewmodel_property_viewmodel::ViewModelPropertyViewModel, _>(|property| property.base.view_model_reference_id());
                let nested = reference_id
                    .and_then(|id| self.view_model_handle(id as usize))
                    .and_then(|model| {
                        if creating.len() + 1 >= 256
                            || model == view_model
                            || creating.contains(&model)
                        {
                            None
                        } else {
                            creating.push(view_model.clone());
                            let nested =
                                self.create_view_model_instance_recursive(model, creating, budget);
                            creating.pop();
                            nested
                        }
                    });
                if let Some(nested) = nested {
                    value.with_mut(|value| {
                        if let Some(value) = value.as_view_model_instance_view_model_mut() {
                            value.set_parent_view_model_instance(Some(instance.clone()));
                            value.set_reference_view_model_instance(Some(nested));
                        }
                    });
                }
            }
            value.with_mut(|value| {
                if let Some(value) = value.as_view_model_instance_value_mut() {
                    value.set_view_model_property(property.clone());
                }
            });
            CoreRegistry::set_uint_handle(
                &value,
                crate::mechanical_port::source::generated::viewmodel::viewmodel_instance_value_base::ViewModelInstanceValueBase::VIEW_MODEL_PROPERTY_ID_PROPERTY_KEY as i32,
                property_id as u32,
            );
            instance
                .with_downcast_mut::<ViewModelInstance, _>(|instance| instance.append_value(value));
        }
        #[cfg(feature = "tools")]
        self.register_view_model_instance(instance.clone());
        Some(instance)
    }

    pub fn create_view_model_instance_for_artboard(
        &self,
        artboard: CoreHandle,
    ) -> Option<CoreHandle> {
        let id = artboard
            .with_downcast::<Artboard, _>(|artboard| artboard.base.view_model_id() as usize)?;
        self.create_view_model_instance(self.view_model_handle(id)?)
    }

    pub fn create_default_view_model_instance_for_artboard(
        &self,
        artboard: CoreHandle,
    ) -> Option<CoreHandle> {
        let id = artboard
            .with_downcast::<Artboard, _>(|artboard| artboard.base.view_model_id() as usize)?;
        self.create_default_view_model_instance(self.view_model_handle(id)?)
    }

    pub fn create_default_view_model_instance(&self, view_model: CoreHandle) -> Option<CoreHandle> {
        let source = view_model.with_downcast::<ViewModel, _>(ViewModel::default_instance)?;
        if let Some(source) = source {
            return self.copy_view_model_instance(Some(&source));
        }
        self.create_view_model_instance(view_model)
    }

    pub fn view_model_instance_list_item(&mut self, instance: CoreHandle) -> Option<CoreHandle> {
        let view_model_id = instance
            .with_downcast::<ViewModelInstance, _>(|instance| instance.base.view_model_id())?;
        let artboard = self
            .artboards
            .iter()
            .find(|artboard| {
                artboard
                    .with_downcast::<Artboard, _>(|artboard| {
                        artboard.base.view_model_id() == view_model_id
                    })
                    .unwrap_or(false)
            })?
            .clone();
        Some(self.view_model_instance_list_item_for_artboard(instance, artboard))
    }

    pub fn view_model_instance_list_item_for_artboard(
        &mut self,
        instance: CoreHandle,
        artboard: CoreHandle,
    ) -> CoreHandle {
        let item = self.core_arena.insert(
            crate::mechanical_port::source::viewmodel::viewmodel_instance_list_item::ViewModelInstanceListItem::default(),
        );
        item.with_mut(|item| {
            if let Some(item) = item.as_view_model_instance_list_item_mut() {
                item.set_view_model_instance(Some(instance));
                item.set_artboard(Some(artboard));
            }
        });
        item
    }

    pub fn view_model_named(&self, name: &str) -> Option<CoreHandle> {
        self.view_models
            .borrow()
            .iter()
            .find(|model| {
                model
                    .with_downcast::<ViewModel, _>(|model| model.base.name() == name)
                    .unwrap_or(false)
            })
            .cloned()
    }

    pub fn view_model_handle(&self, index: usize) -> Option<CoreHandle> {
        self.view_models.borrow().get(index).cloned()
    }

    pub fn view_model(&self, index: usize) -> Option<CoreHandle> {
        self.view_model_handle(index)
    }

    pub fn view_model_id(&self, name: &str) -> u32 {
        let models = self.view_models.borrow();
        models
            .iter()
            .position(|model| {
                model
                    .with_downcast::<ViewModel, _>(|model| model.base.name() == name)
                    .unwrap_or(false)
            })
            .unwrap_or(models.len()) as u32
    }

    pub fn global_view_models(&self) -> Vec<CoreHandle> {
        self.view_models
            .borrow()
            .iter()
            .cloned()
            .filter(|model| {
                model
                    .with_downcast::<ViewModel, _>(|model| {
                        model.base.view_model_type() == ViewModelType::Global as u32
                    })
                    .unwrap_or(false)
            })
            .collect()
    }

    pub fn global_view_model_names(&self) -> Vec<String> {
        self.global_view_models()
            .iter()
            .filter_map(|model| {
                model.with_downcast::<ViewModel, _>(|model| model.base.name().to_owned())
            })
            .collect()
    }

    pub fn view_model_by_index(&self, index: usize) -> Option<RuntimeViewModelHandle> {
        if let Some(model) = self.view_model_handle(index) {
            return self.create_view_model_runtime(model);
        }
        eprintln!(
            "Could not find View Model. Index {} is out of range.",
            index
        );
        None
    }

    pub fn view_model_by_name(&self, name: &str) -> Option<RuntimeViewModelHandle> {
        for model in self.view_models.borrow().iter() {
            let matches = model
                .with_downcast::<ViewModel, _>(|model| model.base.name() == name)
                .unwrap_or(false);
            if matches {
                return self.create_view_model_runtime(model.clone());
            }
        }
        eprintln!("Could not find View Model named {}.", name);
        None
    }

    pub fn default_artboard_view_model(
        &self,
        artboard: Option<CoreHandle>,
    ) -> Option<RuntimeViewModelHandle> {
        let artboard = artboard?;
        let (id, artboard_name) = artboard.with_downcast::<Artboard, _>(|artboard| {
            (
                artboard.base.view_model_id() as usize,
                artboard.base.name().to_owned(),
            )
        })?;
        if let Some(model) = self.view_model_handle(id) {
            return self.create_view_model_runtime(model);
        }
        eprintln!(
            "Could not find a View Model linked to Artboard {}.",
            artboard_name
        );
        None
    }

    fn create_view_model_runtime(&self, model: CoreHandle) -> Option<RuntimeViewModelHandle> {
        RuntimeViewModelHandle::new(model, self.self_handle.clone())
    }

    pub fn assets(&self) -> &[CoreHandle] {
        &self.file_assets
    }

    fn push_file_asset(&mut self, asset: CoreHandle) -> u32 {
        use crate::mechanical_port::source::generated::assets::asset_base::AssetBase;
        let index = u32::try_from(self.file_assets.len()).expect("file asset index fits u32");
        if let (Some(core_type), Some(name)) = (
            asset.core_type(),
            CoreRegistry::get_string_handle(&asset, i32::from(AssetBase::NAME_PROPERTY_KEY)),
        ) {
            self.asset_name_index
                .borrow_mut()
                .insert(index, core_type, &name, &asset);
            let weak_index = Rc::downgrade(&self.asset_name_index);
            asset.with_mut(|object| {
                if let Some(file_asset) = object.as_file_asset_mut() {
                    file_asset
                        .file_asset_base_mut()
                        .base
                        .base
                        .base
                        .set_name_index_hook(weak_index, index, core_type);
                }
            });
        }
        self.file_assets.push(asset);
        index
    }

    /// O(1) lookup for a file asset of type `asset_kind` named `name`.
    pub fn lookup_asset_named(&self, asset_kind: u16, name: &str) -> AssetLookup {
        self.asset_name_index.borrow().lookup(asset_kind, name)
    }

    /// Lookup a file artboard by `name`, returning its file artboard index and
    /// source handle when unique, `Ambiguous` when multiple artboards share
    /// `name`, or `Missing` otherwise.
    pub fn lookup_artboard_named(&self, name: &str) -> AssetLookup {
        let mut found: Option<(u32, CoreHandle)> = None;
        for (index, artboard) in self.artboards.iter().enumerate() {
            let matches = artboard
                .with_downcast::<Artboard, _>(|artboard| artboard.base.name() == name)
                .unwrap_or(false);
            if !matches {
                continue;
            }
            if found.is_some() {
                return AssetLookup::Ambiguous;
            }
            let Ok(index) = u32::try_from(index) else {
                return AssetLookup::Missing;
            };
            if index == u32::MAX {
                return AssetLookup::Missing;
            }
            found = Some((index, artboard.clone()));
        }
        match found {
            Some((index, handle)) => AssetLookup::Found(index, handle),
            None => AssetLookup::Missing,
        }
    }

    /// O(1) check whether any asset of any kind has `name`.
    pub fn has_any_asset_named(&self, name: &str) -> bool {
        self.asset_name_index.borrow().has_any(name)
    }

    /// Register or update a decoded font asset by `name`. Returns `(index, is_new)`.
    pub fn register_font(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool), AssetRegisterError> {
        use crate::mechanical_port::source::{
            assets::font_asset::FontAsset,
            generated::assets::{asset_base::AssetBase, font_asset_base::FontAssetBase},
            text::font_hb::HbFont,
        };
        if name.is_empty() {
            return Err(AssetRegisterError::EmptyName);
        }
        if bytes.is_empty() {
            return Err(AssetRegisterError::EmptyBytes);
        }
        let existing = match self.lookup_asset_named(FontAssetBase::TYPE_KEY, name) {
            AssetLookup::Ambiguous => return Err(AssetRegisterError::AmbiguousAsset),
            AssetLookup::Found(index, handle) => Some((index, handle)),
            AssetLookup::Missing => None,
        };
        let font = self
            .factory
            .with_factory_mut(|factory| {
                factory
                    .decode_font(bytes)
                    .ok()
                    .and_then(|decoded| HbFont::decode(decoded.bytes()))
            })
            .ok_or(AssetRegisterError::DecodeFailed)?;
        if let Some((index, handle)) = existing {
            FontAsset::set_font_occurrence(&handle, Some(font));
            return Ok((index, false));
        }
        let index =
            u32::try_from(self.file_assets.len()).map_err(|_| AssetRegisterError::LimitExceeded)?;
        let handle = self
            .core_arena
            .insert_boxed(crate::make_core(FontAssetBase::TYPE_KEY as i32).expect("FontAsset"));
        CoreRegistry::set_string_handle(
            &handle,
            i32::from(AssetBase::NAME_PROPERTY_KEY),
            name.to_owned(),
        );
        CoreRegistry::set_uint_handle(
            &handle,
            i32::from(FileAssetBase::ASSET_ID_PROPERTY_KEY),
            index,
        );
        FontAsset::set_font_occurrence(&handle, Some(font));
        let pushed = self.push_file_asset(handle);
        debug_assert_eq!(pushed, index);
        Ok((index, true))
    }

    /// Register or update an image asset by `name`. When `bytes` is empty,
    /// `width` and `height` must both be positive to register a sized
    /// placeholder whose picture can arrive in a later call. Returns `(index, is_new)`.
    pub fn register_image(
        &mut self,
        name: &str,
        bytes: &[u8],
        width: f32,
        height: f32,
    ) -> Result<(u32, bool), AssetRegisterError> {
        use crate::mechanical_port::source::{
            assets::image_asset::ImageAsset,
            generated::assets::{
                asset_base::AssetBase, drawable_asset_base::DrawableAssetBase,
                image_asset_base::ImageAssetBase,
            },
        };
        if name.is_empty() {
            return Err(AssetRegisterError::EmptyName);
        }
        if !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0 {
            return Err(AssetRegisterError::InvalidDimensions);
        }
        if bytes.is_empty() && (width == 0.0 || height == 0.0) {
            return Err(AssetRegisterError::InvalidDimensions);
        }
        let existing = match self.lookup_asset_named(ImageAssetBase::TYPE_KEY, name) {
            AssetLookup::Ambiguous => return Err(AssetRegisterError::AmbiguousAsset),
            AssetLookup::Found(index, handle) => Some((index, handle)),
            AssetLookup::Missing => None,
        };
        let mut decoded = if bytes.is_empty() {
            None
        } else {
            let image = self
                .factory
                .with_factory_mut(|factory| factory.decode_image(bytes).ok())
                .ok_or(AssetRegisterError::DecodeFailed)?;
            #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
            if image.width() == 0 || image.height() == 0 {
                return Err(AssetRegisterError::DecodeFailed);
            }
            Some(image)
        };
        let resolved_width = if width > 0.0 {
            width
        } else {
            decoded.as_ref().map_or(0.0, |image| image.width() as f32)
        };
        let resolved_height = if height > 0.0 {
            height
        } else {
            decoded.as_ref().map_or(0.0, |image| image.height() as f32)
        };
        if let Some((index, handle)) = existing {
            let prev = handle.with_downcast::<ImageAsset, _>(|asset| {
                (asset.base.base.width(), asset.base.base.height())
            });
            if resolved_width > 0.0 {
                CoreRegistry::set_double_handle(
                    &handle,
                    i32::from(DrawableAssetBase::WIDTH_PROPERTY_KEY),
                    resolved_width,
                );
            }
            if resolved_height > 0.0 {
                CoreRegistry::set_double_handle(
                    &handle,
                    i32::from(DrawableAssetBase::HEIGHT_PROPERTY_KEY),
                    resolved_height,
                );
            }
            if let Some(mut image) = decoded.take() {
                #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
                {
                    let this = handle.clone();
                    image.set_decoded_async_callback(Some(Rc::new(move || {
                        ImageAsset::decoded_async(&this);
                    })));
                }
                ImageAsset::set_render_image_occurrence(&handle, Some(Rc::from(image)));
            } else if prev != Some((resolved_width, resolved_height)) {
                ImageAsset::decoded_async(&handle);
            }
            return Ok((index, false));
        }
        let index =
            u32::try_from(self.file_assets.len()).map_err(|_| AssetRegisterError::LimitExceeded)?;
        let handle = self
            .core_arena
            .insert_boxed(crate::make_core(ImageAssetBase::TYPE_KEY as i32).expect("ImageAsset"));
        CoreRegistry::set_string_handle(
            &handle,
            i32::from(AssetBase::NAME_PROPERTY_KEY),
            name.to_owned(),
        );
        CoreRegistry::set_uint_handle(
            &handle,
            i32::from(FileAssetBase::ASSET_ID_PROPERTY_KEY),
            index,
        );
        CoreRegistry::set_double_handle(
            &handle,
            i32::from(DrawableAssetBase::WIDTH_PROPERTY_KEY),
            resolved_width,
        );
        CoreRegistry::set_double_handle(
            &handle,
            i32::from(DrawableAssetBase::HEIGHT_PROPERTY_KEY),
            resolved_height,
        );
        if let Some(mut image) = decoded.take() {
            #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
            {
                let this = handle.clone();
                image.set_decoded_async_callback(Some(Rc::new(move || {
                    ImageAsset::decoded_async(&this);
                })));
            }
            ImageAsset::set_render_image_occurrence(&handle, Some(Rc::from(image)));
        }
        let pushed = self.push_file_asset(handle);
        debug_assert_eq!(pushed, index);
        Ok((index, true))
    }

    /// Register or update a video asset by `name`. Returns `(index, is_new)`.
    pub fn register_video(
        &mut self,
        name: &str,
        bytes: Option<&[u8]>,
        source_key: &str,
        content_type: &str,
        width: f32,
        height: f32,
    ) -> Result<(u32, bool), AssetRegisterError> {
        use crate::mechanical_port::source::generated::{
            assets::{asset_base::AssetBase, drawable_asset_base::DrawableAssetBase},
            core_registry::FileAssetCapability,
        };
        use crate::video::VideoAsset;
        use std::sync::Arc;
        if name.is_empty() {
            return Err(AssetRegisterError::EmptyName);
        }
        if !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0 {
            return Err(AssetRegisterError::InvalidDimensions);
        }
        let encoded = bytes.filter(|data| !data.is_empty()).map(Arc::<[u8]>::from);
        if encoded.is_none() && source_key.is_empty() && (width == 0.0 || height == 0.0) {
            return Err(AssetRegisterError::EmptyBytes);
        }
        let existing = match self.lookup_asset_named(VideoAsset::TYPE_KEY, name) {
            AssetLookup::Ambiguous => return Err(AssetRegisterError::AmbiguousAsset),
            AssetLookup::Found(index, handle) => Some((index, handle)),
            AssetLookup::Missing => None,
        };
        if let Some((index, handle)) = existing {
            if width > 0.0 {
                CoreRegistry::set_double_handle(
                    &handle,
                    i32::from(DrawableAssetBase::WIDTH_PROPERTY_KEY),
                    width,
                );
            }
            if height > 0.0 {
                CoreRegistry::set_double_handle(
                    &handle,
                    i32::from(DrawableAssetBase::HEIGHT_PROPERTY_KEY),
                    height,
                );
            }
            let source_replaced =
                !source_key.is_empty() || !content_type.is_empty() || encoded.is_some();
            let referencers = handle
                .with_downcast_mut::<VideoAsset, _>(|asset| {
                    if !source_key.is_empty() {
                        asset.source_key = source_key.to_owned();
                    }
                    if !content_type.is_empty() {
                        asset.content_type = content_type.to_owned();
                    }
                    if let Some(bytes) = encoded {
                        asset.set_encoded_bytes(bytes);
                    } else if !source_key.is_empty() {
                        asset.clear_encoded_bytes();
                    }
                    asset.file_asset_base().file_asset_referencers().to_vec()
                })
                .unwrap_or_default();
            for referencer in referencers {
                if source_replaced && referencer.is_type_of(crate::video::Video::TYPE_KEY) {
                    crate::video::Video::reset_for_asset_update(&referencer);
                }
                let _ = referencer.with_mut(|r| r.file_asset_referencer_asset_updated());
            }
            crate::video::bump_video_revision();
            return Ok((index, false));
        }
        let index =
            u32::try_from(self.file_assets.len()).map_err(|_| AssetRegisterError::LimitExceeded)?;
        let handle = self
            .core_arena
            .insert_boxed(crate::make_core(VideoAsset::TYPE_KEY as i32).expect("VideoAsset"));
        CoreRegistry::set_string_handle(
            &handle,
            i32::from(AssetBase::NAME_PROPERTY_KEY),
            name.to_owned(),
        );
        CoreRegistry::set_uint_handle(
            &handle,
            i32::from(FileAssetBase::ASSET_ID_PROPERTY_KEY),
            index,
        );
        CoreRegistry::set_double_handle(
            &handle,
            i32::from(DrawableAssetBase::WIDTH_PROPERTY_KEY),
            width,
        );
        CoreRegistry::set_double_handle(
            &handle,
            i32::from(DrawableAssetBase::HEIGHT_PROPERTY_KEY),
            height,
        );
        handle.with_downcast_mut::<VideoAsset, _>(|asset| {
            if !source_key.is_empty() {
                asset.source_key = source_key.to_owned();
            }
            if !content_type.is_empty() {
                asset.content_type = content_type.to_owned();
            }
            if let Some(bytes) = encoded {
                asset.set_encoded_bytes(bytes);
            }
        });
        let pushed = self.push_file_asset(handle);
        debug_assert_eq!(pushed, index);
        crate::video::bump_video_revision();
        Ok((index, true))
    }

    /// Register or update a blob asset by `name`. Returns `(index, is_new)`.
    pub fn register_blob(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool), AssetRegisterError> {
        use crate::mechanical_port::source::{
            assets::blob_asset::BlobAsset,
            generated::assets::{asset_base::AssetBase, blob_asset_base::BlobAssetBase},
        };
        if name.is_empty() {
            return Err(AssetRegisterError::EmptyName);
        }
        let existing = match self.lookup_asset_named(BlobAssetBase::TYPE_KEY, name) {
            AssetLookup::Ambiguous => return Err(AssetRegisterError::AmbiguousAsset),
            AssetLookup::Found(index, handle) => Some((index, handle)),
            AssetLookup::Missing => None,
        };
        let factory = self.factory.clone();
        if let Some((index, handle)) = existing {
            let mut owned = bytes.to_vec();
            handle.with_downcast_mut::<BlobAsset, _>(|blob| {
                blob.decode(&mut owned, &factory);
            });
            return Ok((index, false));
        }
        let index =
            u32::try_from(self.file_assets.len()).map_err(|_| AssetRegisterError::LimitExceeded)?;
        let handle = self
            .core_arena
            .insert_boxed(crate::make_core(BlobAssetBase::TYPE_KEY as i32).expect("BlobAsset"));
        CoreRegistry::set_string_handle(
            &handle,
            i32::from(AssetBase::NAME_PROPERTY_KEY),
            name.to_owned(),
        );
        CoreRegistry::set_uint_handle(
            &handle,
            i32::from(FileAssetBase::ASSET_ID_PROPERTY_KEY),
            index,
        );
        let mut owned = bytes.to_vec();
        handle.with_downcast_mut::<BlobAsset, _>(|blob| {
            blob.decode(&mut owned, &factory);
        });
        let pushed = self.push_file_asset(handle);
        debug_assert_eq!(pushed, index);
        Ok((index, true))
    }

    /// Register or update a verified script asset by `name`. Enforces the same
    /// `SignedContentHeader` signature and `File::accepts_script` verification
    /// policy as `.riv` import. Call [`File::sync_scripting_assets`] afterwards
    /// to load newly registered or updated scripts into the scripting VM.
    /// Returns `(index, is_new)`.
    pub fn register_script(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool), AssetRegisterError> {
        self.register_script_inner(name, bytes, false)
            .map(|(index, is_new, _)| (index, is_new))
    }

    /// Register or update a verified script asset by `name`, returning a
    /// rollback token that restores the previous state if subsequent VM
    /// synchronization fails.
    pub fn register_script_with_rollback(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool, ScriptRegistrationRollback), AssetRegisterError> {
        self.register_script_inner(name, bytes, false)
    }

    /// Register or update a script asset by `name` with bytes explicitly
    /// authorized by the host, matching `ScriptAsset::decode_with_host_authorization`.
    /// Call [`File::sync_scripting_assets`] afterwards to load newly registered
    /// or updated scripts into the scripting VM. Returns `(index, is_new)`.
    ///
    /// # Safety
    /// The caller must have authorized execution of these exact enveloped Luau
    /// bytecode bytes according to its product trust policy.
    pub unsafe fn register_script_with_host_authorization(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool), AssetRegisterError> {
        self.register_script_inner(name, bytes, true)
            .map(|(index, is_new, _)| (index, is_new))
    }

    /// Register or update a host-authorized script asset by `name`, returning a
    /// rollback token that restores the previous state if subsequent VM
    /// synchronization fails.
    ///
    /// # Safety
    /// The caller must have authorized execution of these exact enveloped Luau
    /// bytecode bytes according to its product trust policy.
    pub unsafe fn register_script_with_host_authorization_with_rollback(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool, ScriptRegistrationRollback), AssetRegisterError> {
        self.register_script_inner(name, bytes, true)
    }

    /// Undo a prior [`File::register_script_with_rollback`] or
    /// [`File::register_script_with_host_authorization_with_rollback`] mutation
    /// when scripting VM synchronization fails.
    pub fn rollback_script_registration(&mut self, rollback: ScriptRegistrationRollback) {
        match rollback.kind {
            ScriptRegistrationRollbackKind::Inserted {
                index,
                core_type,
                name,
            } => {
                if self.file_assets.len() == index as usize + 1 {
                    if let Some(handle) = self.file_assets.pop() {
                        let _ = self.core_arena.remove(&handle);
                    }
                    self.asset_name_index
                        .borrow_mut()
                        .remove(index, core_type, &name);
                }
            }
            ScriptRegistrationRollbackKind::Updated { handle, previous } => {
                let _ = handle.with_downcast_mut::<ScriptAsset, _>(|script| {
                    script.restore_registration_snapshot(previous);
                });
            }
        }
    }

    fn register_script_inner(
        &mut self,
        name: &str,
        bytes: &[u8],
        host_authorized: bool,
    ) -> Result<(u32, bool, ScriptRegistrationRollback), AssetRegisterError> {
        use crate::mechanical_port::source::{
            generated::assets::{asset_base::AssetBase, script_asset_base::ScriptAssetBase},
            importers::text_asset_importer::verifies_content_signature,
            signed_content_header::SignedContentHeader,
        };
        if name.is_empty() {
            return Err(AssetRegisterError::EmptyName);
        }
        if bytes.is_empty() {
            return Err(AssetRegisterError::EmptyBytes);
        }
        let existing = match self.lookup_asset_named(ScriptAssetBase::TYPE_KEY, name) {
            AssetLookup::Ambiguous => return Err(AssetRegisterError::AmbiguousAsset),
            AssetLookup::Found(index, handle) => Some((index, handle)),
            AssetLookup::Missing => None,
        };
        let next_index = if existing.is_none() {
            Some(
                u32::try_from(self.file_assets.len())
                    .map_err(|_| AssetRegisterError::LimitExceeded)?,
            )
        } else {
            None
        };
        let header = SignedContentHeader::new(bytes);
        if !header.is_valid() || header.content().is_empty() {
            return Err(AssetRegisterError::DecodeFailed);
        }
        if !host_authorized {
            let verified = if header.is_signed() {
                if !verifies_content_signature(header.signature(), header.content()) {
                    return Err(AssetRegisterError::UnverifiedAsset);
                }
                true
            } else {
                false
            };
            if !Self::accepts_script(self.require_signed_scripts, verified) {
                return Err(AssetRegisterError::UnverifiedAsset);
            }
        }
        let factory = self.factory.clone();
        let file_handle = self.self_handle.clone();
        let vm = self.scripting_vm.clone();
        let decode_into = |script: &mut ScriptAsset| -> (
            bool,
            crate::mechanical_port::source::assets::script_asset::ScriptAssetSnapshot,
        ) {
            let mut owned = bytes.to_vec();
            let previous = script.take_registration_snapshot();
            script.set_file(Some(file_handle.clone()));
            script.set_scripting_vm(vm.clone());
            let decoded = if host_authorized {
                // SAFETY: caller asserted host authorization on `register_script_with_host_authorization`.
                unsafe { script.decode_with_host_authorization(&mut owned, &factory) }
            } else {
                script.bytecode(&mut owned)
            };
            (decoded, previous)
        };
        if let Some((index, handle)) = existing {
            let Some((decoded, previous)) = handle.with_downcast_mut::<ScriptAsset, _>(decode_into)
            else {
                return Err(AssetRegisterError::DecodeFailed);
            };
            if !decoded {
                let _ = handle.with_downcast_mut::<ScriptAsset, _>(|script| {
                    script.restore_registration_snapshot(previous);
                });
                return Err(AssetRegisterError::DecodeFailed);
            }
            let had_cached_module = previous.had_cached_module();
            let _ = handle.with_downcast_mut::<ScriptAsset, _>(|script| {
                if script.is_module() && had_cached_module {
                    script.set_replace_cached_module(true);
                }
            });
            return Ok((
                index,
                false,
                ScriptRegistrationRollback {
                    kind: ScriptRegistrationRollbackKind::Updated { handle, previous },
                },
            ));
        }
        let index = next_index.expect("checked missing");
        let handle = self
            .core_arena
            .insert_boxed(crate::make_core(ScriptAssetBase::TYPE_KEY as i32).expect("ScriptAsset"));
        CoreRegistry::set_string_handle(
            &handle,
            i32::from(AssetBase::NAME_PROPERTY_KEY),
            name.to_owned(),
        );
        CoreRegistry::set_uint_handle(
            &handle,
            i32::from(FileAssetBase::ASSET_ID_PROPERTY_KEY),
            index,
        );
        let decoded = handle
            .with_downcast_mut::<ScriptAsset, _>(|script| decode_into(script).0)
            .unwrap_or(false);
        if !decoded {
            let _ = self.core_arena.remove(&handle);
            return Err(AssetRegisterError::DecodeFailed);
        }
        let core_type = handle.core_type().unwrap_or(ScriptAssetBase::TYPE_KEY);
        let pushed = self.push_file_asset(handle);
        debug_assert_eq!(pushed, index);
        Ok((
            index,
            true,
            ScriptRegistrationRollback {
                kind: ScriptRegistrationRollbackKind::Inserted {
                    index,
                    core_type,
                    name: name.to_owned(),
                },
            },
        ))
    }

    /// Register or update a verified shader asset by `name`. Enforces the same
    /// `SignedContentHeader` signature, `File::accepts_script`, and RSTB
    /// indexing validation as `.riv` import. Call [`File::sync_scripting_assets`]
    /// afterwards to expose newly registered or updated shaders to an already
    /// attached scripting VM. Returns `(index, is_new)`.
    pub fn register_shader(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool), AssetRegisterError> {
        self.register_shader_inner(name, bytes, false)
    }

    /// Register or update a shader asset by `name` with bytes explicitly
    /// authorized by the host, matching `ShaderAsset::decode_with_host_authorization`.
    /// This validates the envelope and RSTB table; native Metal/Vulkan shader
    /// provenance remains gated separately by `GpuCanvasShaderProvenance`.
    /// Returns `(index, is_new)`.
    ///
    /// # Safety
    /// The caller must have authorized these exact enveloped RSTB shader bytes
    /// according to its product trust policy.
    pub unsafe fn register_shader_with_host_authorization(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Result<(u32, bool), AssetRegisterError> {
        self.register_shader_inner(name, bytes, true)
    }

    fn register_shader_inner(
        &mut self,
        name: &str,
        bytes: &[u8],
        host_authorized: bool,
    ) -> Result<(u32, bool), AssetRegisterError> {
        use crate::mechanical_port::source::{
            assets::shader_asset::ShaderAsset,
            generated::assets::{asset_base::AssetBase, shader_asset_base::ShaderAssetBase},
            importers::text_asset_importer::verifies_content_signature,
            signed_content_header::SignedContentHeader,
        };
        if name.is_empty() {
            return Err(AssetRegisterError::EmptyName);
        }
        if bytes.is_empty() {
            return Err(AssetRegisterError::EmptyBytes);
        }
        let existing = match self.lookup_asset_named(ShaderAssetBase::TYPE_KEY, name) {
            AssetLookup::Ambiguous => return Err(AssetRegisterError::AmbiguousAsset),
            AssetLookup::Found(index, handle) => Some((index, handle)),
            AssetLookup::Missing => None,
        };
        let next_index = if existing.is_none() {
            Some(
                u32::try_from(self.file_assets.len())
                    .map_err(|_| AssetRegisterError::LimitExceeded)?,
            )
        } else {
            None
        };
        let envelope = SignedContentHeader::new(bytes);
        if !envelope.is_valid() || envelope.content().is_empty() {
            return Err(AssetRegisterError::DecodeFailed);
        }
        if !host_authorized
            && envelope.is_signed()
            && !verifies_content_signature(envelope.signature(), envelope.content())
        {
            return Err(AssetRegisterError::UnverifiedAsset);
        }
        let factory = self.factory.clone();
        let mut candidate = ShaderAsset::default();
        candidate.imported_with(self.require_signed_scripts);
        let decoded = if host_authorized {
            // SAFETY: caller asserted host authorization on `register_shader_with_host_authorization`.
            unsafe { candidate.decode_with_host_authorization(bytes, &factory) }
        } else {
            candidate.decode(bytes, &factory)
        };
        if candidate.refused() {
            return Err(AssetRegisterError::UnverifiedAsset);
        }
        if !decoded || candidate.rstb().is_empty() {
            return Err(AssetRegisterError::DecodeFailed);
        }
        candidate.finish_import();

        if let Some((index, handle)) = existing {
            let updated = handle
                .with_downcast_mut::<ShaderAsset, _>(|shader| {
                    shader.imported_with(self.require_signed_scripts);
                    let ok = if host_authorized {
                        // SAFETY: validated above on `candidate`.
                        unsafe { shader.decode_with_host_authorization(bytes, &factory) }
                    } else {
                        shader.decode(bytes, &factory)
                    };
                    shader.finish_import();
                    ok && !shader.refused() && !shader.rstb().is_empty()
                })
                .unwrap_or(false);
            if !updated {
                return Err(AssetRegisterError::DecodeFailed);
            }
            return Ok((index, false));
        }
        let index = next_index.expect("checked missing");
        let handle = self.core_arena.insert(candidate);
        CoreRegistry::set_string_handle(
            &handle,
            i32::from(AssetBase::NAME_PROPERTY_KEY),
            name.to_owned(),
        );
        CoreRegistry::set_uint_handle(
            &handle,
            i32::from(FileAssetBase::ASSET_ID_PROPERTY_KEY),
            index,
        );
        let pushed = self.push_file_asset(handle);
        debug_assert_eq!(pushed, index);
        Ok((index, true))
    }

    /// The scroll physics the file holds at `index`, in the order the file
    /// writes them: the index a scroll constraint's `physicsId` names, as
    /// import reads it from the backboard importer's list, which this one
    /// feeds.
    pub fn scroll_physics_at(&self, index: usize) -> Option<CoreHandle> {
        self.scroll_physics.get(index).cloned()
    }

    pub fn enums(&self) -> &[CoreHandle] {
        &self.enums
    }

    #[cfg(feature = "tools")]
    pub fn strip_assets(
        bytes: &[u8],
        type_keys: &HashSet<u16>,
        mut result: Option<&mut ImportResult>,
    ) -> Vec<u8> {
        let mut stripped = Vec::with_capacity(bytes.len());
        let mut reader = BinaryReader::new(bytes);
        let mut header = RuntimeHeader::default();
        if !RuntimeHeader::read(&mut reader, &mut header) {
            if let Some(result) = result.as_deref_mut() {
                *result = ImportResult::Malformed;
            }
            return stripped;
        }
        if header.major_version() != Self::MAJOR_VERSION {
            if let Some(result) = result.as_deref_mut() {
                *result = ImportResult::UnsupportedVersion;
            }
            return stripped;
        }

        let header_length = bytes.len() - reader.position().len();
        stripped.extend_from_slice(&bytes[..header_length]);
        let mut from = header_length;
        let mut to = header_length;
        let mut last_asset_type = 0u16;
        while !reader.reached_end() {
            let mut malformed = false;
            let object = read_runtime_object(&mut reader, &header, &mut malformed);
            if malformed {
                if let Some(result) = result.as_deref_mut() {
                    *result = ImportResult::Malformed;
                }
                return Vec::new();
            }
            let Some(object) = object else {
                continue;
            };
            if crate::mechanical_port::source::core::CoreObject::is_type_of(
                object.as_ref(),
                FileAssetBase::TYPE_KEY,
            ) {
                last_asset_type = object.core_type();
            }
            if crate::mechanical_port::source::core::CoreObject::is_type_of(
                object.as_ref(),
                crate::mechanical_port::source::generated::assets::file_asset_contents_base::FileAssetContentsBase::TYPE_KEY,
            ) && type_keys.contains(&last_asset_type) {
                if from != to {
                    stripped.extend_from_slice(&bytes[from..to]);
                }
                from = bytes.len() - reader.position().len();
            }
            to = bytes.len() - reader.position().len();
        }
        if from != to {
            stripped.extend_from_slice(&bytes[from..to]);
        }
        // Preserve upstream's unconditional success write through result.
        *result.expect("strip_assets success requires a result pointer") = ImportResult::Success;
        stripped
    }

    pub fn core_arena(&self) -> &CoreArena {
        &self.core_arena
    }

    pub fn asset(&self, index: usize) -> Option<CoreHandle> {
        self.file_assets.get(index).cloned()
    }

    pub fn backboard(&self) -> Option<CoreHandle> {
        self.backboard.clone()
    }
    pub fn selection_style_count(&self) -> usize {
        self.selection_styles.len()
    }
    pub fn selection_style(&self, index: usize) -> Option<CoreHandle> {
        self.selection_styles.get(index).cloned()
    }

    pub fn artboard_count(&self) -> usize {
        self.artboards.len()
    }

    pub fn view_model_count(&self) -> usize {
        self.view_models.borrow().len()
    }

    pub fn artboards(&self) -> Vec<CoreHandle> {
        self.artboards.clone()
    }

    pub fn has_audio(&self) -> bool {
        self.has_audio
    }

    pub fn manifest(&self) -> Option<CoreHandle> {
        self.manifest.clone()
    }

    pub fn custom_property_key(file: Option<&File>, name: &[u8]) -> u32 {
        file.and_then(File::manifest).and_then(|m| m.with_downcast::<crate::mechanical_port::source::assets::manifest_asset::ManifestAsset, _>(|m| m.name_id(name) as u32)).unwrap_or(u32::MAX)
    }

    pub fn factory(&self) -> RuntimeFactoryHandle {
        self.factory.clone()
    }

    pub fn asset_loader(&self) -> Option<FileAssetLoaderRef> {
        self.asset_loader.clone()
    }
}
