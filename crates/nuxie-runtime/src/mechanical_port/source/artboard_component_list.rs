use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};

static ITEMS_VERSION: AtomicU32 = AtomicU32::new(0);

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static QUIET_ROW_SKIPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static QUIET_ROWS_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static VERIFY_QUIET_ROWS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Test support: the row update passes lists have run, and the layout
/// solves those passes ran.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowUpdates {
    pub passes: u64,
    pub solves: u64,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static ROW_UPDATES: std::cell::Cell<RowUpdates> =
        const { std::cell::Cell::new(RowUpdates { passes: 0, solves: 0 }) };
}

#[derive(Clone, Copy)]
enum RowPass {
    Advance,
    Settle,
    UpdateDataBinds,
    Update,
}

/// The callback-visible portion of the list, shared so a hosted artboard can
/// wake its current host during a synchronous layout callback into that list.
#[derive(Clone, Default)]
pub(crate) struct QuietRowHostState {
    bits: Rc<RefCell<Vec<u64>>>,
    artboards: Rc<RefCell<Vec<Option<CoreHandle>>>>,
}
impl QuietRowHostState {
    pub(crate) fn hosted_row_woke(&self, artboard: &CoreHandle, row: u32) {
        if self
            .artboards
            .borrow()
            .get(row as usize)
            .and_then(Option::as_ref)
            == Some(artboard)
        {
            if let Some(word) = self.bits.borrow_mut().get_mut(row as usize >> 6) {
                *word &= !(1u64 << (row & 63));
            }
        }
    }
}

use crate::css_layout::group_opacity::{draw_lifted, take_lifted};
use crate::mechanical_port::source::{
    advance_flags::AdvanceFlags,
    advancing_component::QuietState,
    animation::property_recorder::PropertyRecorder,
    animation::state_machine_instance::{RuntimeStateMachineInstanceHandle, StateMachineInstance},
    artboard::{
        Artboard, ArtboardInstance, RuntimeArtboardInstanceHandle,
        RuntimeArtboardInstanceWeakHandle,
    },
    artboard_host::ArtboardHost,
    artboard_list_map_rule::ArtboardListMapRule,
    component::Component,
    component_dirt::ComponentDirt,
    constraints::{
        constrainable_list::{ConstrainableList, ConstrainableListState},
        scrolling::scroll_constraint::ScrollConstraint,
    },
    core::{CoreHandle, CoreHandleMap},
    data_bind::data_context::{DataContext, RuntimeDataContextHandle},
    dirtyable::Dirtyable,
    file::{File, RuntimeFileWeakHandle},
    generated::artboard_component_list_base::ArtboardComponentListBaseCallbacks,
    hit_info::HitInfo,
    input::{
        focus_manager::RuntimeFocusManagerHandle,
        focus_node::{FocusNode, FocusNodeRef},
    },
    layout::{
        artboard_component_list_override::ArtboardComponentListOverride,
        layout_enums::{LayoutDirection, LayoutStyleInterpolation},
        layout_node_provider::{LayoutNodeProvider, LayoutNodeProviderState},
    },
    layout_component::{
        LayoutComponent, is_transparent_layout_container, joins_layout_through_container,
    },
    math::{aabb::Aabb, mat2d::Mat2D, vec2d::Vec2D},
    renderer::Renderer,
    resetting_component::ResettingComponent,
    semantic::semantic_data::SemanticData,
    transform_component::TransformComponent,
    viewmodel::{
        symbol_type::SymbolType,
        viewmodel_instance::ViewModelInstance,
        viewmodel_instance_list_item::ViewModelInstanceListItem,
        viewmodel_instance_number::ViewModelInstanceNumber,
        viewmodel_instance_value::{ValueDependentHandle, ViewModelInstanceValue},
        viewmodel_value_dependent::ViewModelValueDependent,
    },
    virtualizing_component::VirtualizingComponent,
};

pub use crate::mechanical_port::source::generated::artboard_component_list_base::ArtboardComponentListBase;

pub struct ArtboardListDrawIndexDependent {
    list: CoreHandle,
    value: CoreHandle,
    identity: Option<ValueDependentHandle>,
}

impl ArtboardListDrawIndexDependent {
    pub fn new(list: CoreHandle, value: CoreHandle) -> Rc<RefCell<dyn ViewModelValueDependent>> {
        let dependent = Rc::new(RefCell::new(Self {
            list,
            value: value.clone(),
            identity: None,
        }));
        let erased: Rc<RefCell<dyn ViewModelValueDependent>> = dependent.clone();
        let identity = ValueDependentHandle::runtime(&erased);
        dependent.borrow_mut().identity = Some(identity.clone());
        value.with_downcast_mut::<ViewModelInstanceValue, _>(|value| {
            value.add_dependent(identity);
        });
        erased
    }

    pub fn clear(&mut self) {
        if let Some(identity) = self.identity.take() {
            self.value
                .with_downcast_mut::<ViewModelInstanceValue, _>(|value| {
                    value.remove_dependent(&identity);
                });
        }
    }
}

impl Drop for ArtboardListDrawIndexDependent {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Dirtyable for ArtboardListDrawIndexDependent {
    fn add_dirt(&mut self, _value: ComponentDirt, _recurse: bool) {
        self.list
            .with_downcast_mut::<ArtboardComponentList, _>(|list| {
                list.invalidate_ordered_list_indices_cache();
                list.component_mut()
                    .add_dirt(ComponentDirt::COMPONENTS, false);
            });
    }
}

impl ViewModelValueDependent for ArtboardListDrawIndexDependent {
    fn relink_data_bind(&mut self) {}
}

pub struct ArtboardComponentList {
    pub base: ArtboardComponentListBase,
    data_bind_path_referencer:
        crate::mechanical_port::source::data_bind_path_referencer::DataBindPathReferencer,
    list_items: Vec<CoreHandle>,
    // Nuxie per-row collapse is keyed by item identity, so reorders retain it.
    pub(crate) live_move_rows: Option<Box<crate::live_move::collapse::RowState>>,
    artboards_map: HashMap<u32, CoreHandle>,
    artboard_instances_map: CoreHandleMap<RuntimeArtboardInstanceHandle>,
    state_machines_map: CoreHandleMap<RuntimeStateMachineInstanceHandle>,
    resource_pool: CoreHandleMap<Vec<Option<RuntimeArtboardInstanceHandle>>>,
    state_machines_pool: CoreHandleMap<Vec<RuntimeStateMachineInstanceHandle>>,
    property_recorders_map: CoreHandleMap<Rc<RefCell<PropertyRecorder>>>,
    artboard_transforms: CoreHandleMap<Mat2D>,
    artboard_instances_by_index: Vec<Option<RuntimeArtboardInstanceHandle>>,
    state_machines_by_index: Vec<Option<RuntimeStateMachineInstanceHandle>>,
    file: Option<RuntimeFileWeakHandle>,
    artboard_sizes: Vec<Vec2D>,
    items_version: u32,
    realized_indices: Vec<i32>,
    layout_size: Vec2D,
    layout_size_version: u32,
    layout_size_gap: f32,
    layout_size_is_horz: bool,
    inactive_change_sequence: crate::mechanical_port::source::artboard_host::InactiveChangeMark,
    window_state: Vec<u8>,
    window_order: Vec<i32>,
    window_visible_count: i32,
    artboard_map_rules: HashMap<i32, i32>,
    list_scope_focus_node: Option<FocusNodeRef>,
    list_row_focus_nodes: Vec<Option<FocusNodeRef>>,
    pending_focus_tree_build: Option<RuntimeFocusManagerHandle>,
    list_has_duplicate_items: bool,
    quiet_rows: Rc<RefCell<Vec<u64>>>,
    /// Upstream 8e1862e2 `m_fallbackFontsGeneration`: the generation the rows
    /// last advanced under, since text in a quiet row reshapes for new
    /// fallback fonts too.
    fallback_fonts_generation: u32,
    quiet_row_artboards: Rc<RefCell<Vec<Option<CoreHandle>>>>,
    never_quiet_rows: Vec<u64>,
    list_uses_draw_index_sort: bool,
    ordered_list_indices_cache_valid: bool,
    updating_list: bool,
    advances_nested: bool,
    cached_ordered_list_indices: Vec<i32>,
    draw_index_dependents: CoreHandleMap<Rc<RefCell<dyn ViewModelValueDependent>>>,
    provider_state: LayoutNodeProviderState,
    constrainable_list_state: ConstrainableListState,
    /// Nuxie `rowArtboardId` (60024): the index in the file's artboards of
    /// the artboard a keyed list's rows are made from. `u32::MAX` when the
    /// record does not set it, and then the list is not keyed.
    row_artboard_id: u32,
    /// Nuxie `isPageRows` (60026): whether a keyed list's rows are its
    /// page's rows. It counts only on a keyed list.
    is_page_rows: bool,
    /// Nuxie `KeyedRowArtboard` children (60003): the further artboards a
    /// keyed list's rows may be made from, by their index in the file's
    /// artboards. With `row_artboard_id` they are the list's declared set.
    declared_row_artboards: Vec<u32>,
    /// A keyed list's rows in the order the host's operations left them. A
    /// row mounted this round is here and in the instance maps before the
    /// round commits the order into `list_items`.
    keyed_rows: Vec<CoreHandle>,
    /// The key each keyed row was mounted by, by its list item.
    keyed_row_keys: CoreHandleMap<Box<[u8]>>,
    /// The artboard each keyed row was made from, by its list item, kept
    /// until the row is discarded.
    keyed_row_sources: CoreHandleMap<CoreHandle>,
    /// Whether `keyed_rows` has changed since the list last took it.
    keyed_rows_pending: bool,
    /// List items of keyed rows the last list change discarded, released
    /// from the arena once no borrow of this list is open.
    keyed_discarded: Vec<CoreHandle>,
}

/// Why a keyed row operation was refused. A refused operation changes
/// nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyedRowRefusal {
    /// The list's record sets no `rowArtboardId`.
    NotKeyed,
    /// The declared artboard the mount names is not one of the file's.
    NoRowArtboard,
    /// The mount names an artboard the list does not declare.
    NotRowArtboard,
    /// A row with this key is already mounted.
    KeyExists,
    /// No row with this key is mounted.
    KeyNotFound,
    /// The place is past the last row.
    PlaceOutOfRange,
}

impl Default for ArtboardComponentList {
    fn default() -> Self {
        Self {
            base: ArtboardComponentListBase::default(),
            data_bind_path_referencer: Default::default(),
            list_items: Vec::new(),
            live_move_rows: None,
            artboards_map: HashMap::new(),
            artboard_instances_map: CoreHandleMap::default(),
            state_machines_map: CoreHandleMap::default(),
            resource_pool: CoreHandleMap::default(),
            state_machines_pool: CoreHandleMap::default(),
            property_recorders_map: CoreHandleMap::default(),
            artboard_transforms: CoreHandleMap::default(),
            artboard_instances_by_index: Vec::new(),
            state_machines_by_index: Vec::new(),
            file: None,
            artboard_sizes: Vec::new(),
            items_version: 0,
            realized_indices: Vec::new(),
            layout_size: Vec2D::default(),
            layout_size_version: 0,
            layout_size_gap: 0.0,
            layout_size_is_horz: false,
            inactive_change_sequence: Default::default(),
            window_state: Vec::new(),
            window_order: Vec::new(),
            window_visible_count: 0,
            artboard_map_rules: HashMap::new(),
            list_scope_focus_node: None,
            list_row_focus_nodes: Vec::new(),
            pending_focus_tree_build: None,
            list_has_duplicate_items: false,
            quiet_rows: Rc::new(RefCell::new(Vec::new())),
            fallback_fonts_generation:
                crate::mechanical_port::source::text_engine::fallback_fonts_generation(),
            quiet_row_artboards: Rc::new(RefCell::new(Vec::new())),
            never_quiet_rows: Vec::new(),
            list_uses_draw_index_sort: false,
            ordered_list_indices_cache_valid: false,
            updating_list: false,
            advances_nested: true,
            cached_ordered_list_indices: Vec::new(),
            draw_index_dependents: CoreHandleMap::default(),
            provider_state: LayoutNodeProviderState::default(),
            constrainable_list_state: ConstrainableListState::default(),
            row_artboard_id: u32::MAX,
            is_page_rows: false,
            declared_row_artboards: Vec::new(),
            keyed_rows: Vec::new(),
            keyed_row_keys: CoreHandleMap::default(),
            keyed_row_sources: CoreHandleMap::default(),
            keyed_rows_pending: false,
            keyed_discarded: Vec::new(),
        }
    }
}

impl Drop for ArtboardComponentList {
    fn drop(&mut self) {
        self.clear();
    }
}

crate::mechanical_port::source::transform_component::impl_transform_update!(
    ArtboardComponentList,
    |owner, dirt| {
        crate::mechanical_port::source::transform_component::update_transform_super::<Self>(
            owner, dirt,
        );
        if owner.is_alive() {
            Self::update_after_transform_occurrence(owner, dirt);
        }
    },
    crate::mechanical_port::source::transform_component::update_local_transform::<Self>,
    |owner| {
        owner.with_downcast_mut::<Self, _>(|object| object.update_world_transform_before_super());
        crate::mechanical_port::source::node::Node::update_world_transform_occurrence::<Self>(
            owner,
        );
    },
    crate::mechanical_port::source::transform_component::compose_world_transform::<Self>,
    |owner| {
        let Some((layout,list,transforms)) = owner.with_downcast::<Self,_>(|object| {
            (object.layout_constraint_handles(), object.active_list_constraint_handles(),
             crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_transform_component(object).expect("transform receiver").constraints().to_vec())
        }) else { return; };
        crate::mechanical_port::source::transform_component::apply_constraint_lists(
            owner, layout, list, transforms, true,
        );
    }
);

impl ArtboardComponentList {
    // Nuxie: all frame walks share this active row projection.
    pub(crate) fn live_move_frame_indices(&self) -> &[i32] {
        if !self.live_move_has_sleeping_rows() {
            &self.realized_indices
        } else {
            &self.live_move_rows.as_ref().unwrap().active
        }
    }

    pub const TYPE_KEY: u16 = ArtboardComponentListBase::TYPE_KEY;

    fn drawable(&self) -> &crate::mechanical_port::source::drawable::Drawable {
        &self.base.base
    }

    fn drawable_mut(&mut self) -> &mut crate::mechanical_port::source::drawable::Drawable {
        &mut self.base.base
    }

    fn transform(&self) -> &TransformComponent {
        &self.base.base.base.base.base.base
    }

    fn transform_mut(&mut self) -> &mut TransformComponent {
        &mut self.base.base.base.base.base.base
    }

    fn container(
        &self,
    ) -> &crate::mechanical_port::source::container_component::ContainerComponent {
        &self.transform().base.base.base.base
    }

    fn container_mut(
        &mut self,
    ) -> &mut crate::mechanical_port::source::container_component::ContainerComponent {
        &mut self.transform_mut().base.base.base.base
    }

    fn component(&self) -> &Component {
        &self.transform().base.base.base.base.base.base
    }

    fn component_mut(&mut self) -> &mut Component {
        &mut self.transform_mut().base.base.base.base.base.base
    }

    pub fn core_type(&self) -> u16 {
        self.base.core_type()
    }

    pub fn collapse(&mut self, value: bool) -> bool {
        crate::mechanical_port::source::generated::core_registry::CoreCapabilities::component_collapse(
            self, value,
        )
    }

    pub(crate) fn collapse_after_super(&mut self, value: bool) {
        // Nuxie: CoreHandle completes this after releasing its mutable payload.
        // Effective visibility can walk through this same list from a child.
        if let Some(state) = self.live_move_rows.as_mut() {
            state.pending_collapse = Some(value);
            return;
        }
        for &index in &self.realized_indices {
            if let Some(row) = self.artboard_instance(index) {
                Artboard::sync_semantic_boundary_with_host_state(
                    &row.core_handle(),
                    self.component().is_collapsed(),
                );
            }
        }
    }

    pub(crate) fn collapse_after_super_occurrence(owner: &CoreHandle, _value: bool) {
        let managed = owner
            .with_downcast::<Self, _>(|list| list.live_move_collapse_enabled())
            .unwrap_or(false);
        Self::for_each_realized_occurrence(owner, |index, row| {
            if managed {
                Self::reconcile_row_collapse_occurrence(owner, index, &row);
            } else {
                row.sync_semantic_boundary();
            }
        });
    }

    // Nuxie: every opt-in reconciliation uses the same effective state,
    // including wake under a collapsed ancestor across artboard boundaries.
    pub(crate) fn reconcile_row_collapse_occurrence(
        owner: &CoreHandle,
        index: i32,
        row: &RuntimeArtboardInstanceHandle,
    ) -> bool {
        let hidden = owner
            .with(|o| crate::live_move::effectively_hidden(o, Some(index)))
            .unwrap_or(true);
        crate::live_move::apply_row_collapse(row, hidden);
        row.sync_semantic_boundary();
        crate::live_move::reconcile_row_hosts(row);
        hidden
    }

    pub fn clear(&mut self) {
        self.pending_focus_tree_build = None;
        crate::hosted_scene::membership_changed(self);
        self.live_move_rows = None;
        self.reset_quiet_rows(0);
        for artboard in self.artboard_instances_map.values() {
            artboard.cleanup_semantic_tree();
        }
        self.clear_draw_index_listeners();
        self.invalidate_ordered_list_indices_cache();
        for artboard in self.artboard_instances_map.values() {
            artboard.cleanup_focus_tree();
        }
        self.remove_list_scope_focus_node();
        self.list_row_focus_nodes.clear();
        self.state_machines_map.clear();
        self.artboard_instances_by_index.clear();
        self.realized_indices.clear();
        self.quiet_row_artboards.borrow_mut().clear();
        self.state_machines_by_index.clear();
        self.artboard_instances_map.clear();
        self.list_items.clear();
        self.list_has_duplicate_items = false;
        self.artboards_map.clear();
        self.state_machines_pool.clear();
        self.resource_pool.clear();
        self.clear_keyed_rows();
    }

    /// Forget every keyed row, as clearing the list's items does. The items'
    /// arena drops them with the artboard that holds this list.
    fn clear_keyed_rows(&mut self) {
        self.keyed_rows.clear();
        self.keyed_row_keys.clear();
        self.keyed_row_sources.clear();
        self.keyed_rows_pending = false;
        self.keyed_discarded.clear();
    }

    pub(crate) fn unbind_occurrence(owner: &CoreHandle) {
        let artboards = owner
            .with_downcast_mut::<Self, _>(|list| {
                list.pending_focus_tree_build = None;
                crate::hosted_scene::membership_changed(list);
                list.live_move_rows = None;
                list.reset_quiet_rows(0);
                list.artboard_instances_map
                    .values()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("live ArtboardComponentList");
        for artboard in &artboards {
            artboard.cleanup_semantic_tree();
        }
        owner.with_downcast_mut::<Self, _>(|list| {
            list.clear_draw_index_listeners();
            list.invalidate_ordered_list_indices_cache();
        });
        for artboard in &artboards {
            artboard.cleanup_focus_tree();
        }
        drop(artboards);
        owner.with_downcast_mut::<Self, _>(|list| {
            list.remove_list_scope_focus_node();
            list.list_row_focus_nodes.clear();
        });
        // Release each owning collection in the existing teardown order, with
        // no list payload borrow held across child destructors and callbacks.
        drop(
            owner.with_downcast_mut::<Self, _>(|list| std::mem::take(&mut list.state_machines_map)),
        );
        drop(owner.with_downcast_mut::<Self, _>(|list| {
            std::mem::take(&mut list.artboard_instances_by_index)
        }));
        owner.with_downcast_mut::<Self, _>(|list| {
            list.realized_indices.clear();
            list.quiet_row_artboards.borrow_mut().clear();
        });
        drop(owner.with_downcast_mut::<Self, _>(|list| {
            std::mem::take(&mut list.state_machines_by_index)
        }));
        drop(
            owner.with_downcast_mut::<Self, _>(|list| {
                std::mem::take(&mut list.artboard_instances_map)
            }),
        );
        owner.with_downcast_mut::<Self, _>(|list| {
            list.list_items.clear();
            list.list_has_duplicate_items = false;
            list.artboards_map.clear();
            list.clear_keyed_rows();
        });
        drop(
            owner
                .with_downcast_mut::<Self, _>(|list| std::mem::take(&mut list.state_machines_pool)),
        );
        drop(owner.with_downcast_mut::<Self, _>(|list| std::mem::take(&mut list.resource_pool)));
    }

    pub fn artboard_count(&self) -> usize {
        self.list_items.len()
    }

    pub fn layout_node(
        &self,
        index: i32,
    ) -> Option<crate::mechanical_port::source::layout::layout_node_provider::LayoutNodeKey> {
        // Nuxie: a collapsed row contributes no layout node.
        if self.live_move_row_collapsed(index) {
            return None;
        }
        let artboard = self.artboard_instance(index)?;
        artboard.with_artboard_mut(|artboard| {
            artboard.take_layout_data();
            artboard.layout_node_key(0)
        })
    }

    pub fn list_item(&self, index: i32) -> Option<CoreHandle> {
        if index >= 0 && (index as usize) < self.list_items.len() {
            return Some(self.list_items[index as usize].clone());
        }
        None
    }

    pub fn artboard_instance(&self, index: i32) -> Option<RuntimeArtboardInstanceHandle> {
        (index >= 0)
            .then(|| self.artboard_instances_by_index.get(index as usize))
            .flatten()
            .cloned()
            .flatten()
    }

    pub fn index_of_artboard_instance(&self, instance: &RuntimeArtboardInstanceHandle) -> i32 {
        for (index, item) in self.list_items.iter().enumerate() {
            if self
                .artboard_instances_map
                .get(item)
                .is_some_and(|artboard| artboard.downgrade().ptr_eq(&instance.downgrade()))
            {
                return index as i32;
            }
        }
        -1
    }

    /// Nuxie: each row's instance, in the list's order, as the artboard a
    /// semantic boundary names; `None` for a row not built.
    pub(crate) fn row_artboards(&self) -> impl Iterator<Item = Option<CoreHandle>> + '_ {
        self.artboard_instances_by_index
            .iter()
            .map(|row| row.as_ref().map(RuntimeArtboardInstanceHandle::core_handle))
    }

    pub fn state_machine_instance(&self, index: i32) -> Option<RuntimeStateMachineInstanceHandle> {
        (index >= 0)
            .then(|| self.state_machines_by_index.get(index as usize))
            .flatten()
            .cloned()
            .flatten()
    }

    fn set_rows_for_item(
        &mut self,
        index: i32,
        item: &CoreHandle,
        artboard: Option<RuntimeArtboardInstanceHandle>,
        state_machine: Option<RuntimeStateMachineInstanceHandle>,
    ) {
        if !self.list_has_duplicate_items {
            if index >= 0 && self.list_items.get(index as usize) == Some(item) {
                self.reset_quiet_row(index as usize);
                self.quiet_row_artboards.borrow_mut()[index as usize] =
                    artboard.as_ref().map(|instance| instance.core_handle());
                self.artboard_instances_by_index[index as usize] = artboard;
                self.state_machines_by_index[index as usize] = state_machine;
                self.mark_realized(
                    index as usize,
                    self.artboard_instances_by_index[index as usize].is_some(),
                );
            }
            return;
        }
        for i in 0..self.list_items.len() {
            if &self.list_items[i] == item {
                self.reset_quiet_row(i);
                self.quiet_row_artboards.borrow_mut()[i] =
                    artboard.as_ref().map(|instance| instance.core_handle());
                self.artboard_instances_by_index[i] = artboard.clone();
                self.state_machines_by_index[i] = state_machine.clone();
                self.mark_realized(i, artboard.is_some());
            }
        }
    }

    pub fn mark_layout_node_dirty(&mut self, _should_force_update_layout_bounds: bool) {
        let parent_is_row = self.main_axis_is_row();
        let parent_is_stack = self.is_stack();
        let mut k = 0;
        while let Some(&index) = self.live_move_frame_indices().get(k) {
            if !self.live_move_row_collapsed(index)
                && let Some(artboard) = self.artboard_instance(index)
            {
                LayoutComponent::set_parent_is_row_with_host_occurrence(
                    &artboard.core_handle(),
                    parent_is_row,
                    Some(self),
                );
                LayoutComponent::set_parent_is_stack_with_host_occurrence(
                    &artboard.core_handle(),
                    parent_is_stack,
                    Some(self),
                );
            }
            k += 1;
        }
    }

    pub fn update_layout_bounds(&mut self, animate: bool) {
        // Buffered items are realized but off screen. Writing their measured size
        // into the artboard sizes would feed back into the virtualizer, which sums
        // that same table to pick the visible window - so only visible items
        // report their size.
        let has_virtual_window = self.virtualization_enabled() && self.window_visible_count > 0;
        let mut k = 0;
        while let Some(&index) = self.live_move_frame_indices().get(k) {
            if !self.live_move_row_collapsed(index)
                && let Some(artboard) = self.artboard_instance(index)
            {
                let bounds = artboard.with_artboard_mut(|artboard| {
                    artboard.update_layout_bounds(animate);
                    artboard.layout_bounds()
                });
                if !has_virtual_window || self.is_within_visible_window(index) {
                    self.set_item_size(Vec2D::new(bounds.width(), bounds.height()), index);
                }
            }
            k += 1;
        }
        self.compute_layout_bounds();
    }

    pub(crate) fn finish_layout_bounds_occurrence(owner: &CoreHandle) {
        let scroll = owner
            .with_downcast_mut::<Self, _>(Self::compute_layout_size_before_constraint)
            .expect("live ArtboardComponentList");
        if let Some(scroll) = scroll {
            ScrollConstraint::constrain_virtualized_occurrence(&scroll, true);
        }
    }

    pub fn cascade_layout_style(
        &mut self,
        inherited_interpolation: LayoutStyleInterpolation,
        inherited_interpolator: Option<CoreHandle>,
        inherited_interpolation_time: f32,
        direction: LayoutDirection,
    ) -> bool {
        let mut k = 0;
        while let Some(&index) = self.live_move_frame_indices().get(k) {
            if !self.live_move_row_collapsed(index)
                && let Some(artboard) = self.artboard_instance(index)
            {
                LayoutComponent::cascade_layout_style_occurrence(
                    &artboard.core_handle(),
                    inherited_interpolation,
                    inherited_interpolator.clone(),
                    inherited_interpolation_time,
                    direction,
                );
            }
            k += 1;
        }
        false
    }

    pub fn sync_style_changes(&mut self) -> bool {
        let mut changed = false;
        let mut k = 0;
        while let Some(&index) = self.live_move_frame_indices().get(k) {
            if !self.live_move_row_collapsed(index)
                && let Some(artboard) = self.artboard_instance(index)
            {
                if artboard.sync_style_changes() {
                    changed = true;
                }
            }
            k += 1;
        }
        changed
    }

    pub fn find_artboard(&mut self, list_item: &CoreHandle) -> Option<CoreHandle> {
        // Nuxie: a keyed row is made from the artboard its mount chose.
        if self.is_keyed() {
            return self.keyed_row_sources.get(list_item).cloned();
        }
        let view_model_id = list_item
            .with_downcast::<ViewModelInstanceListItem, _>(|item| item.view_model_instance())
            .flatten()?
            .with_downcast::<ViewModelInstance, _>(|instance| instance.base.view_model_id())?;
        if let Some(artboard) = self.artboards_map.get(&view_model_id) {
            return Some(artboard.clone());
        }
        let artboards = self.file.as_ref()?.with_file(File::artboards)?;
        if let Some(artboard_index) = self.artboard_map_rules.get(&(view_model_id as i32)) {
            if *artboard_index >= 0 && (*artboard_index as usize) < artboards.len() {
                let artboard = artboards[*artboard_index as usize].clone();
                self.artboards_map.insert(view_model_id, artboard.clone());
                return Some(artboard);
            }
        }
        for artboard in artboards {
            if artboard
                .with_downcast::<Artboard, _>(|artboard| artboard.base.view_model_id())
                .is_some_and(|id| id == view_model_id)
            {
                self.artboards_map.insert(view_model_id, artboard.clone());
                return Some(artboard);
            }
        }
        None
    }

    fn dispose_list_item(&mut self, list_item: &CoreHandle) {
        self.remove_artboard(list_item.clone());
    }

    fn pool_list_item(&mut self, list_item: &CoreHandle) {
        let source = self.find_artboard(list_item);
        let reusable = source.as_ref().is_some_and(|source| {
            source
                .with_downcast::<Artboard, _>(|artboard| {
                    !artboard.hosts_artboards() && !artboard.uses_scripts()
                })
                .unwrap_or(false)
        });
        if !reusable || !self.artboard_instances_map.contains_key(list_item) {
            self.remove_artboard(list_item.clone());
            return;
        }
        let source = source.unwrap();
        let machine = self.state_machines_map.get(list_item).cloned();
        if let Some(machine) = &machine {
            machine.with_instance_mut(|machine| machine.set_external_semantic_manager(None, None));
        }
        let artboard = self.artboard_instances_map.get(list_item).cloned().unwrap();
        artboard.cleanup_semantic_tree();
        artboard.cleanup_focus_tree();
        self.clear_artboard_override(&artboard);
        self.artboard_instances_map.remove(list_item);
        self.resource_pool
            .entry(source.clone())
            .or_default()
            .push(Some(artboard));
        if let Some(machine) = self.state_machines_map.remove(list_item) {
            self.state_machines_pool
                .entry(source)
                .or_default()
                .push(machine);
        }
        self.remove_artboard(list_item.clone());
    }

    fn create_or_reuse_artboard_at_occurrence(owner: &CoreHandle, index: i32) {
        let pooled = owner
            .with_downcast_mut::<Self, _>(|list| {
                let item = list.list_item(index)?;
                let source = list.find_artboard(&item)?;
                if list
                    .resource_pool
                    .get(&source)
                    .is_none_or(|pool| pool.is_empty())
                {
                    return None;
                }
                list.create_artboard_recorders(source.clone());
                let artboard = list
                    .resource_pool
                    .get_mut(&source)
                    .unwrap()
                    .pop()
                    .unwrap()
                    .expect("pooled row owns its artboard");
                Some((source, item, artboard))
            })
            .flatten();
        let Some((source, item, artboard)) = pooled else {
            Self::create_artboard_at_occurrence(owner, index, false);
            return;
        };
        Self::apply_recorders_to_artboard_occurrence(owner, &artboard, &source);
        let artboard_override = owner
            .with_downcast_mut::<Self, _>(|list| list.artboard_override_for_item(item))
            .flatten();
        if let Some(artboard_override) = artboard_override {
            artboard_override
                .with_downcast_mut::<ArtboardComponentListOverride, _>(|override_| {
                    override_.add_artboard(&artboard);
                })
                .expect("selected ArtboardComponentListOverride remains live");
        }
        Self::add_artboard_at_occurrence(owner, artboard, index, false);
    }

    fn release_pools(&mut self) {
        self.state_machines_pool.clear();
        self.resource_pool.clear();
    }

    pub(crate) fn live_row_artboards(&self) -> Vec<RuntimeArtboardInstanceHandle> {
        self.artboard_instances_map.values().cloned().collect()
    }

    /// Whether this list will advance its hosted rows when its parent artboard
    /// advances. Shared by `advance_component_occurrence` and the static-page
    /// owed-time walk (`Artboard::has_springing_drag_sources`) so they cannot
    /// drift (UNIV-8132).
    pub(crate) fn advances_hosted_rows(&self) -> bool {
        self.artboard_count() > 0 && !self.component().is_collapsed()
    }

    /// Hosted row artboards that `advance_component_occurrence` will advance
    /// on this step (empty when collapsed or empty; skips quiet and collapsed
    /// rows via `next_awake_row`).
    pub(crate) fn advancing_row_artboards(&self) -> Vec<RuntimeArtboardInstanceHandle> {
        if !self.advances_hosted_rows() {
            return Vec::new();
        }
        let mut rows = Vec::new();
        let mut index = self.next_awake_row(0);
        while index < self.artboard_count() {
            if let Some(artboard) = self.artboard_instance(index as i32) {
                rows.push(artboard);
            }
            index = self.next_awake_row(index + 1);
        }
        rows
    }

    /// Our layer (UNIV-7944): give any live row that has no state machine of
    /// its own a pointer router when its subtree needs one.
    pub(crate) fn ensure_row_pointer_routers_occurrence(owner: &CoreHandle) {
        let missing: Vec<(CoreHandle, RuntimeArtboardInstanceHandle)> = owner
            .with_downcast::<Self, _>(|list| {
                list.artboard_instances_map
                    .iter()
                    .filter(|(item, _)| !list.state_machines_map.contains_key(item))
                    .map(|(item, artboard)| (item.clone(), artboard.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (item, artboard) in missing {
            if !artboard.needs_pointer_router() {
                continue;
            }
            let Some(router) = artboard.router_state_machine_handle() else {
                continue;
            };
            Self::link_state_machine_to_artboard_occurrence(owner, &router, &artboard);
            owner.with_downcast_mut::<Self, _>(|list| {
                if !list.artboard_instances_map.contains_key(&item)
                    || list.state_machines_map.contains_key(&item)
                {
                    return;
                }
                list.state_machines_map.insert(item.clone(), router.clone());
                for (index, listed) in list.list_items.iter().enumerate() {
                    if *listed == item && index < list.state_machines_by_index.len() {
                        list.state_machines_by_index[index] = Some(router.clone());
                    }
                }
            });
        }
    }

    fn create_state_machine_instance_occurrence(
        owner: &CoreHandle,
        artboard: &RuntimeArtboardInstanceHandle,
    ) -> Option<RuntimeStateMachineInstanceHandle> {
        // Upstream ArtboardComponentList::createStateMachineInstance uses the
        // authored default when present and otherwise falls back to machine 0.
        let default_index =
            artboard.with_artboard(|artboard| artboard.base.default_state_machine_index());
        let state_machine_index = component_list_state_machine_index(default_index);
        let instance = artboard
            .state_machine_instance_handle(state_machine_index)
            .or_else(|| {
                artboard
                    .needs_pointer_router()
                    .then(|| artboard.router_state_machine_handle())
                    .flatten()
            })?;
        Self::link_state_machine_to_artboard_occurrence(owner, &instance, artboard);
        Some(instance)
    }

    pub fn ensure_list_scope_focus_node(
        &mut self,
        focus_manager: RuntimeFocusManagerHandle,
        host_parent: Option<FocusNodeRef>,
    ) {
        if self.list_scope_focus_node.is_none() {
            let node = FocusNode::make_structural_scope();
            node.borrow_mut().name = "ArtboardComponentListScope".to_owned();
            self.list_scope_focus_node = Some(node);
        }
        focus_manager.with_focus_manager_mut(|manager| {
            manager.add_child(
                host_parent,
                self.list_scope_focus_node.clone().unwrap(),
                None,
            );
        });
        self.sync_list_row_nodes_with_list(focus_manager);
    }

    pub fn list_scope_focus_node(&self) -> Option<FocusNodeRef> {
        self.list_scope_focus_node.clone()
    }

    pub fn remove_list_scope_focus_node(&mut self) {
        for index in 0..self.list_row_focus_nodes.len() {
            let Some(node) = self.list_row_focus_nodes[index].clone() else {
                continue;
            };
            let focus_manager = node.borrow().manager();
            if let Some(focus_manager) = focus_manager {
                focus_manager.with_focus_manager_mut(|manager| manager.remove_child(&node));
            }
            self.list_row_focus_nodes[index] = None;
        }
        self.list_row_focus_nodes.clear();
        let Some(node) = self.list_scope_focus_node.clone() else {
            return;
        };
        let focus_manager = node.borrow().manager();
        if let Some(focus_manager) = focus_manager {
            focus_manager.with_focus_manager_mut(|manager| manager.remove_child(&node));
        }
        self.list_scope_focus_node = None;
    }

    fn make_list_row_focus_node(&self) -> FocusNodeRef {
        let node = FocusNode::make_structural_scope();
        node.borrow_mut().name = "ArtboardComponentListRow".to_owned();
        node
    }

    fn reparent_list_rows_in_scope(&mut self, focus_manager: &RuntimeFocusManagerHandle) {
        let Some(scope) = self.list_scope_focus_node.clone() else {
            return;
        };
        for row in self.list_row_focus_nodes.iter().flatten() {
            FocusNode::remove_from_parent(row);
        }
        focus_manager.with_focus_manager_mut(|manager| {
            for (index, row) in self.list_row_focus_nodes.iter().enumerate() {
                if let Some(row) = row {
                    manager.add_child(Some(scope.clone()), row.clone(), Some(index));
                }
            }
        });
    }
}

fn component_list_state_machine_index(default_index: i32) -> usize {
    usize::try_from(default_index).unwrap_or(0)
}

#[cfg(any(test, feature = "testing"))]
mod tests {
    use super::{ArtboardComponentList, Mat2D, component_list_state_machine_index};

    #[test]
    fn missing_row_transform_matches_upstream_draw_default() {
        use crate::mechanical_port::source::{factory::RuntimeFactoryHandle, file::File};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};
        use std::path::PathBuf;

        let upstream = std::env::var_os("RIVE_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/Users/levi/dev/oss/rive-runtime"));
        for (fixture, virtualized) in [
            ("component_list_1.riv", false),
            ("component_list_clipped_viewport.riv", true),
        ] {
            let bytes = std::fs::read(upstream.join("tests/unit_tests/assets").join(fixture))
                .expect("upstream component-list fixture");
            let mut factory = PersistentFactory::new(RecordingFactory::default());
            let factory_handle = RuntimeFactoryHandle::from_factory(&mut factory).unwrap();
            let file = File::import(&bytes, factory_handle, None, None, None).unwrap();
            let artboard = file.with_file(|file| file.artboard_named("Main")).unwrap();
            let model = file
                .with_file_mut(|file| {
                    file.create_default_view_model_instance_for_artboard(artboard.core_handle())
                })
                .unwrap();
            artboard.bind_view_model_instance(Some(model));
            artboard.advance_default(0.0);
            artboard.advance_default(0.0);
            let list = artboard
                .with_artboard(|artboard| artboard.find_handle::<ArtboardComponentList>("List"))
                .unwrap();
            list.with_downcast_mut::<ArtboardComponentList, _>(|list| {
                assert_eq!(list.virtualization_enabled(), virtualized, "{fixture}");
                let index = list.ordered_list_indices()[0];
                assert!(list.artboard_instance(index).is_some());
                let item = list.list_item(index).unwrap();
                let settled = list.artboard_transforms.clone();
                assert!(list.artboard_transforms.remove(&item).is_some());
                // Model the interval after materialization but before placement.
                // C++ unordered_map::operator[] inserts identity at this point.
                let mut renderer = factory.borrow().make_renderer();
                list.draw(&mut renderer);
                assert_eq!(list.artboard_transforms[&item], Mat2D::identity());
                for (other, transform) in &settled {
                    if other != &item {
                        assert_eq!(list.artboard_transforms[other], *transform);
                    }
                }
                list.artboard_transforms = settled.clone();
                list.draw(&mut renderer);
                assert_eq!(list.artboard_transforms, settled);
            })
            .unwrap();
        }
    }

    #[test]
    fn state_machine_selection_matches_upstream_default_or_zero_rule() {
        assert_eq!(component_list_state_machine_index(3), 3);
        assert_eq!(component_list_state_machine_index(-1), 0);
    }
}

fn artboard_has_focus_content(artboard: &RuntimeArtboardInstanceHandle) -> bool {
    if artboard.with_artboard(|artboard| artboard.root_focus_data_count()) > 0 {
        return true;
    }
    let nested = artboard.with_artboard(|artboard| artboard.nested_artboards().to_vec());
    for host in nested {
        let is_data_bound = host
            .with(|host| host.nested_artboard_is_data_bound())
            .flatten()
            .unwrap_or(false);
        if is_data_bound {
            return true;
        }
        let instance = host
            .with(|host| host.nested_artboard_instance_handle())
            .flatten();
        if instance.as_ref().is_some_and(artboard_has_focus_content) {
            return true;
        }
    }
    artboard
        .with_artboard(|artboard| artboard.artboard_component_lists().to_vec())
        .into_iter()
        .any(|list| list.is_alive())
}

impl ArtboardComponentList {
    fn list_item_needs_build_under_row(
        parent_focus_manager: &RuntimeFocusManagerHandle,
        instance: &RuntimeArtboardInstanceHandle,
        row: Option<FocusNodeRef>,
    ) -> bool {
        let Some(row) = row else {
            return false;
        };
        if instance.with_artboard(|instance| {
            instance
                .focus_manager()
                .is_none_or(|manager| !manager.ptr_eq(parent_focus_manager))
        }) {
            return true;
        }
        if row.borrow().children().is_empty() && artboard_has_focus_content(instance) {
            return true;
        }
        false
    }

    fn sync_list_row_nodes_with_list(&mut self, focus_manager: RuntimeFocusManagerHandle) {
        if self.list_items.is_empty() {
            while let Some(row) = self.list_row_focus_nodes.pop() {
                if let Some(row) = row {
                    let manager = row.borrow().manager();
                    if let Some(manager) = manager {
                        manager.with_focus_manager_mut(|manager| manager.remove_child(&row));
                    }
                }
            }
            return;
        }
        if self.list_row_nodes_in_place() {
            self.schedule_list_row_focus_trees(&focus_manager);
            return;
        }
        let list_copy = self.list_items.clone();
        let row_copy = self.list_row_focus_nodes.clone();
        self.sync_list_row_nodes_with_previous(focus_manager, &list_copy, &row_copy);
    }

    fn sync_list_row_nodes_with_previous(
        &mut self,
        focus_manager: RuntimeFocusManagerHandle,
        previous_list_items: &[CoreHandle],
        previous_row_nodes: &[Option<FocusNodeRef>],
    ) {
        if self.list_scope_focus_node.is_none() {
            return;
        }
        let count = self.list_items.len();
        if count == 0 {
            for row in previous_row_nodes.iter().flatten() {
                let manager = row.borrow().manager();
                if let Some(manager) = manager {
                    manager.with_focus_manager_mut(|manager| manager.remove_child(row));
                }
            }
            self.list_row_focus_nodes.clear();
            return;
        }
        let mut new_rows = vec![None; count];
        let mut previous_rows = previous_row_nodes.to_vec();
        for index in 0..count {
            for previous_index in 0..previous_list_items.len().min(previous_rows.len()) {
                if self.list_items[index] == previous_list_items[previous_index] {
                    new_rows[index] = previous_rows[previous_index].take();
                    break;
                }
            }
        }
        for previous_index in 0..previous_rows.len().min(previous_list_items.len()) {
            let Some(unmapped) = previous_rows[previous_index].take() else {
                continue;
            };
            let mut in_new = false;
            for index in 0..count {
                if self.list_items[index] == previous_list_items[previous_index] {
                    in_new = true;
                    break;
                }
            }
            if !in_new {
                let manager = unmapped.borrow().manager();
                if let Some(manager) = manager {
                    manager.with_focus_manager_mut(|manager| manager.remove_child(&unmapped));
                }
            }
        }
        self.list_row_focus_nodes = new_rows;
        for index in 0..count {
            if self.list_row_focus_nodes[index].is_none() {
                self.list_row_focus_nodes[index] = Some(self.make_list_row_focus_node());
            }
        }
        self.reparent_list_rows_in_scope(&focus_manager);
        self.schedule_list_row_focus_trees(&focus_manager);
    }

    fn list_row_nodes_in_place(&self) -> bool {
        let Some(scope) = &self.list_scope_focus_node else {
            return false;
        };
        if self.list_row_focus_nodes.len() != self.list_items.len() {
            return false;
        }
        let scope = scope.borrow();
        let children = scope.children();
        children.len() == self.list_row_focus_nodes.len()
            && children
                .iter()
                .zip(&self.list_row_focus_nodes)
                .all(|(child, row)| row.as_ref().is_some_and(|row| Rc::ptr_eq(child, row)))
    }

    fn schedule_list_row_focus_trees(&mut self, focus_manager: &RuntimeFocusManagerHandle) {
        // Adopting a manager builds focus nodes synchronously. Their bounds
        // walk back through this host, so CoreHandle must release the list's
        // mutable payload before performing the row work.
        self.pending_focus_tree_build = Some(focus_manager.clone());
    }

    pub(crate) fn take_pending_focus_tree_build(&mut self) -> Option<RuntimeFocusManagerHandle> {
        self.pending_focus_tree_build.take()
    }

    pub(crate) fn build_list_row_focus_trees_occurrence(
        owner: &CoreHandle,
        focus_manager: RuntimeFocusManagerHandle,
    ) {
        let rows = owner
            .with_downcast::<Self, _>(|list| {
                (0..list.list_items.len())
                    .filter_map(|index| {
                        Some((
                            list.artboard_instance(index as i32)?,
                            list.list_row_focus_nodes[index].clone(),
                            list.state_machine_instance(index as i32),
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for (instance, row, state_machine) in rows {
            let deferred = instance.with_artboard(|instance| instance.focus_tree_deferred());
            let Some(row) = row else {
                if deferred {
                    instance.build_focus_tree(Some(focus_manager.clone()), None);
                }
                continue;
            };
            if let Some(state_machine) = state_machine {
                state_machine.with_instance_mut(|state_machine| {
                    let needs_parent = !state_machine
                        .focus_manager()
                        .is_some_and(|manager| manager.ptr_eq(&focus_manager));
                    if needs_parent {
                        state_machine.set_external_focus_manager(Some(focus_manager.clone()));
                    }
                });
            }
            if Self::list_item_needs_build_under_row(&focus_manager, &instance, Some(row.clone())) {
                if instance.with_artboard(|instance| instance.focus_manager().is_some()) {
                    instance.cleanup_focus_tree();
                }
                instance.build_focus_tree(Some(focus_manager.clone()), Some(row));
            } else if deferred {
                // No focus content belongs under this row; still build once to
                // wire nested state machines at the manager root.
                instance.build_focus_tree(Some(focus_manager.clone()), None);
            }
        }
    }

    fn link_state_machine_to_artboard_occurrence(
        owner: &CoreHandle,
        state_machine_instance: &RuntimeStateMachineInstanceHandle,
        artboard_instance: &RuntimeArtboardInstanceHandle,
    ) {
        let data_context = artboard_instance.with_artboard(|artboard| artboard.base.data_context());
        if let Some(data_context) = data_context {
            let container = state_machine_instance.with_instance_mut(|state_machine_instance| {
                state_machine_instance.set_data_context_handle(data_context);
                state_machine_instance.data_bind_container.clone()
            });
            container.update_data_binds(false);
        }
        let parent = owner
            .with_downcast::<Self, _>(|owner| owner.component().artboard_handle())
            .flatten();
        let focus_manager = parent
            .as_ref()
            .and_then(|parent| parent.with_downcast::<Artboard, _>(Artboard::focus_manager_handle))
            .flatten();
        if let Some(focus_manager) = focus_manager {
            let has_scope = owner
                .with_downcast::<Self, _>(|list| list.list_scope_focus_node.is_some())
                .unwrap_or(false);
            let has_parent_manager = artboard_instance.with_artboard(|artboard| {
                artboard
                    .focus_manager()
                    .is_some_and(|manager| manager.ptr_eq(&focus_manager))
            });
            if has_scope && !has_parent_manager {
                // Row sync will perform the one build under the row's node.
                artboard_instance.adopt_focus_manager(Some(focus_manager), false);
            } else {
                state_machine_instance.with_instance_mut(|machine| {
                    machine.set_external_focus_manager_handle(focus_manager)
                });
            }
        }
        let semantic_manager = parent
            .as_ref()
            .and_then(|parent| {
                parent.with_downcast::<Artboard, _>(Artboard::semantic_manager_handle)
            })
            .flatten();
        if let Some(semantic_manager) = semantic_manager {
            let parent_node = SemanticData::find_closest_semantic_node_handle(Some(owner.clone()));
            state_machine_instance.with_instance_mut(|machine| {
                machine.set_external_semantic_manager_handle(semantic_manager, parent_node);
            });
        }
    }

    fn lists_are_equal(list: Option<&[CoreHandle]>, compared: Option<&[CoreHandle]>) -> bool {
        let (Some(list), Some(compared)) = (list, compared) else {
            return false;
        };
        if list.len() != compared.len() {
            return false;
        }
        for (index, item) in list.iter().enumerate() {
            if item != &compared[index] {
                return false;
            }
        }
        true
    }

    /// Take a new list of items, as a bound list hands it over. A keyed list
    /// takes its rows from its host's operations only, so it ignores a
    /// bound list.
    pub fn update_list_occurrence(owner: &CoreHandle, list: &[CoreHandle]) {
        if owner
            .with_downcast::<Self, _>(Self::is_keyed)
            .unwrap_or(false)
        {
            return;
        }
        Self::apply_list_occurrence(owner, list);
    }

    fn apply_list_occurrence(owner: &CoreHandle, list: &[CoreHandle]) {
        // Nuxie: an instance in the air on a row being removed goes back to
        // the slot it took off from before the row goes.
        if crate::live_move::settle_leaving_rows(owner, list).is_err() {
            return;
        }

        let Some((previous_list_items, previous_row_nodes, was_updating_list)) = owner
            .with_downcast_mut::<Self, _>(|owner| owner.begin_list_change(list))
            .expect("live ArtboardComponentList")
        else {
            return;
        };
        #[cfg(feature = "test-support")]
        crate::hosted_scene::record_walk(crate::hosted_scene::Walk::ListRows);
        // Nuxie: a keyed row a change removed is discarded, its list item
        // with it, once no borrow of the list is open.
        let discarded = owner
            .with_downcast_mut::<Self, _>(|list| std::mem::take(&mut list.keyed_discarded))
            .unwrap_or_default();
        for item in discarded {
            item.remove_occurrence();
        }
        let virtualized = owner
            .with_downcast::<Self, _>(Self::virtualization_enabled)
            .unwrap();
        let mut index = 0;
        while index
            < owner
                .with_downcast::<Self, _>(|owner| owner.list_items.len())
                .expect("live ArtboardComponentList")
        {
            let create = owner
                .with_downcast_mut::<Self, _>(|owner| owner.prepare_list_item(index, virtualized))
                .expect("live ArtboardComponentList");
            if create {
                Self::create_or_reuse_artboard_at_occurrence(owner, index as i32);
                let machine = owner
                    .with_downcast::<Self, _>(|list| {
                        if list.advances_nested {
                            list.state_machines_by_index[index].clone()
                        } else {
                            None
                        }
                    })
                    .flatten();
                if let Some(machine) = machine {
                    machine.with_instance_mut(|machine| {
                        if machine.try_change_state() {
                            machine.advance(0.0, false);
                        }
                    });
                }
            }
            index += 1;
        }
        owner.with_downcast_mut::<Self, _>(|list| {
            if !virtualized {
                list.release_pools();
            }
            list.items_version = ITEMS_VERSION.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        });
        Self::finish_layout_bounds_occurrence(owner);
        Self::sync_layout_children_occurrence(owner);
        owner
            .with_downcast_mut::<Self, _>(|owner| {
                owner.finish_list_after_layout_children(
                    &previous_list_items,
                    &previous_row_nodes,
                    was_updating_list,
                );
            })
            .expect("live ArtboardComponentList");
    }

    fn begin_list_change(
        &mut self,
        list: &[CoreHandle],
    ) -> Option<(Vec<CoreHandle>, Vec<Option<FocusNodeRef>>, bool)> {
        if Self::lists_are_equal(Some(&self.list_items), Some(list)) {
            return None;
        }
        let previous_list_items = self.list_items.clone();
        let previous_row_nodes = self.list_row_focus_nodes.clone();
        let was_updating_list = self.updating_list;
        self.updating_list = true;
        self.list_items.clear();
        self.list_items.extend(list.iter().cloned());
        // Items are retained while pointer identities are sorted, so arena
        // slots cannot be recycled during duplicate detection.
        let mut sorted: Vec<_> = self
            .list_items
            .iter()
            .map(CoreHandle::slot_address)
            .collect();
        sorted.sort_unstable();
        self.list_has_duplicate_items = sorted.windows(2).any(|pair| pair[0] == pair[1]);
        // Nuxie: structural edits rebuild membership once, never per frame.
        self.live_move_rebuild_collapse_mask();
        crate::hosted_scene::membership_changed(self);
        self.invalidate_ordered_list_indices_cache();
        self.artboard_sizes.clear();
        self.reset_quiet_rows(self.list_items.len());
        self.artboard_instances_by_index.clear();
        self.state_machines_by_index.clear();
        self.artboard_instances_by_index
            .resize(self.list_items.len(), None);
        self.realized_indices.clear();
        *self.quiet_row_artboards.borrow_mut() = vec![None; self.list_items.len()];
        self.state_machines_by_index
            .resize(self.list_items.len(), None);
        self.quiet_unrealized_rows();
        self.layout_parent_mut(LayoutComponent::clear_layout_children);
        let virtualized = self.virtualization_enabled();
        let keyed = self.is_keyed();
        for item in &previous_list_items {
            if sorted.binary_search(&item.slot_address()).is_err() {
                if keyed {
                    // Nuxie: a keyed row that goes is discarded, never pooled.
                    self.dispose_list_item(item);
                    self.keyed_row_sources.remove(item);
                    self.keyed_discarded.push(item.clone());
                } else if virtualized {
                    self.dispose_list_item(item);
                } else {
                    self.pool_list_item(item);
                }
            }
        }
        Some((previous_list_items, previous_row_nodes, was_updating_list))
    }

    fn prepare_list_item(&mut self, index: usize, virtualized: bool) -> bool {
        let item = self.list_items[index].clone();
        item.with_downcast::<ViewModelInstanceListItem, _>(|item| {
            item.assign_list_index(index as u32)
        });
        if let Some(artboard) = self.find_artboard(&item) {
            if let Some(size) = artboard.with_downcast::<Artboard, _>(|artboard| {
                Vec2D::new(artboard.width(), artboard.height())
            }) {
                self.artboard_sizes.push(size);
            }
        }
        if let Some(artboard) = self.artboard_instances_map.get(&item).cloned() {
            self.reset_quiet_row(index);
            self.quiet_row_artboards.borrow_mut()[index] = Some(artboard.core_handle());
            self.artboard_instances_by_index[index] = Some(artboard.clone());
            self.mark_realized(index, true);
            self.state_machines_by_index[index] = self.state_machines_map.get(&item).cloned();
        } else if !virtualized {
            return true;
        }
        false
    }

    fn finish_list_after_layout_children(
        &mut self,
        previous_list_items: &[CoreHandle],
        previous_row_nodes: &[Option<FocusNodeRef>],
        was_updating_list: bool,
    ) {
        self.mark_layout_node_dirty(false);
        self.transform_mut().mark_world_transform_dirty();
        self.component_mut()
            .add_dirt(ComponentDirt::COMPONENTS, false);
        self.recompute_list_uses_draw_index_sort();
        self.sync_draw_index_listeners();
        self.updating_list = was_updating_list;
        // Nuxie: the rows took a new order, which a sibling list read in
        // written order takes only from a structure change: it is never
        // sorted again for a move of bounds (`SemanticManager::sort_nodes`).
        // A keyed move adds and removes no node, so nothing else marks it.
        let semantic_manager = self
            .component()
            .with_artboard(Artboard::semantic_manager_handle)
            .flatten();
        if let Some(semantic_manager) = semantic_manager {
            semantic_manager.with_semantic_manager_mut(|manager| {
                manager.mark_dirty(
                    crate::mechanical_port::source::semantic::semantic_dirt::SemanticDirt::STRUCTURE,
                )
            });
        }
        let focus_manager = self
            .component()
            .with_artboard(Artboard::focus_manager_handle)
            .flatten();
        if let Some(focus_manager) = focus_manager.filter(|_| self.list_scope_focus_node.is_some())
        {
            self.sync_list_row_nodes_with_previous(
                focus_manager,
                previous_list_items,
                previous_row_nodes,
            );
        }
    }

    fn sync_layout_children_occurrence(owner: &CoreHandle) {
        let parent = owner
            .with_downcast::<Self, _>(Self::layout_parent_handle)
            .expect("live ArtboardComponentList");
        if let Some(parent) = parent {
            LayoutComponent::sync_layout_children_occurrence(&parent);
        }
    }

    fn next_awake_row(&self, mut row: usize) -> usize {
        let count = self.list_items.len();
        let rows = self.quiet_rows.borrow();
        while row < count {
            let word = row >> 6;
            let quiet = rows.get(word).copied().unwrap_or(0) | self.live_move_collapsed_word(word);
            let awake = !quiet & (u64::MAX << (row & 63));
            if awake != 0 {
                return count.min((word << 6) + awake.trailing_zeros() as usize);
            }
            row = (word + 1) << 6;
        }
        count
    }

    fn is_row_quiet(&self, row: usize) -> bool {
        self.quiet_rows
            .borrow()
            .get(row >> 6)
            .is_some_and(|bits| bits & (1 << (row & 63)) != 0)
    }

    fn row_quiet_state(&self, row: usize) -> QuietState {
        let artboard = self.artboard_instances_by_index[row].as_ref();
        let machine = self.state_machines_by_index[row].as_ref();
        let Some(artboard) = artboard else {
            return if machine.is_none() {
                QuietState::Quiet
            } else {
                QuietState::Busy
            };
        };
        if machine.is_some_and(|machine| !machine.with_instance(|machine| machine.drives(artboard)))
        {
            return QuietState::Busy;
        }
        let state = artboard.with_artboard(|artboard| artboard.row_quiet_state());
        if state != QuietState::Quiet {
            return state;
        }
        machine.map_or(state, |machine| {
            machine.with_instance_mut(|machine| machine.row_quiet_state())
        })
    }

    fn try_quiet_row(&mut self, row: usize) -> bool {
        let word = row >> 6;
        let bit = 1u64 << (row & 63);
        if !self.can_quiet_rows()
            || word >= self.quiet_rows.borrow().len()
            || self.never_quiet_rows[word] & bit != 0
        {
            return false;
        }
        match self.row_quiet_state(row) {
            QuietState::Never => {
                self.never_quiet_rows[word] |= bit;
                return false;
            }
            QuietState::Busy => return false,
            QuietState::Quiet => {}
        }
        self.quiet_rows.borrow_mut()[word] |= bit;
        if let Some(artboard) = self.artboard_instances_by_index[row].as_ref() {
            artboard.with_artboard(|artboard| {
                artboard.set_quiet_host_row(row as u32);
            });
        }
        true
    }

    /// Upstream 8e1862e2 `wakeQuietRows`: wakes every quiet row, for a change
    /// none of them can see coming.
    fn wake_quiet_rows(&mut self) {
        let mut rows = self.quiet_rows.borrow_mut();
        for (word, bits) in rows.iter_mut().enumerate() {
            let mut quiet = *bits;
            while quiet != 0 {
                let row = (word << 6) + quiet.trailing_zeros() as usize;
                if let Some(Some(artboard)) = self.artboard_instances_by_index.get(row) {
                    artboard.with_artboard(|artboard| {
                        artboard.set_quiet_host_row(Artboard::NO_QUIET_ROW)
                    });
                }
                quiet &= quiet - 1;
            }
            *bits = 0;
        }
    }

    fn can_quiet_rows(&self) -> bool {
        #[cfg(any(test, feature = "testing"))]
        if !QUIET_ROWS_ENABLED.with(std::cell::Cell::get) {
            return false;
        }
        !self.list_has_duplicate_items
    }
    fn quiet_unrealized_rows(&mut self) {
        if !self.can_quiet_rows() || self.quiet_rows.borrow().is_empty() {
            return;
        }
        let mut rows = self.quiet_rows.borrow_mut();
        rows.fill(u64::MAX);
        let tail = self.list_items.len() & 63;
        if tail != 0 {
            *rows.last_mut().unwrap() = (1u64 << tail) - 1;
        }
    }

    pub(crate) fn reset_quiet_row(&mut self, row: usize) {
        let word = row >> 6;
        if word >= self.quiet_rows.borrow().len() {
            return;
        }
        let bit = 1u64 << (row & 63);
        if self.quiet_rows.borrow()[word] & bit != 0 {
            if let Some(Some(artboard)) = self.artboard_instances_by_index.get(row) {
                artboard
                    .with_artboard(|artboard| artboard.set_quiet_host_row(Artboard::NO_QUIET_ROW));
            }
        }
        self.quiet_rows.borrow_mut()[word] &= !bit;
        self.never_quiet_rows[word] &= !bit;
    }

    fn reset_quiet_rows(&mut self, row_count: usize) {
        for (word, bits) in self.quiet_rows.borrow().iter().copied().enumerate() {
            let mut quiet = bits;
            while quiet != 0 {
                let row = (word << 6) + quiet.trailing_zeros() as usize;
                if let Some(Some(artboard)) = self.artboard_instances_by_index.get(row) {
                    artboard.with_artboard(|artboard| {
                        artboard.set_quiet_host_row(Artboard::NO_QUIET_ROW)
                    });
                }
                quiet &= quiet - 1;
            }
        }
        *self.quiet_rows.borrow_mut() = vec![0; (row_count + 63) >> 6];
        self.never_quiet_rows = vec![0; (row_count + 63) >> 6];
    }

    pub fn hosted_row_woke(&mut self, artboard: &CoreHandle, row: u32) {
        self.quiet_row_host_state().hosted_row_woke(artboard, row);
    }

    pub(crate) fn quiet_row_host_state(&self) -> QuietRowHostState {
        QuietRowHostState {
            bits: self.quiet_rows.clone(),
            artboards: self.quiet_row_artboards.clone(),
        }
    }

    /// Test support: the row update passes this thread's lists have run,
    /// counting each list's update of its rows, and the solves in them.
    #[cfg(any(test, feature = "test-support"))]
    pub fn row_updates() -> RowUpdates {
        ROW_UPDATES.with(std::cell::Cell::get)
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn quiet_row_skips() -> u64 {
        QUIET_ROW_SKIPS.with(std::cell::Cell::get)
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn set_quiet_rows_enabled(enabled: bool) {
        QUIET_ROWS_ENABLED.with(|value| value.set(enabled));
    }

    #[cfg(any(test, feature = "testing"))]
    fn verify_quiet_rows(&self, pass: RowPass, elapsed: f32, flags: AdvanceFlags, nested: bool) {
        if !VERIFY_QUIET_ROWS.get() {
            return;
        }
        // Snapshot each word, matching the C++ inner loop: a verification wake
        // changes later words, but not the remaining bits in this word.
        for word in 0..self.quiet_rows.borrow().len() {
            let mut quiet = self.quiet_rows.borrow()[word];
            while quiet != 0 {
                let row = (word << 6) + quiet.trailing_zeros() as usize;
                QUIET_ROW_SKIPS.with(|count| count.set(count.get() + 1));
                assert_eq!(
                    self.row_quiet_state(row),
                    QuietState::Quiet,
                    "Quiet row {row} stopped being quiet but nothing woke it"
                );
                if let Some(artboard) = self.artboard_instances_by_index[row].as_ref() {
                    let machine = self.state_machines_by_index[row].as_ref();
                    assert_eq!(
                        artboard.with_artboard(|artboard| artboard.quiet_host_row()),
                        row as u32,
                        "Quiet row lost track of its artboard"
                    );
                    let dirt = Artboard::dirt_notifications();
                    let updates = crate::source::data_bind::data_bind_container::DataBindContainer::data_bind_updates();
                    let mut did_work = false;
                    match pass {
                        RowPass::Advance | RowPass::Settle => {
                            if nested {
                                if let Some(machine) = machine {
                                    did_work = machine.with_instance_mut(|machine| match pass {
                                        RowPass::Advance => machine.advance(elapsed, true),
                                        _ => machine.try_change_state(),
                                    });
                                }
                            }
                            did_work = artboard.advance_internal(elapsed, flags) || did_work;
                        }
                        RowPass::UpdateDataBinds => {
                            if let Some(machine) = machine {
                                machine
                                    .with_instance(|machine| machine.data_bind_container.clone())
                                    .update_data_binds(false);
                            }
                            artboard.update_data_binds(true);
                        }
                        RowPass::Update => {
                            did_work = artboard.update_pass(false);
                        }
                    }
                    assert!(!did_work && dirt == Artboard::dirt_notifications()
                        && updates == crate::source::data_bind::data_bind_container::DataBindContainer::data_bind_updates()
                        && !artboard.with_artboard(|artboard| artboard.has_component_dirt())
                        && artboard.with_artboard(|artboard| artboard.quiet_host_row()) == row as u32
                        && !machine.is_some_and(|machine| machine.with_instance(|machine| machine.needs_advance() || machine.state_changed_count() != 0)),
                        "Quiet row {row} did work while quiet");
                }
                quiet &= quiet - 1;
            }
        }
    }

    pub fn advance_component_occurrence(
        owner: &CoreHandle,
        elapsed_seconds: f32,
        flags: AdvanceFlags,
    ) -> bool {
        owner.with_downcast_mut::<Self, _>(|owner| {
            owner.advances_nested = flags.contains(AdvanceFlags::ADVANCE_NESTED);
        });
        let inactive = owner
            .with_downcast::<Self, _>(|owner| {
                // Nuxie: the change a row that sleeps through this advance
                // misses; it is marked on that row when it wakes.
                owner.live_move_note_advance();
                if !owner.advances_hosted_rows() {
                    if owner.artboard_count() > 0 {
                        owner.inactive_change_sequence.mark_latest();
                    }
                    return true;
                }
                false
            })
            .expect("live ArtboardComponentList");
        if inactive {
            return false;
        }
        // Upstream 8e1862e2: new fallback fonts reshape text, in quiet rows
        // too. (Its system-language half waits for the sync that takes it.)
        owner.with_downcast_mut::<Self, _>(|list| {
            let fallbacks =
                crate::mechanical_port::source::text_engine::fallback_fonts_generation();
            if fallbacks != list.fallback_fonts_generation {
                list.fallback_fonts_generation = fallbacks;
                list.wake_quiet_rows();
            }
        });
        let mut keep_going = false;
        let advance_nested = flags.contains(AdvanceFlags::ADVANCE_NESTED);
        let new_frame = flags.contains(AdvanceFlags::NEW_FRAME);
        let advancing_flags = flags & !AdvanceFlags::IS_ROOT;
        let mut index = owner
            .with_downcast::<Self, _>(|list| list.next_awake_row(0))
            .unwrap() as i32;
        while index
            < owner
                .with_downcast::<Self, _>(Self::artboard_count)
                .expect("live ArtboardComponentList") as i32
        {
            if new_frame
                && owner
                    .with_downcast_mut::<Self, _>(|list| list.try_quiet_row(index as usize))
                    .unwrap()
            {
                index = owner
                    .with_downcast::<Self, _>(|list| list.next_awake_row(index as usize + 1))
                    .unwrap() as i32;
                continue;
            }
            if advance_nested {
                let state_machine = owner
                    .with_downcast::<Self, _>(|owner| owner.state_machine_instance(index))
                    .flatten();
                if let Some(state_machine) = state_machine {
                    if state_machine.with_instance_mut(|state_machine| {
                        if !new_frame {
                            state_machine.try_change_state()
                                && state_machine.advance(elapsed_seconds, new_frame)
                        } else {
                            state_machine.advance(elapsed_seconds, new_frame)
                        }
                    }) {
                        keep_going = true;
                    }
                }
            }
            let artboard = owner
                .with_downcast::<Self, _>(|owner| owner.artboard_instance(index))
                .flatten();
            if let Some(artboard) = artboard {
                if artboard.advance_internal(elapsed_seconds, advancing_flags) {
                    keep_going = true;
                }
                // Nuxie: the lift also takes a row that lays itself out (no
                // layout parent took its layout) and owes a solve. Only the
                // row's own update pass solves it, and this list runs that
                // pass on its Components dirt.
                if artboard.with_artboard(|artboard| {
                    artboard.has_component_dirt()
                        || (artboard.base.updates_own_layout() && artboard.base.has_dirty_layout())
                }) {
                    owner.with_downcast_mut::<Self, _>(|owner| {
                        owner
                            .component_mut()
                            .add_dirt(ComponentDirt::COMPONENTS, false);
                    });
                }
            }
            index = owner
                .with_downcast::<Self, _>(|list| list.next_awake_row(index as usize + 1))
                .unwrap() as i32;
        }
        #[cfg(any(test, feature = "testing"))]
        owner.with_downcast::<Self, _>(|list| {
            list.verify_quiet_rows(
                if new_frame {
                    RowPass::Advance
                } else {
                    RowPass::Settle
                },
                elapsed_seconds,
                advancing_flags,
                advance_nested,
            )
        });
        keep_going
    }

    pub fn reset(&mut self) {}

    pub fn layout_bounds(&self) -> Aabb {
        Aabb::new(0.0, 0.0, self.layout_size.x, self.layout_size.y)
    }

    pub fn layout_bounds_for_node(&self, index: usize) -> Aabb {
        self.layout_bounds_for_node_with_scroll(index, None)
    }

    pub(crate) fn layout_bounds_for_node_with_scroll(
        &self,
        index: usize,
        scroll: Option<&ScrollConstraint>,
    ) -> Aabb {
        if self.live_move_row_collapsed(index as i32) {
            return Aabb::default();
        }
        let virtualized = self.virtualization_enabled_with_scroll(scroll);
        if virtualized {
            let count = self.artboard_sizes.len();
            if count == 0 {
                return Aabb::default();
            }
            let real_index = index % count;
            let owner = self.base.handle().expect("live component list");
            let position = if let Some(scroll) = scroll {
                scroll.virtual_item_position(&owner, real_index as i32)
            } else {
                self.scroll_constraint_handle()
                    .and_then(|scroll| {
                        scroll.with_downcast::<ScrollConstraint, _>(|scroll| {
                            scroll.virtual_item_position(&owner, real_index as i32)
                        })
                    })
                    .expect("virtualized list scroll")
            };
            let item_size = self.artboard_sizes[real_index];
            return Aabb::new(
                position.x,
                position.y,
                position.x + item_size.x,
                position.y + item_size.y,
            );
        }
        // A row can have no artboard (e.g. its view model resolves to none).
        if let Some(artboard) = self.artboard_instance(index as i32) {
            return artboard.with_artboard(|artboard| artboard.layout_bounds());
        }
        Aabb::default()
    }

    pub fn mark_hosting_layout_dirty(&mut self, artboard_instance: &RuntimeArtboardInstanceHandle) {
        // Nuxie: only active rows can dirty their hosting layout.
        if self
            .live_move_frame_indices()
            .iter()
            .filter_map(|index| self.artboard_instances_by_index[*index as usize].as_ref())
            .any(|artboard| artboard.downgrade().ptr_eq(&artboard_instance.downgrade()))
        {
            if let Some(parent) = self.component().artboard_handle() {
                Artboard::mark_layout_dirty_occurrence(
                    &parent,
                    artboard_instance.core_handle(),
                    None,
                );
            }
        }
        self.transform_mut().mark_world_transform_dirty();
    }

    pub fn will_draw(&self) -> bool {
        self.drawable().will_draw() && !self.list_items.is_empty()
    }

    pub fn invalidate_ordered_list_indices_cache(&mut self) {
        self.ordered_list_indices_cache_valid = false;
    }

    fn recompute_list_uses_draw_index_sort(&mut self) {
        let previous = self.list_uses_draw_index_sort;
        self.list_uses_draw_index_sort = false;
        for item in &self.list_items {
            let Some(instance) = item
                .with_downcast::<ViewModelInstanceListItem, _>(|item| item.view_model_instance())
                .flatten()
            else {
                continue;
            };
            let has_draw_index = instance
                .with_downcast::<ViewModelInstance, _>(|instance| instance.get_view_model())
                .flatten()
                .and_then(|view_model| {
                    view_model.with(|view_model| {
                        view_model.as_view_model().and_then(|view_model| {
                            view_model.property_for_symbol(SymbolType::DrawIndex)
                        })
                    })
                })
                .flatten()
                .is_some();
            if has_draw_index {
                self.list_uses_draw_index_sort = true;
                if previous != self.list_uses_draw_index_sort {
                    self.invalidate_ordered_list_indices_cache();
                }
                return;
            }
        }
        if previous != self.list_uses_draw_index_sort {
            self.invalidate_ordered_list_indices_cache();
        }
    }

    fn list_item_draw_index(&self, index: i32) -> f32 {
        if index < 0 || index as usize >= self.list_items.len() {
            return 0.0;
        }
        let Some(instance) = self.list_items[index as usize]
            .with_downcast::<ViewModelInstanceListItem, _>(|item| item.view_model_instance())
            .flatten()
        else {
            return 0.0;
        };
        let has_draw_index = instance
            .with_downcast::<ViewModelInstance, _>(|instance| instance.get_view_model())
            .flatten()
            .and_then(|view_model| {
                view_model.with(|view_model| {
                    view_model.as_view_model().and_then(|view_model| {
                        view_model.property_for_symbol(SymbolType::DrawIndex)
                    })
                })
            })
            .flatten()
            .is_some();
        if !has_draw_index {
            return 0.0;
        }
        let value = instance
            .with_downcast::<ViewModelInstance, _>(|instance| {
                instance.property_value_for_symbol(SymbolType::DrawIndex)
            })
            .flatten();
        if let Some(value) = value
            .and_then(|value| {
                value.with_downcast::<ViewModelInstanceNumber, _>(|number| {
                    number.base.property_value()
                })
            })
            .filter(|value| value.is_finite())
        {
            return value;
        }
        0.0
    }

    fn clear_draw_index_listeners(&mut self) {
        self.draw_index_dependents.clear();
    }

    fn remove_draw_index_listener_for_item(&mut self, item: &CoreHandle) {
        self.draw_index_dependents.remove(item);
    }

    fn sync_draw_index_listeners(&mut self) {
        self.clear_draw_index_listeners();
        if !self.list_uses_draw_index_sort {
            return;
        }
        let Some(list) = crate::mechanical_port::source::core::CoreObject::core(self).handle()
        else {
            return;
        };
        for item in self.list_items.clone() {
            let Some(instance) = item
                .with_downcast::<ViewModelInstanceListItem, _>(|item| item.view_model_instance())
                .flatten()
            else {
                continue;
            };
            let Some(value) = instance
                .with_downcast::<ViewModelInstance, _>(|instance| {
                    instance.property_value_for_symbol(SymbolType::DrawIndex)
                })
                .flatten()
            else {
                continue;
            };
            self.draw_index_dependents.insert(
                item,
                ArtboardListDrawIndexDependent::new(list.clone(), value),
            );
        }
    }

    pub(crate) fn has_visible_virtual_window(&self) -> bool {
        self.virtualization_enabled() && self.window_visible_count > 0
    }
    pub(crate) fn is_within_visible_window(&self, index: i32) -> bool {
        index >= 0 && self.window_state.get(index as usize) == Some(&2)
    }

    pub fn ensure_ordered_list_indices(&mut self) {
        let count = self.list_items.len() as i32;
        if count == 0 {
            self.ordered_list_indices_cache_valid = false;
            self.cached_ordered_list_indices.clear();
            return;
        }
        if self.ordered_list_indices_cache_valid {
            return;
        }
        self.cached_ordered_list_indices.clear();
        let use_virtual_window = self.virtualization_enabled() && !self.window_order.is_empty();
        if use_virtual_window {
            for index in &self.window_order {
                if *index < count {
                    self.cached_ordered_list_indices.push(*index);
                }
            }
        } else {
            self.cached_ordered_list_indices.reserve(count as usize);
            self.cached_ordered_list_indices.extend(0..count);
        }
        if self.list_uses_draw_index_sort {
            let mut indices = std::mem::take(&mut self.cached_ordered_list_indices);
            indices.sort_by(|left, right| {
                let left_value = self.list_item_draw_index(*left);
                let right_value = self.list_item_draw_index(*right);
                left_value
                    .partial_cmp(&right_value)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| left.cmp(right))
            });
            self.cached_ordered_list_indices = indices;
        }
        // Nuxie: the same ordered indices serve drawing and pointer routing.
        let mut indices = std::mem::take(&mut self.cached_ordered_list_indices);
        indices.retain(|i| !self.live_move_row_collapsed(*i));
        self.cached_ordered_list_indices = indices;
        self.ordered_list_indices_cache_valid = true;
    }

    pub fn ordered_list_indices(&mut self) -> &[i32] {
        self.ensure_ordered_list_indices();
        &self.cached_ordered_list_indices
    }

    /// Our layer: whether the list's draw draws rows at all. A virtualized
    /// list with an empty window draws none.
    pub(crate) fn draws_rows(&self) -> bool {
        !self.virtualization_enabled() || !self.window_order.is_empty()
    }

    /// Our layer: whether the list's draw draws `row`, as it walks its rows:
    /// one of the ordered indices whose artboard is `row` and that has an
    /// item. The island read asks it of the row a lift draws on
    /// (page_player/island.rs).
    pub(crate) fn draws_row(&mut self, row: &CoreHandle) -> bool {
        if !self.draws_rows() {
            return false;
        }
        let indices = self.ordered_list_indices().to_vec();
        indices.into_iter().any(|index| {
            self.list_item(index).is_some()
                && self
                    .artboard_instance(index)
                    .is_some_and(|artboard| artboard.core_handle() == *row)
        })
    }
}

impl ArtboardComponentList {
    pub fn draw_occurrence(owner: &CoreHandle, renderer: &mut Renderer) {
        fn read<R>(
            owner: &CoreHandle,
            callback: impl FnOnce(&mut ArtboardComponentList) -> R,
        ) -> R {
            owner
                .with_downcast_mut::<ArtboardComponentList, _>(callback)
                .expect("live artboard component list")
        }
        if read(owner, |this| this.drawable().needs_save_operation()) {
            renderer.save();
        }
        let virtualized = read(owner, |this| this.virtualization_enabled());
        if virtualized {
            let transform = read(owner, |this| {
                this.layout_parent_ref(|parent| *parent.world_transform().values())
            });
            if let Some(transform) = transform {
                renderer.transform(nuxie_render_api::Mat2D(transform));
            }
        } else {
            let transform = read(owner, |this| *this.transform().world_transform().values());
            renderer.transform(nuxie_render_api::Mat2D(transform));
        }
        if read(owner, |this| this.draws_rows()) {
            let indices = read(owner, |this| this.ordered_list_indices().to_vec());
            let mut lifted = Vec::new();
            for index in indices {
                // Resolve each row only when the source loop reaches it: a
                // preceding hosted visit can mutate the list's live contents.
                let row = read(owner, |this| {
                    this.artboard_instance(index).zip(this.list_item(index))
                });
                if let Some((artboard, item)) = row {
                    renderer.save();
                    let transform = read(owner, |this| {
                        *this.artboard_transforms.entry(item).or_default().values()
                    });
                    renderer.transform(nuxie_render_api::Mat2D(transform));
                    let host = read(owner, |this| {
                        this.parent_artboard().expect("component list artboard")
                    });
                    Artboard::draw_hosted_handle(&host, &artboard.core_handle(), renderer, false);
                    renderer.restore();
                    // Our layer: what a Screen's draw left to draw above
                    // every row (css_layout/group_opacity.rs).
                    if let Some(row) = take_lifted(&artboard.core_handle()) {
                        lifted.push((transform, row));
                    }
                }
            }
            if !lifted.is_empty() {
                draw_lifted(&lifted, renderer);
            }
        }
        if read(owner, |this| this.drawable().needs_save_operation()) {
            renderer.restore();
        }
    }

    pub fn draw(&mut self, renderer: &mut Renderer) {
        if self.drawable().needs_save_operation() {
            renderer.save();
        }
        if self.virtualization_enabled() {
            self.layout_parent_ref(|parent| {
                renderer.transform(nuxie_render_api::Mat2D(*parent.world_transform().values()));
            });
            if self.draws_rows() {
                let indices = self.ordered_list_indices().to_vec();
                let mut lifted = Vec::new();
                for index in indices {
                    if let (Some(artboard), Some(item)) =
                        (self.artboard_instance(index), self.list_item(index))
                    {
                        renderer.save();
                        // C++ map::operator[] inserts an identity Mat2D while
                        // a newly realized row is waiting for layout.
                        let transform = *self.artboard_transforms.entry(item).or_default();
                        renderer.transform(nuxie_render_api::Mat2D(*transform.values()));
                        Artboard::draw_hosted_handle(
                            &self.parent_artboard().expect("component list artboard"),
                            &artboard.core_handle(),
                            renderer,
                            false,
                        );
                        renderer.restore();
                        // Our layer: what a Screen's draw left to draw above
                        // every row (css_layout/group_opacity.rs).
                        if let Some(row) = take_lifted(&artboard.core_handle()) {
                            lifted.push((*transform.values(), row));
                        }
                    }
                }
                if !lifted.is_empty() {
                    draw_lifted(&lifted, renderer);
                }
            }
        } else {
            let transform = self.transform().world_transform();
            renderer.transform(nuxie_render_api::Mat2D(*transform.values()));
            let indices = self.ordered_list_indices().to_vec();
            let mut lifted = Vec::new();
            for index in indices {
                if let (Some(artboard), Some(item)) =
                    (self.artboard_instance(index), self.list_item(index))
                {
                    renderer.save();
                    let transform = *self.artboard_transforms.entry(item).or_default();
                    renderer.transform(nuxie_render_api::Mat2D(*transform.values()));
                    Artboard::draw_hosted_handle(
                        &self.parent_artboard().expect("component list artboard"),
                        &artboard.core_handle(),
                        renderer,
                        false,
                    );
                    renderer.restore();
                    // Our layer: what a Screen's draw left to draw above
                    // every row (css_layout/group_opacity.rs).
                    if let Some(row) = take_lifted(&artboard.core_handle()) {
                        lifted.push((*transform.values(), row));
                    }
                }
            }
            if !lifted.is_empty() {
                draw_lifted(&lifted, renderer);
            }
        }
        if self.drawable().needs_save_operation() {
            renderer.restore();
        }
    }

    pub fn hit_test(&mut self, _hit_info: &mut HitInfo, _transform: &Mat2D) -> Option<CoreHandle> {
        None
    }

    pub fn hit_test_host(
        &mut self,
        position: &Vec2D,
        skip_on_unclipped: bool,
        artboard: &RuntimeArtboardInstanceHandle,
    ) -> bool {
        let bounds = self.artboard_position(artboard);
        let offset = Vec2D::new(bounds.x + position.x, bounds.y + position.y);
        let transform = if self.virtualization_enabled() {
            self.layout_parent_ref(|parent| parent.world_transform())
                .unwrap_or_else(Mat2D::identity)
        } else {
            self.transform().world_transform()
        };
        self.component()
            .with_parent(|parent| {
                parent.hit_test_point(&(transform * offset), skip_on_unclipped, false)
            })
            .unwrap_or(false)
    }

    pub fn host_transform_point(
        &self,
        vector: &Vec2D,
        artboard_instance: &RuntimeArtboardInstanceHandle,
    ) -> Vec2D {
        let bounds = self.artboard_transform(artboard_instance);
        let offset = Vec2D::new(bounds[4] + vector.x, bounds[5] + vector.y);
        let transform = if self.virtualization_enabled_ref() {
            self.component()
                .parent_handle()
                .and_then(|parent| {
                    parent
                        .with(|parent| {
                            parent
                                .as_layout_component()
                                .map(|layout| layout.world_transform())
                        })
                        .flatten()
                })
                .unwrap_or_else(Mat2D::identity)
        } else {
            self.transform().world_transform()
        };
        let local = transform * offset;
        self.component()
            .with_artboard_mut(|artboard| artboard.root_transform(local))
            .unwrap_or(local)
    }

    pub fn world_transform_for_artboard(
        &self,
        artboard_instance: &RuntimeArtboardInstanceHandle,
    ) -> Mat2D {
        let offset = self.artboard_transform(artboard_instance);
        let position = Vec2D::new(offset[4], offset[5]);
        let parent_layout = self
            .component()
            .parent_handle()
            .filter(|parent| parent.is_type_of(crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY));
        if let Some(parent_layout) = parent_layout {
            let bounds = self.layout_bounds();
            if let Some(transform) = parent_layout
                .with(|parent| {
                    parent.as_layout_component().map(|layout| {
                        layout.world_transform()
                            * Mat2D::from_translate(bounds.left(), bounds.top())
                    })
                })
                .flatten()
            {
                return transform * Mat2D::from_translate(position.x, position.y);
            }
        }
        let transform = if self.virtualization_enabled_ref() {
            self.component()
                .parent_handle()
                .and_then(|parent| {
                    parent
                        .with(|parent| {
                            parent
                                .as_layout_component()
                                .map(|layout| layout.world_transform())
                        })
                        .flatten()
                })
                .unwrap_or_else(Mat2D::identity)
        } else {
            self.transform().world_transform()
        };
        transform * Mat2D::from_translate(position.x, position.y)
    }

    /// Read the exact retained draw transform for one mounted list occurrence,
    /// including scroll. Unlike `world_transform_for_artboard`, this matches
    /// the transform used by rendering and read-only editor geometry queries.
    pub fn draw_transform_for_index(&self, index: i32) -> Option<Mat2D> {
        let item = self.list_item(index)?;
        let artboard_transform = self.artboard_transforms.get(&item).copied()?;
        // ArtboardComponentList::draw composes this host transform with the
        // retained per-occurrence transform. worldTransformForArtboard is a
        // different upstream contract: it deliberately omits scroll and is
        // reserved for scroll-into-view calculations.
        let host_transform = if self.virtualization_enabled_ref() {
            self.layout_parent_ref(|parent| parent.world_transform())
                .unwrap_or_else(Mat2D::identity)
        } else {
            self.transform().world_transform()
        };
        Some(host_transform * artboard_transform)
    }

    pub(crate) fn draw_transform_for_artboard(
        &self,
        artboard: RuntimeArtboardInstanceWeakHandle,
    ) -> Option<Mat2D> {
        let instance = artboard.upgrade()?;
        self.draw_transform_for_index(self.index_of_artboard_instance(&instance))
    }

    pub(crate) fn update_after_transform_occurrence(owner: &CoreHandle, value: ComponentDirt) {
        if owner
            .with_downcast::<Self, _>(Self::artboard_count)
            .expect("live ArtboardComponentList")
            == 0
        {
            return;
        }
        if Component::has_dirt_in(value, ComponentDirt::WORLD_TRANSFORM) {
            // Nuxie: active rows only, with the native ordinary-file path.
            crate::hosted_scene::for_each_active_row(owner, |artboard| {
                artboard.with_artboard_mut(|artboard| {
                    artboard.mark_semantic_boundary_transform_dirty()
                });
            });
        }
        if Component::has_dirt_in(value, ComponentDirt::RENDER_OPACITY) {
            // Preserve upstream inheritance for retained row roots. Collapsed
            // children keep this dirt until native component uncollapse.
            Self::for_each_realized_occurrence(owner, |_, artboard| {
                let opacity = owner
                    .with_downcast::<Self, _>(|list| list.transform().render_opacity())
                    .expect("live ArtboardComponentList");
                crate::mechanical_port::source::generated::core_registry::CoreRegistry::set_double_handle(
                        &artboard.core_handle(),
                        crate::mechanical_port::source::generated::world_transform_component_base::WorldTransformComponentBase::OPACITY_PROPERTY_KEY as i32,
                        opacity,
                    );
            });
        }
        if Component::has_dirt_in(value, ComponentDirt::COMPONENTS) {
            let mut index = owner
                .with_downcast::<Self, _>(|list| list.next_awake_row(0))
                .unwrap() as i32;
            loop {
                let next = owner
                    .with_downcast::<Self, _>(|list| {
                        (index < list.artboard_count() as i32)
                            .then(|| list.artboard_instance(index))
                    })
                    .expect("live ArtboardComponentList");
                let Some(artboard) = next else {
                    break;
                };
                if let Some(artboard) = artboard {
                    #[cfg(any(test, feature = "test-support"))]
                    let solves = Artboard::layout_pass_count();
                    artboard.update_pass(false);
                    #[cfg(any(test, feature = "test-support"))]
                    ROW_UPDATES.with(|count| {
                        let mut updates = count.get();
                        updates.passes += 1;
                        updates.solves += Artboard::layout_pass_count() - solves;
                        count.set(updates);
                    });
                }
                index = owner
                    .with_downcast::<Self, _>(|list| list.next_awake_row(index as usize + 1))
                    .unwrap() as i32;
            }
            #[cfg(any(test, feature = "testing"))]
            owner.with_downcast::<Self, _>(|list| {
                list.verify_quiet_rows(RowPass::Update, 0.0, AdvanceFlags::NONE, false)
            });
        }
    }

    pub(crate) fn update_world_transform_before_super(&mut self) {
        self.update_artboards_world_transform();
    }

    pub(crate) fn layout_constraint_handles(&self) -> Vec<CoreHandle> {
        self.provider_state.layout_constraints().to_vec()
    }

    pub(crate) fn active_list_constraint_handles(&self) -> Vec<CoreHandle> {
        if self.virtualization_enabled() {
            Vec::new()
        } else {
            self.constrainable_list_state.list_constraints.clone()
        }
    }

    fn update_artboards_world_transform(&mut self) {
        let count = self.list_items.len();
        if count == 0 {
            return;
        }
        if !self.virtualization_enabled() {
            let use_layout = self.layout_parent_handle().is_some();
            // Nuxie: world-pose updates share the active row index.
            for index in self.live_move_frame_indices().to_vec() {
                if let (Some(artboard), Some(item)) = (
                    self.artboard_instance(index as i32),
                    self.list_item(index as i32),
                ) {
                    #[cfg(feature = "test-support")]
                    crate::hosted_scene::record_walk(crate::hosted_scene::Walk::Layout);
                    let (bounds, origin) = artboard.with_artboard(|artboard| {
                        (
                            if use_layout {
                                artboard.layout_bounds()
                            } else {
                                artboard.world_bounds()
                            },
                            if use_layout {
                                artboard.origin()
                            } else {
                                Vec2D::default()
                            },
                        )
                    });
                    self.artboard_transforms.insert(
                        item,
                        Mat2D::from_translate(bounds.left() - origin.x, bounds.top() - origin.y),
                    );
                }
            }
        }
    }

    pub fn internal_data_context(&mut self, value: RuntimeDataContextHandle) {
        for artboard in self.artboard_instances_map.values() {
            if let Some(data_context) = artboard.data_context() {
                data_context.with_context_mut(|context| context.set_parent(Some(value.clone())));
                artboard.internal_data_context(data_context);
            }
        }
        for state_machine in self.state_machines_map.values() {
            state_machine.with_instance_mut(|state_machine| {
                if let Some(data_context) = state_machine.data_context_handle() {
                    data_context.with_context_mut(|context| {
                        context.set_parent(Some(value.clone()));
                    });
                    state_machine.internal_data_context_handle(data_context);
                }
            });
        }
    }

    pub(crate) fn internal_data_context_occurrence(
        owner: &CoreHandle,
        value: RuntimeDataContextHandle,
    ) {
        let artboards = owner
            .with_downcast::<Self, _>(|list| {
                list.artboard_instances_map
                    .values()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("live ArtboardComponentList");
        for artboard in artboards {
            if let Some(data_context) = artboard.data_context() {
                data_context.with_context_mut(|context| context.set_parent(Some(value.clone())));
                artboard.internal_data_context(data_context);
            }
        }
        let state_machines = owner
            .with_downcast::<Self, _>(|list| {
                list.state_machines_map
                    .values()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .expect("live ArtboardComponentList");
        for state_machine in state_machines {
            state_machine.with_instance_mut(|state_machine| {
                if let Some(data_context) = state_machine.data_context_handle() {
                    data_context
                        .with_context_mut(|context| context.set_parent(Some(value.clone())));
                    state_machine.internal_data_context_handle(data_context);
                }
            });
        }
    }

    pub fn bind_view_model_instance(
        &mut self,
        _view_model_instance: CoreHandle,
        _parent: RuntimeDataContextHandle,
    ) {
    }

    pub fn clear_data_context(&mut self) {}

    pub fn unbind(&mut self) {
        self.clear();
    }

    pub fn update_data_binds(&mut self) {
        // Collapse stops the entire bind subtree, including state machines and
        // nested mounts: the row contents themselves are not marked collapsed.
        if self.component().is_collapsed() {
            return;
        }
        let mut index = self.next_awake_row(0);
        while index < self.artboard_count() {
            if let Some(state_machine) = self.state_machine_instance(index as i32) {
                let container = state_machine
                    .with_instance(|state_machine| state_machine.data_bind_container.clone());
                container.update_data_binds(false);
            }
            if let Some(artboard) = self.artboard_instance(index as i32) {
                artboard.update_data_binds(true);
            }
            index = self.next_awake_row(index + 1);
        }
        #[cfg(any(test, feature = "testing"))]
        self.verify_quiet_rows(RowPass::UpdateDataBinds, 0.0, AdvanceFlags::NONE, false);
    }

    pub(crate) fn update_data_binds_occurrence(owner: &CoreHandle) {
        if owner
            .with_downcast::<Self, _>(|list| list.component().is_collapsed())
            .expect("ArtboardComponentList host")
        {
            return;
        }
        let mut index = owner
            .with_downcast::<Self, _>(|list| list.next_awake_row(0))
            .unwrap();
        while index
            < owner
                .with_downcast::<Self, _>(Self::artboard_count)
                .expect("ArtboardComponentList host")
        {
            let machine = owner
                .with_downcast::<Self, _>(|list| list.state_machine_instance(index as i32))
                .flatten();
            if let Some(machine) = machine {
                let container =
                    machine.with_instance(|machine| machine.data_bind_container.clone());
                container.update_data_binds(false);
            }
            let artboard = owner
                .with_downcast::<Self, _>(|list| list.artboard_instance(index as i32))
                .flatten();
            if let Some(artboard) = artboard {
                artboard.update_data_binds(true);
            }
            index = owner
                .with_downcast::<Self, _>(|list| list.next_awake_row(index + 1))
                .unwrap();
        }
        #[cfg(any(test, feature = "testing"))]
        owner.with_downcast::<Self, _>(|list| {
            list.verify_quiet_rows(RowPass::UpdateDataBinds, 0.0, AdvanceFlags::NONE, false)
        });
    }

    fn artboard_transform(&self, artboard: &RuntimeArtboardInstanceHandle) -> Mat2D {
        let index = self.index_of_artboard_instance(artboard);
        self.list_item(index)
            .and_then(|item| self.artboard_transforms.get(&item).copied())
            .unwrap_or_else(Mat2D::identity)
    }

    /// A mounted item's layout offset, less the item's artboard origin.
    #[cfg(feature = "tools")]
    pub fn item_position(&self, index: i32) -> Vec2D {
        self.artboard_instance(index)
            .map_or_else(Vec2D::default, |artboard| self.artboard_position(&artboard))
    }

    fn artboard_position(&self, artboard: &RuntimeArtboardInstanceHandle) -> Vec2D {
        let matrix = self.artboard_transform(artboard);
        Vec2D::new(matrix[4], matrix[5])
    }

    pub fn world_to_local(&mut self, world: Vec2D, local: &mut Vec2D, index: i32) -> bool {
        let Some(artboard) = self.artboard_instance(index) else {
            return false;
        };
        let offset = self.artboard_position(&artboard);
        let transform = if self.virtualization_enabled() {
            self.layout_parent_ref(|parent| parent.world_transform())
                .unwrap_or_else(Mat2D::identity)
        } else {
            self.transform().world_transform()
        };
        let artboard_transform = transform * Mat2D::from_translate(offset.x, offset.y);
        let mut to_mounted_artboard = Mat2D::identity();
        if !artboard_transform.invert(&mut to_mounted_artboard) {
            return false;
        }
        *local = to_mounted_artboard * world;
        true
    }

    pub fn set_file(&mut self, value: Option<RuntimeFileWeakHandle>) {
        self.file = value;
    }

    pub fn file(&self) -> Option<RuntimeFileWeakHandle> {
        self.file.clone()
    }

    pub fn clone_core(&self) -> Self {
        let mut cloned = self.base.clone_into(&mut ArtboardComponentList::default());
        cloned.set_file(self.file());
        cloned.set_row_artboard_id(self.row_artboard_id());
        cloned.set_is_page_rows(self.is_page_rows());
        cloned
            .declared_row_artboards
            .clone_from(&self.declared_row_artboards);
        cloned
    }

    /// The source artboard and the override for the item at `index`, read
    /// so the instance (whose scripts hydrate as it is made) is created with
    /// no borrow of this list open.
    fn artboard_source_for_index(
        &mut self,
        index: i32,
    ) -> Option<(CoreHandle, Option<CoreHandle>)> {
        let item = self.list_item(index)?;
        let source = self.find_artboard(&item)?;
        let artboard_override = self.artboard_override_for_item(item);
        Some((source, artboard_override))
    }

    pub fn create_artboard_at_occurrence(owner: &CoreHandle, index: i32, force_layout_sync: bool) {
        Self::create_artboard_at_with_scroll_occurrence(owner, index, force_layout_sync, None);
    }
    fn create_artboard_at_with_scroll_occurrence(
        owner: &CoreHandle,
        index: i32,
        force_layout_sync: bool,
        active_scroll: Option<&ScrollConstraint>,
    ) {
        let source = owner
            .with_downcast_mut::<Self, _>(|owner| owner.artboard_source_for_index(index))
            .expect("live ArtboardComponentList");
        Self::create_artboard_from_source_occurrence(
            owner,
            index,
            source,
            force_layout_sync,
            active_scroll,
        );
    }

    /// Make the row at `index` from `source`: the artboard it is an instance
    /// of and the override that sizes it.
    fn create_artboard_from_source_occurrence(
        owner: &CoreHandle,
        index: i32,
        source: Option<(CoreHandle, Option<CoreHandle>)>,
        force_layout_sync: bool,
        active_scroll: Option<&ScrollConstraint>,
    ) {
        let artboard = source.and_then(|(source, artboard_override)| {
            Some((
                Artboard::nested_instance_from_handle(&source)?,
                artboard_override,
            ))
        });
        if let Some((artboard, artboard_override)) = artboard {
            if let Some(artboard_override) = artboard_override {
                // addArtboard reads the parent list's current main axis while
                // applying width and height. Release this same list first;
                // registration and both overrides still precede addArtboardAt.
                artboard_override
                    .with_downcast_mut::<ArtboardComponentListOverride, _>(|override_| {
                        override_.add_artboard(&artboard);
                    })
                    .expect("selected ArtboardComponentListOverride remains live");
            }
            Self::add_artboard_at_with_scroll_occurrence(
                owner,
                artboard,
                index,
                force_layout_sync,
                active_scroll,
            );
        }
    }

    /// What a host's reset does to this list (the page player's
    /// `SceneWriter::reset`). The list is an object of the file and keeps its
    /// items. Each row it holds is rebuilt: its artboard and its machine are
    /// made from the artboard the row is an instance of, as the list makes a
    /// row it is given, and replace the row's. The rows the list keeps pooled
    /// for reuse are dropped, as a newly made list holds none. Whether it
    /// held a row.
    pub(crate) fn rebuild_rows_occurrence(owner: &CoreHandle) -> bool {
        let rebuilt = owner.with_downcast_mut::<Self, _>(|list| {
            list.release_pools();
            let rows: Vec<(i32, CoreHandle)> = (0..list.list_items.len())
                .filter_map(|index| {
                    let index = i32::try_from(index).ok()?;
                    let source = list
                        .artboard_instance(index)?
                        .with_artboard(|artboard| artboard.artboard_source_handle())?;
                    Some((index, source))
                })
                .collect();
            let previous_row_nodes = list.list_row_focus_nodes.clone();
            let was_updating_list = list.updating_list;
            list.updating_list = true;
            for (index, _) in &rows {
                list.remove_artboard_at(*index);
            }
            (rows, previous_row_nodes, was_updating_list)
        });
        let Some((rows, previous_row_nodes, was_updating_list)) = rebuilt else {
            return false;
        };
        for (index, source) in &rows {
            let artboard_override = owner
                .with_downcast_mut::<Self, _>(|list| {
                    let item = list.list_item(*index)?;
                    list.artboard_override_for_item(item)
                })
                .flatten();
            Self::create_artboard_from_source_occurrence(
                owner,
                *index,
                Some((source.clone(), artboard_override)),
                false,
                None,
            );
        }
        // What the list does once it has made the rows of new items.
        Self::finish_layout_bounds_occurrence(owner);
        Self::sync_layout_children_occurrence(owner);
        owner.with_downcast_mut::<Self, _>(|list| {
            let items = list.list_items.clone();
            list.finish_list_after_layout_children(&items, &previous_row_nodes, was_updating_list);
        });
        !rows.is_empty()
    }

    pub fn add_artboard_at_occurrence(
        owner: &CoreHandle,
        artboard: RuntimeArtboardInstanceHandle,
        index: i32,
        force_layout_sync: bool,
    ) {
        Self::add_artboard_at_with_scroll_occurrence(
            owner,
            artboard,
            index,
            force_layout_sync,
            None,
        );
    }
    fn add_artboard_at_with_scroll_occurrence(
        owner: &CoreHandle,
        artboard: RuntimeArtboardInstanceHandle,
        index: i32,
        force_layout_sync: bool,
        active_scroll: Option<&ScrollConstraint>,
    ) {
        let item = owner
            .with_downcast_mut::<Self, _>(|owner| {
                owner.begin_add_artboard_at(&artboard, index, active_scroll)
            })
            .expect("live ArtboardComponentList");
        let Some((item, virtualized)) = item else {
            return;
        };
        Self::host_row_occurrence(owner, &artboard, &item);
        Self::finish_add_artboard_at_occurrence(owner, artboard, index, item, virtualized);
        if force_layout_sync {
            Self::sync_layout_children_occurrence(owner);
        }
    }

    /// Host a row's artboard under this list: bind it to its item's data,
    /// make this list its host, and give it the list's flow and layout style
    /// before its machine first advances and its layout first solves.
    fn host_row_occurrence(
        owner: &CoreHandle,
        artboard: &RuntimeArtboardInstanceHandle,
        item: &CoreHandle,
    ) {
        Self::bind_artboard_occurrence(owner, artboard, item);
        let parent = owner
            .with_downcast::<Self, _>(Self::parent_artboard)
            .expect("live ArtboardComponentList");
        Artboard::set_host_occurrence(&artboard.core_handle(), Some(owner.clone()), parent);
        artboard.with_artboard_mut(|artboard| artboard.set_frame_origin(false));
        let css_item = artboard.with_artboard(|artboard| artboard.css_record());
        owner
            .with_downcast_mut::<Self, _>(|owner| {
                LayoutComponent::set_hosted_css_item_occurrence(
                    &artboard.core_handle(),
                    css_item,
                    Some(owner),
                );
                let parent_is_row = owner.main_axis_is_row();
                let parent_is_stack = owner.is_stack();
                LayoutComponent::set_parent_is_row_with_host_occurrence(
                    &artboard.core_handle(),
                    parent_is_row,
                    Some(owner),
                );
                LayoutComponent::set_parent_is_stack_with_host_occurrence(
                    &artboard.core_handle(),
                    parent_is_stack,
                    Some(owner),
                );
            })
            .expect("live ArtboardComponentList");
        // Cascade before the new row's first state-machine advance and layout solve.
        let from = owner
            .with_downcast::<Self, _>(Self::layout_parent_handle)
            .flatten()
            .unwrap_or_else(|| artboard.core_handle().clone());
        let (interpolation, time, direction) = from
            .with(|object| {
                let layout = object
                    .as_layout_component()
                    .expect("layout parent or artboard");
                (
                    layout.interpolation(),
                    layout.interpolation_time(),
                    layout.actual_direction(),
                )
            })
            .expect("live layout source");
        let interpolator = LayoutComponent::interpolator_occurrence(&from);
        LayoutComponent::cascade_layout_style_occurrence(
            &artboard.core_handle(),
            interpolation,
            interpolator,
            time,
            direction,
        );
    }

    fn begin_add_artboard_at(
        &mut self,
        artboard: &RuntimeArtboardInstanceHandle,
        index: i32,
        active_scroll: Option<&ScrollConstraint>,
    ) -> Option<(CoreHandle, bool)> {
        let item = self.list_item(index)?;
        self.artboard_instances_map
            .insert(item.clone(), artboard.clone());
        let virtualized = self.virtualization_enabled_with_scroll(active_scroll);
        if virtualized {
            self.set_rows_for_item(index, &item, Some(artboard.clone()), None);
        }
        Some((item, virtualized))
    }

    fn finish_add_artboard_at_occurrence(
        owner: &CoreHandle,
        artboard: RuntimeArtboardInstanceHandle,
        index: i32,
        item: CoreHandle,
        virtualized: bool,
    ) {
        let source_artboard = owner
            .with_downcast_mut::<Self, _>(|owner| owner.find_artboard(&item))
            .flatten();
        let pooled = source_artboard.as_ref().and_then(|source| {
            owner
                .with_downcast_mut::<Self, _>(|owner| {
                    owner
                        .state_machines_pool
                        .entry(source.clone())
                        .or_default()
                        .last()
                        .cloned()
                })
                .flatten()
        });
        let state_machine_instance = if let Some(state_machine) = pooled {
            state_machine.with_instance_mut(StateMachineInstance::reset_state);
            let source = source_artboard.as_ref().expect("pooled machine source");
            Self::apply_recorders_to_state_machine_occurrence(owner, &state_machine, source);
            owner.with_downcast_mut::<Self, _>(|owner| {
                owner
                    .state_machines_map
                    .insert(item.clone(), state_machine.clone());
                if virtualized {
                    owner.set_rows_for_item(
                        index,
                        &item,
                        Some(artboard.clone()),
                        Some(state_machine.clone()),
                    );
                }
            });
            Self::link_state_machine_to_artboard_occurrence(owner, &state_machine, &artboard);
            owner.with_downcast_mut::<Self, _>(|owner| {
                owner
                    .state_machines_pool
                    .get_mut(source)
                    .expect("source machine pool")
                    .pop();
            });
            if state_machine.with_instance(StateMachineInstance::has_capture_listeners) {
                StateMachineInstance::capture_topology_changed();
            }
            Some(state_machine)
        } else {
            let machine = Self::create_state_machine_instance_occurrence(owner, &artboard);
            owner.with_downcast_mut::<Self, _>(|owner| {
                if let Some(machine) = &machine {
                    owner
                        .state_machines_map
                        .insert(item.clone(), machine.clone());
                }
                if virtualized {
                    owner.set_rows_for_item(index, &item, Some(artboard.clone()), machine.clone());
                }
            });
            machine
        };
        owner.with_downcast_mut::<Self, _>(|owner| {
            if !virtualized {
                owner.reset_quiet_row(index as usize);
                owner.quiet_row_artboards.borrow_mut()[index as usize] =
                    Some(artboard.core_handle());
                owner.artboard_instances_by_index[index as usize] = Some(artboard);
                owner.state_machines_by_index[index as usize] = state_machine_instance;
                owner.mark_realized(index as usize, true);
            }
        });
    }

    fn bind_artboard_occurrence(
        owner: &CoreHandle,
        artboard_instance: &RuntimeArtboardInstanceHandle,
        list_item: &CoreHandle,
    ) {
        let parent = owner
            .with_downcast::<Self, _>(|owner| owner.component().artboard_handle())
            .flatten();
        let data_context = parent.and_then(|parent| {
            parent
                .with_downcast::<Artboard, _>(Artboard::data_context)
                .flatten()
        });
        let view_model_instance = list_item
            .with_downcast::<ViewModelInstanceListItem, _>(|item| item.view_model_instance())
            .flatten();
        if let Some(view_model_instance) = view_model_instance {
            artboard_instance
                .bind_view_model_instance_with_parent(Some(view_model_instance), data_context);
            artboard_instance.update_data_binds(true);
            owner.with_downcast_mut::<Self, _>(Self::invalidate_ordered_list_indices_cache);
        }
    }

    pub fn remove_artboard_at(&mut self, index: i32) {
        if let Some(item) = self.list_item(index) {
            self.set_rows_for_item(index, &item, None, None);
            self.remove_artboard(item);
        }
    }

    pub fn remove_artboard(&mut self, item: CoreHandle) {
        // Nuxie: unmounts invalidate active occurrence maps immediately.
        crate::hosted_scene::membership_changed(self);
        self.invalidate_ordered_list_indices_cache();
        self.remove_draw_index_listener_for_item(&item);
        let artboard = self.artboard_instances_map.get(&item).cloned();
        if let Some(artboard) = artboard.as_ref() {
            artboard.cleanup_semantic_tree();
            artboard.cleanup_focus_tree();
            self.clear_artboard_override(artboard);
        }
        self.state_machines_map.remove(&item);
        self.artboard_instances_map.remove(&item);
    }

    fn create_artboard_recorders(&mut self, artboard: CoreHandle) {
        if !self.property_recorders_map.contains_key(&artboard) {
            let mut recorder = PropertyRecorder::default();
            recorder.record_artboard(&artboard);
            let nested_sources = artboard
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard
                        .nested_artboards()
                        .into_iter()
                        .filter_map(|nested| {
                            nested
                                .with(|nested| nested.nested_artboard_source_handle())
                                .flatten()
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            self.property_recorders_map
                .insert(artboard, Rc::new(RefCell::new(recorder)));
            for nested_artboard in nested_sources {
                self.create_artboard_recorders(nested_artboard);
            }
        }
    }

    fn apply_recorders_to_artboard_occurrence(
        owner: &CoreHandle,
        artboard: &RuntimeArtboardInstanceHandle,
        source_artboard: &CoreHandle,
    ) {
        let recorder = owner
            .with_downcast::<Self, _>(|owner| {
                owner.property_recorders_map.get(source_artboard).cloned()
            })
            .expect("live ArtboardComponentList");
        if let Some(recorder) = recorder {
            // Restored properties synchronously notify this list through their
            // hosted artboard. Retain the actual recorder without holding ACL.
            recorder.borrow_mut().apply_artboard(artboard);
        }
        let nested_instances = artboard.with_artboard(|artboard| {
            artboard
                .nested_artboards()
                .into_iter()
                .filter_map(|nested| {
                    nested.with(|nested| {
                        Some((
                            nested.nested_artboard_instance_handle()?,
                            nested.nested_artboard_source_handle()?,
                        ))
                    })?
                })
                .collect::<Vec<_>>()
        });
        for (nested_instance, nested_source) in nested_instances {
            Self::apply_recorders_to_artboard_occurrence(owner, &nested_instance, &nested_source);
        }
    }

    fn apply_recorders_to_state_machine_occurrence(
        owner: &CoreHandle,
        state_machine_instance: &RuntimeStateMachineInstanceHandle,
        source_artboard: &CoreHandle,
    ) {
        let recorder = owner
            .with_downcast::<Self, _>(|owner| {
                owner.property_recorders_map.get(source_artboard).cloned()
            })
            .expect("live ArtboardComponentList");
        if let Some(recorder) = recorder {
            recorder
                .borrow_mut()
                .apply_state_machine(state_machine_instance);
        }
    }
}

impl ArtboardComponentList {
    pub fn add_virtualizable_occurrence(owner: &CoreHandle, index: i32) {
        Self::add_virtualizable_with_scroll_occurrence(owner, index, None);
    }
    pub(crate) fn add_virtualizable_with_scroll_occurrence(
        owner: &CoreHandle,
        index: i32,
        active_scroll: Option<&ScrollConstraint>,
    ) {
        let prepared = owner
            .with_downcast_mut::<Self, _>(|owner| {
                let list_item = owner.list_item(index)?;
                let artboard = owner.find_artboard(&list_item)?;
                owner.create_artboard_recorders(artboard.clone());
                let pooled = owner
                    .resource_pool
                    .entry(artboard.clone())
                    .or_default()
                    .last()
                    .cloned();
                let pooled =
                    pooled.map(|pooled| pooled.expect("resource pool entry not already moved"));
                Some((artboard, pooled))
            })
            .expect("live ArtboardComponentList");
        let Some((artboard, pooled)) = prepared else {
            return;
        };
        if let Some(pooled_artboard) = pooled {
            Self::apply_recorders_to_artboard_occurrence(owner, &pooled_artboard, &artboard);
            let pooled_artboard = owner
                .with_downcast_mut::<Self, _>(|owner| {
                    owner
                        .resource_pool
                        .get_mut(&artboard)
                        .expect("source resource pool")
                        .last_mut()
                        .expect("source pooled artboard")
                        .take()
                        .expect("source pooled artboard not already moved")
                })
                .expect("live ArtboardComponentList");
            Self::add_artboard_at_with_scroll_occurrence(
                owner,
                pooled_artboard,
                index,
                true,
                active_scroll,
            );
            owner.with_downcast_mut::<Self, _>(|owner| {
                owner
                    .resource_pool
                    .get_mut(&artboard)
                    .expect("source resource pool")
                    .pop();
            });
        } else {
            Self::create_artboard_at_with_scroll_occurrence(owner, index, true, active_scroll);
        }
        let parent = owner
            .with_downcast_mut::<Self, _>(|owner| {
                owner
                    .component_mut()
                    .add_dirt(ComponentDirt::COMPONENTS, false);
                owner.layout_parent_handle()
            })
            .expect("live ArtboardComponentList");
        if let Some(parent) = parent {
            LayoutComponent::mark_layout_style_dirty_occurrence(&parent);
        }
    }

    pub fn virtualizable_changed(&mut self) {
        if self.updating_list {
            return;
        }
        let focus_manager = self
            .component()
            .with_artboard(Artboard::focus_manager_handle)
            .flatten();
        if let Some(focus_manager) = focus_manager.filter(|_| self.list_scope_focus_node.is_some())
        {
            self.sync_list_row_nodes_with_list(focus_manager);
        }
    }

    pub fn remove_virtualizable(&mut self, index: i32) {
        if let Some(list_item) = self.list_item(index) {
            self.set_rows_for_item(index, &list_item, None, None);
            let artboard = self.find_artboard(&list_item);
            let artboard_instance = self.artboard_instances_map.remove(&list_item);
            if let (Some(artboard), Some(artboard_instance)) =
                (artboard.as_ref(), artboard_instance)
            {
                LayoutComponent::set_virtual_grid_cell_with_host_occurrence(
                    &artboard_instance.core_handle(),
                    -1,
                    -1,
                    self,
                );
                self.resource_pool
                    .entry(artboard.clone())
                    .or_default()
                    .push(Some(artboard_instance));
            }
            if let Some(state_machine) = self.state_machines_map.remove(&list_item) {
                if let Some(artboard) = artboard {
                    self.state_machines_pool
                        .entry(artboard)
                        .or_default()
                        .push(state_machine);
                }
            }
        }
        self.remove_artboard_at(index);
    }

    pub fn set_virtualizable_position(&mut self, index: i32, position: Vec2D) {
        let use_layout = self.layout_parent_handle().is_some();
        if let Some(artboard) = self.artboard_instance(index) {
            let origin = artboard.with_artboard(|artboard| {
                if use_layout {
                    artboard.origin()
                } else {
                    Vec2D::default()
                }
            });
            if let Some(item) = self.list_item(index) {
                self.artboard_transforms.insert(
                    item,
                    Mat2D::from_translate(position.x - origin.x, position.y - origin.y),
                );
            }
        }
    }

    fn virtualization_enabled_ref(&self) -> bool {
        self.virtualization_enabled_with_scroll(None)
    }

    fn virtualization_enabled_with_scroll(
        &self,
        borrowed_scroll: Option<&ScrollConstraint>,
    ) -> bool {
        // Nuxie: a keyed list holds every row its host mounted.
        if self.is_keyed() {
            return false;
        }
        self.scroll_constraint_handle().is_some_and(|constraint| {
            if let Some(scroll) =
                borrowed_scroll.filter(|scroll| scroll.handle().as_ref() == Some(&constraint))
            {
                return scroll.base.virtualize();
            }
            constraint
                .with_downcast::<ScrollConstraint, _>(|constraint| constraint.base.virtualize())
                .expect("live ScrollConstraint")
        })
    }

    pub fn virtualization_enabled(&self) -> bool {
        self.virtualization_enabled_ref()
    }

    pub fn scroll_constraint_handle(&self) -> Option<CoreHandle> {
        self.provider_state
            .layout_constraints()
            .iter()
            .find(|constraint| {
                constraint.is_type_of(crate::mechanical_port::source::generated::constraints::scrolling::scroll_constraint_base::ScrollConstraintBase::TYPE_KEY)
            })
            .cloned()
    }

    fn compute_layout_bounds(&mut self) {
        if let Some(scroll) = self.compute_layout_size_before_constraint() {
            ScrollConstraint::constrain_virtualized_occurrence(&scroll, true);
        }
    }

    fn compute_layout_size_before_constraint(&mut self) -> Option<CoreHandle> {
        if self.virtualization_enabled() {
            let gap = self.gap();
            let is_horizontal = self.main_axis_is_row();
            if self.layout_size_version != self.items_version
                || self.layout_size_gap != gap
                || self.layout_size_is_horz != is_horizontal
            {
                self.layout_size_version = self.items_version;
                self.layout_size_gap = gap;
                self.layout_size_is_horz = is_horizontal;
                let mut running_width: f32 = 0.0;
                let mut running_height: f32 = 0.0;
                for (index, size) in self.artboard_sizes.iter().copied().enumerate() {
                    let real_gap = if index == self.artboard_sizes.len() - 1 {
                        0.0
                    } else {
                        gap
                    };
                    if is_horizontal {
                        running_width += size.x + real_gap;
                        running_height = running_height.max(size.y);
                    } else {
                        running_width = running_width.max(size.x);
                        running_height += size.y + real_gap;
                    }
                }
                self.layout_size = Vec2D::new(running_width, running_height);
            }
            return self.scroll_constraint_handle();
        }
        None
    }

    pub fn size(&self) -> Vec2D {
        self.layout_size
    }

    pub fn item_size(&self, index: i32) -> Vec2D {
        if index >= 0 && (index as usize) < self.artboard_sizes.len() {
            self.artboard_sizes[index as usize]
        } else {
            Vec2D::default()
        }
    }

    pub fn set_item_size(&mut self, size: Vec2D, index: i32) {
        if index >= 0
            && (index as usize) < self.artboard_sizes.len()
            && self.artboard_sizes[index as usize] != size
        {
            self.artboard_sizes[index as usize] = size;
            self.items_version = ITEMS_VERSION.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        }
    }

    pub fn gap(&mut self) -> f32 {
        self.gap_ref()
    }

    fn gap_ref(&self) -> f32 {
        let is_row = self.main_axis_is_row_ref();
        self.layout_parent_ref(|parent| {
            if is_row {
                parent.gap_horizontal()
            } else {
                parent.gap_vertical()
            }
        })
        .unwrap_or(0.0)
    }

    fn artboard_override_for_item(&mut self, list_item: CoreHandle) -> Option<CoreHandle> {
        let Some(view_model_instance) = list_item
            .with_downcast::<ViewModelInstanceListItem, _>(|item| item.view_model_instance())
            .flatten()
        else {
            return None;
        };
        let Some(view_model_id) = view_model_instance
            .with_downcast::<ViewModelInstance, _>(|instance| instance.base.view_model_id())
        else {
            return None;
        };
        let Some(artboards) = self
            .file
            .as_ref()
            .and_then(|file| file.with_file(File::artboards))
        else {
            return None;
        };
        let mut artboard_index = -1i32;
        for artboard in &artboards {
            artboard_index += 1;
            if artboard.with_downcast::<Artboard, _>(|artboard| artboard.base.view_model_id())
                == Some(view_model_id)
            {
                break;
            }
        }
        if artboard_index < 0 && artboard_index as usize >= artboards.len() {
            return None;
        }
        let mut artboard_override = None;
        let children = self.container_mut().children().to_vec();
        for child in children {
            let candidate_id =
                child.with_downcast::<ArtboardComponentListOverride, _>(|candidate| {
                    candidate.base.artboard_id()
                });
            if let Some(candidate_id) = candidate_id {
                if candidate_id == u32::MAX {
                    artboard_override = Some(child.clone());
                } else if candidate_id == artboard_index as u32 {
                    artboard_override = Some(child);
                    break;
                }
            }
        }
        artboard_override
    }

    fn clear_artboard_override(&mut self, artboard_instance: &RuntimeArtboardInstanceHandle) {
        let children = self.container_mut().children().to_vec();
        for child in children {
            child.with_downcast_mut::<ArtboardComponentListOverride, _>(|override_| {
                override_.remove_artboard(artboard_instance);
            });
        }
    }

    pub fn main_axis_is_row(&self) -> bool {
        self.main_axis_is_row_ref()
    }

    pub fn is_stack(&self) -> bool {
        self.layout_parent_ref(LayoutComponent::is_stack_container)
            .unwrap_or(false)
    }

    fn main_axis_is_row_ref(&self) -> bool {
        self.layout_parent_handle()
            .and_then(|parent| {
                parent
                    .with(|parent| {
                        parent
                            .as_layout_component()
                            .map(LayoutComponent::main_axis_is_row)
                    })
                    .flatten()
            })
            .unwrap_or(true)
    }

    pub fn layout_parent_handle(&self) -> Option<CoreHandle> {
        let direct = self.component().parent_handle()?;
        if direct.is_type_of(crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY) {
            return Some(direct);
        }
        if !joins_layout_through_container(self) {
            return None;
        }
        let mut parent = Some(direct);
        while let Some(owner) = parent {
            if owner.is_type_of(crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY) {
                return Some(owner);
            }
            if !is_transparent_layout_container(&owner) {
                return None;
            }
            parent = owner.with(|owner| owner.component_parent_handle())?;
        }
        None
    }

    fn layout_parent_ref<R>(&self, use_parent: impl FnOnce(&LayoutComponent) -> R) -> Option<R> {
        self.layout_parent_handle()?
            .with(|parent| parent.as_layout_component().map(use_parent))?
    }

    fn layout_parent_mut<R>(
        &self,
        use_parent: impl FnOnce(&mut LayoutComponent) -> R,
    ) -> Option<R> {
        self.layout_parent_handle()?
            .with_mut(|parent| parent.as_layout_component_mut().map(use_parent))?
    }

    pub fn list_transform(&self) -> Mat2D {
        self.transform().world_transform()
    }

    pub fn for_each_list_item_transform(&mut self, mut use_transform: impl FnMut(&mut Mat2D)) {
        // Nuxie: list constraints must leave sleeping rows untouched too.
        if self.live_move_has_sleeping_rows() {
            for &index in &self.live_move_rows.as_ref().unwrap().active {
                if let Some(item) = self.list_items.get(index as usize)
                    && let Some(transform) = self.artboard_transforms.get_mut(item)
                {
                    use_transform(transform);
                }
            }
            return;
        }
        for item in &self.list_items {
            if let Some(transform) = self.artboard_transforms.get_mut(item) {
                use_transform(transform);
            }
        }
    }

    pub fn add_map_rule(&mut self, rule: &ArtboardListMapRule) {
        self.artboard_map_rules.insert(
            rule.base.view_model_id() as i32,
            rule.base.artboard_id() as i32,
        );
    }

    pub fn realized_indices(&self, out: &mut Vec<i32>) {
        out.extend_from_slice(self.live_move_frame_indices());
    }
    pub fn items_version(&self) -> u32 {
        self.items_version
    }
    fn mark_realized(&mut self, index: usize, realized: bool) {
        let index = index as i32;
        let at = self.realized_indices.partition_point(|&item| item < index);
        let present = self.realized_indices.get(at) == Some(&index);
        if realized && !present {
            self.realized_indices.insert(at, index);
        } else if !realized && present {
            self.realized_indices.remove(at);
        }
    }
    pub(crate) fn for_each_realized_occurrence(
        owner: &CoreHandle,
        mut callback: impl FnMut(i32, RuntimeArtboardInstanceHandle),
    ) {
        let mut k = 0;
        while let Some(index) = owner
            .with_downcast::<Self, _>(|list| list.realized_indices.get(k).copied())
            .flatten()
        {
            if let Some(artboard) = owner
                .with_downcast::<Self, _>(|list| list.artboard_instance(index))
                .flatten()
            {
                callback(index, artboard);
            }
            k += 1;
        }
    }
    pub fn clear_virtual_window(&mut self) {
        for index in &self.window_order {
            if (*index as usize) < self.window_state.len() {
                self.window_state[*index as usize] = 0;
            }
        }
        self.window_order.clear();
        self.window_visible_count = 0;
        self.invalidate_ordered_list_indices_cache();
    }
    pub fn add_to_virtual_window(&mut self, index: i32, visible: bool) {
        let index_usize = index as usize;
        if index_usize >= self.window_state.len() {
            self.window_state
                .resize((index_usize + 1).max(self.list_items.len()), 0);
        }
        self.window_state[index_usize] = if visible { 2 } else { 1 };
        self.window_order.push(index);
        if visible {
            self.window_visible_count += 1;
        }
        self.invalidate_ordered_list_indices_cache();
    }
    pub fn set_virtualizable_cell(&mut self, index: i32, column: i32, row: i32) {
        if let Some(artboard) = self.artboard_instance(index) {
            LayoutComponent::set_virtual_grid_cell_with_host_occurrence(
                &artboard.core_handle(),
                column,
                row,
                self,
            );
        }
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn set_verify_quiet_rows(value: bool) {
        VERIFY_QUIET_ROWS.set(value);
    }

    pub fn num_layout_nodes(&self) -> usize {
        self.list_items.len()
    }

    pub fn item_count(&self) -> i32 {
        self.list_items.len() as i32
    }

    pub fn item(&self, index: i32) -> Option<RuntimeArtboardInstanceHandle> {
        self.artboard_instance(index)
    }

    pub fn transform_component_mut(&mut self) -> Option<&mut TransformComponent> {
        Some(self.transform_mut())
    }

    pub fn transform_component(&self) -> Option<&TransformComponent> {
        Some(self.transform())
    }

    pub fn parent_artboard(&self) -> Option<CoreHandle> {
        self.component().artboard_handle()
    }

    pub fn mark_host_transform_dirty(&mut self) {
        self.transform_mut().mark_transform_dirty();
    }

    pub fn host_component(&self) -> Option<CoreHandle> {
        crate::mechanical_port::source::core::CoreObject::core(self).handle()
    }

    pub fn is_layout_provider(&self) -> bool {
        true
    }

    pub fn type_(&self) -> i32 {
        self.core_type() as i32
    }
}

impl ResettingComponent for ArtboardComponentList {
    fn reset(&mut self) {
        ArtboardComponentList::reset(self);
    }
}

impl LayoutNodeProvider for ArtboardComponentList {
    fn collect_layout_nodes(
        &self,
        out: &mut Vec<crate::source::layout::layout_node_provider::LayoutNodeKey>,
    ) {
        // Nuxie: use the active projection before collecting layout nodes.
        for &index in self.live_move_frame_indices() {
            if let Some(node) = self.layout_node(index) {
                out.push(node);
            }
        }
    }
    fn provider_state(&mut self) -> &mut LayoutNodeProviderState {
        &mut self.provider_state
    }

    fn provider_handle(&self) -> Option<CoreHandle> {
        crate::mechanical_port::source::core::CoreObject::core(self).handle()
    }

    fn owner_handle(&self) -> Option<CoreHandle> {
        self.provider_handle()
    }

    fn layout_bounds(&self) -> Aabb {
        ArtboardComponentList::layout_bounds(self)
    }

    fn layout_bounds_for_node(&self, index: usize) -> Aabb {
        ArtboardComponentList::layout_bounds_for_node(self, index)
    }

    fn sync_style_changes(&mut self) -> bool {
        ArtboardComponentList::sync_style_changes(self)
    }

    fn update_layout_bounds(&mut self, animate: bool) {
        ArtboardComponentList::update_layout_bounds(self, animate);
    }

    fn mark_layout_node_dirty(&mut self, should_force_update_layout_bounds: bool) {
        ArtboardComponentList::mark_layout_node_dirty(self, should_force_update_layout_bounds);
    }

    fn num_layout_nodes(&self) -> usize {
        ArtboardComponentList::num_layout_nodes(self)
    }

    fn cascade_layout_style(
        &mut self,
        interpolation: LayoutStyleInterpolation,
        interpolator: Option<CoreHandle>,
        time: f32,
        direction: LayoutDirection,
    ) -> bool {
        ArtboardComponentList::cascade_layout_style(
            self,
            interpolation,
            interpolator,
            time,
            direction,
        )
    }
}

impl ConstrainableList for ArtboardComponentList {
    fn constrainable_list_state(&mut self) -> &mut ConstrainableListState {
        &mut self.constrainable_list_state
    }

    fn list_transform(&self) -> Mat2D {
        ArtboardComponentList::list_transform(self)
    }

    fn list_composed_translation(&self) -> Vec2D {
        Vec2D::new(self.x(), self.y())
    }

    fn for_each_list_item_transform(&mut self, use_transform: &mut dyn FnMut(&mut Mat2D)) {
        ArtboardComponentList::for_each_list_item_transform(self, use_transform);
    }
}

impl VirtualizingComponent for ArtboardComponentList {
    fn items_version(&self) -> u32 {
        self.items_version()
    }
    fn virtualization_enabled(&self) -> bool {
        self.virtualization_enabled_ref()
    }

    fn item_count(&self) -> i32 {
        ArtboardComponentList::item_count(self)
    }

    fn item(&self, index: i32) -> Option<RuntimeArtboardInstanceHandle> {
        ArtboardComponentList::item(self, index)
    }

    fn size(&self) -> Vec2D {
        ArtboardComponentList::size(self)
    }

    fn item_size(&self, index: i32) -> Vec2D {
        ArtboardComponentList::item_size(self, index)
    }

    fn set_item_size(&mut self, size: Vec2D, index: i32) {
        ArtboardComponentList::set_item_size(self, size, index);
    }

    fn virtualizable_changed(&mut self) {
        ArtboardComponentList::virtualizable_changed(self);
    }

    fn remove_virtualizable(&mut self, index: i32) {
        ArtboardComponentList::remove_virtualizable(self, index);
    }

    fn realized_indices(&self, out: &mut Vec<i32>) {
        ArtboardComponentList::realized_indices(self, out);
    }
    fn clear_virtual_window(&mut self) {
        ArtboardComponentList::clear_virtual_window(self);
    }
    fn add_to_virtual_window(&mut self, index: i32, visible: bool) {
        ArtboardComponentList::add_to_virtual_window(self, index, visible);
    }
    fn set_virtualizable_cell(&mut self, index: i32, column: i32, row: i32) {
        ArtboardComponentList::set_virtualizable_cell(self, index, column, row);
    }

    fn set_virtualizable_position(&mut self, index: i32, position: Vec2D) {
        ArtboardComponentList::set_virtualizable_position(self, index, position);
    }
}

impl ArtboardHost for ArtboardComponentList {
    fn inactive_change_sequence_state(
        &self,
    ) -> crate::mechanical_port::source::artboard_host::InactiveChangeMark {
        self.inactive_change_sequence.clone()
    }
    fn data_bind_path_referencer(
        &self,
    ) -> &crate::mechanical_port::source::data_bind_path_referencer::DataBindPathReferencer {
        &self.data_bind_path_referencer
    }

    fn artboard_count(&self) -> usize {
        ArtboardComponentList::artboard_count(self)
    }

    fn artboard_instance(&self, index: i32) -> Option<RuntimeArtboardInstanceHandle> {
        ArtboardComponentList::artboard_instance(self, index)
    }

    fn internal_data_context(&mut self, data_context: RuntimeDataContextHandle) {
        ArtboardComponentList::internal_data_context(self, data_context);
    }

    fn bind_view_model_instance(
        &mut self,
        view_model_instance: CoreHandle,
        parent: RuntimeDataContextHandle,
    ) {
        ArtboardComponentList::bind_view_model_instance(self, view_model_instance, parent);
    }

    fn clear_data_context(&mut self) {
        ArtboardComponentList::clear_data_context(self);
    }

    fn unbind(&mut self) {
        ArtboardComponentList::unbind(self);
    }

    fn update_data_binds(&mut self) {
        ArtboardComponentList::update_data_binds(self);
    }

    fn hosted_row_woke(&mut self, artboard: &CoreHandle, row: u32) {
        ArtboardComponentList::hosted_row_woke(self, artboard, row);
    }

    fn mark_hosting_layout_dirty(&mut self, artboard_instance: RuntimeArtboardInstanceWeakHandle) {
        if let Some(artboard_instance) = artboard_instance.upgrade() {
            ArtboardComponentList::mark_hosting_layout_dirty(self, &artboard_instance);
        }
    }

    fn parent_artboard(&self) -> Option<CoreHandle> {
        ArtboardComponentList::parent_artboard(self)
    }

    fn hit_test_host(
        &mut self,
        position: &Vec2D,
        skip_on_unclipped: bool,
        artboard: RuntimeArtboardInstanceWeakHandle,
    ) -> bool {
        artboard.upgrade().is_some_and(|artboard| {
            ArtboardComponentList::hit_test_host(self, position, skip_on_unclipped, &artboard)
        })
    }

    fn host_transform_point(
        &self,
        position: &Vec2D,
        artboard: RuntimeArtboardInstanceWeakHandle,
    ) -> Vec2D {
        artboard.upgrade().map_or(*position, |artboard| {
            ArtboardComponentList::host_transform_point(self, position, &artboard)
        })
    }

    fn world_transform_for_artboard(&self, artboard: RuntimeArtboardInstanceWeakHandle) -> Mat2D {
        artboard.upgrade().map_or_else(Mat2D::identity, |artboard| {
            ArtboardComponentList::world_transform_for_artboard(self, &artboard)
        })
    }

    fn mark_host_transform_dirty(&mut self) {
        ArtboardComponentList::mark_host_transform_dirty(self);
    }

    fn is_layout_provider(&self) -> bool {
        true
    }

    fn set_file(&mut self, value: Option<RuntimeFileWeakHandle>) {
        ArtboardComponentList::set_file(self, value);
    }

    fn file(&self) -> Option<RuntimeFileWeakHandle> {
        ArtboardComponentList::file(self)
    }

    fn host_component(&self) -> Option<CoreHandle> {
        ArtboardComponentList::host_component(self)
    }

    fn type_(&self) -> i32 {
        ArtboardComponentList::type_(self)
    }
}

impl ArtboardComponentListBaseCallbacks for ArtboardComponentList {
    fn notify_property_changed(&mut self, property_key: u16) {
        self.component_mut()
            .base
            .base
            .notify_property_changed(property_key);
    }
}

impl std::ops::Deref for ArtboardComponentList {
    type Target = ArtboardComponentListBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for ArtboardComponentList {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

/// Nuxie keyed rows. A list whose record sets `rowArtboardId` takes its rows
/// from a host, which mounts, removes and moves each row by a key of bytes.
/// Each row is a fresh instance, with its machine, of an artboard the list
/// declares: `rowArtboardId` or a `KeyedRowArtboard` child's. The row keeps
/// the artboard it was made from for as long as it lives. It is kept under
/// one bare list item (a list item with no view model instance)
/// that the list makes for the key and never hands out. A removed row is
/// discarded, never pooled. A row's instance and machine live until it is
/// removed, so a moved row keeps all its state.
///
/// The operations apply in the order given. A mounted row is made and hosted
/// at once, so a write into it in the same round lands. The list takes the
/// new order of its rows once per round, in [`Self::commit_keyed_rows_occurrence`],
/// which brings its layout children, membership and focus rows up to date.
impl ArtboardComponentList {
    pub const ROW_ARTBOARD_ID_PROPERTY_KEY: u16 = 60024;

    pub fn row_artboard_id(&self) -> u32 {
        self.row_artboard_id
    }

    pub fn set_row_artboard_id(&mut self, value: u32) {
        self.row_artboard_id = value;
    }

    /// Whether the list's record names an artboard for keyed rows.
    pub fn is_keyed(&self) -> bool {
        self.row_artboard_id != u32::MAX
    }

    pub const IS_PAGE_ROWS_PROPERTY_KEY: u16 = 60026;

    /// The list's `isPageRows`, as its record sets it.
    pub fn is_page_rows(&self) -> bool {
        self.is_page_rows
    }

    pub fn set_is_page_rows(&mut self, value: bool) {
        self.is_page_rows = value;
    }

    /// Whether the list's rows are a page's rows: a keyed list whose record
    /// sets `isPageRows`. The flag on a list that is not keyed counts for
    /// nothing.
    pub fn is_page_row_list(&self) -> bool {
        self.is_keyed() && self.is_page_rows
    }

    /// Add `artboard` to the artboards the list declares for keyed rows, as
    /// a `KeyedRowArtboard` child does.
    pub(crate) fn declare_row_artboard(&mut self, artboard: u32) {
        if !self.declared_row_artboards.contains(&artboard) {
            self.declared_row_artboards.push(artboard);
        }
    }

    /// Whether a keyed list declares `artboard`, an index into the file's
    /// artboards, for its rows: its `rowArtboardId` or a `KeyedRowArtboard`
    /// child's.
    pub fn declares_row_artboard(&self, artboard: u32) -> bool {
        self.is_keyed()
            && (artboard == self.row_artboard_id || self.declared_row_artboards.contains(&artboard))
    }

    /// The file's artboard at `artboard`, as `ArtboardListMapRule.artboardId`
    /// names one.
    fn file_artboard(&self, artboard: u32) -> Option<CoreHandle> {
        let artboards = self.file.as_ref()?.with_file(File::artboards)?;
        artboards.get(artboard as usize).cloned()
    }

    /// The keys of a keyed list's rows, in their current order.
    pub fn row_keys(&self) -> Vec<&[u8]> {
        self.keyed_rows
            .iter()
            .filter_map(|item| self.keyed_row_keys.get(item).map(|key| &**key))
            .collect()
    }

    /// Each keyed row in its current order, a row mounted this round
    /// included: its list item and its artboard, in one pass.
    pub(crate) fn keyed_rows(
        &self,
    ) -> impl Iterator<Item = (&CoreHandle, &RuntimeArtboardInstanceHandle)> {
        self.keyed_rows
            .iter()
            .filter(|item| self.keyed_row_keys.contains_key(item))
            .filter_map(|item| Some((item, self.artboard_instances_map.get(item)?)))
    }

    /// The list item of the keyed row mounted by `key`, a row mounted this
    /// round included. A key removed and mounted again names a new item.
    pub(crate) fn keyed_row_item(&self, key: &[u8]) -> Option<CoreHandle> {
        self.keyed_rows
            .iter()
            .find(|item| {
                self.keyed_row_keys
                    .get(item)
                    .is_some_and(|row| **row == *key)
            })
            .cloned()
    }

    /// The place among the list's laid out rows of the keyed row mounted by
    /// `key`, as a row index names it. None for a key not mounted, or
    /// mounted this round and not yet taken into the list's order.
    pub(crate) fn keyed_row_index(&self, key: &[u8]) -> Option<i32> {
        let item = self.keyed_row_item(key)?;
        let index = self.list_items.iter().position(|row| *row == item)?;
        i32::try_from(index).ok()
    }

    /// The list item and the artboard of the keyed row mounted by `key`.
    pub(crate) fn keyed_row(
        &self,
        key: &[u8],
    ) -> Option<(CoreHandle, RuntimeArtboardInstanceHandle)> {
        let item = self.keyed_row_item(key)?;
        let artboard = self.artboard_instances_map.get(&item).cloned()?;
        Some((item, artboard))
    }

    /// The machine the list plays on the keyed row mounted by `key`, a row
    /// mounted this round included: the row artboard's default machine, or
    /// its first. None for a row whose artboard has no machine. A list that
    /// is not keyed and a key not mounted are refused.
    pub(crate) fn keyed_row_machine(
        &self,
        key: &[u8],
    ) -> Result<Option<RuntimeStateMachineInstanceHandle>, KeyedRowRefusal> {
        if !self.is_keyed() {
            return Err(KeyedRowRefusal::NotKeyed);
        }
        let item = self
            .keyed_row_item(key)
            .ok_or(KeyedRowRefusal::KeyNotFound)?;
        Ok(self.row_state_machine(&item))
    }

    /// The machine the list plays on the row of `item`.
    pub(crate) fn row_state_machine(
        &self,
        item: &CoreHandle,
    ) -> Option<RuntimeStateMachineInstanceHandle> {
        self.state_machines_map.get(item).cloned()
    }

    /// The key the row of `item` was mounted by, when the list is keyed.
    pub(crate) fn key_of_row(&self, item: &CoreHandle) -> Option<&[u8]> {
        self.keyed_row_keys.get(item).map(|key| &**key)
    }

    /// The artboard the list currently holds for `item`: for a keyed list,
    /// the row's instance while its key is mounted, a row mounted this round
    /// included; otherwise the instance at the item's place in the list.
    pub(crate) fn row_instance_for_item(
        &self,
        item: &CoreHandle,
    ) -> Option<RuntimeArtboardInstanceHandle> {
        if self.is_keyed() {
            return self
                .keyed_row_keys
                .contains_key(item)
                .then(|| self.artboard_instances_map.get(item).cloned())
                .flatten();
        }
        (0..self.artboard_count()).find_map(|index| {
            (self.list_item(index as i32).as_ref() == Some(item))
                .then(|| self.artboard_instance(index as i32))
                .flatten()
        })
    }

    /// Mount a row by `key` at the end of a keyed list: a fresh instance of
    /// the declared artboard at `artboard` (an index into the file's
    /// artboards) with its machine, hosted at once. The list takes the new
    /// row into its order when the round commits.
    pub(crate) fn mount_keyed_row_occurrence(
        owner: &CoreHandle,
        key: &[u8],
        artboard: u32,
    ) -> Result<(), KeyedRowRefusal> {
        let source = owner
            .with_downcast::<Self, _>(|list| {
                if !list.is_keyed() {
                    return Err(KeyedRowRefusal::NotKeyed);
                }
                if list.keyed_row_item(key).is_some() {
                    return Err(KeyedRowRefusal::KeyExists);
                }
                if !list.declares_row_artboard(artboard) {
                    return Err(KeyedRowRefusal::NotRowArtboard);
                }
                list.file_artboard(artboard)
                    .ok_or(KeyedRowRefusal::NoRowArtboard)
            })
            .unwrap_or(Err(KeyedRowRefusal::NotKeyed))?;
        let artboard =
            Artboard::nested_instance_from_handle(&source).ok_or(KeyedRowRefusal::NoRowArtboard)?;
        let item = owner
            .insert_sibling(ViewModelInstanceListItem::default())
            .ok_or(KeyedRowRefusal::NotKeyed)?;
        owner.with_downcast_mut::<Self, _>(|list| {
            crate::hosted_scene::membership_changed(list);
            list.artboard_instances_map
                .insert(item.clone(), artboard.clone());
            list.keyed_row_keys.insert(item.clone(), key.into());
            list.keyed_row_sources.insert(item.clone(), source);
            list.keyed_rows.push(item.clone());
            list.keyed_rows_pending = true;
        });
        Self::host_row_occurrence(owner, &artboard, &item);
        let machine = Self::create_state_machine_instance_occurrence(owner, &artboard);
        let advances = owner
            .with_downcast_mut::<Self, _>(|list| {
                if let Some(machine) = &machine {
                    list.state_machines_map
                        .insert(item.clone(), machine.clone());
                }
                list.advances_nested
            })
            .unwrap_or(false);
        if let Some(machine) = machine.filter(|_| advances) {
            machine.with_instance_mut(|machine| {
                if machine.try_change_state() {
                    machine.advance(0.0, false);
                }
            });
        }
        Ok(())
    }

    /// Remove the row mounted by `key`. Its instance and machine are
    /// discarded: at once for a row mounted this round, otherwise when the
    /// round commits, since the list still lays the row out until then.
    pub(crate) fn remove_keyed_row_occurrence(
        owner: &CoreHandle,
        key: &[u8],
    ) -> Result<(), KeyedRowRefusal> {
        let discard_now = owner
            .with_downcast_mut::<Self, _>(|list| {
                if !list.is_keyed() {
                    return Err(KeyedRowRefusal::NotKeyed);
                }
                let item = list
                    .keyed_row_item(key)
                    .ok_or(KeyedRowRefusal::KeyNotFound)?;
                list.keyed_rows.retain(|row| row != &item);
                list.keyed_row_keys.remove(&item);
                list.keyed_rows_pending = true;
                crate::hosted_scene::membership_changed(list);
                if list.list_items.contains(&item) {
                    return Ok(None);
                }
                list.remove_artboard(item.clone());
                list.keyed_row_sources.remove(&item);
                Ok(Some(item))
            })
            .unwrap_or(Err(KeyedRowRefusal::NotKeyed))?;
        if let Some(item) = discard_now {
            item.remove_occurrence();
        }
        Ok(())
    }

    /// Move the row mounted by `key` to `place` among the list's rows, the
    /// others keeping their order. Whether the row's place changed.
    pub(crate) fn move_keyed_row_occurrence(
        owner: &CoreHandle,
        key: &[u8],
        place: usize,
    ) -> Result<bool, KeyedRowRefusal> {
        owner
            .with_downcast_mut::<Self, _>(|list| {
                if !list.is_keyed() {
                    return Err(KeyedRowRefusal::NotKeyed);
                }
                let item = list
                    .keyed_row_item(key)
                    .ok_or(KeyedRowRefusal::KeyNotFound)?;
                if place >= list.keyed_rows.len() {
                    return Err(KeyedRowRefusal::PlaceOutOfRange);
                }
                let from = list
                    .keyed_rows
                    .iter()
                    .position(|row| row == &item)
                    .expect("a keyed row is in the order");
                if from == place {
                    return Ok(false);
                }
                let row = list.keyed_rows.remove(from);
                list.keyed_rows.insert(place, row);
                list.keyed_rows_pending = true;
                Ok(true)
            })
            .unwrap_or(Err(KeyedRowRefusal::NotKeyed))
    }

    /// Take the order a round's keyed row operations left, once: the rows
    /// mounted are kept as made, the rows removed are discarded, and the
    /// list's layout children, membership and focus rows are brought up to
    /// date. Whether the list took a new order.
    pub(crate) fn commit_keyed_rows_occurrence(owner: &CoreHandle) -> bool {
        let order = owner
            .with_downcast_mut::<Self, _>(|list| {
                std::mem::take(&mut list.keyed_rows_pending).then(|| list.keyed_rows.clone())
            })
            .flatten();
        let Some(order) = order else {
            return false;
        };
        Self::apply_list_occurrence(owner, &order);
        true
    }
}
