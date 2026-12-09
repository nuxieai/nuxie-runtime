use super::{artboard_clusters::ArtboardSourceState, lazy_vector::LazyVector, sidecar::Sidecar};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

#[cfg(feature = "tools")]
thread_local! {
    static IMAGE_REVEAL_SETTLE_PASSES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    // Upstream TESTING counts every artboard's calculateLayout entry. Runtime
    // owners are thread-local; isolate parallel Rust test threads while retaining
    // the aggregate across all artboards on each owning thread.
    static LAYOUT_PASS_COUNT: Cell<u64> = const { Cell::new(0) };
}

#[cfg(any(test, feature = "testing"))]
thread_local! { static DIRT_NOTIFICATIONS: Cell<u64> = const { Cell::new(0) }; }

#[cfg(any(test, feature = "testing"))]
thread_local! { static COLLAPSED_RUN_SKIPS: Cell<u64> = const { Cell::new(0) }; }

#[cfg(any(test, feature = "testing"))]
thread_local! {
    // Count all artboards on the owning thread, isolated from parallel tests.
    static FOCUS_TREE_BUILDS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RebuildPhaseTimings {
    pub(crate) forget: std::time::Duration,
    pub(crate) collect_special: std::time::Duration,
    pub(crate) clips_and_masks: std::time::Duration,
    pub(crate) tree_cascades: std::time::Duration,
    pub(crate) wire_dependencies: std::time::Duration,
    pub(crate) derive_drawables: std::time::Duration,
    pub(crate) sort_dependencies: std::time::Duration,
    pub(crate) draw_targets: std::time::Duration,
    pub(crate) component_graph: std::time::Duration,
    pub(crate) owes_build_and_clips: std::time::Duration,
}

#[cfg(test)]
thread_local! {
    static RECORD_REBUILD_TIMINGS: Cell<bool> = const { Cell::new(false) };
    static LAST_REBUILD_TIMINGS: Cell<RebuildPhaseTimings> =
        const { Cell::new(RebuildPhaseTimings {
            forget: std::time::Duration::ZERO,
            collect_special: std::time::Duration::ZERO,
            clips_and_masks: std::time::Duration::ZERO,
            tree_cascades: std::time::Duration::ZERO,
            wire_dependencies: std::time::Duration::ZERO,
            derive_drawables: std::time::Duration::ZERO,
            sort_dependencies: std::time::Duration::ZERO,
            draw_targets: std::time::Duration::ZERO,
            component_graph: std::time::Duration::ZERO,
            owes_build_and_clips: std::time::Duration::ZERO,
        }) };
}

#[cfg(test)]
pub(crate) fn set_record_rebuild_timings(enabled: bool) {
    RECORD_REBUILD_TIMINGS.with(|flag| flag.set(enabled));
    if enabled {
        LAST_REBUILD_TIMINGS.with(|slot| slot.set(RebuildPhaseTimings::default()));
    }
}

#[cfg(test)]
pub(crate) fn last_rebuild_timings() -> RebuildPhaseTimings {
    LAST_REBUILD_TIMINGS.with(Cell::get)
}

#[cfg(test)]
#[inline]
fn rebuild_timing_now() -> Option<std::time::Instant> {
    RECORD_REBUILD_TIMINGS.with(|flag| flag.get().then(std::time::Instant::now))
}

use crate::mechanical_port::source::{
    advance_flags::AdvanceFlags,
    advancing_component::{AdvancingComponent, AdvancingComponentHandle, QuietState},
    animation::{
        keyed_object::{KeyedObject, KeyedObjectContext},
        linear_animation::{LinearAnimation, LinearAnimationArtboard},
        linear_animation_instance::LinearAnimationInstance,
        nested_state_machine::NestedStateMachine,
        state_machine::StateMachine,
        state_machine_instance::{RuntimeStateMachineInstanceHandle, StateMachineInstance},
    },
    artboard_component_list::ArtboardComponentList,
    artboard_host::ArtboardHost,
    audio::audio_engine::AudioEngineRef,
    bitmap_cache::BitmapCache,
    component::Component,
    component_dirt::ComponentDirt,
    core::field_types::core_callback_type::{CallbackContext, CallbackData},
    core::{CoreArena, CoreHandle, binary_reader::BinaryReader},
    core_context::CoreContext,
    data_bind::{
        data_bind::DataBind,
        data_bind_container::DataBindContainer,
        data_context::{DataContext, RuntimeDataContextHandle},
    },
    draw_rules::DrawRules,
    draw_target::DrawTarget,
    draw_target_placement::DrawTargetPlacement,
    drawable::{DrawRangePrelude, Drawable, RuntimeDrawableOccurrence},
    factory::RuntimeFactoryHandle,
    file::{RuntimeFileHandle, RuntimeFileWeakHandle},
    focus_data::FocusData,
    generated::core_registry::{CoreCapabilities, CoreRegistry},
    generated::{
        artboard_base::{ArtboardBase, ArtboardBaseCallbacks},
        layout_component_base::LayoutComponentBase,
    },
    hit_info::HitInfo,
    importers::{backboard_importer::BackboardImporter, import_stack::ImportStack},
    input::{
        focus_manager::{FocusManager, RuntimeFocusManagerHandle, RuntimeFocusManagerWeakHandle},
        focus_node::FocusNodeRef,
    },
    joystick::Joystick,
    layout::layout_style_applier::LayoutParentStyleSnapshot,
    layout_component::LayoutComponent,
    lua::scripting_vm::RuntimeScriptingVmHandle,
    math::{aabb::Aabb, mat2d::Mat2D, path_types::PathDirection, raw_path::RawPath, vec2d::Vec2D},
    nested_artboard::NestedArtboard,
    renderer::{RenderPath, Renderer},
    resetting_component::ResettingComponent,
    semantic::{
        semantic_data::SemanticData,
        semantic_manager::RuntimeSemanticManagerHandle,
        semantic_node::{SemanticNode, SemanticNodeRef},
    },
    shapes::{clipping_shape::ClippingShape, paint::shape_paint::ShapePaint, shape::Shape},
    status_code::StatusCode,
    text::{text_style::TextStyle, text_value_run::TextValueRun},
    viewmodel::viewmodel_instance::ViewModelInstance,
};

#[cfg(feature = "tools")]
pub type ArtboardCallback = fn(*mut ());
#[cfg(feature = "tools")]
pub type TestBoundsCallback = fn(*mut (), f32, f32, bool) -> u8;
#[cfg(feature = "tools")]
pub type IsAncestorCallback = fn(*mut (), u16) -> u8;
#[cfg(feature = "tools")]
pub type RootTransformCallback = fn(*mut (), f32, f32, bool) -> f32;

struct ArtboardDirtyState {
    collapsed_runs_dirty: Cell<bool>,
    depth: Cell<u32>,
    dirt: Cell<ComponentDirt>,
    did_change: Cell<bool>,
    change_serial: Cell<u32>,
    content_revision: Cell<u64>,
    // Bumped (wrapping) each time the draw order is sorted; state machines
    // read it to re-sort their hit components.
    draw_order_change_counter: Cell<u8>,
    host: RefCell<Option<ArtboardHostAttachment>>,
    quiet_host_row: Cell<u32>,
    // Our layer (UNIV-7604, UNIV-8096): the one owner of every state machine
    // instance bound to this artboard instance, held as typed weak pointers so
    // any batch applied to the artboard reaches every live machine without
    // caller-supplied lists. Dead entries are pruned on bind and on each batch.
    bound_machines: RefCell<
        Vec<
            std::rc::Weak<
                RefCell<
                    crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
                >,
            >,
        >,
    >,
    // Our layer (UNIV-7710): whether this instance owes time: a motion by
    // command plays on it, or a box of it is leaving
    // (`RuntimeArtboardDirtyHandle::owes_time`).
    owes_time: Cell<bool>,
    // Our layer (UNIV-8279): deferred gesture cancellation for bound state
    // machines that were borrowed when an enclosing row slept. Checked in O(1)
    // via `has_deferred_gesture_cancel` on machine entry and flushed on wake.
    has_deferred_gesture_cancel: Cell<bool>,
    deferred_gesture_cancels: RefCell<
        HashMap<
            usize,
            std::rc::Weak<
                RefCell<
                    crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
                >,
            >,
        >,
    >,
}

/// One mount relation, shared with the dirty state rather than duplicated in
/// Artboard. Each native host's parentArtboard is its Component::artboard,
/// fixed at onAddedDirty; mounting/onAddedClean installs that exact identity.
struct ArtboardHostAttachment {
    host: CoreHandle,
    inactive_change_sequence: crate::mechanical_port::source::artboard_host::InactiveChangeMark,
    parent_artboard: Option<CoreHandle>,
    artboard: Option<CoreHandle>,
    quiet_rows: Option<crate::source::artboard_component_list::QuietRowHostState>,
    // Our layer: the host is a list on an artboard that clips and has no host
    // of its own, the page's `screens` (css_layout/group_opacity.rs).
    page_row: bool,
    // Nuxie: this artboard's own inactive mark, beside its host's. A list
    // keeps running while one of its rows sleeps (live_move/collapse.rs), so
    // the changes a sleeping row missed are marked on the row when it wakes,
    // not on the list every awake row shares. An instance a live move
    // carries to another host takes the changes it missed with it
    // (live_move/transport.rs).
    own_inactive_change_sequence: Cell<u64>,
}
/// The actual Artboard dirty fields live separately from its mutable geometry,
/// so synchronous property callbacks can dirty the root currently being set.
#[derive(Clone)]
pub struct RuntimeArtboardDirtyHandle(Rc<ArtboardDirtyState>);
impl Default for RuntimeArtboardDirtyHandle {
    fn default() -> Self {
        Self(Rc::new(ArtboardDirtyState {
            collapsed_runs_dirty: Cell::new(true),
            depth: Cell::new(0),
            dirt: Cell::new(ComponentDirt::FILTHY),
            did_change: Cell::new(true),
            change_serial: Cell::new(0),
            content_revision: Cell::new(1),
            draw_order_change_counter: Cell::new(0),
            host: RefCell::new(None),
            quiet_host_row: Cell::new(u32::MAX),
            bound_machines: RefCell::new(Vec::new()),
            owes_time: Cell::new(false),
            has_deferred_gesture_cancel: Cell::new(false),
            deferred_gesture_cancels: RefCell::new(HashMap::new()),
        }))
    }
}
impl RuntimeArtboardDirtyHandle {
    /// Our layer (UNIV-7604, UNIV-8096): register a state machine instance
    /// bound to this artboard instance and prune any dropped entries.
    pub(crate) fn bind_state_machine(
        &self,
        machine: std::rc::Weak<
            RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
    ) {
        let mut machines = self.0.bound_machines.borrow_mut();
        machines.retain(|known| known.strong_count() > 0);
        machines.push(machine);
    }
    /// Our layer (UNIV-7604): whether a state machine instance is bound to
    /// this artboard instance and still alive.
    #[cfg(test)]
    pub(crate) fn has_bound_state_machine(&self) -> bool {
        self.0
            .bound_machines
            .borrow()
            .iter()
            .any(|machine| machine.strong_count() > 0)
    }
    /// Our layer (UNIV-8096): prune dropped entries from the bound-machine list
    /// so dead weak pointers release their `StateMachineInstance` blocks.
    pub(crate) fn prune_bound_machines(&self) {
        self.0
            .bound_machines
            .borrow_mut()
            .retain(|machine| machine.strong_count() > 0);
    }
    /// Our layer (UNIV-8096): prune dropped entries and return every live state
    /// machine instance bound to this artboard instance.
    pub(crate) fn live_bound_machines(
        &self,
    ) -> Vec<
        Rc<
            RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
    >{
        let mut machines = self.0.bound_machines.borrow_mut();
        machines.retain(|machine| machine.strong_count() > 0);
        machines.iter().filter_map(std::rc::Weak::upgrade).collect()
    }
    /// Our layer (UNIV-8279): O(1) check for whether any bound machine on this
    /// artboard has a deferred sleep gesture cancel waiting for its borrow to
    /// end.
    pub(crate) fn has_deferred_gesture_cancel(&self) -> bool {
        self.0.has_deferred_gesture_cancel.get()
    }
    /// Our layer (UNIV-8279): queue `machine` for deferred gesture
    /// cancellation when `try_borrow_mut()` failed during an enclosing sleep.
    pub(crate) fn defer_gesture_cancel(
        &self,
        machine: std::rc::Weak<
            RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
    ) {
        let mut pending = self.0.deferred_gesture_cancels.borrow_mut();
        pending.insert(std::rc::Weak::as_ptr(&machine) as usize, machine);
        self.0.has_deferred_gesture_cancel.set(true);
    }
    /// Our layer (UNIV-8279): consume any deferred gesture cancel queued for
    /// `machine`, returning whether it should cancel active gestures now.
    pub(crate) fn take_deferred_gesture_cancel(
        &self,
        machine: &std::rc::Weak<
            RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
    ) -> bool {
        if !self.0.has_deferred_gesture_cancel.get() {
            return false;
        }
        let mut pending = self.0.deferred_gesture_cancels.borrow_mut();
        let key = std::rc::Weak::as_ptr(machine) as usize;
        let matched = pending
            .remove(&key)
            .is_some_and(|known| known.ptr_eq(machine) && known.strong_count() > 0);
        self.0.has_deferred_gesture_cancel.set(!pending.is_empty());
        matched
    }
    /// Our layer (UNIV-8279): remove a dropped machine's deferred gesture
    /// cancel entry in O(1) so dead `Weak` entries do not linger when a
    /// deferred machine is dropped before flushing.
    pub(crate) fn forget_deferred_gesture_cancel(
        &self,
        machine: &std::rc::Weak<
            RefCell<
                crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
            >,
        >,
    ) {
        if !self.0.has_deferred_gesture_cancel.get() {
            return;
        }
        let mut pending = self.0.deferred_gesture_cancels.borrow_mut();
        let key = std::rc::Weak::as_ptr(machine) as usize;
        pending.remove(&key);
        self.0.has_deferred_gesture_cancel.set(!pending.is_empty());
    }
    /// Our layer (UNIV-8279): attempt to execute any deferred gesture cancels
    /// whose borrows have now been released (e.g. when a sleeping row wakes).
    pub(crate) fn flush_deferred_gesture_cancels(&self) {
        if !self.0.has_deferred_gesture_cancel.get() {
            return;
        }
        let candidates: Vec<
            Rc<
                RefCell<
                    crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
                >,
            >,
        > = {
            let mut pending = self.0.deferred_gesture_cancels.borrow_mut();
            let taken = std::mem::take(&mut *pending);
            self.0.has_deferred_gesture_cancel.set(false);
            taken.into_values().filter_map(|w| w.upgrade()).collect()
        };
        let mut still_borrowed = Vec::new();
        for machine in candidates {
            if let Ok(mut instance) = machine.try_borrow_mut() {
                instance.cancel_all_active_gestures();
            } else {
                still_borrowed.push(Rc::downgrade(&machine));
            }
        }
        if !still_borrowed.is_empty() {
            let mut pending = self.0.deferred_gesture_cancels.borrow_mut();
            for weak in still_borrowed {
                pending.insert(std::rc::Weak::as_ptr(&weak) as usize, weak);
            }
            self.0.has_deferred_gesture_cancel.set(!pending.is_empty());
        }
    }
    #[cfg(test)]
    pub(crate) fn bound_machine_entry_size() -> usize {
        std::mem::size_of::<
            std::rc::Weak<
                RefCell<
                    crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
                >,
            >,
        >()
    }
    #[cfg(test)]
    pub(crate) fn bound_machine_slot_count(&self) -> usize {
        self.0.bound_machines.borrow().len()
    }
    /// Our layer (UNIV-7710): this instance's own motions and exits began or
    /// stopped owing time (`Artboard::note_owed_time`, their one caller).
    pub(crate) fn set_owes_time(&self, owes: bool) {
        self.0.owes_time.set(owes);
    }

    /// Our layer (UNIV-7710): whether this instance owes time: a motion by
    /// command plays on it, or a box of it is leaving. What an instance it
    /// mounts owes is not counted here (UNIV-7888).
    pub(crate) fn owes_time(&self) -> bool {
        self.0.owes_time.get()
    }

    /// The component this artboard instance is mounted in (a nested
    /// artboard or a list), read without borrowing the artboard.
    pub(crate) fn host(&self) -> Option<CoreHandle> {
        self.0
            .host
            .borrow()
            .as_ref()
            .map(|attachment| attachment.host.clone())
    }
    pub fn collapse_changed(&self) {
        self.0.collapsed_runs_dirty.set(true);
    }
    /// Whether a collapse change since the last markCollapsedRuns left the
    /// members' collapsed-run skips stale.
    pub(crate) fn collapsed_runs_dirty(&self) -> bool {
        self.0.collapsed_runs_dirty.get()
    }
    pub(crate) fn clear_collapsed_runs_dirty(&self) {
        self.0.collapsed_runs_dirty.set(false);
    }
    /// sm_collapsedRunSkips++: one collapsed run skipped by updateComponents.
    #[inline]
    pub(crate) fn count_collapsed_run_skip(&self) {
        #[cfg(any(test, feature = "testing"))]
        COLLAPSED_RUN_SKIPS.with(|count| count.set(count.get() + 1));
    }
    pub fn change_serial(&self) -> u32 {
        self.0.change_serial.get()
    }

    /// What a kept result of this artboard's content keys on.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn content_revision(&self) -> u64 {
        self.0.content_revision.get()
    }

    /// Queue a CSS stacking change without borrowing an updating component.
    pub(crate) fn mark_css_draw_order_dirty(&self) {
        let dirt = self.component_dirt();
        if !dirt.contains(ComponentDirt::DRAW_ORDER) {
            self.set_component_dirt(dirt | ComponentDirt::DRAW_ORDER);
            self.on_component_dirty_at(0);
        }
    }

    pub(crate) fn draw_order_change_counter(&self) -> u8 {
        self.0.draw_order_change_counter.get()
    }

    /// Nuxie: the artboard that holds this one's host, read without borrowing
    /// either (css_layout/hosted_frame.rs).
    pub(crate) fn host_parent_artboard(&self) -> Option<CoreHandle> {
        self.0
            .host
            .borrow()
            .as_ref()
            .and_then(|attachment| attachment.parent_artboard.clone())
    }

    fn increment_change_serial(&self) {
        self.0
            .change_serial
            .set(self.0.change_serial.get().wrapping_add(1));
    }

    pub(crate) fn component_dirt(&self) -> ComponentDirt {
        self.0.dirt.get()
    }

    pub(crate) fn set_component_dirt(&self, dirt: ComponentDirt) {
        self.0.dirt.set(dirt);
    }

    /// Every component dirt notification passes here; only an artboard that a
    /// host has marked quiet has a row to wake.
    #[inline]
    pub fn wake_if_quiet_row(&self) {
        if self.0.quiet_host_row.get() != Artboard::NO_QUIET_ROW {
            self.wake_quiet_row();
        }
    }

    #[inline(never)]
    fn wake_quiet_row(&self) {
        let row = self.0.quiet_host_row.replace(Artboard::NO_QUIET_ROW);
        // Dispatch to the CURRENT host, not the list that originally marked
        // this artboard quiet. The shared callback state performs the same
        // current row identity check without borrowing a live layout host.
        if let Some(host) = self.0.host.borrow().as_ref() {
            if let (Some(rows), Some(artboard)) = (host.quiet_rows.as_ref(), host.artboard.as_ref())
            {
                rows.hosted_row_woke(artboard, row);
            }
        }
    }
    pub fn changed(&self) {
        self.0
            .content_revision
            .set(self.0.content_revision.get().wrapping_add(1));
        self.increment_change_serial();
        self.wake_if_quiet_row();
        self.notify_changed();
    }

    fn notify_changed(&self) {
        // Artboard::changed: guard, set, then notify the actual parent. Neither
        // the geometry root nor its host needs to be borrowed for this callback.
        if self.0.did_change.replace(true) {
            return;
        }
        let parent = self
            .0
            .host
            .borrow()
            .as_ref()
            .and_then(|attachment| attachment.parent_artboard.clone());
        if let Some(parent) = parent {
            if let Some(dirty) = parent.artboard_dirty_handle() {
                dirty.changed();
            }
        }
    }

    pub fn on_component_dirty_at(&self, graph_order: u32) {
        #[cfg(any(test, feature = "testing"))]
        DIRT_NOTIFICATIONS.with(|count| count.set(count.get() + 1));
        self.wake_if_quiet_row();
        self.0.did_change.set(true);
        self.0
            .content_revision
            .set(self.0.content_revision.get().wrapping_add(1));
        self.increment_change_serial();
        self.mark_components_dirty();
        if graph_order < self.0.depth.get() {
            self.0.depth.set(graph_order);
        }
    }
    /// `count` onComponentDirty notifications with no other code between
    /// them, the lowest graph order among them `lowest_order`. Only the first
    /// can find a quiet row to wake, and it does so before any of them
    /// advances the counters, which then advance once per notification.
    pub(crate) fn on_components_dirty(&self, count: u32, lowest_order: u32) {
        #[cfg(any(test, feature = "testing"))]
        DIRT_NOTIFICATIONS
            .with(|notifications| notifications.set(notifications.get() + u64::from(count)));
        self.wake_if_quiet_row();
        self.0.did_change.set(true);
        self.0
            .content_revision
            .set(self.0.content_revision.get().wrapping_add(u64::from(count)));
        self.0
            .change_serial
            .set(self.0.change_serial.get().wrapping_add(count));
        self.mark_components_dirty();
        if lowest_order < self.0.depth.get() {
            self.0.depth.set(lowest_order);
        }
    }
    pub fn mark_components_dirty(&self) {
        self.0
            .dirt
            .set(self.0.dirt.get() | ComponentDirt::COMPONENTS);
    }
    pub fn has_component_dirt(&self) -> bool {
        self.0.dirt.get().contains(ComponentDirt::COMPONENTS)
    }
    pub(crate) fn clear_components_dirt(&self) {
        self.0
            .dirt
            .set(self.0.dirt.get() & !ComponentDirt::COMPONENTS);
    }
    pub(crate) fn set_depth(&self, depth: u32) {
        self.0.depth.set(depth);
    }
    pub(crate) fn depth(&self) -> u32 {
        self.0.depth.get()
    }
}

#[derive(Clone, Copy)]
struct DependencyOrderEntry {
    object_index: u32,
    helper_slot: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecipeState {
    Unbuilt,
    Valid,
    Unusable,
}

/// How `sort_dependencies` finds the dependency order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DependencySort {
    /// The first build: replay the source's recipe when it fits, else sort.
    MayReplaySource,
    /// A rebuild of a live instance (`rebuild_derived_lists`): always sort in
    /// full, and leave this instance's own recipe unusable. Its tree may no
    /// longer be its source's, and the replay's only guard is an equal object
    /// count.
    InFull,
}

pub type RuntimeDrawVisitor = Rc<dyn Fn(&CoreHandle, &mut Renderer)>;

struct DrawVisitorScope {
    artboard: CoreHandle,
    previous: Option<RuntimeDrawVisitor>,
}
impl Drop for DrawVisitorScope {
    fn drop(&mut self) {
        self.artboard
            .with_downcast_mut::<Artboard, _>(|a| a.draw_visitor = self.previous.take());
    }
}

pub(crate) struct ActiveRasterGuard(CoreHandle);
impl Drop for ActiveRasterGuard {
    fn drop(&mut self) {
        self.0.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .drawing_raster
                .set(artboard.drawing_raster.get().saturating_sub(1));
        });
    }
}

pub(crate) struct ActiveScreenPassGuard(CoreHandle);
impl Drop for ActiveScreenPassGuard {
    fn drop(&mut self) {
        self.0.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .drawing_screen_pass
                .set(artboard.drawing_screen_pass.get().saturating_sub(1));
        });
    }
}

/// drawDrawableRange's loop-carried state.
struct DrawRangeState {
    // Like the C++ method's live `this`, retain the existing runtime root for
    // the range, including its final focus cleanup. Every visitor read is
    // still fresh, and no root borrow crosses a draw call. Source artboards
    // stay on the generation-checked arena access path.
    runtime_receiver: Option<RuntimeArtboardInstanceHandle>,
    empty_clips: i32,
    pending_clip_operations: Vec<RuntimeDrawableOccurrence>,
    // Whether the artboard has a draw visitor, as last read by a listed
    // Shape's step. The visitor is set for a whole draw and restored when a
    // nested draw ends, so only a drawable's own draw (which can run
    // callbacks) clears this for a fresh read.
    has_visitor: Option<bool>,
    // Our layer: which of a Screen's draws this range is, for its own content
    // only (css_layout/group_opacity.rs). A nested range starts without one.
    screen: Option<crate::css_layout::group_opacity::ScreenPass>,
    // Our layer: the entries of this Screen's copies that fly in place,
    // which its own draw leaves out and their lifts draw
    // (css_layout/lift.rs). None outside a step, and in a lift's own draw.
    skip: Option<Rc<HashSet<RuntimeDrawableOccurrence>>>,
    // Our layer: this Screen's flights that draw out of clipping boxes they
    // sit in (css_layout/paint_order.rs, `Escape`). None when it has none.
    escapes: Option<Rc<Vec<crate::css_layout::paint_order::Escape>>>,
}

impl DrawRangeState {
    fn new(root: &CoreHandle) -> Self {
        let runtime_receiver = root.runtime_artboard_instance();
        let (skip, escapes) = Artboard::with_root(root, runtime_receiver.as_ref(), |artboard| {
            (
                (artboard.drawing_lift == 0)
                    .then(|| Rc::clone(&artboard.lifts.borrow().skip))
                    .filter(|skip| !skip.is_empty()),
                (!artboard.flight_escapes.is_empty()).then(|| Rc::clone(&artboard.flight_escapes)),
            )
        })
        .unwrap_or_default();
        Self {
            runtime_receiver,
            empty_clips: 0,
            pending_clip_operations: Vec::new(),
            has_visitor: None,
            screen: None,
            skip,
            escapes,
        }
    }

    /// When `entry` is a flight that sits inside clipping boxes, restores
    /// their open clips for its draw and answers the boxes it left, for
    /// `enter_box_clips` after the draw.
    #[inline]
    fn leave_clips(
        &self,
        entry: &RuntimeDrawableOccurrence,
        renderer: &mut Renderer,
    ) -> Vec<CoreHandle> {
        let Some(escapes) = self.escapes.as_ref() else {
            return Vec::new();
        };
        escapes
            .iter()
            .find(|escape| crate::css_layout::paint_order::same(&escape.flight, entry))
            .map(|escape| {
                crate::css_layout::group_opacity::leave_box_clips(&escape.boxes, renderer)
            })
            .unwrap_or_default()
    }

    /// The cached answer inline in each listed step; the fresh read out of
    /// line.
    #[inline(always)]
    fn has_visitor(&mut self, root: &CoreHandle) -> bool {
        match self.has_visitor {
            Some(has_visitor) => has_visitor,
            None => self.read_has_visitor(root),
        }
    }

    #[inline(never)]
    fn read_has_visitor(&mut self, root: &CoreHandle) -> bool {
        let has_visitor = match self.runtime_receiver.as_ref() {
            Some(receiver) => receiver.with_artboard(|instance| instance.draw_visitor.is_some()),
            None => root
                .with_downcast::<Artboard, _>(|a| a.draw_visitor.is_some())
                .unwrap_or(false),
        };
        self.has_visitor = Some(has_visitor);
        has_visitor
    }
}

/// Nuxie: a rounded rectangle in a flying element's content space, from (0, 0)
/// to its size, that bounds what the unit draws while it flies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightClip {
    pub width: f32,
    pub height: f32,
    pub radii: crate::css_layout::paint::Radii,
}

impl FlightClip {
    /// The rectangle it bounds, corners aside.
    pub(crate) fn area(&self) -> Aabb {
        Aabb::new(0.0, 0.0, self.width, self.height)
    }
}

/// A rectangle and, when it is rounded, its radii.
pub(crate) type ArtboardClipShape = (Aabb, Option<crate::css_layout::paint::Radii>);

/// The rectangles an artboard's render paths are built from
/// (`Artboard::artboard_clip_shapes`), in the space its background is drawn
/// in.
pub(crate) struct ArtboardClipShapes {
    /// Its layout box, less its content origin.
    pub(crate) background: Aabb,
    /// A CSS artboard's paint geometry: its BoxPaint's rectangle, or its
    /// border box.
    pub(crate) painted: Option<crate::mechanical_port::source::layout_component::CssBoxGeometry>,
    /// `paths.local`: what it paints, and its frame clip when no BoxPaint
    /// moved its background.
    pub(crate) local: ArtboardClipShape,
    /// `paths.world`.
    pub(crate) world: ArtboardClipShape,
    /// `paths.frame_clip`: its frame clip when a BoxPaint moved its
    /// background.
    pub(crate) frame_clip: Option<ArtboardClipShape>,
    /// A CSS artboard's padding-box clip (`paths.clip`): None in Rive mode,
    /// Some(None) when no axis clips.
    pub(crate) css_clip: Option<Option<(Aabb, crate::css_layout::paint::Radii, (bool, bool))>>,
}

impl ArtboardClipShapes {
    /// The frame clip `frame_clip_path` yields: `paths.frame_clip`, or
    /// `paths.local`.
    pub(crate) fn frame(&self) -> ArtboardClipShape {
        self.frame_clip.unwrap_or(self.local)
    }
}

pub struct Artboard {
    // Nuxie: unchecked, checked ordinary root, or checked live-move Page.
    // Definition replacement creates a fresh occurrence and a fresh decision.
    pub(crate) page_boundary: Option<Rc<crate::page_player::Boundary>>,
    pub(crate) live_move_scene: Option<Option<Rc<crate::hosted_scene::SceneState>>>,
    pub base: ArtboardBase,
    core_arena: CoreArena,
    definition_owner: Option<CoreArena>,
    objects: Vec<Option<CoreHandle>>,
    // Our layer (UNIV-7604): the order of the objects, apart from their ids,
    // for an instance whose tree is edited at run time. None for loaded
    // content, whose order is its object table. When set, the draw list, the
    // draw rules walk and the CSS paint tie-break read it in place of table
    // position (`rebuild_derived_lists`, docs/PORTING.md).
    object_order: Option<Vec<CoreHandle>>,
    // Our layer (UNIV-7604): what commands applied to this instance keep:
    // the ids they gave, and the table slots they freed (artboard_commands.rs).
    // None until the first batch.
    command_tree: Option<Box<artboard_commands::CommandTree>>,
    source_state: std::cell::OnceCell<Box<ArtboardSourceState>>,
    dependency_order: Vec<crate::mechanical_port::source::component::ComponentOccurrenceHandle>,
    // Built once initialize has fixed the edges, and again by each rebuild
    // (`rebuild_derived_lists`); see component_graph.rs.
    component_graph: Option<Rc<crate::mechanical_port::source::component_graph::ComponentGraph>>,
    dependency_order_recipe: RefCell<Sidecar<Vec<DependencyOrderEntry>>>,
    recipe_state: std::cell::Cell<RecipeState>,
    dispose_source_for_replacement: bool,
    drawables: Vec<RuntimeDrawableOccurrence>,
    clipping_shapes: LazyVector<CoreHandle>,
    layer_masks: LazyVector<CoreHandle>,
    draw_targets: LazyVector<CoreHandle>,
    // Nuxie: the PropertyTransition records, which a driver write looks in
    // for the one that eases it (page_player/transition.rs). Derived with
    // the other lists, at setup and by `rebuild_derived_lists`.
    property_transitions: Vec<CoreHandle>,
    // Nuxie: the AnimationFollow records collected at setup, and the resolved
    // scene-file follow links (populated only on CSS-mode instances).
    animation_follows: Vec<CoreHandle>,
    follow_links: Vec<Rc<crate::animation_follow::SceneFollowLink>>,
    nested_artboards: LazyVector<CoreHandle>,
    component_lists: LazyVector<CoreHandle>,
    // Fixed once the artboard is initialized; shared so walks need no copy.
    artboard_hosts: Rc<Vec<CoreHandle>>,
    // Runtime handles execute callback-bearing teardown while the root is
    // still resolvable, before releasing their final Rc.
    drop_callbacks_prepared: bool,
    host_data_context_consumers:
        Rc<Vec<crate::source::data_bind::host_data_context_consumer::HostDataContextConsumer>>,
    joysticks: LazyVector<CoreHandle>,
    // The BitmapCache child, collected in initialize(). None unless the
    // artboard has one; the object itself owns the offscreen render state.
    bitmap_cache: Option<CoreHandle>,
    // Our layer (css_layout/group_opacity.rs): the picture this artboard
    // fades as while hosted. It belongs to one instance, so it's never copied.
    pub(crate) group_picture: crate::css_layout::group_opacity::GroupPicture,
    // Our layer: which of a Screen's draws its next content draw is, set by
    // that draw and taken by the content draw (css_layout/group_opacity.rs).
    pub(crate) screen_pass: std::cell::Cell<Option<crate::css_layout::group_opacity::ScreenPass>>,
    // Our layer: what a Screen's draw left for its list to draw after every
    // row, set by that draw and taken by the list in the same draw
    // (css_layout/group_opacity.rs, `take_lifted`).
    pub(crate) lifted: std::cell::Cell<Option<crate::css_layout::group_opacity::ScreenList>>,
    // Our layer: the lifts this Screen draws and those of its own copies
    // while a step flies in place (css_layout/lift.rs). Empty otherwise.
    pub(crate) lifts: RefCell<crate::css_layout::lift::ScreenLifts>,
    // Our layer: the flights the last sort placed inside clipping boxes'
    // brackets, which draw out of those clips (css_layout/paint_order.rs,
    // `Escape`). Empty outside a step.
    pub(crate) flight_escapes: Rc<Vec<crate::css_layout::paint_order::Escape>>,
    // Our layer: how many lift draws of this Screen are running; while one
    // is, its ranges keep what its own draw leaves out.
    pub(crate) drawing_lift: u32,
    // Our layer: how many kept offscreen rasters are currently being drawn
    // into on this artboard (BitmapCache, NestedArtboardMeshHost, LayerMask
    // content and source canvases, and ArtboardPaintSource).
    drawing_raster: Cell<u32>,
    // Our layer: how many lifted Screen passes (`ScreenPass`) are currently
    // running on this artboard.
    drawing_screen_pass: Cell<u32>,
    // Our layer, test builds: what a Screen's last draw read of its split, and
    // the content revision after it (css_layout/group_opacity.rs).
    #[cfg(any(test, feature = "testing"))]
    pub(crate) split_seen: Cell<Option<(u64, u64)>>,
    scripted_objects: LazyVector<CoreHandle>,
    scripted_interpolators: RefCell<
        HashMap<
            CoreHandle,
            Rc<crate::source::scripted::scripted_interpolator::StatefulScriptedInterpolator>,
        >,
    >,
    // Shared so advance iterates one snapshot without copying; edited in place
    // via `Rc::make_mut` between frames when unshared.
    advancing_components: Rc<Vec<AdvancingComponentHandle>>,
    // Nuxie: the frames this artboard has advanced (`NEW_FRAME`), so a
    // semantic record's bounds retry can last one frame (UNIV-7008).
    frames_advanced: Cell<u64>,
    instance_value_binds_source: Option<CoreHandle>,
    instance_value_binds_pending: bool,
    pub(crate) data_bind_container: DataBindContainer,
    scripting_vm: Option<RuntimeScriptingVmHandle>,
    file: RuntimeFileWeakHandle,
    pub(crate) draw_visitor: Option<RuntimeDrawVisitor>,
    draw_visitor_file: Option<RuntimeFileWeakHandle>,
    joysticks_apply_before_update: bool,
    dirty_state: RuntimeArtboardDirtyHandle,
    factory: Option<RuntimeFactoryHandle>,
    first_drawable: Option<RuntimeDrawableOccurrence>,
    // The drawables' order as a flat list, rebuilt after they are relinked.
    draw_links: Rc<crate::mechanical_port::source::draw_list::DrawLinks>,
    is_instance: bool,
    frame_origin: bool,
    dirty_layout: HashSet<CoreHandle>,
    is_cleaning_dirty_layouts: bool,
    focus_tree_deferred: bool,
    owned_inherited_interpolator: Option<
        Box<crate::mechanical_port::source::animation::keyframe_interpolator::KeyFrameInterpolator>,
    >,
    original_width: f32,
    original_height: f32,
    updates_own_layout: bool,
    host_transform_marked_dirty: bool,
    owned_focus_manager: Option<RuntimeFocusManagerHandle>,
    active_focus_manager: Option<RuntimeFocusManagerWeakHandle>,
    active_semantic_manager: Option<RuntimeSemanticManagerHandle>,
    semantic_boundary_node: Option<SemanticNodeRef>,
    /// Our layer (UNIV-7604): the parent node the last focus tree build put
    /// this artboard's top nodes under, kept in every build so nodes made by
    /// command join the same place.
    focus_tree_parent: Option<FocusNodeRef>,
    /// Our layer (UNIV-7604): the node the last semantic tree build put this
    /// artboard's records under when they have no semantic parent of their
    /// own (the boundary for a hosted artboard, else the parent the build
    /// was given), kept so records made by command join the same place.
    semantic_tree_parent: Option<SemanticNodeRef>,
    #[cfg(feature = "tools")]
    external_parent_focus_node: Option<FocusNodeRef>,
    #[cfg(feature = "tools")]
    seen_image_reveal_generation: u32,
    #[cfg(feature = "tools")]
    has_updated: bool,
    #[cfg(feature = "artboard-replace")]
    artboard_id: u16,
    // The file source and every descendant instance share this independent
    // lifetime counter, including an instance made from another instance.
    instance_count: Option<Rc<()>>,
    artboard_source: Option<CoreHandle>,
    runtime_self: RuntimeArtboardInstanceWeakHandle,
    audio_engine: Option<AudioEngineRef>,
    volume: f32,
    skip_self_transform: bool,
    /// Nuxie: this artboard reads its origin as a pivot only, as a CSS
    /// artboard does, without a CSS record of its own: the stand-in a live
    /// move leaves in a unit's slot. Runtime only.
    pivot_only_origin: bool,
    #[cfg(feature = "tools")]
    layout_changed_callback: Option<ArtboardCallback>,
    #[cfg(feature = "tools")]
    layout_dirty_callback: Option<ArtboardCallback>,
    #[cfg(feature = "tools")]
    transform_dirty_callback: Option<ArtboardCallback>,
    #[cfg(feature = "tools")]
    test_bounds_callback: Option<TestBoundsCallback>,
    #[cfg(feature = "tools")]
    is_ancestor_callback: Option<IsAncestorCallback>,
    #[cfg(feature = "tools")]
    root_transform_callback: Option<RootTransformCallback>,
    #[cfg(feature = "tools")]
    pub callback_user_data: *mut (),
}

impl Default for Artboard {
    fn default() -> Self {
        let dirty_state = RuntimeArtboardDirtyHandle::default();
        let mut base = ArtboardBase::default();
        base.base
            .as_component_mut()
            .expect("Artboard Component")
            .bind_artboard_dirt(dirty_state.clone());
        base.base.set_clip(true);
        Self {
            base,
            core_arena: CoreArena::default(),
            definition_owner: None,
            objects: Vec::new(),
            object_order: None,
            command_tree: None,
            source_state: std::cell::OnceCell::new(),
            dependency_order: Vec::new(),
            component_graph: None,
            dependency_order_recipe: RefCell::new(Sidecar::default()),
            recipe_state: std::cell::Cell::new(RecipeState::Unbuilt),
            dispose_source_for_replacement: false,
            drawables: Vec::new(),
            clipping_shapes: LazyVector::default(),
            layer_masks: LazyVector::default(),
            draw_targets: LazyVector::default(),
            property_transitions: Vec::new(),
            animation_follows: Vec::new(),
            follow_links: Vec::new(),
            nested_artboards: LazyVector::default(),
            component_lists: LazyVector::default(),
            artboard_hosts: Rc::default(),
            drop_callbacks_prepared: false,
            host_data_context_consumers: Rc::default(),
            joysticks: LazyVector::default(),
            bitmap_cache: None,
            group_picture: Default::default(),
            screen_pass: Default::default(),
            lifted: Default::default(),
            lifts: RefCell::default(),
            flight_escapes: Rc::default(),
            drawing_lift: 0,
            drawing_raster: Cell::new(0),
            drawing_screen_pass: Cell::new(0),
            #[cfg(any(test, feature = "testing"))]
            split_seen: Cell::default(),
            scripted_objects: LazyVector::default(),
            scripted_interpolators: RefCell::new(HashMap::new()),
            advancing_components: Rc::new(Vec::new()),
            frames_advanced: Cell::new(0),
            instance_value_binds_source: None,
            instance_value_binds_pending: false,
            data_bind_container: DataBindContainer::default(),
            scripting_vm: None,
            page_boundary: None,
            live_move_scene: None,
            file: RuntimeFileWeakHandle::default(),
            draw_visitor: None,
            draw_visitor_file: None,
            joysticks_apply_before_update: true,
            dirty_state,
            factory: None,
            first_drawable: None,
            draw_links: Rc::default(),
            is_instance: false,
            frame_origin: true,
            dirty_layout: HashSet::new(),
            is_cleaning_dirty_layouts: false,
            focus_tree_deferred: false,
            owned_inherited_interpolator: None,
            original_width: 0.0,
            original_height: 0.0,
            updates_own_layout: true,
            host_transform_marked_dirty: false,
            owned_focus_manager: None,
            active_focus_manager: None,
            active_semantic_manager: None,
            semantic_boundary_node: None,
            focus_tree_parent: None,
            semantic_tree_parent: None,
            #[cfg(feature = "tools")]
            external_parent_focus_node: None,
            #[cfg(feature = "tools")]
            seen_image_reveal_generation: 0,
            #[cfg(feature = "tools")]
            has_updated: false,
            #[cfg(feature = "artboard-replace")]
            artboard_id: 0,
            instance_count: None,
            artboard_source: None,
            runtime_self: RuntimeArtboardInstanceWeakHandle::default(),
            audio_engine: None,
            volume: 1.0,
            skip_self_transform: false,
            pivot_only_origin: false,
            #[cfg(feature = "tools")]
            layout_changed_callback: None,
            #[cfg(feature = "tools")]
            layout_dirty_callback: None,
            #[cfg(feature = "tools")]
            transform_dirty_callback: None,
            #[cfg(feature = "tools")]
            test_bounds_callback: None,
            #[cfg(feature = "tools")]
            is_ancestor_callback: None,
            #[cfg(feature = "tools")]
            root_transform_callback: None,
            #[cfg(feature = "tools")]
            callback_user_data: std::ptr::null_mut(),
        }
    }
}

fn can_continue(code: StatusCode) -> bool {
    code != StatusCode::InvalidObject
}

// Initialization resolves the fixed imported object table without borrowing
// the Artboard whose virtual lifecycle method is currently running.
struct ArtboardObjectContext {
    arena: CoreArena,
    objects: Vec<Option<CoreHandle>>,
}
impl CoreContext for ArtboardObjectContext {
    fn core_arena(&self) -> &CoreArena {
        &self.arena
    }
    fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
        self.objects.get(id as usize).cloned().flatten()
    }
}
impl KeyedObjectContext for ArtboardObjectContext {
    fn resolves_object(&self, id: u32) -> bool {
        self.resolve_handle(id).is_some()
    }
    fn resolve_object(&mut self, id: u32) -> Option<CoreHandle> {
        self.resolve_handle(id)
    }
    fn object_supports_property(&self, id: u32, key: u32) -> bool {
        self.resolve_handle(id)
            .and_then(|object| {
                object.with(|object| CoreRegistry::object_supports_property(object, key))
            })
            .unwrap_or(false)
    }
    fn overrides_keyed_interpolation(&self, object: &CoreHandle, key: u32) -> bool {
        object
            .with_mut(|object| {
                object
                    .overrides_keyed_interpolation(key as i32)
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }
}
impl LinearAnimationArtboard for ArtboardObjectContext {
    fn apply_keyed_object(
        &mut self,
        object: CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(&object, self, time, mix, context);
    }

    fn apply_keyed_object_borrowed(
        &mut self,
        object: &CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(object, self, time, mix, context);
    }
    fn apply_keyed_object_cells(
        &mut self,
        _object: &CoreHandle,
        cells: &crate::mechanical_port::source::animation::keyframe_cells::KeyedObjectCells,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_cells(cells, self, time, mix, context);
    }
}

// Runtime callbacks receive the live Artboard in pinned C++. Resolve its
// object table on demand instead of copying every handle before each callback.
// The root borrow is released before the resolved occurrence is invoked, so
// keyed properties and joysticks remain free to synchronously dirty the same
// Artboard.
struct RuntimeArtboardObjectContext<'a> {
    arena: CoreArena,
    root: CoreHandle,
    // The caller's runtime instance that `root` named when an animation began
    // applying; borrowed, so the context never prolongs it.
    instance: Option<&'a RuntimeArtboardInstanceHandle>,
}

impl CoreContext for RuntimeArtboardObjectContext<'_> {
    fn core_arena(&self) -> &CoreArena {
        &self.arena
    }

    fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
        // While the root still names the instance this context was built
        // for, read that instance's object table as with_artboard would.
        if let Some(instance) = &self.instance
            && self.root.names_runtime_artboard(Rc::as_ptr(&instance.0))
        {
            return instance.with_artboard(|artboard| artboard.base.resolve_handle(id));
        }
        self.resolve_through_root(id)
    }
}

impl RuntimeArtboardObjectContext<'_> {
    #[cold]
    #[inline(never)]
    fn resolve_through_root(&self, id: u32) -> Option<CoreHandle> {
        self.root
            .with_artboard(|artboard| artboard.resolve_handle(id))
            .flatten()
    }
}

impl KeyedObjectContext for RuntimeArtboardObjectContext<'_> {
    fn resolves_object(&self, id: u32) -> bool {
        self.resolve_handle(id).is_some()
    }

    fn resolve_object(&mut self, id: u32) -> Option<CoreHandle> {
        self.resolve_handle(id)
    }

    fn object_supports_property(&self, id: u32, key: u32) -> bool {
        self.resolve_handle(id)
            .and_then(|object| {
                object.with(|object| CoreRegistry::object_supports_property(object, key))
            })
            .unwrap_or(false)
    }

    fn overrides_keyed_interpolation(&self, object: &CoreHandle, key: u32) -> bool {
        object
            .with_mut(|object| {
                object
                    .overrides_keyed_interpolation(key as i32)
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }
}

impl LinearAnimationArtboard for RuntimeArtboardObjectContext<'_> {
    fn apply_keyed_object(
        &mut self,
        object: CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(&object, self, time, mix, context);
    }

    fn apply_keyed_object_borrowed(
        &mut self,
        object: &CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(object, self, time, mix, context);
    }
    fn apply_keyed_object_cells(
        &mut self,
        _object: &CoreHandle,
        cells: &crate::mechanical_port::source::animation::keyframe_cells::KeyedObjectCells,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_cells(cells, self, time, mix, context);
    }
}

crate::mechanical_port::source::transform_component::impl_transform_update!(Artboard,
    |owner, dirt| { crate::mechanical_port::source::layout_component::LayoutComponent::update_occurrence::<Self>(owner, dirt, |object| object.update_render_path());
        if owner.is_alive() { Self::update_after_layout_super_handle(owner, dirt); } },
    |object: &mut Self| { let (x,y) = (object.pivot_origin_x(), object.pivot_origin_y()); object.base.base.update_transform_for_artboard(x,y); },
    |_owner| {},
    |object: &mut Self| { object.base.base.compose_world_transform(); },
    crate::mechanical_port::source::layout_component::LayoutComponent::update_constraints_occurrence::<Self>);

impl Artboard {
    pub fn new() -> Box<Self> {
        let mut artboard = Box::new(Self::default());
        #[cfg(feature = "tools")]
        {
            // SAFETY: the tools callback ABI retains this address only for the lifetime of the
            // boxed Artboard allocated above; Artboard is never moved out of that Box.
            artboard.callback_user_data = (&mut *artboard as *mut Artboard).cast();
        }
        artboard
    }

    #[cfg(any(test, feature = "tools", feature = "testing"))]
    pub fn with_factory(factory: RuntimeFactoryHandle) -> Self {
        let mut artboard = Self::default();
        artboard.factory = Some(factory);
        artboard.base.base.set_clip(true);
        artboard
    }

    /// Nuxie: the PropertyTransition records of this artboard.
    pub(crate) fn property_transitions(&self) -> &[CoreHandle] {
        &self.property_transitions
    }

    /// The frames this artboard has advanced (`NEW_FRAME`).
    pub(crate) fn frames_advanced(&self) -> u64 {
        self.frames_advanced.get()
    }

    pub fn frame_id() -> u64 {
        nuxie_render_api::artboard_draw_frame_id()
    }

    /// `changed`, outside the dependency order, recomputed what a layout box
    /// may measure; the next update pass checks it (UNIV-4844).
    pub(crate) fn queue_measured_content(&self, changed: CoreHandle) {
        if let Some(graph) = &self.component_graph {
            graph.queue_measured_content(changed);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn layout_pass_count() -> u64 {
        LAYOUT_PASS_COUNT.with(Cell::get)
    }

    #[cfg(any(test, feature = "tools"))]
    pub fn inc_frame_id() {
        nuxie_render_api::increment_artboard_draw_frame_id();
    }

    pub fn set_active_focus_manager(&mut self, manager: Option<RuntimeFocusManagerHandle>) {
        self.active_focus_manager = manager.as_ref().map(RuntimeFocusManagerHandle::downgrade);
    }

    pub fn focus_manager(&self) -> Option<RuntimeFocusManagerHandle> {
        self.active_focus_manager
            .as_ref()
            .and_then(RuntimeFocusManagerWeakHandle::upgrade)
    }

    pub fn ensure_focus_manager(&mut self) -> RuntimeFocusManagerHandle {
        if let Some(manager) = &self.active_focus_manager {
            return manager
                .upgrade()
                .expect("adopted focus manager must outlive its artboard");
        }
        let manager = self
            .owned_focus_manager
            .get_or_insert_with(|| RuntimeFocusManagerHandle::new(FocusManager::new()))
            .clone();
        self.active_focus_manager = Some(manager.downgrade());
        manager
    }

    /// Tear down the previous tree and adopt the manager. With `build_tree`
    /// false, the host owns placing the next tree and deferred remains true.
    pub fn adopt_focus_manager_handle(
        root: &CoreHandle,
        manager: Option<RuntimeFocusManagerHandle>,
        build_tree: bool,
    ) {
        let (manager, current) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    manager.or_else(|| artboard.owned_focus_manager.clone()),
                    artboard.focus_manager(),
                )
            })
            .expect("live Artboard");
        let unchanged = match (&current, &manager) {
            (Some(current), Some(manager)) => current.ptr_eq(manager),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        if current.is_some() {
            Self::cleanup_focus_tree_handle(root);
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.set_active_focus_manager(manager.clone());
            artboard.focus_tree_deferred = manager.is_some() && !build_tree;
        });
        if manager.is_some() && build_tree {
            Self::build_focus_tree_handle(root, manager, None);
        }
    }

    pub fn focus_tree_deferred(&self) -> bool {
        self.focus_tree_deferred
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn focus_tree_builds() -> u64 {
        FOCUS_TREE_BUILDS.with(Cell::get)
    }

    pub fn focus_manager_handle(&self) -> Option<RuntimeFocusManagerHandle> {
        self.focus_manager()
    }

    pub fn set_active_semantic_manager(&mut self, manager: Option<RuntimeSemanticManagerHandle>) {
        self.active_semantic_manager = manager;
    }

    pub fn semantic_manager(&self) -> Option<RuntimeSemanticManagerHandle> {
        self.active_semantic_manager.clone()
    }

    pub fn semantic_manager_handle(&self) -> Option<RuntimeSemanticManagerHandle> {
        self.semantic_manager()
    }

    pub fn semantic_boundary_node(&self) -> Option<SemanticNodeRef> {
        self.semantic_boundary_node.clone()
    }

    pub fn shape_world_transform(&self) -> Mat2D {
        self.world_transform()
    }

    pub fn virtualizable_component(&mut self) -> &mut Component {
        self.base
            .base
            .as_component_mut()
            .expect("Artboard Component")
    }

    pub fn updates_own_layout(&self) -> bool {
        self.updates_own_layout
    }
    pub fn take_layout_data(
        &mut self,
    ) -> &mut crate::mechanical_port::source::layout::layout_data::LayoutData {
        self.updates_own_layout = false;
        &mut self.base.base.layout_data
    }

    pub fn did_change(&self) -> bool {
        self.dirty_state.0.did_change.get()
    }

    /// The BitmapCache child of this artboard, if one exists. Its presence
    /// enables cache-as-bitmap rendering. Populated during initialize().
    pub fn bitmap_cache(&self) -> Option<CoreHandle> {
        self.bitmap_cache.clone()
    }
    pub fn dirty_handle(&self) -> RuntimeArtboardDirtyHandle {
        self.dirty_state.clone()
    }

    pub fn core_arena(&self) -> &CoreArena {
        &self.core_arena
    }

    pub fn set_core_arena(&mut self, arena: CoreArena) {
        self.core_arena = arena.weak_handle();
    }

    #[cfg(feature = "test-support")]
    pub fn objects_capacity(&self) -> usize {
        self.objects.capacity()
    }

    pub fn objects(&self) -> &[Option<CoreHandle>] {
        &self.objects
    }

    /// Our layer (UNIV-7709, UNIV-8235): whether this instance's object table
    /// holds any pressable element: a `LayoutCssStyle` record marked
    /// `pressable`, or a text run marked `pressable`, by the one rule of
    /// animation/press_group.rs (`pressable_element`). Zero allocation.
    pub(crate) fn holds_pressable(&self) -> bool {
        self.objects.iter().flatten().any(|object| {
            crate::mechanical_port::source::animation::press_group::pressable_element(object)
                .is_some()
        })
    }

    /// Our layer (UNIV-7709, UNIV-7983, UNIV-7944): whether this instance
    /// itself (ignoring hosted children) holds a pressable element
    /// (`pressable_element`), or a `DragSource` on a CSS-mode artboard. Zero
    /// allocation.
    fn own_needs_pointer_router(&self) -> bool {
        let css_mode = self.base.base.is_css_mode();
        self.objects.iter().flatten().any(|object| {
            crate::mechanical_port::source::animation::press_group::pressable_element(object)
                .is_some()
                || (css_mode && object.is_type_of(crate::drag_source::DragSource::TYPE_KEY))
        })
    }

    /// Our layer (UNIV-7709, UNIV-7983, UNIV-7944): whether a static page on
    /// this instance (or any hosted nested artboard or active list row beneath
    /// it) needs the engine's pointer router. Zero allocation when no hosted
    /// artboards or component lists are present.
    pub(crate) fn needs_pointer_router(&self) -> bool {
        if self.own_needs_pointer_router() {
            return true;
        }
        if self.nested_artboards().is_empty() && self.artboard_component_lists().is_empty() {
            return false;
        }
        let mut visited = Vec::new();
        self.hosted_needs_pointer_router(&mut visited)
    }

    fn hosted_needs_pointer_router(&self, visited: &mut Vec<(usize, usize, u64)>) -> bool {
        for nested in self.nested_artboards() {
            let child = nested
                .with(|object| {
                    object
                        .as_nested_artboard()
                        .and_then(|nested| nested.artboard_instance_default())
                })
                .flatten();
            if let Some(child) = child
                && Self::instance_needs_pointer_router(&child, visited)
            {
                return true;
            }
        }
        for list in self.artboard_component_lists() {
            let children = list
                .with_downcast::<ArtboardComponentList, _>(
                    ArtboardComponentList::live_row_artboards,
                )
                .unwrap_or_default();
            for child in children {
                if Self::instance_needs_pointer_router(&child, visited) {
                    return true;
                }
            }
        }
        false
    }

    fn instance_needs_pointer_router(
        instance: &RuntimeArtboardInstanceHandle,
        visited: &mut Vec<(usize, usize, u64)>,
    ) -> bool {
        let key = instance.core_handle().identity_key();
        if visited.contains(&key) {
            return false;
        }
        visited.push(key);
        instance.with_artboard(|artboard| {
            artboard.own_needs_pointer_router()
                || (!artboard.nested_artboards().is_empty()
                    || !artboard.artboard_component_lists().is_empty())
                    && artboard.hosted_needs_pointer_router(visited)
        })
    }

    /// Our layer (UNIV-8121): whether any CSS-mode `DragSource` on `root` or
    /// any hosted nested artboard or live component-list row beneath it has a
    /// spring-back transition in flight. Zero allocation when no hosted
    /// artboards or component lists are present; non-CSS artboards skip the
    /// advancing-component scan.
    pub(crate) fn has_springing_drag_sources(root: &CoreHandle) -> bool {
        Self::any_advancing_artboard(root, &|artboard| {
            artboard.base.base.is_css_mode()
                && artboard.advancing_components.iter().any(|component| {
                    component
                        .owner()
                        .with_downcast::<crate::drag_source::DragSource, _>(
                            crate::drag_source::DragSource::is_springing_back,
                        )
                        .unwrap_or(false)
                })
        })
    }

    /// Our layer (UNIV-7604, UNIV-8142): whether any CSS-mode box on `root` or
    /// any advancing hosted nested artboard or live component-list row beneath
    /// it has a pressed look easing in or out. Zero allocation when no hosted
    /// artboards or component lists are present; non-CSS artboards skip the
    /// advancing-component scan.
    pub(crate) fn has_easing_pressed_looks(root: &CoreHandle) -> bool {
        Self::any_advancing_artboard(root, &|artboard| {
            artboard.base.base.is_css_mode()
                && artboard.advancing_components.iter().any(|component| {
                    component
                        .owner()
                        .with(|object| {
                            object
                                .as_layout_component()
                                .is_some_and(LayoutComponent::is_easing_pressed_look)
                        })
                        .unwrap_or(false)
                })
        })
    }

    /// Our layer (UNIV-7604): land every reducible `DragSource` spring-back on
    /// `root` or any advancing hosted nested artboard or live component-list
    /// row beneath it when Reduce Motion is active. Returns whether any landed.
    pub(crate) fn land_reducible_drag_spring_backs(root: &CoreHandle) -> bool {
        let mut to_land = Vec::new();
        let mut visited: Option<Vec<(usize, usize, u64)>> = None;
        Self::walk_advancing_artboards(root, false, &mut visited, &mut |artboard| {
            if !artboard.base.base.is_css_mode() {
                return false;
            }
            for component in artboard.advancing_components.iter() {
                let owner = component.owner();
                let reducible = owner
                    .with_downcast::<crate::drag_source::DragSource, _>(
                        crate::drag_source::DragSource::has_reducible_spring_back,
                    )
                    .unwrap_or(false);
                if reducible {
                    to_land.push(owner.clone());
                }
            }
            false
        });
        let mut landed = false;
        for owner in &to_land {
            landed |= crate::drag_source::DragSource::land_reducible_spring_back_occurrence(owner);
        }
        landed
    }

    /// Our layer (UNIV-8132, UNIV-8142): whether `predicate` holds on `root`
    /// or any hosted artboard instance that its parent host will advance
    /// (`NestedArtboard::advances_hosted_instance`,
    /// `ArtboardComponentList::advancing_row_artboards`). Zero allocation when
    /// no hosted artboards or component lists are present.
    fn any_advancing_artboard(root: &CoreHandle, predicate: &impl Fn(&Artboard) -> bool) -> bool {
        let mut visited: Option<Vec<(usize, usize, u64)>> = None;
        Self::walk_advancing_artboards(root, true, &mut visited, &mut |artboard| {
            predicate(artboard)
        })
    }

    fn walk_advancing_artboards(
        root: &CoreHandle,
        stop_on_true: bool,
        visited: &mut Option<Vec<(usize, usize, u64)>>,
        visitor: &mut impl FnMut(&Artboard) -> bool,
    ) -> bool {
        let (own, has_hosts) = root
            .with_downcast::<Artboard, _>(|artboard| {
                let own = visitor(artboard);
                let has_hosts = !artboard.nested_artboards().is_empty()
                    || !artboard.artboard_component_lists().is_empty();
                (own, has_hosts)
            })
            .unwrap_or((false, false));
        if stop_on_true && own {
            return true;
        }
        if !has_hosts {
            return own;
        }
        let seen = visited.get_or_insert_with(Vec::new);
        let key = root.identity_key();
        if seen.contains(&key) {
            return own;
        }
        seen.push(key);
        let (nested_artboards, component_lists) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.nested_artboards().to_vec(),
                    artboard.artboard_component_lists().to_vec(),
                )
            })
            .unwrap_or_default();
        let mut found = own;
        for nested in nested_artboards {
            let child = nested
                .with(|object| {
                    let nested = object.as_nested_artboard()?;
                    nested
                        .advances_hosted_instance()
                        .then(|| nested.artboard_instance_default())
                        .flatten()
                })
                .flatten();
            if let Some(child) = child {
                let hit = Self::walk_advancing_artboards(
                    &child.core_handle(),
                    stop_on_true,
                    visited,
                    visitor,
                );
                if stop_on_true && hit {
                    return true;
                }
                found |= hit;
            }
        }
        for list in component_lists {
            let children = list
                .with_downcast::<ArtboardComponentList, _>(
                    ArtboardComponentList::advancing_row_artboards,
                )
                .unwrap_or_default();
            for child in children {
                let hit = Self::walk_advancing_artboards(
                    &child.core_handle(),
                    stop_on_true,
                    visited,
                    visitor,
                );
                if stop_on_true && hit {
                    return true;
                }
                found |= hit;
            }
        }
        found
    }

    /// Whether `predicate` holds on `root` or any live (non-sleeping) hosted
    /// nested artboard or component-list row beneath it, including quiet rows
    /// that may still hold queued motion reports. Zero allocation when no
    /// hosted artboards or component lists are present.
    pub(crate) fn any_live_artboard(
        root: &CoreHandle,
        predicate: &impl Fn(&Artboard) -> bool,
    ) -> bool {
        let mut visited: Option<HashSet<(usize, usize, u64)>> = None;
        Self::walk_live_artboards(root, &mut visited, predicate)
    }

    fn walk_live_artboards(
        root: &CoreHandle,
        visited: &mut Option<HashSet<(usize, usize, u64)>>,
        predicate: &impl Fn(&Artboard) -> bool,
    ) -> bool {
        let (own, has_hosts) = root
            .with_downcast::<Artboard, _>(|artboard| {
                let own = predicate(artboard);
                let has_hosts = !artboard.nested_artboards().is_empty()
                    || !artboard.artboard_component_lists().is_empty();
                (own, has_hosts)
            })
            .unwrap_or((false, false));
        if own {
            return true;
        }
        if !has_hosts {
            return false;
        }
        let seen = visited.get_or_insert_with(HashSet::new);
        if !seen.insert(root.identity_key()) {
            return false;
        }
        let (nested_artboards, component_lists) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.nested_artboards().to_vec(),
                    artboard.artboard_component_lists().to_vec(),
                )
            })
            .unwrap_or_default();
        for nested in nested_artboards {
            let child = nested
                .with(|object| {
                    object
                        .as_nested_artboard()
                        .and_then(|nested| nested.artboard_instance_default())
                })
                .flatten();
            if let Some(child) = child
                && Self::walk_live_artboards(&child.core_handle(), visited, predicate)
            {
                return true;
            }
        }
        for list in component_lists {
            let children: Vec<RuntimeArtboardInstanceHandle> = list
                .with_downcast::<ArtboardComponentList, _>(|list| {
                    list.live_move_frame_indices()
                        .iter()
                        .filter_map(|&index| list.artboard_instance(index))
                        .collect()
                })
                .unwrap_or_default();
            for child in children {
                if Self::walk_live_artboards(&child.core_handle(), visited, predicate) {
                    return true;
                }
            }
        }
        false
    }

    /// Our layer (UNIV-7944): give every hosted nested artboard and live
    /// component-list row beneath `root` that has no state machine of its own
    /// a pointer router when its subtree needs one.
    pub(crate) fn ensure_hosted_pointer_routers(root: &RuntimeArtboardInstanceHandle) {
        let mut visited = Vec::new();
        Self::ensure_hosted_pointer_routers_walk(root, &mut visited);
    }

    fn ensure_hosted_pointer_routers_walk(
        instance: &RuntimeArtboardInstanceHandle,
        visited: &mut Vec<(usize, usize, u64)>,
    ) {
        let key = instance.core_handle().identity_key();
        if visited.contains(&key) {
            return;
        }
        visited.push(key);
        let (nested_artboards, component_lists) = instance.with_artboard(|artboard| {
            if artboard.nested_artboards().is_empty()
                && artboard.artboard_component_lists().is_empty()
            {
                (Vec::new(), Vec::new())
            } else {
                (
                    artboard.nested_artboards().to_vec(),
                    artboard.artboard_component_lists().to_vec(),
                )
            }
        });
        for nested in nested_artboards {
            NestedArtboard::ensure_pointer_router_occurrence(&nested);
            let child = nested
                .with(|object| {
                    object
                        .as_nested_artboard()
                        .and_then(|nested| nested.artboard_instance_default())
                })
                .flatten();
            if let Some(child) = child {
                Self::ensure_hosted_pointer_routers_walk(&child, visited);
            }
        }
        for list in component_lists {
            ArtboardComponentList::ensure_row_pointer_routers_occurrence(&list);
            let children = list
                .with_downcast::<ArtboardComponentList, _>(
                    ArtboardComponentList::live_row_artboards,
                )
                .unwrap_or_default();
            for child in children {
                Self::ensure_hosted_pointer_routers_walk(&child, visited);
            }
        }
    }

    /// Every drawable in the artboard, including layout proxies. This is much
    /// smaller than objects() and preserves relative Text order.
    pub fn drawables(&self) -> &[RuntimeDrawableOccurrence] {
        &self.drawables
    }

    /// Tool observation of the actual scheduled owners, including runtime helpers.
    #[cfg(feature = "tools")]
    pub fn dependency_order(
        &self,
    ) -> &[crate::mechanical_port::source::component::ComponentOccurrenceHandle] {
        &self.dependency_order
    }

    pub fn objects_typed<T: crate::mechanical_port::source::core::CoreType>(
        &self,
    ) -> crate::mechanical_port::source::typed_children::TypedChildren<'_, T> {
        crate::mechanical_port::source::typed_children::TypedChildren::new(&self.objects)
    }

    // The cluster never moves or resets while this Artboard lives. Its index
    // has separate interior mutability, so list readers can build it reentrantly.
    fn ensure_source_state(&self) -> &ArtboardSourceState {
        self.source_state
            .get_or_init(|| Box::new(ArtboardSourceState::default()))
    }

    fn ensure_source_state_mut(&mut self) -> &mut ArtboardSourceState {
        self.ensure_source_state();
        self.source_state.get_mut().unwrap()
    }

    fn own_animations(&self) -> &[CoreHandle] {
        self.source_state
            .get()
            .map_or(&[], |state| state.animations.as_slice())
    }

    fn own_state_machines(&self) -> &[CoreHandle] {
        self.source_state
            .get()
            .map_or(&[], |state| state.state_machines.as_slice())
    }

    fn own_invalid_objects(&self) -> &[Option<CoreHandle>] {
        self.source_state
            .get()
            .map_or(&[], |state| state.invalid_objects.as_slice())
    }

    pub fn with_animation_handles<R>(&self, callback: impl FnOnce(&[CoreHandle]) -> R) -> R {
        self.with_animation_source(|source| callback(source.own_animations()))
    }

    pub fn with_state_machine_handles<R>(&self, callback: impl FnOnce(&[CoreHandle]) -> R) -> R {
        self.with_animation_source(|source| callback(source.own_state_machines()))
    }

    pub fn nested_artboards(&self) -> &[CoreHandle] {
        self.nested_artboards.view()
    }

    pub fn artboard_component_lists(&self) -> &[CoreHandle] {
        self.component_lists.view()
    }

    pub fn data_context(&self) -> Option<RuntimeDataContextHandle> {
        self.data_bind_container.data_bind_context()
    }

    pub fn data_bind_handles(&self) -> Vec<CoreHandle> {
        self.data_bind_container.data_binds().to_vec()
    }

    fn build_key_frame_source_binds_index(&self) {
        let state = self.ensure_source_state();
        state.key_frame_binds_built.set(true);
        let mut index = state.key_frame_binds.borrow_mut();
        for bind in self.data_bind_container.data_binds().iter() {
            let Some(target) = bind
                .with(|bind| bind.as_data_bind().and_then(|bind| bind.target()))
                .flatten()
            else {
                continue;
            };
            if !target.is_type_of(crate::mechanical_port::source::generated::animation::keyframe_base::KeyFrameBase::TYPE_KEY) {
                continue;
            }
            index.entry(target).or_insert_with(|| bind.clone());
        }
    }

    pub fn has_key_frame_source_binds(&self) -> bool {
        if !self
            .source_state
            .get()
            .is_some_and(|state| state.key_frame_binds_built.get())
        {
            self.build_key_frame_source_binds_index();
        }
        !self
            .source_state
            .get()
            .unwrap()
            .key_frame_binds
            .borrow()
            .is_empty()
    }

    pub fn key_frame_source_bind(&self, keyframe: &CoreHandle) -> Option<CoreHandle> {
        if !self
            .source_state
            .get()
            .is_some_and(|state| state.key_frame_binds_built.get())
        {
            self.build_key_frame_source_binds_index();
        }
        self.source_state
            .get()
            .unwrap()
            .key_frame_binds
            .borrow()
            .get(keyframe)
            .cloned()
    }

    pub fn add_data_bind(&mut self, bind: CoreHandle) {
        self.data_bind_container.add_data_bind(bind);
    }

    pub fn set_scripting_vm(&mut self, value: Option<RuntimeScriptingVmHandle>) {
        self.scripting_vm = value;
    }

    pub fn set_file(&mut self, file: RuntimeFileWeakHandle) {
        self.file = file;
    }

    pub fn file(&self) -> RuntimeFileWeakHandle {
        self.file.clone()
    }

    pub fn original_width(&self) -> f32 {
        self.original_width
    }

    pub fn original_height(&self) -> f32 {
        self.original_height
    }

    pub fn reset_size(&mut self) {
        self.set_width(self.original_width);
        self.set_height(self.original_height);
    }

    pub fn animation_count(&self) -> usize {
        self.with_animation_source(|source| source.own_animations().len())
    }

    pub fn state_machine_count(&self) -> usize {
        self.with_animation_source(|source| source.own_state_machines().len())
    }

    pub fn first_animation(&self) -> Option<CoreHandle> {
        self.animation_handle_at(0)
    }

    pub fn first_state_machine(&self) -> Option<CoreHandle> {
        self.state_machine_handle_at(0)
    }

    pub fn is_instance(&self) -> bool {
        self.is_instance
    }

    pub fn frame_origin(&self) -> bool {
        self.frame_origin
    }

    pub fn host_opacity(&self) -> f32 {
        self.cells().host_opacity() * self.cells().held_opacity()
    }

    /// The part of the host's fade this artboard's draw applies itself
    /// (css_layout/group_opacity.rs). 1 for all of it reaching its children.
    pub(crate) fn held_fade(&self) -> f32 {
        self.cells().held_opacity()
    }

    pub fn child_opacity(&self) -> f32 {
        self.cells().child_opacity()
    }

    pub fn has_self_transform(&self) -> bool {
        // Nuxie: a CSS slot's frame also draws its x and y
        // (css_layout/hosted_frame.rs).
        crate::css_layout::hosted_frame::has_self_transform(
            self.css_slot_offset(),
            self.rotation(),
            Vec2D::new(self.scale_x(), self.scale_y()),
        )
    }

    pub fn self_transform(&self) -> Mat2D {
        crate::css_layout::hosted_frame::self_transform(
            self.css_slot_offset(),
            self.rotation(),
            Vec2D::new(self.scale_x(), self.scale_y()),
            self.origin_is_pivot_only().then(|| self.origin_offset()),
        )
    }

    /// The transform the draw applies before its content: the frame's origin,
    /// then its self transform.
    pub(crate) fn content_transform(&self) -> Mat2D {
        let mut transform = Mat2D::default();
        if self.frame_origin {
            transform = Mat2D::from_translation(self.content_origin());
        }
        if self.has_self_transform() && !self.skip_self_transform {
            transform = transform * self.self_transform();
        }
        transform
    }

    /// Whether draw rules can move a drawable through the draw list.
    pub(crate) fn has_draw_rules(&self) -> bool {
        !self.draw_targets.empty()
    }

    /// Nuxie: the x and y that a frame placed by a CSS slot draws.
    fn css_slot_offset(&self) -> Option<Vec2D> {
        self.base
            .base
            .is_css_slot_frame()
            .then(|| Vec2D::new(self.x(), self.y()))
    }

    /// Nuxie: whether this frame makes the CSS slot that places it a stacking
    /// context (css_layout/hosted_frame.rs).
    pub(crate) fn css_slot_frame_makes_context(&self) -> bool {
        self.base.base.is_css_slot_frame() && self.base.base.css_effect_stacking_context()
    }

    /// Nuxie: re-sorts the host Screen when this frame's effects change
    /// whether its CSS slot is a stacking context.
    fn refresh_css_slot_context(&mut self) {
        if self.base.base.refresh_css_slot_frame_context() {
            crate::css_layout::hosted_frame::mark_host_screen(&self.dirty_state);
        }
    }

    pub fn draw_order_change_counter(&self) -> u8 {
        self.dirty_state.draw_order_change_counter()
    }

    pub fn first_drawable(&self) -> Option<RuntimeDrawableOccurrence> {
        self.first_drawable.clone()
    }

    pub fn owned_inherited_interpolator(
        &mut self,
    ) -> &mut Option<
        Box<crate::mechanical_port::source::animation::keyframe_interpolator::KeyFrameInterpolator>,
    > {
        &mut self.owned_inherited_interpolator
    }

    pub fn factory(&self) -> Option<RuntimeFactoryHandle> {
        self.factory.clone()
    }

    pub fn set_factory(&mut self, factory: RuntimeFactoryHandle) {
        self.factory = Some(factory);
    }

    /// What a host's reset does to a hosted instance of an artboard (the page
    /// player's `SceneWriter::reset`). The instance is returned in place: its
    /// host, its host's machine, its layout, focus and semantic trees and its
    /// data context link to it. The reset reaches each of its objects by
    /// kind, and the artboard itself holds nothing a reset returns.
    ///
    /// Every field is named below with what the reset does to it, so a field
    /// added later fails to compile until that is decided.
    pub fn reset_in_place(&mut self) {
        let Self {
            // What the artboard is and what it is made of, made from the file when
            // the instance is made: its objects, the order they update and draw in,
            // the lists of each kind the engine walks, and its source and file.
            base: _,
            core_arena: _,
            definition_owner: _,
            objects: _,
            object_order: _,
            command_tree: _,
            source_state: _,
            dependency_order: _,
            component_graph: _,
            dependency_order_recipe: _,
            recipe_state: _,
            dispose_source_for_replacement: _,
            drawables: _,
            clipping_shapes: _,
            layer_masks: _,
            draw_targets: _,
            property_transitions: _,
            animation_follows: _,
            follow_links: _,
            nested_artboards: _,
            component_lists: _,
            artboard_hosts: _,
            drop_callbacks_prepared: _,
            host_data_context_consumers: _,
            joysticks: _,
            joysticks_apply_before_update: _,
            scripted_objects: _,
            advancing_components: _,
            // A count that only goes up; a reset keeps it.
            frames_advanced: _,
            first_drawable: _,
            draw_links: _,
            is_instance: _,
            original_width: _,
            original_height: _,
            artboard_source: _,
            runtime_self: _,
            file: _,
            factory: _,
            #[cfg(feature = "artboard-replace")]
                artboard_id: _,
            instance_count: _,
            #[cfg(any(test, feature = "testing"))]
                split_seen: _,
            // Links to its host, its player and what it shares with them: its
            // binds and data context, focus and semantic managers, script and audio
            // engines, and how its host places it and interpolates its layout.
            page_boundary: _,
            live_move_scene: _,
            data_bind_container: _,
            instance_value_binds_source: _,
            scripting_vm: _,
            audio_engine: _,
            owned_focus_manager: _,
            active_focus_manager: _,
            active_semantic_manager: _,
            semantic_boundary_node: _,
            focus_tree_parent: _,
            semantic_tree_parent: _,
            #[cfg(feature = "tools")]
                external_parent_focus_node: _,
            frame_origin: _,
            updates_own_layout: _,
            owned_inherited_interpolator: _,
            draw_visitor: _,
            draw_visitor_file: _,
            // Work pending for the next update, which does it.
            dirty_state: _,
            dirty_layout: _,
            is_cleaning_dirty_layouts: _,
            focus_tree_deferred: _,
            host_transform_marked_dirty: _,
            instance_value_binds_pending: _,
            // What the last draw made, which the next draw remakes.
            bitmap_cache: _,
            group_picture: _,
            screen_pass: _,
            lifted: _,
            lifts: _,
            flight_escapes: _,
            drawing_lift: _,
            drawing_raster: _,
            drawing_screen_pass: _,
            #[cfg(feature = "tools")]
                seen_image_reveal_generation: _,
            #[cfg(feature = "tools")]
                has_updated: _,
            // Left as they are: the state of its scripted interpolators, which
            // their scripts hold.
            scripted_interpolators: _,
            // Set by the host: its volume, and the tools' callbacks.
            volume: _,
            #[cfg(feature = "tools")]
                layout_changed_callback: _,
            #[cfg(feature = "tools")]
                layout_dirty_callback: _,
            #[cfg(feature = "tools")]
                transform_dirty_callback: _,
            #[cfg(feature = "tools")]
                test_bounds_callback: _,
            #[cfg(feature = "tools")]
                is_ancestor_callback: _,
            #[cfg(feature = "tools")]
                root_transform_callback: _,
            #[cfg(feature = "tools")]
                callback_user_data: _,
            // One draw's, which that draw restores, and a live move's stand-in,
            // which the live move that made it ends.
            skip_self_transform: _,
            pivot_only_origin: _,
        } = self;
    }

    pub fn artboard_source_handle(&self) -> Option<CoreHandle> {
        if self.is_instance {
            self.artboard_source.clone()
        } else {
            crate::mechanical_port::source::core::CoreObject::core(self).handle()
        }
    }

    // Instances borrow the original owner's lists. A source-less editor
    // instance deliberately owns empty lists and uses itself, as upstream does.
    fn with_animation_source<R>(&self, callback: impl FnOnce(&Artboard) -> R) -> R {
        if self.is_instance {
            if let Some(source) = self.artboard_source.as_ref() {
                return source
                    .with_downcast::<Artboard, _>(callback)
                    .expect("live animation source Artboard");
            }
        }
        callback(self)
    }

    pub fn stateful_interpolator_handle(
        root: &CoreHandle,
        source: &CoreHandle,
    ) -> Option<CoreHandle> {
        let (existing, container, context) = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.is_instance.then(|| {
                    (
                        artboard
                            .scripted_interpolators
                            .borrow()
                            .get(source)
                            .cloned(),
                        artboard.data_bind_container.clone(),
                        artboard.data_context(),
                    )
                })
            })
            .flatten()?;
        if let Some(existing) = existing {
            return existing.get();
        }
        // Retain failed clones too, exactly as upstream, to avoid retrying
        // every frame in runtimes without scripting.
        let stateful = Rc::new(
            crate::source::scripted::scripted_interpolator::StatefulScriptedInterpolator::new(
                Some(source),
                Some(&container),
                context,
            ),
        );
        let clone = stateful.get();
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .scripted_interpolators
                .borrow_mut()
                .insert(source.clone(), stateful);
        });
        clone
    }

    pub fn runtime_weak_handle(&self) -> RuntimeArtboardInstanceWeakHandle {
        self.runtime_self.clone()
    }

    pub fn set_artboard_source(&mut self, artboard: Option<CoreHandle>) {
        self.artboard_source = artboard;
    }

    pub fn artboard_hosts(&self) -> &[CoreHandle] {
        &self.artboard_hosts
    }

    pub fn hosts_artboards(&self) -> bool {
        !self.artboard_hosts.is_empty()
    }

    pub fn has_dirty_layout(&self) -> bool {
        !self.dirty_layout.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn layout_is_dirty(&self, layout_component: &CoreHandle) -> bool {
        self.dirty_layout.contains(layout_component)
    }

    /// Each instance retains script state, so rows running scripts cannot be reused.
    pub fn uses_scripts(&self) -> bool {
        use crate::source::{
            animation::state_machine::StateMachine,
            data_bind::{
                converters::{
                    data_converter_group::DataConverterGroup,
                    data_converter_group_item::DataConverterGroupItem,
                },
                data_bind::DataBind,
            },
            scripted::scripted_data_converter::ScriptedDataConverter,
        };
        fn converter_runs_script(converter: Option<CoreHandle>) -> bool {
            let Some(converter) = converter else {
                return false;
            };
            if converter
                .with_downcast::<ScriptedDataConverter, _>(|_| ())
                .is_some()
            {
                return true;
            }
            let items =
                converter.with_downcast::<DataConverterGroup, _>(|group| group.items().to_vec());
            if items.is_some_and(|items| {
                items.into_iter().any(|item| {
                    converter_runs_script(
                        item.with_downcast::<DataConverterGroupItem, _>(|item| item.converter())
                            .flatten(),
                    )
                })
            }) {
                return true;
            }
            converter
                .data_bind_container()
                .is_some_and(|container| container.data_binds().iter().any(bind_runs_script))
        }
        fn bind_runs_script(bind: &CoreHandle) -> bool {
            converter_runs_script(
                bind.with(|owner| owner.as_data_bind().and_then(|bind| bind.converter()))
                    .flatten(),
            )
        }
        for object in self.objects.iter().flatten() {
            if object
                .with(|object| object.as_scripted_object().is_some())
                .unwrap_or(false)
            {
                return true;
            }
        }
        if self.with_state_machine_handles(|machines| {
            machines.iter().any(|machine| {
                machine
                    .with_downcast::<StateMachine, _>(|machine| {
                        machine.has_scripted_objects()
                            || (0..machine.data_bind_count()).any(|i| {
                                machine
                                    .data_bind(i)
                                    .is_some_and(|bind| bind_runs_script(&bind))
                            })
                    })
                    .unwrap_or(false)
            })
        }) {
            return true;
        }
        self.data_bind_container
            .data_binds()
            .iter()
            .any(bind_runs_script)
    }

    pub(crate) fn initialize_instance_count(&mut self) {
        self.instance_count = Some(Rc::new(()));
    }

    pub fn has_live_instances(&self) -> bool {
        self.instance_count
            .as_ref()
            .is_some_and(|count| Rc::strong_count(count) > 1)
    }

    /// Whether this artboard's authored animation or state-machine definitions
    /// contain any linear animations or non-empty state machines whose
    /// `KeyedObject.objectId` or target slot indices would be invalidated by
    /// canonical tree-order slot compaction.
    pub(super) fn has_authored_slot_targets(&self) -> bool {
        use crate::mechanical_port::source::animation::state_machine::StateMachine;
        self.with_animation_source(|source| {
            if !source.own_animations().is_empty() {
                return true;
            }
            source.own_state_machines().iter().any(|sm| {
                !sm.with_downcast::<StateMachine, _>(|sm| {
                    sm.layer_count() == 0
                        && sm.input_count() == 0
                        && sm.listener_count() == 0
                        && sm.data_bind_count() == 0
                        && sm.scripted_objects().is_empty()
                })
                .unwrap_or(false)
            })
        })
    }

    #[cfg(feature = "artboard-replace")]
    pub fn set_artboard_id(&mut self, id: u16) {
        self.artboard_id = id;
    }

    #[cfg(feature = "artboard-replace")]
    pub fn artboard_id(&self) -> u16 {
        self.artboard_id
    }

    pub fn added_to_host(&mut self) {
        self.base.base.set_layout_flag(
            crate::mechanical_port::source::layout_component::LayoutComponentFlags::JustAddedToHost,
            true,
        );
    }

    // TESTING exposes addObject in the pinned header. This is only the live
    // object-list append: callers still perform the explicit source lifecycle.
    #[cfg(any(feature = "tools", feature = "testing"))]
    pub fn add_object(&mut self, object: Option<CoreHandle>) {
        self.objects.push(object);
    }

    #[cfg(not(any(feature = "tools", feature = "testing")))]
    pub(crate) fn add_object(&mut self, object: Option<CoreHandle>) {
        self.objects.push(object);
    }

    pub(crate) fn release_import_slot(&mut self, index: usize) {
        self.objects[index] = None;
    }

    pub(crate) fn add_animation(&mut self, object: CoreHandle) {
        self.ensure_source_state_mut().animations.push(object);
    }

    pub(crate) fn add_state_machine(&mut self, object: CoreHandle) {
        self.ensure_source_state_mut().state_machines.push(object);
    }

    pub fn add_scripted_object(&mut self, object: CoreHandle) {
        self.scripted_objects.push_back(object);
    }

    pub fn validate_objects(&mut self) -> bool {
        let size = self.objects.len();
        // Register first-cycle failures as changes even when every object fails.
        let mut valid = vec![true; size];
        for _cycle in 0..100 {
            let mut changed = false;
            for (i, validity) in valid.iter_mut().enumerate().take(size).skip(1) {
                let Some(object) = self.objects[i].clone() else {
                    continue;
                };
                let was_valid = *validity;
                let is_valid = object
                    .with_mut(|object| object.validate(self))
                    .unwrap_or(false);
                if was_valid != is_valid {
                    changed = true;
                    *validity = is_valid;
                }
            }
            if changed {
                for (i, is_valid) in valid.iter().copied().enumerate().take(size).skip(1) {
                    if is_valid {
                        continue;
                    }
                    let rejected = self.objects[i].clone();
                    self.ensure_source_state_mut()
                        .invalid_objects
                        .push(rejected);
                    self.objects[i] = None;
                }
            } else {
                break;
            }
        }
        true
    }

    pub fn initialize_handle(root: &CoreHandle) -> StatusCode {
        Self::initialize_handle_with_sort(root, DependencySort::MayReplaySource)
    }

    pub(crate) fn initialize_handle_with_sort(
        root: &CoreHandle,
        sort: DependencySort,
    ) -> StatusCode {
        let Some(arena) = root.with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
        else {
            return StatusCode::MissingObject;
        };
        let mut context = RuntimeArtboardObjectContext {
            arena,
            root: root.clone(),
            instance: None,
        };
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard
                .base
                .base
                .set_layout(0.0, 0.0, artboard.width(), artboard.height());
            artboard.mark_layout_dirty(root.clone());
        });

        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .unwrap();
        for object in objects.into_iter().flatten() {
            // The root's borrowed lifecycle needs its already-resolved object
            // table. Other callbacks resolve the current Artboard table.
            let code = if &object == root {
                let mut root_context = ArtboardObjectContext {
                    arena: context.arena.clone(),
                    objects: root
                        .with_downcast::<Artboard, _>(|a| a.objects.clone())
                        .unwrap(),
                };
                object.with_mut(|object| object.on_added_dirty(&mut root_context))
            } else {
                object.with_mut(|object| object.on_added_dirty(&mut context))
            }
            .unwrap_or(StatusCode::MissingObject);
            if !can_continue(code) {
                return code;
            }
        }

        // Every parent link and CSS record is now attached. Cache each picture's
        // mode before clean callbacks can measure it, independently of record
        // registration order. Instances receive fresh caches in their own arena.
        for object in root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .unwrap()
            .into_iter()
            .flatten()
        {
            crate::source::layout::picture_layout_mode::attached(object);
        }

        let is_instance = root
            .with_downcast::<Artboard, _>(|a| a.is_instance)
            .unwrap();
        if !is_instance {
            let animations = root
                .with_downcast::<Artboard, _>(|a| a.own_animations().to_vec())
                .unwrap();
            for animation in animations {
                let code = animation
                    .with_downcast_mut::<LinearAnimation, _>(|animation| {
                        animation.on_added_dirty(&mut context)
                    })
                    .unwrap_or(StatusCode::MissingObject);
                if !can_continue(code) {
                    return code;
                }
            }
            let state_machines = root
                .with_downcast::<Artboard, _>(|a| a.own_state_machines().to_vec())
                .unwrap();
            for state_machine in state_machines {
                let code = state_machine
                    .with_mut(|state_machine| state_machine.on_added_dirty(&mut context))
                    .unwrap_or(StatusCode::MissingObject);
                if !can_continue(code) {
                    return code;
                }
            }
            if root
                .with_downcast::<Artboard, _>(|a| {
                    a.own_animations().is_empty() && a.own_state_machines().is_empty()
                })
                .unwrap()
            {
                let owner = root;
                let mut state_machine = StateMachine::default();
                state_machine.set_name("Auto Generated State Machine".into());
                let Some(state_machine) = owner.insert_sibling(state_machine) else {
                    return StatusCode::MissingObject;
                };
                root.with_downcast_mut::<Artboard, _>(|artboard| {
                    artboard
                        .ensure_source_state_mut()
                        .state_machines
                        .push(state_machine)
                });
            }
        }

        let mut component_draw_rules = HashMap::<CoreHandle, CoreHandle>::new();
        let objects = root
            .with_downcast::<Artboard, _>(|a| a.objects.clone())
            .unwrap();
        for object in objects.into_iter().flatten() {
            let code = if &object == root {
                let code = LayoutComponent::on_added_clean_occurrence(root, &mut context);
                if code == StatusCode::Ok {
                    root.with_downcast_mut::<Artboard, _>(|artboard| {
                        artboard.base.base.set_x(0.0);
                        artboard.base.base.set_y(0.0);
                    });
                }
                code
            } else if object.is_type_of(NestedArtboard::TYPE_KEY) {
                NestedArtboard::on_added_clean_occurrence(&object, &mut context)
            } else if object.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY) {
                crate::source::shapes::paint::paint_image::PaintImage::on_added_clean_occurrence(&object, &mut context)
            } else if object.is_type_of(crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::TYPE_KEY) {
                crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::on_added_clean_occurrence(&object, &mut context)
            } else {
                object
                    .with_mut(|object| object.on_added_clean(&mut context))
                    .unwrap_or(StatusCode::MissingObject)
            };
            if !can_continue(code) {
                return code;
            }
            if code == StatusCode::Ok && object.is_type_of(crate::mechanical_port::source::generated::scripted::scripted_transition_base::ScriptedTransitionBase::TYPE_KEY) {
                crate::mechanical_port::source::scripted::scripted_transition::ScriptedTransition::on_added_clean_occurrence(&object);
            }
            Self::collect_special_object(root, &object, &context, &mut component_draw_rules);
        }

        if !root
            .with_downcast::<Artboard, _>(|a| a.is_instance)
            .unwrap()
        {
            let animations = root
                .with_downcast::<Artboard, _>(|a| a.own_animations().to_vec())
                .unwrap();
            for animation in animations {
                let code = animation
                    .with_downcast_mut::<LinearAnimation, _>(|animation| {
                        animation.on_added_clean(&mut context)
                    })
                    .unwrap_or(StatusCode::MissingObject);
                if !can_continue(code) {
                    return code;
                }
            }
            // The generated state machine was appended after the dirty phase.
            // Like the source, clean the current list, including that machine.
            let clean_state_machines = root
                .with_downcast::<Artboard, _>(|artboard| artboard.own_state_machines().to_vec())
                .unwrap_or_default();
            for state_machine in clean_state_machines {
                let code = state_machine
                    .with_mut(|state_machine| state_machine.on_added_clean(&mut context))
                    .unwrap_or(StatusCode::MissingObject);
                if !can_continue(code) {
                    return code;
                }
            }
        }

        let objects = root
            .with_downcast::<Artboard, _>(|a| a.objects.clone())
            .unwrap();
        for object in objects.into_iter().flatten() {
            object.with_mut(|object| {
                object.component_build_dependencies();
            });
        }
        let no_sleeping = HashSet::new();
        Self::derive_draw_and_dependency_lists(root, &component_draw_rules, &no_sleeping, sort);
        Self::init_follow_links_handle(root);
        Self::init_scripted_objects_handle(root);
        StatusCode::Ok
    }

    /// Our layer (UNIV-7604): derive this live instance's lists and its
    /// dependency graph again, the half of `initialize_handle` that reads the
    /// whole tree, as upstream's editor build does after each batch of edits
    /// (`finalizeBatch`, `include/rive/artboard.hpp:567-600`).
    ///
    /// It never runs an object's `on_added_dirty` or `on_added_clean` again:
    /// those attach an object once. It does wire the graph again: every
    /// component's dependents (and those of the helpers shapes and text
    /// styles own) are cleared, then the edges load adds are added again in
    /// load's order, in the order list: an IK constraint's chain edges (from
    /// its `on_added_clean`), then every `build_dependencies`, then the draw
    /// rules' edges. Each `build_dependencies` wires edges that can be wired
    /// again and keeps any one-time work from a second run (skins, scroll and
    /// list constraints).
    ///
    /// Everything else it owns it first clears: the lists by kind, joystick
    /// dependents, clipping shape and layer mask registrations, interaction
    /// marks, the draw list, the draw targets, the dependency order (always
    /// sorted in full, never replayed from the source) and the component
    /// graph. A box that is collapsed passes it to its children, by load's
    /// own propagation. It ends by marking what the next advance redoes:
    /// every clip's path and its source shapes' composed paths, component
    /// updates, and the draw order with its CSS
    /// paint order.
    ///
    /// Only an initialized instance can be rebuilt; anything else answers
    /// `InvalidObject` and is left as it was.
    pub fn rebuild_derived_lists(root: &CoreHandle) -> StatusCode {
        let Some((arena, rebuildable)) = root.with_downcast::<Artboard, _>(|artboard| {
            (
                artboard.core_arena.clone(),
                artboard.is_instance && artboard.component_graph.is_some(),
            )
        }) else {
            return StatusCode::MissingObject;
        };
        if !rebuildable {
            return StatusCode::InvalidObject;
        }
        #[cfg(any(test, feature = "testing"))]
        Self::count_rebuild();
        let context = RuntimeArtboardObjectContext {
            arena,
            root: root.clone(),
            instance: None,
        };
        #[cfg(test)]
        let mut phase_timings = RebuildPhaseTimings::default();
        #[cfg(test)]
        let t_forget = rebuild_timing_now();
        let objects: Vec<CoreHandle> = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.objects.iter().flatten().cloned().collect()
            })
            .unwrap_or_default();
        let sleeping = Self::collect_sleeping_objects(root, &objects);
        Self::forget_derived_lists(root, &objects);
        #[cfg(test)]
        if let Some(t) = t_forget {
            phase_timings.forget = t.elapsed();
        }

        #[cfg(test)]
        let t_special = rebuild_timing_now();
        let mut component_draw_rules = HashMap::<CoreHandle, CoreHandle>::new();
        for object in &objects {
            if sleeping.contains(object) {
                continue;
            }
            Self::collect_special_object(root, object, &context, &mut component_draw_rules);
        }
        #[cfg(test)]
        if let Some(t) = t_special {
            phase_timings.collect_special = t.elapsed();
        }
        // Clipping shapes and layer masks register as their on_added_clean
        // does. Each kind writes its own lists, so clips then masks, each in
        // table order, leaves every list in the order the first build left it.
        #[cfg(test)]
        let t_clips = rebuild_timing_now();
        for object in &objects {
            if sleeping.contains(object) {
                continue;
            }
            object.with_mut(|object| {
                if let Some(clip) = object.as_clipping_shape_mut() {
                    let _ = clip.register();
                }
            });
        }
        for object in &objects {
            if sleeping.contains(object) {
                continue;
            }
            object.with_downcast_mut::<crate::mechanical_port::source::layer_mask::LayerMask, _>(
                |mask| {
                    let _ = mask.register();
                },
            );
        }
        #[cfg(test)]
        if let Some(t) = t_clips {
            phase_timings.clips_and_masks = t.elapsed();
        }
        #[cfg(test)]
        let t_cascades = rebuild_timing_now();
        let ordered = root
            .with_downcast::<Artboard, _>(Artboard::ordered_objects)
            .unwrap_or_default();
        Self::collapse_from_tree(root);
        // Our layer: `visibility: hidden` inherits through the tree as the
        // batch left it (css_layout/visibility.rs).
        crate::css_layout::visibility::resolve_tree(root);
        // Our layer (UNIV-8206): layout animation and direction inherit
        // through the tree as the batch left it, before the next layout solve
        // commits bounds (`update_pass_handle` lays out before `Artboard::update`
        // runs `LAYOUT_STYLE`).
        Self::cascade_layout_style_for(root);
        #[cfg(test)]
        if let Some(t) = t_cascades {
            phase_timings.tree_cascades = t.elapsed();
        }
        #[cfg(test)]
        let t_wire = rebuild_timing_now();
        Self::wire_dependencies_again(&ordered, &sleeping);
        #[cfg(test)]
        if let Some(t) = t_wire {
            phase_timings.wire_dependencies = t.elapsed();
        }
        Self::derive_draw_and_dependency_lists(
            root,
            &component_draw_rules,
            &sleeping,
            DependencySort::InFull,
        );
        #[cfg(test)]
        if RECORD_REBUILD_TIMINGS.with(Cell::get) {
            let derived = LAST_REBUILD_TIMINGS.with(Cell::get);
            phase_timings.derive_drawables = derived.derive_drawables;
            phase_timings.sort_dependencies = derived.sort_dependencies;
            phase_timings.draw_targets = derived.draw_targets;
            phase_timings.component_graph = derived.component_graph;
        }
        // A path, a path composer or a paint's effects may have put off
        // their build in an earlier update, while their shape was
        // transparent. What the batch attached (a clip source's flag, a
        // follow path's, a paint's color) may forbid putting it off; a file
        // that had it at load never did. Each that owes its build takes
        // path dirt and builds now.
        #[cfg(test)]
        let t_owes = rebuild_timing_now();
        for object in &objects {
            if sleeping.contains(object) {
                continue;
            }
            if crate::mechanical_port::source::shapes::path::Path::owes_build_occurrence(object) {
                crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(
                    object.clone(),
                )
                .add_dirt(ComponentDirt::PATH, false);
            }
            if let Some(composer) =
                crate::mechanical_port::source::shapes::shape::Shape::composer_owing_build_occurrence(
                    object,
                )
            {
                composer.add_dirt(ComponentDirt::PATH, false);
            }
            let owes_effects = object
                .with(|object| {
                    object
                        .as_shape_paint()
                        .is_some_and(|paint| paint.owes_effects())
                })
                .unwrap_or(false);
            if owes_effects {
                crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(
                    object.clone(),
                )
                .add_dirt(ComponentDirt::PATH, false);
            }
        }
        // A clip builds its path from its source's shapes only when it has
        // path dirt, which a file's clip has at load. A clip with no shape
        // depends on nothing, so the sort leaves it out and it never updates:
        // its update, with no shape, clears any path it had. Each source
        // shape's composer takes path dirt too: a clip created on a shape
        // that existed flags it for a world path, which its composer builds
        // only on path dirt, as a file's composer does at load.
        for object in &objects {
            if sleeping.contains(object) {
                continue;
            }
            let shapes = object.with_downcast::<ClippingShape, _>(|clip| clip.shapes().to_vec());
            match shapes {
                Some(shapes) if shapes.is_empty() => {
                    object.with_downcast_mut::<ClippingShape, _>(|clip| {
                        clip.update(ComponentDirt::PATH);
                    });
                }
                Some(shapes) => {
                    for shape in &shapes {
                        crate::mechanical_port::source::shapes::shape::Shape::compose_paths_again_occurrence(shape);
                    }
                    crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(
                        object.clone(),
                    )
                    .add_dirt(ComponentDirt::PATH, false);
                }
                None => {}
            }
        }
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard.dirty_state.mark_components_dirty();
            artboard.dirty_state.mark_css_draw_order_dirty();
        });
        #[cfg(test)]
        if let Some(t) = t_owes {
            phase_timings.owes_build_and_clips = t.elapsed();
            LAST_REBUILD_TIMINGS.with(|slot| slot.set(phase_timings));
        }
        StatusCode::Ok
    }

    /// Our layer (UNIV-7604): set every component's collapse from the tree
    /// as it stands. Walking parents first, each container passes its
    /// children what its own collapse passes them, by that collapse's own
    /// code (`ComponentOccurrenceHandle::pass_collapse_down`): a child
    /// already at that value is left as it is, and one that changes passes
    /// the change on down. So a box under a parent that is no longer
    /// collapsed shows again, and one under a collapsed parent hides, while
    /// a tree whose collapse already follows from it is left as it is.
    ///
    /// Two sources of collapse beside the parent are read where load's code
    /// applies them: the root of a row whose list puts rows to sleep passes
    /// its children whether the row sleeps (`apply_row_collapse`), and a
    /// layout participant asks its host's collapse after the host's parent
    /// has passed it one (its display, a solo member that is not active, or
    /// for a host directly under a row's root, the row's sleep, read by the
    /// same `sleeping_row_of`).
    fn collapse_from_tree(root: &CoreHandle) {
        let children = |node: &CoreHandle| {
            node.with(|object| {
                object
                    .as_container_component()
                    .map(|container| container.children().to_vec())
            })
            .flatten()
            .unwrap_or_default()
        };
        let sleeping = root
            .with_downcast::<Artboard, _>(crate::live_move::sleeping_row_of)
            .flatten();
        match sleeping {
            Some((row, hidden)) => crate::live_move::apply_row_collapse(&row, hidden),
            None => crate::mechanical_port::source::component::ComponentOccurrenceHandle::pass_collapse_down(root),
        }
        let mut seen = HashSet::from([root.clone()]);
        let mut stack: Vec<CoreHandle> = children(root).into_iter().rev().collect();
        while let Some(node) = stack.pop() {
            if !seen.insert(node.clone()) {
                continue;
            }
            let below = children(&node);
            for child in &below {
                if child.is_type_of(
                    crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::TYPE_KEY,
                ) && let Some((host, collapsed)) =
                    crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::host_collapse_occurrence(child)
                {
                    crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(host).collapse(collapsed);
                }
            }
            crate::mechanical_port::source::component::ComponentOccurrenceHandle::pass_collapse_down(&node);
            stack.extend(below.into_iter().rev());
        }
    }

    /// Our layer (UNIV-7604): clear the dependency graph and wire it again
    /// as load does, in `ordered`: every component's dependents and those of
    /// the helpers it owns go, the interaction marks scroll constraints and
    /// bars set go, each scroll constraint takes its registration off the
    /// content children it registered on, then each IK constraint adds its
    /// chain edges (load adds them in `on_added_clean`, before any
    /// `build_dependencies`), then every object runs `build_dependencies`,
    /// where each scroll constraint registers on its content children as
    /// they are now. The draw rules' edges follow in the derive.
    /// Our layer (UNIV-7604, stage 8): collect every object in `objects` whose
    /// ancestry in `root` passes through any box in `roots`, in a single O(N)
    /// memoized pass (visiting each object's parent link at most once).
    pub(crate) fn collect_objects_under_roots(
        root: &CoreHandle,
        objects: &[CoreHandle],
        roots: &HashSet<CoreHandle>,
    ) -> HashSet<CoreHandle> {
        if roots.is_empty() {
            return HashSet::new();
        }
        let mut memo: HashMap<CoreHandle, bool> = HashMap::with_capacity(objects.len() + 1);
        memo.insert(root.clone(), false);
        for target in roots {
            memo.insert(target.clone(), true);
        }
        let mut chain: Vec<CoreHandle> = Vec::new();
        for object in objects {
            if memo.contains_key(object) {
                continue;
            }
            chain.clear();
            let mut current = Some(object.clone());
            let under = loop {
                let Some(node) = current else {
                    break false;
                };
                if let Some(&known) = memo.get(&node) {
                    break known;
                }
                let parent = node.with(|entry| entry.component_parent_handle()).flatten();
                chain.push(node);
                current = parent;
            };
            for node in chain.drain(..) {
                memo.insert(node, under);
            }
        }
        objects
            .iter()
            .filter(|object| *object != root && memo.get(*object).copied().unwrap_or(false))
            .cloned()
            .collect()
    }

    /// Our layer (UNIV-7604, stage 8): every live object under a sleeping row
    /// root, left out of every derived list during `rebuild_derived_lists`.
    /// O(1) when the artboard has no sleeping roots; O(N) memoized otherwise.
    pub(crate) fn collect_sleeping_objects(
        root: &CoreHandle,
        objects: &[CoreHandle],
    ) -> HashSet<CoreHandle> {
        let sleeping_roots = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .command_tree
                    .as_ref()
                    .filter(|tree| tree.has_sleeping())
                    .map(|tree| tree.sleeping_roots_cloned())
            })
            .flatten();
        let Some(sleeping_roots) = sleeping_roots else {
            return HashSet::new();
        };
        Self::collect_objects_under_roots(root, objects, &sleeping_roots)
    }

    fn wire_dependencies_again(ordered: &[CoreHandle], sleeping: &HashSet<CoreHandle>) {
        for object in ordered {
            let is_sleeping = sleeping.contains(object);
            object.with_mut(|object| {
                if let Some(component) = object.as_component_mut() {
                    component.clear_dependents();
                    if is_sleeping {
                        component.unbind_graph_dirt();
                    }
                }
                if let Some(shape) = object.as_shape_mut() {
                    shape
                        .path_composer_mut()
                        .occurrence()
                        .with_component_mut(|component| {
                            component.clear_dependents();
                            if is_sleeping {
                                component.unbind_graph_dirt();
                            }
                        });
                }
                if let Some(layout) = object.as_layout_component_mut() {
                    layout.clear_interaction_target();
                }
            });
            if is_sleeping {
                object.unbind_component_graph();
            }
            object.with_downcast::<TextStyle, _>(|style| {
                if let Some(helper) = style.variation_helper() {
                    helper.with_mut(|helper| {
                        helper.component.clear_dependents();
                        if is_sleeping {
                            helper.component.unbind_graph_dirt();
                        }
                    });
                }
            });
            object.with_downcast_mut::<crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint, _>(
                |constraint| constraint.forget_layout_children(),
            );
        }
        for object in ordered {
            if sleeping.contains(object) {
                continue;
            }
            object.with_downcast::<crate::mechanical_port::source::constraints::ik_constraint::IKConstraint, _>(
                |constraint| constraint.wire_chain_dependents(),
            );
        }
        for object in ordered {
            if sleeping.contains(object) {
                continue;
            }
            object.with_mut(|object| {
                object.component_build_dependencies();
            });
        }
    }

    /// Clear every list `rebuild_derived_lists` derives again, so none keeps
    /// an entry from before the rebuild.
    fn forget_derived_lists(root: &CoreHandle, objects: &[CoreHandle]) {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.nested_artboards.clear();
            artboard.component_lists.clear();
            artboard.artboard_hosts = Rc::new(Vec::new());
            artboard.joysticks.clear();
            artboard.joysticks_apply_before_update = true;
            artboard.bitmap_cache = None;
            artboard.advancing_components = Rc::new(Vec::new());
            artboard.host_data_context_consumers = Rc::new(Vec::new());
            artboard.draw_targets.clear();
            artboard.property_transitions.clear();
            artboard.animation_follows.clear();
        });
        for object in objects {
            object.with_mut(|object| {
                if let Some(drawable) = object.as_drawable_mut() {
                    drawable.forget_clips_and_masks();
                }
                if let Some(clip) = object.as_clipping_shape_mut() {
                    clip.forget_registration();
                }
            });
            object.with_downcast_mut::<crate::mechanical_port::source::layer_mask::LayerMask, _>(
                |mask| mask.forget_registration(),
            );
            object.with_downcast_mut::<Joystick, _>(Joystick::forget_dependents);
        }
    }

    /// Our layer (UNIV-7604): give this instance an order list, its table's
    /// live objects in table order, so a rebuild reads the list where it read
    /// table position. Seating an edited subtree in it is not built yet.
    // Only tests call it until edits by command land.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn seed_object_order(&mut self) {
        self.object_order = Some(self.objects.iter().flatten().cloned().collect());
    }

    /// The objects in the order the draw list and draw rules walk them: the
    /// order list when this instance has one, else the table's live objects.
    pub(crate) fn ordered_objects(&self) -> Vec<CoreHandle> {
        match &self.object_order {
            Some(order) => order.clone(),
            None => self.objects.iter().flatten().cloned().collect(),
        }
    }

    /// The part of setup's clean loop that lists objects by kind: draw rules
    /// by the component they govern, nested artboards, component lists and
    /// the hosts among them, joysticks with their dependents, the bitmap
    /// cache, advancing components and data context consumers. The first
    /// build runs it on each object right after that object's
    /// `on_added_clean`; a rebuild runs it on every object in table order
    /// after clearing the lists.
    fn collect_special_object(
        root: &CoreHandle,
        object: &CoreHandle,
        context: &dyn CoreContext,
        component_draw_rules: &mut HashMap<CoreHandle, CoreHandle>,
    ) {
        if object.is_type_of(crate::mechanical_port::source::generated::draw_rules_base::DrawRulesBase::TYPE_KEY) {
            let parent_id = object
                .with_downcast::<DrawRules, _>(|rules| rules.base.parent_id())
                .unwrap_or(u32::MAX);
            if let Some(component) = context.resolve_handle(parent_id) {
                component_draw_rules.insert(component, object.clone());
            } else {
                eprintln!(
                    "Artboard::initialize - Draw rule targets missing component width id {}",
                    parent_id
                );
            }
        } else if object.is_type_of(crate::mechanical_port::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY) {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.nested_artboards.push_back(object.clone());
                Rc::make_mut(&mut artboard.artboard_hosts).push(object.clone());
            });
        } else if object.is_type_of(crate::mechanical_port::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY) {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.component_lists.push_back(object.clone());
                Rc::make_mut(&mut artboard.artboard_hosts).push(object.clone());
            });
        } else if object.is_type_of(crate::source::generated::shapes::paint::paint_image_base::PaintImageBase::TYPE_KEY) {
            if object.with_downcast::<crate::source::shapes::paint::paint_image::PaintImage, _>(|paint| paint.source_artboard().is_some()).unwrap_or(false) {
                root.with_downcast_mut::<Artboard, _>(|artboard| {
                    Rc::make_mut(&mut artboard.artboard_hosts).push(object.clone());
                });
            }
        } else if object.is_type_of(crate::mechanical_port::source::generated::joystick_base::JoystickBase::TYPE_KEY) {
            let can_apply_before = object
                .with_downcast_mut::<Joystick, _>(|joystick| {
                    let can_apply = joystick.can_apply_before_update();
                    joystick.add_dependents(context);
                    can_apply
                })
                .unwrap_or(true);
            if !can_apply_before {
                root.with_downcast_mut::<Artboard, _>(|artboard| artboard.joysticks_apply_before_update = false);
            }
            root.with_downcast_mut::<Artboard, _>(|artboard| artboard.joysticks.push_back(object.clone()));
        } else if object.is_type_of(crate::mechanical_port::source::generated::bitmap_cache_base::BitmapCacheBase::TYPE_KEY) {
            root.with_downcast_mut::<Artboard, _>(|artboard| artboard.bitmap_cache = Some(object.clone()));
        } else if object.is_type_of(crate::property_transition::PropertyTransition::TYPE_KEY) {
            root.with_downcast_mut::<Artboard, _>(|artboard| artboard.property_transitions.push(object.clone()));
        } else if object.is_type_of(crate::animation_follow::AnimationFollow::TYPE_KEY) {
            root.with_downcast_mut::<Artboard, _>(|artboard| artboard.animation_follows.push(object.clone()));
        }
        if object
            .with(|object| object.is_advancing_component())
            .unwrap_or(false)
        {
            let advancing_component = AdvancingComponentHandle::classified(object);
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                Rc::make_mut(&mut artboard.advancing_components).push(advancing_component);
            });
        }
        if let Some(consumer) =
            crate::source::data_bind::host_data_context_consumer::HostDataContextConsumer::from(
                object,
            )
        {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                Rc::make_mut(&mut artboard.host_data_context_consumers).push(consumer);
            });
        }
    }

    /// The lists setup derives once every object is attached and its edges
    /// are built: the draw list (with foreground swaps, flattened draw rules
    /// and layout proxies), the clipping shape and layer mask lists, the
    /// dependency order, the draw targets and the component graph. Objects
    /// are walked in table order, or in the order list when there is one.
    fn derive_draw_and_dependency_lists(
        root: &CoreHandle,
        component_draw_rules: &HashMap<CoreHandle, CoreHandle>,
        sleeping: &HashSet<CoreHandle>,
        sort: DependencySort,
    ) {
        #[cfg(test)]
        let t_drawables = rebuild_timing_now();
        let mut drawables = Vec::new();
        let mut clipping_shapes = Vec::new();
        let mut layer_masks = Vec::new();
        // Table order, or the order list when this instance has one, leaving
        // out sleeping row subtrees (UNIV-7604, stage 8).
        let objects: Vec<CoreHandle> = root
            .with_downcast::<Artboard, _>(Artboard::ordered_objects)
            .unwrap()
            .into_iter()
            .filter(|object| !sleeping.contains(object))
            .collect();
        for object in objects.iter().cloned() {
            let is_drawable = object
                .with(|object| object.as_drawable().is_some())
                .unwrap_or(false);
            if is_drawable && root != &object {
                drawables.push(RuntimeDrawableOccurrence::authored(object.clone()));
                if object.is_type_of(
                    crate::mechanical_port::source::generated::foreground_layout_drawable_base::ForegroundLayoutDrawableBase::TYPE_KEY,
                ) {
                    let parent = object
                        .with(|object| object.component_parent_handle())
                        .flatten();
                    let mut index = drawables.len() - 1;
                    while index >= 1 {
                        let swapping = drawables[index - 1].authored_handle();
                        drawables.swap(index - 1, index);
                        if parent == swapping {
                            break;
                        }
                        index -= 1;
                    }
                }
                let mut current = Some(object.clone());
                let mut flattened = None;
                while let Some(component) = current {
                    if let Some(rules) = component_draw_rules.get(&component) {
                        flattened = Some(rules.clone());
                        break;
                    }
                    current = component
                        .with(|component| component.component_parent_handle())
                        .flatten();
                }
                object.with_mut(|object| {
                    if let Some(drawable) = object.as_drawable_mut() {
                        drawable.flattened_draw_rules = flattened;
                    }
                });
            } else if object
                .with(|object| object.as_clipping_shape().is_some())
                .unwrap_or(false)
            {
                clipping_shapes.push(object);
            } else if object
                .is_type_of(crate::mechanical_port::source::layer_mask::LayerMask::TYPE_KEY)
            {
                layer_masks.push(object);
            }
        }

        let mut layouts = Vec::<CoreHandle>::new();
        let mut bracketed = Vec::with_capacity(drawables.len());
        let layout_proxy = |layout: &CoreHandle| {
            layout
                .with_mut(|layout| {
                    layout.as_layout_component_mut().and_then(|layout| {
                        if layout.needs_drawable_proxy() {
                            layout.proxy()
                        } else {
                            None
                        }
                    })
                })
                .flatten()
        };
        for drawable in drawables {
            while let Some(current_layout) = layouts.last() {
                let in_current = drawable
                    .with(|drawable| drawable.is_child_of_layout(current_layout))
                    .unwrap_or(false);
                if in_current {
                    break;
                }
                let layout = layouts.pop().expect("non-empty layouts stack");
                if let Some(proxy) = layout_proxy(&layout) {
                    bracketed.push(proxy);
                }
            }
            if let Some(layout) = drawable.authored_handle().filter(|layout| {
                layout
                    .with(|layout| layout.as_layout_component().is_some())
                    .unwrap_or(false)
            }) {
                layouts.push(layout);
            }
            bracketed.push(drawable);
        }
        while let Some(layout) = layouts.pop() {
            if let Some(proxy) = layout_proxy(&layout) {
                bracketed.push(proxy);
            }
        }
        let drawables = bracketed;

        #[cfg(test)]
        let derive_drawables_dur = t_drawables.map(|t| t.elapsed()).unwrap_or_default();
        #[cfg(test)]
        let t_sort_deps = rebuild_timing_now();
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.drawables = drawables;
            artboard.clipping_shapes.clear();
            for shape in clipping_shapes {
                artboard.clipping_shapes.push_back(shape);
            }
            artboard.layer_masks.clear();
            for mask in layer_masks {
                artboard.layer_masks.push_back(mask);
            }
            artboard.sort_dependencies(sort);
        });
        #[cfg(test)]
        let sort_deps_dur = t_sort_deps.map(|t| t.elapsed()).unwrap_or_default();
        #[cfg(test)]
        let t_draw_targets = rebuild_timing_now();
        let rules_list: Vec<CoreHandle> = objects
            .iter()
            .filter_map(|object| component_draw_rules.get(object).cloned())
            .collect();
        let mut draw_target_roots = Vec::new();
        for rules in rules_list {
            let children = rules
                .with(|rules| {
                    rules
                        .as_container_component()
                        .map(|rules| rules.children().to_vec())
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            for target in children {
                if !target.is_type_of(
                    crate::mechanical_port::source::generated::draw_target_base::DrawTargetBase::TYPE_KEY,
                ) {
                    continue;
                }
                if !draw_target_roots.contains(&target) {
                    draw_target_roots.push(target.clone());
                }
                let dependent_rules = target
                    .with_downcast::<DrawTarget, _>(DrawTarget::drawable)
                    .flatten()
                    .and_then(|drawable| {
                        drawable
                            .with(|drawable| {
                                drawable
                                    .as_drawable()
                                    .and_then(|drawable| drawable.flattened_draw_rules.clone())
                            })
                            .flatten()
                    });
                if let Some(dependent_rules) = dependent_rules {
                    for dependent_target in objects.iter() {
                        if dependent_target.is_type_of(
                            crate::mechanical_port::source::generated::draw_target_base::DrawTargetBase::TYPE_KEY,
                        ) && dependent_target
                            .with(|target| target.component_parent_handle())
                            .flatten()
                            .as_ref()
                            == Some(&dependent_rules)
                        {
                            dependent_target.with_mut(|dependent_target| {
                                dependent_target.component_add_dependent(target.clone())
                            });
                        }
                    }
                }
            }
        }
        let mut draw_target_order = Vec::new();
        crate::mechanical_port::source::dependency_sorter::DependencySorter::default().sort_roots(
            draw_target_roots.into_iter().map(Into::into).collect(),
            &mut draw_target_order,
        );
        root.with_downcast_mut::<Artboard, _>(|artboard| { for target in draw_target_order
                .into_iter()
                .filter_map(|target| target.authored().cloned())
                .filter(|target| {
                    target.is_type_of(
                        crate::mechanical_port::source::generated::draw_target_base::DrawTargetBase::TYPE_KEY,
                    )
                }) { artboard.draw_targets.push_back(target); }
        });
        #[cfg(test)]
        let draw_targets_dur = t_draw_targets.map(|t| t.elapsed()).unwrap_or_default();
        #[cfg(test)]
        let t_graph = rebuild_timing_now();
        // Every edge is in place now (including the DrawTarget edges above).
        // Build without an Artboard borrow: the order includes the root itself.
        if let Some((order, dirty, pending)) = root.with_downcast::<Artboard, _>(|artboard| {
            (
                artboard.dependency_order.clone(),
                artboard.dirty_state.clone(),
                // A rebuild (UNIV-7604) replaces a graph whose measured-content
                // check may still be due; the new graph runs it instead.
                artboard
                    .component_graph
                    .as_ref()
                    .map(|graph| graph.pending_measured_content())
                    .unwrap_or_default(),
            )
        }) {
            let graph = crate::mechanical_port::source::component_graph::ComponentGraph::build(
                root, &order, dirty,
            );
            // Content dropped by command (UNIV-7604) is no longer checked.
            for changed in pending.into_iter().filter(CoreHandle::is_alive) {
                graph.queue_measured_content(changed);
            }
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.component_graph = Some(graph);
            });
        }
        #[cfg(test)]
        if let Some(t) = t_graph {
            let graph_dur = t.elapsed();
            LAST_REBUILD_TIMINGS.with(|slot| {
                let mut timings = slot.get();
                timings.derive_drawables = derive_drawables_dur;
                timings.sort_dependencies = sort_deps_dur;
                timings.draw_targets = draw_targets_dur;
                timings.component_graph = graph_dur;
                slot.set(timings);
            });
        }
    }

    /// Our layer: CSS boxes paint their children in CSS painting order
    /// (docs/CSS_LAYOUT.md, 4.4). Draw rules keep Rive's order. Whether it
    /// applied an order.
    /// How this artboard orders its children in CSS painting order.
    fn css_paint_kind(&self) -> crate::css_layout::paint_order::Container {
        crate::css_layout::paint_order::Container {
            css: self.base.base.is_css_mode(),
            flex_or_grid: self
                .base
                .base
                .with_css(|css| matches!(css.choice(crate::css_layout::keys::DISPLAY), 1 | 2))
                .unwrap_or(false),
        }
    }

    fn apply_css_paint_order(&mut self) -> bool {
        use crate::css_layout::paint_order;
        if !self.draw_targets.empty() {
            return false;
        }
        let root_css = self.base.base.is_css_mode();
        let any_css = root_css
            || self.drawables.iter().any(|drawable| {
                drawable.authored_handle().is_some_and(|handle| {
                    handle
                        .with(|object| {
                            object.as_layout_component().is_some_and(
                                crate::source::layout_component::LayoutComponent::is_css_mode,
                            )
                        })
                        .unwrap_or(false)
                })
            });
        let Some(root) = crate::mechanical_port::source::core::CoreObject::core(self).handle()
        else {
            return false;
        };
        if !any_css {
            return false;
        }
        // Our layer (UNIV-7604): an instance with an order list breaks ties by
        // it, not by table position.
        let file_order = match &self.object_order {
            Some(order) => order
                .iter()
                .enumerate()
                .map(|(index, object)| (object.clone(), index))
                .collect::<std::collections::HashMap<_, _>>(),
            None => self
                .objects
                .iter()
                .enumerate()
                .filter_map(|(index, object)| object.clone().map(|object| (object, index)))
                .collect::<std::collections::HashMap<_, _>>(),
        };
        let kind = self.css_paint_kind();
        let items = std::mem::take(&mut self.drawables);
        self.drawables = paint_order::order(&root, kind, items, &file_order);
        true
    }

    fn sort_draw_order(&mut self) {
        let _relinking = self.draw_links.relinking();
        // Nuxie: a lift entry is the runtime's own; this sort places today's.
        // A sort after the step's lifts ended clears what they left.
        let lifting = self.lifts.borrow().touched();
        if lifting {
            self.drawables
                .retain(|item| crate::css_layout::lift::lift_of(item).is_none());
        }
        let lifts = self
            .lifts
            .borrow()
            .drawn
            .iter()
            .map(|lift| {
                let entry = lift.entry();
                let state = lift.0.borrow();
                crate::css_layout::paint_order::Lifted {
                    entry,
                    anchor: state
                        .placed_as
                        .clone()
                        .unwrap_or_else(|| state.anchor.clone()),
                    coverer: state.coverer.clone(),
                }
            })
            .collect::<Vec<_>>();
        // Nuxie: a flight paints where its matched element paints at rest
        // (docs/CSS_LAYOUT.md, 4.4).
        if self.apply_css_paint_order()
            && let Some(root) =
                crate::mechanical_port::source::core::CoreObject::core(self).handle()
        {
            let kind = self.css_paint_kind();
            let escapes =
                crate::css_layout::paint_order::place(&root, kind, &mut self.drawables, lifts);
            if !(escapes.is_empty() && self.flight_escapes.is_empty()) {
                self.flight_escapes = Rc::new(escapes);
            }
        } else {
            if !self.flight_escapes.is_empty() {
                self.flight_escapes = Rc::default();
            }
            // Not a CSS list: a lift paints on top.
            for lift in lifts.into_iter().rev() {
                self.drawables.insert(0, lift.entry);
            }
        }
        let counter = &self.dirty_state.0.draw_order_change_counter;
        counter.set(if counter.get() == u8::MAX {
            0
        } else {
            counter.get() + 1
        });
        for target in self.draw_targets.view() {
            target.with_downcast_mut::<DrawTarget, _>(|target| {
                target.first = None;
                target.last = None;
            });
        }

        self.first_drawable = None;
        let mut last_drawable = None::<RuntimeDrawableOccurrence>;
        for drawable in self.drawables.iter().cloned() {
            let active_target = drawable
                .with(|drawable| drawable.flattened_draw_rules.clone())
                .flatten()
                .and_then(|rules| {
                    rules
                        .with_downcast::<DrawRules, _>(DrawRules::active_target)
                        .flatten()
                });
            if let Some(target_handle) = active_target {
                let target_last = target_handle
                    .with_downcast::<DrawTarget, _>(DrawTarget::last)
                    .flatten();
                if let Some(target_last) = target_last {
                    target_last.with_mut(|last| {
                        last.next = Some(drawable.downgrade());
                    });
                    drawable.with_mut(|drawable_base| {
                        drawable_base.prev = Some(target_last.downgrade());
                        drawable_base.next = None;
                    });
                    target_handle.with_downcast_mut::<DrawTarget, _>(|target| {
                        target.last = Some(drawable.clone());
                    });
                } else {
                    drawable.with_mut(|drawable_base| {
                        drawable_base.prev = None;
                        drawable_base.next = None;
                    });
                    target_handle.with_downcast_mut::<DrawTarget, _>(|target| {
                        target.first = Some(drawable.clone());
                        target.last = Some(drawable.clone());
                    });
                }
            } else {
                drawable.with_mut(|drawable_base| {
                    drawable_base.prev = last_drawable.as_ref().map(|last| last.downgrade());
                    drawable_base.next = None;
                });
                if let Some(last) = last_drawable.as_ref() {
                    last.with_mut(|last_base| {
                        last_base.next = Some(drawable.downgrade());
                    });
                } else {
                    self.first_drawable = Some(drawable.clone());
                }
                last_drawable = Some(drawable);
            }
        }

        for rule_handle in self.draw_targets.view() {
            let Some((first, last, target_drawable, placement)) = rule_handle
                .with_downcast::<DrawTarget, _>(|rule| {
                    Some((
                        rule.first()?,
                        rule.last()?,
                        RuntimeDrawableOccurrence::authored(rule.drawable()?),
                        rule.placement(),
                    ))
                })
                .flatten()
            else {
                continue;
            };
            match placement {
                DrawTargetPlacement::Before => {
                    let previous = target_drawable.with(Drawable::prev_drawable).flatten();
                    if let Some(previous) = previous {
                        previous.with_mut(|previous| {
                            previous.next = Some(first.downgrade());
                        });
                        first.with_mut(|first| {
                            first.prev = Some(previous.downgrade());
                        });
                    }
                    if self
                        .first_drawable
                        .as_ref()
                        .is_some_and(|value| value.ptr_eq(&target_drawable))
                    {
                        self.first_drawable = Some(first.clone());
                    }
                    target_drawable.with_mut(|target| {
                        target.prev = Some(last.downgrade());
                    });
                    last.with_mut(|last| {
                        last.next = Some(target_drawable.downgrade());
                    });
                }
                DrawTargetPlacement::After => {
                    let next = target_drawable.with(Drawable::next_drawable).flatten();
                    if let Some(next) = next {
                        next.with_mut(|next| {
                            next.prev = Some(last.downgrade());
                        });
                        last.with_mut(|last| {
                            last.next = Some(next.downgrade());
                        });
                    }
                    if last_drawable
                        .as_ref()
                        .is_some_and(|value| value.ptr_eq(&target_drawable))
                    {
                        last_drawable = Some(last.clone());
                    }
                    target_drawable.with_mut(|target| {
                        target.next = Some(first.downgrade());
                    });
                    first.with_mut(|first| {
                        first.prev = Some(target_drawable.downgrade());
                    });
                }
            }
        }

        self.first_drawable = last_drawable;
        for clipping_shape in self.clipping_shapes.view() {
            clipping_shape.with_downcast_mut::<ClippingShape, _>(ClippingShape::reset_drawables);
        }

        let create_clipping_proxy = |clipping_shape: &CoreHandle, is_start: bool| {
            let mut operation: Box<
                dyn crate::mechanical_port::source::shapes::clipping_shape::ClippingShapeOperation,
            > = if is_start {
                Box::new(crate::mechanical_port::source::shapes::clipping_shape::ClippingShapeStart::default())
            } else {
                Box::new(crate::mechanical_port::source::shapes::clipping_shape::ClippingShapeEnd::default())
            };
            operation.set_clipping_shape(clipping_shape.clone());
            clipping_shape
                .with_downcast_mut::<ClippingShape, _>(|shape| {
                    shape.create_proxy_drawable(operation)
                })
                .flatten()
        };

        let mut current_drawable = self.first_drawable.clone();
        let mut next_drawable = None::<RuntimeDrawableOccurrence>;
        let mut clipping_stack = Vec::<CoreHandle>::new();
        let mut css_clip_scopes = Vec::<(CoreHandle, Vec<CoreHandle>)>::new();
        let has_draw_rules = self.has_draw_rules();
        // Owners whose layout drawable this backward walk has passed. A draw
        // rule can move it past its proxy, and a scope opened then would
        // never close.
        let mut passed_owners = HashSet::<CoreHandle>::new();
        while let Some(current) = current_drawable {
            current.with_mut(|current| current.set_needs_save_operation(true));
            // A CSS proxy's shape clips open before its clip or fade bracket.
            // Keep them outside that bracket until the matching layout draw
            // closes it, even when a translated descendant's proxy has no clips.
            if let Some(owner) = current.with_proxy(|proxy| proxy.owner_handle())
                && owner
                    .with(|object| {
                        object.as_layout_component().is_some_and(|layout| {
                            layout.is_css_mode()
                                && crate::css_layout::group_opacity::box_opens_bracket(
                                    layout,
                                    has_draw_rules,
                                )
                        })
                    })
                    .unwrap_or(false)
            {
                let shapes = current
                    .with(|drawable| drawable.clipping_shapes().to_vec())
                    .unwrap_or_default();
                if !shapes.is_empty() && !passed_owners.contains(&owner) {
                    css_clip_scopes.push((owner, shapes));
                }
            }
            let mut scope_shapes = Vec::new();
            for (_, shapes) in &css_clip_scopes {
                for shape in shapes {
                    if !scope_shapes.contains(shape) {
                        scope_shapes.push(shape.clone());
                    }
                }
            }
            let mut removing_index = clipping_stack.len();
            for (i, clipping) in clipping_stack.iter().enumerate() {
                if !scope_shapes.contains(clipping)
                    && !current
                        .with(|current| current.clipping_shapes().contains(clipping))
                        .unwrap_or(false)
                {
                    removing_index = i;
                    break;
                }
            }
            if !clipping_stack.is_empty() && removing_index < clipping_stack.len() {
                let mut i = clipping_stack.len() - 1;
                loop {
                    let clipping_shape = &clipping_stack[i];
                    let Some(proxy) = create_clipping_proxy(clipping_shape, false) else {
                        break;
                    };
                    if let Some(next) = next_drawable.as_ref() {
                        proxy.with_mut(|proxy| {
                            proxy.next = Some(next.downgrade());
                        });
                        next.with_mut(|next| {
                            next.prev = Some(proxy.downgrade());
                        });
                    } else {
                        eprintln!("Error - adding clip end as first operation");
                    }
                    proxy.with_mut(|proxy| {
                        proxy.prev = Some(current.downgrade());
                    });
                    current.with_mut(|current| {
                        current.next = Some(proxy.downgrade());
                    });
                    next_drawable = Some(proxy);
                    if i == removing_index || i == 0 {
                        break;
                    }
                    i -= 1;
                }
                clipping_stack.truncate(removing_index);
            }
            // Borrow the source collection instead of copying it. Release each
            // borrow before mutating drawable links through the same arena slot.
            let clipping_count = current
                .with(|current| current.clipping_shapes().len())
                .unwrap_or(0);
            for index in 0..scope_shapes.len() + clipping_count {
                let clipping_shape = if let Some(shape) = scope_shapes.get(index) {
                    shape.clone()
                } else {
                    current
                        .with(|current| {
                            current.clipping_shapes()[index - scope_shapes.len()].clone()
                        })
                        .expect("live drawable")
                };
                if !clipping_stack.contains(&clipping_shape) {
                    let Some(proxy) = create_clipping_proxy(&clipping_shape, true) else {
                        continue;
                    };
                    if let Some(next) = next_drawable.as_ref() {
                        proxy.with_mut(|proxy| {
                            proxy.next = Some(next.downgrade());
                        });
                        next.with_mut(|next| {
                            next.prev = Some(proxy.downgrade());
                        });
                    } else {
                        self.first_drawable = Some(proxy.clone());
                    }
                    proxy.with_mut(|proxy| {
                        proxy.prev = Some(current.downgrade());
                    });
                    current.with_mut(|current| {
                        current.next = Some(proxy.downgrade());
                    });
                    next_drawable = Some(proxy);
                    clipping_stack.push(clipping_shape);
                }
            }
            // Close the owner's scope wherever it is, so one moved by a draw
            // rule cannot keep its shapes open for later drawables.
            if let Some(owner) = current.authored_handle() {
                if let Some(index) = css_clip_scopes
                    .iter()
                    .rposition(|(layout, _)| layout == &owner)
                {
                    css_clip_scopes.remove(index);
                    passed_owners.insert(owner);
                } else if owner
                    .with(|object| {
                        object.as_layout_component().is_some_and(|layout| {
                            layout.is_css_mode()
                                && crate::css_layout::group_opacity::box_opens_bracket(
                                    layout,
                                    has_draw_rules,
                                )
                        })
                    })
                    .unwrap_or(false)
                {
                    passed_owners.insert(owner);
                }
            }
            next_drawable = Some(current.clone());
            current_drawable = current.with(Drawable::prev_drawable).flatten();
        }
        if !clipping_stack.is_empty() {
            for i in (0..clipping_stack.len()).rev() {
                let Some(proxy) = create_clipping_proxy(&clipping_stack[i], false) else {
                    continue;
                };
                if let Some(next) = next_drawable.as_ref() {
                    next.with_mut(|next| {
                        next.prev = Some(proxy.downgrade());
                    });
                    proxy.with_mut(|proxy| {
                        proxy.next = Some(next.downgrade());
                    });
                }
                proxy.with_mut(|proxy| proxy.prev = None);
                next_drawable = Some(proxy);
            }
        }
        self.interleave_layer_masks();
        self.clear_redundant_operations();
        // Nuxie: which entries draw for each copy flying in place, read from
        // the list just linked (css_layout/lift.rs).
        if lifting
            && let Some(root) =
                crate::mechanical_port::source::core::CoreObject::core(self).handle()
        {
            crate::css_layout::lift::mark_entries(
                &mut self.lifts.borrow_mut(),
                self.first_drawable.clone(),
                &root,
            );
        }
    }

    pub fn all_layer_masks(&self) -> &[CoreHandle] {
        self.layer_masks.view()
    }

    fn splice_layer_mask_bracket(
        &mut self,
        mask: &CoreHandle,
        members: &[RuntimeDrawableOccurrence],
        start_op: crate::mechanical_port::source::layer_mask::LayerMaskOp,
        end_op: crate::mechanical_port::source::layer_mask::LayerMaskOp,
    ) -> Option<RuntimeDrawableOccurrence> {
        let _relinking = self.draw_links.relinking();
        use crate::mechanical_port::source::layer_mask::LayerMask;
        if members.is_empty() {
            return None;
        }
        let member_set: std::collections::HashSet<_> = members.iter().cloned().collect();
        let mut first = None;
        let mut last = None;
        let mut d = self.first_drawable.clone();
        while let Some(current) = d {
            d = current.with(Drawable::prev_drawable).flatten();
            if member_set.contains(&current) {
                if first.is_none() {
                    first = Some(current.clone());
                }
                last = Some(current);
            }
        }
        let mut first = first?;
        let mut last = last?;
        let mut grew = true;
        while grew {
            grew = false;
            let (mut clip_depth, mut mask_depth, mut clip_deficit, mut mask_deficit) = (0, 0, 0, 0);
            let mut d = first.clone();
            loop {
                if d.is_clip_start() {
                    clip_depth += 1;
                } else if d.is_clip_end() {
                    if clip_depth > 0 {
                        clip_depth -= 1;
                    } else {
                        clip_deficit += 1;
                    }
                } else if d.is_mask_start() {
                    mask_depth += 1;
                } else if d.is_mask_end() {
                    if mask_depth > 0 {
                        mask_depth -= 1;
                    } else {
                        mask_deficit += 1;
                    }
                }
                if d == last {
                    break;
                }
                d = d
                    .with(Drawable::prev_drawable)
                    .flatten()
                    .expect("balanced draw list");
            }
            while clip_deficit > 0 || mask_deficit > 0 {
                let Some(before) = first.with(Drawable::next_drawable).flatten() else {
                    break;
                };
                if mask_deficit > 0 && before.is_mask_start() {
                    mask_deficit -= 1;
                } else if clip_deficit > 0 && before.is_clip_start() {
                    clip_deficit -= 1;
                } else {
                    break;
                }
                first = before;
                grew = true;
            }
            while clip_depth > 0 || mask_depth > 0 {
                let Some(after) = last.with(Drawable::prev_drawable).flatten() else {
                    break;
                };
                if mask_depth > 0 && after.is_mask_end() {
                    mask_depth -= 1;
                } else if clip_depth > 0 && after.is_clip_end() {
                    clip_depth -= 1;
                } else {
                    break;
                }
                last = after;
                grew = true;
            }
            if !grew && (clip_deficit > 0 || mask_deficit > 0 || clip_depth > 0 || mask_depth > 0) {
                return None;
            }
        }
        let mut d = first.clone();
        loop {
            let spans = member_set.contains(&d)
                || d.with_proxy(|p| {
                    d.is_clip_start()
                        || d.is_clip_end()
                        || d.is_mask_start()
                        || d.is_mask_end()
                        || p.hittable_component().is_some_and(|h| {
                            member_set.contains(&RuntimeDrawableOccurrence::Authored(h))
                        })
                })
                .unwrap_or(false);
            if !spans {
                return None;
            }
            if d == last {
                break;
            }
            d = d
                .with(Drawable::prev_drawable)
                .flatten()
                .expect("contiguous draw list");
        }
        let (start, end) = mask
            .with_downcast_mut::<LayerMask, _>(|m| {
                (
                    m.create_proxy_drawable(start_op),
                    m.create_proxy_drawable(end_op),
                )
            })
            .expect("live mask");
        let before = first.with(Drawable::next_drawable).flatten();
        start.with_mut(|d| {
            d.next = before.as_ref().map(RuntimeDrawableOccurrence::downgrade);
            d.prev = Some(first.downgrade());
        });
        if let Some(before) = before {
            before.with_mut(|d| d.prev = Some(start.downgrade()));
        } else {
            self.first_drawable = Some(start.clone());
        }
        first.with_mut(|d| d.next = Some(start.downgrade()));
        let after = last.with(Drawable::prev_drawable).flatten();
        end.with_mut(|d| {
            d.prev = after.as_ref().map(RuntimeDrawableOccurrence::downgrade);
            d.next = Some(last.downgrade());
        });
        if let Some(after) = after {
            after.with_mut(|d| d.next = Some(end.downgrade()));
        }
        last.with_mut(|d| d.prev = Some(end.downgrade()));
        start.layer_mask_marker().unwrap().borrow_mut().paired_end = Some(end.downgrade());
        Some(start)
    }

    fn interleave_layer_masks(&mut self) {
        let _relinking = self.draw_links.relinking();
        use crate::mechanical_port::source::layer_mask::{LayerMask, LayerMaskOp};
        for mask in self.layer_masks.view() {
            mask.with_downcast_mut::<LayerMask, _>(LayerMask::reset_drawables);
        }
        for mask in self.layer_masks.view().to_vec() {
            if mask
                .with_downcast::<LayerMask, _>(LayerMask::is_self_referential)
                .unwrap_or(false)
            {
                continue;
            }
            let mut members = Vec::new();
            let mut d = self.first_drawable.clone();
            while let Some(current) = d {
                d = current.with(Drawable::prev_drawable).flatten();
                if current.layer_masks().contains(&mask) {
                    members.push(current);
                }
            }
            if self
                .splice_layer_mask_bracket(
                    &mask,
                    &members,
                    LayerMaskOp::MaskStart,
                    LayerMaskOp::MaskEnd,
                )
                .is_none()
            {
                continue;
            }
            let source = mask
                .with_downcast::<LayerMask, _>(|m| {
                    m.source_drawables()
                        .iter()
                        .cloned()
                        .map(RuntimeDrawableOccurrence::Authored)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if let Some(start) = self.splice_layer_mask_bracket(
                &mask,
                &source,
                LayerMaskOp::SourceStart,
                LayerMaskOp::SourceEnd,
            ) {
                let end = start
                    .layer_mask_marker()
                    .unwrap()
                    .borrow()
                    .paired_end
                    .as_ref()
                    .and_then(|p| p.upgrade())
                    .unwrap();
                mask.with_downcast_mut::<LayerMask, _>(|m| m.source_bracket(start, end));
            }
        }
    }

    fn clear_redundant_operations(&mut self) {
        let mut current_drawable = self.first_drawable.clone();
        let mut previous_applied_save = false;
        let mut applied_clipping_save_operations = Vec::<bool>::new();
        while let Some(current) = current_drawable {
            current.with_mut(|drawable| drawable.set_needs_save_operation(true));
            if previous_applied_save {
                if current.is_clip_start() {
                    applied_clipping_save_operations.push(false);
                    current.with_mut(|drawable| drawable.set_needs_save_operation(false));
                } else if current.is_clip_end() {
                    let applied = applied_clipping_save_operations
                        .pop()
                        .expect("clip end has matching clip start");
                    current.with_mut(|drawable| drawable.set_needs_save_operation(applied));
                } else if current
                    .with(Drawable::prev_drawable)
                    .flatten()
                    .is_some_and(|previous| previous.is_clip_end())
                {
                    current.with_mut(|drawable| drawable.set_needs_save_operation(false));
                }
            } else if current.is_clip_start() {
                applied_clipping_save_operations.push(true);
            } else if current.is_clip_end() {
                let applied = applied_clipping_save_operations
                    .pop()
                    .expect("clip end has matching clip start");
                current.with_mut(|drawable| drawable.set_needs_save_operation(applied));
            }
            previous_applied_save =
                current.is_clip_start() && (current.will_clip() || previous_applied_save);
            current_drawable = current.with(Drawable::prev_drawable).flatten();
        }
        assert!(applied_clipping_save_operations.is_empty());
    }

    fn component_for_order_entry(
        &self,
        entry: &DependencyOrderEntry,
    ) -> Option<crate::mechanical_port::source::component::ComponentOccurrenceHandle> {
        let object = self.objects.get(entry.object_index as usize)?.as_ref()?;
        // The root may already be mutably borrowed by initialize/sort.
        if crate::mechanical_port::source::core::CoreObject::core(self)
            .handle()
            .as_ref()
            == Some(object)
        {
            return (entry.helper_slot == 0).then(|| object.clone().into());
        }
        object
            .with(|core| match entry.helper_slot {
                0 => core.as_component().map(|_| object.clone().into()),
                1 => {
                    if let Some(shape) = core.as_shape() {
                        Some(shape.path_builder())
                    } else {
                        core.as_text_style()
                            .and_then(|style| style.variation_helper())
                            .map(|helper| helper.occurrence())
                    }
                }
                _ => None,
            })
            .flatten()
    }

    /// Retire a replaced source without changing the arena's ordinary teardown.
    /// VM instances/values retain the existing arena lifetime boundary rather
    /// than acquiring a new per-object reference-counting scheme here.
    pub(crate) fn dispose_source_for_replacement(root: &CoreHandle) {
        // Blur callbacks must still be able to resolve the source root.
        let owned = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .owned_focus_manager
                    .as_ref()
                    .filter(|owned| {
                        artboard
                            .focus_manager()
                            .as_ref()
                            .is_some_and(|active| active.ptr_eq(owned))
                    })
                    .cloned()
            })
            .flatten();
        if let Some(_manager) = owned {
            #[cfg(feature = "tools")]
            _manager.with_focus_manager_mut(|manager| {
                manager.set_focus_changed_callback(None);
                manager.set_scroll_into_view_callback(None);
            });
            Self::cleanup_focus_tree_handle(root);
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            assert!(!artboard.is_instance);
            artboard.dispose_source_for_replacement = true;
        });
        root.remove_occurrence();
    }

    fn dependency_order_recipe(&self) -> Option<std::cell::Ref<'_, Vec<DependencyOrderEntry>>> {
        match self.recipe_state.get() {
            RecipeState::Valid => {
                return Some(std::cell::Ref::map(
                    self.dependency_order_recipe.borrow(),
                    |recipe| recipe.get().unwrap(),
                ));
            }
            RecipeState::Unusable => return None,
            RecipeState::Unbuilt => {}
        }
        let count = self.dependency_order.len();
        let mut recipe_storage = self.dependency_order_recipe.borrow_mut();
        let recipe = recipe_storage.ensure_allocated();
        recipe.clear();
        recipe.resize(
            count,
            DependencyOrderEntry {
                object_index: u32::MAX,
                helper_slot: 0,
            },
        );
        let mut filled = 0;
        let root = crate::mechanical_port::source::core::CoreObject::core(self).handle();
        let mut stamp =
            |component: crate::mechanical_port::source::component::ComponentOccurrenceHandle,
             index: u32,
             slot: u8| {
                let position = if component.authored() == root.as_ref()
                    && component.authored().is_some()
                {
                    crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_component(self)
                    .map(|component| component.graph_order())
                } else {
                    component.with_component(|component| component.graph_order())
                };
                let Some(position) = position.map(|position| position as usize) else {
                    return;
                };
                // A stale graph stamp is not membership: require exact occurrence identity.
                if position >= count || self.dependency_order[position] != component {
                    return;
                }
                if recipe[position].object_index != u32::MAX {
                    return;
                }
                recipe[position] = DependencyOrderEntry {
                    object_index: index,
                    helper_slot: slot,
                };
                filled += 1;
            };
        for index in 0..self.objects.len() {
            let entry = DependencyOrderEntry {
                object_index: index as u32,
                helper_slot: 0,
            };
            let Some(component) = self.component_for_order_entry(&entry) else {
                continue;
            };
            stamp(component, index as u32, 0);
            if let Some(helper) = self.component_for_order_entry(&DependencyOrderEntry {
                object_index: index as u32,
                helper_slot: 1,
            }) {
                stamp(helper, index as u32, 1);
            }
        }
        if filled != count {
            recipe_storage.reset();
            self.recipe_state.set(RecipeState::Unusable);
            return None;
        }
        self.recipe_state.set(RecipeState::Valid);
        drop(recipe_storage);
        Some(std::cell::Ref::map(
            self.dependency_order_recipe.borrow(),
            |recipe| recipe.get().unwrap(),
        ))
    }

    fn replay_source_dependency_order(&mut self) -> bool {
        let Some(source) = self.artboard_source.clone() else {
            return false;
        };
        if crate::mechanical_port::source::core::CoreObject::core(self)
            .handle()
            .as_ref()
            == Some(&source)
        {
            return false;
        }
        let order = source
            .with_downcast::<Artboard, _>(|source| {
                if source.objects.len() != self.objects.len() {
                    return None;
                }
                let recipe = source.dependency_order_recipe()?;
                let mut order = Vec::with_capacity(recipe.len());
                for entry in recipe.iter() {
                    order.push(self.component_for_order_entry(entry)?);
                }
                Some(order)
            })
            .flatten();
        let Some(order) = order else {
            return false;
        };
        self.dependency_order = order;
        true
    }

    fn sort_dependencies(&mut self, sort: DependencySort) {
        let Some(root) = crate::mechanical_port::source::core::CoreObject::core(self).handle()
        else {
            return;
        };
        let replayed =
            sort == DependencySort::MayReplaySource && self.replay_source_dependency_order();
        if !replayed {
            self.dependency_order.clear();
            let dependents = crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_component(self)
                .expect("Artboard Component").dependents_snapshot();
            crate::mechanical_port::source::dependency_sorter::DependencySorter::default()
                .sort_with_root_dependents(
                    root.clone().into(),
                    dependents,
                    &mut self.dependency_order,
                );
        }
        for (graph_order, component) in self.dependency_order.clone().into_iter().enumerate() {
            if component.authored() == Some(&root) {
                crate::mechanical_port::source::generated::core_registry::CoreCapabilities::component_set_graph_order(self, graph_order as u32);
                continue;
            }
            component.with_component_mut(|component| {
                component.set_graph_order(graph_order as u32);
            });
        }
        self.dependency_order_recipe.get_mut().reset();
        self.recipe_state.set(match sort {
            DependencySort::MayReplaySource => RecipeState::Unbuilt,
            // Nothing replays from a rebuilt instance.
            DependencySort::InFull => RecipeState::Unusable,
        });
        self.dirty_state.collapse_changed();
        self.dirty_state.mark_components_dirty();
    }

    pub(crate) fn init_scripted_objects_handle(root: &CoreHandle) {
        let Some(objects) = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .is_instance
                    .then(|| artboard.scripted_objects.view().to_vec())
            })
            .flatten()
        else {
            return;
        };
        for object in objects {
            Self::init_one_scripted_object(&object);
        }
    }

    pub(crate) fn init_one_scripted_object(object: &CoreHandle) {
        use crate::mechanical_port::source::scripted::scripted_object::{
            ScriptUpdateRequestHost, ScriptedObject,
        };
        let Some(needs_init) = object
            .with(|owner| {
                let scripted = owner.as_scripted_object()?;
                scripted.script_asset()?;
                Some(!scripted.user_lua_init_done())
            })
            .flatten()
        else {
            return;
        };
        let properties = ScriptedObject::custom_properties(object);
        let mut host = ScriptUpdateRequestHost::default();
        if needs_init {
            ScriptedObject::initialize_occurrence(object, &properties, &mut host);
        }
        ScriptedObject::hydrate_occurrence(object, &properties, &mut host);
        if host.take_requested() {
            ScriptedObject::apply_update_request(object);
        }
    }

    pub fn poll_async_work(&mut self) {
        if Self::async_work_idle() {
            crate::mechanical_port::source::r#async::work_pool::rive_poll_async_work(32);
            return;
        }
        let mut vms = Vec::new();
        self.collect_async_work_vms(&mut vms);
        crate::mechanical_port::source::r#async::work_pool::rive_poll_async_work(32);
        Self::deliver_async_work(&vms);
    }

    pub fn poll_async_work_handle(root: &CoreHandle) {
        if Self::async_work_idle() {
            crate::mechanical_port::source::r#async::work_pool::rive_poll_async_work(32);
            return;
        }
        let mut vms = Vec::new();
        root.with_downcast::<Artboard, _>(|artboard| artboard.collect_async_work_vms(&mut vms));
        crate::mechanical_port::source::r#async::work_pool::rive_poll_async_work(32);
        Self::deliver_async_work(&vms);
    }

    /// No work is pending for this thread and no VM has a completion queued:
    /// the poll runs no callbacks here and every VM's delivery would find
    /// nothing, so the VMs need not be found.
    fn async_work_idle() -> bool {
        use crate::mechanical_port::source::r#async::work_pool::{
            has_queued_vm_completions, rive_has_pending_async_work,
        };
        !has_queued_vm_completions() && !rive_has_pending_async_work()
    }

    fn deliver_async_work(vms: &[RuntimeScriptingVmHandle]) {
        // Backends without queued ordering retain their single poll boundary.
        for vm in vms {
            if vm.pending_async_work_sequence().is_none() {
                let _ = vm.poll_async_work();
            }
        }
        // VM traversal order must not reorder the shared pool's completions.
        while let Some((_, vm)) = vms
            .iter()
            .filter_map(|vm| {
                vm.pending_async_work_sequence()
                    .map(|sequence| (sequence, vm))
            })
            .min_by_key(|(sequence, _)| *sequence)
        {
            let _ = vm.poll_next_async_work();
        }
    }

    // Rust work callbacks enqueue decoded images for the owning Lua thread.
    // Drain each reachable VM at the same root poll boundary where upstream's
    // global work pool delivers its Lua callbacks, outside all core borrows.
    fn collect_async_work_vms(&self, vms: &mut Vec<RuntimeScriptingVmHandle>) {
        let add_vm = |vms: &mut Vec<RuntimeScriptingVmHandle>, vm| {
            if let Some(vm) = vm {
                if !vms.iter().any(|existing| existing.ptr_eq(&vm)) {
                    vms.push(vm);
                }
            }
        };
        let file_vm = self
            .artboard_file()
            .and_then(|file| file.upgrade())
            .and_then(|file| file.with_file(|file| file.scripting_vm()));
        add_vm(vms, file_vm);
        for host in self.artboard_hosts.iter() {
            let Some((foreign, instances)) = host
                .with(|owner| {
                    let host = owner.as_artboard_host()?;
                    Some((
                        host.foreign_file(),
                        (0..host.artboard_count() as i32)
                            .filter_map(|index| host.artboard_instance(index))
                            .collect::<Vec<_>>(),
                    ))
                })
                .flatten()
            else {
                continue;
            };
            add_vm(
                vms,
                foreign
                    .and_then(|file| file.upgrade())
                    .and_then(|file| file.with_file(|file| file.scripting_vm())),
            );
            for instance in instances {
                instance.with_artboard(|instance| instance.collect_async_work_vms(vms));
            }
        }
    }

    pub fn has_pending_async_work(&self) -> bool {
        // Every VM's pending work is queued completions, undelivered pool
        // tasks or outstanding net requests; with none anywhere, no VM this
        // walk would reach reports any.
        if crate::mechanical_port::source::r#async::work_pool::vm_async_work_idle() {
            return false;
        }
        let file_has_pending = |file: RuntimeFileWeakHandle| {
            file.upgrade()
                .and_then(|file| file.with_file(|file| file.scripting_vm()))
                .is_some_and(|vm| vm.has_pending_async_work())
        };
        if self.artboard_file().is_some_and(&file_has_pending) {
            return true;
        }
        for host in self.artboard_hosts.iter() {
            let Some((foreign, instances)) = host
                .with(|owner| {
                    let host = owner.as_artboard_host()?;
                    Some((
                        host.foreign_file(),
                        (0..host.artboard_count() as i32)
                            .filter_map(|index| host.artboard_instance(index))
                            .collect::<Vec<_>>(),
                    ))
                })
                .flatten()
            else {
                continue;
            };
            if foreign.is_some_and(&file_has_pending) {
                return true;
            }
            for instance in instances {
                if instance.with_artboard(|instance| instance.has_pending_async_work()) {
                    return true;
                }
            }
        }
        false
    }

    pub fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
        self.objects.get(id as usize)?.clone()
    }

    pub fn id_of(&self, object: &CoreHandle) -> u32 {
        self.objects
            .iter()
            .position(|candidate| {
                candidate
                    .as_ref()
                    .is_some_and(|candidate| candidate == object)
            })
            .map_or(0, |index| index as u32)
    }

    pub fn on_component_dirty(&mut self, component: &Component) {
        self.on_component_dirty_at(component.graph_order());
    }

    pub fn self_transform_changed(&mut self) {
        self.dirty_state.increment_change_serial();
        self.wake_if_quiet_row();
        self.host_transform_marked_dirty = false;
        self.mark_host_transform_dirty();
        self.mark_semantic_boundary_transform_dirty();
        self.refresh_css_slot_context();
        self.dirty_state.notify_changed();
    }

    /// Nuxie: `self_transform_changed` for a caller that may hold this frame's
    /// host borrowed, as the hosted item setter does; the self-transform twin
    /// of `mark_layout_dirty_occurrence`. The frame itself must be free.
    pub(crate) fn self_transform_changed_with_host_occurrence(
        frame: &CoreHandle,
        borrowed_host: Option<&mut (dyn ArtboardHost + '_)>,
    ) {
        let host = frame
            .with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.dirty_state.increment_change_serial();
                artboard.wake_if_quiet_row();
                artboard.host_transform_marked_dirty = false;
                artboard.begin_host_transform_dirty()
            })
            .expect("live Artboard");
        if let Some(host) = host {
            if let Some(borrowed_host) = borrowed_host {
                assert_eq!(borrowed_host.host_component().as_ref(), Some(&host));
                borrowed_host.mark_host_transform_dirty();
            } else {
                host.with_mut(|host| {
                    if let Some(host) = host.as_artboard_host_mut() {
                        host.mark_host_transform_dirty();
                    }
                });
            }
        }
        frame.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.mark_semantic_boundary_transform_dirty();
            artboard.refresh_css_slot_context();
            artboard.dirty_state.notify_changed();
        });
    }

    pub fn has_draw_visitor(&self) -> bool {
        self.draw_visitor.is_some()
    }

    pub fn composite_self_transform(&self) -> Mat2D {
        if !self.frame_origin {
            return self.self_transform();
        }
        let origin = self.content_origin();
        Mat2D::from_translate(origin.x, origin.y)
            * self.self_transform()
            * Mat2D::from_translate(-origin.x, -origin.y)
    }

    pub fn draw_content_untransformed_handle(root: &CoreHandle, renderer: &mut Renderer) {
        let previous = root
            .with_downcast_mut::<Artboard, _>(|a| {
                std::mem::replace(&mut a.skip_self_transform, true)
            })
            .unwrap();
        Self::draw_content_handle(root, renderer);
        root.with_downcast_mut::<Artboard, _>(|a| a.skip_self_transform = previous);
    }

    /// Whether this artboard is currently drawing into a kept offscreen raster
    /// (`BitmapCache`, `NestedArtboardMeshHost`, `ArtboardPaintSource`, or a
    /// `LayerMask` content or source canvas) or executing a lift pass (any
    /// `ScreenPass` of a lifted Screen, or a flight via `drawing_lift`).
    pub(crate) fn in_raster_or_lift_pass(&self) -> bool {
        self.drawing_raster.get() > 0 || self.drawing_screen_pass.get() > 0 || self.drawing_lift > 0
    }

    /// Records that `artboard` is drawing into a kept offscreen raster,
    /// cleared when the returned guard drops.
    pub(crate) fn enter_raster(artboard: &CoreHandle) -> ActiveRasterGuard {
        artboard.with_downcast::<Artboard, _>(|a| {
            a.drawing_raster.set(a.drawing_raster.get() + 1);
        });
        ActiveRasterGuard(artboard.clone())
    }

    /// Records that `artboard` is executing a `ScreenPass`, cleared when the
    /// returned guard drops.
    fn enter_screen_pass(artboard: &CoreHandle) -> ActiveScreenPassGuard {
        artboard.with_downcast::<Artboard, _>(|a| {
            a.drawing_screen_pass.set(a.drawing_screen_pass.get() + 1);
        });
        ActiveScreenPassGuard(artboard.clone())
    }

    /// Our layer: whether this artboard's draw draws anything. A draw of its
    /// content returns at once when it doesn't, and so does what it hosts,
    /// lifts included (css_layout/lift.rs); the island read asks the same
    /// of a lift's upper Screen and its hosts (page_player/island.rs).
    pub(crate) fn draws_content(&self) -> bool {
        self.child_opacity() != 0.0
    }

    pub fn consume_invisible_change(&self) -> bool {
        if self.child_opacity() != 0.0 {
            return false;
        }
        self.dirty_state.0.did_change.set(false);
        true
    }

    pub fn on_component_dirty_at(&mut self, graph_order: u32) {
        self.dirty_state.on_component_dirty_at(graph_order);
    }

    pub fn on_dirty(&mut self, _dirt: ComponentDirt) {
        #[cfg(any(test, feature = "testing"))]
        DIRT_NOTIFICATIONS.with(|count| count.set(count.get() + 1));
        self.wake_if_quiet_row();
        self.dirty_state.mark_components_dirty();
    }

    pub fn has_component_dirt(&self) -> bool {
        self.dirty_state.has_component_dirt()
    }

    pub const NO_QUIET_ROW: u32 = u32::MAX;
    pub fn quiet_host_row(&self) -> u32 {
        self.dirty_state.0.quiet_host_row.get()
    }
    pub fn set_quiet_host_row(&self, row: u32) {
        self.dirty_state.0.quiet_host_row.set(row);
    }
    pub fn wake_if_quiet_row(&self) {
        self.dirty_state.wake_if_quiet_row();
    }
    pub fn data_context_changed(&self) {
        self.wake_if_quiet_row();
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn dirt_notifications() -> u64 {
        DIRT_NOTIFICATIONS.with(Cell::get)
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn collapsed_run_skips() -> u64 {
        COLLAPSED_RUN_SKIPS.with(Cell::get)
    }
    pub fn collapse_changed(&self) {
        self.dirty_state.collapse_changed();
    }
    pub fn row_quiet_state(&self) -> QuietState {
        if !self.artboard_hosts.is_empty()
            || !self.joysticks.empty()
            || !self.scripted_objects.empty()
        {
            return QuietState::Never;
        }
        if self.has_component_dirt()
            || !self.dirty_layout.is_empty()
            || self.host_transform_marked_dirty
            || self.instance_value_binds_pending
            || self.data_bind_container.has_data_bind_work()
            || self.dirty_state.owes_time()
        {
            return QuietState::Busy;
        }
        let mut state = QuietState::Quiet;
        for advancing in self.advancing_components.iter() {
            match advancing.quiet_state() {
                QuietState::Never => return QuietState::Never,
                QuietState::Busy => state = QuietState::Busy,
                QuietState::Quiet => {}
            }
        }
        if state == QuietState::Quiet && self.data_bind_container.may_advance_data_binds() {
            return QuietState::Never;
        }
        state
    }

    pub fn propagate_size(&mut self) {
        self.add_dirt(ComponentDirt::PATH, false);
        if self.shares_layout_with_host() {
            if let Some(host) = self.host() {
                host.with_mut(|host| {
                    if let Some(host) = host.as_artboard_host_mut() {
                        host.mark_host_transform_dirty();
                    }
                });
            }
        }
        #[cfg(feature = "tools")]
        if let Some(callback) = self.layout_changed_callback {
            callback(self.callback_user_data);
        }
    }

    pub fn propagate_size_handle(root: &CoreHandle) {
        root.with_mut(|object| object.component_add_dirt(ComponentDirt::PATH, false));
        let host = root
            .with_downcast::<Artboard, _>(|artboard| {
                if artboard.shares_layout_with_host() {
                    artboard.host()
                } else {
                    None
                }
            })
            .flatten();
        if let Some(host) = host {
            host.with_mut(|object| {
                object
                    .as_artboard_host_mut()
                    .expect("Artboard retained its actual host")
                    .mark_host_transform_dirty();
            });
        }
        #[cfg(feature = "tools")]
        if let Some((callback, user_data)) = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .layout_changed_callback
                    .map(|callback| (callback, artboard.callback_user_data))
            })
            .flatten()
        {
            callback(user_data);
        }
    }

    fn shares_layout_with_host(&self) -> bool {
        self.host().is_some_and(|host| {
            // The pinned virtual has a constant false default and only these
            // two constant-true overrides. Its result depends on type, not
            // owner state; a host may already be borrowed while attaching us.
            host.is_type_of(crate::mechanical_port::source::generated::nested_artboard_layout_base::NestedArtboardLayoutBase::TYPE_KEY)
                || host.is_type_of(crate::mechanical_port::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY)
        })
    }

    pub fn set_host(&mut self, host: Option<CoreHandle>) {
        let parent = host.as_ref().and_then(|host| {
            host.with(|host| host.as_artboard_host()?.parent_artboard())
                .flatten()
        });
        let inactive_change_sequence = host.as_ref().map(|host| {
            host.with(|object| {
                object
                    .as_artboard_host()
                    .map(ArtboardHost::inactive_change_sequence_state)
            })
            .flatten()
            .expect("ArtboardHost mount")
        });
        self.set_host_with_parent(host, parent, inactive_change_sequence);
    }

    /// A host calling while already mutably borrowed supplies its own actual
    /// parentArtboard and sequence storage, avoiding a second borrow of it.
    pub(crate) fn set_host_with_parent(
        &mut self,
        host: Option<CoreHandle>,
        parent_artboard: Option<CoreHandle>,
        inactive_change_sequence: Option<
            crate::mechanical_port::source::artboard_host::InactiveChangeMark,
        >,
    ) {
        let parent = self.set_host_state(host, parent_artboard, inactive_change_sequence);
        if let Some(this) = crate::mechanical_port::source::core::CoreObject::core(self).handle() {
            Self::sync_layout_after_host_attachment(&this, parent);
        }
    }

    /// The host and child are both reachable during parent layout traversal.
    /// End the child mutation before running that synchronous source callback.
    pub(crate) fn set_host_occurrence(
        this: &CoreHandle,
        host: Option<CoreHandle>,
        parent_artboard: Option<CoreHandle>,
    ) {
        let inactive_change_sequence = host.as_ref().map(|host| {
            host.with(|object| {
                object
                    .as_artboard_host()
                    .map(ArtboardHost::inactive_change_sequence_state)
            })
            .flatten()
            .expect("ArtboardHost mount")
        });
        let parent = this
            .with_mut(|object| {
                object.as_artboard_mut().expect("Artboard").set_host_state(
                    host,
                    parent_artboard,
                    inactive_change_sequence,
                )
            })
            .expect("live Artboard");
        Self::sync_layout_after_host_attachment(this, parent);
    }

    pub(crate) fn set_host_state(
        &mut self,
        host: Option<CoreHandle>,
        parent_artboard: Option<CoreHandle>,
        inactive_change_sequence: Option<
            crate::mechanical_port::source::artboard_host::InactiveChangeMark,
        >,
    ) -> Option<CoreHandle> {
        // Nuxie: resolves the containing occurrence, with no ordinary-file allocation.
        crate::hosted_scene::membership_changed(self);
        if let Some(parent) = &parent_artboard {
            crate::hosted_scene::membership_changed_for(parent);
        }
        // Nuxie: a frame that makes its CSS slot a stacking context re-sorts
        // the Screen it leaves and the one it joins (css_layout/hosted_frame.rs).
        let css_slot_context = self.css_slot_frame_makes_context();
        if css_slot_context {
            crate::css_layout::hosted_frame::mark_host_screen(&self.dirty_state);
        }
        self.added_to_host();
        // Our layer: whether a row is a Screen reads its host, so a row that
        // becomes or stops being a Screen takes its opacity again
        // (css_layout/group_opacity.rs). Any other re-host leaves its opacity
        // as upstream does: a recycled list row keeps its paints, gradients
        // included. The page's clip is a load value, and a page is never
        // hosted.
        let was_screen = crate::css_layout::group_opacity::is_screen(self);
        let list_row = host
            .as_ref()
            .is_some_and(|host| host.is_type_of(ArtboardComponentList::TYPE_KEY));
        let page_row = list_row
            && parent_artboard.as_ref().is_some_and(|page| {
                page.with_downcast::<Artboard, _>(|page| page.clip() && page.host().is_none())
                    .unwrap_or(false)
            });
        *self.dirty_state.0.host.borrow_mut() = host.map(|host| ArtboardHostAttachment {
            inactive_change_sequence: inactive_change_sequence
                .expect("ArtboardHost sequence state"),
            quiet_rows: if host.is_type_of(ArtboardComponentList::TYPE_KEY) {
                Some(
                    host.with_downcast::<ArtboardComponentList, _>(
                        ArtboardComponentList::quiet_row_host_state,
                    )
                    .expect("list host"),
                )
            } else {
                None
            },
            artboard: crate::mechanical_port::source::core::CoreObject::core(self).handle(),
            host,
            parent_artboard,
            page_row,
            own_inactive_change_sequence: Cell::new(0),
        });
        if was_screen != crate::css_layout::group_opacity::is_screen(self) {
            self.add_dirt(ComponentDirt::RENDER_OPACITY, true);
        }
        if css_slot_context {
            crate::css_layout::hosted_frame::mark_host_screen(&self.dirty_state);
        }
        // Setting an engine only reaches artboards already hosted. Later list
        // items and swapped nested artboards inherit their host's engine here.
        if let Some(engine) = self.parent_artboard().and_then(|parent| {
            parent
                .with_downcast::<Artboard, _>(Artboard::audio_engine)
                .flatten()
        }) {
            self.set_audio_engine(Some(engine));
        }
        self.shares_layout_with_host()
            .then(|| self.parent_artboard())
            .flatten()
    }

    fn sync_layout_after_host_attachment(this: &CoreHandle, parent: Option<CoreHandle>) {
        if let Some(parent) = parent {
            // markLayoutDirty can synchronously notify the parent's own host,
            // which reads this same parent instance. Release its owner first.
            Self::mark_layout_dirty_occurrence(&parent, this.clone(), None);
            LayoutComponent::sync_layout_children_occurrence(&parent);
        }
    }

    pub fn set_host_handle(&mut self, host: Option<CoreHandle>) {
        self.set_host(host);
    }

    pub fn host(&self) -> Option<CoreHandle> {
        self.dirty_state.host()
    }

    /// Our layer: whether this artboard is a row of the page's `screens`, a
    /// list on an artboard that clips and has no host of its own
    /// (css_layout/group_opacity.rs).
    pub(crate) fn is_page_row(&self) -> bool {
        self.dirty_state
            .0
            .host
            .borrow()
            .as_ref()
            .is_some_and(|attachment| attachment.page_row)
    }

    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.base.on_added_clean(context);
        if code != StatusCode::Ok {
            return code;
        }
        self.base.base.set_x(0.0);
        self.base.base.set_y(0.0);
        StatusCode::Ok
    }

    pub(crate) fn parent_artboard(&self) -> Option<CoreHandle> {
        self.dirty_state
            .0
            .host
            .borrow()
            .as_ref()
            .and_then(|attachment| attachment.parent_artboard.clone())
    }

    pub(crate) fn host_change_context(&self) -> Option<(u64, Option<CoreHandle>)> {
        self.dirty_state.0.host.borrow().as_ref().map(|attachment| {
            (
                attachment
                    .inactive_change_sequence
                    .get()
                    .max(attachment.own_inactive_change_sequence.get()),
                attachment.parent_artboard.clone(),
            )
        })
    }

    /// Nuxie: marks the changes up to `sequence` as made while this hosted
    /// artboard couldn't run, so its machines don't take them: a row that
    /// slept, or an instance carried from where it couldn't run.
    pub(crate) fn mark_own_inactive_through(&self, sequence: u64) {
        if let Some(attachment) = self.dirty_state.0.host.borrow().as_ref() {
            let own = &attachment.own_inactive_change_sequence;
            own.set(own.get().max(sequence));
        }
    }

    pub fn layout_width(&self) -> f32 {
        self.base.base.layout().width()
    }

    pub fn layout_height(&self) -> f32 {
        self.base.base.layout().height()
    }

    pub fn layout_x(&self) -> f32 {
        self.base.base.layout().left()
    }

    pub fn layout_y(&self) -> f32 {
        self.base.base.layout().top()
    }

    pub fn pivot_origin_x(&self) -> f32 {
        self.origin_x()
    }

    pub fn pivot_origin_y(&self) -> f32 {
        self.origin_y()
    }

    pub fn composed_translation(&self) -> Vec2D {
        self.base.base.layout_translation()
    }

    pub fn origin_offset(&self) -> Vec2D {
        Vec2D::new(
            self.pivot_origin_x() * self.layout_width(),
            self.pivot_origin_y() * self.layout_height(),
        )
    }

    pub fn local_anchor(&self) -> Vec2D {
        Vec2D::default()
    }

    pub fn computed_local_x(&self) -> f32 {
        (self.base.base.layout_translation()
            + self.base.base.base.base.base.base.base.base.transform() * self.local_anchor())
        .x
    }

    pub fn computed_local_y(&self) -> f32 {
        (self.base.base.layout_translation()
            + self.base.base.base.base.base.base.base.base.transform() * self.local_anchor())
        .y
    }

    pub fn computed_world_x(&self) -> f32 {
        (self.base.base.base.base.base.base.world_transform() * self.local_anchor()).x
    }

    pub fn computed_world_y(&self) -> f32 {
        (self.base.base.base.base.base.base.world_transform() * self.local_anchor()).y
    }

    pub fn computed_root_x(&mut self) -> f32 {
        let point = self.base.base.base.base.base.base.world_transform() * self.local_anchor();
        self.root_transform(point).x
    }

    pub fn computed_root_y(&mut self) -> f32 {
        let point = self.base.base.base.base.base.base.world_transform() * self.local_anchor();
        self.root_transform(point).y
    }

    /// The rectangles, with their radii, that this artboard's render paths
    /// are built from (`update_render_path`), in the space its background is
    /// drawn in. A host laying a platform view under one of its clips reads
    /// the pair for the path it clips with (page_player/island.rs).
    pub(crate) fn artboard_clip_shapes(&self) -> ArtboardClipShapes {
        let origin = self.content_origin();
        let background = Aabb::from_ltwh(
            -origin.x,
            -origin.y,
            self.layout_width(),
            self.layout_height(),
        );
        let clip = if self.frame_origin {
            Aabb::new(0.0, 0.0, self.layout_width(), self.layout_height())
        } else {
            background
        };
        // Our layer: a record's overflow clips the artboard's content at its
        // padding box (docs/CSS_LAYOUT.md, 2.1 and 4.2), inside the artboard's
        // own clip, in the space the background is drawn in.
        let css = self.base.base.is_css_mode();
        let css_clip = self.base.base.css_box_geometry().and_then(|geometry| {
            let clips = self.base.base.clipped_axes();
            let padding = geometry.padding.offset(background.left(), background.top());
            crate::css_layout::paint::overflow_clip_shape(padding, geometry.inner, clips)
        });
        // A CSS artboard's background, and its own clip, follow its CSS
        // radii, as a box's do. Its background is its BoxPaint's rectangle
        // when it has one; its clip stays its bounds.
        let rounded = |radii: crate::css_layout::paint::Radii| {
            radii
                .iter()
                .any(|radius| radius.x > 0.0 && radius.y > 0.0)
                .then_some(radii)
        };
        let clip_radii = css
            .then(|| {
                self.base
                    .base
                    .css_box_geometry()
                    .and_then(|geometry| rounded(geometry.radii))
            })
            .flatten();
        let painted = css.then(|| self.base.base.css_paint_geometry()).flatten();
        let local = match painted {
            Some(geometry) => (
                geometry.bounds.offset(background.left(), background.top()),
                rounded(geometry.radii),
            ),
            None => (background, clip_radii),
        };
        let world = if css {
            (
                local.0.offset(
                    clip.left() - background.left(),
                    clip.top() - background.top(),
                ),
                local.1,
            )
        } else {
            (clip, clip_radii)
        };
        let has_box_paint = css && self.base.base.box_paint_size().is_some();
        ArtboardClipShapes {
            background,
            painted,
            local,
            world,
            frame_clip: has_box_paint.then_some((background, clip_radii)),
            css_clip: css.then_some(css_clip),
        }
    }

    pub(crate) fn update_render_path(&mut self) {
        let shapes = self.artboard_clip_shapes();
        let background = shapes.background;
        let css = self.base.base.is_css_mode();
        // A record's BoxBorders and BoxShadows draw the artboard's paints
        // with CSS geometry, in the background's space: its BoxPaint's
        // rectangle when it has one (docs/CSS_LAYOUT.md, 4.2).
        let css_paints = css.then(|| {
            shapes
                .painted
                .as_ref()
                .map(|geometry| {
                    let moved = background.left() != 0.0 || background.top() != 0.0;
                    self.base.base.css_paint_paths(
                        geometry,
                        moved.then(|| {
                            Mat2D::from_translation(Vec2D::new(background.left(), background.top()))
                        }),
                    )
                })
                .unwrap_or_default()
        });
        let mut paths = self.base.base.mutable_render_paths();
        paths.local.rewind();
        paths.world.rewind();
        use crate::mechanical_port::source::shapes::paint::shape_paint_path::ShapePaintPath;
        let add = |path: &mut ShapePaintPath, (bounds, radii): ArtboardClipShape| match radii {
            Some(radii) => {
                let mut raw = RawPath::default();
                crate::css_layout::paint::add_rounded_rect(&mut raw, bounds, radii);
                path.add_path(&raw, None);
            }
            None => path.add_rect(bounds, PathDirection::Clockwise),
        };
        add(&mut paths.local, shapes.local);
        add(&mut paths.world, shapes.world);
        paths.frame_clip = shapes.frame_clip.map(|shape| {
            let mut path = ShapePaintPath::default();
            add(&mut path, shape);
            path
        });
        if let Some(css_paints) = css_paints {
            paths.css_paints = css_paints;
        }
        if let Some(css_clip) = shapes.css_clip {
            paths
                .clip
                .rewind_as(false, nuxie_render_api::FillRule::Clockwise);
            if let Some((rect, radii, _)) = css_clip {
                let mut raw = RawPath::default();
                crate::css_layout::paint::add_rounded_rect(&mut raw, rect, radii);
                paths.clip.add_path(&raw, None);
            }
        }
    }
    /// A CSS artboard's painted area in the space of [`Self::bounds`]
    /// (docs/CSS_LAYOUT.md, 4.5): its BoxPaint's rectangle, or its
    /// background, with its special paths and its paints' outsets, inside
    /// its own clip. None in translated mode.
    pub(crate) fn css_painted_bounds(&self) -> Option<Aabb> {
        let layout = &self.base.base;
        let geometry = layout.css_paint_geometry()?;
        let origin = self.content_origin();
        let background = Aabb::from_ltwh(
            -origin.x,
            -origin.y,
            self.layout_width(),
            self.layout_height(),
        );
        let frame = self.bounds();
        let shift = Mat2D::from_translate(
            frame.left() - background.left(),
            frame.top() - background.top(),
        );
        let mut painted = Aabb::default();
        layout.css_painted_bounds(
            geometry.bounds.offset(background.left(), background.top()),
            &shift,
            &mut painted,
        );
        if self.clip() {
            painted = Aabb::new(
                painted.left().max(frame.left()),
                painted.top().max(frame.top()),
                painted.right().min(frame.right()),
                painted.bottom().min(frame.bottom()),
            );
        }
        Some(painted)
    }
    /// Whether a record's overflow clips this artboard's content.
    pub fn css_clips(&self) -> bool {
        self.base.base.is_css_mode() && self.base.base.clips()
    }

    pub(crate) fn update_after_layout_super_handle(root: &CoreHandle, value: ComponentDirt) {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            if value.contains(ComponentDirt::RENDER_OPACITY) {
                // Nuxie: a CSS slot's frame crossing opacity 1 changes its
                // slot's layer (css_layout/hosted_frame.rs).
                artboard.refresh_css_slot_context();
            }
            if value.contains(ComponentDirt::DRAW_ORDER) {
                artboard.sort_draw_order();
            }
            if value.contains(ComponentDirt::CLIPPING) {
                artboard.clear_redundant_operations();
            }
        });
        if value.contains(ComponentDirt::LAYOUT_STYLE) {
            let cascade_changed = LayoutComponent::cascade_layout_style_from_occurrence(root, root);
            Self::sync_style_changes_with_update_handle(root, cascade_changed);
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.host_transform_marked_dirty = false
        });
    }

    pub fn add_dirty_data_bind(&mut self, data_bind: CoreHandle) {
        self.wake_if_quiet_row();
        let target = data_bind
            .with(|bind| {
                bind.as_data_bind()
                    .expect("DataBind-derived owner")
                    .target()
            })
            .flatten();
        if let Some(target) = target {
            // Keyframe holders are not Components; only graph-owned targets
            // propagate component dirt, matching upstream afda7a16.
            target.with(|target| {
                if let Some(component) = target.as_component() {
                    self.on_component_dirty(component);
                }
            });
        }
        self.data_bind_container.add_dirty_data_bind(data_bind);
    }

    fn host_data_context_consumers_handle(
        root: &CoreHandle,
    ) -> Rc<Vec<crate::source::data_bind::host_data_context_consumer::HostDataContextConsumer>>
    {
        root.with_downcast::<Artboard, _>(|artboard| {
            Rc::clone(&artboard.host_data_context_consumers)
        })
        .expect("live Artboard")
    }

    pub fn update_data_binds_handle(root: &CoreHandle, apply_target_to_source: bool) {
        let hosts = root
            .with_downcast::<Artboard, _>(|artboard| Rc::clone(&artboard.artboard_hosts))
            .expect("live Artboard");
        for host in hosts.iter() {
            if host.is_type_of(NestedArtboard::TYPE_KEY) {
                NestedArtboard::update_data_binds_occurrence(host);
            } else if host
                .is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY)
            {
                crate::source::shapes::paint::paint_image::PaintImage::update_data_binds_occurrence(
                    host,
                );
            } else {
                ArtboardComponentList::update_data_binds_occurrence(host);
            }
        }
        // With nothing persisting, queued or dirty, the root's own container
        // updates nothing, and an Authored owner is notified of nothing.
        if root.with_data_bind_container(
            crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainer::has_update_work,
        ) != Some(false)
        {
            crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainerOwner::Authored(root.clone()).update_data_binds(apply_target_to_source);
        }
        for consumer in Self::host_data_context_consumers_handle(root).iter() {
            consumer.update_hosted_data_binds();
        }
    }

    pub fn advance_data_binds_handle(root: &CoreHandle, elapsed: f32) -> bool {
        // DataBindContainerOwner::Authored's container, read without a copy
        // of the root handle.
        root.data_bind_container()
            .is_some_and(|container| container.advance_data_binds(elapsed))
    }

    fn mark_collapsed_runs_handle(root: &CoreHandle) {
        let order = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.dirty_state.0.collapsed_runs_dirty.set(false);
                artboard.dependency_order.clone()
            })
            .expect("live Artboard dependency order");
        let mut run_end = order.len();
        for (index, component) in order.iter().enumerate().rev() {
            // Match updateComponents' dirt bit, not virtual isCollapsed:
            // display-hidden layouts still participate in updates.
            let collapsed = component
                .with_component(|component| component.dirt().contains(ComponentDirt::COLLAPSED))
                .expect("live dependency Component");
            if !collapsed {
                run_end = index;
                continue;
            }
            let skip = (run_end - index).min(u16::MAX as usize) as u16;
            let previous = component
                .with_component(|component| component.collapsed_run_skip)
                .expect("live dependency Component");
            if previous != skip {
                component.with_component_mut(|component| component.collapsed_run_skip = skip);
            }
        }
    }

    #[cfg(any(test, feature = "testing"))]
    fn verify_collapsed_runs_handle(root: &CoreHandle) {
        let order = root
            .with_downcast::<Artboard, _>(|artboard| artboard.dependency_order.clone())
            .expect("live Artboard dependency order");
        let mut run_end = order.len();
        for (index, component) in order.iter().enumerate().rev() {
            component.with_component(|component| {
                if !component.dirt().contains(ComponentDirt::COLLAPSED) {
                    run_end = index;
                } else {
                    let expected = (run_end - index).min(u16::MAX as usize) as u16;
                    if component.collapsed_run_skip != expected {
                        let artboard_name = root.with(|object| object.as_component().expect("Artboard Component").base.name().to_owned()).expect("live Artboard");
                        eprintln!("Collapsed '{}' at {} in artboard '{}' skips {}, not {}: a collapse change didn't reach collapseChanged()", component.base.name(), index, artboard_name, component.collapsed_run_skip, expected);
                        std::process::abort();
                    }
                }
            }).expect("live dependency Component");
        }
    }

    pub fn update_components_handle(root: &CoreHandle) -> bool {
        // The C++ method requires a live receiver. Retain the Rust runtime
        // handle once (including its final focus cleanup), not a
        // naked Rc, and never retain a RefCell borrow across component updates.
        let runtime_receiver = root.runtime_artboard_instance();
        let Some((dirty, count, dirty_state)) = root.with_downcast::<Artboard, _>(|artboard| {
            (
                artboard.has_component_dirt(),
                artboard.dependency_order.len(),
                artboard.dirty_state.clone(),
            )
        }) else {
            return false;
        };
        if !dirty {
            return false;
        }
        if let Some(graph) = root
            .with_downcast::<Artboard, _>(|artboard| artboard.component_graph.clone())
            .flatten()
        {
            graph.update_components();
            drop(runtime_receiver);
            return true;
        }
        let mut step = 0;
        while step < 100
            && root
                .with_downcast::<Artboard, _>(Artboard::has_component_dirt)
                .unwrap_or(false)
        {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard
                    .dirty_state
                    .0
                    .dirt
                    .set(artboard.dirty_state.0.dirt.get() & !ComponentDirt::COMPONENTS)
            });
            if dirty_state.0.collapsed_runs_dirty.get() {
                Self::mark_collapsed_runs_handle(root);
            } else {
                #[cfg(any(test, feature = "testing"))]
                Self::verify_collapsed_runs_handle(root);
            }
            let mut i = 0;
            while i < count {
                let component = if let Some(receiver) = runtime_receiver.as_ref() {
                    receiver.with_artboard(|instance| {
                        instance.dirty_state.0.depth.set(i as u32);
                        instance.dependency_order[i].clone()
                    })
                } else {
                    root.with_downcast_mut::<Artboard, _>(|artboard| {
                        artboard.dirty_state.0.depth.set(i as u32);
                        artboard.dependency_order[i].clone()
                    })
                    .expect("live Artboard dependency walk")
                };
                let (dirt, skip) = component
                    .with_component(|component| (component.dirt(), component.collapsed_run_skip))
                    .expect("live dependency Component");
                if dirt.contains(ComponentDirt::COLLAPSED) {
                    // A callback can change collapse state during this pass.
                    // Until the next pass remarks the runs, step individually.
                    if !dirty_state.0.collapsed_runs_dirty.get() && skip > 1 {
                        #[cfg(any(test, feature = "testing"))]
                        COLLAPSED_RUN_SKIPS.with(|count| count.set(count.get() + 1));
                        i += usize::from(skip);
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if !component.update_if_dirty() {
                    i += 1;
                    continue;
                }
                // Read fresh dirt depth after the callback, through the same
                // live runtime receiver already retained for this walk. No
                // receiver borrow is carried across component.update().
                let dirtied_earlier = if let Some(receiver) = runtime_receiver.as_ref() {
                    receiver.with_artboard(|instance| instance.dirty_state.0.depth.get() < i as u32)
                } else {
                    root.with_downcast::<Artboard, _>(|artboard| {
                        artboard.dirty_state.0.depth.get() < i as u32
                    })
                    .unwrap_or(false)
                };
                if dirtied_earlier {
                    break;
                }
                i += 1;
            }
            step += 1;
        }
        true
    }

    pub fn clean_layout(&mut self, layout_component: &CoreHandle) {
        debug_assert!(!self.is_cleaning_dirty_layouts);
        if self.is_cleaning_dirty_layouts {
            eprintln!("Artboard::cleanLayout - trying to remove a dirty layout during clean pass!");
            return;
        }
        self.dirty_layout.remove(layout_component);
        if crate::mechanical_port::source::core::CoreObject::core(self)
            .handle()
            .as_ref()
            == Some(layout_component)
            && let Some(parent) = self.parent_artboard()
        {
            parent.with_downcast_mut::<Artboard, _>(|parent| parent.clean_layout(layout_component));
        }
    }

    fn begin_layout_dirty(&mut self, layout_component: CoreHandle) -> bool {
        self.wake_if_quiet_row();
        debug_assert!(!self.is_cleaning_dirty_layouts);
        if self.is_cleaning_dirty_layouts {
            eprintln!(
                "Artboard::markLayoutDirty - trying to mark a layout dirty during clean pass!"
            );
            return false;
        }
        #[cfg(feature = "tools")]
        if self.dirty_layout.is_empty()
            && let Some(callback) = self.layout_dirty_callback
        {
            callback(self.callback_user_data);
        }
        self.dirty_layout.insert(layout_component);
        true
    }

    pub fn mark_layout_dirty(&mut self, layout_component: CoreHandle) {
        self.mark_layout_dirty_with_host(layout_component, None);
    }

    fn mark_layout_dirty_with_host(
        &mut self,
        layout_component: CoreHandle,
        borrowed_host: Option<&mut dyn ArtboardHost>,
    ) {
        if !self.begin_layout_dirty(layout_component) {
            return;
        }
        if self.is_instance {
            if self.shares_layout_with_host() {
                if let Some(host) = self.host() {
                    let runtime = self.runtime_self.clone();
                    if let Some(borrowed_host) = borrowed_host {
                        assert_eq!(borrowed_host.host_component().as_ref(), Some(&host));
                        borrowed_host.mark_hosting_layout_dirty(runtime);
                    } else {
                        host.with_mut(|host| {
                            if let Some(host) = host.as_artboard_host_mut() {
                                host.mark_hosting_layout_dirty(runtime);
                            }
                        });
                    }
                }
            } else if let Some(borrowed_host) = borrowed_host {
                if let Some(host) = self.begin_host_transform_dirty() {
                    assert_eq!(borrowed_host.host_component().as_ref(), Some(&host));
                    borrowed_host.mark_host_transform_dirty();
                }
            } else {
                self.mark_host_transform_dirty();
            }
        }
        self.add_dirt(ComponentDirt::COMPONENTS, false);
    }

    /// Preserve markLayoutDirty's synchronous host callback without retaining
    /// the child Artboard borrow across it. List setup already owns its host;
    /// that exact owner is passed through rather than borrowing its slot again.
    pub(crate) fn mark_layout_dirty_occurrence(
        root: &CoreHandle,
        layout_component: CoreHandle,
        borrowed_host: Option<&mut dyn ArtboardHost>,
    ) {
        let state = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.begin_layout_dirty(layout_component).then(|| {
                    (
                        artboard.is_instance,
                        artboard.shares_layout_with_host(),
                        artboard.host(),
                        artboard.runtime_self.clone(),
                    )
                })
            })
            .expect("live layout Artboard");
        let Some((is_instance, shares_layout, host, runtime)) = state else {
            return;
        };
        if is_instance {
            if shares_layout {
                if let Some(host) = host {
                    if let Some(borrowed_host) = borrowed_host {
                        assert_eq!(borrowed_host.host_component().as_ref(), Some(&host));
                        borrowed_host.mark_hosting_layout_dirty(runtime);
                    } else {
                        host.with_mut(|host| {
                            host.as_artboard_host_mut()
                                .expect("mounted Artboard host")
                                .mark_hosting_layout_dirty(runtime);
                        });
                    }
                }
            } else {
                let host = root
                    .with_downcast_mut::<Artboard, _>(Artboard::begin_host_transform_dirty)
                    .expect("live layout Artboard");
                if let Some(host) = host {
                    if let Some(borrowed_host) = borrowed_host {
                        assert_eq!(borrowed_host.host_component().as_ref(), Some(&host));
                        borrowed_host.mark_host_transform_dirty();
                    } else {
                        host.with_mut(|host| {
                            host.as_artboard_host_mut()
                                .expect("mounted Artboard host")
                                .mark_host_transform_dirty();
                        });
                    }
                }
            }
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.add_dirt(ComponentDirt::COMPONENTS, false)
        });
    }

    fn begin_host_transform_dirty(&mut self) -> Option<CoreHandle> {
        self.wake_if_quiet_row();
        #[cfg(feature = "tools")]
        if !self.host_transform_marked_dirty
            && let Some(callback) = self.transform_dirty_callback
        {
            callback(self.callback_user_data);
        }
        self.host_transform_marked_dirty = true;
        self.host()
    }

    pub fn mark_host_transform_dirty(&mut self) {
        if let Some(host) = self.begin_host_transform_dirty() {
            host.with_mut(|host| {
                if let Some(host) = host.as_artboard_host_mut() {
                    host.mark_host_transform_dirty();
                }
            });
        }
    }

    /// The one solve and commit of an artboard's layout. Our layer
    /// (UNIV-7710, UNIV-7799, UNIV-8157): an artboard mounted in a leaving box
    /// solves and commits nothing for as long as the box leaves, so its boxes
    /// keep the frames they are drawn at (docs/CSS_LAYOUT.md 4.6); its styles
    /// still sync. After the main solve, any outermost leaving root of this
    /// artboard or of a hosted artboard joined into its layout whose subtree
    /// had a layout change is laid out on its own at its frozen position and
    /// its bounds committed immediately.
    pub fn sync_style_changes_with_update_handle(root: &CoreHandle, force_update: bool) {
        let mut dirty_leaving = Vec::new();
        let main_updated = Self::sync_dirty_layouts_into(root, None, true, &mut dirty_leaving);
        let can_solve = (force_update
            || root
                .with_downcast::<Artboard, _>(Artboard::updates_own_layout)
                .unwrap_or(false))
            && !LayoutComponent::is_within_leaving_or_sleeping(root);
        if !can_solve {
            return;
        }
        if main_updated {
            // This is the translated Artboard::calculateLayout entry, before
            // calculateLayoutInternal delegates to the approved Taffy backend.
            #[cfg(any(test, feature = "test-support"))]
            LAYOUT_PASS_COUNT.with(|count| count.set(count.get().wrapping_add(1)));
            LayoutComponent::calculate_layout_occurrence(root, f32::NAN, f32::NAN);
            LayoutComponent::update_layout_bounds_occurrence(root, true);
        }
        if !dirty_leaving.is_empty() {
            Self::layout_dirty_leaving_roots_handle(&dirty_leaving);
        }
    }

    /// Our layer (UNIV-7799, UNIV-8157): after the main solve, lay out each
    /// outermost leaving root whose subtree had a layout change on its own at
    /// its frozen origin and parent content-box available space, then commit
    /// its subtree's bounds without layout-transition interpolation. Each
    /// artboard joined into the shared layout is queried through its own exit
    /// index.
    fn layout_dirty_leaving_roots_handle(dirty_leaving: &[(CoreHandle, HashSet<CoreHandle>)]) {
        for (owner_artboard, dirty_set) in dirty_leaving {
            let roots = owner_artboard
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard
                        .command_tree
                        .as_ref()
                        .map(|tree| tree.leaving_layout_roots(dirty_set))
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            for (leaving_root, layout_state) in roots {
                #[cfg(any(test, feature = "test-support"))]
                LAYOUT_PASS_COUNT.with(|count| count.set(count.get().wrapping_add(1)));
                LayoutComponent::calculate_leaving_layout_occurrence(&leaving_root, layout_state);
                LayoutComponent::update_layout_bounds_occurrence(&leaving_root, false);
            }
        }
    }

    pub fn sync_style_changes_handle(root: &CoreHandle) -> bool {
        Self::sync_style_changes_with_parent_style_handle(root, None)
    }

    pub(crate) fn sync_style_changes_with_parent_style_handle(
        root: &CoreHandle,
        parent_style: Option<&LayoutParentStyleSnapshot>,
    ) -> bool {
        let mut ignored = Vec::new();
        Self::sync_dirty_layouts_into(root, parent_style, false, &mut ignored)
    }

    /// Sync dirty layout styles on `root` and any hosted artboard joined into
    /// its layout (`!updates_own_layout`). When `collect_leaving` is true,
    /// partitions dirty entries per artboard so leaving subtrees do not force
    /// a main solve and carries each joined artboard's dirty outermost leaving
    /// roots up to the solving artboard. When `collect_leaving` is false
    /// (style-sync-only callers), leaving entries are kept in `dirty_layout`
    /// so the solving pass still runs them.
    fn sync_dirty_layouts_into(
        root: &CoreHandle,
        parent_style: Option<&LayoutParentStyleSnapshot>,
        collect_leaving: bool,
        out_leaving: &mut Vec<(CoreHandle, HashSet<CoreHandle>)>,
    ) -> bool {
        use crate::mechanical_port::source::layout_component::LeavingMembership;
        let dirty = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                if artboard.dirty_layout.is_empty() {
                    return Vec::new();
                }
                artboard.is_cleaning_dirty_layouts = true;
                artboard.dirty_layout.iter().cloned().collect::<Vec<_>>()
            })
            .expect("live Artboard style pass");
        if dirty.is_empty() {
            return false;
        }
        let own_exits = Self::has_exits_handle(root);
        let own_sleeping = Self::has_sleeping_handle(root);
        let mut main_updated = false;
        let mut own_leaving = HashSet::new();
        let mut deferred_leaving = Vec::new();
        for layout in dirty {
            if &layout == root {
                LayoutComponent::sync_style_with_parent_style_occurrence(root, parent_style);
                main_updated = true;
                continue;
            }
            if !layout.is_alive() {
                continue;
            }
            if let Some(updates_own) =
                layout.with_downcast::<Artboard, _>(Artboard::updates_own_layout)
            {
                if !updates_own {
                    let mut child_leaving = Vec::new();
                    let child_main_updated = Self::sync_dirty_layouts_into(
                        &layout,
                        parent_style,
                        collect_leaving,
                        &mut child_leaving,
                    );
                    if own_sleeping && LayoutComponent::is_within_sleeping_in_artboard(&layout) {
                        continue;
                    }
                    if !collect_leaving
                        && layout
                            .with_downcast::<Artboard, _>(|ab| !ab.dirty_layout.is_empty())
                            .unwrap_or(false)
                    {
                        deferred_leaving.push(layout.clone());
                    }
                    if own_exits {
                        match LayoutComponent::leaving_membership_in_artboard(&layout, root) {
                            LeavingMembership::NotLeaving => {
                                main_updated |= child_main_updated;
                                if collect_leaving {
                                    out_leaving.extend(child_leaving);
                                }
                            }
                            LeavingMembership::Outermost(leaving_root) => {
                                if child_main_updated {
                                    if collect_leaving {
                                        own_leaving.insert(leaving_root);
                                    } else {
                                        deferred_leaving.push(layout);
                                    }
                                }
                            }
                            LeavingMembership::NestedLeaving => {}
                        }
                    } else {
                        main_updated |= child_main_updated;
                        if collect_leaving {
                            out_leaving.extend(child_leaving);
                        }
                    }
                    continue;
                }
            } else {
                LayoutComponent::sync_style_with_parent_style_occurrence(&layout, parent_style);
            }
            if own_sleeping && LayoutComponent::is_within_sleeping_in_artboard(&layout) {
                continue;
            }
            if own_exits {
                match LayoutComponent::leaving_membership_in_artboard(&layout, root) {
                    LeavingMembership::NotLeaving => main_updated = true,
                    LeavingMembership::Outermost(leaving_root) => {
                        if collect_leaving {
                            own_leaving.insert(leaving_root);
                        } else {
                            deferred_leaving.push(layout);
                        }
                    }
                    LeavingMembership::NestedLeaving => {}
                }
            } else {
                main_updated = true;
            }
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.dirty_layout.clear();
            for layout in deferred_leaving {
                artboard.dirty_layout.insert(layout);
            }
            artboard.is_cleaning_dirty_layouts = false;
        });
        if !own_leaving.is_empty() {
            out_leaving.push((root.clone(), own_leaving));
        }
        main_updated
    }

    #[cfg(feature = "tools")]
    fn for_each_hosted_handle(
        root: &CoreHandle,
        mut visit: impl FnMut(RuntimeArtboardInstanceHandle),
    ) {
        let hosts = root
            .with_downcast::<Artboard, _>(|artboard| Rc::clone(&artboard.artboard_hosts))
            .expect("live Artboard");
        for host in hosts.iter() {
            let mut index = 0;
            while index
                < host
                    .with(|owner| {
                        owner
                            .as_artboard_host()
                            .expect("ArtboardHost")
                            .artboard_count()
                    })
                    .expect("live ArtboardHost")
            {
                let instance = host
                    .with(|owner| {
                        owner
                            .as_artboard_host()
                            .expect("ArtboardHost")
                            .artboard_instance(index as i32)
                    })
                    .flatten();
                if let Some(instance) = instance {
                    // Release the host borrow before updating its hosted artboard.
                    visit(instance);
                }
                index += 1;
            }
        }
    }

    #[cfg(feature = "tools")]
    fn image_reveal_settle_pass(root: &CoreHandle) {
        IMAGE_REVEAL_SETTLE_PASSES.with(|count| count.set(count.get() + 1));
        Self::update_pass_handle(root, true);
    }

    #[cfg(feature = "tools")]
    fn settle_images_bottom_up(root: &CoreHandle) {
        Self::for_each_hosted_handle(root, |hosted| {
            Self::settle_images_bottom_up(&hosted.core_handle());
        });
        Self::image_reveal_settle_pass(root);
    }

    #[cfg(feature = "tools")]
    fn flush_image_hosts_top_down(root: &CoreHandle) {
        Self::for_each_hosted_handle(root, |hosted| {
            Self::image_reveal_settle_pass(&hosted.core_handle());
            Self::flush_image_hosts_top_down(&hosted.core_handle());
        });
    }

    #[cfg(feature = "tools")]
    pub fn settle_after_image_reveal_handle(root: &CoreHandle) {
        Self::settle_images_bottom_up(root);
        Self::flush_image_hosts_top_down(root);
    }

    #[cfg(feature = "tools")]
    pub fn settle_passes_for_testing() -> usize {
        IMAGE_REVEAL_SETTLE_PASSES.with(Cell::get)
    }

    #[cfg(feature = "tools")]
    pub fn reset_settle_passes_for_testing() {
        IMAGE_REVEAL_SETTLE_PASSES.with(|count| count.set(0));
    }

    #[cfg(feature = "tools")]
    pub fn settle_if_images_revealed_handle(root: &CoreHandle) {
        let generation = nuxie_render_api::render_image_reveal_generation();
        let settle = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                if artboard.has_updated && artboard.seen_image_reveal_generation != generation {
                    artboard.seen_image_reveal_generation = generation;
                    true
                } else {
                    false
                }
            })
            .expect("live Artboard");
        if settle {
            Self::settle_after_image_reveal_handle(root);
        }
    }

    pub fn update_pass_handle(root: &CoreHandle, _is_root: bool) -> bool {
        #[cfg(feature = "tools")]
        root.with_downcast_mut::<Artboard, _>(|artboard| artboard.has_updated = true);
        #[cfg(feature = "test-support")]
        crate::hosted_scene::record_walk(crate::hosted_scene::Walk::Layout);
        Self::update_data_binds_handle(root, true);
        Self::sync_style_changes_with_update_handle(root, false);
        let (before, joysticks) = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.host_transform_marked_dirty = false;
                let before = artboard.joysticks_apply_before_update;
                let joysticks =
                    (!artboard.joysticks.empty()).then(|| artboard.joysticks.view().to_vec());
                (before, joysticks)
            })
            .expect("live Artboard update pass");
        // Joystick animations resolve their targets through the runtime
        // instance the root names, as state machine animations do.
        let runtime_instance = joysticks
            .as_ref()
            .and_then(|_| root.runtime_artboard_instance());
        let mut joystick_state = joysticks.map(|joysticks| {
            let arena = root
                .retain_arena()
                .expect("live Artboard update pass retains its object arena");
            (
                joysticks,
                RuntimeArtboardObjectContext {
                    arena,
                    root: root.clone(),
                    instance: runtime_instance.as_ref(),
                },
            )
        });
        if before && let Some((joysticks, context)) = joystick_state.as_mut() {
            for joystick in joysticks {
                joystick.with_downcast::<Joystick, _>(|joystick| joystick.apply(context));
            }
        }
        let mut did_update = Self::update_components_handle(root);
        if !before {
            if let Some((joysticks, context)) = joystick_state.as_mut() {
                for joystick in joysticks {
                    if !joystick
                        .with_downcast::<Joystick, _>(Joystick::can_apply_before_update)
                        .unwrap_or(false)
                    {
                        Self::update_data_binds_handle(root, true);
                        did_update |= Self::update_components_handle(root);
                    }
                    joystick.with_downcast::<Joystick, _>(|joystick| joystick.apply(context));
                }
            }
            Self::update_data_binds_handle(root, true);
            did_update |= Self::update_components_handle(root);
        }
        if did_update {
            Self::update_data_binds_handle(root, true);
        }
        did_update
    }

    pub fn advance_internal_handle(
        root: &CoreHandle,
        elapsed_seconds: f32,
        flags: AdvanceFlags,
    ) -> bool {
        #[cfg(feature = "test-support")]
        if flags.contains(AdvanceFlags::NEW_FRAME) {
            crate::hosted_scene::record_walk(crate::hosted_scene::Walk::Advance);
        }
        // The advancing component array is fixed once the artboard
        // initializes, so one snapshot serves the whole pass.
        let advancing = root
            .with_downcast::<Artboard, _>(|artboard| {
                if flags.contains(AdvanceFlags::NEW_FRAME) {
                    artboard
                        .frames_advanced
                        .set(artboard.frames_advanced.get() + 1);
                }
                Rc::clone(&artboard.advancing_components)
            })
            .expect("live Artboard advance");
        // Our layer (UNIV-7604): motions played by command advance and
        // apply first, as a file's animations apply before the components.
        let mut did_update = Self::advance_motions_handle(root, elapsed_seconds, flags);
        for component in advancing.iter() {
            did_update |= component.advance(elapsed_seconds, flags);
        }
        did_update |= Self::advance_data_binds_handle(root, elapsed_seconds);
        // Our layer (UNIV-7710): an exit that ended drops its element here,
        // right after the advance, as one batch of the engine's own.
        let did_update = Self::drop_ended_exits(root) | did_update;
        // Our layer (UNIV-7604): follow links sample their sources after
        // advancing components (scroll physics) and before the update pass.
        Self::advance_follows_handle(root);
        did_update
    }

    /// Our layer (UNIV-7604): resolve scene-file `AnimationFollow` records on
    /// CSS-mode instances. Non-CSS instances keep the records and do nothing.
    fn init_follow_links_handle(root: &CoreHandle) {
        let Some(records) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (artboard.is_instance
                    && artboard.base.base.is_css_mode()
                    && !artboard.animation_follows.is_empty())
                .then(|| artboard.animation_follows.clone())
            })
            .flatten()
        else {
            return;
        };
        let Some(instance_handle) = root.runtime_artboard_instance() else {
            return;
        };
        let weak = instance_handle.downgrade();
        let mut links = Vec::with_capacity(records.len());
        for record in records {
            let Some(animation_id) = record
                .with_downcast::<crate::animation_follow::AnimationFollow, _>(|follow| {
                    follow.animation_id()
                })
            else {
                continue;
            };
            let Some(animation) = root
                .with_downcast::<Artboard, _>(|artboard| {
                    usize::try_from(animation_id)
                        .ok()
                        .and_then(|index| artboard.animation_handle_at(index))
                })
                .flatten()
            else {
                continue;
            };
            let animation_instance = LinearAnimationInstance::new(animation, weak.clone(), 1.0);
            links.push(Rc::new(crate::animation_follow::SceneFollowLink {
                record,
                instance: RefCell::new(animation_instance),
            }));
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.follow_links = links;
        });
    }

    /// Our layer (UNIV-7604): seek and apply all awake follow links after
    /// advancing components and before the update pass.
    fn advance_follows_handle(root: &CoreHandle) {
        let scene_links = root
            .with_downcast::<Artboard, _>(|artboard| {
                if artboard.follow_links.is_empty() {
                    None
                } else {
                    Some(artboard.follow_links.clone())
                }
            })
            .flatten();
        if let Some(links) = scene_links {
            for link in &links {
                if !link.record.is_alive() {
                    continue;
                }
                let source = link
                    .record
                    .with_downcast::<crate::animation_follow::AnimationFollow, _>(|follow| {
                        follow.source_id()
                    })
                    .and_then(|source_id| {
                        root.with_downcast::<Artboard, _>(|artboard| {
                            artboard
                                .resolve_handle(source_id)
                                .filter(crate::animation_follow::is_follow_source)
                        })
                        .flatten()
                    });
                if let Ok(mut instance) = link.instance.try_borrow_mut() {
                    crate::animation_follow::seek_and_apply_follow(
                        &mut instance,
                        &link.record,
                        source.as_ref(),
                    );
                }
            }
        }
        Self::advance_command_follows_handle(root);
    }

    /// Kept as upstream's public no-op: nothing is consumed at frame end.
    pub fn reset(&mut self) {}

    pub fn reset_handle(_root: &CoreHandle) {}

    pub fn advance_handle(root: &CoreHandle, elapsed_seconds: f32, flags: AdvanceFlags) -> bool {
        Self::poll_async_work_handle(root);
        let advancing_flags = AdvanceFlags(flags.0 | AdvanceFlags::IS_ROOT.0);
        let mut did_update = Self::advance_internal_handle(root, elapsed_seconds, advancing_flags);
        if Self::update_pass_handle(root, true) {
            did_update = true;
        }
        did_update
            || root
                .with_downcast::<Artboard, _>(Artboard::has_component_dirt)
                .unwrap_or(false)
    }

    /// Our layer (UNIV-7710, UNIV-8172): whether any box of this artboard
    /// instance is currently leaving.
    pub(crate) fn has_exits(&self) -> bool {
        self.command_tree
            .as_ref()
            .is_some_and(|tree| tree.has_exits())
    }

    /// Our layer (UNIV-7604, stage 8): whether any box of this artboard
    /// instance is currently sleeping.
    pub(crate) fn has_sleeping(&self) -> bool {
        self.command_tree
            .as_ref()
            .is_some_and(|tree| tree.has_sleeping())
    }

    /// Our layer (UNIV-7604, stage 8): whether any box of `root` is currently
    /// sleeping.
    pub(crate) fn has_sleeping_handle(root: &CoreHandle) -> bool {
        root.with_downcast::<Artboard, _>(Artboard::has_sleeping)
            .unwrap_or(false)
    }

    pub fn hit_test(&mut self, info: &mut HitInfo, transform: &Mat2D) -> Option<CoreHandle> {
        let mut matrix = *transform;
        if self.frame_origin {
            matrix *= Mat2D::from_translation(self.content_origin());
        }
        if self.has_self_transform() {
            matrix *= self.self_transform();
        }
        let mut last = self.first_drawable.clone();
        while let Some(previous) = last
            .as_ref()
            .and_then(|drawable| drawable.with(Drawable::prev_drawable))
            .flatten()
        {
            last = Some(previous);
        }
        // Our layer (UNIV-7710, stage 8): a leaving or sleeping element takes
        // no presses, nor anything it mounts: the walk skips a host in it, so
        // it never enters that host's artboard.
        let excluded = self.has_exits() || self.has_sleeping();
        let mut drawable = last;
        while let Some(current) = drawable {
            let skip = excluded
                && LayoutComponent::drawable_is_within_leaving_or_sleeping_in_artboard(&current);
            if !current.is_hidden() && !skip {
                if let Some(core) = current.hit_test(info, &matrix) {
                    return Some(core);
                }
            }
            drawable = current.with(Drawable::next_drawable).flatten();
        }
        None
    }

    pub fn hit_test_handle(&mut self, info: &mut HitInfo, transform: &Mat2D) -> Option<CoreHandle> {
        self.hit_test(info, transform)
    }

    pub fn root_transform(&mut self, point: Vec2D) -> Vec2D {
        if let Some(host) = self.host() {
            let local = if self.has_self_transform() {
                self.self_transform() * point
            } else {
                point
            };
            let runtime = self.runtime_self.clone();
            if let Some(transformed) = host
                .with(|host| {
                    host.as_artboard_host()
                        .map(|host| host.host_transform_point(&local, runtime))
                })
                .flatten()
            {
                return transformed;
            }
        }
        #[cfg(feature = "tools")]
        if let Some(callback) = self.root_transform_callback {
            let local = if self.has_self_transform() {
                self.self_transform() * point
            } else {
                point
            };
            return Vec2D::new(
                callback(self.callback_user_data, local.x, local.y, true),
                callback(self.callback_user_data, local.x, local.y, false),
            );
        }
        point
    }

    pub fn root_to_local(&mut self, position: Vec2D) -> Option<Vec2D> {
        let origin = self.root_transform(Vec2D::new(0.0, 0.0));
        let x = self.root_transform(Vec2D::new(1.0, 0.0)) - origin;
        let y = self.root_transform(Vec2D::new(0.0, 1.0)) - origin;
        let to_root = Mat2D::new(x.x, x.y, y.x, y.y, origin.x, origin.y);
        let mut to_local = Mat2D::default();
        to_root.invert(&mut to_local).then(|| to_local * position)
    }

    pub fn is_root(&self) -> bool {
        if self.host().is_some() {
            return false;
        }
        #[cfg(feature = "tools")]
        if self.root_transform_callback.is_some() {
            return false;
        }
        true
    }

    /// Project semantic geometry through the transforms used by drawing.
    /// The legacy root_transform contract omits frame origins and list scaling.
    pub(crate) fn semantic_root_transform(&mut self, point: Vec2D) -> Vec2D {
        let mut local = if self.has_self_transform() {
            self.self_transform() * point
        } else {
            point
        };
        if self.frame_origin {
            local += self.content_origin();
        }
        if let Some(host) = self.host() {
            let runtime = self.runtime_self.clone();
            let mapped = host.with(|object| {
                let host = object.as_artboard_host()?;
                let transform = if let Some(list) = object.as_any().downcast_ref::<crate::mechanical_port::source::artboard_component_list::ArtboardComponentList>() {
                    list.draw_transform_for_artboard(runtime)?
                } else {
                    host.world_transform_for_artboard(runtime)
                };
                Some((transform * local, host.parent_artboard()))
            }).flatten();
            if let Some((point, parent)) = mapped {
                return parent
                    .and_then(|parent| {
                        parent.with_downcast_mut::<Artboard, _>(|parent| {
                            parent.semantic_root_transform(point)
                        })
                    })
                    .unwrap_or(point);
            }
        }
        #[cfg(feature = "tools")]
        if let Some(callback) = self.root_transform_callback {
            return Vec2D::new(
                callback(self.callback_user_data, local.x, local.y, true),
                callback(self.callback_user_data, local.x, local.y, false),
            );
        }
        local
    }

    /// Nuxie: `semantic_root_transform` as one matrix, composed level by
    /// level. A reader that needs the matrix multiplies by it rather than
    /// subtracting mapped points, which loses f32 digits in proportion to
    /// how far the points are from the page's origin. None where the root is
    /// mapped by a host callback, which has no matrix.
    pub(crate) fn semantic_root_matrix(&mut self) -> Option<Mat2D> {
        let mut local = if self.has_self_transform() {
            self.self_transform()
        } else {
            Mat2D::identity()
        };
        if self.frame_origin {
            local = Mat2D::from_translation(self.content_origin()) * local;
        }
        if let Some(host) = self.host() {
            let runtime = self.runtime_self.clone();
            let mapped = host.with(|object| {
                let host = object.as_artboard_host()?;
                let transform = if let Some(list) = object.as_any().downcast_ref::<crate::mechanical_port::source::artboard_component_list::ArtboardComponentList>() {
                    list.draw_transform_for_artboard(runtime)?
                } else {
                    host.world_transform_for_artboard(runtime)
                };
                Some((transform * local, host.parent_artboard()))
            }).flatten();
            if let Some((matrix, parent)) = mapped {
                let Some(parent) = parent else {
                    return Some(matrix);
                };
                return match parent.with_downcast_mut::<Artboard, _>(Artboard::semantic_root_matrix)
                {
                    Some(root) => root.map(|root| root * matrix),
                    None => Some(matrix),
                };
            }
        }
        #[cfg(feature = "tools")]
        if self.root_transform_callback.is_some() {
            return None;
        }
        Some(local)
    }

    pub fn hit_test_point(
        &mut self,
        position: &Vec2D,
        skip_on_unclipped: bool,
        is_primary_hit: bool,
    ) -> bool {
        if self.host().is_some() && self.is_instance {
            let host = self.host().unwrap();
            let runtime = self.runtime_self.clone();
            let hit = if host
                .with(|host| host.as_nested_artboard().is_some())
                .unwrap_or(false)
            {
                crate::source::nested_artboard::NestedArtboard::hit_test_host_handle(
                    &host,
                    position,
                    skip_on_unclipped,
                    self.bounds(),
                    if self.has_self_transform() {
                        Some(self.self_transform())
                    } else {
                        None
                    },
                )
            } else {
                host.with_mut(|host| {
                    host.as_artboard_host_mut().is_some_and(|host| {
                        host.hit_test_host(position, skip_on_unclipped, runtime)
                    })
                })
                .unwrap_or(false)
            };
            if !hit {
                return false;
            }
        }
        #[cfg(feature = "tools")]
        if let Some(callback) = self.test_bounds_callback {
            if callback(
                self.callback_user_data,
                position.x,
                position.y,
                skip_on_unclipped,
            ) == 0
            {
                return false;
            }
        }
        let origin = self.content_origin();
        self.base.base.hit_test_point_with_origin(
            position,
            skip_on_unclipped,
            is_primary_hit,
            Some(origin),
        )
    }

    pub fn draw_handle(root: &CoreHandle, renderer: &mut Renderer) {
        let _runtime_receiver = root.runtime_artboard_instance();
        nuxie_render_api::increment_artboard_draw_frame_id();
        // A standalone/root artboard is never cached as a bitmap: it is
        // already the top-level render target, and a host can skip drawing
        // entirely via did_change(). Only nested/instanced draws (which reach
        // draw_internal directly) participate in cache-as-bitmap.
        Self::draw_content_handle(root, renderer);
    }

    pub fn draw_internal_handle(root: &CoreHandle, renderer: &mut Renderer) {
        Self::draw_internal_with_visitor_handle(root, renderer, None, None);
    }

    pub fn draw_visitor_file_handle(root: &CoreHandle) -> Option<RuntimeFileHandle> {
        root.with_downcast::<Artboard, _>(|a| {
            a.draw_visitor_file
                .as_ref()
                .and_then(RuntimeFileWeakHandle::upgrade)
                .or_else(|| a.artboard_file().and_then(|f| f.upgrade()))
        })
        .flatten()
    }

    pub fn draw_hosted_handle(
        host: &CoreHandle,
        hosted: &CoreHandle,
        renderer: &mut Renderer,
        bypass_cache: bool,
    ) {
        let mut visitor = host
            .with_downcast::<Artboard, _>(|a| a.draw_visitor.clone())
            .flatten();
        if visitor.is_some() {
            let file = Self::draw_visitor_file_handle(host);
            let hosted_file = hosted
                .with_downcast::<Artboard, _>(|a| a.artboard_file().and_then(|f| f.upgrade()))
                .flatten();
            if hosted_file
                .as_ref()
                .is_some_and(|hosted| !file.as_ref().is_some_and(|file| hosted.ptr_eq(file)))
            {
                visitor = None;
            }
            hosted.with_downcast_mut::<Artboard, _>(|a| {
                a.draw_visitor_file = file.as_ref().map(RuntimeFileHandle::downgrade)
            });
        }
        let plain = visitor.is_none() && !bypass_cache;
        crate::css_layout::group_opacity::draw_hosted(hosted, renderer, plain, |renderer| {
            if bypass_cache {
                Self::draw_content_with_visitor_handle(hosted, renderer, visitor);
            } else {
                Self::draw_internal_with_visitor_handle(hosted, renderer, visitor, None);
            }
        });
    }

    pub fn draw_modulated_handle(
        root: &CoreHandle,
        renderer: &mut Renderer,
        property_key: u32,
        keys_file: Option<RuntimeFileHandle>,
    ) {
        use crate::mechanical_port::source::{
            generated::{
                custom_property_color_base::CustomPropertyColorBase,
                custom_property_number_base::CustomPropertyNumberBase,
            },
            shapes::paint::color::*,
        };
        let level = Rc::new(Cell::new([1.0f32; 4]));
        let visitor: RuntimeDrawVisitor = Rc::new(move |drawable, renderer| {
            let own = Drawable::custom_property_handle(drawable, property_key).and_then(|p| {
                if p.is_type_of(CustomPropertyNumberBase::TYPE_KEY) {
                    let value = crate::mechanical_port::source::math::math_types::clamp(
                        CoreRegistry::get_double_handle(
                            &p,
                            CustomPropertyNumberBase::PROPERTY_VALUE_PROPERTY_KEY.into(),
                        )
                        .unwrap(),
                        0.0,
                        1.0,
                    );
                    Some([1.0, value, value, value])
                } else if p.is_type_of(CustomPropertyColorBase::TYPE_KEY) {
                    let color = CoreRegistry::get_color_handle(
                        &p,
                        CustomPropertyColorBase::PROPERTY_VALUE_PROPERTY_KEY.into(),
                    )
                    .unwrap() as u32;
                    Some([
                        color_opacity(color),
                        color_red(color) as f32 / 255.0,
                        color_green(color) as f32 / 255.0,
                        color_blue(color) as f32 / 255.0,
                    ])
                } else {
                    None
                }
            });
            let Some(own) = own else {
                Drawable::draw_handle(drawable, renderer);
                return;
            };
            let outer = level.get();
            let combined = std::array::from_fn(|i| outer[i] * own[i]);
            level.set(combined);
            let channels: [i32; 4] = combined.map(|v| (v * 255.0).round() as i32);
            renderer.modulate_color(
                color_argb(channels[0], channels[1], channels[2], channels[3]),
                true,
            );
            Drawable::draw_handle(drawable, renderer);
            level.set(outer);
        });
        Self::draw_internal_with_visitor_handle(root, renderer, Some(visitor), keys_file);
    }

    pub fn draw_internal_with_visitor_handle(
        root: &CoreHandle,
        renderer: &mut Renderer,
        visitor: Option<RuntimeDrawVisitor>,
        keys_file: Option<RuntimeFileHandle>,
    ) {
        if let Some(file) = keys_file {
            root.with_downcast_mut::<Artboard, _>(|a| a.draw_visitor_file = Some(file.downgrade()));
        }
        // Our layer: a Screen with lifts draws past its cache for the step
        // (css_layout/lift.rs).
        let has_cache = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.bitmap_cache.is_some() && artboard.lifts.borrow().is_empty()
            })
            .unwrap_or(false);
        if visitor.is_none() && has_cache && Self::draw_cached_as_bitmap_handle(root, renderer) {
            return;
        }
        Self::draw_content_with_visitor_handle(root, renderer, visitor);
    }

    /// The actual vector-drawing body of draw_internal. Split out so the
    /// cache-as-bitmap hook can rasterize into an offscreen canvas without
    /// re-entering the hook, and so the standalone-root draw() path can bypass
    /// caching entirely.
    pub fn draw_content_handle(root: &CoreHandle, renderer: &mut Renderer) {
        Self::draw_content_with_visitor_handle(root, renderer, None);
    }

    /// `root.with_downcast::<Artboard, _>(f)`, read through the runtime
    /// instance already retained for `root` when there is one: the same
    /// artboard, without leasing its slot and upgrading the instance again.
    fn with_root<R>(
        root: &CoreHandle,
        receiver: Option<&RuntimeArtboardInstanceHandle>,
        f: impl FnOnce(&Artboard) -> R,
    ) -> Option<R> {
        match receiver {
            Some(receiver) => Some(receiver.with_artboard(|instance| f(&instance.base))),
            None => root.with_downcast::<Artboard, _>(f),
        }
    }

    /// with_root for `root.with_downcast_mut::<Artboard, _>(f)`.
    fn with_root_mut<R>(
        root: &CoreHandle,
        receiver: Option<&RuntimeArtboardInstanceHandle>,
        f: impl FnOnce(&mut Artboard) -> R,
    ) -> Option<R> {
        match receiver {
            Some(receiver) => Some(receiver.with_artboard_mut(|instance| f(&mut instance.base))),
            None => root.with_downcast_mut::<Artboard, _>(f),
        }
    }

    pub fn draw_content_with_visitor_handle(
        root: &CoreHandle,
        renderer: &mut Renderer,
        visitor: Option<RuntimeDrawVisitor>,
    ) {
        #[cfg(feature = "test-support")]
        crate::hosted_scene::record_walk(crate::hosted_scene::Walk::Draw);
        let runtime_receiver = root.runtime_artboard_instance();
        let receiver = runtime_receiver.as_ref();
        // Our layer: a Screen's draw sets which of its draws this is
        // (css_layout/group_opacity.rs).
        let Some((visible, pass)) = Self::with_root(root, receiver, |artboard| {
            artboard.dirty_state.0.did_change.set(false);
            (artboard.draws_content(), artboard.screen_pass.take())
        }) else {
            return;
        };
        if !visible {
            return;
        }
        let previous = Self::with_root_mut(root, receiver, |a| {
            std::mem::replace(&mut a.draw_visitor, visitor.clone())
        })
        .flatten();
        let _scope = DrawVisitorScope {
            artboard: root.clone(),
            previous,
        };
        let Some((has_self, save)) = Self::with_root(root, receiver, |artboard| {
            let has_self = artboard.has_self_transform() && !artboard.skip_self_transform;
            (
                has_self,
                artboard.clip() || artboard.frame_origin || has_self || artboard.css_clips(),
            )
        }) else {
            return;
        };
        if save {
            renderer.save();
        }
        // C++ reads each property after the preceding renderer callback.
        let frame_transform = Self::with_root(root, receiver, |artboard| {
            artboard
                .frame_origin
                .then(|| Mat2D::from_translation(artboard.content_origin()))
        })
        .flatten();
        if let Some(transform) = frame_transform {
            renderer.transform(nuxie_render_api::Mat2D(*transform.values()));
        }
        if has_self {
            if let Some(transform) = Self::with_root(root, receiver, Artboard::self_transform) {
                renderer.transform(nuxie_render_api::Mat2D(*transform.values()));
            }
        }
        let clipping = Self::with_root_mut(root, receiver, |artboard| {
            if !artboard.clip() {
                return None;
            }
            drop(artboard.base.base.mutable_render_paths());
            Some((
                artboard.base.base.render_paths_handle().unwrap(),
                artboard.factory().expect("Artboard renderer factory"),
            ))
        })
        .flatten();
        if let Some((paths, factory)) = clipping {
            // A BoxPaint moves the background, not the artboard's clip.
            let mut paths = paths.borrow_mut();
            let paths = &mut *paths;
            let clip = paths.frame_clip.as_mut().unwrap_or(&mut paths.local);
            renderer.clip_path(clip.render_path(&factory));
        }
        // Our layer: a Screen's draw leaves its own paints out or puts them
        // under its fade (css_layout/group_opacity.rs).
        let own_paints = pass.as_ref().map_or(
            Some(1.0),
            crate::css_layout::group_opacity::ScreenPass::own_paints,
        );
        let own_scope = own_paints.filter(|scope| *scope < 1.0);
        if let Some(scope) = own_scope {
            renderer.save();
            renderer.modulate_opacity(scope);
        }
        let mut paint_index = 0;
        loop {
            if own_paints.is_none() {
                break;
            }
            let paint = Self::with_root(root, receiver, |artboard| {
                // Our layer: `display: none` and `visibility: hidden` hide a
                // CSS artboard's own paints, as they hide a box's
                // (docs/CSS_LAYOUT.md, 4 and 4.7).
                let layout = &artboard.base.base;
                if layout.is_css_mode() && layout.css_own_paints_hidden() {
                    return None;
                }
                layout
                    .shape_paint_container()
                    .shape_paints()
                    .get(paint_index)
                    .cloned()
            })
            .flatten();
            let Some(paint) = paint else {
                break;
            };
            paint_index += 1;
            // Our layer: a CSS artboard's BoxBorder or BoxShadow paint.
            let drawn = Self::with_root_mut(root, receiver, |artboard| {
                let world = artboard.world_transform();
                let factory = artboard.factory();
                artboard
                    .base
                    .base
                    .draw_css_paint_with(renderer, &paint, world, factory)
            })
            .unwrap_or(false);
            if drawn {
                continue;
            }
            paint.with_mut(|paint| {
                let Some(behavior) = paint.as_shape_paint_behavior_mut() else { return; };
                if !behavior.should_draw() { return; }
                let kind = behavior.pick_path_kind();
                let fill_rule = behavior.fill_rule();
                let paths = Self::with_root(root, receiver, |artboard| artboard.base.base.render_paths_handle()).flatten();
                let Some(paths) = paths else { return; };
                let Some(world_transform) = Self::with_root(root, receiver, Artboard::world_transform) else { return; };
                let mut paths = paths.borrow_mut();
                let path = match kind {
                    crate::mechanical_port::source::shapes::paint::shape_paint::ShapePaintPathKind::Local |
                    crate::mechanical_port::source::shapes::paint::shape_paint::ShapePaintPathKind::LocalClockwise => &mut paths.local,
                    crate::mechanical_port::source::shapes::paint::shape_paint::ShapePaintPathKind::World => &mut paths.world,
                };
                behavior.shape_paint_mut().draw_with_active_container(
                    renderer, path, world_transform, false, None, true, fill_rule,
                    &|| Self::with_root(root, receiver, Artboard::world_transform).unwrap_or(world_transform),
                    None,
                );
            });
        }
        if own_scope.is_some() {
            renderer.restore();
        }
        // The artboard's paints draw first; its record's overflow clips the
        // content after them, as a CSS box's does.
        let css_clip = Self::with_root_mut(root, receiver, |artboard| {
            if !artboard.css_clips() {
                return None;
            }
            Some((
                artboard.base.base.render_paths_handle()?,
                artboard.factory().expect("Artboard renderer factory"),
            ))
        })
        .flatten();
        if let Some((paths, factory)) = css_clip {
            renderer.clip_path(paths.borrow_mut().clip.render_path(&factory));
        }
        let (first_drawable, links) = Self::with_root(root, receiver, |artboard| {
            (artboard.first_drawable(), Rc::clone(&artboard.draw_links))
        })
        .map_or((None, None), |(first, links)| (first, Some(links)));
        // Our layer: a Screen with lifts reads each entry (css_layout/lift.rs).
        let lifting = Self::with_root(root, receiver, |artboard| {
            !artboard.lifts.borrow().is_empty()
        })
        .unwrap_or(false);
        match (pass, links) {
            (None, _) if lifting => {
                Self::draw_drawable_range_handle(root, renderer, first_drawable, None)
            }
            // A Screen's draw reads each entry, so it takes the range path.
            (Some(pass), _) => {
                let _screen_pass = Self::enter_screen_pass(root);
                let mut state = DrawRangeState::new(root);
                state.screen = Some(pass);
                Self::draw_range_from(root, renderer, first_drawable, None, &mut state);
            }
            (None, Some(links)) => {
                Self::draw_listed_handle(root, renderer, first_drawable, &links);
            }
            (None, None) => Self::draw_drawable_range_handle(root, renderer, first_drawable, None),
        }
        if save {
            renderer.restore();
        }
    }

    pub fn draw_drawable_range_handle(
        root: &CoreHandle,
        renderer: &mut Renderer,
        first_drawable: Option<RuntimeDrawableOccurrence>,
        stop: Option<RuntimeDrawableOccurrence>,
    ) {
        let mut state = DrawRangeState::new(root);
        Self::draw_range_from(root, renderer, first_drawable, stop.as_ref(), &mut state);
    }

    /// Our layer: a box's run drawn into its picture in a Screen's draw,
    /// with `pass`, the box's, which holds what answers as the box does
    /// (css_layout/group_opacity.rs). Returns whether it left anything out.
    pub(crate) fn draw_drawable_range_holding(
        root: &CoreHandle,
        renderer: &mut Renderer,
        first_drawable: Option<RuntimeDrawableOccurrence>,
        stop: Option<RuntimeDrawableOccurrence>,
        pass: Option<crate::css_layout::group_opacity::ScreenPass>,
    ) -> bool {
        let mut state = DrawRangeState::new(root);
        state.screen = pass;
        Self::draw_range_from(root, renderer, first_drawable, stop.as_ref(), &mut state);
        state.screen.as_ref().is_some_and(|pass| pass.left_out())
    }

    /// drawDrawableRange's loop from `drawable`, following the links.
    fn draw_range_from(
        root: &CoreHandle,
        renderer: &mut Renderer,
        mut drawable: Option<RuntimeDrawableOccurrence>,
        stop: Option<&RuntimeDrawableOccurrence>,
        state: &mut DrawRangeState,
    ) {
        while let Some(mut current) = drawable {
            if stop == Some(&current) {
                break;
            }
            Self::draw_range_entry(root, renderer, &mut current, state);
            // Match C++'s for-loop increment: callbacks may relink the list.
            // The next iteration's receiver access checks authored liveness;
            // avoid checking the same slot again while reading this link.
            drawable = current
                .with(Drawable::prev_drawable_for_draw_range)
                .flatten();
        }
    }

    /// One iteration of drawDrawableRange's loop body. Drawing a masked
    /// range, or a fading box's run as its picture, moves `current` to the
    /// range's end; returns whether it did.
    #[inline]
    fn draw_range_entry(
        root: &CoreHandle,
        renderer: &mut Renderer,
        current: &mut RuntimeDrawableOccurrence,
        state: &mut DrawRangeState,
    ) -> bool {
        use crate::css_layout::group_opacity::ScreenStep;
        // Our layer: where this entry draws in a Screen's draw, read for
        // every entry (css_layout/group_opacity.rs).
        let layer = state.screen.as_mut().map(|pass| pass.layer(current));
        // Our layer: a copy flying in place leaves its own Screen's draw, and
        // the upper Screen's lift entry draws it (css_layout/lift.rs).
        if state
            .skip
            .as_ref()
            .is_some_and(|skip| skip.contains(current))
        {
            return false;
        }
        if let Some(lift) = crate::css_layout::lift::lift_of(current) {
            let step = match (state.screen.as_mut(), layer) {
                (Some(pass), Some(layer)) => pass.step(layer, current),
                _ => ScreenStep::Draw,
            };
            if matches!(step, ScreenStep::Draw) {
                let visitor = Self::range_visitor(root, state);
                let left = state.leave_clips(current, renderer);
                Self::draw_lift(renderer, &lift, visitor);
                crate::css_layout::group_opacity::enter_box_clips(&left, renderer);
            }
            return false;
        }
        match current.draw_range_step(
            &mut state.empty_clips,
            !state.pending_clip_operations.is_empty(),
        ) {
            DrawRangePrelude::Skip => {
                return false;
            }
            DrawRangePrelude::ClipStart => {
                state.pending_clip_operations.push(current.clone());
                return false;
            }
            DrawRangePrelude::ClipEnd => {
                state.pending_clip_operations.pop();
                return false;
            }
            DrawRangePrelude::Draw => {}
        }
        let step = match (state.screen.as_mut(), layer) {
            (Some(pass), Some(layer)) => pass.step(layer, current),
            _ => ScreenStep::Draw,
        };
        if let ScreenStep::Skip = step {
            return false;
        }
        if !state.pending_clip_operations.is_empty() {
            for pending in state.pending_clip_operations.drain(..) {
                pending.draw(renderer);
            }
        }
        match step {
            ScreenStep::Clip => {
                crate::css_layout::group_opacity::save_box_clip(current, renderer);
                false
            }
            ScreenStep::Scope(fade) => {
                Self::draw_range_scoped(root, renderer, current, state, fade)
            }
            _ => {
                let left = state.leave_clips(current, renderer);
                let moved = Self::draw_range_drawable(root, renderer, current, state);
                crate::css_layout::group_opacity::enter_box_clips(&left, renderer);
                moved
            }
        }
    }

    /// Our layer: a lift entry's draw (css_layout/lift.rs): the copy's own
    /// entries of its own Screen's list, under the lift's transform, its
    /// zoom clip and its opacity, as one picture when the copy has a box and
    /// as a scope otherwise. A draw visitor reaches the copy's entries as it
    /// reaches the upper Screen's, and takes no picture.
    fn draw_lift(
        renderer: &mut Renderer,
        lift: &crate::css_layout::lift::Lift,
        visitor: Option<RuntimeDrawVisitor>,
    ) {
        let (row, element, matrix, opacity, clip, clip_space, entries) = {
            let state = lift.0.borrow();
            (
                state.row.clone(),
                state.element.clone(),
                state.matrix,
                state.opacity,
                state.clip,
                state.clip_space,
                state.entries.clone(),
            )
        };
        if entries.is_empty() || !(opacity > 0.0) {
            return;
        }
        renderer.save();
        renderer.transform(nuxie_render_api::Mat2D(*matrix.values()));
        let clip_area =
            clip.and_then(|clip| crate::css_layout::lift::clip_bounds(&element, clip, clip_space));
        let plain = visitor.is_none();
        // The zoom's clip is part of what the copy draws, inside its picture:
        // clipping where the picture composites would
        // smooth its rounded edge twice.
        let draw_entries = |renderer: &mut Renderer| {
            renderer.save();
            if let Some(clip) = clip {
                crate::css_layout::lift::apply_clip(renderer, &element, &row, clip, clip_space);
            }
            crate::css_layout::lift::drawing_lift(&row, visitor.clone(), || {
                Self::draw_lift_entries(&row, renderer, &entries);
            });
            renderer.restore();
        };
        if opacity >= 1.0 {
            draw_entries(renderer);
        } else if !(plain
            && crate::css_layout::group_opacity::draw_lift_picture(
                lift,
                &entries,
                clip_area,
                renderer,
                opacity,
                &draw_entries,
            ))
        {
            lift.0.borrow_mut().picture.release();
            renderer.save();
            renderer.modulate_opacity(opacity);
            draw_entries(renderer);
            renderer.restore();
        }
        renderer.restore();
    }

    /// A lifted copy's entries, in its Screen's draw order, as its Screen's
    /// range walk draws them, with its ancestors' entries left out.
    fn draw_lift_entries(
        row: &CoreHandle,
        renderer: &mut Renderer,
        entries: &[RuntimeDrawableOccurrence],
    ) {
        let mut state = DrawRangeState::new(row);
        let mut index = 0;
        while let Some(entry) = entries.get(index) {
            let mut current = entry.clone();
            // A masked range or a box's picture moves to its end, which is
            // the copy's too.
            if Self::draw_range_entry(row, renderer, &mut current, &mut state)
                && let Some(end) = entries[index..].iter().position(|e| *e == current)
            {
                index += end;
            }
            index += 1;
        }
    }

    /// A Screen's entry under a scope at its fade, `fade`
    /// (css_layout/group_opacity.rs): a box's own paint as one entry, unless
    /// its picture left out a marked descendant, and anything else wrapped in
    /// the scope.
    fn draw_range_scoped(
        root: &CoreHandle,
        renderer: &mut Renderer,
        current: &mut RuntimeDrawableOccurrence,
        state: &mut DrawRangeState,
        fade: f32,
    ) -> bool {
        if crate::css_layout::group_opacity::is_box_proxy(current) {
            let plain = Self::range_visitor(root, state).is_none();
            let Some(end) = crate::css_layout::group_opacity::draw_box_in_scope(
                root,
                renderer,
                current,
                fade,
                plain,
                state.screen.as_mut(),
            ) else {
                return false;
            };
            *current = end;
            return true;
        }
        renderer.save();
        renderer.modulate_opacity(fade);
        let moved = Self::draw_range_drawable(root, renderer, current, state);
        renderer.restore();
        moved
    }

    /// The artboard's draw visitor, read fresh for a range's entry.
    fn range_visitor(root: &CoreHandle, state: &DrawRangeState) -> Option<RuntimeDrawVisitor> {
        if let Some(receiver) = state.runtime_receiver.as_ref() {
            receiver.with_artboard(|instance| instance.draw_visitor.clone())
        } else {
            root.with_downcast::<Artboard, _>(|a| a.draw_visitor.clone())
                .flatten()
        }
    }

    /// drawDrawableRange's loop body once the prelude says to draw `current`
    /// and its pending clips are drawn.
    #[inline]
    fn draw_range_drawable(
        root: &CoreHandle,
        renderer: &mut Renderer,
        current: &mut RuntimeDrawableOccurrence,
        state: &mut DrawRangeState,
    ) -> bool {
        let mut moved = false;
        'draw: {
            let mask_op = current.layer_mask_op();
            if mask_op == Some(crate::mechanical_port::source::layer_mask::LayerMaskOp::MaskStart) {
                let end = current
                    .layer_mask_marker()
                    .unwrap()
                    .borrow()
                    .paired_end
                    .as_ref()
                    .and_then(|p| p.upgrade())
                    .expect("paired mask end");
                if Self::draw_masked_handle(root, renderer, current, &end) {
                    *current = end;
                    moved = true;
                }
                break 'draw;
            }
            if mask_op == Some(crate::mechanical_port::source::layer_mask::LayerMaskOp::MaskEnd) {
                break 'draw;
            }
            let visitor = Self::range_visitor(root, state);
            if let Some(visitor) = visitor.as_ref() {
                if current
                    .with(Drawable::has_custom_properties)
                    .unwrap_or(false)
                {
                    if let Some(handle) = current.authored_handle() {
                        renderer.save();
                        visitor(&handle, renderer);
                        renderer.restore();
                        break 'draw;
                    }
                }
            }
            // Our layer: a CSS box that fades, or clips both axes, draws its
            // run as one picture while it fades, and in a Screen's draw goes on to what
            // its picture left out (css_layout/group_opacity.rs).
            let drawn = crate::css_layout::group_opacity::draw_box(
                root,
                renderer,
                current,
                visitor.is_none(),
                state.screen.as_ref(),
            );
            if !matches!(drawn, crate::css_layout::group_opacity::BoxDrawn::Entries) {
                let past = crate::css_layout::group_opacity::past_box(
                    drawn,
                    state.screen.as_mut(),
                    current,
                    renderer,
                );
                if let Some(end) = past {
                    *current = end;
                    moved = true;
                }
                break 'draw;
            }
            current.draw(renderer);
        }
        moved
    }

    /// drawContent's range (the whole draw order) through the flat list of
    /// the current links. A listed Shape whose step needs nothing a borrow
    /// observes is drawn from its cells; every other drawable takes the
    /// range step above. When the links change during the draw, or the next
    /// link is not read borrow-free, the rest of the range follows the links.
    fn draw_listed_handle(
        root: &CoreHandle,
        renderer: &mut Renderer,
        first_drawable: Option<RuntimeDrawableOccurrence>,
        links: &crate::mechanical_port::source::draw_list::DrawLinks,
    ) {
        let mut state = DrawRangeState::new(root);
        let Some(list) = first_drawable
            .as_ref()
            .and_then(|first| links.list_from(first))
        else {
            return Self::draw_range_from(root, renderer, first_drawable, None, &mut state);
        };
        let mut index = 0;
        while let Some(entry) = list.entries.get(index) {
            // A listed Shape draws from its cells against the entry's handle; a
            // listed Text takes its range step from its cells and one borrow
            // to draw; a listed LayoutComponent needs no borrow.
            if state.pending_clip_operations.is_empty()
                && let (Some(listed), Some(handle)) = (entry.listed.as_ref(), entry.authored())
                && match listed {
                    crate::mechanical_port::source::draw_list::ListedDraw::Shape(shape) => {
                        Self::draw_listed_shape(root, renderer, handle, shape, &mut state)
                    }
                    crate::mechanical_port::source::draw_list::ListedDraw::Text(text) => {
                        Self::draw_listed_text(root, renderer, handle, text, &mut state)
                    }
                    crate::mechanical_port::source::draw_list::ListedDraw::Layout(layout) => {
                        Self::draw_listed_layout(root, renderer, handle, layout, &mut state)
                    }
                }
            {
                if links.version() != list.version || !handle.is_occupied_settled() {
                    let next = RuntimeDrawableOccurrence::Authored(handle.clone())
                        .with(Drawable::prev_drawable_for_draw_range)
                        .flatten();
                    return Self::draw_range_from(root, renderer, next, None, &mut state);
                }
                index += 1;
                continue;
            }
            // Where the link walk's upgrade of this link fails, it ends.
            let Some(mut current) = entry.occurrence() else {
                return;
            };
            let moved = Self::draw_range_entry(root, renderer, &mut current, &mut state);
            state.has_visitor = None;
            if moved || links.version() != list.version || !current.link_read_is_settled() {
                let next = current
                    .with(Drawable::prev_drawable_for_draw_range)
                    .flatten();
                return Self::draw_range_from(root, renderer, next, None, &mut state);
            }
            index += 1;
        }
    }

    /// The range step for a listed Shape, from its cells: the prelude, the
    /// visitor check and Shape::draw. Returns false, having done nothing, when
    /// the step must borrow the shape. The listed loop's per-entry body.
    #[inline(always)]
    fn draw_listed_shape(
        root: &CoreHandle,
        renderer: &mut Renderer,
        handle: &CoreHandle,
        shape: &crate::mechanical_port::source::draw_list::ShapeDraw,
        state: &mut DrawRangeState,
    ) -> bool {
        // A loan of the shape would succeed and its release would run nothing.
        if !handle.is_occupied_settled() {
            return false;
        }
        // A settled member's graph binding is the one recorded with the list.
        let Some(dirt) = shape.dirt.as_ref() else {
            return false;
        };
        let dirt = dirt.get();
        // A generated Drawable's prelude: Shape is neither a clip start nor a
        // clip end, and no clip operation is pending. Shape::willDraw is
        // !isHidden() && renderOpacity() != 0.
        let hidden = shape.drawable.is_hidden(dirt);
        if hidden || shape.cells.render_opacity() == 0.0 || state.empty_clips > 0 {
            return true;
        }
        // An authored drawable has no layer mask operation.
        if state.has_visitor(root) && shape.drawable.has_custom_properties() {
            return false;
        }
        shape
            .cells
            .draw(shape.drawable.needs_save_operation(), renderer, &|| {
                handle
                    .with(|object| {
                        object
                            .as_component()
                            .and_then(|component| {
                                component.with_artboard(|artboard| artboard.factory())
                            })
                            .flatten()
                    })
                    .flatten()
                    .expect("a drawing ShapePaint has its imported Artboard factory")
            });
        true
    }

    /// The range step for a listed Text: the generated prelude from its cells
    /// (an authored Text is no clip start or end, and Drawable::willDraw is
    /// !isHidden()), the visitor check, then its draw under one borrow.
    /// Returns false, having done nothing, when the step must borrow the text
    /// to decide. Kept out of line: the listed loop is the Shape fast path.
    #[inline(never)]
    fn draw_listed_text(
        root: &CoreHandle,
        renderer: &mut Renderer,
        handle: &CoreHandle,
        text: &crate::mechanical_port::source::draw_list::TextDraw,
        state: &mut DrawRangeState,
    ) -> bool {
        // A loan of the text would succeed and its release would run nothing.
        if !handle.is_occupied_settled() {
            return false;
        }
        // A settled member's graph binding is the one recorded with the list.
        let Some(dirt) = text.dirt.as_ref() else {
            return false;
        };
        let dirt = dirt.get();
        let hidden = text.drawable.is_hidden(dirt);
        if hidden || state.empty_clips > 0 {
            return true;
        }
        // An authored drawable has no layer mask operation.
        if state.has_visitor(root) && text.drawable.has_custom_properties() {
            return false;
        }
        handle.with_mut(|owner| owner.drawable_draw(renderer));
        // The text's own draw ran: read the visitor afresh, as after any
        // borrowed step.
        state.has_visitor = None;
        true
    }

    /// The range step for a listed LayoutComponent, from its cells: the
    /// generated prelude (an authored LayoutComponent is no clip start or end,
    /// and Drawable::willDraw is !isHidden(), which LayoutComponent widens by
    /// isCollapsed()), the visitor check, then LayoutComponent::draw. Returns
    /// false, having done nothing, when the step must borrow the component.
    #[inline(never)]
    fn draw_listed_layout(
        root: &CoreHandle,
        renderer: &mut Renderer,
        handle: &CoreHandle,
        layout: &crate::mechanical_port::source::draw_list::LayoutDraw,
        state: &mut DrawRangeState,
    ) -> bool {
        // A loan of the component would succeed and its release would run nothing.
        if !handle.is_occupied_settled() {
            return false;
        }
        // A settled member's graph binding is the one recorded with the list.
        let Some(dirt) = layout.dirt.as_ref() else {
            return false;
        };
        let dirt = dirt.get();
        // Our layer: a box at `visibility: hidden` still restores the clip
        // its proxy saved for what it holds
        // (`LayoutComponent::keeps_scope_hidden`); its draw only restores.
        let hidden =
            layout.drawable.is_hidden_except_in_place(dirt) || layout.flags.style_display_hidden();
        if hidden || state.empty_clips > 0 {
            return true;
        }
        // An authored drawable has no layer mask operation.
        if state.has_visitor(root) && layout.drawable.has_custom_properties() {
            return false;
        }
        layout.flags.draw(renderer);
        true
    }

    pub fn range_draw_bounds(
        first: Option<RuntimeDrawableOccurrence>,
        stop: Option<RuntimeDrawableOccurrence>,
        raster_scale: f32,
        out: &mut crate::mechanical_port::source::math::aabb::Aabb,
        any_drawn: &mut bool,
    ) -> crate::mechanical_port::source::drawable::BoundsFidelity {
        use crate::mechanical_port::source::{drawable::BoundsFidelity, math::aabb::Aabb};
        let mut empty_clips = 0;
        let mut accumulated = Aabb::for_expansion();
        let mut worst = BoundsFidelity::Exact;
        let mut drew = false;
        let mut current = first;
        while let Some(d) = current {
            if stop.as_ref() == Some(&d) {
                break;
            }
            'drawable: {
                let prev = empty_clips;
                empty_clips += d.empty_clip_count();
                if !d.will_draw() || empty_clips != prev || empty_clips > 0 {
                    break 'drawable;
                }
                if d.is_clip_start() || d.is_clip_end() || d.is_mask_start() || d.is_mask_end() {
                    break 'drawable;
                }
                drew = true;
                let mut painted = Aabb::default();
                let fidelity = d.painted_world_bounds(&mut painted);
                if fidelity == BoundsFidelity::None {
                    *any_drawn = true;
                    return BoundsFidelity::None;
                }
                if fidelity == BoundsFidelity::Approximate {
                    worst = BoundsFidelity::Approximate;
                    let relative = 0.25
                        * if painted.width() < painted.height() {
                            painted.height()
                        } else {
                            painted.width()
                        };
                    let absolute = if raster_scale > 0.0 {
                        8.0 / raster_scale
                    } else {
                        8.0
                    };
                    let slop = if relative < absolute {
                        absolute
                    } else {
                        relative
                    };
                    if slop.is_finite() && slop > 0.0 {
                        painted = painted.outset(slop, slop);
                    }
                }
                if !painted.is_empty_or_nan() {
                    accumulated.expand(painted);
                }
            }
            current = d.with(Drawable::prev_drawable).flatten();
        }
        *any_drawn = drew;
        if !drew {
            return BoundsFidelity::Exact;
        }
        if accumulated.is_empty_or_nan() {
            return BoundsFidelity::None;
        }
        *out = accumulated;
        worst
    }

    pub fn draw_masked_handle(
        root: &CoreHandle,
        renderer: &mut Renderer,
        start: &RuntimeDrawableOccurrence,
        end: &RuntimeDrawableOccurrence,
    ) -> bool {
        use crate::mechanical_port::source::{
            drawable::BoundsFidelity,
            layer_mask::{LayerMask, MaskMode},
            math::aabb::Aabb,
            offscreen_raster as offscreen,
        };
        let mask = start.layer_mask_marker().unwrap().borrow().mask.clone();
        let drawing = mask
            .with_downcast_mut::<LayerMask, _>(|m| {
                if !m.is_visible() || m.is_drawing {
                    return false;
                }
                m.is_drawing = true;
                true
            })
            .unwrap_or(false);
        if !drawing {
            return false;
        }
        struct DrawingGuard(CoreHandle);
        impl Drop for DrawingGuard {
            fn drop(&mut self) {
                self.0
                    .with_downcast_mut::<LayerMask, _>(|m| m.is_drawing = false);
            }
        }
        let _guard = DrawingGuard(mask.clone());
        let factory = root
            .with_downcast::<Artboard, _>(Artboard::factory)
            .flatten();
        let Some(host) = factory.and_then(|f| f.with_factory_mut(|f| f.canvas_content_host()))
        else {
            return false;
        };
        if !host.borrow().supports_layer_mask() {
            return false;
        }
        let mut plan = offscreen::RasterPlan::default();
        let resolution = mask
            .with_downcast::<LayerMask, _>(|m| m.resolution())
            .unwrap();
        if !offscreen::plan_raster_scale(renderer, resolution, &mut plan) {
            return false;
        }
        let content_changed = mask
            .with_downcast::<LayerMask, _>(|m| {
                m.content_canvas.is_none() || m.mask_canvas.is_none() || m.dirty
            })
            .unwrap();
        fn intersect(a: Aabb, b: Aabb) -> Option<Aabb> {
            fn min(a: f32, b: f32) -> f32 {
                if b < a { b } else { a }
            }
            fn max(a: f32, b: f32) -> f32 {
                if a < b { b } else { a }
            }
            let r = Aabb::new(
                max(a.left(), b.left()),
                max(a.top(), b.top()),
                min(a.right(), b.right()),
                min(a.bottom(), b.bottom()),
            );
            (!r.is_empty_or_nan()).then_some(r)
        }
        let tight;
        if content_changed {
            let mut content_draws = false;
            let mut content_box = Aabb::default();
            let content_fidelity = Self::range_draw_bounds(
                start.with(Drawable::prev_drawable).flatten(),
                Some(end.clone()),
                plan.raster_scale,
                &mut content_box,
                &mut content_draws,
            );
            if !content_draws {
                return true;
            }
            let mut coverage_draws = false;
            let mut source_box = Aabb::default();
            let mut source_fidelity = BoundsFidelity::None;
            let (source_start, source_end) = mask
                .with_downcast::<LayerMask, _>(|m| (m.source_start.clone(), m.source_end.clone()))
                .unwrap();
            if let Some(source_start) = &source_start {
                source_fidelity = Self::range_draw_bounds(
                    source_start.with(Drawable::prev_drawable).flatten(),
                    source_end.clone(),
                    plan.raster_scale,
                    &mut source_box,
                    &mut coverage_draws,
                );
            } else {
                let sources = mask
                    .with_downcast::<LayerMask, _>(|m| m.source_drawables().to_vec())
                    .unwrap();
                if sources
                    .into_iter()
                    .any(|h| RuntimeDrawableOccurrence::Authored(h).will_draw())
                {
                    return false;
                }
            }
            if !coverage_draws {
                return mask
                    .with_downcast::<LayerMask, _>(|m| {
                        matches!(m.mask_mode(), MaskMode::Alpha | MaskMode::Luminance)
                    })
                    .unwrap();
            }
            let (custom, authored) = mask
                .with_downcast::<LayerMask, _>(|m| (m.use_custom_bounds(), m.custom_bounds()))
                .unwrap();
            let authored_box = custom && !authored.is_empty_or_nan();
            let mut measured;
            if authored_box {
                measured = authored;
            } else if content_fidelity == BoundsFidelity::None {
                measured = root.with_downcast::<Artboard, _>(|a| a.bounds()).unwrap();
            } else {
                measured = content_box;
                if source_fidelity != BoundsFidelity::None {
                    let overlap = intersect(measured, source_box);
                    if mask
                        .with_downcast::<LayerMask, _>(|m| {
                            matches!(m.mask_mode(), MaskMode::Alpha | MaskMode::Luminance)
                        })
                        .unwrap()
                    {
                        let Some(overlap) = overlap else {
                            return true;
                        };
                        measured = overlap;
                    } else if overlap.is_none() {
                        return false;
                    }
                }
            }
            let (clip, bounds) = root
                .with_downcast::<Artboard, _>(|a| (a.clip(), a.bounds()))
                .unwrap();
            if !authored_box && clip {
                let Some(overlap) = intersect(measured, bounds) else {
                    return false;
                };
                measured = overlap;
            }
            tight = measured;
        } else {
            tight = mask.with_downcast::<LayerMask, _>(|m| m.tight_box).unwrap();
        }
        if !offscreen::fit_raster_to_box(&tight, 2, offscreen::RasterFit::StableGrid, &mut plan) {
            return false;
        }
        let resize = mask
            .with_downcast_mut::<LayerMask, _>(|m| {
                offscreen::decide_raster_resize(
                    plan.width_px,
                    plan.height_px,
                    m.width_px,
                    m.height_px,
                    &mut m.shrink_streak,
                )
            })
            .unwrap();
        offscreen::hold_raster_allocation(resize.width_px, resize.height_px, &mut plan);
        let must_raster = content_changed
            || resize.reallocate
            || mask
                .with_downcast::<LayerMask, _>(|m| m.raster_scale != plan.raster_scale)
                .unwrap();
        if must_raster {
            if resize.reallocate
                || mask
                    .with_downcast::<LayerMask, _>(|m| {
                        m.content_canvas.is_none() || m.mask_canvas.is_none()
                    })
                    .unwrap()
            {
                let content = host
                    .borrow_mut()
                    .make_content_canvas(plan.width_px, plan.height_px);
                mask.with_downcast_mut::<LayerMask, _>(|m| m.content_canvas = content);
                let coverage = host
                    .borrow_mut()
                    .make_content_canvas(plan.width_px, plan.height_px);
                mask.with_downcast_mut::<LayerMask, _>(|m| {
                    m.mask_canvas = coverage;
                    #[cfg(any(test, feature = "testing"))]
                    {
                        m.test_allocations += 1;
                    }
                });
            }
            let ready = mask
                .with_downcast::<LayerMask, _>(|m| {
                    m.content_canvas.is_some() && m.mask_canvas.is_some()
                })
                .unwrap();
            if !ready {
                mask.with_downcast_mut::<LayerMask, _>(LayerMask::release_canvases);
                return false;
            }
            let mut opened = true;
            {
                let coverage = mask
                    .with_downcast::<LayerMask, _>(|m| m.mask_canvas.clone())
                    .flatten()
                    .expect("live mask canvas");
                let mut scope =
                    offscreen::CanvasContentScope::new(Some(&host), Some(&coverage), &plan, 0);
                if let Some(r) = scope.renderer() {
                    let (source_start, source_end) = mask
                        .with_downcast::<LayerMask, _>(|m| {
                            (m.source_start.clone(), m.source_end.clone())
                        })
                        .unwrap();
                    let _raster = Self::enter_raster(root);
                    Self::draw_drawable_range_handle(
                        root,
                        r,
                        source_start
                            .as_ref()
                            .and_then(|s| s.with(Drawable::prev_drawable).flatten()),
                        source_end.clone(),
                    );
                } else {
                    opened = false;
                }
            }
            if opened {
                let content = mask
                    .with_downcast::<LayerMask, _>(|m| m.content_canvas.clone())
                    .flatten()
                    .expect("live content canvas");
                let mut scope =
                    offscreen::CanvasContentScope::new(Some(&host), Some(&content), &plan, 0);
                if let Some(r) = scope.renderer() {
                    let _raster = Self::enter_raster(root);
                    Self::draw_drawable_range_handle(
                        root,
                        r,
                        start.with(Drawable::prev_drawable).flatten(),
                        Some(end.clone()),
                    );
                    let coverage = mask
                        .with_downcast::<LayerMask, _>(|m| m.mask_canvas.clone())
                        .flatten()
                        .expect("live mask canvas");
                    let image = host.borrow_mut().content_canvas_image(&coverage);
                    if let Some(image) = image {
                        r.save();
                        let inv = 1.0 / plan.raster_scale;
                        r.translate(plan.bounds.left(), plan.bounds.top());
                        r.transform(nuxie_render_api::Mat2D([inv, 0.0, 0.0, inv, 0.0, 0.0]));
                        let mode = match mask
                            .with_downcast::<LayerMask, _>(LayerMask::mask_mode)
                            .unwrap()
                        {
                            MaskMode::Alpha => nuxie_render_api::LayerMaskMode::Alpha,
                            MaskMode::InvertedAlpha => {
                                nuxie_render_api::LayerMaskMode::InvertedAlpha
                            }
                            MaskMode::Luminance => nuxie_render_api::LayerMaskMode::Luminance,
                            MaskMode::InvertedLuminance => {
                                nuxie_render_api::LayerMaskMode::InvertedLuminance
                            }
                        };
                        r.apply_layer_mask(
                            Some(image.as_ref()),
                            nuxie_render_api::ImageSampler::LINEAR_CLAMP,
                            mode,
                        );
                        r.restore();
                    }
                } else {
                    opened = false;
                }
            }
            if !opened {
                mask.with_downcast_mut::<LayerMask, _>(|m| {
                    m.release_canvases();
                    m.dirty = true;
                });
                return false;
            }
            mask.with_downcast_mut::<LayerMask, _>(|m| {
                m.tight_box = tight;
                m.raster_box = plan.bounds;
                m.width_px = plan.width_px;
                m.height_px = plan.height_px;
                m.raster_scale = plan.raster_scale;
                m.dirty = false;
            });
        }
        let content = mask
            .with_downcast::<LayerMask, _>(|m| m.content_canvas.clone())
            .flatten()
            .expect("live content canvas");
        let content_image = host.borrow_mut().content_canvas_image(&content);
        let coverage = mask
            .with_downcast::<LayerMask, _>(|m| m.mask_canvas.clone())
            .flatten()
            .expect("live mask canvas");
        let coverage_image = host.borrow_mut().content_canvas_image(&coverage);
        let (Some(image), Some(_)) = (content_image, coverage_image) else {
            return false;
        };
        let (scale, bounds) = mask
            .with_downcast::<LayerMask, _>(|m| (m.raster_scale, m.raster_box))
            .unwrap();
        let mut placement =
            offscreen::begin_composite_for_box(renderer, Some(&host), &plan, scale, &bounds);
        let opacity = placement.opacity;
        placement.renderer().draw_image(
            Some(image.as_ref()),
            nuxie_render_api::ImageSampler::LINEAR_CLAMP,
            nuxie_render_api::BlendMode::SrcOver,
            opacity,
        );
        offscreen::end_composite(placement);
        true
    }

    /// Renders this artboard's content into the BitmapCache child's offscreen
    /// canvas (if the cache is missing/stale) and composites it into
    /// `renderer`. Returns false if caching is unavailable (no canvas content
    /// host, zero size, or allocation failure), so the caller falls back to
    /// draw_content.
    pub fn draw_cached_as_bitmap_handle(root: &CoreHandle, renderer: &mut Renderer) -> bool {
        use super::offscreen_raster as offscreen;
        let Some(cache) = root
            .with_downcast::<Artboard, _>(|a| a.bitmap_cache.clone())
            .flatten()
        else {
            return false;
        };
        if !cache
            .with_downcast::<BitmapCache, _>(BitmapCache::cache_enabled)
            .unwrap_or(false)
        {
            return false;
        }
        if root.with_downcast::<Artboard, _>(Artboard::consume_invisible_change) == Some(true) {
            return true;
        }
        let has_self = root
            .with_downcast::<Artboard, _>(Artboard::has_self_transform)
            .unwrap();
        if has_self {
            renderer.save();
            let transform = root
                .with_downcast::<Artboard, _>(Artboard::composite_self_transform)
                .unwrap();
            renderer.transform(nuxie_render_api::Mat2D(*transform.values()));
        }
        // C++ SelfScope starts after the initial transform callback.
        struct SelfScope<'a, 'r> {
            renderer: &'a mut Renderer<'r>,
            active: bool,
        }
        impl Drop for SelfScope<'_, '_> {
            fn drop(&mut self) {
                if self.active {
                    self.renderer.restore();
                }
            }
        }
        let scope = SelfScope {
            renderer,
            active: has_self,
        };
        let (raster, resolution) = cache
            .with_downcast::<BitmapCache, _>(|c| (c.raster.clone(), c.resolution()))
            .unwrap();
        let result = Self::raster_image_handle(root, scope.renderer, &raster, resolution, false);
        let (scale, bounds) = {
            let raster = raster.borrow();
            (raster.raster_scale, raster.bounds)
        };
        if let Some((image, plan, host)) = result {
            let mut placement = offscreen::begin_composite_for_box(
                scope.renderer,
                Some(&host),
                &plan,
                scale,
                &bounds,
            );
            let opacity = placement.opacity;
            placement.renderer().draw_image(
                Some(image.as_ref()),
                nuxie_render_api::ImageSampler::LINEAR_CLAMP,
                nuxie_render_api::BlendMode::SrcOver,
                opacity,
            );
            offscreen::end_composite(placement);
            true
        } else {
            false
        }
    }

    pub fn raster_image_handle(
        root: &CoreHandle,
        renderer: &mut Renderer,
        raster: &Rc<RefCell<super::offscreen_raster::CachedRaster>>,
        resolution: f32,
        fixed_size: bool,
    ) -> Option<(
        Rc<dyn nuxie_render_api::RenderImage>,
        super::offscreen_raster::RasterPlan,
        nuxie_render_api::DeferredCanvasHostHandle,
    )> {
        use super::offscreen_raster as offscreen;
        let factory = root
            .with_downcast::<Artboard, _>(Artboard::factory)
            .flatten()?;
        let host = factory.with_factory_mut(|factory| factory.canvas_content_host())?;
        let bounds = root.with_downcast::<Artboard, _>(Artboard::bounds)?;
        let mut plan = offscreen::RasterPlan::default();
        let planned = if fixed_size {
            offscreen::plan_fixed_raster(renderer, &bounds, resolution, &mut plan)
        } else {
            offscreen::plan_raster(renderer, &bounds, resolution, &mut plan)
        };
        if !planned {
            return None;
        }
        let geometry_changed = {
            let raster = raster.borrow();
            plan.width_px != raster.width_px
                || plan.height_px != raster.height_px
                || plan.raster_scale != raster.raster_scale
        };
        let revision = root.with_downcast::<Artboard, _>(|a| {
            a.dirty_state.0.did_change.set(false);
            a.dirty_state.0.content_revision.get()
        })?;
        let needs_render = {
            let raster = raster.borrow();
            raster.canvas.is_none()
                || raster.dirty
                || geometry_changed
                || raster.content_revision != revision
        };
        if needs_render {
            Self::render_into_canvas_handle(root, &host, &plan, raster);
        }
        let canvas = raster.borrow().canvas.clone()?;
        let image = host.borrow_mut().content_canvas_image(&canvas)?;
        Some((image, plan, host))
    }

    pub fn render_into_canvas_handle(
        root: &CoreHandle,
        host: &nuxie_render_api::DeferredCanvasHostHandle,
        plan: &super::offscreen_raster::RasterPlan,
        raster: &Rc<RefCell<super::offscreen_raster::CachedRaster>>,
    ) {
        use super::offscreen_raster::CanvasContentScope;
        let allocate = {
            let raster = raster.borrow();
            raster.canvas.is_none()
                || raster.width_px != plan.width_px
                || raster.height_px != plan.height_px
        };
        if allocate {
            let canvas = host
                .borrow_mut()
                .make_content_canvas(plan.width_px, plan.height_px);
            raster.borrow_mut().canvas = canvas;
        }
        let Some(canvas) = raster.borrow().canvas.clone() else {
            return;
        };
        let mut scope = CanvasContentScope::new(Some(host), Some(&canvas), plan, 0);
        let Some(renderer) = scope.renderer() else {
            drop(scope);
            raster.borrow_mut().release();
            return;
        };
        let revision = root
            .with_downcast::<Artboard, _>(|a| a.dirty_state.0.content_revision.get())
            .unwrap();
        let _raster = Self::enter_raster(root);
        Self::draw_content_untransformed_handle(root, renderer);
        drop(_raster);
        drop(scope);
        let mut raster = raster.borrow_mut();
        raster.width_px = plan.width_px;
        raster.height_px = plan.height_px;
        raster.raster_scale = plan.raster_scale;
        raster.bounds = plan.bounds;
        raster.content_revision = revision;
        raster.dirty = false;
    }

    pub fn add_to_render_path(&mut self, path: &mut RenderPath, transform: &Mat2D) {
        let mut drawable = self.first_drawable.clone();
        while let Some(current) = drawable {
            if !current.is_hidden() {
                current.add_to_render_path(path, transform);
            }
            drawable = current.with(Drawable::prev_drawable).flatten();
        }
    }

    pub fn add_to_raw_path(&mut self, path: &mut RawPath, transform: Option<&Mat2D>) {
        let mut drawable = self.first_drawable.clone();
        while let Some(current) = drawable {
            if !current.is_hidden() {
                current.add_to_raw_path(path, transform);
            }
            drawable = current.with(Drawable::prev_drawable).flatten();
        }
    }
    pub fn add_to_raw_path_handle(
        root: &CoreHandle,
        path: &mut RawPath,
        transform: Option<&Mat2D>,
    ) {
        let mut drawable = root
            .with_downcast::<Artboard, _>(|artboard| artboard.first_drawable.clone())
            .flatten();
        while let Some(current) = drawable {
            if !current.is_hidden() {
                current.add_to_raw_path(path, transform);
            }
            drawable = current.with(Drawable::prev_drawable).flatten();
        }
    }

    pub fn origin(&self) -> Vec2D {
        if self.frame_origin {
            Vec2D::new(0.0, 0.0)
        } else {
            -self.content_origin()
        }
    }

    /// Nuxie: whether this artboard's origin is a pivot only
    /// (docs/CSS_LAYOUT.md, 2.1). A CSS artboard, one with its own
    /// `LayoutCssStyle`, keeps its content in its top-left frame, as CSS's
    /// `transform-origin` never moves where content starts; its origin only
    /// pivots its own turn and scale and its host's. Any other artboard keeps
    /// upstream's origin, which also sets its content's local zero.
    pub fn origin_is_pivot_only(&self) -> bool {
        self.base.base.is_css_mode() || self.pivot_only_origin
    }

    /// Nuxie: the stand-in a live move leaves in a unit's slot places as the
    /// unit does (live_move/transport.rs).
    pub(crate) fn set_pivot_only_origin(&mut self, value: bool) {
        self.pivot_only_origin = value;
    }

    /// Where content-local zero sits from the artboard's top-left: (0, 0)
    /// when its origin is a pivot only, else upstream's origin times its
    /// layout size. Every route that places content by the origin reads it.
    pub fn content_origin(&self) -> Vec2D {
        self.content_origin_at(Vec2D::new(self.layout_width(), self.layout_height()))
    }

    /// Nuxie: `content_origin` for this artboard laid out at `size`.
    pub(crate) fn content_origin_at(&self, size: Vec2D) -> Vec2D {
        if self.origin_is_pivot_only() {
            Vec2D::new(0.0, 0.0)
        } else {
            Vec2D::new(size.x * self.origin_x(), size.y * self.origin_y())
        }
    }

    /// Nuxie: where this artboard's layout box rests, its top left and its
    /// size, while a live move's hold lays it out at another size
    /// (css_layout/flight_hold.rs); its own layout box when not held. A
    /// placed root flying in place is read where it rests.
    pub(crate) fn resting_layout(&self) -> (Vec2D, Vec2D) {
        let at = Vec2D::new(self.layout_x(), self.layout_y());
        match self.base.base.flight_rest() {
            Some((moved, size)) => (at + moved, size),
            None => (at, Vec2D::new(self.layout_width(), self.layout_height())),
        }
    }

    pub fn x_changed(&mut self) {
        self.base.base.x_changed();
        self.offset_changed();
    }

    pub fn y_changed(&mut self) {
        self.base.base.y_changed();
        self.offset_changed();
    }

    fn offset_changed(&mut self) {
        if self.base.base.is_css_slot_frame() {
            // Nuxie: a CSS slot's frame draws its x and y as a translate
            // (css_layout/hosted_frame.rs).
            self.self_transform_changed();
        } else {
            self.mark_host_transform_dirty();
        }
    }

    pub fn origin_x_changed(&mut self) {
        self.origin_changed_with_host(None);
    }

    pub fn origin_y_changed(&mut self) {
        self.origin_changed_with_host(None);
    }

    fn origin_changed_with_host(&mut self, borrowed_host: Option<&mut dyn ArtboardHost>) {
        self.add_dirt(ComponentDirt::PATH | ComponentDirt::COMPONENTS, false);
        // Upstream's dirt: the path and components redraw, and the host places
        // the artboard again. A pivot-only origin needs no layout: it moves no
        // content, the draw reads the frame's own pivot, and the host's
        // transform update turns a turned host about it (docs/CSS_LAYOUT.md,
        // 2.1). Mount and transport may already own the host.
        if let Some(borrowed_host) = borrowed_host {
            if let Some(host) = self.begin_host_transform_dirty() {
                assert_eq!(borrowed_host.host_component().as_ref(), Some(&host));
                borrowed_host.mark_host_transform_dirty();
            }
        } else {
            self.mark_host_transform_dirty();
        }
    }

    pub fn bounds(&self) -> Aabb {
        if self.frame_origin {
            Aabb::new(0.0, 0.0, self.layout_width(), self.layout_height())
        } else {
            let origin = self.content_origin();
            Aabb::from_ltwh(
                -origin.x,
                -origin.y,
                self.layout_width(),
                self.layout_height(),
            )
        }
    }

    pub fn world_bounds(&self) -> Aabb {
        Aabb::from_ltwh(
            self.base.base.base.base.base.base.base.x(),
            self.base.base.base.base.base.base.base.y(),
            self.base.base.layout().width(),
            self.base.base.layout().height(),
        )
    }

    pub fn is_translucent(&self) -> bool {
        for paint in self.base.base.shape_paint_container().shape_paints() {
            if !paint
                .with(|paint| {
                    paint
                        .as_shape_paint_behavior()
                        .expect("Artboard ShapePaint")
                        .is_translucent()
                })
                .expect("Artboard retains its paint")
            {
                return false;
            }
        }
        true
    }

    pub fn has_audio(&mut self) -> bool {
        if self.objects.iter().flatten().any(|object| {
            object.core_type()
                == Some(crate::mechanical_port::source::generated::audio_event_base::AudioEventBase::TYPE_KEY)
        }) {
            return true;
        }
        for host in Rc::clone(&self.artboard_hosts).iter() {
            let has_audio = host
                .with_mut(|host| {
                    let host = host.as_artboard_host_mut()?;
                    Some((0..host.artboard_count() as i32).any(|index| {
                        host.artboard_instance(index).is_some_and(|instance| {
                            instance.with_artboard_mut(|instance| instance.has_audio())
                        })
                    }))
                })
                .flatten()
                .unwrap_or(false);
            if has_audio {
                return true;
            }
        }
        false
    }

    pub fn is_animation_translucent(&self, animation: &LinearAnimation) -> bool {
        for keyed_object in animation.keyed_objects() {
            let object_id = keyed_object
                .with_downcast::<KeyedObject, _>(|keyed| keyed.object_id())
                .expect("LinearAnimation retains its keyed objects");
            let object = self.resolve_handle(object_id);
            for paint in self.base.base.shape_paint_container().shape_paints() {
                if object.as_ref() == Some(paint) {
                    return true;
                }
            }
        }
        self.is_translucent()
    }

    pub fn is_animation_instance_translucent(&self, instance: &LinearAnimationInstance) -> bool {
        instance.with_animation(|animation| self.is_animation_translucent(animation))
    }

    pub fn animation_name_at(&self, index: usize) -> String {
        self.animation_handle_at(index)
            .and_then(|animation| {
                animation
                    .with_downcast::<LinearAnimation, _>(|animation| animation.name().to_owned())
            })
            .unwrap_or_default()
    }

    pub fn state_machine_name_at(&self, index: usize) -> String {
        self.state_machine_handle_at(index)
            .and_then(|machine| {
                machine.with_downcast::<StateMachine, _>(|machine| machine.name().to_owned())
            })
            .unwrap_or_default()
    }

    pub fn animation_named(&self, name: &str) -> Option<CoreHandle> {
        self.with_animation_handles(|animations| {
            animations
                .iter()
                .find(|animation| {
                    animation
                        .with_downcast::<LinearAnimation, _>(|animation| animation.name() == name)
                        .unwrap_or(false)
                })
                .cloned()
        })
    }

    pub fn animation_handle_at(&self, index: usize) -> Option<CoreHandle> {
        self.with_animation_handles(|animations| animations.get(index).cloned())
    }

    pub fn state_machine_named(&self, name: &str) -> Option<CoreHandle> {
        self.with_state_machine_handles(|machines| {
            machines
                .iter()
                .find(|machine| {
                    machine
                        .with_downcast::<StateMachine, _>(|machine| machine.name() == name)
                        .unwrap_or(false)
                })
                .cloned()
        })
    }

    pub fn state_machine_handle_at(&self, index: usize) -> Option<CoreHandle> {
        self.with_state_machine_handles(|machines| machines.get(index).cloned())
    }

    pub fn default_state_machine_index(&self) -> i32 {
        let index = self.base.default_state_machine_id() as usize;
        if index >= self.state_machine_count() {
            -1
        } else {
            index as i32
        }
    }

    pub fn nested_artboard_handle(&self, name: &str) -> Option<CoreHandle> {
        self.nested_artboards
            .iter()
            .find(|nested| {
                nested
                    .with(|object| {
                        object
                            .as_nested_artboard()
                            .is_some_and(|nested| nested.name() == name)
                    })
                    .unwrap_or(false)
            })
            .cloned()
    }

    pub fn nested_artboard_at_path(&self, path: &str) -> Option<CoreHandle> {
        let (artboard_name, rest) = path.split_once('/').unwrap_or((path, ""));
        if artboard_name.is_empty() {
            return None;
        }
        let nested = self.nested_artboard_handle(artboard_name)?;
        if rest.is_empty() {
            Some(nested)
        } else {
            let instance = nested
                .with(|object| object.as_nested_artboard()?.artboard_instance_handle(0))
                .flatten()?;
            instance.with_artboard(|instance| instance.nested_artboard_at_path(rest))
        }
    }

    pub fn set_frame_origin(&mut self, value: bool) {
        if value == self.frame_origin {
            return;
        }
        self.frame_origin = value;
        self.add_dirt(ComponentDirt::PATH, false);
    }

    fn take_base_for_callbacks(&mut self) -> ArtboardBase {
        let mut replacement = ArtboardBase::default();
        replacement
            .base
            .as_component_mut()
            .expect("Artboard Component")
            .bind_artboard_dirt(self.dirty_state.clone());
        std::mem::replace(&mut self.base, replacement)
    }

    pub fn deserialize(&mut self, property_key: u16, reader: &mut BinaryReader<'_>) -> bool {
        let mut base = self.take_base_for_callbacks();
        let result = base.deserialize(property_key, reader, self);
        self.base = base;
        match property_key {
            crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::WIDTH_PROPERTY_KEY => {
                self.original_width = self.width();
            }
            crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::HEIGHT_PROPERTY_KEY => {
                self.original_height = self.height();
            }
            _ => {}
        }
        result
    }

    pub fn claims_artboard_slot(&self, _import_stack: &mut ImportStack) -> bool {
        false
    }

    pub fn import(&mut self, import_stack: &mut ImportStack) -> StatusCode {
        let Some(artboard) = crate::mechanical_port::source::core::CoreObject::core(self).handle()
        else {
            return StatusCode::MissingObject;
        };
        if import_stack.latest_backboard_importer().is_none() {
            return StatusCode::MissingObject;
        }
        self.base
            .base
            .set_compose_transform_from_import(import_stack);
        // Component::import's Artboard branch operates on this already-borrowed
        // root directly, then continues to Core::import.
        debug_assert!(self.objects.is_empty());
        self.add_object(Some(artboard.clone()));
        let result =
            crate::mechanical_port::source::core::CoreObject::core_mut(self).import(import_stack);
        let backboard_importer = import_stack
            .latest_backboard_importer()
            .expect("Core import preserves the backboard importer");
        if result == StatusCode::Ok {
            backboard_importer.add_artboard(self);
        } else {
            backboard_importer.add_missing_artboard();
        }
        result
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_volume(&mut self, value: f32) {
        self.volume = value;
        for host in Rc::clone(&self.artboard_hosts).iter() {
            host.with_mut(|host| {
                let Some(host) = host.as_artboard_host_mut() else {
                    return;
                };
                for i in 0..host.artboard_count() as i32 {
                    if let Some(artboard) = host.artboard_instance(i) {
                        artboard.with_artboard_mut(|artboard| artboard.set_volume(value));
                    }
                }
            });
        }
    }

    pub fn set_host_opacity(&mut self, value: f32) {
        // Our layer: a CSS artboard holds a fade for its draw, so its children
        // re-propagate only when their own number moves.
        let (children, held) =
            crate::css_layout::group_opacity::split_host_fade(self.base.base.is_css_mode(), value);
        self.cells().set_held_opacity(held);
        if held >= 1.0 {
            self.group_picture.release();
        }
        if self.cells().host_opacity() == children {
            return;
        }
        self.cells().set_host_opacity(children);
        self.add_dirt(ComponentDirt::RENDER_OPACITY, true);
    }

    #[cfg(test)]
    pub fn clip_path(
        &mut self,
    ) -> std::cell::RefMut<
        '_,
        crate::mechanical_port::source::shapes::paint::shape_paint_path::ShapePaintPath,
    > {
        std::cell::RefMut::map(self.base.base.mutable_render_paths(), |paths| {
            &mut paths.world
        })
    }

    #[cfg(test)]
    pub fn background_path(
        &mut self,
    ) -> std::cell::RefMut<
        '_,
        crate::mechanical_port::source::shapes::paint::shape_paint_path::ShapePaintPath,
    > {
        std::cell::RefMut::map(self.base.base.mutable_render_paths(), |paths| {
            &mut paths.local
        })
    }

    #[cfg(feature = "tools")]
    pub fn on_layout_changed(&mut self, callback: Option<ArtboardCallback>) {
        self.layout_changed_callback = callback;
    }

    #[cfg(feature = "tools")]
    pub fn on_layout_dirty(&mut self, callback: Option<ArtboardCallback>) {
        self.layout_dirty_callback = callback;
        self.add_dirt(ComponentDirt::COMPONENTS, false);
    }

    #[cfg(feature = "tools")]
    pub fn on_transform_dirty(&mut self, callback: Option<ArtboardCallback>) {
        self.transform_dirty_callback = callback;
        self.add_dirt(ComponentDirt::COMPONENTS, false);
    }

    #[cfg(feature = "tools")]
    pub fn on_test_bounds(&mut self, callback: Option<TestBoundsCallback>) {
        self.test_bounds_callback = callback;
    }

    #[cfg(feature = "tools")]
    pub fn on_is_ancestor(&mut self, callback: Option<IsAncestorCallback>) {
        self.is_ancestor_callback = callback;
    }

    #[cfg(feature = "tools")]
    pub fn on_root_transform(&mut self, callback: Option<RootTransformCallback>) {
        self.root_transform_callback = callback;
    }

    pub fn audio_engine(&self) -> Option<AudioEngineRef> {
        self.audio_engine.clone()
    }

    pub fn audio_engine_handle(&self) -> Option<AudioEngineRef> {
        self.audio_engine()
    }

    pub fn set_audio_engine(&mut self, audio_engine: Option<AudioEngineRef>) {
        self.audio_engine = audio_engine.clone();
        for host in Rc::clone(&self.artboard_hosts).iter() {
            host.with_mut(|host| {
                let Some(host) = host.as_artboard_host_mut() else {
                    return;
                };
                for i in 0..host.artboard_count() as i32 {
                    if let Some(artboard) = host.artboard_instance(i) {
                        artboard.with_artboard_mut(|artboard| {
                            artboard.set_audio_engine(audio_engine.clone())
                        });
                    }
                }
            });
        }
    }

    pub fn is_ancestor(&mut self, artboard: Option<CoreHandle>) -> bool {
        let receiver = crate::mechanical_port::source::core::CoreObject::core(self).handle();
        let candidate_source = artboard.as_ref().and_then(|artboard| {
            if receiver.as_ref() == Some(artboard) {
                return self.artboard_source_handle();
            }
            artboard
                .with_downcast::<Artboard, _>(Artboard::artboard_source_handle)
                .flatten()
        });
        #[cfg(feature = "tools")]
        let candidate_id = artboard.as_ref().and_then(|candidate| {
            if receiver.as_ref() == Some(candidate) {
                Some(self.artboard_id())
            } else {
                candidate.with_downcast::<Artboard, _>(Artboard::artboard_id)
            }
        });
        self.is_ancestor_source(
            candidate_source,
            #[cfg(feature = "tools")]
            candidate_id,
        )
    }

    // Resolve the candidate once before following parents: it may be the
    // receiver whose checked mutable borrow is active on the caller's stack.
    fn is_ancestor_source(
        &mut self,
        candidate_source: Option<CoreHandle>,
        #[cfg(feature = "tools")] candidate_id: Option<u16>,
    ) -> bool {
        if candidate_source.is_some() && candidate_source == self.artboard_source {
            return true;
        }
        if let Some(parent) = self.parent_artboard() {
            return parent
                .with_downcast_mut::<Artboard, _>(|parent| {
                    parent.is_ancestor_source(
                        candidate_source,
                        #[cfg(feature = "tools")]
                        candidate_id,
                    )
                })
                .unwrap_or(false);
        }
        #[cfg(feature = "tools")]
        if let (Some(callback), Some(id)) = (self.is_ancestor_callback, candidate_id) {
            if callback(self.callback_user_data, id) == 1 {
                return true;
            }
        }
        false
    }

    pub fn changed(&mut self) {
        self.dirty_state.changed();
    }

    pub fn change_serial(&self) -> u32 {
        self.dirty_state.change_serial()
    }

    fn has_parent_focus_data(focus_data: &CoreHandle) -> bool {
        let mut current = focus_data
            .with(|focus_data| focus_data.component_parent_handle())
            .flatten();
        while let Some(parent) = current {
            let contains_other_focus = parent
                .with(|parent| {
                    parent.as_node().is_some_and(|node| {
                        node.children().iter().any(|child| {
                            child != focus_data
                                && child
                                    .with(|child| {
                                        child.as_any().downcast_ref::<FocusData>().is_some()
                                    })
                                    .unwrap_or(false)
                        })
                    })
                })
                .unwrap_or(false);
            if contains_other_focus {
                return true;
            }
            current = parent
                .with(|parent| parent.component_parent_handle())
                .flatten();
        }
        false
    }

    pub fn root_focus_data_count(&self) -> usize {
        self.objects
            .iter()
            .flatten()
            .filter(|object| {
                object
                    .with(|object| object.as_any().downcast_ref::<FocusData>().is_some())
                    .unwrap_or(false)
                    && !Self::has_parent_focus_data(object)
            })
            .count()
    }

    pub fn root_focus_data_at(&self, index: usize) -> Option<CoreHandle> {
        self.objects
            .iter()
            .flatten()
            .filter(|object| {
                object
                    .with(|object| object.as_any().downcast_ref::<FocusData>().is_some())
                    .unwrap_or(false)
                    && !Self::has_parent_focus_data(object)
            })
            .nth(index)
            .cloned()
    }

    fn build_focus_tree_visit(
        focus_manager: &RuntimeFocusManagerHandle,
        component: CoreHandle,
        focus_node: Option<FocusNodeRef>,
    ) {
        let nested_animations = component
            .with(|component| {
                component
                    .as_nested_artboard()
                    .map(|nested| nested.nested_animations().to_vec())
            })
            .flatten();
        if let Some(animations) = nested_animations {
            let mut rewired = false;
            for animation in animations {
                animation.with_downcast_mut::<NestedStateMachine, _>(|nested_state_machine| {
                    if let Some(instance) = nested_state_machine.state_machine_instance() {
                        instance.with_instance_mut(|instance| {
                            if !instance
                                .focus_manager()
                                .is_some_and(|current| current.ptr_eq(focus_manager))
                            {
                                instance.set_external_focus_manager_handle(focus_manager.clone());
                                rewired = true;
                            }
                        });
                    }
                });
            }
            NestedArtboard::sync_nested_focus_tree_occurrence(
                &component,
                focus_node.clone(),
                true,
                rewired,
            );
        } else {
            component.with_downcast_mut::<ArtboardComponentList, _>(|list| {
                list.ensure_list_scope_focus_node(focus_manager.clone(), focus_node.clone());
            });
        }
        let children = component
            .with(|component| {
                component
                    .as_container_component()
                    .map(|container| container.children().to_vec())
            })
            .flatten()
            .unwrap_or_default();
        Self::build_focus_tree_children(focus_manager, children, focus_node);
    }

    fn build_focus_tree_children(
        focus_manager: &RuntimeFocusManagerHandle,
        children: Vec<CoreHandle>,
        focus_node: Option<FocusNodeRef>,
    ) {
        let direct_focus_data = children
            .iter()
            .find(|child| child.is_type_of(FocusData::TYPE_KEY));
        let recurse_with = direct_focus_data
            .and_then(|focus_data| {
                focus_data
                    .with_mut(|focus_data| {
                        focus_data
                            .as_any_mut()
                            .downcast_mut::<FocusData>()
                            .map(|focus_data| focus_data.focus_node())
                    })
                    .flatten()
            })
            .map(|node| {
                focus_manager.with_focus_manager_mut(|manager| {
                    manager.add_child(focus_node.clone(), node.clone(), None)
                });
                node
            })
            .or(focus_node);
        for child in children {
            if child.is_type_of(FocusData::TYPE_KEY) {
                continue;
            }
            Self::build_focus_tree_visit(focus_manager, child, recurse_with.clone());
        }
    }

    pub fn build_focus_tree_handle(
        root: &CoreHandle,
        focus_manager: Option<RuntimeFocusManagerHandle>,
        parent_focus_node: Option<FocusNodeRef>,
    ) {
        let Some(focus_manager) = focus_manager else {
            return;
        };
        #[cfg(any(test, feature = "testing"))]
        FOCUS_TREE_BUILDS.with(|count| count.set(count.get() + 1));
        let effective_parent = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.focus_tree_deferred = false;
                artboard.active_focus_manager = Some(focus_manager.downgrade());
                #[cfg(feature = "tools")]
                let effective = {
                    if let Some(parent) = parent_focus_node.clone() {
                        artboard.external_parent_focus_node = Some(parent);
                    }
                    parent_focus_node.or_else(|| artboard.external_parent_focus_node.clone())
                };
                #[cfg(not(feature = "tools"))]
                let effective = parent_focus_node;
                artboard.focus_tree_parent = effective.clone();
                effective
            })
            .expect("focus tree root is a live Artboard");
        // Release the root before visiting children: their synchronous focus
        // callbacks consult this same Artboard's active manager.
        Self::build_focus_tree_visit(&focus_manager, root.clone(), effective_parent);
    }

    pub fn build_focus_tree_from_parent_handle(root: &CoreHandle, parent: Option<FocusNodeRef>) {
        let Some(parent) = parent else {
            return;
        };
        let Some(manager) = parent.borrow().manager() else {
            return;
        };
        Self::build_focus_tree_handle(root, Some(manager), Some(parent));
    }

    pub fn cleanup_focus_tree_handle(root: &CoreHandle) {
        let Some((manager, objects, nested_artboards, component_lists)) = root
            .with_downcast::<Artboard, _>(|artboard| {
                Some((
                    artboard.focus_manager()?,
                    artboard.objects.clone(),
                    artboard.nested_artboards.view().to_vec(),
                    artboard.component_lists.view().to_vec(),
                ))
            })
            .flatten()
        else {
            return;
        };
        Self::cleanup_focus_tree_contents(&manager, objects, nested_artboards, component_lists);
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.active_focus_manager = artboard
                .owned_focus_manager
                .as_ref()
                .map(RuntimeFocusManagerHandle::downgrade)
        });
    }

    fn cleanup_focus_tree_contents(
        manager: &RuntimeFocusManagerHandle,
        objects: Vec<Option<CoreHandle>>,
        nested_artboards: Vec<CoreHandle>,
        component_lists: Vec<CoreHandle>,
    ) {
        for object in objects.iter().flatten() {
            if !object.is_type_of(FocusData::TYPE_KEY) {
                continue;
            }
            // Cleanup must not lazily construct a focus node: initialization
            // computes bounds through hosts that may be unbinding this row.
            let Some(node) = object
                .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                .flatten()
            else {
                continue;
            };
            let should_remove = {
                let node = node.borrow();
                match node.manager() {
                    Some(owner) => owner.ptr_eq(manager),
                    None => false,
                }
            };
            if should_remove {
                // removeChild may synchronously blur this very FocusData.
                manager.with_focus_manager_mut(|manager| manager.remove_child(&node));
            } else if node.borrow().manager().is_none() && node.borrow().parent().is_some() {
                crate::mechanical_port::source::input::focus_node::FocusNode::remove_from_parent(
                    &node,
                );
            }
        }
        for nested_host in nested_artboards {
            let nested = nested_host
                .with(|nested| nested.nested_artboard_instance_handle())
                .flatten();
            if let Some(nested) = nested {
                let shares_manager = nested.with_artboard(|nested| {
                    nested
                        .focus_manager()
                        .as_ref()
                        .is_some_and(|nested_manager| nested_manager.ptr_eq(&manager))
                });
                if shares_manager {
                    nested.cleanup_focus_tree();
                }
            }
        }
        for list in &component_lists {
            let instances = list
                .with(|list| {
                    let host = list.as_artboard_host()?;
                    Some(
                        (0..host.artboard_count() as i32)
                            .filter_map(|index| host.artboard_instance(index))
                            .collect::<Vec<_>>(),
                    )
                })
                .flatten()
                .unwrap_or_default();
            for nested in instances {
                let shares_manager = nested.with_artboard(|nested| {
                    nested
                        .focus_manager()
                        .as_ref()
                        .is_some_and(|nested_manager| nested_manager.ptr_eq(&manager))
                });
                if shares_manager {
                    nested.cleanup_focus_tree();
                }
            }
        }
        for list in component_lists {
            list.with_downcast_mut::<ArtboardComponentList, _>(
                ArtboardComponentList::remove_list_scope_focus_node,
            );
        }
    }

    #[cfg(feature = "tools")]
    pub fn set_external_parent_focus_node(&mut self, node: Option<FocusNodeRef>) {
        self.external_parent_focus_node = node;
    }

    #[cfg(feature = "tools")]
    pub fn external_parent_focus_node(&self) -> Option<FocusNodeRef> {
        self.external_parent_focus_node.clone()
    }

    #[cfg(feature = "tools")]
    pub fn collapse_single(&mut self, value: bool) {
        self.base
            .base
            .as_component_mut()
            .expect("Artboard inherits Component")
            .collapse(value);
    }

    pub fn build_semantic_tree_handle(
        root: &CoreHandle,
        semantic_manager: Option<RuntimeSemanticManagerHandle>,
        parent_semantic_node: Option<SemanticNodeRef>,
    ) {
        let Some(semantic_manager) = semantic_manager else {
            return;
        };
        let boundary = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.active_semantic_manager = Some(semantic_manager.clone());
                if artboard.host().is_none() {
                    return None;
                }
                if artboard.semantic_boundary_node.is_none() {
                    let boundary = SemanticNode::new(0);
                    {
                        let mut node = boundary.borrow_mut();
                        node.is_boundary_node = true;
                        node.boundary_artboard = Some(root.clone());
                    }
                    artboard.semantic_boundary_node = Some(boundary);
                }
                artboard.semantic_boundary_node.clone()
            })
            .expect("live semantic Artboard");
        let mut effective_parent = parent_semantic_node.clone();
        if let Some(boundary) = boundary {
            semantic_manager.add_child(parent_semantic_node, boundary.clone());
            root.with_downcast_mut::<Artboard, _>(Artboard::mark_semantic_boundary_transform_dirty);
            effective_parent = Some(boundary);
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.semantic_tree_parent = effective_parent.clone();
        });

        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .expect("live semantic Artboard");
        for object in objects.into_iter().flatten() {
            if !object.is_type_of(crate::mechanical_port::source::generated::semantic::semantic_data_base::SemanticDataBase::TYPE_KEY) {
                continue;
            }
            object.with_mut(|candidate| {
                let semantic_data = candidate.as_semantic_data_mut().expect("SemanticData");
                let node = semantic_data
                    .register_with_manager(semantic_manager.clone(), effective_parent.clone());
                debug_assert!(
                    semantic_data
                        .existing_semantic_node()
                        .is_some_and(|n| Rc::ptr_eq(&n, &node))
                );
            });
        }

        let nested_artboards = root
            .with_downcast::<Artboard, _>(|artboard| artboard.nested_artboards.view().to_vec())
            .expect("live semantic Artboard");
        for nested_host in nested_artboards {
            let parent = SemanticData::find_closest_semantic_node_handle(Some(nested_host.clone()))
                .or_else(|| effective_parent.clone());
            let nested = nested_host
                .with(|nested| nested.nested_artboard_instance_handle())
                .flatten();
            if let Some(nested) = nested {
                if !nested.with_artboard(|nested| nested.semantic_manager_is(&semantic_manager)) {
                    nested.cleanup_semantic_tree();
                    nested.build_semantic_tree(Some(semantic_manager.clone()), parent);
                }
            }
        }
        let lists = root
            .with_downcast::<Artboard, _>(|artboard| artboard.component_lists.view().to_vec())
            .expect("live semantic Artboard");
        for list in lists {
            let parent = SemanticData::find_closest_semantic_node_handle(Some(list.clone()))
                .or_else(|| effective_parent.clone());
            let mut index = 0;
            loop {
                let count = list
                    .with(|list| {
                        list.as_artboard_host()
                            .expect("component list host")
                            .artboard_count()
                    })
                    .expect("live component list");
                if index >= count {
                    break;
                }
                let nested = list
                    .with(|list| {
                        list.as_artboard_host()
                            .expect("component list host")
                            .artboard_instance(index as i32)
                    })
                    .flatten();
                if let Some(nested) = nested {
                    if !nested.with_artboard(|nested| nested.semantic_manager_is(&semantic_manager))
                    {
                        nested.cleanup_semantic_tree();
                        nested.build_semantic_tree(Some(semantic_manager.clone()), parent.clone());
                    }
                    // Nuxie: late semantics uses the same row/host collapse
                    // reconciliation as sleep, wake and instance attachment.
                    if list
                        .with_downcast::<ArtboardComponentList, _>(|l| {
                            l.live_move_collapse_enabled()
                        })
                        .unwrap_or(false)
                    {
                        ArtboardComponentList::reconcile_row_collapse_occurrence(
                            &list,
                            index as i32,
                            &nested,
                        );
                    }
                }
                index += 1;
            }
        }
    }

    fn semantic_manager_is(&self, manager: &RuntimeSemanticManagerHandle) -> bool {
        self.active_semantic_manager
            .as_ref()
            .is_some_and(|current| current.ptr_eq(manager))
    }

    pub fn cleanup_semantic_tree_handle(root: &CoreHandle) {
        let Some(manager) = root
            .with_downcast::<Artboard, _>(|artboard| artboard.active_semantic_manager.clone())
            .flatten()
        else {
            return;
        };
        let nested_artboards = root
            .with_downcast::<Artboard, _>(|artboard| artboard.nested_artboards.view().to_vec())
            .expect("live semantic Artboard");
        for nested_host in nested_artboards {
            let nested = nested_host
                .with(|nested| nested.nested_artboard_instance_handle())
                .flatten();
            if let Some(nested) = nested {
                if nested.with_artboard(|nested| nested.semantic_manager_is(&manager)) {
                    nested.cleanup_semantic_tree();
                }
            }
        }
        let lists = root
            .with_downcast::<Artboard, _>(|artboard| artboard.component_lists.view().to_vec())
            .expect("live semantic Artboard");
        for list in lists {
            let mut index = 0;
            loop {
                let count = list
                    .with(|list| {
                        list.as_artboard_host()
                            .expect("component list host")
                            .artboard_count()
                    })
                    .expect("live component list");
                if index >= count {
                    break;
                }
                let nested = list
                    .with(|list| {
                        list.as_artboard_host()
                            .expect("component list host")
                            .artboard_instance(index as i32)
                    })
                    .flatten();
                if let Some(nested) = nested {
                    if nested.with_artboard(|nested| nested.semantic_manager_is(&manager)) {
                        nested.cleanup_semantic_tree();
                    }
                }
                index += 1;
            }
        }
        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .expect("live semantic Artboard");
        for object in objects.into_iter().flatten() {
            if object.is_type_of(crate::mechanical_port::source::generated::semantic::semantic_data_base::SemanticDataBase::TYPE_KEY) {
                object.with_mut(|object| object.as_semantic_data_mut().expect("SemanticData").detach_if_managed_by(&manager));
            }
        }
        let boundary = root
            .with_downcast::<Artboard, _>(|artboard| artboard.semantic_boundary_node.clone())
            .flatten();
        if let Some(boundary) = boundary {
            let managed_here = boundary
                .borrow()
                .manager()
                .as_ref()
                .is_some_and(|owner| owner.ptr_eq(&manager));
            if managed_here {
                manager.remove_child(&boundary);
            }
        }
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.semantic_boundary_node = None;
            artboard.semantic_tree_parent = None;
            artboard.active_semantic_manager = None;
        });
    }

    pub fn is_host_collapsed(&self) -> bool {
        self.host().is_some_and(|host| {
            host.with(|host| host.component_is_collapsed())
                .unwrap_or(false)
        })
    }

    /// Our layer: this artboard's host is at `visibility: hidden`
    /// (css_layout/visibility.rs), so what it holds is not read. Upstream's
    /// hidden flag on a host leaves its content read, so only this half of
    /// the host's `is_hidden` counts here.
    pub(crate) fn is_host_hidden_in_place(&self) -> bool {
        self.host().is_some_and(|host| {
            host.with(|host| {
                host.as_drawable()
                    .is_some_and(|drawable| drawable.is_hidden_in_place())
            })
            .unwrap_or(false)
        })
    }

    pub fn sync_semantic_boundary_handle(root: &CoreHandle) {
        let collapsed = root
            .with_downcast::<Artboard, _>(Artboard::is_host_collapsed)
            .expect("live semantic Artboard");
        Self::sync_semantic_boundary_with_host_state(root, collapsed);
    }

    // A synchronous collapse hook already owns the host mutably. Its just-set
    // state is authoritative; do not reborrow that same host to read it back.
    pub(crate) fn sync_semantic_boundary_with_host_state(root: &CoreHandle, collapsed: bool) {
        let (manager, boundary) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.active_semantic_manager.clone(),
                    artboard.semantic_boundary_node.clone(),
                )
            })
            .expect("live semantic Artboard");
        let (Some(manager), Some(boundary)) = (manager, boundary) else {
            return;
        };
        if !boundary.borrow().children().is_empty() {
            manager.with_semantic_manager_mut(|manager| {
                manager.mark_dirty(crate::source::semantic::semantic_dirt::SemanticDirt::STRUCTURE)
            });
        }
        if !collapsed {
            root.with_downcast_mut::<Artboard, _>(Artboard::mark_semantic_boundary_transform_dirty);
        }
    }

    pub fn mark_semantic_boundary_transform_dirty(&mut self) {
        if let (Some(boundary), Some(manager)) = (
            self.semantic_boundary_node.as_ref(),
            self.active_semantic_manager.as_ref(),
        ) {
            manager.with_semantic_manager_mut(|manager| {
                manager.mark_boundary_dirty(boundary.borrow().id())
            });
        }
    }

    fn clone_object_data_binds(
        data_binds: &[CoreHandle],
        object: Option<&CoreHandle>,
        clone: Option<CoreHandle>,
        arena: &CoreArena,
        container: &DataBindContainer,
    ) -> Option<()> {
        for data_bind_handle in data_binds {
            let matches = data_bind_handle
                .with(|data_bind| {
                    data_bind
                        .as_data_bind()
                        .is_some_and(|data_bind| data_bind.target().as_ref() == object)
                })
                .unwrap_or(false);
            if !matches {
                continue;
            }
            let clone_handle = crate::mechanical_port::source::data_bind::data_bind::DataBind::clone_with_target_into(data_bind_handle, clone.clone(), arena)?;
            container.add_data_bind(clone_handle);
        }
        Some(())
    }

    fn sync_instance_value_binds_handle(root: &CoreHandle) {
        use crate::mechanical_port::source::{
            data_bind::data_bind::DataBind, viewmodel::viewmodel_instance::ViewModelInstance,
        };
        let container = root.data_bind_container().expect("live Artboard container");
        if container.is_processing_data_binds() {
            root.with_downcast_mut::<Self, _>(|artboard| {
                artboard.instance_value_binds_pending = true
            });
            return;
        }
        let instance = container
            .data_bind_context()
            .and_then(|context| context.with_context(DataContext::main_view_model_instance));
        let previous_source = root
            .with_downcast::<Self, _>(|artboard| artboard.instance_value_binds_source.clone())
            .flatten();
        if instance == previous_source {
            return;
        }
        let previous = container.data_binds().to_vec();
        for bind in previous {
            if bind
                .with(|bind| {
                    bind.as_data_bind()
                        .is_some_and(DataBind::is_instance_value_bind)
                })
                .unwrap_or(false)
            {
                container.remove_and_delete_data_bind(&bind);
            }
        }
        root.with_downcast_mut::<Self, _>(|artboard| {
            artboard.instance_value_binds_source = instance.clone()
        });
        let Some(instance) = instance else {
            return;
        };
        let binds = instance
            .with_downcast::<ViewModelInstance, _>(|instance| instance.value_data_binds().to_vec())
            .unwrap_or_default();
        let arena = root.retain_arena().expect("live Artboard arena");
        for bind in binds {
            let target = bind
                .with(|bind| bind.as_data_bind().and_then(DataBind::target))
                .flatten();
            let cloned = DataBind::clone_with_target_into(&bind, target, &arena)
                .expect("live instance value bind");
            cloned.with_mut(|bind| bind.as_data_bind_mut().unwrap().mark_instance_value_bind());
            container.add_data_bind(cloned);
        }
    }

    pub fn main_view_model_instance_changed_handle(root: &CoreHandle) {
        root.artboard_dirty_handle()
            .expect("Artboard dirty state")
            .wake_if_quiet_row();
        Self::sync_instance_value_binds_handle(root);
    }

    pub fn data_binds_processed_handle(root: &CoreHandle) {
        let pending = root
            .with_downcast_mut::<Self, _>(|artboard| {
                std::mem::take(&mut artboard.instance_value_binds_pending)
            })
            .unwrap_or(false);
        if pending {
            Self::sync_instance_value_binds_handle(root);
        }
    }

    pub fn internal_data_context_handle(root: &CoreHandle, value: RuntimeDataContextHandle) {
        // Hosts read their parent's context while binding; install it before
        // recursing, then walk the existing binds afterwards.
        let hosts = root
            .with_downcast_mut::<Artboard, _>(|artboard| {
                artboard
                    .data_bind_container
                    .set_data_bind_context(Some(value.clone()));
                Rc::clone(&artboard.artboard_hosts)
            })
            .expect("live Artboard");
        Self::sync_instance_value_binds_handle(root);
        for host in hosts.iter() {
            let instance = host
                .with(|owner| {
                    owner
                        .as_artboard_host()
                        .expect("ArtboardHost owner")
                        .data_bind_path_referencer()
                        .with_data_bind_path_mut(|path| {
                            value.with_context(|context| context.get_instance_from_path(Some(path)))
                        })
                        .flatten()
                })
                .flatten();
            if host.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY) {
                crate::source::shapes::paint::paint_image::PaintImage::internal_data_context_occurrence(&host, value.clone());
                continue;
            }
            if host.is_type_of(
                crate::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY,
            ) {
                if let Some(instance) = instance {
                    NestedArtboard::bind_view_model_instance_occurrence(
                        host,
                        Some(instance),
                        Some(value.clone()),
                    );
                } else {
                    NestedArtboard::internal_data_context_occurrence(host, Some(value.clone()));
                }
                continue;
            }
            if host.is_type_of(crate::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY) {
                // List bindViewModelInstance is intentionally a no-op upstream.
                if instance.is_none() {
                    ArtboardComponentList::internal_data_context_occurrence(host, value.clone());
                }
                continue;
            }
            host.with_mut(|host| {
                if let Some(host) = host.as_artboard_host_mut() {
                    if let Some(instance) = instance {
                        host.bind_view_model_instance(instance, value.clone());
                    } else {
                        host.internal_data_context(value.clone());
                    }
                }
            });
        }
        let container = crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainerOwner::Authored(root.clone());
        container.bind_data_binds_from_current_context();
        container.sort_data_binds();
        for consumer in Self::host_data_context_consumers_handle(root).iter() {
            consumer.host_data_context(Some(value.clone()));
        }
        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.scripted_objects.view().to_vec())
            .expect("live Artboard");
        for object in objects {
            object.with_mut(|object| {
                if let Some(object) = object.as_scripted_object_mut() {
                    object.set_data_context(Some(value.clone()));
                }
            });
        }
        Self::init_scripted_objects_handle(root);
        let interpolators = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .scripted_interpolators
                    .borrow()
                    .values()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("live Artboard");
        for interpolator in interpolators {
            interpolator.set_data_context(Some(value.clone()));
        }
    }

    pub fn bind_handle(root: &CoreHandle) {
        if let Some(context) = root
            .with_downcast::<Artboard, _>(Artboard::data_context)
            .flatten()
        {
            Self::internal_data_context_handle(root, context);
        }
    }

    pub fn clear_data_context_handle(root: &CoreHandle) {
        let context = root
            .with_downcast::<Artboard, _>(Artboard::data_context)
            .flatten();
        if let Some(context) = context {
            context.with_context_mut(|context| context.remove_dependent_container(root));
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.data_bind_container.set_data_bind_context(None);
            });
            Self::sync_instance_value_binds_handle(root);
        }
        let (hosts, objects) = root
            .with_downcast::<Artboard, _>(|artboard| {
                (
                    Rc::clone(&artboard.artboard_hosts),
                    artboard.scripted_objects.view().to_vec(),
                )
            })
            .expect("live Artboard");
        for host in hosts.iter() {
            if host.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY) {
                crate::source::shapes::paint::paint_image::PaintImage::clear_data_context_occurrence(host);
                continue;
            }
            if host.is_type_of(
                crate::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY,
            ) {
                NestedArtboard::clear_data_context_occurrence(host);
                continue;
            }
            host.with_mut(|host| {
                if let Some(host) = host.as_artboard_host_mut() {
                    host.clear_data_context();
                }
            });
        }
        for consumer in Self::host_data_context_consumers_handle(root).iter() {
            consumer.host_data_context(None);
        }
        for object in objects {
            object.with_mut(|object| {
                if let Some(object) = object.as_scripted_object_mut() {
                    object.reset_lua_init();
                }
            });
        }
        let interpolators = root
            .with_downcast::<Artboard, _>(|artboard| {
                artboard
                    .scripted_interpolators
                    .borrow()
                    .values()
                    .filter_map(|interpolator| interpolator.get())
                    .collect::<Vec<_>>()
            })
            .expect("live Artboard");
        for interpolator in interpolators {
            interpolator.with_mut(|object| {
                if let Some(object) = object.as_scripted_object_mut() {
                    object.reset_lua_init();
                }
            });
        }
    }

    pub fn unbind_handle(root: &CoreHandle) {
        Self::clear_data_context_handle(root);
        crate::mechanical_port::source::data_bind::data_bind_container::DataBindContainerOwner::Authored(root.clone()).unbind_data_binds();
        let hosts = root
            .with_downcast::<Artboard, _>(|artboard| Rc::clone(&artboard.artboard_hosts))
            .expect("live Artboard");
        for host in hosts.iter() {
            if host.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY) {
                crate::source::shapes::paint::paint_image::PaintImage::unbind_occurrence(host);
                continue;
            }
            if host.is_type_of(
                crate::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY,
            ) {
                NestedArtboard::unbind_occurrence(host);
                continue;
            }
            if host.is_type_of(crate::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY) {
                ArtboardComponentList::unbind_occurrence(host);
                continue;
            }
            host.with_mut(|host| {
                if let Some(host) = host.as_artboard_host_mut() {
                    host.unbind();
                }
            });
        }
    }

    pub fn bind_view_model_instance_handle(
        root: &CoreHandle,
        instance: Option<CoreHandle>,
        parent: Option<RuntimeDataContextHandle>,
    ) {
        let Some(instance) = instance else {
            Self::unbind_handle(root);
            return;
        };
        Self::set_view_model_instance_handle(root, instance);
        let context = root
            .with_downcast::<Artboard, _>(Artboard::data_context)
            .flatten()
            .expect("set_view_model_instance creates a context");
        if let Some(parent) = parent {
            context.with_context_mut(|context| context.set_parent(Some(parent)));
        }
        Self::internal_data_context_handle(root, context);
    }

    pub fn set_view_model_instance_handle(root: &CoreHandle, instance: CoreHandle) {
        let context = root
            .with_downcast::<Artboard, _>(Artboard::data_context)
            .flatten();
        if let Some(context) = context {
            context.set_main_view_model_instance(Some(instance));
        } else {
            let context = RuntimeDataContextHandle::new(DataContext::new(Some(instance)));
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard
                    .data_bind_container
                    .set_data_bind_context(Some(context.clone()));
            });
            context.with_context_mut(|context| context.add_dependent_container(root.clone()));
        }
    }

    pub fn bind_view_model_instances_handle(
        root: &CoreHandle,
        instances: Vec<CoreHandle>,
        parent: Option<RuntimeDataContextHandle>,
    ) {
        if instances.is_empty() {
            Self::unbind_handle(root);
            return;
        }
        Self::clear_data_context_handle(root);
        let context = RuntimeDataContextHandle::new(DataContext::from_instances(
            instances.into_iter().map(Some).collect(),
        ));
        context.with_context_mut(|context| {
            context.add_dependent_container(root.clone());
            context.set_parent(parent);
        });
        Self::internal_data_context_handle(root, context);
    }

    pub fn relink_data_context_handle(root: &CoreHandle) {
        root.artboard_dirty_handle()
            .expect("Artboard dirty state")
            .wake_if_quiet_row();
        let Some(context) = root
            .with_downcast::<Artboard, _>(Artboard::data_context)
            .flatten()
        else {
            return;
        };
        let hosts = root
            .with_downcast::<Artboard, _>(|artboard| Rc::clone(&artboard.artboard_hosts))
            .expect("live Artboard");
        for host in hosts.iter() {
            let resolved = host
                .with(|owner| {
                    owner
                        .as_artboard_host()
                        .expect("ArtboardHost owner")
                        .data_bind_path_referencer()
                        .with_data_bind_path_mut(|path| {
                            context
                                .with_context(|context| context.get_instance_from_path(Some(path)))
                        })
                        .flatten()
                })
                .flatten();
            let value =
                resolved.or_else(|| context.with_context(DataContext::main_view_model_instance));
            if host.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY) {
                crate::source::shapes::paint::paint_image::PaintImage::relink_data_context_occurrence(&host, value);
                continue;
            }
            if host.is_type_of(
                crate::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY,
            ) {
                NestedArtboard::relink_data_context_occurrence(host, value);
                continue;
            }
            host.with_mut(|host| {
                if let Some(host) = host.as_artboard_host_mut() {
                    host.relink_data_context(value);
                }
            });
        }
        for consumer in Self::host_data_context_consumers_handle(root).iter() {
            consumer.relink_host_data_context();
        }
    }

    fn unbind_for_drop(&mut self) {
        self.clear_data_context_for_drop();
        self.data_bind_container.unbind_data_binds();
        for host in Rc::clone(&self.artboard_hosts).iter() {
            if host.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY) {
                crate::source::shapes::paint::paint_image::PaintImage::unbind_occurrence(host);
                continue;
            }
            if host.is_type_of(
                crate::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY,
            ) {
                NestedArtboard::unbind_occurrence(host);
                continue;
            }
            if host.is_type_of(crate::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY) {
                ArtboardComponentList::unbind_occurrence(host);
                continue;
            }
            host.with_mut(|host| {
                if let Some(host) = host.as_artboard_host_mut() {
                    host.unbind();
                }
            });
        }
    }

    fn clear_data_context_for_drop(&mut self) {
        if let Some(context) = self.data_context() {
            if let Some(owner) =
                crate::mechanical_port::source::core::CoreObject::core(self).handle()
            {
                context.with_context_mut(|context| {
                    context.remove_dependent_container(&owner);
                });
            }
            self.data_bind_container.set_data_bind_context(None);
            // This is clearDataContext's sync with a null main instance. The
            // dying artboard cannot be borrowed through its retired handle.
            if self.data_bind_container.is_processing_data_binds() {
                self.instance_value_binds_pending = true;
            } else if self.instance_value_binds_source.is_some() {
                let previous = self.data_bind_container.data_binds().to_vec();
                for bind in previous {
                    if bind
                        .with(|bind| {
                            bind.as_data_bind()
                                .is_some_and(|bind| bind.is_instance_value_bind())
                        })
                        .unwrap_or(false)
                    {
                        self.data_bind_container.remove_and_delete_data_bind(&bind);
                    }
                }
                self.instance_value_binds_source = None;
            }
        }
        for host in Rc::clone(&self.artboard_hosts).iter() {
            if host.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY) {
                crate::source::shapes::paint::paint_image::PaintImage::clear_data_context_occurrence(host);
                continue;
            }
            if host.is_type_of(
                crate::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY,
            ) {
                NestedArtboard::clear_data_context_occurrence(host);
                continue;
            }
            host.with_mut(|host| {
                if let Some(host) = host.as_artboard_host_mut() {
                    host.clear_data_context();
                }
            });
        }
        for consumer in Rc::clone(&self.host_data_context_consumers).iter() {
            consumer.host_data_context(None);
        }
        for scripted_object in self.scripted_objects.view().to_vec() {
            scripted_object.with_mut(|scripted_object| {
                if let Some(scripted_object) = scripted_object.as_scripted_object_mut() {
                    scripted_object.reset_lua_init();
                }
            });
        }
    }

    pub fn global_view_model_instance(&self, name: &str) -> Option<CoreHandle> {
        let context = self.data_context()?;
        let file = self.artboard_file()?;
        let slot = file.with_file(|file| file.view_model_id(name))?;
        context.with_context(|context| context.instance_for_slot(slot))
    }

    pub fn set_global_view_model_instance(
        &mut self,
        name: &str,
        instance: Option<CoreHandle>,
    ) -> bool {
        let Some(file) = self.artboard_file() else {
            return false;
        };
        let Some((slot_key, count, slot_view_model)) = file.with_file(|file| {
            let slot_key = file.view_model_id(name);
            (
                slot_key,
                file.view_model_count(),
                file.view_model(slot_key as usize),
            )
        }) else {
            return false;
        };
        if slot_key >= count as u32 {
            return false;
        }
        let Some(slot_view_model) = slot_view_model else {
            return false;
        };
        if slot_view_model
            .with_downcast::<crate::mechanical_port::source::viewmodel::viewmodel::ViewModel, _>(
                |view_model| view_model.base.view_model_type(),
            )
            != Some(crate::mechanical_port::source::view_model_type::ViewModelType::Global as u32)
        {
            return false;
        }
        if self.data_context().is_none() {
            if instance.is_none() {
                return true;
            }
            let context = RuntimeDataContextHandle::new(DataContext::new(None));
            self.data_bind_container
                .set_data_bind_context(Some(context.clone()));
            if let Some(owner) =
                crate::mechanical_port::source::core::CoreObject::core(self).handle()
            {
                context.with_context_mut(|context| context.add_dependent_container(owner));
            }
        }
        self.data_context().unwrap().with_context_mut(|context| {
            context.set_view_model_instance_for_slot(slot_key, instance)
        });
        true
    }

    pub fn find_handle<T: crate::mechanical_port::source::core::CoreType>(
        &self,
        name: &str,
    ) -> Option<CoreHandle> {
        let own_handle = crate::mechanical_port::source::core::CoreObject::core(self).handle();
        self.objects.iter().flatten().find_map(|object| {
            if !object.is_type_of(T::TYPE_KEY) {
                return None;
            }
            let matches = if own_handle.as_ref() == Some(object) {
                self.name() == name
            } else {
                object.with(|candidate| {
                    candidate
                        .as_component()
                        .is_some_and(|component| component.name() == name)
                })?
            };
            matches.then(|| object.clone())
        })
    }

    pub fn count<T: crate::mechanical_port::source::core::CoreType>(&self) -> usize {
        self.objects
            .iter()
            .flatten()
            .filter(|object| object.is_type_of(T::TYPE_KEY))
            .count()
    }

    pub fn object_handle_at<T: crate::mechanical_port::source::core::CoreType>(
        &self,
        index: usize,
    ) -> Option<CoreHandle> {
        self.objects
            .iter()
            .flatten()
            .filter(|object| object.is_type_of(T::TYPE_KEY))
            .nth(index)
            .cloned()
    }

    pub fn object_index(&self, component: &CoreHandle) -> i32 {
        self.objects
            .iter()
            .position(|object| object.as_ref().is_some_and(|object| object == component))
            .map_or(-1, |index| index as i32)
    }

    pub fn find_all_handles<T: crate::mechanical_port::source::core::CoreType>(
        &self,
    ) -> Vec<CoreHandle> {
        self.objects
            .iter()
            .flatten()
            .filter(|object| object.is_type_of(T::TYPE_KEY))
            .cloned()
            .collect()
    }

    fn clone_instance_definition(&self) -> Box<ArtboardInstance> {
        let mut clone = Box::new(ArtboardInstance::default());
        let mut base = clone.base.take_base_for_callbacks();
        base.copy(&self.base, &mut clone.base);
        clone.base.base = base;
        // Nuxie: a transform track or binding found at import marks the
        // definition's root; its instances keep that CSS stacking mark, as a
        // component's clone_core does (css_layout/hosted_frame.rs).
        clone
            .base
            .base
            .base
            .copy_css_transform_authored(&self.base.base);
        clone.base.factory = self.factory.clone();
        clone.base.file = self.file.clone();
        clone.base.scripting_vm = self.scripting_vm.clone();
        clone.base.frame_origin = self.frame_origin;
        clone.base.is_instance = true;
        clone.base.original_width = self.original_width;
        clone.base.original_height = self.original_height;
        clone.base.definition_owner = Some(if let Some(source) = self.artboard_source.as_ref() {
            source
                .retain_arena()
                .expect("live Artboard source definition")
        } else {
            self.core_arena.strong_handle()
        });
        #[cfg(feature = "artboard-replace")]
        {
            clone.base.artboard_id = self.artboard_id;
        }
        clone.base.instance_count = self.instance_count.clone();
        clone.base.artboard_source = if self.is_instance {
            self.artboard_source.clone()
        } else {
            crate::mechanical_port::source::core::CoreObject::core(self).handle()
        };
        assert!(clone.base.is_instance());
        clone
    }

    pub fn instance_from_handle(source: &CoreHandle) -> Option<RuntimeArtboardInstanceHandle> {
        Self::instance_from_handle_internal(source, true, None)
    }

    pub fn instance_from_handle_with_factory(
        source: &CoreHandle,
        factory: Option<RuntimeFactoryHandle>,
    ) -> Option<RuntimeArtboardInstanceHandle> {
        Self::instance_from_handle_internal(source, true, factory)
    }

    /// An embedded instance's source definitions are owned by its containing
    /// File/Artboard. Retaining that same arena from the child would create a
    /// parent -> NestedArtboard -> child -> parent ownership cycle.
    pub fn nested_instance_from_handle(
        source: &CoreHandle,
    ) -> Option<RuntimeArtboardInstanceHandle> {
        Self::instance_from_handle_internal(source, false, None)
    }

    pub fn nested_instance_from_handle_with_factory(
        source: &CoreHandle,
        factory: Option<RuntimeFactoryHandle>,
    ) -> Option<RuntimeArtboardInstanceHandle> {
        Self::instance_from_handle_internal(source, false, factory)
    }

    fn instance_from_handle_internal(
        source: &CoreHandle,
        retain_definitions: bool,
        factory: Option<RuntimeFactoryHandle>,
    ) -> Option<RuntimeArtboardInstanceHandle> {
        if !source
            .with_downcast::<Artboard, _>(Artboard::is_copyable)
            .unwrap_or(true)
        {
            return None;
        }
        let (mut definition, objects, data_binds, command_edited) = source
            .with_downcast::<Artboard, _>(|source| {
                (
                    source.clone_instance_definition(),
                    source.objects.clone(),
                    source.data_bind_container.data_binds().to_vec(),
                    source.tree_revision() > 0,
                )
            })?;
        let reroute = factory.as_ref().is_some_and(|factory| {
            definition.base.factory.as_ref().is_none_or(|original| {
                original.persistent_context().identity() != factory.persistent_context().identity()
            })
        });
        if let Some(factory) = factory.as_ref() {
            definition.base.factory = Some(factory.clone());
        }
        if !retain_definitions {
            definition.base.definition_owner = None;
        }
        if command_edited {
            // Our layer (UNIV-7604): compact live objects in canonical tree order
            // and remap every stored table-id property so command-built and
            // command-edited artboards clone cleanly without stale table holes or
            // out-of-order parents.
            let (ordered, old_slots) = Self::canonical_tree_order(source);
            definition.base.objects = Vec::with_capacity(ordered.len());
            let instance = RuntimeArtboardInstanceHandle::new(*definition);
            let root = instance.core_handle();
            let (arena, container) = instance.with_artboard(|instance| {
                (
                    instance.base.core_arena.clone(),
                    instance.base.data_bind_container.clone(),
                )
            });
            Self::clone_object_data_binds(
                &data_binds,
                Some(source),
                Some(root.clone()),
                &arena,
                &container,
            )?;
            let mut cloned_handles = Vec::with_capacity(ordered.len());
            cloned_handles.push(root.clone());
            for object in ordered.iter().skip(1) {
                let clone = object.clone_occurrence_into(&arena)?;
                cloned_handles.push(clone.clone());
                instance
                    .with_artboard_mut(|instance| instance.base.objects.push(Some(clone.clone())));
                Self::clone_object_data_binds(
                    &data_binds,
                    Some(object),
                    Some(clone),
                    &arena,
                    &container,
                )?;
            }
            Self::remap_cloned_table_ids(&ordered, &cloned_handles, &old_slots);
            container.set_data_bind_context(
                source
                    .with_downcast::<Artboard, _>(Artboard::data_context)
                    .flatten(),
            );
            if reroute {
                Self::reinstance_nested_artboards_handle(&root, factory.as_ref().unwrap());
            }
            return (Self::initialize_handle_with_sort(&root, DependencySort::InFull)
                == StatusCode::Ok)
                .then_some(instance);
        }
        // Reserve before RuntimeArtboardInstanceHandle registers/pushes the
        // root, so even a small instance carries no geometric-growth slack.
        definition.base.objects = Vec::with_capacity(objects.len());
        let instance = RuntimeArtboardInstanceHandle::new(*definition);
        let root = instance.core_handle();
        let (arena, container) = instance.with_artboard(|instance| {
            (
                instance.base.core_arena.clone(),
                instance.base.data_bind_container.clone(),
            )
        });
        // The root exists before bind initialization so observers and collapsables
        // attach to the actual instance, never a temporary copied Artboard.
        Self::clone_object_data_binds(
            &data_binds,
            Some(source),
            Some(root.clone()),
            &arena,
            &container,
        )?;
        for object in objects.iter().skip(1) {
            let clone = match object {
                Some(object) => Some(object.clone_occurrence_into(&arena)?),
                None => None,
            };
            instance.with_artboard_mut(|instance| instance.base.objects.push(clone.clone()));
            Self::clone_object_data_binds(&data_binds, object.as_ref(), clone, &arena, &container)?;
        }
        // All cloned binds must exist before installing the context, otherwise
        // add_data_bind would bind and apply them during construction.
        container.set_data_bind_context(
            source
                .with_downcast::<Artboard, _>(Artboard::data_context)
                .flatten(),
        );
        if reroute {
            Self::reinstance_nested_artboards_handle(&root, factory.as_ref().unwrap());
        }
        (Self::initialize_handle(&root) == StatusCode::Ok).then_some(instance)
    }

    /// Snapshot a live command-built `ArtboardInstance` into a clean, compacted,
    /// tree-ordered source `Artboard` (`is_instance == false`) owned by
    /// `file_arena`, preserving `existing_source`'s name and empty state
    /// machines. Refuses sources or instances with authored linear animations,
    /// non-empty state machines, or data bindings so slot compaction never
    /// invalidates `KeyedObject.objectId` references or drops bindings.
    pub(crate) fn canonical_source_from_handle(
        source_instance: &CoreHandle,
        existing_source: &CoreHandle,
        file_arena: &CoreArena,
        file: RuntimeFileWeakHandle,
        factory: RuntimeFactoryHandle,
        scripting_vm: Option<RuntimeScriptingVmHandle>,
    ) -> Option<CoreHandle> {
        use crate::mechanical_port::source::animation::state_machine::StateMachine;
        if !source_instance
            .with_downcast::<Artboard, _>(|src| {
                src.is_copyable()
                    && !src.has_authored_slot_targets()
                    && src.data_bind_container.data_binds().is_empty()
            })
            .unwrap_or(false)
        {
            return None;
        }
        let (ordered, old_slots) = Self::canonical_tree_order(source_instance);
        if ordered.is_empty() {
            return None;
        }
        // Command-built sources use `ScriptInputArtboard` rather than
        // `NestedArtboard`: cloning a live `NestedArtboard` mounts a nested
        // instance directly onto the clone, which would pin nested sources and
        // bypass source-level `ArtboardReferencer` repointing.
        if ordered.iter().skip(1).any(|object| {
            object
                .with(|obj| obj.as_nested_artboard().is_some())
                .unwrap_or(false)
        }) {
            return None;
        }

        // Only commit onto sources without authored linear animations,
        // non-empty state machines, or data bindings so KeyedObject.objectId
        // references, state-machine graphs, and data bindings are never
        // corrupted or silently dropped.
        let (existing_name, existing_default_sm_id, existing_artboard_id, empty_sm_names) =
            existing_source
                .with_downcast::<Artboard, _>(|existing| {
                    if !existing.own_animations().is_empty()
                        || !existing.data_bind_container.data_binds().is_empty()
                    {
                        return None;
                    }
                    let sms = existing.own_state_machines();
                    let mut sm_names = Vec::with_capacity(sms.len());
                    for sm in sms {
                        let name = sm
                            .with_downcast::<StateMachine, _>(|sm| {
                                (sm.layer_count() == 0
                                    && sm.input_count() == 0
                                    && sm.listener_count() == 0
                                    && sm.data_bind_count() == 0
                                    && sm.scripted_objects().is_empty())
                                .then(|| sm.name().to_owned())
                            })
                            .flatten()?;
                        sm_names.push(name);
                    }
                    #[cfg(feature = "artboard-replace")]
                    let artboard_id = existing.artboard_id();
                    #[cfg(not(feature = "artboard-replace"))]
                    let artboard_id = 0u16;
                    Some((
                        existing.base.name().to_owned(),
                        existing.base.default_state_machine_id(),
                        artboard_id,
                        sm_names,
                    ))
                })
                .flatten()?;
        let _ = existing_artboard_id;

        let new_artboard = source_instance.with_downcast::<Artboard, _>(|src| {
            let mut artboard = Artboard::default();
            let mut base = artboard.take_base_for_callbacks();
            base.copy(&src.base, &mut artboard);
            base.base.base.set_name(existing_name, &mut artboard);
            base.set_default_state_machine_id_value(existing_default_sm_id);
            artboard.base = base;
            artboard
                .base
                .base
                .copy_css_transform_authored(&src.base.base);
            artboard.set_core_arena(file_arena.clone());
            artboard.factory = Some(factory);
            artboard.file = file;
            artboard.scripting_vm = scripting_vm;
            artboard.frame_origin = src.frame_origin;
            artboard.is_instance = false;
            artboard.original_width = src.base.width();
            artboard.original_height = src.base.height();
            #[cfg(feature = "artboard-replace")]
            artboard.set_artboard_id(existing_artboard_id);
            artboard.initialize_instance_count();
            artboard
        })?;

        let new_root = file_arena.insert(new_artboard);
        let mut cloned_handles = Vec::with_capacity(ordered.len());
        cloned_handles.push(new_root.clone());
        let mut objects = Vec::with_capacity(ordered.len());
        objects.push(Some(new_root.clone()));

        for object in ordered.iter().skip(1) {
            let Some(clone) = object.clone_occurrence_into(file_arena) else {
                for handle in cloned_handles {
                    file_arena.remove(&handle);
                }
                return None;
            };
            cloned_handles.push(clone.clone());
            objects.push(Some(clone));
        }

        let mut sm_handles = Vec::with_capacity(empty_sm_names.len());
        for name in empty_sm_names {
            let mut sm = StateMachine::default();
            sm.set_name(name);
            sm_handles.push(file_arena.insert(sm));
        }
        new_root.with_downcast_mut::<Artboard, _>(|board| {
            board.objects = objects;
            board.ensure_source_state_mut().state_machines = sm_handles.clone();
        });

        Self::remap_cloned_table_ids(&ordered, &cloned_handles, &old_slots);
        if Self::initialize_handle_with_sort(&new_root, DependencySort::InFull) != StatusCode::Ok {
            for handle in sm_handles {
                file_arena.remove(&handle);
            }
            for handle in cloned_handles {
                file_arena.remove(&handle);
            }
            return None;
        }
        Some(new_root)
    }

    pub fn reinstance_nested_artboards_handle(root: &CoreHandle, factory: &RuntimeFactoryHandle) {
        let objects = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .expect("live artboard");
        for object in objects.into_iter().flatten() {
            let source = object
                .with(|object| {
                    let nested = object.as_nested_artboard()?;
                    let current = nested.source_artboard()?;
                    current
                        .with_downcast::<Artboard, _>(|current| {
                            current
                                .is_instance
                                .then(|| current.artboard_source.clone())
                                .flatten()
                        })
                        .flatten()
                })
                .flatten();
            if let Some(source) = source {
                if let Some(replacement) =
                    Self::nested_instance_from_handle_with_factory(&source, Some(factory.clone()))
                {
                    object.with_mut(|object| {
                        object
                            .as_nested_artboard_mut()
                            .unwrap()
                            .referenced_artboard_instance(replacement);
                    });
                }
            }
        }
    }

    fn artboard_file(&self) -> Option<RuntimeFileWeakHandle> {
        self.file.upgrade().map(|_| self.file.clone())
    }

    pub fn width(&self) -> f32 {
        self.base.base.width()
    }

    pub fn height(&self) -> f32 {
        self.base.base.height()
    }

    pub fn set_width(&mut self, value: f32) {
        self.base.base.set_width(value);
    }

    pub fn set_height(&mut self, value: f32) {
        self.base.base.set_height(value);
    }

    pub fn origin_x(&self) -> f32 {
        self.base.origin_x()
    }

    pub fn origin_y(&self) -> f32 {
        self.base.origin_y()
    }

    pub fn set_origin_x(&mut self, value: f32) {
        self.set_origin_x_with_host(value, None);
    }

    pub(crate) fn set_origin_x_with_borrowed_host(
        &mut self,
        value: f32,
        host: &mut dyn ArtboardHost,
    ) {
        self.set_origin_x_with_host(value, Some(host));
    }

    fn set_origin_x_with_host(&mut self, value: f32, host: Option<&mut dyn ArtboardHost>) {
        if self.base.set_origin_x_value(value) {
            self.origin_changed_with_host(host);
            crate::mechanical_port::source::core::CoreObject::core_mut(self)
                .notify_property_changed(ArtboardBase::ORIGIN_X_PROPERTY_KEY);
        }
    }

    pub fn set_origin_y(&mut self, value: f32) {
        self.set_origin_y_with_host(value, None);
    }

    pub(crate) fn set_origin_y_with_borrowed_host(
        &mut self,
        value: f32,
        host: &mut dyn ArtboardHost,
    ) {
        self.set_origin_y_with_host(value, Some(host));
    }

    fn set_origin_y_with_host(&mut self, value: f32, host: Option<&mut dyn ArtboardHost>) {
        if self.base.set_origin_y_value(value) {
            self.origin_changed_with_host(host);
            crate::mechanical_port::source::core::CoreObject::core_mut(self)
                .notify_property_changed(ArtboardBase::ORIGIN_Y_PROPERTY_KEY);
        }
    }

    pub fn x(&self) -> f32 {
        self.base.base.x()
    }

    pub fn y(&self) -> f32 {
        self.base.base.y()
    }

    pub fn rotation(&self) -> f32 {
        self.base.base.rotation()
    }

    pub fn scale_x(&self) -> f32 {
        self.base.base.scale_x()
    }

    pub fn scale_y(&self) -> f32 {
        self.base.base.scale_y()
    }

    pub fn clip(&self) -> bool {
        self.base.base.clip()
    }

    pub fn render_opacity(&self) -> f32 {
        self.base.base.render_opacity()
    }

    pub fn world_transform(&self) -> Mat2D {
        self.base.base.world_transform()
    }

    pub fn add_dirt(&mut self, value: ComponentDirt, recurse: bool) -> bool {
        CoreCapabilities::component_add_dirt(self, value, recurse)
    }

    pub fn can_have_overrides(&self) -> bool {
        true
    }

    pub fn update_world_transform(&mut self) {}
}

impl ArtboardBaseCallbacks for Artboard {
    fn notify_property_changed(&mut self, property_key: u16) {
        crate::mechanical_port::source::core::CoreObject::core_mut(self)
            .notify_property_changed(property_key);
    }

    fn origin_x_changed(&mut self) {
        Artboard::origin_x_changed(self);
    }

    fn origin_y_changed(&mut self) {
        Artboard::origin_y_changed(self);
    }
}

impl CoreContext for Artboard {
    fn core_arena(&self) -> &CoreArena {
        &self.core_arena
    }

    fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
        Artboard::resolve_handle(self, id)
    }
}

impl KeyedObjectContext for Artboard {
    fn resolves_object(&self, id: u32) -> bool {
        self.resolve_handle(id).is_some()
    }

    fn resolve_object(&mut self, id: u32) -> Option<CoreHandle> {
        self.resolve_handle(id)
    }

    fn object_supports_property(&self, id: u32, key: u32) -> bool {
        self.resolve_handle(id)
            .and_then(|object| {
                object.with(|object| CoreRegistry::object_supports_property(object, key))
            })
            .unwrap_or(false)
    }

    fn overrides_keyed_interpolation(&self, object: &CoreHandle, key: u32) -> bool {
        object
            .with_mut(|object| {
                CoreCapabilities::overrides_keyed_interpolation(object, key as i32).unwrap_or(false)
            })
            .unwrap_or(false)
    }
}

impl crate::mechanical_port::source::animation::animation_reset_factory::ResetArtboard
    for Artboard
{
    fn resolves(&self, object_id: u32) -> bool {
        self.resolve_handle(object_id).is_some()
    }

    fn double_value(&self, object_id: u32, property_key: u32) -> f32 {
        self.resolve_handle(object_id)
            .and_then(|object| CoreRegistry::get_double_handle(&object, property_key as i32))
            .unwrap_or_default()
    }

    fn color_value(&self, object_id: u32, property_key: u32) -> u32 {
        self.resolve_handle(object_id)
            .and_then(|object| CoreRegistry::get_color_handle(&object, property_key as i32))
            .unwrap_or_default() as u32
    }
}

impl crate::mechanical_port::source::animation::animation_reset::AnimationResetTarget for Artboard {
    fn resolve(&self, object_id: u32) -> Option<CoreHandle> {
        self.resolve_handle(object_id)
    }
    fn resolves(&self, object_id: u32) -> bool {
        self.resolve_handle(object_id).is_some()
    }

    fn property_field_id(property_key: u32) -> u32 {
        CoreRegistry::property_field_id(property_key as i32) as u32
    }

    fn set_double(&mut self, object_id: u32, property_key: u32, value: f32) -> bool {
        self.resolve_handle(object_id).is_some_and(|object| {
            CoreRegistry::set_double_handle(&object, property_key as i32, value)
        })
    }

    fn set_color(&mut self, object_id: u32, property_key: u32, value: u32) -> bool {
        self.resolve_handle(object_id).is_some_and(|object| {
            CoreRegistry::set_color_handle(&object, property_key as i32, value as i32)
        })
    }

    fn skips_property(&self, object_id: u32, property_key: u32) -> bool {
        self.command_tree.as_ref().is_some_and(|tree| {
            tree.has_exits()
                && self
                    .resolve_handle(object_id)
                    .is_some_and(|object| tree.exit_owns_property(&object, property_key))
        })
    }
}

impl AdvancingComponent for Artboard {
    fn advance_component(&mut self, elapsed_seconds: f32, flags: AdvanceFlags) -> bool {
        self.base.base.advance_component(elapsed_seconds, flags)
    }
}

impl Drop for Artboard {
    fn drop(&mut self) {
        if !self.drop_callbacks_prepared {
            if let Some(boundary) = self.semantic_boundary_node.as_ref() {
                boundary.borrow_mut().boundary_artboard = None;
            }
            // Retained instances clean up before their final Rc release so blur
            // callbacks can still resolve the root. This also covers unretained
            // source artboards on which a caller explicitly allocated a manager.
            if let Some(manager) = self
                .owned_focus_manager
                .as_ref()
                .filter(|owned| {
                    !self.dispose_source_for_replacement
                        && Weak::ptr_eq(&self.runtime_self.0, &Weak::new())
                        && self
                            .focus_manager()
                            .as_ref()
                            .is_some_and(|active| active.ptr_eq(owned))
                })
                .cloned()
            {
                #[cfg(feature = "tools")]
                manager.with_focus_manager_mut(|manager| {
                    manager.set_focus_changed_callback(None);
                    manager.set_scroll_into_view_callback(None);
                });
                Self::cleanup_focus_tree_contents(
                    &manager,
                    self.objects.clone(),
                    self.nested_artboards.view().to_vec(),
                    self.component_lists.view().to_vec(),
                );
            }
            if let (Some(engine), Some(identity)) = (
                self.audio_engine.clone().or_else(|| {
                    crate::mechanical_port::source::audio::audio_engine::AudioEngine::runtime_engine(
                        false,
                    )
                }),
                self.runtime_self.audio_identity(),
            ) {
                engine.stop_artboard(identity);
            }
            // Clones remove their input binds while our bind list is still live.
            self.scripted_interpolators.get_mut().clear();
            self.unbind_for_drop();
        }

        // Pre-delete pass: an adopted manager may still have live focus. Clear
        // every FocusData callback target before any hierarchy deletion can
        // blur the chain, without accessing the possibly expired manager.
        let root = crate::mechanical_port::source::core::CoreObject::core(self).handle();
        let invalid_objects = self.own_invalid_objects().to_vec();
        for object in self.objects.iter().chain(invalid_objects.iter()).flatten() {
            if Some(object) != root.as_ref() {
                object.with_downcast_mut::<FocusData, _>(FocusData::detach_focusable);
            }
        }

        if self.dispose_source_for_replacement || self.is_instance {
            // Identify VM objects before destroying hierarchy components.
            // Replacement of an authored definition leaves those occurrences
            // in the existing arena; an instance retires them after hierarchy.
            let vm_objects: std::collections::HashSet<_> = self
                .objects
                .iter()
                .chain(invalid_objects.iter())
                .flatten()
                .filter(|object| {
                    object
                        .with(|object| {
                            object.as_view_model_instance().is_some()
                                || object.as_view_model_instance_value().is_some()
                        })
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            for object in self
                .objects
                .iter()
                .skip(1)
                .chain(invalid_objects.iter())
                .flatten()
            {
                if !vm_objects.contains(object) {
                    drop(self.core_arena.remove(object));
                }
            }
            if self.is_instance {
                // As in Artboard::~Artboard, hierarchy destructors run while
                // VM occurrences still resolve; bindings are deleted afterward.
                for object in self
                    .objects
                    .iter()
                    .skip(1)
                    .chain(invalid_objects.iter())
                    .flatten()
                {
                    if vm_objects.contains(object) {
                        drop(self.core_arena.remove(object));
                    }
                }
            }
        }
        self.data_bind_container.delete_data_binds();
        if self.is_instance {
            if let Some(root) =
                crate::mechanical_port::source::core::CoreObject::core(self).handle()
            {
                self.core_arena.retire_runtime_artboard(&root);
            }
        }
        if self.dispose_source_for_replacement {
            for animation in self.own_animations() {
                crate::mechanical_port::source::animation::source_disposal::dispose_animation_source(animation);
            }
            for machine in self.own_state_machines() {
                crate::mechanical_port::source::animation::source_disposal::dispose_state_machine_source(machine);
            }
        }
        self.objects.clear();
        if let Some(state) = self.source_state.get_mut() {
            state.invalid_objects.clear();
            state.animations.clear();
            state.state_machines.clear();
        }
        self.dirty_layout.clear();
    }
}

impl RuntimeArtboardInstanceHandle {
    pub(crate) fn from_retained(instance: Rc<RefCell<ArtboardInstance>>) -> Self {
        Self(instance)
    }

    pub fn data_context(&self) -> Option<RuntimeDataContextHandle> {
        self.with_artboard(|instance| instance.base.data_context())
    }
    pub fn internal_data_context(&self, context: RuntimeDataContextHandle) {
        Artboard::internal_data_context_handle(&self.core_handle(), context);
    }
    pub fn set_data_context(&self, context: RuntimeDataContextHandle) {
        self.internal_data_context(context);
    }
    pub fn clear_data_context(&self) {
        Artboard::clear_data_context_handle(&self.core_handle());
    }
    pub fn unbind(&self) {
        Artboard::unbind_handle(&self.core_handle());
    }
    pub fn bind(&self) {
        Artboard::bind_handle(&self.core_handle());
    }
    pub fn relink_data_context(&self) {
        Artboard::relink_data_context_handle(&self.core_handle());
    }
    pub fn bind_view_model_instance(&self, instance: Option<CoreHandle>) {
        self.bind_view_model_instance_with_parent(instance, None);
    }
    pub fn bind_view_model_instance_with_parent(
        &self,
        instance: Option<CoreHandle>,
        parent: Option<RuntimeDataContextHandle>,
    ) {
        Artboard::bind_view_model_instance_handle(&self.core_handle(), instance, parent);
    }
    pub fn bind_view_model_instances(
        &self,
        instances: Vec<CoreHandle>,
        parent: Option<RuntimeDataContextHandle>,
    ) {
        Artboard::bind_view_model_instances_handle(&self.core_handle(), instances, parent);
    }
    pub fn update_data_binds(&self, apply_target_to_source: bool) {
        Artboard::update_data_binds_handle(&self.core_handle(), apply_target_to_source);
    }
}

impl std::ops::Deref for Artboard {
    type Target = ArtboardBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for Artboard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

pub struct ArtboardInstance {
    pub base: Artboard,
    // File::instanceArtboard supplies this owning reference. Source artboards
    // and instances made directly from definitions retain only weak File links,
    // so the File's own arena does not acquire a back-reference to its owner.
    retained_file: Option<RuntimeFileHandle>,
    /// Host observation state belongs to the occurrence, not a particular player.
    /// It does not consume or alter native listener delivery queues.
    pub(crate) host_nested_event_sequence: u64,
}

/// Shared identity for one instantiated Artboard runtime occurrence.
///
/// Runtime consumers retain this handle (or its weak counterpart) and borrow
/// the occurrence only for the duration of a closure. This keeps animation
/// instances and other helpers from retaining pointers into a movable `Box`.
#[derive(Clone)]
pub struct RuntimeArtboardInstanceHandle(Rc<RefCell<ArtboardInstance>>);

impl Drop for RuntimeArtboardInstanceHandle {
    fn drop(&mut self) {
        if Rc::strong_count(&self.0) != 1 {
            return;
        }
        // Callbacks can temporarily retain the root. A release of such a
        // temporary handle must not repeat this destructor prefix.
        let prepared = self.with_artboard_mut(|artboard| {
            std::mem::replace(&mut artboard.drop_callbacks_prepared, true)
        });
        if prepared {
            return;
        }
        if let Some(boundary) =
            self.with_artboard(|artboard| artboard.semantic_boundary_node.clone())
        {
            boundary.borrow_mut().boundary_artboard = None;
        }
        let manager = self.with_artboard(|artboard| {
            artboard
                .owned_focus_manager
                .as_ref()
                .filter(|owned| {
                    artboard
                        .focus_manager()
                        .as_ref()
                        .is_some_and(|active| active.ptr_eq(owned))
                })
                .cloned()
        });
        if let Some(manager) = manager {
            #[cfg(feature = "tools")]
            manager.with_focus_manager_mut(|manager| {
                manager.set_focus_changed_callback(None);
                manager.set_scroll_into_view_callback(None);
            });
            self.cleanup_focus_tree();
        }
        let (engine, identity) = self.with_artboard(|artboard| {
            (
                artboard.audio_engine.clone().or_else(|| {
                    crate::source::audio::audio_engine::AudioEngine::runtime_engine(false)
                }),
                artboard.runtime_self.audio_identity(),
            )
        });
        if let (Some(engine), Some(identity)) = (engine, identity) {
            engine.stop_artboard(identity);
        }
        let interpolators = self.with_artboard_mut(|artboard| {
            std::mem::take(artboard.scripted_interpolators.get_mut())
        });
        drop(interpolators);
        self.unbind();
    }
}

#[derive(Clone, Default)]
pub struct RuntimeArtboardInstanceWeakHandle(Weak<RefCell<ArtboardInstance>>);

impl RuntimeArtboardInstanceHandle {
    pub fn new(mut artboard: ArtboardInstance) -> Self {
        artboard.base.runtime_self = RuntimeArtboardInstanceWeakHandle::default();
        let handle = Self(Rc::new(RefCell::new(artboard)));
        let arena = handle.0.borrow().base.core_arena.clone();
        let root = arena.insert_runtime_artboard(Rc::downgrade(&handle.0));
        {
            let mut instance = handle.0.borrow_mut();
            instance.base.runtime_self = handle.downgrade();
            crate::mechanical_port::source::core::CoreObject::set_core_handle(
                &mut instance.base,
                root.clone(),
            );
            if instance.base.objects.is_empty() {
                instance.base.objects.push(Some(root.clone()));
            } else {
                instance.base.objects[0] = Some(root.clone());
            }
            instance.base.data_bind_container.set_owner(root);
        }
        handle
    }

    pub fn core_handle(&self) -> CoreHandle {
        self.with_artboard(|instance| {
            crate::mechanical_port::source::core::CoreObject::core(&instance.base)
                .handle()
                .expect("runtime Artboard root registered before use")
        })
    }

    /// Apply the pinned ArtboardInstance width/height setters without retaining
    /// the Rust occurrence borrow across their synchronous layout callbacks.
    pub fn set_size(&self, width: f32, height: f32) {
        let root = self.core_handle();
        LayoutComponent::set_dimension_occurrence(
            &root,
            LayoutComponentBase::WIDTH_PROPERTY_KEY,
            width,
        );
        LayoutComponent::set_dimension_occurrence(
            &root,
            LayoutComponentBase::HEIGHT_PROPERTY_KEY,
            height,
        );
    }

    pub fn reset_size(&self) {
        let (width, height) = self.with_artboard(|artboard| {
            (
                artboard.base.original_width(),
                artboard.base.original_height(),
            )
        });
        self.set_size(width, height);
    }
    /// A copy of this instance. None when a batch changed its tree
    /// (`Artboard::is_copyable`).
    pub fn instance(&self) -> Option<Self> {
        Artboard::instance_from_handle(&self.core_handle())
    }

    /// `instance`, drawing through `factory`.
    pub fn instance_with_factory(&self, factory: Option<RuntimeFactoryHandle>) -> Option<Self> {
        Artboard::instance_from_handle_with_factory(&self.core_handle(), factory)
    }

    pub fn advance_internal(&self, elapsed_seconds: f32, flags: AdvanceFlags) -> bool {
        Artboard::advance_internal_handle(&self.core_handle(), elapsed_seconds, flags)
    }
    pub fn apply_linear_animation(
        &self,
        animation: &mut LinearAnimation,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        let root = self.core_handle();
        let arena = root
            .retain_arena()
            .expect("live Artboard animation retains its object arena");
        let mut target = RuntimeArtboardObjectContext {
            arena,
            root,
            instance: Some(self),
        };
        animation.apply(&mut target, time, mix, context);
    }
    pub(crate) fn apply_linear_animation_owner(
        &self,
        animation: &crate::mechanical_port::source::animation::linear_animation::LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        let root = self.core_handle();
        if Artboard::has_exits_handle(&root) {
            let skip = |object: &CoreHandle, key: u32| {
                Artboard::exit_owns_property_handle(&root, object, key)
            };
            self.apply_linear_animation_owner_skipping(animation, time, mix, context, &skip);
            return;
        }
        let arena = root
            .retain_arena()
            .expect("live Artboard animation retains its object arena");
        let mut target = RuntimeArtboardObjectContext {
            arena,
            root,
            instance: Some(self),
        };
        animation.apply(&mut target, time, mix, context);
    }
    pub(crate) fn apply_linear_animation_owner_skipping(
        &self,
        animation: &crate::mechanical_port::source::animation::linear_animation::LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
        skip_property: &dyn Fn(&CoreHandle, u32) -> bool,
    ) {
        let root = self.core_handle();
        let arena = root
            .retain_arena()
            .expect("live Artboard animation retains its object arena");
        let mut target = RuntimeArtboardObjectContext {
            arena,
            root,
            instance: Some(self),
        };
        animation.apply_skipping(&mut target, time, mix, context, skip_property);
    }
    pub(crate) fn apply_linear_animation_owner_exit(
        &self,
        animation: &crate::mechanical_port::source::animation::linear_animation::LinearAnimationOwner,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
        reverse: bool,
    ) {
        let root = self.core_handle();
        let arena = root
            .retain_arena()
            .expect("live Artboard animation retains its object arena");
        let mut target = RuntimeArtboardObjectContext {
            arena,
            root,
            instance: Some(self),
        };
        animation.apply_exit(&mut target, time, mix, context, reverse);
    }
    pub fn state_machine_instance_handle(
        &self,
        index: usize,
    ) -> Option<RuntimeStateMachineInstanceHandle> {
        let (machine, context) = self.with_artboard(|artboard| {
            (
                artboard.base.state_machine_handle_at(index),
                artboard.base.data_context(),
            )
        });
        let instance = StateMachineInstance::new(machine?, self.downgrade());
        if let Some(context) = context {
            instance.with_instance_mut(|instance| instance.inherit_data_context_handle(context));
        }
        Some(instance)
    }
    /// Our layer (UNIV-7709, UNIV-8235): whether this instance's tree holds a
    /// pressable element: a `LayoutCssStyle` record marked `pressable`, or a
    /// text run marked `pressable` (animation/press_group.rs,
    /// `pressable_element`). Zero allocation.
    pub(crate) fn holds_pressable(&self) -> bool {
        self.with_artboard(|artboard| artboard.holds_pressable())
    }
    /// Our layer (UNIV-7709, UNIV-7983, UNIV-7944): whether a static page on
    /// this instance (or any hosted nested artboard or live list row beneath
    /// it) needs the engine's pointer router.
    pub(crate) fn needs_pointer_router(&self) -> bool {
        self.with_artboard(|artboard| artboard.needs_pointer_router())
    }
    /// Our layer (UNIV-7944): attach pointer routers to hosted nested
    /// artboards and live list rows beneath this instance that have no state
    /// machine of their own and need one.
    pub(crate) fn ensure_hosted_pointer_routers(&self) {
        Artboard::ensure_hosted_pointer_routers(self);
    }
    /// Our layer (UNIV-7709, UNIV-7983): an empty state machine instance the
    /// engine makes and binds to this instance, for a page whose playback has
    /// no machine: with no layers, inputs or listeners, it routes pointers and
    /// keys to pressable elements, `DragSource` gestures and the tree's own
    /// kinds (scrolls, fields) only.
    pub(crate) fn router_state_machine_handle(&self) -> Option<RuntimeStateMachineInstanceHandle> {
        let definition = self.core_handle().insert_sibling(StateMachine::default())?;
        Some(StateMachineInstance::new(definition, self.downgrade()))
    }
    pub fn default_state_machine_handle(&self) -> Option<RuntimeStateMachineInstanceHandle> {
        let index = self.with_artboard(|artboard| artboard.base.default_state_machine_index());
        if index < 0 {
            None
        } else {
            self.state_machine_instance_handle(index as usize)
        }
    }
    pub fn animation_at(&self, index: usize) -> Option<Box<LinearAnimationInstance>> {
        let animation = self.with_artboard(|artboard| artboard.base.animation_handle_at(index))?;
        Some(Box::new(LinearAnimationInstance::new(
            animation,
            self.downgrade(),
            1.0,
        )))
    }
    pub fn animation_named(&self, name: &str) -> Option<Box<LinearAnimationInstance>> {
        let animation = self.with_artboard(|artboard| artboard.base.animation_named(name))?;
        Some(Box::new(LinearAnimationInstance::new(
            animation,
            self.downgrade(),
            1.0,
        )))
    }
    #[cfg(feature = "tools")]
    pub fn settle_if_images_revealed(&self) {
        Artboard::settle_if_images_revealed_handle(&self.core_handle());
    }

    #[cfg(feature = "tools")]
    pub fn settle_after_image_reveal(&self) {
        Artboard::settle_after_image_reveal_handle(&self.core_handle());
    }

    pub fn update_pass(&self, is_root: bool) -> bool {
        Artboard::update_pass_handle(&self.core_handle(), is_root)
    }
    pub fn build_focus_tree(
        &self,
        manager: Option<RuntimeFocusManagerHandle>,
        parent: Option<FocusNodeRef>,
    ) {
        Artboard::build_focus_tree_handle(&self.core_handle(), manager, parent);
    }
    pub fn cleanup_focus_tree(&self) {
        Artboard::cleanup_focus_tree_handle(&self.core_handle());
    }
    pub fn ensure_focus_manager(&self) -> RuntimeFocusManagerHandle {
        self.with_artboard_mut(|artboard| artboard.ensure_focus_manager())
    }
    pub fn adopt_focus_manager(
        &self,
        manager: Option<RuntimeFocusManagerHandle>,
        build_tree: bool,
    ) {
        Artboard::adopt_focus_manager_handle(&self.core_handle(), manager, build_tree);
    }
    pub fn build_semantic_tree(
        &self,
        manager: Option<RuntimeSemanticManagerHandle>,
        parent: Option<SemanticNodeRef>,
    ) {
        Artboard::build_semantic_tree_handle(&self.core_handle(), manager, parent);
    }
    pub fn cleanup_semantic_tree(&self) {
        Artboard::cleanup_semantic_tree_handle(&self.core_handle());
    }
    pub fn sync_semantic_boundary(&self) {
        Artboard::sync_semantic_boundary_handle(&self.core_handle());
    }
    pub fn advance(&self, elapsed_seconds: f32, flags: AdvanceFlags) -> bool {
        Artboard::advance_handle(&self.core_handle(), elapsed_seconds, flags)
    }
    pub fn advance_default(&self, elapsed_seconds: f32) -> bool {
        self.advance(
            elapsed_seconds,
            AdvanceFlags(
                AdvanceFlags::ADVANCE_NESTED.0
                    | AdvanceFlags::ANIMATE.0
                    | AdvanceFlags::NEW_FRAME.0,
            ),
        )
    }
    pub fn draw(&self, renderer: &mut Renderer) {
        Artboard::draw_handle(&self.core_handle(), renderer);
    }
    pub fn draw_internal(&self, renderer: &mut Renderer) {
        Artboard::draw_internal_handle(&self.core_handle(), renderer);
    }
    pub fn draw_content(&self, renderer: &mut Renderer) {
        Artboard::draw_content_handle(&self.core_handle(), renderer);
    }
    pub fn sync_style_changes(&self) -> bool {
        Artboard::sync_style_changes_handle(&self.core_handle())
    }

    pub fn downgrade(&self) -> RuntimeArtboardInstanceWeakHandle {
        RuntimeArtboardInstanceWeakHandle(Rc::downgrade(&self.0))
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with_artboard<R>(&self, f: impl FnOnce(&ArtboardInstance) -> R) -> R {
        let _pictures = crate::source::layout::picture_layout_mode::BorrowScope::new();
        let _lent = crate::script_borrow_check::Lent::new(
            crate::script_borrow_check::Lending::Shared,
            std::panic::Location::caller(),
        );
        f(&self.0.borrow())
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with_artboard_mut<R>(&self, f: impl FnOnce(&mut ArtboardInstance) -> R) -> R {
        let _pictures = crate::source::layout::picture_layout_mode::BorrowScope::new();
        let _lent = crate::script_borrow_check::Lent::new(
            crate::script_borrow_check::Lending::Mutable,
            std::panic::Location::caller(),
        );
        f(&mut self.0.borrow_mut())
    }
}

impl RuntimeArtboardInstanceWeakHandle {
    pub fn upgrade(&self) -> Option<RuntimeArtboardInstanceHandle> {
        self.0.upgrade().map(RuntimeArtboardInstanceHandle)
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with_artboard<R>(&self, f: impl FnOnce(&ArtboardInstance) -> R) -> Option<R> {
        self.upgrade().map(|artboard| artboard.with_artboard(f))
    }

    #[cfg_attr(feature = "test-support", track_caller)]
    pub fn with_artboard_mut<R>(&self, f: impl FnOnce(&mut ArtboardInstance) -> R) -> Option<R> {
        self.upgrade().map(|artboard| artboard.with_artboard_mut(f))
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }

    /// `ptr_eq(&artboard.downgrade())`, without creating that weak handle.
    #[inline]
    pub(crate) fn refers_to(&self, artboard: &RuntimeArtboardInstanceHandle) -> bool {
        std::ptr::eq(self.0.as_ptr(), Rc::as_ptr(&artboard.0))
    }

    pub fn audio_identity(&self) -> Option<usize> {
        // AudioEngine uses this only as an identity, like C++ Artboard*. The
        // final strong reference is already gone during Artboard::drop, but
        // its weak allocation still retains the same address for stop(this).
        (!Weak::ptr_eq(&self.0, &Weak::new())).then(|| self.0.as_ptr() as usize)
    }
}

impl Default for ArtboardInstance {
    fn default() -> Self {
        Self {
            base: Artboard::default(),
            retained_file: None,
            host_nested_event_sequence: 0,
        }
    }
}

#[cfg(test)]
mod interpolation_host_tests {
    use super::*;
    use crate::mechanical_port::source::{
        animation::{
            keyed_property::KeyedProperty, keyframe_double::KeyFrameDouble,
            keyframe_interpolator::KeyFrameInterpolator,
        },
        generated::node_base::NodeBase,
        layout::{
            layout_component_style::LayoutComponentStyle,
            layout_enums::{LayoutAnimationStyle, LayoutStyleInterpolation},
        },
    };

    fn layout_target(arena: &CoreArena, artboard: bool, animated: bool) -> CoreHandle {
        let target = if artboard {
            arena.insert(Artboard::default())
        } else {
            arena.insert(LayoutComponent::default())
        };
        if animated {
            let mut style = LayoutComponentStyle::default();
            style
                .base
                .set_animation_style_type_value(LayoutAnimationStyle::Custom as u8);
            style
                .base
                .set_interpolation_type_value(LayoutStyleInterpolation::Linear as u8);
            style.base.set_interpolation_time_value(1.0);
            let style = arena.insert(style);
            target
                .with_mut(|object| {
                    object
                        .as_layout_component_mut()
                        .unwrap()
                        .set_style(Some(style))
                })
                .unwrap();
        }
        assert_eq!(
            target.with(|object| object.as_layout_component().unwrap().animates()),
            Some(animated)
        );
        target
    }

    fn apply_keyed_number(arena: &CoreArena, target: &CoreHandle, property_key: u16) -> f32 {
        assert!(CoreRegistry::set_double_handle(
            target,
            i32::from(property_key),
            100.0
        ));
        let mut frame = KeyFrameDouble::default();
        frame.base.set_value_value(200.0);
        let mut property = KeyedProperty::default();
        property
            .base
            .set_property_key_value(u32::from(property_key));
        property.add_key_frame(arena.insert(frame));
        let mut keyed = KeyedObject::default();
        keyed.base.set_object_id_value(0);
        keyed.add_keyed_property(arena.insert(property));
        let keyed = arena.insert(keyed);
        let mut context = ArtboardObjectContext {
            arena: arena.clone(),
            objects: vec![Some(target.clone())],
        };
        assert_eq!(
            keyed.with_downcast_mut::<KeyedObject, _>(|object| {
                object.on_added_dirty(&mut context)
            }),
            Some(StatusCode::Ok)
        );
        context.apply_keyed_object(keyed, 0.0, 0.25, None);
        CoreRegistry::get_double_handle(target, i32::from(property_key)).unwrap()
    }

    #[test]
    fn interpolator_host_requires_exact_layout_type_not_inherited_membership() {
        let arena = CoreArena::default();
        let artboard = layout_target(&arena, true, true);
        let layout = layout_target(&arena, false, true);
        assert!(artboard.is_type_of(LayoutComponentBase::TYPE_KEY));
        assert_eq!(artboard.core_type(), Some(ArtboardBase::TYPE_KEY));
        assert!(KeyFrameInterpolator::host_from(artboard).is_none());
        assert_eq!(
            KeyFrameInterpolator::host_from(layout.clone()),
            Some(layout)
        );
    }

    #[test]
    fn keyed_dimensions_override_mix_only_for_animated_exact_layout() {
        for property_key in [
            LayoutComponentBase::WIDTH_PROPERTY_KEY,
            LayoutComponentBase::HEIGHT_PROPERTY_KEY,
        ] {
            for (artboard, animated, expected) in [
                (true, true, 125.0),
                (false, true, 200.0),
                (false, false, 125.0),
            ] {
                let arena = CoreArena::default();
                let target = layout_target(&arena, artboard, animated);
                assert_eq!(
                    apply_keyed_number(&arena, &target, property_key),
                    expected,
                    "property {property_key}, artboard {artboard}, animated {animated}"
                );
            }
        }
    }

    #[test]
    fn animated_layout_does_not_override_unrelated_keyed_property_mix() {
        let arena = CoreArena::default();
        let layout = layout_target(&arena, false, true);
        assert_eq!(
            apply_keyed_number(&arena, &layout, NodeBase::X_PROPERTY_KEY),
            125.0
        );
    }
}

#[cfg(test)]
mod update_receiver_tests {
    use super::*;

    #[test]
    fn root_component_and_released_notifications_share_one_dirt_field() {
        for runtime in [false, true] {
            let arena = CoreArena::default();
            let instance =
                runtime.then(|| RuntimeArtboardInstanceHandle::new(ArtboardInstance::default()));
            let root = instance.as_ref().map_or_else(
                || arena.insert(Artboard::default()),
                RuntimeArtboardInstanceHandle::core_handle,
            );
            let mut context = ArtboardObjectContext {
                arena: root.retain_arena().unwrap(),
                objects: vec![Some(root.clone())],
            };
            let dirty = root.artboard_dirty_handle().unwrap();
            root.with_mut(|owner| {
                let component = owner.as_component_mut().unwrap();
                assert_eq!(component.on_added_dirty(&mut context), StatusCode::Ok);
                assert_eq!(component.dependency_root().as_ref(), Some(&root));
                owner
                    .as_component_mut()
                    .unwrap()
                    .set_dirt(ComponentDirt::NONE);
                // A child can notify the root while its geometry is borrowed.
                dirty.on_component_dirty_at(0);
                assert_eq!(
                    owner.as_component().unwrap().dirt(),
                    ComponentDirt::COMPONENTS
                );
                assert!(!owner.component_add_dirt(ComponentDirt::COMPONENTS, false));
                owner
                    .as_component_mut()
                    .unwrap()
                    .set_dirt(ComponentDirt::NONE);
                assert!(!dirty.has_component_dirt());
                assert!(owner.component_add_dirt(ComponentDirt::PATH, false));
                assert_eq!(
                    owner.as_component().unwrap().dirt(),
                    ComponentDirt::PATH | ComponentDirt::COMPONENTS
                );
            })
            .unwrap();

            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.dependency_order.push(root.clone().into());
                artboard.as_component_mut().unwrap().set_dirt(
                    ComponentDirt::COLLAPSED | ComponentDirt::PATH | ComponentDirt::COMPONENTS,
                );
            });
            assert!(Artboard::update_components_handle(&root));
            assert_eq!(
                root.with(|owner| owner.as_component().unwrap().dirt()),
                Some(ComponentDirt::COLLAPSED | ComponentDirt::PATH)
            );
            assert!(!dirty.has_component_dirt());
            assert!(!Artboard::update_components_handle(&root));
        }
    }

    #[test]
    fn root_collapse_publishes_the_same_dirt_seen_by_scheduling() {
        let arena = CoreArena::default();
        let root = arena.insert(Artboard::default());
        let mut context = ArtboardObjectContext {
            arena: arena.clone(),
            objects: vec![Some(root.clone())],
        };
        let dirty = root.artboard_dirty_handle().unwrap();
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            let component = artboard.as_component_mut().unwrap();
            assert_eq!(component.on_added_dirty(&mut context), StatusCode::Ok);
            assert_eq!(component.dependency_root().as_ref(), Some(&root));
            assert_eq!(
                artboard.as_component().unwrap().dirt(),
                ComponentDirt::FILTHY
            );
            artboard
                .as_component_mut()
                .unwrap()
                .set_dirt(ComponentDirt::NONE);
            assert!(artboard.component_collapse(true));
            assert_eq!(
                artboard.as_component().unwrap().dirt(),
                ComponentDirt::COLLAPSED | ComponentDirt::COMPONENTS
            );
            assert!(dirty.has_component_dirt());
            assert!(!artboard.component_collapse(true));
            assert!(artboard.component_collapse(false));
            assert_eq!(
                artboard.as_component().unwrap().dirt(),
                ComponentDirt::COMPONENTS
            );
        })
        .unwrap();
    }

    #[test]
    fn root_deserialization_retains_dirt_and_definition_clones_start_fresh() {
        let mut source = Artboard::default();
        let dirty = source.dirty_handle();
        source
            .as_component_mut()
            .unwrap()
            .set_dirt(ComponentDirt::PATH);
        let width = 37.0_f32.to_le_bytes();
        assert!(source.deserialize(
            LayoutComponentBase::WIDTH_PROPERTY_KEY,
            &mut BinaryReader::new(&width),
        ));
        assert_eq!(source.width(), 37.0);
        assert_eq!(source.original_width, 37.0);
        assert_eq!(source.as_component().unwrap().dirt(), ComponentDirt::PATH);
        assert!(!dirty.has_component_dirt());

        let mut instance = source.clone_instance_definition();
        let mut definition =
            crate::mechanical_port::source::core::CoreObject::clone_boxed(&source).unwrap();
        assert_eq!(
            instance.base.as_component().unwrap().dirt(),
            ComponentDirt::FILTHY
        );
        assert_eq!(
            definition.as_component().unwrap().dirt(),
            ComponentDirt::FILTHY
        );
        instance
            .base
            .as_component_mut()
            .unwrap()
            .set_dirt(ComponentDirt::NONE);
        definition
            .as_component_mut()
            .unwrap()
            .set_dirt(ComponentDirt::NONE);
        dirty.on_component_dirty_at(0);
        assert_eq!(
            source.as_component().unwrap().dirt(),
            ComponentDirt::PATH | ComponentDirt::COMPONENTS
        );
        assert!(!instance.base.has_component_dirt());
        assert!(!definition.as_artboard().unwrap().has_component_dirt());
        instance.base.dirty_handle().mark_components_dirty();
        assert_eq!(
            instance.base.as_component().unwrap().dirt(),
            ComponentDirt::COMPONENTS
        );
        assert!(!definition.as_artboard().unwrap().has_component_dirt());
    }

    #[test]
    fn layout_cleaning_guards_preserve_debug_assert_and_release_return_contract() {
        let mut artboard = Artboard::default();
        let arena = CoreArena::default();
        let layout = arena.insert(LayoutComponent::default());
        artboard.dirty_layout.insert(layout.clone());
        artboard.is_cleaning_dirty_layouts = true;
        let clean = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            artboard.clean_layout(&layout);
        }));
        let dirty = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            artboard.begin_layout_dirty(layout.clone())
        }));
        assert_eq!(clean.is_err(), cfg!(debug_assertions));
        assert_eq!(dirty.is_err(), cfg!(debug_assertions));
        if let Ok(accepted) = dirty {
            assert!(!accepted);
        }
        assert!(artboard.dirty_layout.contains(&layout));
    }

    // Integration coverage for the public tools-only reveal lifecycle, not a
    // reconstruction of upstream's private previewer pixel tests.
    #[cfg(feature = "tools")]
    #[test]
    fn image_reveal_settles_updated_artboards_once_per_generation_and_bounds_hosted_passes() {
        fn host(parent: &RuntimeArtboardInstanceHandle, child: &RuntimeArtboardInstanceHandle) {
            let mut nested = NestedArtboard::default();
            nested.referenced_artboard_instance(child.clone());
            parent.with_artboard_mut(|parent| {
                let owner = parent.core_arena.insert(nested);
                parent.artboard_hosts = Rc::new(vec![owner]);
            });
        }

        let image_size = nuxie_render_api::RenderImageSizeState::default();
        let root = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        Artboard::reset_settle_passes_for_testing();
        image_size.hide_size(100, 100);
        image_size.reveal_size();
        root.settle_if_images_revealed();
        assert_eq!(Artboard::settle_passes_for_testing(), 0);

        root.update_pass(true);
        root.settle_if_images_revealed();
        assert_eq!(Artboard::settle_passes_for_testing(), 1);
        root.settle_if_images_revealed();
        assert_eq!(Artboard::settle_passes_for_testing(), 1);
        image_size.hide_size(100, 100);
        image_size.reveal_size();
        root.settle_if_images_revealed();
        assert_eq!(Artboard::settle_passes_for_testing(), 2);

        let child = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        let grandchild = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        host(&child, &grandchild);
        host(&root, &child);
        Artboard::reset_settle_passes_for_testing();
        root.settle_after_image_reveal();
        // The root settles once; each of its two descendants settles twice.
        assert_eq!(Artboard::settle_passes_for_testing(), 5);
        assert!(child.with_artboard(|child| child.has_updated));
        assert!(grandchild.with_artboard(|child| child.has_updated));
    }

    #[test]
    fn runtime_update_releases_scoped_receiver_and_preserves_last_owner_cleanup() {
        let runtime = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        let root = runtime.core_handle();
        let weak = runtime.downgrade();
        // Install an owned manager so final handle drop takes the focus cleanup
        // path, which must run after every checked root borrow has ended.
        let _manager = runtime.ensure_focus_manager();
        runtime.with_artboard_mut(|instance| {
            let node = instance
                .core_arena
                .insert(crate::mechanical_port::source::node::Node::default());
            node.with_mut(|object| {
                object
                    .as_component_mut()
                    .unwrap()
                    .set_dirt(ComponentDirt::NONE)
            });
            instance.dependency_order.push(node.into());
        });
        assert!(Artboard::update_components_handle(&root));
        assert!(!Artboard::update_components_handle(&root));
        assert_eq!(Rc::strong_count(&runtime.0), 1);
        drop(runtime);
        assert!(weak.upgrade().is_none());
        assert!(!root.is_alive());
        assert!(!Artboard::update_components_handle(&root));
    }

    #[test]
    fn authored_update_keeps_non_runtime_receiver_path() {
        let arena = CoreArena::default();
        let root = arena.insert(Artboard::default());
        assert!(root.runtime_artboard_instance().is_none());
        assert!(Artboard::update_components_handle(&root));
        assert!(!Artboard::update_components_handle(&root));
        drop(arena.remove(&root));
        assert!(!Artboard::update_components_handle(&root));
    }

    #[test]
    fn runtime_dirty_update_releases_receiver_before_final_cleanup() {
        let runtime = RuntimeArtboardInstanceHandle::new(ArtboardInstance::default());
        let root = runtime.core_handle();
        let weak = runtime.downgrade();
        let _manager = runtime.ensure_focus_manager();
        let node = runtime.with_artboard_mut(|instance| {
            let node = instance
                .core_arena
                .insert(crate::mechanical_port::source::node::Node::default());
            node.with_mut(|object| {
                object
                    .as_component_mut()
                    .unwrap()
                    .set_dirt(ComponentDirt::TRANSFORM)
            });
            instance.dependency_order.push(node.clone().into());
            node
        });
        assert!(Artboard::update_components_handle(&root));
        assert_eq!(
            node.with(|object| object.as_component().unwrap().dirt()),
            Some(ComponentDirt::NONE)
        );
        assert!(!Artboard::update_components_handle(&root));
        assert_eq!(Rc::strong_count(&runtime.0), 1);
        drop(runtime);
        assert!(weak.upgrade().is_none());
        assert!(!root.is_alive());
    }
}

impl std::ops::Deref for ArtboardInstance {
    type Target = Artboard;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for ArtboardInstance {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl crate::mechanical_port::source::virtualizing_component::Virtualizable for Artboard {
    fn virtualizable_component(&mut self) -> &mut Component {
        Artboard::virtualizable_component(self)
    }

    fn layout_x(&self) -> f32 {
        Artboard::layout_x(self)
    }

    fn layout_y(&self) -> f32 {
        Artboard::layout_y(self)
    }
}

impl crate::mechanical_port::source::virtualizing_component::Virtualizable for ArtboardInstance {
    fn virtualizable_component(&mut self) -> &mut Component {
        self.base.virtualizable_component()
    }

    fn layout_x(&self) -> f32 {
        self.base.layout_x()
    }

    fn layout_y(&self) -> f32 {
        self.base.layout_y()
    }
}

impl crate::mechanical_port::source::animation::animation_reset_factory::ResetArtboard
    for ArtboardInstance
{
    fn resolves(&self, object_id: u32) -> bool {
        crate::mechanical_port::source::animation::animation_reset_factory::ResetArtboard::resolves(
            &self.base, object_id,
        )
    }

    fn double_value(&self, object_id: u32, property_key: u32) -> f32 {
        crate::mechanical_port::source::animation::animation_reset_factory::ResetArtboard::double_value(
            &self.base,
            object_id,
            property_key,
        )
    }

    fn color_value(&self, object_id: u32, property_key: u32) -> u32 {
        crate::mechanical_port::source::animation::animation_reset_factory::ResetArtboard::color_value(
            &self.base,
            object_id,
            property_key,
        )
    }
}

impl crate::mechanical_port::source::animation::animation_reset_factory::ResetArtboard
    for RuntimeArtboardInstanceHandle
{
    fn resolves(&self, object_id: u32) -> bool {
        self.with_artboard(|artboard| artboard.resolve_handle(object_id).is_some())
    }

    fn double_value(&self, object_id: u32, property_key: u32) -> f32 {
        let object = self.with_artboard(|artboard| artboard.resolve_handle(object_id));
        object
            .and_then(|object| CoreRegistry::get_double_handle(&object, property_key as i32))
            .unwrap_or_default()
    }

    fn color_value(&self, object_id: u32, property_key: u32) -> u32 {
        let object = self.with_artboard(|artboard| artboard.resolve_handle(object_id));
        object
            .and_then(|object| CoreRegistry::get_color_handle(&object, property_key as i32))
            .unwrap_or_default() as u32
    }
}

impl crate::mechanical_port::source::animation::animation_reset::AnimationResetTarget
    for RuntimeArtboardInstanceHandle
{
    fn resolve(&self, object_id: u32) -> Option<CoreHandle> {
        self.with_artboard(|artboard| artboard.resolve_handle(object_id))
    }
    fn resolves(&self, object_id: u32) -> bool {
        self.with_artboard(|artboard| artboard.resolve_handle(object_id).is_some())
    }

    fn property_field_id(property_key: u32) -> u32 {
        CoreRegistry::property_field_id(property_key as i32) as u32
    }

    fn set_double(&mut self, object_id: u32, property_key: u32, value: f32) -> bool {
        let object = self.with_artboard(|artboard| artboard.resolve_handle(object_id));
        object.is_some_and(|object| {
            CoreRegistry::set_double_handle(&object, property_key as i32, value)
        })
    }

    fn set_color(&mut self, object_id: u32, property_key: u32, value: u32) -> bool {
        let object = self.with_artboard(|artboard| artboard.resolve_handle(object_id));
        object.is_some_and(|object| {
            CoreRegistry::set_color_handle(&object, property_key as i32, value as i32)
        })
    }

    fn skips_property(&self, object_id: u32, property_key: u32) -> bool {
        self.with_artboard(|artboard| artboard.skips_property(object_id, property_key))
    }
}

impl crate::mechanical_port::source::animation::animation_reset::AnimationResetTarget
    for ArtboardInstance
{
    fn resolve(&self, object_id: u32) -> Option<CoreHandle> {
        self.base.resolve_handle(object_id)
    }
    fn resolves(&self, object_id: u32) -> bool {
        crate::mechanical_port::source::animation::animation_reset::AnimationResetTarget::resolves(
            &self.base, object_id,
        )
    }

    fn property_field_id(property_key: u32) -> u32 {
        <Artboard as crate::mechanical_port::source::animation::animation_reset::AnimationResetTarget>::property_field_id(property_key)
    }

    fn set_double(&mut self, object_id: u32, property_key: u32, value: f32) -> bool {
        self.base.set_double(object_id, property_key, value)
    }

    fn set_color(&mut self, object_id: u32, property_key: u32, value: u32) -> bool {
        self.base.set_color(object_id, property_key, value)
    }

    fn skips_property(&self, object_id: u32, property_key: u32) -> bool {
        self.base.skips_property(object_id, property_key)
    }
}

pub enum Scene {
    StateMachine(RuntimeStateMachineInstanceHandle),
    LinearAnimation(Box<LinearAnimationInstance>),
}

impl ArtboardInstance {
    pub fn runtime_handle(&self) -> Option<RuntimeArtboardInstanceHandle> {
        self.base.runtime_self.upgrade()
    }

    pub fn runtime_weak_handle(&self) -> RuntimeArtboardInstanceWeakHandle {
        self.base.runtime_self.clone()
    }

    pub fn report_keyed_callback(
        &mut self,
        object_id: u32,
        property_key: u32,
        elapsed_seconds: f32,
        context: &mut dyn CallbackContext,
    ) -> bool {
        let Some(target) = self.base.resolve_handle(object_id) else {
            return false;
        };
        CoreRegistry::set_callback_handle(
            &target,
            property_key as i32,
            CallbackData::new(Some(context), elapsed_seconds),
        )
    }

    pub fn remove_data_bind(&mut self, bind: CoreHandle) -> bool {
        self.base.data_bind_container.remove_data_bind(bind.clone());
        self.base.core_arena.remove(&bind).is_some()
    }

    pub fn add_data_bind(&mut self, bind: CoreHandle) {
        self.base.add_data_bind(bind);
    }

    pub fn remove_runtime_object(&mut self, object: CoreHandle) -> bool {
        self.base.core_arena.remove(&object).is_some()
    }

    pub fn set_file(&mut self, file: Option<RuntimeFileWeakHandle>) {
        self.retained_file = file.as_ref().and_then(RuntimeFileWeakHandle::upgrade);
        self.base.file = file.unwrap_or_default();
    }

    pub fn file(&self) -> RuntimeFileWeakHandle {
        self.base.file.clone()
    }

    fn artboard_file(&self) -> Option<RuntimeFileWeakHandle> {
        self.base.artboard_file()
    }

    pub fn animation_at(&mut self, index: usize) -> Option<Box<LinearAnimationInstance>> {
        let animation = self.base.animation_handle_at(index)?;
        Some(Box::new(LinearAnimationInstance::new(
            animation,
            self.runtime_weak_handle(),
            1.0,
        )))
    }

    pub fn animation_named(&mut self, name: &str) -> Option<Box<LinearAnimationInstance>> {
        let animation = self.base.animation_named(name)?;
        Some(Box::new(LinearAnimationInstance::new(
            animation,
            self.runtime_weak_handle(),
            1.0,
        )))
    }

    pub fn input(&self, name: &str, path: &str) -> Option<CoreHandle> {
        if path.is_empty() {
            return None;
        }
        let nested = self.base.nested_artboard_at_path(path)?;
        nested
            .with(|object| object.as_nested_artboard()?.input(name))
            .flatten()
    }

    pub fn get_bool(&self, name: &str, path: &str) -> Option<CoreHandle> {
        let input = self.input(name, path)?;
        input
            .with_downcast::<crate::mechanical_port::source::animation::state_machine_bool::StateMachineBool, _>(|_| ())
            .is_some()
            .then_some(input)
    }

    pub fn get_number(&self, name: &str, path: &str) -> Option<CoreHandle> {
        let input = self.input(name, path)?;
        input
            .with_downcast::<crate::mechanical_port::source::animation::state_machine_number::StateMachineNumber, _>(|_| ())
            .is_some()
            .then_some(input)
    }

    pub fn get_trigger(&self, name: &str, path: &str) -> Option<CoreHandle> {
        let input = self.input(name, path)?;
        input
            .with_downcast::<crate::mechanical_port::source::animation::state_machine_trigger::StateMachineTrigger, _>(|_| ())
            .is_some()
            .then_some(input)
    }

    pub fn get_text_run(&self, name: &str, path: &str) -> Option<CoreHandle> {
        if path.is_empty() {
            return None;
        }
        let nested = self.base.nested_artboard_at_path(path)?;
        let instance = nested
            .with(|nested| nested.nested_artboard_instance_handle())
            .flatten()?;
        instance.with_artboard(|artboard| artboard.base.find_handle::<TextValueRun>(name))
    }
}

impl RuntimeArtboardInstanceHandle {
    pub fn state_machine_at(&self, index: usize) -> Option<RuntimeStateMachineInstanceHandle> {
        self.state_machine_instance_handle(index)
    }

    pub fn state_machine_named(&self, name: &str) -> Option<RuntimeStateMachineInstanceHandle> {
        let index = self.with_artboard(|artboard| {
            let machine = artboard.base.state_machine_named(name)?;
            artboard.base.with_state_machine_handles(|machines| {
                machines.iter().position(|candidate| candidate == &machine)
            })
        })?;
        self.state_machine_instance_handle(index)
    }

    pub fn default_state_machine(&self) -> Option<RuntimeStateMachineInstanceHandle> {
        self.default_state_machine_handle()
    }

    pub fn default_scene(&self) -> Option<Scene> {
        if let Some(instance) = self.default_state_machine() {
            return Some(Scene::StateMachine(instance));
        }
        if let Some(instance) = self.state_machine_at(0) {
            return Some(Scene::StateMachine(instance));
        }
        self.animation_at(0).map(Scene::LinearAnimation)
    }
}

impl LinearAnimationArtboard for Artboard {
    fn apply_keyed_object(
        &mut self,
        object: CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(&object, self, time, mix, context);
    }

    fn apply_keyed_object_borrowed(
        &mut self,
        object: &CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(object, self, time, mix, context);
    }
    fn apply_keyed_object_cells(
        &mut self,
        _object: &CoreHandle,
        cells: &crate::mechanical_port::source::animation::keyframe_cells::KeyedObjectCells,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_cells(cells, self, time, mix, context);
    }
}

impl LinearAnimationArtboard for ArtboardInstance {
    fn apply_keyed_object(
        &mut self,
        object: CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(&object, &mut self.base, time, mix, context);
    }

    fn apply_keyed_object_borrowed(
        &mut self,
        object: &CoreHandle,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_occurrence(object, &mut self.base, time, mix, context);
    }
    fn apply_keyed_object_cells(
        &mut self,
        _object: &CoreHandle,
        cells: &crate::mechanical_port::source::animation::keyframe_cells::KeyedObjectCells,
        time: f32,
        mix: f32,
        context: Option<&dyn crate::mechanical_port::source::animation::interpolating_keyframe::KeyFrameValueContext>,
    ) {
        KeyedObject::apply_cells(cells, &mut self.base, time, mix, context);
    }
}

#[cfg(test)]
mod draw_range_link_tests {
    use super::{Artboard, RuntimeDrawVisitor};
    use crate::source::{
        component_dirt::ComponentDirt,
        core::{CoreArena, CoreHandle},
        drawable::{RuntimeDrawableOccurrence, RuntimeDrawableWeakOccurrence},
        shapes::shape::Shape,
    };
    use nuxie_render_api::NullRenderer;
    use std::{cell::RefCell, rc::Rc};

    fn tagged_shape(arena: &CoreArena) -> CoreHandle {
        let shape = arena.insert(Shape::default());
        shape
            .with_mut(|object| {
                object
                    .as_component_mut()
                    .unwrap()
                    .set_dirt(ComponentDirt::NONE);
                object
                    .as_drawable_mut()
                    .unwrap()
                    .mark_has_custom_properties();
                object
                    .as_transform_component_mut()
                    .unwrap()
                    .update_render_opacity_state(None);
            })
            .unwrap();
        shape
    }

    fn link(owner: &CoreHandle, previous: &CoreHandle) {
        owner
            .with_mut(|object| {
                object.as_drawable_mut().unwrap().prev =
                    Some(RuntimeDrawableWeakOccurrence::Authored(previous.clone()));
            })
            .unwrap();
    }

    #[test]
    fn draw_range_stops_at_retired_predecessor_even_after_slot_reuse() {
        for reuse_slot in [false, true] {
            let arena = CoreArena::default();
            let root = arena.insert(Artboard::default());
            let first = tagged_shape(&arena);
            let retired = tagged_shape(&arena);
            let tail = tagged_shape(&arena);
            link(&first, &retired);
            link(&retired, &tail);
            drop(arena.remove(&retired).unwrap());
            if reuse_slot {
                let replacement = tagged_shape(&arena);
                assert_eq!(retired.identity_key().1, replacement.identity_key().1);
                assert_ne!(retired.identity_key().2, replacement.identity_key().2);
                link(&replacement, &tail);
            }
            let visits = Rc::new(RefCell::new(Vec::new()));
            let recorded = visits.clone();
            let visitor: RuntimeDrawVisitor = Rc::new(move |owner, _| {
                recorded.borrow_mut().push(owner.clone());
            });
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                artboard.draw_visitor = Some(visitor);
            })
            .unwrap();
            Artboard::draw_drawable_range_handle(
                &root,
                &mut NullRenderer::new(),
                Some(RuntimeDrawableOccurrence::Authored(first.clone())),
                None,
            );
            assert_eq!(*visits.borrow(), vec![first]);
        }
    }

    #[test]
    fn draw_range_follows_callback_relink_and_stops_when_current_is_retired() {
        let arena = CoreArena::default();
        let root = arena.insert(Artboard::default());
        let first = tagged_shape(&arena);
        let old_previous = tagged_shape(&arena);
        let redirected = tagged_shape(&arena);
        let tail = tagged_shape(&arena);
        link(&first, &old_previous);
        link(&redirected, &tail);
        let visits = Rc::new(RefCell::new(Vec::new()));
        let recorded = visits.clone();
        let arena_for_callback = arena.weak_handle();
        let first_for_callback = first.clone();
        let redirected_for_callback = redirected.clone();
        let visitor: RuntimeDrawVisitor = Rc::new(move |owner, _| {
            recorded.borrow_mut().push(owner.clone());
            if owner == &first_for_callback {
                drop(arena_for_callback.remove(&old_previous).unwrap());
                let replacement = tagged_shape(&arena_for_callback);
                assert_eq!(old_previous.identity_key().1, replacement.identity_key().1);
                assert_ne!(old_previous.identity_key().2, replacement.identity_key().2);
                link(owner, &redirected_for_callback);
            } else if owner == &redirected_for_callback {
                drop(arena_for_callback.remove(owner).unwrap());
            }
        });
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.draw_visitor = Some(visitor);
        })
        .unwrap();
        Artboard::draw_drawable_range_handle(
            &root,
            &mut NullRenderer::new(),
            Some(RuntimeDrawableOccurrence::Authored(first.clone())),
            None,
        );
        assert_eq!(*visits.borrow(), vec![first, redirected.clone()]);
        assert!(!redirected.is_alive());
        assert!(tail.is_alive());
    }
}

#[cfg(test)]
mod source_draw_order_tests {
    use super::*;
    use crate::source::drawable::{DrawableProxy, ProxyDrawing};

    struct Probe {
        owner: CoreHandle,
        calls: Rc<RefCell<Vec<&'static str>>>,
    }
    impl ProxyDrawing for Probe {
        fn owner_handle(&self) -> CoreHandle {
            self.owner.clone()
        }
        fn draw_proxy(&mut self, _: &mut Renderer, _: bool) {}
        fn is_proxy_hidden(&self) -> bool {
            false
        }
        fn is_clip_start(&self) -> bool {
            self.calls.borrow_mut().push("start");
            false
        }
        fn is_clip_end(&self) -> bool {
            self.calls.borrow_mut().push("end");
            false
        }
        fn will_clip(&self) -> bool {
            self.calls.borrow_mut().push("will_clip");
            true
        }
    }
    #[test]
    fn clear_operations_preserves_source_short_circuit_virtual_calls() {
        let arena = CoreArena::default();
        let owner = arena.insert(crate::source::node::Node::default());
        let calls = Rc::new(RefCell::new(Vec::new()));
        let proxy = Rc::new(RefCell::new(DrawableProxy::new(Box::new(Probe {
            owner,
            calls: calls.clone(),
        }))));
        let mut artboard = Artboard::default();
        artboard.first_drawable = Some(RuntimeDrawableOccurrence::runtime_proxy(proxy));
        artboard.clear_redundant_operations();
        assert_eq!(&*calls.borrow(), &["start", "end", "start"]);
    }
}

#[cfg(test)]
#[path = "artboard_init_contract_tests.rs"]
mod artboard_init_contract_tests;

#[cfg(test)]
#[path = "artboard_rebuild_tests.rs"]
mod artboard_rebuild_tests;

// The check is a sibling of the module that applies a batch, so the apply
// side's live tree helpers are out of its reach (artboard_command_check.rs).
#[path = "artboard_command_check.rs"]
mod artboard_command_check;
#[path = "artboard_commands.rs"]
mod artboard_commands;
pub use artboard_commands::{
    BatchApplied, BatchError, BatchProblem, Command, CommandId, CommandValue,
    INSTEAD_OF_A_BOX_UNDER_A_SHAPE, INSTEAD_OF_A_MOVE_OUTSIDE_LAYOUT,
    INSTEAD_OF_AN_EXIT_SPLITTING_A_REFERENCE, ObjectRef, SurfaceFlight,
};
pub(crate) use artboard_commands::{ExitOwner, MotionTargets, whole_number_accepted};

#[path = "artboard_value_write.rs"]
mod artboard_value_write;
pub(crate) use artboard_value_write::{ExistingValue, WriteRoute, write_existing};

#[cfg(test)]
#[path = "artboard_commands_tests.rs"]
mod artboard_commands_tests;

#[cfg(test)]
#[path = "artboard_commands_rig_tests.rs"]
mod artboard_commands_rig_tests;

#[cfg(test)]
#[path = "artboard_draw_contract_tests.rs"]
mod artboard_draw_contract_tests;

#[cfg(test)]
#[path = "artboard_animation_context_tests.rs"]
mod artboard_animation_context_tests;

#[cfg(test)]
#[path = "artboard_keyed_object_borrow_tests.rs"]
mod keyed_object_borrow_tests;

#[cfg(test)]
mod source_state_reentrant_tests {
    use super::Artboard;

    #[test]
    fn source_list_reads_stay_empty_without_allocating() {
        let board = Artboard::default();
        board.with_animation_handles(|values| assert!(values.is_empty()));
        board.with_state_machine_handles(|values| assert!(values.is_empty()));
        assert!(board.source_state.get().is_none());
    }

    #[test]
    fn source_list_callbacks_can_build_the_keyframe_index() {
        for animations in [true, false] {
            let board = Artboard::default();
            let check = |values: &[super::CoreHandle]| {
                assert!(values.is_empty());
                assert!(!board.has_key_frame_source_binds());
                assert!(
                    board
                        .source_state
                        .get()
                        .unwrap()
                        .key_frame_binds_built
                        .get()
                );
            };
            if animations {
                board.with_animation_handles(check);
            } else {
                board.with_state_machine_handles(check);
            }
        }
    }
}
