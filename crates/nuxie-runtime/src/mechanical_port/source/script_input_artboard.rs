use std::cell::RefCell;

use crate::mechanical_port::source::{
    artboard::Artboard,
    artboard_referencer::{ArtboardReferencer, ArtboardReferencerBehavior, CoreArtboardReferencer},
    assets::script_asset::{ScriptAsset, ScriptInput, ScriptInputBehavior},
    core::{Core, CoreHandle},
    core_context::CoreContext,
    file::RuntimeFileWeakHandle,
    generated::{
        backboard_base::BackboardBase, script_input_artboard_base::ScriptInputArtboardBase,
        script_input_artboard_base::ScriptInputArtboardBaseCallbacks,
    },
    importers::{backboard_importer::BackboardImporter, import_stack::ImportStack},
    scripted::scripted_object::ScriptedObject,
    status_code::StatusCode,
};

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

thread_local! {
    static DEFERRED_COLD_HYDRATION: RefCell<Vec<Vec<CoreHandle>>> = const { RefCell::new(Vec::new()) };
}

/// Scoped guard used by command batch application (`UNIV-8332`) to defer cold
/// hydration/init of `ScriptedObject`s whose `ScriptInputArtboard` became bound
/// during `set_existing` until every `Set` in the batch has applied.
pub(crate) struct DeferredColdHydrationGuard {
    active: bool,
}

impl DeferredColdHydrationGuard {
    pub(crate) fn new() -> Self {
        DEFERRED_COLD_HYDRATION.with(|stack| stack.borrow_mut().push(Vec::new()));
        Self { active: true }
    }

    pub(crate) fn take(mut self) -> Vec<CoreHandle> {
        self.active = false;
        DEFERRED_COLD_HYDRATION.with(|stack| stack.borrow_mut().pop().unwrap_or_default())
    }
}

impl Drop for DeferredColdHydrationGuard {
    fn drop(&mut self) {
        if self.active {
            DEFERRED_COLD_HYDRATION.with(|stack| {
                stack.borrow_mut().pop();
            });
        }
    }
}

fn defer_cold_hydration_if_batched(object: &CoreHandle) -> bool {
    DEFERRED_COLD_HYDRATION.with(|stack| {
        let mut stack = stack.borrow_mut();
        if let Some(frame) = stack.last_mut() {
            frame.push(object.clone());
            true
        } else {
            false
        }
    })
}

pub struct ScriptInputArtboard {
    pub base: ScriptInputArtboardBase,
    script_input: ScriptInput,
    artboard_referencer: ArtboardReferencer,
    file: Option<RuntimeFileWeakHandle>,
}

impl Default for ScriptInputArtboard {
    fn default() -> Self {
        Self {
            base: ScriptInputArtboardBase::default(),
            script_input: ScriptInput::default(),
            artboard_referencer: ArtboardReferencer::default(),
            file: None,
        }
    }
}

impl ScriptInputArtboard {
    pub fn claims_artboard_slot(&self, _import_stack: &mut ImportStack) -> bool {
        ScriptInput::takes_artboard_slot(&self.base)
    }

    fn name(&self) -> &str {
        self.base.base.base.base.base.name()
    }

    pub fn set_file(&mut self, value: Option<RuntimeFileWeakHandle>) {
        self.file = value;
    }

    /// Resolve the live target artboard for this input. If the cached handle
    /// was disposed (for example, a cold live instance still held a superseded
    /// source artboard after `File::commit_artboard_instance`), fall back to
    /// the current live source at `artboard_id` in `File`.
    fn live_referenced_artboard(&self) -> Option<CoreHandle> {
        let referenced = self.artboard_referencer.referenced_artboard()?;
        if referenced.is_alive() {
            return Some(referenced);
        }
        let artboard_id = self.base.artboard_id();
        if artboard_id == u32::MAX {
            return None;
        }
        let file = resolve_file(
            self.base.artboard_handle().as_ref(),
            self.file.as_ref(),
            self.script_input.scripted_object().as_ref(),
        )?;
        file.with_file(|file| file.artboard_handle(artboard_id as usize))
            .flatten()
            .filter(CoreHandle::is_alive)
    }

    fn refresh_referenced_artboard(&mut self) -> Option<CoreHandle> {
        let current = self.artboard_referencer.referenced_artboard()?;
        if current.is_alive() {
            return Some(current);
        }
        let refreshed = self.live_referenced_artboard();
        self.artboard_referencer
            .set_referenced_artboard(refreshed.clone());
        refreshed
    }

    /// Refresh a disposed or retired cached target artboard directly from an
    /// already-borrowed `File`'s artboard tables, avoiding any `RefCell`
    /// reborrow of `File` during `File::commit_artboard_instance`.
    pub(crate) fn refresh_referenced_artboard_from_sources(
        &mut self,
        artboards: &[CoreHandle],
        retired_artboards: &[CoreHandle],
    ) {
        let Some(current) = self.artboard_referencer.referenced_artboard() else {
            return;
        };
        if current.is_alive() && !retired_artboards.contains(&current) {
            return;
        }
        let artboard_id = self.base.artboard_id();
        let refreshed = if artboard_id == u32::MAX {
            None
        } else {
            artboards
                .get(artboard_id as usize)
                .filter(|handle| handle.is_alive())
                .cloned()
        };
        self.artboard_referencer.set_referenced_artboard(refreshed);
    }

    pub fn init_scripted_value(&mut self) {
        self.sync_referenced_artboard();
    }

    pub fn validate_for_script_init(&self) -> bool {
        self.live_referenced_artboard().is_some()
    }

    pub fn validate_for_cold_script_init(&self) -> bool {
        true
    }

    pub fn validate_hydration_prerequisites(&self) -> bool {
        self.live_referenced_artboard().is_some()
    }

    pub fn hydrate_script_input(&mut self) -> bool {
        let refreshed = self.refresh_referenced_artboard();
        self.sync_referenced_artboard();
        refreshed.is_some()
    }

    fn sync_referenced_artboard(&mut self) {
        let _ = self.refresh_referenced_artboard();
        if let Some(sync) = self.referenced_artboard_sync() {
            sync.apply();
        }
    }

    /// What giving the referenced artboard to the script needs, read out so
    /// the script can be called with no borrow of this input open.
    fn referenced_artboard_sync(&self) -> Option<ReferencedArtboardSync> {
        let artboard = self.live_referenced_artboard()?;
        Some(ReferencedArtboardSync {
            object: self.script_input.scripted_object()?,
            name: self.name().to_owned(),
            artboard,
        })
    }

    /// Pinned hydrateScriptInput at handle level: the input is only read
    /// while its artboard is given to the script, whose initialization runs
    /// user code that may reach this input. `None` when `property` is not a
    /// ScriptInputArtboard.
    pub(crate) fn hydrate_occurrence(property: &CoreHandle) -> Option<bool> {
        let (sync, referenced) = property.with_downcast_mut::<Self, _>(|input| {
            let artboard = input.refresh_referenced_artboard();
            let sync = artboard.as_ref().and_then(|artboard| {
                Some(ReferencedArtboardSync {
                    object: input.script_input.scripted_object()?,
                    name: input.name().to_owned(),
                    artboard: artboard.clone(),
                })
            });
            (sync, artboard.is_some())
        })?;
        if let Some(sync) = sync {
            sync.apply();
        }
        Some(referenced)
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
        importer.add_input(
            this.clone(),
            ScriptInputArtboardBase::TYPE_KEY.into(),
            &mut self.script_input,
        );

        if self.script_input.scripted_object().is_some_and(|object| {
            object
                .with(|object| object.as_component().is_some())
                .unwrap_or(false)
        }) {
            let code = self.base.base.base.base.import(import_stack);
            if code != StatusCode::Ok {
                return code;
            }
        }
        // Group attachment stays before component import; backboard registration
        // is last for both component and non-component scripted owners.
        import_stack
            .latest::<BackboardImporter>(BackboardBase::TYPE_KEY)
            .expect("super import preserves the backboard importer")
            .add_artboard_referencer(this);
        StatusCode::Ok
    }

    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.base.on_added_clean(context);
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

    pub fn clone(&self) -> Self {
        let mut twin = Self::default();
        let mut twin_base = std::mem::take(&mut twin.base);
        twin_base.copy(&self.base, &mut twin);
        twin.base = twin_base;
        twin.file = self.file.clone();
        // Copy the cached handle directly without borrowing `File`: cloning can
        // run inside `File::commit_artboard_instance` while `File` is mutably
        // borrowed. Disposed/retired handles are refreshed from `&File` in
        // `commit_artboard_instance` or lazily on validation/hydration.
        if let Some(referenced_artboard) = self.artboard_referencer.referenced_artboard() {
            twin.artboard_referencer
                .set_referenced_artboard(Some(referenced_artboard));
        }
        twin
    }

    /// Update `artboardId` on a live `ScriptInputArtboard`, resolving or
    /// clearing its referenced artboard outside any borrow of this input,
    /// syncing `self[name]` (a fresh `ScriptedArtboard` or `nil`), and
    /// triggering deferred hydration/init when binding an initially-unbound
    /// input.
    pub fn set_artboard_id_handle(owner: &CoreHandle, value: u32) -> bool {
        let _retained = owner.retain_arena();
        let Some((current_id, current_artboard, artboard, stored_file, scripted_object)) =
            owner.with_downcast::<Self, _>(|input| {
                (
                    input.base.artboard_id(),
                    input.artboard_referencer.referenced_artboard(),
                    input.base.artboard_handle(),
                    input.file.clone(),
                    input.script_input.scripted_object(),
                )
            })
        else {
            return false;
        };
        let resolved_file = resolve_file(
            artboard.as_ref(),
            stored_file.as_ref(),
            scripted_object.as_ref(),
        );
        let resolved_artboard = if value == u32::MAX {
            None
        } else {
            resolved_file
                .as_ref()
                .and_then(|file| file.with_file(|file| file.artboard_handle(value as usize)))
                .flatten()
        };
        if current_id == value && current_artboard == resolved_artboard {
            return true;
        }
        let Some(sync) = owner.with_downcast_mut::<Self, _>(|input| {
            input.base.set_artboard_id_value(value);
            if input.file.is_none() {
                input.file = resolved_file;
            }
            input
                .artboard_referencer
                .set_referenced_artboard(resolved_artboard.clone());
            input
                .script_input
                .scripted_object()
                .map(|object| (object, input.name().to_owned(), resolved_artboard))
        }) else {
            return false;
        };
        if let Some((object, name, artboard)) = sync {
            match artboard {
                Some(source) => {
                    let needs_initial_hydration = object
                        .with(|owner| {
                            owner.as_scripted_object().is_some_and(|scripted| {
                                scripted.script_asset().is_some() && !scripted.inputs_hydrated()
                            })
                        })
                        .unwrap_or(false);
                    if needs_initial_hydration {
                        if !defer_cold_hydration_if_batched(&object) {
                            Artboard::init_one_scripted_object(&object);
                        }
                    } else {
                        ScriptedObject::set_artboard_input_occurrence(&object, name, source);
                    }
                }
                None => {
                    ScriptedObject::clear_artboard_input_occurrence(&object, name);
                }
            }
        }
        owner.notify_property_changed(ScriptInputArtboardBase::ARTBOARD_ID_PROPERTY_KEY);
        true
    }

    pub fn artboard_id_changed(&mut self) {
        let artboard_id = self.base.artboard_id();
        let resolved_artboard = if artboard_id == u32::MAX {
            None
        } else {
            let file = resolve_file(
                self.base.artboard_handle().as_ref(),
                self.file.as_ref(),
                self.script_input.scripted_object().as_ref(),
            );
            let Some(file) = file else {
                return;
            };
            if self.file.is_none() {
                self.file = Some(file.clone());
            }
            file.with_file(|file| file.artboard_handle(artboard_id as usize))
                .flatten()
        };
        self.artboard_referencer
            .set_referenced_artboard(resolved_artboard.clone());
        if resolved_artboard.is_some() {
            self.sync_referenced_artboard();
        } else if let Some(object) = self.script_input.scripted_object() {
            ScriptedObject::clear_artboard_input_occurrence(&object, self.name().to_owned());
        }
    }

    pub fn update_artboard(&mut self, view_model_instance_artboard: Option<CoreHandle>) {
        let parent_artboard = self.base.artboard_handle();
        if let Some(referenced_artboard) = ArtboardReferencer::find_artboard(
            view_model_instance_artboard,
            parent_artboard,
            self.file.clone(),
        ) {
            self.artboard_referencer
                .set_referenced_artboard(Some(referenced_artboard));
            self.sync_referenced_artboard();
        }
    }

    pub fn referenced_artboard_id(&self) -> i32 {
        self.base.artboard_id() as i32
    }
}

impl ScriptInputBehavior for ScriptInputArtboard {
    fn script_input(&self) -> &ScriptInput {
        &self.script_input
    }

    fn script_input_mut(&mut self) -> &mut ScriptInput {
        &mut self.script_input
    }

    fn validate_for_script_init(&self) -> bool {
        ScriptInputArtboard::validate_for_script_init(self)
    }

    fn init_scripted_value(&mut self) {
        ScriptInputArtboard::init_scripted_value(self);
    }

    fn validate_for_cold_script_init(&self) -> bool {
        ScriptInputArtboard::validate_for_cold_script_init(self)
    }

    fn hydrate_script_input(&mut self) -> bool {
        ScriptInputArtboard::hydrate_script_input(self)
    }

    fn validate_hydration_prerequisites(&self) -> bool {
        ScriptInputArtboard::validate_hydration_prerequisites(self)
    }
}

impl ArtboardReferencerBehavior for ScriptInputArtboard {
    fn artboard_referencer(&self) -> &ArtboardReferencer {
        &self.artboard_referencer
    }

    fn artboard_referencer_mut(&mut self) -> &mut ArtboardReferencer {
        &mut self.artboard_referencer
    }

    fn referenced_artboard_id(&self) -> i32 {
        ScriptInputArtboard::referenced_artboard_id(self)
    }
}

impl CoreArtboardReferencer for ScriptInputArtboard {
    fn core(&mut self) -> &mut Core {
        &mut self.base.base.base.base.base.base
    }

    fn core_type(&self) -> u16 {
        ScriptInputArtboardBase::TYPE_KEY
    }
}

impl ScriptInputArtboardBaseCallbacks for ScriptInputArtboard {
    fn notify_property_changed(&mut self, property_key: u16) {
        self.base
            .base
            .base
            .base
            .base
            .base
            .notify_property_changed(property_key);
    }

    fn artboard_id_changed(&mut self) {
        ScriptInputArtboard::artboard_id_changed(self);
    }
}

impl Drop for ScriptInputArtboard {
    fn drop(&mut self) {
        if let (Some(this), Some(object)) =
            (self.base.handle(), self.script_input.scripted_object())
        {
            object.with_mut(|object| object.scripted_object_remove_property(&this));
        }
        self.artboard_referencer.set_referenced_artboard(None);
    }
}

impl std::ops::Deref for ScriptInputArtboard {
    type Target = ScriptInputArtboardBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for ScriptInputArtboard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

struct ReferencedArtboardSync {
    object: CoreHandle,
    name: String,
    artboard: CoreHandle,
}

impl ReferencedArtboardSync {
    fn apply(self) {
        crate::mechanical_port::source::scripted::scripted_object::ScriptedObject::set_artboard_input_occurrence(
            &self.object,
            self.name,
            self.artboard,
        );
    }
}
