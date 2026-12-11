use std::{
    any::Any,
    cell::{Cell, RefCell},
    hash::{Hash, Hasher},
    rc::{Rc, Weak},
};

use crate::mechanical_port::source::generated::core_registry::CoreRegistryObject;
use crate::mechanical_port::source::{
    component_dirt::ComponentDirt, core::binary_reader::BinaryReader, core_context::CoreContext,
    data_bind::data_bind::DataBind, importers::import_stack::ImportStack, math::mat2d::Mat2D,
    status_code::StatusCode,
};

pub mod binary_data_reader;
pub mod binary_reader;
pub mod binary_stream;
pub mod binary_writer;
pub mod field_types;
pub mod id;
pub mod type_conversions;
pub mod vector_binary_stream;
pub mod vector_binary_writer;

pub type CoreTypeKey = u16;

/// A clone definition and its optional completion after arena identity exists.
pub type CoreCloneParts = (
    Option<Box<dyn CoreObject>>,
    Option<fn(&CoreHandle, &CoreHandle) -> bool>,
);

/// The generated C++ `T::typeKey` used by `Core::is<T>()`.
///
/// This belongs to source types, including abstract base owners, rather than
/// object instances. Type queries can therefore use an occurrence's cached
/// subtype predicate without constructing or borrowing an owner.
pub trait CoreType {
    const TYPE_KEY: CoreTypeKey;
}

/// Dynamic behavior retained by one arena-owned Rive object occurrence.
///
/// Concrete owners implement this together with `CoreRegistryObject`. The
/// arena is the owner; cross-object references retain only `CoreHandle`, so a
/// graph cycle cannot keep an artboard occurrence alive.
pub trait CoreObject: CoreRegistryObject + Any {
    fn painted_world_bounds(
        &mut self,
        out: &mut crate::mechanical_port::source::math::aabb::Aabb,
    ) -> crate::mechanical_port::source::drawable::BoundsFidelity {
        if let Some(owner) = self
            .as_registry_any_mut()
            .downcast_mut::<crate::mechanical_port::source::shapes::shape::Shape>()
        {
            return owner.painted_world_bounds(out);
        }
        if let Some(owner) = self
            .as_registry_any_mut()
            .downcast_mut::<crate::mechanical_port::source::shapes::image::Image>()
        {
            return owner.painted_world_bounds(out);
        }
        if let Some(owner) = self
            .as_registry_any_mut()
            .downcast_mut::<crate::mechanical_port::source::text::text::Text>()
        {
            return owner.painted_world_bounds(out);
        }
        if let Some(owner) =
            self.as_registry_any_mut()
                .downcast_mut::<crate::mechanical_port::source::text::text_input::TextInput>()
        {
            return owner.painted_world_bounds(out);
        }
        if let Some(owner)=self.as_registry_any_mut().downcast_mut::<crate::mechanical_port::source::foreground_layout_drawable::ForegroundLayoutDrawable>() { return owner.painted_world_bounds(out); }
        if let Some(owner) =
            self.as_registry_any_mut()
                .downcast_mut::<crate::mechanical_port::source::nested_artboard::NestedArtboard>()
        {
            return owner.painted_world_bounds(out);
        }
        // Artboard inherits LayoutComponent's virtual bounds implementation.
        if let Some(owner) = self.as_layout_component_mut() {
            return owner.painted_world_bounds(out);
        }
        crate::mechanical_port::source::drawable::BoundsFidelity::None
    }
    fn core(&self) -> &Core;
    fn core_mut(&mut self) -> &mut Core;
    fn core_type(&self) -> CoreTypeKey;
    fn is_type_of(&self, type_key: CoreTypeKey) -> bool {
        let concrete = self.core_type();
        concrete == type_key || Core::has_ancestor(concrete, type_key)
    }
    /// The generated type test is immutable vtable metadata. Retaining its
    /// function permits a base method to query its dynamic type while the
    /// concrete owner is already borrowed for that same method invocation.
    fn type_predicate(&self) -> fn(CoreTypeKey) -> bool;
    fn deserialize(&mut self, property_key: u16, reader: &mut BinaryReader<'_>) -> bool;
    fn clone_boxed(&self) -> Option<Box<dyn CoreObject>> {
        None
    }
    /// Prepare an occurrence clone while the source receiver is already borrowed.
    /// The default preserves the public clone helpers and their evaluation order.
    /// Native overrides may defer source fields until the completion callback;
    /// custom owners forwarding only the existing helpers retain their old route.
    fn clone_occurrence_parts(&self) -> CoreCloneParts {
        (self.clone_boxed(), self.clone_completion_handler())
    }
    fn validate(&mut self, context: &mut dyn CoreContext) -> bool {
        crate::mechanical_port::source::generated::core_registry::CoreCapabilities::lifecycle_validate(
            self,
            context,
        )
        .unwrap_or_else(|| self.core_mut().validate(context))
    }
    fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        // C++ permits a malformed-but-valid ContainerComponent to name itself
        // as its parent. Component::onAddedDirty installs that self edge before
        // the derived lifecycle method continues. Do the same through the
        // already-borrowed concrete owner: following its CoreHandle here would
        // reborrow this arena slot and panic instead of preserving the C++
        // object graph.
        if let Some(this) = self
            .as_component_mut()
            .and_then(|component| component.prepare_self_parent_on_added_dirty(context))
        {
            if let Some(range) = self
                .as_registry_any_mut()
                .downcast_mut::<crate::mechanical_port::source::text::text_modifier_range::TextModifierRange>()
            {
                range.add_child(this);
            } else if let Some(container) = self.as_container_component_mut() {
                container.add_child(this);
            }
        }
        let code = crate::mechanical_port::source::generated::core_registry::CoreCapabilities::lifecycle_on_added_dirty(
            self,
            context,
        )
        .unwrap_or_else(|| self.core_mut().on_added_dirty(context));
        if code == StatusCode::Ok {
            if self.as_intrinsically_sizeable_mut().is_some() {
                if let Some(host) = self.core().handle() {
                    crate::source::layout::picture_layout_mode::geometry(host);
                }
            }
        }
        code
    }
    fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = crate::mechanical_port::source::generated::core_registry::CoreCapabilities::lifecycle_on_added_clean(
            self,
            context,
        )
        .unwrap_or_else(|| self.core_mut().on_added_clean(context));
        if code == StatusCode::Ok && self.as_intrinsically_sizeable_mut().is_some() {
            if let Some(host) = self.core().handle() {
                crate::source::layout::picture_layout_mode::attached(host);
            }
        }
        code
    }
    fn import(&mut self, import_stack: &mut ImportStack) -> StatusCode {
        crate::mechanical_port::source::generated::core_registry::CoreCapabilities::lifecycle_import(
            self,
            import_stack,
        )
        .unwrap_or_else(|| self.core_mut().import(import_stack))
    }

    /// Virtual slot ownership, evaluated before import can fail.
    fn claims_artboard_slot(&self, import_stack: &mut ImportStack) -> bool {
        use crate::mechanical_port::source::generated::{
            animation::keyframe_interpolator_base::KeyFrameInterpolatorBase,
            constraints::scrolling::scroll_physics_base::ScrollPhysicsBase,
            inputs::user_input_base::UserInputBase,
        };
        if let Some(artboard) = self.as_artboard() {
            return artboard.claims_artboard_slot(import_stack);
        }
        if CoreObject::is_type_of(self, ScrollPhysicsBase::TYPE_KEY) {
            return false;
        }
        macro_rules! script_input {
            ($module:ident, $owner:ident) => {
                if let Some(input) = self
                    .as_any()
                    .downcast_ref::<crate::source::$module::$owner>()
                {
                    return input.claims_artboard_slot(import_stack);
                }
            };
        }
        script_input!(script_input_artboard, ScriptInputArtboard);
        script_input!(script_input_boolean, ScriptInputBoolean);
        script_input!(script_input_color, ScriptInputColor);
        script_input!(script_input_number, ScriptInputNumber);
        script_input!(script_input_string, ScriptInputString);
        script_input!(script_input_trigger, ScriptInputTrigger);
        script_input!(
            script_input_viewmodel_property,
            ScriptInputViewModelProperty
        );
        if let Some(input) = self
            .as_any()
            .downcast_ref::<crate::script_input_media::ScriptInputImage>()
        {
            return input.claims_artboard_slot(import_stack);
        }
        if let Some(input) = self
            .as_any()
            .downcast_ref::<crate::script_input_media::ScriptInputVideo>()
        {
            return input.claims_artboard_slot(import_stack);
        }
        if let Some(component) = self.as_component() {
            return component.claims_artboard_slot(import_stack);
        }
        if CoreObject::is_type_of(self, KeyFrameInterpolatorBase::TYPE_KEY) {
            return crate::source::animation::keyframe_interpolator::KeyFrameInterpolator::claims_artboard_slot(import_stack);
        }
        if CoreObject::is_type_of(self, UserInputBase::TYPE_KEY) {
            return crate::source::inputs::user_input::UserInput::claims_artboard_slot(
                import_stack,
            );
        }
        false
    }

    fn set_core_handle(&mut self, handle: CoreHandle) {
        self.core_mut().set_handle(handle.clone());
        if let Some(artboard) = self.as_artboard_mut() {
            artboard.data_bind_container.set_owner(handle.clone());
        } else if let Some(converter) = self.as_data_converter_mut() {
            converter.data_binds.set_owner(handle.clone());
        }
        if let Some(referencer) = self.as_file_asset_referencer_mut() {
            referencer.attach(handle);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self.as_registry_any()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self.as_registry_any_mut()
    }
}

/// Weak aliases of the existing fields read by a Text background while its
/// Text or TextStylePaint ancestor is already borrowed by a renderer callback.
enum CoreTextReadProjection {
    Text(Weak<Cell<Mat2D>>),
    TextStylePaint(Weak<RefCell<Option<CoreHandle>>>),
}

// Slot reuse shares only retirement accounting, not payload storage. Open
// metadata callbacks can remove and reuse their index before dropping the arena;
// their existing lease interval must still protect the replacement occurrence.
#[derive(Default)]
struct CoreRetirementDomain {
    leases: Cell<usize>,
    current: RefCell<Weak<CoreHandleIdentity>>,
    pending: RefCell<Option<CorePendingRetirement>>,
}

// A replacement may implement set_core_handle without retaining its identity.
// Keep that pending payload alive until the last metadata lease exits. Taking
// this owner out of the domain before cleanup breaks the temporary cycle and
// gives unwinding the same retirement work as a normal return.
struct CorePendingRetirement(Rc<CoreHandleIdentity>);

impl Drop for CorePendingRetirement {
    fn drop(&mut self) {
        self.0.slot.retire_if_idle();
    }
}

// Canonical access fields occupy one inline region. The immutable occurrence
// generation is distinct from the mutable retirement generation; neither is a
// copy or cache. Keep the object at its original field destruction position.
#[repr(C)]
struct CoreAccessFields {
    identity_generation: u64,
    generation: Cell<u64>,
    object: RefCell<Option<Box<dyn CoreObject>>>,
    retirement_pending: Cell<bool>,
    occupied: Cell<bool>,
    core_type: Cell<CoreTypeKey>,
}

struct CoreArenaSlot {
    // The arena owns payload lifetime; handles retain only allocation storage.
    retirement: Rc<CoreRetirementDomain>,
    property_observers: RefCell<Weak<PropertyObservers>>,
    source_global_id: Cell<Option<u32>>,
    type_predicate: Cell<Option<fn(CoreTypeKey) -> bool>>,
    component_graph_order: Cell<Option<u32>>,
    text_read_projection: RefCell<Option<CoreTextReadProjection>>,
    artboard_dirty:
        RefCell<Option<crate::mechanical_port::source::artboard::RuntimeArtboardDirtyHandle>>,
    data_bind_container: RefCell<
        Option<crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainer>,
    >,
    hot: CoreAccessFields,
    // The initialized Artboard graph this Component belongs to (its index is
    // component_graph_order). Cleared at retirement to break the cycle.
    component_graph:
        Cell<Option<Rc<crate::mechanical_port::source::component_graph::ComponentGraph>>>,
    runtime_artboard:
        RefCell<Option<Weak<RefCell<crate::mechanical_port::source::artboard::ArtboardInstance>>>>,
    // Whether `runtime_artboard` is set, so liveness reads of every other
    // slot skip its borrow.
    hosts_runtime_artboard: Cell<bool>,
}

impl std::ops::Deref for CoreArenaSlot {
    type Target = CoreAccessFields;

    fn deref(&self) -> &Self::Target {
        &self.hot
    }
}

impl CoreArenaSlot {
    fn vacant(generation: u64, retirement: Rc<CoreRetirementDomain>) -> Self {
        Self {
            retirement,
            property_observers: RefCell::new(Weak::new()),
            source_global_id: Cell::new(None),
            type_predicate: Cell::new(None),
            component_graph_order: Cell::new(None),
            text_read_projection: RefCell::new(None),
            artboard_dirty: RefCell::new(None),
            data_bind_container: RefCell::new(None),
            hot: CoreAccessFields {
                identity_generation: generation,
                generation: Cell::new(generation),
                object: RefCell::new(None),
                retirement_pending: Cell::new(false),
                occupied: Cell::new(false),
                core_type: Cell::new(0),
            },
            component_graph: Cell::new(None),
            runtime_artboard: RefCell::new(None),
            hosts_runtime_artboard: Cell::new(false),
        }
    }
    /// Mark this occurrence retired in its Artboard graph (so cascades and the
    /// walk see it as gone without visiting this slot), then drop the graph.
    fn retire_component_graph_member(&self) {
        let order = self.component_graph_order.take();
        if let (Some(graph), Some(order)) = (self.component_graph.take(), order) {
            graph.mark_retired(order);
        }
    }

    fn lease(&self) -> CoreSlotLease<'_> {
        self.retirement.leases.set(
            self.retirement
                .leases
                .get()
                .checked_add(1)
                .expect("Core slot lease overflow"),
        );
        CoreSlotLease(self)
    }

    #[inline(never)]
    fn retire_after_lease(&self) {
        // Any lease spanning a pending replacement belongs to an owner
        // already retired by reuse. Release the pending field guard before
        // cleanup, retaining the removed owner locally through unwinding.
        let pending = if self.retirement.leases.get() == 0 {
            self.retirement.pending.borrow_mut().take()
        } else {
            None
        };
        self.retire_if_idle();
        drop(pending);
    }

    // This is cold: a normal access only checks retirement_pending on exit.
    // A Ref/RefMut still in scope pins its payload just as the old temporary
    // strong slot reference did. Do not gate accesses on arena liveness.
    fn retire_if_idle(&self) {
        if !self.retirement_pending.get() || self.retirement.leases.get() != 0 {
            return;
        }
        let Ok(mut object) = self.object.try_borrow_mut() else {
            return;
        };
        self.retirement_pending.set(false);
        self.generation.set(self.generation.get().wrapping_add(1));
        self.occupied.set(false);
        self.source_global_id.set(None);
        self.core_type.set(0);
        self.type_predicate.set(None);
        self.retire_component_graph_member();

        // First invalidate identity, then release fields in their original
        // declaration order. An aggregate's drop glue also releases later
        // fields when a destructor unwinds. No user destructor runs while a
        // slot RefCell guard is held.
        let retired = RetiredCoreSlot {
            _property_observers: self.property_observers.take(),
            _text_read_projection: self.text_read_projection.take(),
            _artboard_dirty: self.artboard_dirty.take(),
            _data_bind_container: self.data_bind_container.take(),
            _object: object.take(),
            _runtime_artboard: {
                self.hosts_runtime_artboard.set(false);
                self.runtime_artboard.take()
            },
        };
        drop(object);
        drop(retired);
    }
}

struct RetiredCoreSlot {
    _property_observers: Weak<PropertyObservers>,
    _text_read_projection: Option<CoreTextReadProjection>,
    _artboard_dirty: Option<crate::mechanical_port::source::artboard::RuntimeArtboardDirtyHandle>,
    _data_bind_container:
        Option<crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainer>,
    _object: Option<Box<dyn CoreObject>>,
    _runtime_artboard:
        Option<Weak<RefCell<crate::mechanical_port::source::artboard::ArtboardInstance>>>,
}

// Each vector element releases its own payload. Do not mark every sibling
// dead up front: earlier destructors can still observe later live slots.
// Vec's element drop glue continues with later owners on a single unwind.
struct CoreSlotOwner(Rc<CoreHandleIdentity>);

impl std::ops::Deref for CoreSlotOwner {
    type Target = CoreArenaSlot;

    fn deref(&self) -> &Self::Target {
        &self.0.slot
    }
}

impl Drop for CoreSlotOwner {
    fn drop(&mut self) {
        let slot = &self.0.slot;
        slot.retirement_pending.set(true);
        if slot.retirement.leases.get() != 0 {
            let is_current = slot.retirement.current.borrow().as_ptr() == Rc::as_ptr(&self.0);
            if is_current {
                let mut pending = slot.retirement.pending.borrow_mut();
                if pending.is_none() {
                    *pending = Some(CorePendingRetirement(Rc::clone(&self.0)));
                }
            }
        }
        slot.retire_if_idle();
    }
}

// Metadata operations may call an open type predicate or drop a replaced
// retained field. Preserve their complete old slot-retention interval without
// adding this counter to ordinary authored with/with_mut accesses.
struct CoreSlotLease<'a>(&'a CoreArenaSlot);

impl std::ops::Deref for CoreSlotLease<'_> {
    type Target = CoreArenaSlot;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl Drop for CoreSlotLease<'_> {
    fn drop(&mut self) {
        let retirement = &self.0.retirement;
        retirement.leases.set(retirement.leases.get() - 1);
        if self.0.retirement_pending.get() {
            self.0.retire_after_lease();
        }
    }
}

struct CoreBorrowRelease<'a>(&'a CoreArenaSlot);

#[cfg(any(test, feature = "testing"))]
std::thread_local! {
    static LEASES: Cell<u64> = const { Cell::new(0) };
}

/// Receivers lent by `CoreHandle::with` and `with_mut` on this thread.
#[cfg(any(test, feature = "testing"))]
pub fn leases() -> u64 {
    LEASES.with(Cell::get)
}

impl Drop for CoreBorrowRelease<'_> {
    fn drop(&mut self) {
        #[cfg(any(test, feature = "testing"))]
        LEASES.with(|leases| leases.set(leases.get() + 1));
        if self.0.retirement_pending.get() {
            self.0.retire_if_idle();
        }
    }
}

#[derive(Default)]
struct CoreArenaInner {
    slots: Vec<CoreSlotOwner>,
    free: Vec<usize>,
}

/// Single-threaded owner for one imported Rive object graph.
///
/// This deliberately follows the existing Rust runtime's occurrence-arena
/// boundary. Each slot has its own `RefCell`, rather than borrowing the whole
/// arena, because pinned callbacks may resolve and mutate another occurrence
/// while the current occurrence is borrowed.
#[derive(Clone)]
pub struct CoreArena {
    inner: Weak<RefCell<CoreArenaInner>>,
    owner: Option<Rc<RefCell<CoreArenaInner>>>,
}

impl Default for CoreArena {
    fn default() -> Self {
        Self::from_inner(Rc::new(RefCell::new(CoreArenaInner::default())))
    }
}

impl CoreArena {
    fn from_inner(owner: Rc<RefCell<CoreArenaInner>>) -> Self {
        Self {
            inner: Rc::downgrade(&owner),
            owner: Some(owner),
        }
    }
    /// A source Artboard resolves the File's objects but does not own the File
    /// arena that owns that same Artboard.
    pub fn weak_handle(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            owner: None,
        }
    }
    /// Runtime instances retain their definitions and cloned occurrences even
    /// when the importing File handle is released.
    pub fn strong_handle(&self) -> Self {
        Self::from_inner(self.inner.upgrade().expect("live Core graph owner"))
    }
    /// An instance's root is the same typed Artboard owned by its runtime
    /// handle. The arena retains only a weak link, while that Artboard retains
    /// the graph arena; registering its root therefore creates no owner cycle.
    pub(crate) fn insert_runtime_artboard(
        &self,
        artboard: Weak<RefCell<crate::mechanical_port::source::artboard::ArtboardInstance>>,
    ) -> CoreHandle {
        let arena = self.inner.upgrade().expect("live runtime Artboard arena");
        let mut inner = arena.borrow_mut();
        let index = inner.slots.len();
        let identity = CoreHandleIdentity::new(
            self.inner.clone(),
            index,
            0,
            Rc::new(CoreRetirementDomain::default()),
        );
        let slot = &identity.slot;
        slot.core_type
            .set(crate::mechanical_port::source::generated::artboard_base::ArtboardBase::TYPE_KEY);
        slot.type_predicate.set(Some(
            crate::mechanical_port::source::generated::artboard_base::ArtboardBase::is_type_of,
        ));
        slot.occupied.set(true);
        if let Some(root) = artboard.upgrade() {
            let root = root.borrow();
            slot.component_graph_order.set(Some(0));
            *slot.artboard_dirty.borrow_mut() = Some(root.base.dirty_handle());
        }
        *slot.runtime_artboard.borrow_mut() = Some(artboard);
        slot.hosts_runtime_artboard.set(true);
        inner.slots.push(CoreSlotOwner(Rc::clone(&identity)));
        CoreHandle { identity }
    }
    pub fn insert<T: CoreObject>(&self, value: T) -> CoreHandle {
        self.insert_boxed(Box::new(value))
    }

    pub fn insert_boxed(&self, mut value: Box<dyn CoreObject>) -> CoreHandle {
        let arena = self.inner.upgrade().expect("live Core graph insertion");
        let (handle, previous_owner) = {
            let mut inner = arena.borrow_mut();
            if let Some(index) = inner.free.pop() {
                let previous = &inner.slots[index];
                let generation = previous.generation.get();
                let retirement = Rc::clone(&previous.retirement);
                let identity =
                    CoreHandleIdentity::new(self.inner.clone(), index, generation, retirement);
                let previous_owner =
                    std::mem::replace(&mut inner.slots[index], CoreSlotOwner(Rc::clone(&identity)));
                (CoreHandle { identity }, Some(previous_owner))
            } else {
                let index = inner.slots.len();
                let identity = CoreHandleIdentity::new(
                    self.inner.clone(),
                    index,
                    0,
                    Rc::new(CoreRetirementDomain::default()),
                );
                inner.slots.push(CoreSlotOwner(Rc::clone(&identity)));
                (CoreHandle { identity }, None)
            }
        };
        // The old retirement owner may execute cleanup; never drop it while
        // the arena's table is borrowed. Its generation was captured above.
        drop(previous_owner);
        let slot = &handle.identity.slot;
        slot.source_global_id.set(None);
        *slot.property_observers.borrow_mut() = Weak::new();
        slot.core_type.set(value.core_type());
        slot.type_predicate.set(Some(value.type_predicate()));
        slot.component_graph_order.set(
            value
                .as_component()
                .map(|component| component.graph_order()),
        );
        *slot.artboard_dirty.borrow_mut() =
            value.as_artboard().map(|artboard| artboard.dirty_handle());
        *slot.text_read_projection.borrow_mut() = if let Some(text) = value.as_text() {
            Some(CoreTextReadProjection::Text(
                text.shape_world_transform_weak(),
            ))
        } else if CoreObject::is_type_of(
            value.as_ref(),
            crate::mechanical_port::source::generated::text::text_style_paint_base::TextStylePaintBase::TYPE_KEY,
        ) {
            Some(CoreTextReadProjection::TextStylePaint(
                value
                    .as_component_mut()
                    .expect("TextStylePaint inherits Component")
                    .text_style_parent_weak(),
            ))
        } else {
            None
        };
        value.set_core_handle(handle.clone());
        let previous = slot.object.replace(Some(value));
        slot.occupied.set(true);
        debug_assert!(previous.is_none(), "CoreArena reused an occupied slot");
        handle
    }

    /// Nuxie: source capability queries read existing concrete-type metadata.
    /// This does not allocate or keep a second inventory in record-free files.
    pub(crate) fn contains_types(&self, types: std::ops::RangeInclusive<CoreTypeKey>) -> bool {
        self.inner.upgrade().is_some_and(|arena| {
            arena.borrow().slots.iter().any(|slot| {
                slot.occupied.get()
                    && !slot.retirement_pending.get()
                    && types.contains(&slot.core_type.get())
            })
        })
    }

    pub fn contains(&self, handle: &CoreHandle) -> bool {
        handle.belongs_to(self) && handle.is_alive()
    }

    pub fn remove(&self, handle: &CoreHandle) -> Option<Box<dyn CoreObject>> {
        if !handle.belongs_to(self) {
            return None;
        }
        let arena = self.inner.upgrade()?;
        let identity = {
            let inner = arena.borrow();
            Rc::clone(&inner.slots.get(handle.identity.index)?.0)
        };
        let slot = &identity.slot;
        if slot.generation.get() != handle.identity.slot.hot.identity_generation {
            return None;
        }
        let mut value = slot.object.borrow_mut().take()?;
        // Intrusive links must be spliced while this generation is still
        // resolvable. The removed box can outlive its arena identity.
        if let Some(bind) = value.as_data_bind_mut() {
            bind.unsubscribe_target();
        }
        value.core_mut().detach_property_observers();
        *slot.property_observers.borrow_mut() = Weak::new();
        slot.data_bind_container.borrow_mut().take();
        slot.artboard_dirty.borrow_mut().take();
        slot.text_read_projection.borrow_mut().take();
        slot.retire_component_graph_member();
        slot.source_global_id.set(None);
        slot.occupied.set(false);
        slot.generation.set(slot.generation.get().wrapping_add(1));
        arena.borrow_mut().free.push(handle.identity.index);
        Some(value)
    }

    pub(crate) fn retire_runtime_artboard(&self, handle: &CoreHandle) {
        if !handle.belongs_to(self) {
            return;
        }
        let Some(arena) = self.inner.upgrade() else {
            return;
        };
        let Some(slot) = handle.slot() else {
            return;
        };
        let hosted = slot.runtime_artboard.borrow_mut().take();
        slot.hosts_runtime_artboard.set(false);
        if hosted.is_none() {
            return;
        }
        slot.data_bind_container.borrow_mut().take();
        slot.artboard_dirty.borrow_mut().take();
        slot.text_read_projection.borrow_mut().take();
        slot.retire_component_graph_member();
        slot.source_global_id.set(None);
        slot.occupied.set(false);
        slot.generation.set(slot.generation.get().wrapping_add(1));
        arena.borrow_mut().free.push(handle.identity.index);
    }

    #[cfg(feature = "test-support")]
    pub fn count_instances(&self, type_key: CoreTypeKey) -> usize {
        self.inner.upgrade().map_or(0, |arena| {
            arena
                .borrow()
                .slots
                .iter()
                .filter(|slot| {
                    slot.occupied.get()
                        && slot
                            .type_predicate
                            .get()
                            .is_some_and(|is_type| is_type(type_key))
                })
                .count()
        })
    }

    pub fn len(&self) -> usize {
        let Some(arena) = self.inner.upgrade() else {
            return 0;
        };
        arena
            .borrow()
            .slots
            .iter()
            .filter(|slot| slot.occupied.get())
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Opaque stable identity for one occurrence in a `CoreArena`.
///
/// The arena alone owns payload lifetime. Handles retain stable slot storage;
/// arena retirement empties it even when graph links form cycles. Generation
/// checks keep removed occurrences stale after slot reuse.
#[derive(Clone)]
pub struct CoreHandle {
    identity: Rc<CoreHandleIdentity>,
}

// Identity and payload storage share an allocation, but the arena alone owns
// the payload lifetime. Every reused index gets a fresh immutable occurrence;
// only its metadata retirement domain and address token span generations.
struct CoreHandleIdentity {
    arena: Weak<RefCell<CoreArenaInner>>,
    index: usize,
    slot: CoreArenaSlot,
}

impl CoreHandleIdentity {
    fn new(
        arena: Weak<RefCell<CoreArenaInner>>,
        index: usize,
        generation: u64,
        retirement: Rc<CoreRetirementDomain>,
    ) -> Rc<Self> {
        let identity = Rc::new(Self {
            arena,
            index,
            slot: CoreArenaSlot::vacant(generation, retirement),
        });
        *identity.slot.retirement.current.borrow_mut() = Rc::downgrade(&identity);
        identity
    }
}

impl CoreHandle {
    pub(crate) fn notify_property_changed(&self, property_key: u16) {
        if let Some(observers) = self.property_observers() {
            observers.notify(property_key);
        }
    }
    pub(crate) fn property_observers(&self) -> Option<Rc<PropertyObservers>> {
        self.slot()?.property_observers.borrow().upgrade()
    }

    pub(crate) fn ensure_property_observers(&self) -> Option<Rc<PropertyObservers>> {
        if let Some(observers) = self.property_observers() {
            return Some(observers);
        }
        self.with_mut(|owner| owner.core_mut().ensure_property_observers())
    }
    /// Stable allocation identity for source tables that hash object addresses.
    /// This does not dereference the slot; equality still checks its generation.
    pub(crate) fn slot_address(&self) -> usize {
        Rc::as_ptr(&self.identity.slot.retirement) as usize
    }
    pub(crate) fn bind_component_graph(
        &self,
        graph: Rc<crate::mechanical_port::source::component_graph::ComponentGraph>,
    ) {
        self.identity.slot.component_graph.set(Some(graph));
    }

    /// Detach a live component from its current `ComponentGraph` when a rebuild
    /// leaves it out (for example, while its row subtree is asleep).
    pub(crate) fn unbind_component_graph(&self) {
        self.identity.slot.component_graph.set(None);
        self.identity.slot.component_graph_order.set(None);
    }

    /// The graph and graph order of a live member, read without borrowing
    /// the payload.
    #[inline]
    pub(crate) fn component_graph(
        &self,
    ) -> Option<(
        Rc<crate::mechanical_port::source::component_graph::ComponentGraph>,
        u32,
    )> {
        let slot = &self.identity.slot;
        if slot.generation.get() != slot.identity_generation {
            return None;
        }
        let graph = slot.component_graph.take()?;
        let result = Rc::clone(&graph);
        slot.component_graph.set(Some(graph));
        Some((result, slot.component_graph_order.get()?))
    }

    pub fn identity_key(&self) -> (usize, usize, u64) {
        (
            self.identity.arena.as_ptr() as usize,
            self.identity.index,
            self.identity.slot.hot.identity_generation,
        )
    }
    pub(crate) fn source_global_id(&self) -> Option<u32> {
        self.slot()?.source_global_id.get()
    }
    pub(crate) fn set_source_global_id(&self, value: u32) -> bool {
        let Some(slot) = self.slot() else {
            return false;
        };
        slot.source_global_id.set(Some(value));
        true
    }
    pub fn component_graph_order(&self) -> Option<u32> {
        self.slot()?.component_graph_order.get()
    }
    pub fn data_bind_container(
        &self,
    ) -> Option<crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainer>
    {
        self.slot()?.data_bind_container.borrow().clone()
    }
    /// This slot's binding container, read without a lease or a copy;
    /// `read` must run no callbacks.
    #[inline]
    pub(crate) fn with_data_bind_container<R>(
        &self,
        read: impl FnOnce(
            &crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainer,
        ) -> R,
    ) -> Option<R> {
        let slot = &self.identity.slot;
        if slot.generation.get() != slot.hot.identity_generation {
            return None;
        }
        slot.data_bind_container.borrow().as_ref().map(read)
    }
    pub fn set_data_bind_container(
        &self,
        container: crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainer,
    ) {
        if let Some(slot) = self.slot() {
            *slot.data_bind_container.borrow_mut() = Some(container);
        }
    }
    pub(crate) fn set_component_graph_order(&self, order: u32) {
        if let Some(slot) = self.slot() {
            slot.component_graph_order.set(Some(order));
        }
    }
    pub fn artboard_dirty_handle(
        &self,
    ) -> Option<crate::mechanical_port::source::artboard::RuntimeArtboardDirtyHandle> {
        self.slot()?.artboard_dirty.borrow().clone()
    }

    pub(crate) fn text_shape_world_transform(&self) -> Option<Mat2D> {
        let slot = self.slot()?;
        if !slot.occupied.get() {
            return None;
        }
        let projection = slot.text_read_projection.borrow();
        let CoreTextReadProjection::Text(transform) = projection.as_ref()? else {
            return None;
        };
        Some(transform.upgrade()?.get())
    }

    pub(crate) fn text_style_parent(&self) -> Option<CoreHandle> {
        let slot = self.slot()?;
        if !slot.occupied.get() {
            return None;
        }
        let projection = slot.text_read_projection.borrow();
        let CoreTextReadProjection::TextStylePaint(parent) = projection.as_ref()? else {
            return None;
        };
        let parent = parent.upgrade()?;
        let handle = parent.borrow().clone();
        handle
    }

    fn belongs_to(&self, arena: &CoreArena) -> bool {
        Weak::ptr_eq(&self.identity.arena, &arena.inner)
    }

    fn slot(&self) -> Option<CoreSlotLease<'_>> {
        (self.identity.slot.generation.get() == self.identity.slot.hot.identity_generation)
            .then(|| self.identity.slot.lease())
    }

    /// Whether an authored object still occupies this handle's slot: what
    /// `with` checks before lending it. Unlike `is_alive`, it does not consult
    /// a runtime Artboard root's owner.
    #[inline]
    pub(crate) fn is_occupied(&self) -> bool {
        let slot = &self.identity.slot;
        slot.generation.get() == slot.hot.identity_generation && slot.occupied.get()
    }

    /// Whether an authored object occupies this slot with no retirement
    /// pending: a loan of it would succeed and its release would run nothing.
    #[inline]
    pub(crate) fn is_occupied_settled(&self) -> bool {
        let slot = &self.identity.slot;
        slot.generation.get() == slot.hot.identity_generation
            && slot.occupied.get()
            && !slot.retirement_pending.get()
    }

    /// The occupying object's concrete type key, read without a lease (so
    /// without the deferred-retirement check a lease's release runs). For hot
    /// classification that runs nothing while it reads.
    #[inline]
    pub(crate) fn occupied_core_type(&self) -> Option<CoreTypeKey> {
        let slot = &self.identity.slot;
        (slot.generation.get() == slot.hot.identity_generation && slot.occupied.get())
            .then(|| slot.core_type.get())
    }

    #[inline]
    pub fn is_alive(&self) -> bool {
        self.read_slot(|slot| Some(Self::slot_is_alive(slot)))
            .unwrap_or(false)
    }

    pub fn is_type_of(&self, type_key: CoreTypeKey) -> bool {
        // The predicate runs under a lease: one that removes or reuses this
        // slot leaves it pinned until the predicate returns.
        let Some(slot) = self.slot() else {
            return false;
        };
        Self::slot_is_alive(&slot)
            && slot
                .type_predicate
                .get()
                .is_some_and(|predicate| predicate(type_key))
    }

    /// Existing immutable registration metadata, checked for this generation
    /// and a live owner without borrowing the object's mutable contents.
    #[inline]
    pub(crate) fn type_metadata(&self) -> Option<(CoreTypeKey, fn(CoreTypeKey) -> bool)> {
        self.read_slot(|slot| {
            if !Self::slot_is_alive(slot) {
                return None;
            }
            Some((slot.core_type.get(), slot.type_predicate.get()?))
        })
    }

    pub fn core_type(&self) -> Option<CoreTypeKey> {
        self.read_slot(|slot| slot.occupied.get().then(|| slot.core_type.get()))
    }

    /// Read this handle's live slot. A lease's release runs a pending
    /// retirement; with none pending the lease is unobservable, so the read
    /// takes one only then, and still reads under it.
    #[inline]
    fn read_slot<R>(&self, read: impl FnOnce(&CoreArenaSlot) -> Option<R>) -> Option<R> {
        let slot = &self.identity.slot;
        if slot.generation.get() != slot.hot.identity_generation {
            return None;
        }
        if slot.retirement_pending.get() {
            let lease = self.slot()?;
            return read(&lease);
        }
        read(slot)
    }

    #[inline]
    fn slot_is_alive(slot: &CoreArenaSlot) -> bool {
        slot.occupied.get()
            && (!slot.hosts_runtime_artboard.get()
                || slot
                    .runtime_artboard
                    .borrow()
                    .as_ref()
                    .is_none_or(|root| root.strong_count() > 0))
    }

    /// Retain the existing artboard occurrence represented by this arena slot.
    /// This does not instantiate or copy a definition.
    pub(crate) fn runtime_artboard_instance(
        &self,
    ) -> Option<crate::mechanical_port::source::artboard::RuntimeArtboardInstanceHandle> {
        let slot = self.slot()?;
        if !slot.occupied.get() {
            return None;
        }
        let instance = slot.runtime_artboard.borrow().as_ref()?.upgrade()?;
        Some(
            crate::mechanical_port::source::artboard::RuntimeArtboardInstanceHandle::from_retained(
                instance,
            ),
        )
    }

    /// Nuxie transaction storage lease, including children still being cloned.
    /// Runtime occurrence arenas register their root before any cloned object.
    /// Resolving that existing slot needs no graph walk or new bookkeeping.
    pub(crate) fn runtime_arena_owner(
        &self,
    ) -> Option<crate::source::artboard::RuntimeArtboardInstanceHandle> {
        let arena = self.identity.arena.upgrade()?;
        let arena = arena.borrow();
        let root = arena
            .slots
            .first()?
            .runtime_artboard
            .borrow()
            .as_ref()?
            .upgrade()?;
        Some(crate::source::artboard::RuntimeArtboardInstanceHandle::from_retained(root))
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with<R>(&self, f: impl FnOnce(&dyn CoreObject) -> R) -> Option<R> {
        let slot = &self.identity.slot;
        if slot.generation.get() != self.identity.slot.hot.identity_generation {
            return None;
        }
        // Declared before payload guards so refreshes run after their release.
        let _pictures = crate::source::layout::picture_layout_mode::BorrowScope::new();
        let _lent = crate::script_borrow_check::Lent::new(
            crate::script_borrow_check::Lending::Shared,
            std::panic::Location::caller(),
        );
        // Release after the payload Ref/RefMut, including callback unwinding.
        let _release = CoreBorrowRelease(slot);
        // Authored objects and runtime Artboard roots occupy disjoint slots.
        // An authored receiver needs only its object borrow, not a second
        // borrow of the empty root route. Release an empty object guard before
        // root callbacks, which may resolve this same arena identity again.
        {
            // Debug builds: name the setter that still holds this object.
            #[cfg(debug_assertions)]
            if slot.object.try_borrow().is_err() {
                SetterInProgress::panic_if_held(self);
            }
            let object = slot.object.borrow();
            if let Some(object) = object.as_deref() {
                return Some(f(object));
            }
        }
        let _root_lease = slot.lease();
        let runtime_artboard = slot
            .runtime_artboard
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(root) = runtime_artboard {
            let root = crate::mechanical_port::source::artboard::RuntimeArtboardInstanceHandle::from_retained(root);
            return Some(root.with_artboard(|root| f(&root.base)));
        }
        None
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with_mut<R>(&self, f: impl FnOnce(&mut dyn CoreObject) -> R) -> Option<R> {
        let slot = &self.identity.slot;
        if slot.generation.get() != self.identity.slot.hot.identity_generation {
            return None;
        }
        // Declared before payload guards so refreshes run after their release.
        let _pictures = crate::source::layout::picture_layout_mode::BorrowScope::new();
        let _lent = crate::script_borrow_check::Lent::new(
            crate::script_borrow_check::Lending::Mutable,
            std::panic::Location::caller(),
        );
        // Release after the payload Ref/RefMut, including callback unwinding.
        let _release = CoreBorrowRelease(slot);
        // Keep the two payload cells separate: liveness/type queries remain
        // available while an authored object is mutably borrowed. As above,
        // never carry the empty object guard into a runtime-root callback.
        {
            // Debug builds: name the setter that still holds this object.
            #[cfg(debug_assertions)]
            if slot.object.try_borrow_mut().is_err() {
                SetterInProgress::panic_if_held(self);
            }
            let mut payload = slot.object.borrow_mut();
            if let Some(object) = payload.as_deref_mut() {
                // Nuxie: shared frame projection and first-write checkpoint.
                crate::host_viewmodel::checkpoint_live_value(self, object);
                let result = f(object);
                // Row focus construction and opted-in collapse both walk host
                // ancestry. Complete them after the list's payload borrow ends.
                let (collapse, focus) = if slot.core_type.get()
                    == crate::source::artboard_component_list::ArtboardComponentList::TYPE_KEY
                {
                    object
                        .as_artboard_component_list_mut()
                        .map(|list| {
                            (
                                list.take_live_move_collapse(),
                                list.take_pending_focus_tree_build(),
                            )
                        })
                        .unwrap_or_default()
                } else {
                    (None, None)
                };
                drop(payload);
                if let Some(manager) = focus
                    && self.is_alive()
                {
                    crate::source::artboard_component_list::ArtboardComponentList::build_list_row_focus_trees_occurrence(self, manager);
                }
                if let Some(value) = collapse
                    && self.is_alive()
                {
                    crate::source::artboard_component_list::ArtboardComponentList::collapse_after_super_occurrence(self, value);
                }
                return Some(result);
            }
        }
        let _root_lease = slot.lease();
        let runtime_artboard = slot
            .runtime_artboard
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(root) = runtime_artboard {
            let root = crate::mechanical_port::source::artboard::RuntimeArtboardInstanceHandle::from_retained(root);
            return Some(root.with_artboard_mut(|root| f(&mut root.base)));
        }
        None
    }

    /// Whether this runtime root's slot names the runtime artboard at
    /// `instance` with no retirement pending: then `with_artboard` lends that
    /// artboard and its lease's release has nothing to run.
    #[inline]
    pub(crate) fn names_runtime_artboard(
        &self,
        instance: *const RefCell<crate::mechanical_port::source::artboard::ArtboardInstance>,
    ) -> bool {
        let slot = &self.identity.slot;
        slot.generation.get() == slot.hot.identity_generation
            && !slot.retirement_pending.get()
            && slot
                .runtime_artboard
                .borrow()
                .as_ref()
                .is_some_and(|root| std::ptr::eq(root.as_ptr(), instance))
    }

    /// Resolve a Component's typed Artboard owner at the point of use.
    /// Runtime roots already carry a typed receiver; keep its ordinary retained
    /// handle and cleanup while avoiding the erased CoreObject round trip.
    pub(crate) fn with_artboard<R>(
        &self,
        f: impl FnOnce(&crate::mechanical_port::source::artboard::Artboard) -> R,
    ) -> Option<R> {
        let _pictures = crate::source::layout::picture_layout_mode::BorrowScope::new();
        let slot = self.slot()?;
        let runtime_artboard = slot
            .runtime_artboard
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(root) = runtime_artboard {
            let root = crate::mechanical_port::source::artboard::RuntimeArtboardInstanceHandle::from_retained(root);
            return Some(root.with_artboard(|root| f(&root.base)));
        }
        let object = slot.object.borrow();
        object
            .as_deref()?
            .as_any()
            .downcast_ref::<crate::mechanical_port::source::artboard::Artboard>()
            .map(f)
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with_downcast<T: Any, R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        self.with(|object| object.as_any().downcast_ref::<T>().map(f))?
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with_downcast_mut<T: Any, R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        self.with_mut(|object| object.as_any_mut().downcast_mut::<T>().map(f))?
    }

    pub fn clone_occurrence(&self) -> Option<CoreHandle> {
        self.clone_occurrence_into(&self.retain_arena()?)
    }

    pub fn retain_arena(&self) -> Option<CoreArena> {
        self.identity.arena.upgrade().map(CoreArena::from_inner)
    }

    pub fn clone_occurrence_into(&self, arena: &CoreArena) -> Option<CoreHandle> {
        let (clone, complete) = self.with(|source| source.clone_occurrence_parts())?;
        let clone = clone?;
        let clone = arena.insert_boxed(clone);
        if let Some(complete) = complete {
            if !complete(self, &clone) {
                arena.remove(&clone);
                return None;
            }
        }
        Some(clone)
    }

    /// Insert a newly constructed occurrence into the same graph arena.
    ///
    /// Importers use this for pinned synthetic owners such as the generic
    /// LayerState inserted for an unknown serialized state type. The returned
    /// handle has the same ownership and generation guarantees as an object
    /// deserialized directly by the registry.
    pub fn insert_sibling<T: CoreObject>(&self, value: T) -> Option<CoreHandle> {
        let arena = CoreArena::from_inner(self.identity.arena.upgrade()?);
        Some(arena.insert(value))
    }

    /// Remove this occurrence from its owning graph arena.
    ///
    /// The generation is advanced before the removed owner is dropped, so all
    /// cloned handles become stale and a later sibling cannot reuse this
    /// identity accidentally.
    pub fn remove_occurrence(&self) -> bool {
        let Some(inner) = self.identity.arena.upgrade() else {
            return false;
        };
        CoreArena::from_inner(inner).remove(self).is_some()
    }
}

impl PartialEq for CoreHandle {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.identity.arena, &other.identity.arena)
            && self.identity.index == other.identity.index
            && self.identity.slot.hot.identity_generation
                == other.identity.slot.hot.identity_generation
    }
}

impl Eq for CoreHandle {}

/// Hashes a CoreHandle's identity words (arena address, slot index,
/// generation) with a multiplicative mix. Identities are process-local, so
/// SipHash's flooding resistance buys nothing for maps the runtime reads
/// every frame.
#[derive(Default)]
pub(crate) struct CoreHandleHasher(u64);

impl Hasher for CoreHandleHasher {
    fn finish(&self) -> u64 {
        // Spread the mixed words into the low bits (bucket index) as well as
        // the high bits (control byte).
        self.0 ^ (self.0 >> 32)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
}

pub(crate) type CoreHandleMap<V> =
    std::collections::HashMap<CoreHandle, V, std::hash::BuildHasherDefault<CoreHandleHasher>>;

impl Hash for CoreHandle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity.arena.as_ptr().hash(state);
        self.identity.index.hash(state);
        self.identity.slot.hot.identity_generation.hash(state);
    }
}

impl std::fmt::Debug for CoreHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CoreHandle")
            .field("arena", &self.identity.arena.as_ptr())
            .field("index", &self.identity.index)
            .field("generation", &self.identity.slot.hot.identity_generation)
            .finish()
    }
}

pub struct Core {
    handle: Option<CoreHandle>,
    type_metadata: Option<(CoreTypeKey, fn(CoreTypeKey) -> bool)>,
    observers: Option<Rc<PropertyObservers>>,
}

/// A registry setter's hold on its object. Debug builds record it, so a change
/// callback that reaches the held object again panics naming the setter and
/// the property it writes.
#[must_use]
pub(crate) struct SetterInProgress {
    #[cfg(debug_assertions)]
    _recorded: (),
}

#[cfg(debug_assertions)]
thread_local! {
    static SETTERS_IN_PROGRESS: RefCell<Vec<(CoreHandle, &'static str, i32)>> =
        const { RefCell::new(Vec::new()) };
}

impl SetterInProgress {
    #[inline]
    pub(crate) fn new(handle: &CoreHandle, setter: &'static str, property_key: i32) -> Self {
        #[cfg(debug_assertions)]
        {
            SETTERS_IN_PROGRESS.with(|held| {
                held.borrow_mut()
                    .push((handle.clone(), setter, property_key))
            });
            Self { _recorded: () }
        }
        #[cfg(not(debug_assertions))]
        {
            let _ = (handle, setter, property_key);
            Self {}
        }
    }

    #[cfg(debug_assertions)]
    #[cold]
    fn panic_if_held(handle: &CoreHandle) {
        let held = SETTERS_IN_PROGRESS.with(|held| {
            held.borrow()
                .iter()
                .rev()
                .find(|(owner, _, _)| owner == handle)
                .map(|(_, setter, property_key)| (*setter, *property_key))
        });
        if let Some((setter, property_key)) = held {
            panic!(
                "{setter} still holds this object while it writes property {property_key}, and a change callback reached the object again"
            );
        }
    }
}

#[cfg(debug_assertions)]
impl Drop for SetterInProgress {
    fn drop(&mut self) {
        SETTERS_IN_PROGRESS.with(|held| {
            held.borrow_mut().pop();
        });
    }
}

/// A generated setter's final notification, completed by its caller after
/// releasing the occurrence borrow. This is local to one write, never queued
/// on the object. Borrowed setters finish it synchronously before returning.
#[derive(Default)]
pub struct PropertySetterCompletion {
    borrowed_setter: bool,
    before_notification: Option<(CoreHandle, fn(&CoreHandle))>,
    notification: Option<(Rc<PropertyObservers>, u16)>,
}

impl PropertySetterCompletion {
    pub(crate) fn borrowed_setter() -> Self {
        Self {
            borrowed_setter: true,
            ..Self::default()
        }
    }
    pub(crate) fn is_borrowed_setter(&self) -> bool {
        self.borrowed_setter
    }
    pub(crate) fn before_notification(&mut self, owner: CoreHandle, callback: fn(&CoreHandle)) {
        debug_assert!(self.before_notification.is_none());
        debug_assert!(
            !self.borrowed_setter,
            "before_notification queued on a borrowed setter completion"
        );
        self.before_notification = Some((owner, callback));
    }
    pub(crate) fn record(&mut self, core: &Core, property_key: u16) {
        debug_assert!(self.notification.is_none());
        self.notification = core
            .observers
            .as_ref()
            .map(|head| (head.clone(), property_key));
    }

    pub fn finish(self) {
        if let Some((owner, callback)) = self.before_notification {
            callback(&owner);
        }
        if let Some((head, property_key)) = self.notification {
            head.notify(property_key);
        }
    }

    /// Complete a local occurrence write without transporting the aggregate.
    /// Move both resources here before the first callback so unwind still
    /// destroys the callback owner, then the notification, before the caller.
    pub(crate) fn finish_in_place(&mut self) {
        if self.before_notification.is_none() && self.notification.is_none() {
            return;
        }
        let notification = self.notification.take();
        if let Some((owner, callback)) = self.before_notification.take() {
            callback(&owner);
        }
        if let Some((head, property_key)) = notification {
            head.notify(property_key);
        }
    }
}

/// The single authoritative intrusive-list head. Separate borrowing permits an
/// observer callback to unlink from a target whose generated setter is active.
/// Arena metadata keeps only a weak alias; there is no copied membership list.
#[derive(Default)]
pub(crate) struct PropertyObservers {
    first: RefCell<Option<CoreHandle>>,
}

impl PropertyObservers {
    pub(crate) fn add(&self, observer: &mut DataBind) {
        let handle = observer.base.base.handle().expect("registered DataBind");
        let mut current = self.first.borrow().clone();
        while let Some(link) = current {
            if link == handle {
                debug_assert!(false, "DataBind already subscribed");
                return;
            }
            current = link
                .with(|owner| owner.as_data_bind().and_then(DataBind::next_observer))
                .flatten();
        }
        observer.set_next_observer(self.first.borrow().clone());
        *self.first.borrow_mut() = Some(handle);
    }

    pub(crate) fn remove(&self, observer: &mut DataBind) {
        let Some(handle) = observer.base.base.handle() else {
            return;
        };
        let mut previous: Option<CoreHandle> = None;
        let mut current = self.first.borrow().clone();
        while let Some(link) = current {
            if link == handle {
                let next = observer.next_observer();
                if let Some(previous) = previous {
                    previous.with_mut(|owner| {
                        if let Some(previous) = owner.as_data_bind_mut() {
                            previous.set_next_observer(next);
                        }
                    });
                } else {
                    *self.first.borrow_mut() = next;
                }
                observer.set_next_observer(None);
                return;
            }
            current = link
                .with(|owner| owner.as_data_bind().and_then(DataBind::next_observer))
                .flatten();
            previous = Some(link);
        }
    }

    pub(crate) fn notify(&self, property_key: u16) {
        let mut current = self.first.borrow().clone();
        while let Some(observer) = current {
            if observer
                .with(|owner| owner.as_data_bind().map(DataBind::property_key))
                .flatten()
                == Some(u32::from(property_key))
            {
                DataBind::add_dirt_handle(
                    &observer,
                    u32::from(ComponentDirt::BINDINGS_TARGET.0),
                    false,
                );
            }
            // Deliberately read AFTER addDirt: removing current clears this
            // link; removing its successor splices the live next pointer.
            current = observer
                .with(|owner| owner.as_data_bind().and_then(DataBind::next_observer))
                .flatten();
        }
    }

    fn detach_all(&self) {
        let mut current = self.first.borrow().clone();
        while let Some(observer) = current {
            current = observer
                .with_mut(|owner| {
                    let observer = owner.as_data_bind_mut()?;
                    let next = observer.next_observer();
                    observer.on_target_destroyed();
                    next
                })
                .flatten();
        }
        *self.first.borrow_mut() = None;
    }
}

impl Default for Core {
    fn default() -> Self {
        Self {
            handle: None,
            type_metadata: None,
            observers: None,
        }
    }
}

impl Clone for Core {
    fn clone(&self) -> Self {
        Self::default()
    }

    fn clone_from(&mut self, _source: &Self) {
        // C++ assignment preserves this occurrence and its observer list.
    }
}

impl Core {
    pub const EMPTY_ID: u32 = u32::MAX;
    pub const INVALID_PROPERTY_KEY: i32 = 0;

    pub fn handle(&self) -> Option<CoreHandle> {
        self.handle.clone()
    }

    /// Borrow this occurrence identity while its Core receiver remains borrowed.
    pub(crate) fn handle_ref(&self) -> Option<&CoreHandle> {
        self.handle.as_ref()
    }

    pub fn set_handle(&mut self, handle: CoreHandle) {
        let slot = handle
            .slot()
            .expect("installing a concrete Core occurrence");
        self.type_metadata = Some((
            slot.core_type.get(),
            slot.type_predicate.get().expect("concrete type predicate"),
        ));
        if let Some(observers) = &self.observers {
            *slot.property_observers.borrow_mut() = Rc::downgrade(observers);
        }
        drop(slot);
        self.handle = Some(handle);
    }

    pub fn core_type(&self) -> u16 {
        self.type_metadata
            .expect("dynamic type requires a concrete Core occurrence")
            .0
    }

    pub fn is_type_of(&self, type_key: u16) -> bool {
        let (_, predicate) = self
            .type_metadata
            .expect("dynamic type requires a concrete Core occurrence");
        predicate(type_key)
    }

    pub fn has_ancestor(concrete: u16, type_key: u16) -> bool {
        crate::mechanical_port::source::generated::core_type_tree::has_ancestor(concrete, type_key)
    }

    pub fn deserialize(&mut self, _property_key: u16, _reader: &mut BinaryReader<'_>) -> bool {
        panic!("abstract Core::deserialize");
    }

    pub fn clone_core(&self) -> Option<Box<Core>> {
        None
    }

    pub fn validate(&mut self, _context: &mut dyn CoreContext) -> bool {
        true
    }

    pub fn on_added_dirty(&mut self, _context: &mut dyn CoreContext) -> StatusCode {
        StatusCode::Ok
    }

    pub fn on_added_clean(&mut self, _context: &mut dyn CoreContext) -> StatusCode {
        StatusCode::Ok
    }

    pub fn import(&mut self, _import_stack: &mut ImportStack) -> StatusCode {
        StatusCode::Ok
    }

    pub fn notify_property_changed(&mut self, property_key: u16) {
        if let Some(observers) = &self.observers {
            observers.notify(property_key);
        }
    }

    pub(crate) fn ensure_property_observers(&mut self) -> Rc<PropertyObservers> {
        let observers = self
            .observers
            .get_or_insert_with(|| Rc::new(PropertyObservers::default()));
        if let Some(slot) = self.handle.as_ref().and_then(CoreHandle::slot) {
            *slot.property_observers.borrow_mut() = Rc::downgrade(observers);
        }
        observers.clone()
    }

    fn detach_property_observers(&mut self) {
        if let Some(observers) = &self.observers {
            observers.detach_all();
        }
    }

    pub fn add_property_observer(&mut self, observer: &mut DataBind) {
        self.ensure_property_observers().add(observer);
    }

    pub fn remove_property_observer(&mut self, observer: &mut DataBind) {
        if let Some(observers) = &self.observers {
            observers.remove(observer);
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Some(observers) = self.observers.take() {
            observers.detach_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Core, CoreArena, CoreHandle, CoreObject, PropertySetterCompletion};
    use crate::mechanical_port::source::{node::Node, shapes::shape::Shape};
    use std::{cell::RefCell, rc::Rc};

    // An open host owner exercises destruction without depending on a native
    // geometry owner's incidental fields. All accesses cross CoreHandle.
    #[derive(Default)]
    struct SlotDropProbe {
        core: Core,
        links: Vec<CoreHandle>,
        definition_owner: Option<CoreArena>,
        predicate: Option<fn(u16) -> bool>,
        omit_handle: bool,
        on_drop: Option<Box<dyn FnOnce()>>,
    }

    impl Drop for SlotDropProbe {
        fn drop(&mut self) {
            if let Some(on_drop) = self.on_drop.take() {
                on_drop();
            }
        }
    }

    impl crate::mechanical_port::source::generated::core_registry::CoreCapabilities for SlotDropProbe {}

    impl crate::mechanical_port::source::generated::core_registry::CoreRegistryObject
        for SlotDropProbe
    {
        fn as_registry_any(&self) -> &dyn std::any::Any {
            self
        }
        fn as_registry_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
        fn is_type_of(&self, key: u16) -> bool {
            key == 65000
        }
        fn set_uint_with_completion(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
            _: u32,
            _: &mut PropertySetterCompletion,
        ) {
        }
        fn set_string_with_completion(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
            _: String,
            _: &mut PropertySetterCompletion,
        ) {
        }
        fn set_color_with_completion(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
            _: i32,
            _: &mut PropertySetterCompletion,
        ) {
        }
        fn set_bool_with_completion(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
            _: bool,
            _: &mut PropertySetterCompletion,
        ) {
        }
        fn set_double_with_completion(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
            _: f32,
            _: &mut PropertySetterCompletion,
        ) {
        }
        fn set_callback_with_completion(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
            _: super::field_types::core_callback_type::CallbackData<'_>,
            _: &mut PropertySetterCompletion,
        ) {
        }
        fn set_int_with_completion(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
            _: i32,
            _: &mut PropertySetterCompletion,
        ) {
        }
        fn get_uint(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
        ) -> u32 {
            0
        }
        fn get_string(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
        ) -> String {
            String::new()
        }
        fn get_color(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
        ) -> i32 {
            0
        }
        fn get_bool(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
        ) -> bool {
            false
        }
        fn get_double(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
        ) -> f32 {
            0.0
        }
        fn get_int(
            &mut self,
            _: crate::mechanical_port::source::generated::core_registry::CoreField,
        ) -> i32 {
            0
        }
    }

    impl CoreObject for SlotDropProbe {
        fn set_core_handle(&mut self, handle: CoreHandle) {
            if !self.omit_handle {
                self.core.set_handle(handle);
            }
        }
        fn core(&self) -> &Core {
            &self.core
        }
        fn core_mut(&mut self) -> &mut Core {
            &mut self.core
        }
        fn core_type(&self) -> u16 {
            65000
        }
        fn is_type_of(&self, key: u16) -> bool {
            key == 65000
        }
        fn type_predicate(&self) -> fn(u16) -> bool {
            self.predicate.unwrap_or(|key| key == 65000)
        }
        fn deserialize(&mut self, _: u16, _: &mut super::binary_reader::BinaryReader<'_>) -> bool {
            false
        }
    }

    #[test]
    fn slot_owned_payloads_break_cross_links_and_retained_metadata_cycles() {
        use crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainer;
        let arena = CoreArena::default();
        let drops = Rc::new(RefCell::new(Vec::new()));
        let first = arena.insert(SlotDropProbe::default());
        let second = arena.insert(SlotDropProbe::default());
        for (owner, other, label) in [(&first, &second, 1), (&second, &first, 2)] {
            let drops = drops.clone();
            owner
                .with_downcast_mut::<SlotDropProbe, _>(|object| {
                    object.links.push(other.clone());
                    object.on_drop = Some(Box::new(move || drops.borrow_mut().push(label)));
                })
                .unwrap();
            let container = DataBindContainer::default();
            container.set_owner(owner.clone());
            assert!(owner.data_bind_container().is_some());
        }
        let first_slot = Rc::downgrade(&first.identity);
        let second_slot = Rc::downgrade(&second.identity);
        drop(arena);
        assert_eq!(*drops.borrow(), vec![1, 2]);
        assert!(!first.is_alive() && !second.is_alive());
        assert!(first.data_bind_container().is_none());
        assert!(second.data_bind_container().is_none());
        drop(first);
        drop(second);
        assert!(first_slot.upgrade().is_none());
        assert!(second_slot.upgrade().is_none());
    }

    #[test]
    fn authored_access_keeps_only_active_payload_after_last_arena_owner_drops() {
        for mutable in [false, true] {
            let arena = CoreArena::default();
            let drops = Rc::new(RefCell::new(Vec::new()));
            let first = arena.insert(SlotDropProbe::default());
            let second = arena.insert(SlotDropProbe::default());
            for (owner, label) in [(&first, 1), (&second, 2)] {
                let drops = drops.clone();
                owner
                    .with_downcast_mut::<SlotDropProbe, _>(|object| {
                        object.on_drop = Some(Box::new(move || drops.borrow_mut().push(label)));
                    })
                    .unwrap();
            }
            let callback = || {
                drop(arena);
                assert!(first.is_alive());
                assert!(first.type_metadata().is_some());
                assert!(!second.is_alive());
                assert_eq!(*drops.borrow(), vec![2]);
            };
            if mutable {
                first.with_mut(|_| callback()).unwrap();
            } else {
                first
                    .with(|_| {
                        first.with(|_| callback()).unwrap();
                        assert!(first.is_alive(), "outer shared borrow still pins payload");
                        assert_eq!(*drops.borrow(), vec![2]);
                    })
                    .unwrap();
            }
            assert!(!first.is_alive());
            assert!(first.with(|_| ()).is_none());
            assert_eq!(*drops.borrow(), vec![2, 1]);
        }
    }

    #[test]
    fn authored_pending_retirement_finishes_on_access_unwind() {
        for mutable in [false, true] {
            let arena = CoreArena::default();
            let drops = Rc::new(RefCell::new(0));
            let observed = drops.clone();
            let owner = arena.insert(SlotDropProbe {
                core: Core::default(),
                links: Vec::new(),
                definition_owner: None,
                predicate: None,
                omit_handle: false,
                on_drop: Some(Box::new(move || *observed.borrow_mut() += 1)),
            });
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let callback = || {
                    drop(arena);
                    assert!(owner.is_alive());
                    panic!("callback unwind");
                };
                if mutable {
                    owner.with_mut(|_| callback());
                } else {
                    owner.with(|_| owner.with(|_| callback()));
                }
            }));
            assert!(result.is_err());
            assert_eq!(*drops.borrow(), 1);
            assert!(!owner.is_alive());
            assert!(owner.with_mut(|_| ()).is_none());
        }
    }

    thread_local! {
        static SLOT_PREDICATE_CONTEXT: RefCell<Option<(CoreArena, CoreHandle)>> = const { RefCell::new(None) };
    }

    fn drop_arena_in_type_predicate(_: u16) -> bool {
        let (arena, owner) =
            SLOT_PREDICATE_CONTEXT.with(|context| context.borrow_mut().take().unwrap());
        drop(arena);
        assert!(
            owner.is_alive(),
            "metadata lease pins without borrowing the payload"
        );
        assert!(owner.with_mut(|_| ()).is_some());
        true
    }

    #[test]
    fn metadata_predicate_keeps_slot_alive_until_open_callback_returns() {
        let arena = CoreArena::default();
        let owner = arena.insert(Node::default());
        // Installation mirrors CoreObject::type_predicate; the call itself
        // crosses the ordinary public metadata interface.
        owner
            .slot()
            .unwrap()
            .type_predicate
            .set(Some(drop_arena_in_type_predicate));
        SLOT_PREDICATE_CONTEXT.with(|context| *context.borrow_mut() = Some((arena, owner.clone())));
        assert!(owner.is_type_of(0));
        assert!(!owner.is_alive());
        assert!(owner.with(|_| ()).is_none());
    }

    #[test]
    fn arena_retirement_preserves_sibling_visibility_and_unwinds_later_slots() {
        for panic_first in [false, true] {
            let arena = CoreArena::default();
            let drops = Rc::new(RefCell::new(Vec::new()));
            let first = arena.insert(SlotDropProbe::default());
            let second = arena.insert(SlotDropProbe::default());
            let first_copy = first.clone();
            let second_copy = second.clone();
            let observed = drops.clone();
            first
                .with_downcast_mut::<SlotDropProbe, _>(|object| {
                    object.on_drop = Some(Box::new(move || {
                        assert!(!first_copy.is_alive());
                        assert!(second_copy.is_alive(), "later arena slot remains live");
                        observed.borrow_mut().push(1);
                        if panic_first {
                            panic!("destructor unwind");
                        }
                    }));
                })
                .unwrap();
            let observed = drops.clone();
            second
                .with_downcast_mut::<SlotDropProbe, _>(|object| {
                    object.on_drop = Some(Box::new(move || observed.borrow_mut().push(2)));
                })
                .unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(arena)));
            assert_eq!(result.is_err(), panic_first);
            assert_eq!(*drops.borrow(), vec![1, 2]);
            assert!(!first.is_alive() && !second.is_alive());
        }
    }

    #[test]
    fn removed_box_identity_does_not_retain_reused_slot_payload() {
        use std::hash::{Hash, Hasher};
        fn hash(handle: &CoreHandle) -> u64 {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            handle.hash(&mut hash);
            hash.finish()
        }
        let arena = CoreArena::default();
        let old = arena.insert(SlotDropProbe::default());
        let identity = old.identity_key();
        let old_hash = hash(&old);
        let conflict = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            old.with(|_| arena.remove(&old));
        }));
        assert!(conflict.is_err());
        assert!(old.is_alive());
        let removed = arena.remove(&old).unwrap();
        let drops = Rc::new(RefCell::new(0));
        let observed = drops.clone();
        let replacement = arena.insert(SlotDropProbe {
            core: Core::default(),
            links: Vec::new(),
            definition_owner: None,
            predicate: None,
            omit_handle: false,
            on_drop: Some(Box::new(move || *observed.borrow_mut() += 1)),
        });
        assert_eq!(old.identity_key().1, replacement.identity_key().1);
        assert_ne!(old, replacement);
        assert_eq!(old.identity_key(), identity);
        assert_eq!(hash(&old), old_hash);
        assert!(old.with(|_| ()).is_none());
        drop(arena);
        assert_eq!(
            *drops.borrow(),
            1,
            "retained removed box cannot own replacement payload"
        );
        assert!(!replacement.is_alive());
        assert_eq!(removed.core().handle(), Some(old.clone()));
        assert_eq!(old.identity_key(), identity);
        assert_eq!(hash(&old), old_hash);
        drop(removed);
    }

    #[test]
    fn cross_arena_slots_do_not_extend_strong_definition_owner_lifetime() {
        let definitions = CoreArena::default();
        let occurrences = CoreArena::default();
        let weak_definitions = definitions.inner.clone();
        let weak_occurrences = occurrences.inner.clone();
        let definition = definitions.insert(SlotDropProbe::default());
        let occurrence = occurrences.insert(SlotDropProbe {
            core: Core::default(),
            definition_owner: Some(definitions.clone()),
            predicate: None,
            omit_handle: false,
            links: vec![definition.clone()],
            on_drop: None,
        });
        definition
            .with_downcast_mut::<SlotDropProbe, _>(|object| {
                object.links.push(occurrence.clone());
            })
            .unwrap();
        assert!(
            occurrence
                .with_downcast::<SlotDropProbe, _>(|object| object.definition_owner.is_some())
                .unwrap()
        );
        drop(definitions);
        assert!(
            weak_definitions.upgrade().is_some(),
            "the occurrence still legitimately owns its definitions"
        );
        drop(occurrences);
        assert!(weak_definitions.upgrade().is_none());
        assert!(weak_occurrences.upgrade().is_none());
        assert!(!definition.is_alive() && !occurrence.is_alive());
    }

    #[test]
    fn authored_access_keeps_live_metadata_available_during_mutable_borrow() {
        let arena = CoreArena::default();
        let node = arena.insert(Node::default());
        let type_key = node.core_type().unwrap();
        node.with_mut(|object| {
            assert_eq!(object.core_type(), type_key);
            assert!(node.is_alive());
            assert!(arena.contains(&node));
            assert!(node.is_type_of(type_key));
            assert_eq!(node.type_metadata().unwrap().0, type_key);
            assert!(node.runtime_artboard_instance().is_none());
        })
        .unwrap();
        assert_eq!(node.with(|_| node.with(|_| 7)), Some(Some(7)));
    }

    #[test]
    fn runtime_root_access_releases_the_empty_object_guard_before_callbacks() {
        use crate::mechanical_port::source::artboard::{
            ArtboardInstance, RuntimeArtboardInstanceHandle,
        };
        let runtime = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        let root = runtime.core_handle();
        let arena = root.retain_arena().unwrap();
        root.with(|_| {
            assert!(arena.remove(&root).is_none());
            assert!(root.with(|object| object.as_artboard().is_some()).unwrap());
        })
        .unwrap();
        root.with_mut(|object| {
            assert!(object.as_artboard_mut().is_some());
            assert!(arena.remove(&root).is_none());
            assert!(root.is_alive());
            assert!(root.type_metadata().is_some());
        })
        .unwrap();
    }

    #[test]
    fn runtime_access_retains_last_owner_until_callback_and_then_retires_identity() {
        use crate::mechanical_port::source::artboard::Artboard;
        for mutable in [false, true] {
            let definitions = CoreArena::default();
            let source = definitions.insert(Artboard::default());
            let runtime = Artboard::instance_from_handle(&source).unwrap();
            let _manager = runtime.ensure_focus_manager();
            let weak = runtime.downgrade();
            let root = runtime.core_handle();
            let arena = root.retain_arena().unwrap();
            let during_callback = || {
                drop(runtime);
                assert!(weak.upgrade().is_some());
                assert!(root.is_alive());
            };
            if mutable {
                root.with_mut(|_| during_callback()).unwrap();
            } else {
                root.with(|_| during_callback()).unwrap();
            }
            assert!(weak.upgrade().is_none());
            assert!(!root.is_alive());
            assert!(root.with(|_| ()).is_none());
            assert!(root.with_mut(|_| ()).is_none());
            let replacement = arena.insert(Node::default());
            assert_eq!(root.identity_key().1, replacement.identity_key().1);
            assert_ne!(root.identity_key().2, replacement.identity_key().2);
            assert!(root.with(|_| ()).is_none());
            assert!(replacement.with(|_| ()).is_some());
        }
    }

    #[test]
    fn typed_artboard_access_retains_last_owner_through_callback_and_cleanup() {
        use crate::mechanical_port::source::artboard::Artboard;

        let definitions = CoreArena::default();
        let source = definitions.insert(Artboard::default());
        let runtime = Artboard::instance_from_handle(&source).unwrap();
        let _manager = runtime.ensure_focus_manager();
        let weak = runtime.downgrade();
        let root = runtime.core_handle();
        let arena = root.retain_arena().unwrap();
        root.with_artboard(|_| {
            drop(runtime);
            assert!(weak.upgrade().is_some());
            assert!(root.is_alive());
            assert!(arena.remove(&root).is_none());
            assert_eq!(root.with_artboard(|_| 7), Some(7));
        })
        .unwrap();
        assert!(weak.upgrade().is_none());
        assert!(!root.is_alive());
        assert!(root.with_artboard(|_| ()).is_none());
    }

    #[test]
    fn typed_artboard_access_preserves_authored_projection_and_stale_identity() {
        use crate::mechanical_port::source::artboard::Artboard;

        let arena = CoreArena::default();
        let authored = arena.insert(Artboard::default());
        authored
            .with(|object| {
                let expected = object.as_any().downcast_ref::<Artboard>().unwrap();
                assert_eq!(
                    authored.with_artboard(|artboard| std::ptr::eq(artboard, expected)),
                    Some(true)
                );
            })
            .unwrap();
        let removed = arena.remove(&authored).unwrap();
        let replacement = arena.insert(Artboard::default());
        assert_eq!(authored.identity_key().1, replacement.identity_key().1);
        assert_ne!(authored.identity_key().2, replacement.identity_key().2);
        assert!(authored.with_artboard(|_| ()).is_none());
        assert_eq!(replacement.with_artboard(|_| 11), Some(11));
        let wrong_type = arena.insert(Node::default());
        assert!(wrong_type.with_artboard(|_| ()).is_none());
        drop(removed);
    }

    #[test]
    fn draw_dispatch_metadata_matches_registered_owner_projections() {
        use crate::mechanical_port::source::generated::{
            artboard_base::ArtboardBase, core_registry::CoreRegistry,
            nested_artboard_base::NestedArtboardBase,
            scripted::scripted_drawable_base::ScriptedDrawableBase,
        };
        let arena = CoreArena::default();
        let mut checked = std::collections::BTreeSet::new();
        let owners = (0..=u16::MAX)
            .filter_map(|key| CoreRegistry::make_core_box(i32::from(key)))
            .chain(std::iter::once(
                Box::new(crate::video::Video::default()) as Box<dyn super::CoreObject>
            ));
        for owner in owners {
            let handle = arena.insert_boxed(owner);
            let (key, predicate) = handle.type_metadata().expect("live registered owner");
            let projections = handle
                .with(|owner| {
                    (
                        owner.core_type(),
                        owner.as_nested_artboard().is_some(),
                        owner.as_scripted_drawable().is_some(),
                        owner.as_artboard().is_some(),
                    )
                })
                .unwrap();
            if key == crate::mechanical_port::source::generated::shapes::shape_base::ShapeBase::TYPE_KEY {
                assert_eq!(projections, (key, false, false, false), "Shape uses ordinary virtual draw");
            }
            assert_eq!(
                (
                    key,
                    predicate(NestedArtboardBase::TYPE_KEY),
                    predicate(ScriptedDrawableBase::TYPE_KEY),
                    predicate(ArtboardBase::TYPE_KEY)
                ),
                projections,
                "draw dispatch for registered type {key}",
            );
            checked.insert(key);
            drop(arena.remove(&handle).unwrap());
            assert!(handle.type_metadata().is_none());
        }
        for key in [
            1,
            92,
            451,
            452,
            603,
            637,
            110,
            100,
            559,
            crate::mechanical_port::source::generated::shapes::shape_base::ShapeBase::TYPE_KEY,
            crate::video::Video::TYPE_KEY,
        ] {
            assert!(checked.contains(&key), "dispatch owner {key} was exercised");
        }
    }

    #[test]
    fn reused_arena_slots_do_not_inherit_source_global_ids() {
        let arena = CoreArena::default();
        let authored = arena.insert(Shape::default());
        assert!(authored.set_source_global_id(42));
        assert_eq!(authored.source_global_id(), Some(42));
        let authored_identity = authored.identity_key();

        let removed = arena.remove(&authored).expect("authored owner is live");
        assert_eq!(authored.source_global_id(), None);
        drop(removed);

        let synthetic = arena.insert(Node::default());
        let synthetic_identity = synthetic.identity_key();
        assert_eq!(synthetic_identity.0, authored_identity.0, "same arena");
        assert_eq!(synthetic_identity.1, authored_identity.1, "slot is reused");
        assert_ne!(
            synthetic_identity.2, authored_identity.2,
            "generation changes on reuse"
        );
        assert_eq!(
            synthetic.source_global_id(),
            None,
            "a runtime owner must not inherit authored source identity"
        );
    }

    #[test]
    fn cloned_runtime_occurrences_do_not_copy_source_global_ids() {
        let arena = CoreArena::default();
        let authored = arena.insert(Shape::default());
        assert!(authored.set_source_global_id(42));

        let occurrence = authored
            .clone_occurrence()
            .expect("Shape has a concrete runtime clone");
        assert_eq!(authored.source_global_id(), Some(42));
        assert_eq!(
            occurrence.source_global_id(),
            None,
            "runtime identity is distinct from authored source identity"
        );
    }

    #[test]
    fn text_matrix_projection_is_live_and_occurrence_scoped() {
        use crate::mechanical_port::source::{math::mat2d::Mat2D, text::text::Text};

        let arena = CoreArena::default();
        let text = arena.insert(Text::default());
        let matrix = Mat2D::from_scale(2.0, 3.0);
        text.with_mut(|owner| {
            owner
                .as_text_mut()
                .unwrap()
                .set_shape_world_transform(matrix);
            // This is a read of another field of the active owner, not a
            // second borrow of the entire Text object.
            assert_eq!(text.text_shape_world_transform(), Some(matrix));
        })
        .unwrap();

        let twin = text.clone_occurrence().unwrap();
        assert_eq!(twin.text_shape_world_transform(), Some(Mat2D::default()));
        twin.with_mut(|owner| {
            owner
                .as_text_mut()
                .unwrap()
                .set_shape_world_transform(Mat2D::from_scale(4.0, 5.0));
        })
        .unwrap();
        assert_eq!(text.text_shape_world_transform(), Some(matrix));

        // Keep the removed owner (and its matrix cell) alive across slot reuse.
        let removed = arena.remove(&text).unwrap();
        let replacement = arena.insert(Text::default());
        assert_eq!(text.identity_key().1, replacement.identity_key().1);
        assert_ne!(text.identity_key().2, replacement.identity_key().2);
        assert_eq!(text.text_shape_world_transform(), None);
        assert_eq!(
            replacement.text_shape_world_transform(),
            Some(Mat2D::default())
        );
        assert_eq!(removed.as_text().unwrap().shape_world_transform(), matrix);

        drop(arena);
        assert_eq!(twin.text_shape_world_transform(), None);
        assert_eq!(replacement.text_shape_world_transform(), None);
    }

    #[test]
    fn style_parent_projection_tracks_lifecycle_without_aliasing_clones() {
        use super::CoreHandle;
        use crate::mechanical_port::source::{
            artboard::Artboard,
            core_context::CoreContext,
            generated::{component_base::ComponentBase, core_registry::CoreRegistry},
            status_code::StatusCode,
            text::{text::Text, text_style_paint::TextStylePaint},
        };

        struct Context {
            arena: CoreArena,
            objects: Vec<CoreHandle>,
        }
        impl CoreContext for Context {
            fn core_arena(&self) -> &CoreArena {
                &self.arena
            }
            fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
                self.objects.get(id as usize).cloned()
            }
        }
        fn hydrate(style: &CoreHandle, context: &mut Context, parent: u32) {
            assert!(CoreRegistry::set_uint_handle(
                style,
                ComponentBase::PARENT_ID_PROPERTY_KEY.into(),
                parent,
            ));
            style
                .with_mut(|owner| {
                    assert_eq!(
                        owner.as_component_mut().unwrap().on_added_dirty(context),
                        StatusCode::Ok,
                    );
                    assert_eq!(
                        style.text_style_parent(),
                        Some(context.objects[parent as usize].clone()),
                    );
                })
                .unwrap();
        }

        let arena = CoreArena::default();
        let root = arena.insert(Artboard::default());
        let first = arena.insert(Text::default());
        let second = arena.insert(Text::default());
        let style = arena.insert(TextStylePaint::default());
        let mut context = Context {
            arena: arena.clone(),
            objects: vec![root, first.clone(), second.clone()],
        };
        hydrate(&style, &mut context, 1);
        hydrate(&style, &mut context, 2);

        let twin = style.clone_occurrence().unwrap();
        assert_eq!(twin.text_style_parent(), None);
        hydrate(&twin, &mut context, 1);
        assert_eq!(style.text_style_parent(), Some(second.clone()));

        let removed = arena.remove(&style).unwrap();
        let replacement = arena.insert(TextStylePaint::default());
        assert_eq!(style.identity_key().1, replacement.identity_key().1);
        hydrate(&replacement, &mut context, 1);
        assert_eq!(style.text_style_parent(), None);
        assert_eq!(
            removed.as_component().unwrap().parent_handle(),
            Some(second)
        );
        assert_eq!(twin.text_style_parent(), Some(first));
        drop(context);
        drop(arena);
        assert_eq!(twin.text_style_parent(), None);
        assert_eq!(replacement.text_style_parent(), None);
    }

    struct ReusePredicateContext {
        arena: CoreArena,
        old: CoreHandle,
        log: Rc<RefCell<Vec<&'static str>>>,
        replacement: Rc<RefCell<Option<CoreHandle>>>,
    }
    thread_local! {
        static REUSE_PREDICATE_CONTEXT: RefCell<Option<ReusePredicateContext>> = const { RefCell::new(None) };
    }
    fn remove_reuse_and_drop_arena_in_predicate(_: u16) -> bool {
        let context = REUSE_PREDICATE_CONTEXT.with(|state| state.borrow_mut().take().unwrap());
        let ReusePredicateContext {
            arena,
            old,
            log,
            replacement,
        } = context;
        log.borrow_mut().push("predicate-enter");
        let removed = arena
            .remove(&old)
            .expect("metadata predicate holds no payload loan");
        let dropped = log.clone();
        let mut replacement_owner = SlotDropProbe::default();
        replacement_owner.on_drop = Some(Box::new(move || {
            dropped.borrow_mut().push("replacement-drop")
        }));
        let new = arena.insert(replacement_owner);
        assert_eq!(new.identity_key().1, old.identity_key().1);
        assert_ne!(new.identity_key().2, old.identity_key().2);
        assert!(!old.is_alive());
        *replacement.borrow_mut() = Some(new.clone());
        drop(arena);
        // The outstanding metadata lease belongs to the physical reusable slot.
        // Its interval still protects the replacement after removal advances the
        // generation. This is an established Rust ownership contract.
        assert!(
            new.is_alive(),
            "replacement remains live until the old predicate lease ends"
        );
        assert_eq!(&*log.borrow(), &["predicate-enter"]);
        drop(removed);
        log.borrow_mut().push("predicate-return");
        true
    }
    #[test]
    fn metadata_lease_across_remove_reuse_pins_replacement_until_predicate_returns() {
        let arena = CoreArena::default();
        let mut old_owner = SlotDropProbe::default();
        old_owner.predicate = Some(remove_reuse_and_drop_arena_in_predicate);
        let old = arena.insert(old_owner);
        let identity = old.identity_key();
        let log = Rc::new(RefCell::new(Vec::new()));
        let replacement = Rc::new(RefCell::new(None));
        REUSE_PREDICATE_CONTEXT.with(|state| {
            *state.borrow_mut() = Some(ReusePredicateContext {
                arena,
                old: old.clone(),
                log: log.clone(),
                replacement: replacement.clone(),
            })
        });
        // Goes through public registration and the public metadata operation;
        // no private slot mutation or forced RefCell conflict establishes it.
        assert!(old.is_type_of(65000));
        assert_eq!(old.identity_key(), identity);
        assert!(!old.is_alive());
        assert!(!replacement.borrow().as_ref().unwrap().is_alive());
        assert_eq!(
            &*log.borrow(),
            &["predicate-enter", "predicate-return", "replacement-drop"]
        );
    }

    struct NoSelfReuseContext {
        arena: CoreArena,
        old: CoreHandle,
        log: Rc<RefCell<Vec<&'static str>>>,
        reuses: usize,
        unwind: bool,
    }
    thread_local! {
        static NO_SELF_REUSE_CONTEXT: RefCell<Option<NoSelfReuseContext>> = const { RefCell::new(None) };
    }
    fn no_self_handle_reuse_predicate(_: u16) -> bool {
        let context = NO_SELF_REUSE_CONTEXT.with(|state| state.borrow_mut().take().unwrap());
        let NoSelfReuseContext {
            arena,
            old,
            log,
            reuses,
            unwind,
        } = context;
        log.borrow_mut().push("predicate-enter");
        drop(arena.remove(&old).unwrap());
        for index in 0..reuses {
            let last = index + 1 == reuses;
            let mut value = SlotDropProbe::default();
            value.omit_handle = true;
            let dropped = log.clone();
            value.on_drop = Some(Box::new(move || {
                dropped.borrow_mut().push(if last {
                    "final-drop"
                } else {
                    "intermediate-drop"
                })
            }));
            let replacement = arena.insert(value);
            assert_eq!(replacement.identity_key().1, old.identity_key().1);
            assert_ne!(replacement.identity_key().2, old.identity_key().2);
            assert!(
                replacement
                    .with(|owner| owner.core().handle().is_none())
                    .unwrap()
            );
            if !last {
                drop(arena.remove(&replacement).unwrap());
            }
            // Final payload has no self-handle and no external identity owner.
            drop(replacement);
        }
        drop(arena);
        assert!(
            !log.borrow().contains(&"final-drop"),
            "old metadata lease still owns replacement lifetime"
        );
        log.borrow_mut().push(if unwind {
            "predicate-unwind"
        } else {
            "predicate-return"
        });
        assert!(
            !unwind,
            "intentional predicate unwind after arena retirement"
        );
        true
    }
    fn no_self_reuse_case(reuses: usize, unwind: bool) {
        let arena = CoreArena::default();
        let mut value = SlotDropProbe::default();
        value.predicate = Some(no_self_handle_reuse_predicate);
        let old = arena.insert(value);
        let log = Rc::new(RefCell::new(Vec::new()));
        NO_SELF_REUSE_CONTEXT.with(|state| {
            *state.borrow_mut() = Some(NoSelfReuseContext {
                arena,
                old: old.clone(),
                log: log.clone(),
                reuses,
                unwind,
            })
        });
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| old.is_type_of(65000)));
        assert_eq!(result.is_err(), unwind);
        assert!(!old.is_alive());
        let mut expected = vec!["predicate-enter"];
        expected.extend(std::iter::repeat_n("intermediate-drop", reuses - 1));
        expected.push(if unwind {
            "predicate-unwind"
        } else {
            "predicate-return"
        });
        expected.push("final-drop");
        assert_eq!(*log.borrow(), expected);
    }
    #[test]
    fn metadata_reuse_without_self_handle_retains_replacement() {
        no_self_reuse_case(1, false);
    }
    #[test]
    fn metadata_reuse_without_self_handle_survives_multiple_generations() {
        no_self_reuse_case(3, false);
    }
    #[test]
    fn metadata_reuse_without_self_handle_retires_during_unwind() {
        no_self_reuse_case(3, true);
    }

    struct NestedReuseContext {
        arena: CoreArena,
        owner: CoreHandle,
        log: Rc<RefCell<Vec<&'static str>>>,
    }
    thread_local! {
        static NESTED_REUSE_CONTEXT: RefCell<Option<NestedReuseContext>> = const { RefCell::new(None) };
    }
    fn nested_inner_reuse_predicate(_: u16) -> bool {
        let NestedReuseContext { arena, owner, log } =
            NESTED_REUSE_CONTEXT.with(|state| state.borrow_mut().take().unwrap());
        log.borrow_mut().push("inner-enter");
        drop(arena.remove(&owner).unwrap());
        let mut value = SlotDropProbe::default();
        value.omit_handle = true;
        let dropped = log.clone();
        value.on_drop = Some(Box::new(move || dropped.borrow_mut().push("final-drop")));
        let replacement = arena.insert(value);
        assert_eq!(replacement.identity_key().1, owner.identity_key().1);
        assert_ne!(replacement.identity_key().2, owner.identity_key().2);
        assert_eq!(replacement.slot_address(), owner.slot_address());
        assert!(
            replacement
                .with(|value| value.core().handle().is_none())
                .unwrap()
        );
        drop(replacement);
        drop(arena);
        assert!(!log.borrow().contains(&"final-drop"));
        log.borrow_mut().push("inner-return");
        true
    }
    fn nested_outer_reuse_predicate(_: u16) -> bool {
        let NestedReuseContext { arena, owner, log } =
            NESTED_REUSE_CONTEXT.with(|state| state.borrow_mut().take().unwrap());
        log.borrow_mut().push("outer-enter");
        drop(arena.remove(&owner).unwrap());
        let mut value = SlotDropProbe::default();
        value.predicate = Some(nested_inner_reuse_predicate);
        let middle = arena.insert(value);
        assert_eq!(middle.identity_key().1, owner.identity_key().1);
        assert_ne!(middle.identity_key().2, owner.identity_key().2);
        assert_eq!(middle.slot_address(), owner.slot_address());
        NESTED_REUSE_CONTEXT.with(|state| {
            *state.borrow_mut() = Some(NestedReuseContext {
                arena,
                owner: middle.clone(),
                log: log.clone(),
            })
        });
        assert!(middle.is_type_of(65000));
        assert!(
            !log.borrow().contains(&"final-drop"),
            "the outer metadata lease outlives the inner one"
        );
        log.borrow_mut().push("outer-return");
        true
    }
    #[test]
    fn nested_generation_metadata_leases_preserve_latest_payload_until_outer_return() {
        let arena = CoreArena::default();
        let mut value = SlotDropProbe::default();
        value.predicate = Some(nested_outer_reuse_predicate);
        let owner = arena.insert(value);
        let log = Rc::new(RefCell::new(Vec::new()));
        NESTED_REUSE_CONTEXT.with(|state| {
            *state.borrow_mut() = Some(NestedReuseContext {
                arena,
                owner: owner.clone(),
                log: log.clone(),
            })
        });
        assert!(owner.is_type_of(65000));
        assert!(!owner.is_alive());
        assert_eq!(
            &*log.borrow(),
            &[
                "outer-enter",
                "inner-enter",
                "inner-return",
                "outer-return",
                "final-drop"
            ]
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_callback_reaching_an_object_its_setter_still_holds_names_the_setter() {
        let arena = CoreArena::default();
        let handle = arena.insert(Node::default());
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _setter =
                super::SetterInProgress::new(&handle, "CoreRegistry::set_double_handle", 18);
            handle.with_mut(|_| handle.with(|_| ()));
        }))
        .expect_err("the second borrow panics");
        assert_eq!(
            panic.downcast_ref::<String>().map(String::as_str),
            Some(
                "CoreRegistry::set_double_handle still holds this object while it writes property 18, and a change callback reached the object again"
            )
        );
    }
}

#[cfg(test)]
#[path = "core_completion_in_place_tests.rs"]
mod completion_in_place_tests;
