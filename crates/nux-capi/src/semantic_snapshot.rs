//! Owned, bounded captures of the runtime's occurrence-local semantic tree.

use super::player_driver::read_scene_object;
use super::*;
#[cfg(feature = "legacy-runtime")]
use nuxie::page_player::scene_object_handle;
#[cfg(feature = "legacy-runtime")]
use nuxie::runtime::semantic::{
    semantic_data::SemanticData,
    semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
    semantic_node::{SemanticNode, SemanticNodeRef},
    semantic_reveal::semantic_reveal,
    semantic_scroll_regions::{ScrollRegion, ScrollRegions, ScrollRegionsError},
    semantic_snapshot::SemanticsDiffNode,
    semantic_state::SemanticState,
};

#[cfg(not(feature = "legacy-runtime"))]
#[derive(Clone, Debug)]
struct SemanticsDiffNode {
    id: u32,
    role: u32,
    parent_id: i32,
    sibling_index: u32,
    state_flags: u32,
    trait_flags: u32,
    heading_level: u32,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    label: String,
    hint: String,
    value: String,
}

#[cfg(not(feature = "legacy-runtime"))]
#[derive(Clone, Copy, Debug, Default)]
struct ScrollBounds {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

#[cfg(not(feature = "legacy-runtime"))]
#[derive(Clone, Copy, Debug, Default)]
struct ScrollRegion {
    bounds: ScrollBounds,
    can_scroll: u32,
    parent: i32,
    scroll_x: f32,
    scroll_y: f32,
    range_x: f32,
    range_y: f32,
}

#[cfg(not(feature = "legacy-runtime"))]
const SEMANTIC_STATE_OBSCURED: u32 = 1 << 7;

const MAX_NODES: usize = 16_384;
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Property used by either supported editable endpoint, not by a display run.
#[cfg(feature = "legacy-runtime")]
fn editable_string_key(object: &nuxie::runtime::core::CoreHandle) -> Option<i32> {
    use nuxie::runtime::{
        core::CoreType,
        custom_property_string::CustomPropertyString,
        generated::{
            custom_property_string_base::CustomPropertyStringBase,
            text::text_input_base::TextInputBase,
        },
        text::text_input::TextInput,
    };
    if object.is_type_of(TextInput::TYPE_KEY) {
        Some(i32::from(TextInputBase::TEXT_PROPERTY_KEY))
    } else if object.is_type_of(CustomPropertyString::TYPE_KEY) {
        Some(i32::from(
            CustomPropertyStringBase::PROPERTY_VALUE_PROPERTY_KEY,
        ))
    } else {
        None
    }
}

#[cfg(feature = "legacy-runtime")]
fn is_within_field(
    input: &nuxie::runtime::core::CoreHandle,
    field: &nuxie::runtime::core::CoreHandle,
) -> bool {
    let mut current = Some(input.clone());
    let mut visited = std::collections::HashSet::new();
    while let Some(object) = current {
        if object.identity_key() == field.identity_key() {
            return true;
        }
        if !visited.insert(object.identity_key()) || visited.len() > MAX_NODES {
            return false;
        }
        current = object
            .with(|object| {
                object
                    .as_component()
                    .and_then(|component| component.parent_handle())
            })
            .flatten();
    }
    false
}

/// Resolve an editable value in the field's own occurrence.
/// The caller must first validate its presented snapshot and field node id.
#[cfg(feature = "legacy-runtime")]
fn field_string_property(
    node: &SemanticNodeRef,
    name: &str,
) -> Result<nuxie::runtime::core::CoreHandle, NuxStatus> {
    use nuxie::runtime::{artboard::Artboard, core::CoreType, text::text_input::TextInput};
    if name.is_empty() {
        return Err(NuxStatus::InvalidArgument);
    }
    if name.len() > 4096 {
        return Err(NuxStatus::LimitExceeded);
    }
    // An explicit execution read is not action dispatch. The caller validated
    // the presented occurrence; a rendered clip must not hide its native draft.
    let data = field_data(node)?;
    if !data
        .with_downcast::<SemanticData, _>(|data| data.base.role() == NUX_SEMANTIC_ROLE_TEXT_FIELD)
        .unwrap_or(false)
    {
        return Err(NuxStatus::NotFound);
    }
    let owner = node
        .borrow()
        .core_owner
        .clone()
        .ok_or(NuxStatus::NotFound)?;
    let artboard = owner
        .with(|owner| {
            owner
                .as_component()
                .and_then(|component| component.artboard_handle())
        })
        .flatten()
        .ok_or(NuxStatus::NotFound)?;
    let matches = artboard
        .with_downcast::<Artboard, _>(|artboard| {
            artboard
                .objects()
                .iter()
                .flatten()
                .filter(|object| {
                    editable_string_key(object).is_some()
                        && (!object.is_type_of(TextInput::TYPE_KEY)
                            || is_within_field(object, &owner))
                        && object
                            .with(|object| {
                                object
                                    .as_component()
                                    .is_some_and(|component| component.name() == name)
                            })
                            .unwrap_or(false)
                })
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
        })
        .ok_or(NuxStatus::NotFound)?;
    match matches.as_slice() {
        [property] => Ok(property.clone()),
        [] => Err(NuxStatus::NotFound),
        _ => Err(NuxStatus::InvalidArgument),
    }
}

#[cfg(feature = "legacy-runtime")]
fn field_data(node: &SemanticNodeRef) -> Result<nuxie::runtime::core::CoreHandle, NuxStatus> {
    let manager = node.borrow().manager().ok_or(NuxStatus::NotFound)?;
    let mut current = Some(node.clone());
    let mut seen = std::collections::HashSet::new();
    while let Some(ancestor) = current {
        if !seen.insert(Rc::as_ptr(&ancestor)) || seen.len() > MAX_NODES {
            return Err(NuxStatus::NotFound);
        }
        let ancestor = ancestor.borrow();
        if ancestor.state_flags & (SemanticState::HIDDEN.0 | SemanticState::DISABLED.0) != 0
            || !ancestor
                .manager()
                .is_some_and(|owner| owner.ptr_eq(&manager))
        {
            return Err(NuxStatus::NotFound);
        }
        current = ancestor.parent();
    }
    node.borrow()
        .semantic_data
        .clone()
        .ok_or(NuxStatus::NotFound)
}

#[cfg(feature = "legacy-runtime")]
fn eligible_data(node: &SemanticNodeRef) -> Result<nuxie::runtime::core::CoreHandle, NuxStatus> {
    if !SemanticNode::is_action_eligible(node) {
        return Err(NuxStatus::NotFound);
    }
    node.borrow()
        .semantic_data
        .clone()
        .ok_or(NuxStatus::NotFound)
}

#[cfg(feature = "legacy-runtime")]
pub(super) unsafe fn with_presented_field_property(
    player: *const NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    node_id: u32,
    name: NuxStringView,
    writable: bool,
    use_property: impl FnOnce(&ArtboardOccurrence, &nuxie::runtime::core::CoreHandle) -> NuxStatus,
) -> NuxStatus {
    if name.len > 4096 {
        return NuxStatus::LimitExceeded;
    }
    let name = match with_utf8_view(name, str::to_owned) {
        Ok(name) => name,
        Err(status) => return status,
    };
    let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
    if validity != NuxStatus::Ok {
        return validity;
    }
    let _player = enter_status_handle!(player, HandleKind::Player);
    let _snapshot = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
    let player = unsafe { &*player };
    let snapshot = unsafe { &*snapshot };
    let _occurrence = match enter_occurrence(&player.artboard) {
        Ok(guard) => guard,
        Err(status) => return status,
    };
    if !snapshot
        .nodes
        .iter()
        .any(|node| node.id == node_id && node.role == NUX_SEMANTIC_ROLE_TEXT_FIELD)
    {
        return NuxStatus::NotFound;
    }
    let Ok(artboard_cell) = player.artboard.legacy_instance() else {
        return NuxStatus::NotFound;
    };
    let artboard = artboard_cell.borrow().native_handle();
    let Some(manager) = artboard.with_artboard(|artboard| artboard.semantic_manager()) else {
        return NuxStatus::NotFound;
    };
    let node = manager.with_semantic_manager(|manager| {
        if manager.version() != snapshot.tree_version {
            return Err(NuxStatus::HandleMismatch);
        }
        manager.node_by_id(node_id).ok_or(NuxStatus::NotFound)
    });
    let property = match node.and_then(|node| {
        if writable {
            eligible_data(&node)?;
            if node.borrow().state_flags & SemanticState::READ_ONLY.0 != 0 {
                return Err(NuxStatus::NotFound);
            }
        }
        field_string_property(&node, &name)
    }) {
        Ok(property) => property,
        Err(status) => return status,
    };
    use_property(&player.artboard, &property)
}

/// Acquire the presented field's existing ViewModel, without cloning its state.
/// Missing ownership fails rather than using root. This read does not invalidate
/// the capture. The caller must free the handle with nux_view_model_instance_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_field_view_model_instance(
    player: *const NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    node_id: u32,
    name: NuxStringView,
    out_instance: *mut *mut NuxViewModelInstance,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if out_instance.is_null() {
            return NuxStatus::NullArgument;
        }
        unsafe { *out_instance = ptr::null_mut() };
        #[cfg(feature = "legacy-runtime")]
        {
            unsafe {
                with_presented_field_property(
                    player,
                    snapshot,
                    node_id,
                    name,
                    false,
                    |occurrence, property| {
                        use nuxie::runtime::{
                            artboard::Artboard, data_bind::data_context::DataContext,
                        };
                        let owner = property
                            .with(|property| {
                                property
                                    .as_component()
                                    .and_then(|component| component.artboard_handle())
                            })
                            .flatten()
                            .and_then(|artboard| {
                                artboard
                                    .with_downcast::<Artboard, _>(|artboard| {
                                        artboard.data_context().and_then(|context| {
                                            context
                                                .with_context(DataContext::main_view_model_instance)
                                        })
                                    })
                                    .flatten()
                            });
                        let Some(owner) = owner else {
                            return NuxStatus::NotFound;
                        };
                        let Ok(artboard_cell) = occurrence.legacy_instance() else {
                            return NuxStatus::NotFound;
                        };
                        let file = artboard_cell.borrow().native_file();
                        let Some(owner) =
                            RuntimeOwnedViewModelInstance::from_native(file.clone(), owner)
                        else {
                            return NuxStatus::NotFound;
                        };
                        let player = &*player;
                        let handle = Box::into_raw(Box::new(NuxViewModelInstance {
                            schema_index: owner.view_model_index(),
                            identity: owner.instance_identity(),
                            instance: RuntimeOwnedViewModelHandle::new(owner),
                            file,
                            view_model_catalog: Arc::clone(&player.view_model_catalog),
                            owner_thread: player.owner_thread,
                            file_provenance: Arc::clone(&player.file_provenance),
                            binding_provenance: Some(Arc::clone(&player.provenance)),
                            provenance: Arc::new(()),
                        }));
                        register_handle(handle, HandleKind::ViewModel, player.owner_thread);
                        *out_instance = handle;
                        NuxStatus::Ok
                    },
                )
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            let _ = (node_id, name);
            let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
            if validity != NuxStatus::Ok {
                validity
            } else {
                NuxStatus::NotFound
            }
        }
    })
}

/// Copy the native draft UTF-8 text without a terminator. `name` is the exact
/// native TextInput component name supplied by the release table; `node_id`
/// identifies its TextField in the validated presented snapshot. Resolve only
/// in that field's current occurrence and within its owner subtree. Secure text
/// is returned only through this explicit buffer, never semantic/diagnostic
/// capture. This read does not focus, edit, advance, present or invalidate the
/// snapshot, and does not require action-dispatch clipping eligibility.
/// A null buffer with zero capacity queries the required byte count.
/// Insufficient capacity returns LIMIT_EXCEEDED without copying partial text.
/// Hidden/disabled fields or ancestors and absent targets return NOT_FOUND;
/// stale/foreign snapshots return HANDLE_MISMATCH; ambiguous names return
/// INVALID_ARGUMENT. Existing editable-property compatibility is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_field_string_copy(
    player: *const NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    node_id: u32,
    name: NuxStringView,
    buffer: *mut u8,
    capacity: usize,
    out_length: *mut usize,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if out_length.is_null() || (buffer.is_null() && capacity != 0) {
            return NuxStatus::NullArgument;
        }
        unsafe {
            *out_length = 0;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            unsafe {
                with_presented_field_property(
                    player,
                    snapshot,
                    node_id,
                    name,
                    false,
                    |_, property| {
                        use nuxie::runtime::generated::core_registry::CoreRegistry;
                        let Some(key) = editable_string_key(property) else {
                            return NuxStatus::NotFound;
                        };
                        let Some(value) = CoreRegistry::get_string_handle(property, key) else {
                            return NuxStatus::NotFound;
                        };
                        if value.len() > 1024 * 1024 {
                            return NuxStatus::LimitExceeded;
                        }
                        *out_length = value.len();
                        if buffer.is_null() && capacity == 0 {
                            return NuxStatus::Ok;
                        }
                        if capacity < value.len() {
                            return NuxStatus::LimitExceeded;
                        }
                        if !value.is_empty() {
                            ptr::copy_nonoverlapping(value.as_ptr(), buffer, value.len());
                        }
                        NuxStatus::Ok
                    },
                )
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            let _ = (node_id, name);
            let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
            if validity != NuxStatus::Ok {
                validity
            } else {
                NuxStatus::NotFound
            }
        }
    })
}

/// Edit a presented field's value through its native callback.
/// A changed value invalidates the capture; step/present before another edit.
/// Native bindings perform reverse conversion on their normal settlement path.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_field_string_set(
    player: *mut NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    node_id: u32,
    name: NuxStringView,
    value: NuxStringView,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if value.len > 1024 * 1024 {
            return NuxStatus::LimitExceeded;
        }
        let value = match with_utf8_view(value, str::to_owned) {
            Ok(value) => value,
            Err(status) => return status,
        };
        #[cfg(feature = "legacy-runtime")]
        {
            unsafe {
                with_presented_field_property(
                    player,
                    snapshot,
                    node_id,
                    name,
                    true,
                    |occurrence, property| {
                        use nuxie::runtime::generated::core_registry::CoreRegistry;
                        let Some(key) = editable_string_key(property) else {
                            return NuxStatus::NotFound;
                        };
                        let Some(before) = CoreRegistry::get_string_handle(property, key) else {
                            return NuxStatus::NotFound;
                        };
                        if before == value {
                            return NuxStatus::Ok;
                        }
                        if let Err(status) = occurrence.invalidate_render() {
                            return status;
                        }
                        if CoreRegistry::set_string_handle(property, key, value) {
                            NuxStatus::Ok
                        } else {
                            NuxStatus::RuntimeError
                        }
                    },
                )
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            let _ = (node_id, name, value);
            let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
            if validity != NuxStatus::Ok {
                validity
            } else {
                NuxStatus::NotFound
            }
        }
    })
}

/// Immutable capture. Text views remain valid until this handle is freed.
/// Like other runtime handles, all access is restricted to the creator thread.
pub struct NuxSemanticSnapshot {
    occurrence: std::rc::Weak<ArtboardOccurrence>,
    render_revision: u64,
    tree_version: u64,
    nodes: Vec<SemanticsDiffNode>,
    actions: Vec<u32>,
    /// Each node's scroll region, beside `nodes`.
    node_regions: Vec<i32>,
    /// At most `MAX_SCROLL_REGIONS`.
    regions: Vec<ScrollRegion>,
    /// Each region's scroll constraint, beside `regions`, so at most
    /// `MAX_SCROLL_REGIONS` too.
    #[cfg(feature = "legacy-runtime")]
    region_constraints: Vec<nuxie::runtime::core::CoreHandle>,
    /// nux-engine scroll region handles parallel to `regions` for `EngineOccurrence`.
    engine_scroll_ids: Vec<nuxie::engine::ScrollId>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NuxSemanticSnapshotInfo {
    pub struct_size: u32,
    pub render_revision: u64,
    pub tree_version: u64,
    pub node_count: usize,
    /// How many scroll regions nux_semantic_snapshot_scroll_region reads.
    pub scroll_region_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NuxSemanticNodeView {
    pub struct_size: u32,
    pub id: u32,
    pub parent_id: i32,
    pub sibling_index: u32,
    pub role: u32,
    pub state_flags: u32,
    pub trait_flags: u32,
    pub heading_level: u32,
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
    pub label: NuxStringView,
    pub value: NuxStringView,
    pub hint: NuxStringView,
    /// Bit 0: tap; bit 1: increase; bit 2: decrease. Zero for ineligible nodes.
    pub actions: u32,
    /// The innermost scroll region whose viewport clips this node, as an
    /// index for nux_semantic_snapshot_scroll_region, or -1. A node clipped
    /// away has no actions, so a node with a region and no actions may be
    /// one scrolled out of view.
    pub scroll_region: i32,
}

/// One scroll viewport on screen in a capture.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NuxScrollRegionView {
    pub struct_size: u32,
    /// Its index in this capture.
    pub id: u32,
    /// The viewport's padding box in the space node bounds are in, not
    /// clipped by the regions around it.
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
    /// Bit 0: it can scroll toward its top, showing content above; bit 1:
    /// toward its bottom; bit 2: toward its left; bit 3: toward its right.
    /// Each is the scroller's own clamp test for a one point move, so it
    /// agrees with what a drag would do. Directions are on screen, also in
    /// a right-to-left scroller.
    pub can_scroll: u32,
    /// The region this one is inside, always an earlier index, or -1.
    pub parent: i32,
    /// How far its content has moved from its start on each axis, at or
    /// above 0, and the most it can move, in the scroller's own points
    /// (the space a move by nux_player_scroll_region_by is in; it is the
    /// box's space unless a host scales or turns the scroller). While a
    /// move settles, the scroll is where it is going, not where it is
    /// drawn. Zero on an axis the region does not scroll; a looping axis
    /// has an infinite range. A runtime older than these fields leaves
    /// them alone and returns a struct_size of 32.
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub range_x: f32,
    pub range_y: f32,
}

pub const NUX_SEMANTIC_SNAPSHOT_INFO_MIN_SIZE: usize =
    std::mem::offset_of!(NuxSemanticSnapshotInfo, node_count) + std::mem::size_of::<usize>();
pub const NUX_SEMANTIC_NODE_VIEW_MIN_SIZE: usize =
    std::mem::offset_of!(NuxSemanticNodeView, actions) + std::mem::size_of::<u32>();
pub const NUX_SCROLL_REGION_VIEW_MIN_SIZE: usize =
    std::mem::offset_of!(NuxScrollRegionView, parent) + std::mem::size_of::<i32>();

fn copy_nodes(nodes: &[SemanticsDiffNode]) -> Result<Vec<SemanticsDiffNode>, NuxStatus> {
    if nodes.len() > MAX_NODES {
        return Err(NuxStatus::LimitExceeded);
    }
    let mut bytes = 0usize;
    for node in nodes {
        for len in [node.label.len(), node.value.len(), node.hint.len()] {
            bytes = bytes.checked_add(len).ok_or(NuxStatus::LimitExceeded)?;
            if bytes > MAX_TEXT_BYTES {
                return Err(NuxStatus::LimitExceeded);
            }
        }
    }
    Ok(nodes
        .iter()
        .map(|node| SemanticsDiffNode {
            id: node.id,
            role: node.role,
            parent_id: node.parent_id,
            sibling_index: node.sibling_index,
            state_flags: node.state_flags,
            trait_flags: node.trait_flags,
            heading_level: node.heading_level,
            min_x: node.min_x,
            min_y: node.min_y,
            max_x: node.max_x,
            max_y: node.max_y,
            label: node.label.clone(),
            hint: node.hint.clone(),
            value: if node.state_flags & {
                #[cfg(feature = "legacy-runtime")]
                {
                    SemanticState::OBSCURED.0
                }
                #[cfg(not(feature = "legacy-runtime"))]
                {
                    SEMANTIC_STATE_OBSCURED
                }
            } != 0
            {
                String::new()
            } else {
                node.value.clone()
            },
        })
        .collect())
}

/// Enable semantic tracking for the player's shared artboard occurrence.
/// Call before advancing/presenting. Static, animation, and state-machine
/// players sharing this occurrence observe the same tree.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_enable_semantics(player: *mut NuxPlayer) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _call = enter_status_handle!(player, HandleKind::Player);
        let player = unsafe { &*player };
        let _occurrence = match enter_occurrence(&player.artboard) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        if let Some(engine_cell) = player.artboard.engine.as_ref() {
            let Ok(mut engine) = engine_cell.try_borrow_mut() else {
                return NuxStatus::ReentrantCall;
            };
            engine.semantics_enabled = true;
            return NuxStatus::Ok;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let Ok(artboard_cell) = player.artboard.legacy_instance() else {
                return NuxStatus::RuntimeError;
            };
            let artboard = artboard_cell.borrow().native_handle();
            if artboard.with_artboard(|artboard| artboard.semantic_manager().is_none()) {
                artboard.build_semantic_tree(
                    Some(RuntimeSemanticManagerHandle::new(SemanticManager::new())),
                    None,
                );
            }
            NuxStatus::Ok
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            NuxStatus::RuntimeError
        }
    })
}

/// Capture only the current acknowledged presentation. Returns HANDLE_MISMATCH
/// for an unpresented revision and NOT_FOUND until semantics are enabled.
/// At most 16,384 nodes, 4 MiB of source UTF-8 text and 256 scroll regions
/// are accepted; larger trees fail as a whole with LIMIT_EXCEEDED, as do
/// clips past the geometry budget, a scroll region's as a node's. Obscured
/// values are omitted. A scroll region is a scroller that a drag sent
/// through this player would reach, nested artboards and list rows
/// included, listed in tree order. Only a state-machine player sends its
/// pointers on, so a static or linear-animation player's capture has no
/// regions and cannot fail on them. Regions describe this player's
/// pointers, though the capture is valid for every player sharing the
/// occurrence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_semantic_snapshot(
    player: *const NuxPlayer,
    out_snapshot: *mut *mut NuxSemanticSnapshot,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if out_snapshot.is_null() {
            return NuxStatus::NullArgument;
        }
        unsafe { *out_snapshot = ptr::null_mut() };
        let _call = enter_status_handle!(player, HandleKind::Player);
        let player = unsafe { &*player };
        let _occurrence = match enter_occurrence(&player.artboard) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        if let Err(status) = player
            .artboard
            .refresh_renderer_domain_invalidation()
            .and_then(|()| player.artboard.refresh_bound_view_model_invalidation())
        {
            player.artboard.poisoned.set(true);
            return status;
        }
        let revision = player.artboard.render_revision.get();
        if revision == 0 || revision != player.artboard.presented_render_revision.get() {
            return NuxStatus::HandleMismatch;
        }
        if let Some(engine_cell) = player.artboard.engine.as_ref() {
            let Ok(engine) = engine_cell.try_borrow() else {
                return NuxStatus::ReentrantCall;
            };
            if !engine.semantics_enabled {
                return NuxStatus::NotFound;
            }
            let engine_nodes = engine.player.semantic_snapshot();
            let lists_regions = match takes_pointers(player) {
                Ok(takes) => takes,
                Err(status) => return status,
            };
            let engine_regions = if lists_regions {
                let collected = engine.player.scene.scroll_regions();
                if collected.len() > 256 {
                    return NuxStatus::LimitExceeded;
                }
                collected
            } else {
                Vec::new()
            };
            let node_regions: Vec<i32> = engine_nodes
                .iter()
                .map(|n| {
                    engine
                        .player
                        .scene
                        .node_scroll_region(n.node, &engine_regions)
                })
                .collect();
            let actions: Vec<u32> = engine_nodes.iter().map(|n| n.actions).collect();
            let raw_nodes: Vec<SemanticsDiffNode> = engine_nodes
                .into_iter()
                .map(|n| SemanticsDiffNode {
                    id: n.semantic_id,
                    role: n.role,
                    parent_id: n.parent_id as i32,
                    sibling_index: n.sibling_index,
                    state_flags: n.state_flags,
                    trait_flags: n.trait_flags,
                    heading_level: n.heading_level,
                    min_x: n.bounds.min_x,
                    min_y: n.bounds.min_y,
                    max_x: n.bounds.max_x,
                    max_y: n.bounds.max_y,
                    label: n.label,
                    hint: n.hint,
                    value: n.value,
                })
                .collect();
            let nodes = match copy_nodes(&raw_nodes) {
                Ok(nodes) => nodes,
                Err(status) => return status,
            };
            let engine_scroll_ids: Vec<nuxie::engine::ScrollId> =
                engine_regions.iter().map(|r| r.scroll_id).collect();
            let regions: Vec<ScrollRegion> = engine_regions
                .into_iter()
                .map(|r| ScrollRegion {
                    #[cfg(feature = "legacy-runtime")]
                    bounds: nuxie::runtime::semantic::semantic_snapshot::Bounds {
                        min_x: r.bounds.min_x,
                        min_y: r.bounds.min_y,
                        max_x: r.bounds.max_x,
                        max_y: r.bounds.max_y,
                    },
                    #[cfg(not(feature = "legacy-runtime"))]
                    bounds: ScrollBounds {
                        min_x: r.bounds.min_x,
                        min_y: r.bounds.min_y,
                        max_x: r.bounds.max_x,
                        max_y: r.bounds.max_y,
                    },
                    can_scroll: r.can_scroll,
                    parent: r.parent,
                    scroll_x: r.scroll_x,
                    scroll_y: r.scroll_y,
                    range_x: r.range_x,
                    range_y: r.range_y,
                })
                .collect();
            let snapshot = Box::into_raw(Box::new(NuxSemanticSnapshot {
                occurrence: Rc::downgrade(&player.artboard),
                render_revision: revision,
                tree_version: engine.semantic_version,
                nodes,
                actions,
                node_regions,
                regions,
                #[cfg(feature = "legacy-runtime")]
                region_constraints: Vec::new(),
                engine_scroll_ids,
            }));
            register_handle(snapshot, HandleKind::SemanticSnapshot, player.owner_thread);
            unsafe { *out_snapshot = snapshot };
            return NuxStatus::Ok;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let Ok(artboard_cell) = player.artboard.legacy_instance() else {
                return NuxStatus::RuntimeError;
            };
            let artboard = artboard_cell.borrow().native_handle();
            let Some(manager) = artboard.with_artboard(|artboard| artboard.semantic_manager())
            else {
                return NuxStatus::NotFound;
            };
            use nuxie::runtime::semantic::semantic_provider::{
                SemanticGeometryError, validate_semantic_geometry,
            };
            if let Err(error) = validate_semantic_geometry(&artboard.core_handle()) {
                return match error {
                    SemanticGeometryError::LimitExceeded => NuxStatus::LimitExceeded,
                    SemanticGeometryError::InvalidPath => NuxStatus::RuntimeError,
                };
            }
            let captured = manager.with_semantic_manager_mut(|manager| {
                let nodes = copy_nodes(manager.snapshot())?;
                Ok::<_, NuxStatus>((nodes, manager.version()))
            });
            let (nodes, tree_version) = match captured {
                Ok(captured) => captured,
                Err(status) => return status,
            };
            let actions = nodes
                .iter()
                .map(|node| {
                    let Some(node) =
                        manager.with_semantic_manager(|manager| manager.node_by_id(node.id))
                    else {
                        return 0;
                    };
                    let Ok(data) = eligible_data(&node) else {
                        return 0;
                    };
                    data.with_downcast::<SemanticData, _>(|data| {
                        (0..3)
                            .filter(|action| data.supports_semantic_action(*action))
                            .fold(0u32, |mask, action| mask | (1 << action))
                    })
                    .unwrap_or(0)
                })
                .collect();
            let lists_regions = match takes_pointers(player) {
                Ok(takes) => takes,
                Err(status) => return status,
            };
            let regions = if lists_regions {
                // Past the region limit, or a viewport's clips past the geometry
                // budget: the capture fails as a node's geometry fails it above.
                match ScrollRegions::collect(&artboard.core_handle()) {
                    Ok(regions) => regions,
                    Err(
                        ScrollRegionsError::TooMany
                        | ScrollRegionsError::Geometry(SemanticGeometryError::LimitExceeded),
                    ) => return NuxStatus::LimitExceeded,
                    Err(ScrollRegionsError::Geometry(SemanticGeometryError::InvalidPath)) => {
                        return NuxStatus::RuntimeError;
                    }
                }
            } else {
                ScrollRegions::default()
            };
            let node_regions = nodes
                .iter()
                .map(|node| {
                    let owner = manager
                        .with_semantic_manager(|manager| manager.node_by_id(node.id))
                        .and_then(|node| {
                            let node = node.borrow();
                            node.core_owner
                                .clone()
                                .or_else(|| node.boundary_artboard.clone())
                        });
                    owner.map_or(-1, |owner| regions.region_of(&owner))
                })
                .collect();
            let snapshot = Box::into_raw(Box::new(NuxSemanticSnapshot {
                occurrence: Rc::downgrade(&player.artboard),
                render_revision: revision,
                tree_version,
                nodes,
                actions,
                node_regions,
                regions: regions.regions().to_vec(),
                region_constraints: regions.constraints().to_vec(),
                engine_scroll_ids: Vec::new(),
            }));
            register_handle(snapshot, HandleKind::SemanticSnapshot, player.owner_thread);
            unsafe { *out_snapshot = snapshot };
            NuxStatus::Ok
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            NuxStatus::RuntimeError
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_semantic_snapshot_free(
    snapshot: *mut NuxSemanticSnapshot,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if snapshot.is_null() {
            return NuxStatus::Ok;
        }
        if let Err(status) = remove_handle(snapshot, HandleKind::SemanticSnapshot) {
            return status;
        }
        unsafe { drop(Box::from_raw(snapshot)) };
        NuxStatus::Ok
    })
}

/// Check that this capture still names this player's current presented
/// occurrence. A readable snapshot may outlive its player, but cannot then
/// authorize interaction or publication on a replacement occurrence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_validate_semantic_snapshot(
    player: *const NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _player = enter_status_handle!(player, HandleKind::Player);
        let _snapshot = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
        let player = unsafe { &*player };
        let snapshot = unsafe { &*snapshot };
        let _occurrence = match enter_occurrence(&player.artboard) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        if let Err(status) = player
            .artboard
            .refresh_renderer_domain_invalidation()
            .and_then(|()| player.artboard.refresh_bound_view_model_invalidation())
        {
            player.artboard.poisoned.set(true);
            return status;
        }
        if !snapshot
            .occurrence
            .upgrade()
            .is_some_and(|occurrence| Rc::ptr_eq(&occurrence, &player.artboard))
            || snapshot.render_revision != player.artboard.render_revision.get()
            || snapshot.render_revision != player.artboard.presented_render_revision.get()
        {
            return NuxStatus::HandleMismatch;
        }
        NuxStatus::Ok
    })
}

/// The semantic node `object` owns in this capture: the node its first
/// SemanticData child makes, found from the object alone, never by label,
/// geometry or an ancestor. `object` is a scene object, as
/// `nux_player_island_frames` reads a box, so a host gives the platform
/// view it places over a box that box's place in the one reading order.
/// Any role is answered; the capture carries the node's role.
/// Checked in order: a NULL `out_node_id`, then `object`, which answers as
/// the island read's boxes do (NULL_ARGUMENT, INVALID_STRUCT_SIZE, and
/// INVALID_ARGUMENT for an `object_kind` this runtime does not know), then
/// `player` and `snapshot`. Stale captures return HANDLE_MISMATCH: the
/// capture must name this player's current presentation, as
/// `nux_player_validate_semantic_snapshot` checks. NOT_FOUND when `object`
/// names nothing, has no SemanticData child, or its node is not in the
/// capture, as a hidden node or one under something collapsed is not.
/// `*out_node_id` is 0 unless the call returns OK. Changes nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_semantic_node_for_object(
    player: *const NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    object: *const NuxSceneObject,
    out_node_id: *mut u32,
) -> NuxStatus {
    #[cfg(feature = "legacy-runtime")]
    use nuxie::runtime::core::CoreType;
    ffi_guard(NuxStatus::RuntimeError, || {
        if out_node_id.is_null() {
            return NuxStatus::NullArgument;
        }
        unsafe { *out_node_id = 0 };
        let object = match unsafe { read_scene_object(object) } {
            Ok(object) => object,
            Err(status) => return status,
        };
        let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
        if validity != NuxStatus::Ok {
            return validity;
        }
        let _player = enter_status_handle!(player, HandleKind::Player);
        let _snapshot = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
        let player = unsafe { &*player };
        let snapshot = unsafe { &*snapshot };
        let _occurrence = match enter_occurrence(&player.artboard) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        if let Some(engine_cell) = player.artboard.engine.as_ref() {
            let Ok(engine) = engine_cell.try_borrow() else {
                return NuxStatus::ReentrantCall;
            };
            if engine.semantic_version != snapshot.tree_version {
                return NuxStatus::HandleMismatch;
            }
            let Some(obj_ref) = super::engine_backend::scene_object_to_engine_ref(&object) else {
                return NuxStatus::NotFound;
            };
            let Some(id) = engine.player.scene.semantic_id_for_object(obj_ref) else {
                return NuxStatus::NotFound;
            };
            if id == 0 || !snapshot.nodes.iter().any(|node| node.id == id) {
                return NuxStatus::NotFound;
            }
            unsafe { *out_node_id = id };
            return NuxStatus::Ok;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let Ok(artboard_cell) = player.artboard.legacy_instance() else {
                return NuxStatus::NotFound;
            };
            let artboard = artboard_cell.borrow();
            let Ok(owner) = scene_object_handle(&artboard, &object) else {
                return NuxStatus::NotFound;
            };
            // An object's own node is its first SemanticData child's, as a
            // nested artboard finds the node it hangs under.
            let Some(data) = owner
                .with(|owner| {
                    owner.as_node().and_then(|node| {
                        node.children()
                            .iter()
                            .find(|child| child.is_type_of(SemanticData::TYPE_KEY))
                            .cloned()
                    })
                })
                .flatten()
            else {
                return NuxStatus::NotFound;
            };
            // Read, not made: a record with no node yet has none to pair.
            let id = data
                .with_downcast::<SemanticData, _>(SemanticData::semantic_id)
                .unwrap_or(0);
            let Some(manager) = artboard
                .native_handle()
                .with_artboard(|artboard| artboard.semantic_manager())
            else {
                return NuxStatus::NotFound;
            };
            let found = manager.with_semantic_manager(|manager| {
                // The validation above checks the render revision, not the tree.
                if manager.version() != snapshot.tree_version {
                    return Err(NuxStatus::HandleMismatch);
                }
                Ok(id != 0
                    && snapshot.nodes.iter().any(|node| node.id == id)
                    && manager.node_by_id(id).is_some_and(|node| {
                        node.borrow()
                            .semantic_data
                            .as_ref()
                            .is_some_and(|owned| owned.identity_key() == data.identity_key())
                    }))
            });
            match found {
                Err(status) => status,
                Ok(false) => NuxStatus::NotFound,
                Ok(true) => {
                    unsafe { *out_node_id = id };
                    NuxStatus::Ok
                }
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            NuxStatus::NotFound
        }
    })
}

/// Associate an exact-name root text run with its presented semantic text-field node.
/// The lookup uses the same root scope as text mutation and the native text owner
/// or its enclosing field ancestors, never labels or geometry.
/// Missing/non-field/hidden nodes return NOT_FOUND; ambiguous names or owners return
/// INVALID_ARGUMENT. Stale captures return HANDLE_MISMATCH. No text value is read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_semantic_node_for_text_run(
    player: *const NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    name: NuxStringView,
    out_node_id: *mut u32,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if out_node_id.is_null() {
            return NuxStatus::NullArgument;
        }
        unsafe { *out_node_id = 0 };
        if name.len > 4096 {
            return NuxStatus::LimitExceeded;
        }
        let name = match with_utf8_view(name, str::to_owned) {
            Ok(name) if !name.is_empty() => name,
            Ok(_) => return NuxStatus::InvalidArgument,
            Err(status) => return status,
        };
        let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
        if validity != NuxStatus::Ok {
            return validity;
        }
        let _player = enter_status_handle!(player, HandleKind::Player);
        let _snapshot = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
        let player = unsafe { &*player };
        let snapshot = unsafe { &*snapshot };
        let _occurrence = match enter_occurrence(&player.artboard) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        if let Some(engine_cell) = player.artboard.engine.as_ref() {
            let Ok(engine) = engine_cell.try_borrow() else {
                return NuxStatus::ReentrantCall;
            };
            if engine.semantic_version != snapshot.tree_version {
                return NuxStatus::HandleMismatch;
            }
            return match engine.player.scene.semantic_id_for_text_run(&name) {
                Ok(id) => {
                    if snapshot.nodes.iter().any(|n| n.id == id) {
                        unsafe { *out_node_id = id };
                        NuxStatus::Ok
                    } else {
                        NuxStatus::NotFound
                    }
                }
                Err(nuxie::engine::EngineTextGeometryError::NotFound) => NuxStatus::NotFound,
                Err(nuxie::engine::EngineTextGeometryError::Ambiguous) => {
                    NuxStatus::InvalidArgument
                }
            };
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let owner = match data_binding::root_text_owner(&player.artboard, &name) {
                Ok(owner) => owner,
                Err(status) => return status,
            };
            let Ok(artboard_cell) = player.artboard.legacy_instance() else {
                return NuxStatus::NotFound;
            };
            let artboard = artboard_cell.borrow().native_handle();
            let mut owners = std::collections::HashSet::new();
            let mut ancestor = Some(owner);
            while let Some(owner) = ancestor {
                if !owners.insert(owner.identity_key()) {
                    return NuxStatus::InvalidArgument;
                }
                ancestor = owner
                    .with(|object| {
                        object
                            .as_component()
                            .and_then(|component| component.parent_handle())
                    })
                    .flatten();
            }
            let Some(manager) = artboard.with_artboard(|artboard| artboard.semantic_manager())
            else {
                return NuxStatus::NotFound;
            };
            let matches = manager.with_semantic_manager(|manager| {
                if manager.version() != snapshot.tree_version {
                    return Err(NuxStatus::HandleMismatch);
                }
                Ok(snapshot
                    .nodes
                    .iter()
                    .filter_map(|captured| {
                        if captured.role != NUX_SEMANTIC_ROLE_TEXT_FIELD {
                            return None;
                        }
                        let node = manager.node_by_id(captured.id)?;
                        node.borrow()
                            .core_owner
                            .as_ref()
                            .is_some_and(|owner| owners.contains(&owner.identity_key()))
                            .then_some(captured.id)
                    })
                    .collect::<Vec<_>>())
            });
            match matches {
                Err(status) => status,
                Ok(ids) if ids.len() > 1 => NuxStatus::InvalidArgument,
                Ok(ids) => match ids.first() {
                    Some(id) => {
                        unsafe { *out_node_id = *id };
                        NuxStatus::Ok
                    }
                    None => NuxStatus::NotFound,
                },
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            NuxStatus::NotFound
        }
    })
}

/// Queue an authored semantic listener action: 0 tap, 1 increase, 2 decrease.
/// The host must subsequently step its occurrence's players and handle their
/// normal output journals. This does not execute a host command directly.
/// Stale captures return HANDLE_MISMATCH; absent or ineligible actions return
/// NOT_FOUND. Successful enqueue invalidates the capture for further actions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_queue_semantic_action(
    player: *mut NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    node_id: u32,
    action: u32,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if action > 2 {
            return NuxStatus::InvalidArgument;
        }
        let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
        if validity != NuxStatus::Ok {
            return validity;
        }
        let _player = enter_status_handle!(player, HandleKind::Player);
        let _snapshot = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
        let player = unsafe { &*player };
        let snapshot = unsafe { &*snapshot };
        let _occurrence = match enter_occurrence(&player.artboard) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        if !snapshot.nodes.iter().any(|node| node.id == node_id) {
            return NuxStatus::NotFound;
        }
        if let Some(engine_cell) = player.artboard.engine.as_ref() {
            let Ok(mut engine) = engine_cell.try_borrow_mut() else {
                return NuxStatus::ReentrantCall;
            };
            if engine.semantic_version != snapshot.tree_version {
                return NuxStatus::HandleMismatch;
            }
            return match engine.player.scene.queue_semantic_action(node_id, action) {
                Some(true) => {
                    if let Err(status) = player.artboard.invalidate_render() {
                        return status;
                    }
                    NuxStatus::Ok
                }
                Some(false) | None => NuxStatus::NotFound,
            };
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let Ok(artboard_cell) = player.artboard.legacy_instance() else {
                return NuxStatus::NotFound;
            };
            let artboard = artboard_cell.borrow().native_handle();
            let Some(manager) = artboard.with_artboard(|artboard| artboard.semantic_manager())
            else {
                return NuxStatus::NotFound;
            };
            let node = manager.with_semantic_manager_mut(|manager| {
                manager.snapshot();
                if manager.version() != snapshot.tree_version {
                    return Err(NuxStatus::HandleMismatch);
                }
                manager.node_by_id(node_id).ok_or(NuxStatus::NotFound)
            });
            let node = match node {
                Ok(node) => node,
                Err(status) => return status,
            };
            let data = match eligible_data(&node) {
                Ok(data) => data,
                Err(status) => return status,
            };
            data.with_downcast::<SemanticData, _>(|data| {
                if !data.supports_semantic_action(action as u8) {
                    return NuxStatus::NotFound;
                }
                if let Err(status) = player.artboard.invalidate_render() {
                    return status;
                }
                match action {
                    0 => data.fire_semantic_tap(),
                    1 => data.fire_semantic_increase(),
                    2 => data.fire_semantic_decrease(),
                    _ => unreachable!(),
                }
                NuxStatus::Ok
            })
            .unwrap_or(NuxStatus::NotFound)
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            NuxStatus::NotFound
        }
    })
}

/// Whether `player` sends a step's pointers on, and so lists scroll
/// regions: only a state-machine player does. `PagePlayer::operation`
/// applies pointers in its `Playback::StateMachine` arm and answers any
/// other playback with no hit. Restated, because that arm binds the machine
/// and offers no predicate to share. REENTRANT_CALL while the player is in
/// use.
fn takes_pointers(player: &NuxPlayer) -> Result<bool, NuxStatus> {
    if player.artboard.engine.is_some() {
        return Ok(true);
    }
    #[cfg(feature = "legacy-runtime")]
    {
        player
            .instance
            .try_borrow()
            .map(|instance| matches!(&*instance, Playback::StateMachine(_)))
            .map_err(|_| NuxStatus::ReentrantCall)
    }
    #[cfg(not(feature = "legacy-runtime"))]
    {
        Ok(false)
    }
}

/// Run `move_content` on a presented capture's occurrence and fold whether
/// it moved anything into presentation: a move invalidates the capture, and
/// no move leaves it valid. A capture is keyed by the occurrence, which
/// every player over one artboard instance shares, so it may have been
/// taken by another player than `player`: `move_content` acts as `player`,
/// the one the call was sent to, never as the capture's taker. The next render revision is checked first, so
/// a move is never made that could not be presented.
unsafe fn move_presented_content(
    player: *mut NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    out_moved: *mut bool,
    move_content: impl FnOnce(&NuxPlayer, &NuxSemanticSnapshot) -> Result<bool, NuxStatus>,
) -> NuxStatus {
    if out_moved.is_null() {
        return NuxStatus::NullArgument;
    }
    unsafe { *out_moved = false };
    let validity = unsafe { nux_player_validate_semantic_snapshot(player, snapshot) };
    if validity != NuxStatus::Ok {
        return validity;
    }
    let _player = enter_status_handle!(player, HandleKind::Player);
    let _snapshot = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
    let player = unsafe { &*player };
    let snapshot = unsafe { &*snapshot };
    let _occurrence = match enter_occurrence(&player.artboard) {
        Ok(guard) => guard,
        Err(status) => return status,
    };
    if let Err(status) = player.artboard.next_render_revision() {
        return status;
    }
    let moved = match move_content(player, snapshot) {
        Ok(moved) => moved,
        Err(status) => return status,
    };
    let status = player.artboard.commit_runtime_change_or_poison(moved);
    if status == NuxStatus::Ok {
        unsafe { *out_moved = moved };
    }
    status
}

/// Bring a captured node into view: every scroller above it, nested
/// scrollers and the used components and list rows hosting it included,
/// moves by the smallest amount that shows it, as the engine's own focus
/// reveal moves them (snapped where a scroller snaps). Nothing is focused
/// and no listener hears it. A scroller with physics that animates to a
/// target (elastic) animates there; one without physics, or with physics
/// that cannot (clamped), moves at once, and on a static player
/// (`nux_player_new_static`), whose steps pass no time, every scroller
/// moves at once, also with a capture another player over the same
/// artboard instance took. Either way a capture taken after the next
/// presented step reports the scroller's target in its region's scroll,
/// though the node's box shows where it is drawn, in flight until the move
/// settles; the step's scheduling stays unsettled until then.
///
/// The node must be in the capture's tree and not hidden; unlike an action
/// it may be clipped, transparent or disabled. Each scroller's move is
/// worked out from where the node is drawn, before the scrollers inside it
/// move, so a node in a nested scroller may need a second reveal, after the
/// first settles, to show whole. Reveal again only once the step reports
/// itself settled: a reveal while a scroller settles adds the node's
/// remaining travel to where the scroller is going, as the engine's focus
/// reveal does, and overshoots. `out_moved` answers whether any scroller
/// moved: false for a node already in view or under no scroller. A move
/// invalidates the capture; no move leaves it valid.
///
/// Stale captures return HANDLE_MISMATCH; an unknown, hidden or boundary
/// node returns NOT_FOUND.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_reveal_semantic_node(
    player: *mut NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    node_id: u32,
    out_moved: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || unsafe {
        move_presented_content(player, snapshot, out_moved, |player, snapshot| {
            if !snapshot.nodes.iter().any(|node| node.id == node_id) {
                return Err(NuxStatus::NotFound);
            }
            if let Some(engine_cell) = player.artboard.engine.as_ref() {
                let mut engine = engine_cell
                    .try_borrow_mut()
                    .map_err(|_| NuxStatus::ReentrantCall)?;
                if engine.semantic_version != snapshot.tree_version {
                    return Err(NuxStatus::HandleMismatch);
                }
                let moved = engine
                    .player
                    .scene
                    .reveal_semantic_node(node_id)
                    .ok_or(NuxStatus::NotFound)?;
                return Ok(moved);
            }
            #[cfg(feature = "legacy-runtime")]
            {
                let artboard = player.artboard.legacy_instance()?.borrow().native_handle();
                let manager = artboard
                    .with_artboard(|artboard| artboard.semantic_manager())
                    .ok_or(NuxStatus::NotFound)?;
                let node = manager.with_semantic_manager_mut(|manager| {
                    manager.snapshot();
                    if manager.version() != snapshot.tree_version {
                        return Err(NuxStatus::HandleMismatch);
                    }
                    manager.node_by_id(node_id).ok_or(NuxStatus::NotFound)
                })?;
                if !SemanticNode::is_reveal_eligible(&node) || node.borrow().semantic_data.is_none()
                {
                    return Err(NuxStatus::NotFound);
                }
                // A static player advances by no time on each step, so a move
                // it animated would never arrive; it moves at once instead. The
                // player read is the one the call was sent to, also with a
                // capture another player took.
                let animate = !matches!(
                    &*player
                        .instance
                        .try_borrow()
                        .map_err(|_| NuxStatus::ReentrantCall)?,
                    Playback::StaticArtboard
                );
                Ok(semantic_reveal(&node, animate))
            }
            #[cfg(not(feature = "legacy-runtime"))]
            {
                Err(NuxStatus::NotFound)
            }
        })
    })
}

/// Move a captured scroll region's content by `dx`, `dy` points in the
/// scroller's own space, the sense of a scroll wheel's delta: a negative
/// `dy` moves the content up, showing what is below, and a negative `dx`
/// moves it left, showing what is to the right, also in a right-to-left
/// scroller. A move along an axis the region does not scroll is ignored.
/// It starts from where the content is going (the region's scroll), is
/// clamped to the region's range, and moves as a reveal does: animated
/// with elastic physics, at once otherwise. Only a state-machine player
/// lists regions, so on any other a region returns NOT_FOUND, also with a
/// capture another player over the same artboard instance took. `out_moved`
/// is false when the clamp leaves it where it is going, so at an end a
/// move further past it answers false. A move invalidates the capture; no
/// move leaves it valid.
///
/// Stale captures return HANDLE_MISMATCH; a region past the capture's
/// `scroll_region_count` returns NOT_FOUND; a delta that is not finite
/// returns INVALID_ARGUMENT.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_scroll_region_by(
    player: *mut NuxPlayer,
    snapshot: *const NuxSemanticSnapshot,
    region: u32,
    dx: f32,
    dy: f32,
    out_moved: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if !out_moved.is_null() {
            unsafe { *out_moved = false };
        }
        if !dx.is_finite() || !dy.is_finite() {
            return NuxStatus::InvalidArgument;
        }
        unsafe {
            move_presented_content(player, snapshot, out_moved, |player, snapshot| {
                // Another player's capture validates here too (it is keyed
                // by the shared occurrence); a player that lists no regions
                // has none to move, whoever took the capture.
                if !takes_pointers(player)? {
                    return Err(NuxStatus::NotFound);
                }
                if let Some(engine_cell) = player.artboard.engine.as_ref() {
                    let &scroll_id = snapshot
                        .engine_scroll_ids
                        .get(region as usize)
                        .ok_or(NuxStatus::NotFound)?;
                    let mut engine = engine_cell
                        .try_borrow_mut()
                        .map_err(|_| NuxStatus::ReentrantCall)?;
                    return Ok(engine.player.scene.scroll_region_by(scroll_id, dx, dy));
                }
                #[cfg(feature = "legacy-runtime")]
                {
                    let constraint = snapshot
                        .region_constraints
                        .get(region as usize)
                        .ok_or(NuxStatus::NotFound)?;
                    constraint
                        .with_mut(|object| {
                            object.as_scroll_constraint_mut().map(|scroll| {
                                scroll.scroll_content_by(nuxie::runtime::math::vec2d::Vec2D::new(
                                    dx, dy,
                                ))
                            })
                        })
                        .flatten()
                        .ok_or(NuxStatus::NotFound)
                }
                #[cfg(not(feature = "legacy-runtime"))]
                {
                    Err(NuxStatus::NotFound)
                }
            })
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_semantic_snapshot_info(
    snapshot: *const NuxSemanticSnapshot,
    out_info: *mut NuxSemanticSnapshotInfo,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _call = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
        let snapshot = unsafe { &*snapshot };
        let value = NuxSemanticSnapshotInfo {
            struct_size: std::mem::size_of::<NuxSemanticSnapshotInfo>() as u32,
            render_revision: snapshot.render_revision,
            tree_version: snapshot.tree_version,
            node_count: snapshot.nodes.len(),
            scroll_region_count: snapshot.regions.len(),
        };
        unsafe { write_caller_struct(out_info, &value, NUX_SEMANTIC_SNAPSHOT_INFO_MIN_SIZE) }
            .map_or_else(|status| status, |()| NuxStatus::Ok)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_semantic_snapshot_node(
    snapshot: *const NuxSemanticSnapshot,
    index: usize,
    out_node: *mut NuxSemanticNodeView,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _call = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
        let snapshot = unsafe { &*snapshot };
        let Some(node) = snapshot.nodes.get(index) else {
            return NuxStatus::NotFound;
        };
        let string = |value: &str| NuxStringView {
            data: value.as_ptr().cast(),
            len: value.len(),
        };
        let value = NuxSemanticNodeView {
            struct_size: std::mem::size_of::<NuxSemanticNodeView>() as u32,
            id: node.id,
            parent_id: node.parent_id,
            sibling_index: node.sibling_index,
            role: node.role,
            state_flags: node.state_flags,
            trait_flags: node.trait_flags,
            heading_level: node.heading_level,
            min_x: node.min_x,
            min_y: node.min_y,
            max_x: node.max_x,
            max_y: node.max_y,
            label: string(&node.label),
            value: string(&node.value),
            hint: string(&node.hint),
            actions: snapshot.actions[index],
            scroll_region: snapshot.node_regions[index],
        };
        unsafe { write_caller_struct(out_node, &value, NUX_SEMANTIC_NODE_VIEW_MIN_SIZE) }
            .map_or_else(|status| status, |()| NuxStatus::Ok)
    })
}

/// Read scroll region `index` of a capture, below its info's
/// `scroll_region_count`; NOT_FOUND past it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_semantic_snapshot_scroll_region(
    snapshot: *const NuxSemanticSnapshot,
    index: usize,
    out_view: *mut NuxScrollRegionView,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _call = enter_status_handle!(snapshot, HandleKind::SemanticSnapshot);
        let snapshot = unsafe { &*snapshot };
        let Some(region) = snapshot.regions.get(index) else {
            return NuxStatus::NotFound;
        };
        let value = NuxScrollRegionView {
            struct_size: std::mem::size_of::<NuxScrollRegionView>() as u32,
            id: index as u32,
            min_x: region.bounds.min_x,
            min_y: region.bounds.min_y,
            max_x: region.bounds.max_x,
            max_y: region.bounds.max_y,
            can_scroll: region.can_scroll,
            parent: region.parent,
            scroll_x: region.scroll_x,
            scroll_y: region.scroll_y,
            range_x: region.range_x,
            range_y: region.range_y,
        };
        unsafe { write_caller_struct(out_view, &value, NUX_SCROLL_REGION_VIEW_MIN_SIZE) }
            .map_or_else(|status| status, |()| NuxStatus::Ok)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    mod fixture {
        include!("../tests/support/semantic_text.rs");
    }

    #[test]
    fn disabled_semantic_activation_is_not_found_then_admitted_when_enabled() {
        let root = std::env::var_os("RIVE_RUNTIME_DIR")
            .unwrap_or_else(|| "/Users/levi/dev/oss/rive-runtime".into());
        let bytes = std::fs::read(
            std::path::PathBuf::from(root)
                .join("tests/unit_tests/assets/semantic/data_binding_lists.riv"),
        )
        .unwrap();
        let mut file = ptr::null_mut();
        let mut instance = ptr::null_mut();
        let mut model = ptr::null_mut();
        let mut player = ptr::null_mut();
        unsafe {
            assert_eq!(
                nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_view_model_instance_new_default(instance, &mut model),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_bind_view_model(instance, model),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
            assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
            let capture = || {
                for _ in 0..10 {
                    let step = NuxPlayerStep {
                        struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
                        elapsed_seconds: 0.1,
                        ..Default::default()
                    };
                    let mut result = ptr::null_mut();
                    assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
                    let mut scheduling = NuxPlayerSchedulingInfo {
                        struct_size: std::mem::size_of::<NuxPlayerSchedulingInfo>() as u32,
                        ..Default::default()
                    };
                    assert_eq!(
                        nux_player_step_result_scheduling(result, &mut scheduling),
                        NuxStatus::Ok
                    );
                    assert_eq!(
                        nux_player_acknowledge_presented(player, scheduling.render_revision),
                        NuxStatus::Ok
                    );
                    assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
                }
                let mut snapshot = ptr::null_mut();
                assert_eq!(
                    nux_player_semantic_snapshot(player, &mut snapshot),
                    NuxStatus::Ok
                );
                snapshot
            };
            let initial = capture();
            let button_id = (&(*initial).nodes)
                .iter()
                .find(|node| node.label == "Select a fandom")
                .unwrap()
                .id;
            assert_eq!(nux_semantic_snapshot_free(initial), NuxStatus::Ok);
            let native = (&(*player).artboard).instance.borrow().native_handle();
            let manager = native
                .with_artboard(|artboard| artboard.semantic_manager())
                .unwrap();
            let node = manager
                .with_semantic_manager(|manager| manager.node_by_id(button_id))
                .unwrap();
            let data = node.borrow().semantic_data.clone().unwrap();
            assert!(
                data.with_downcast::<SemanticData, _>(|data| data.is_expanded())
                    .unwrap()
            );
            data.with_downcast_mut::<SemanticData, _>(|data| data.set_is_disabled(true))
                .unwrap();
            let disabled = capture();
            assert_eq!(
                nux_player_queue_semantic_action(player, disabled, button_id, 0),
                NuxStatus::NotFound
            );
            assert_eq!(nux_semantic_snapshot_free(disabled), NuxStatus::Ok);
            let still_disabled = capture();
            assert!(
                data.with_downcast::<SemanticData, _>(|data| data.is_expanded())
                    .unwrap(),
                "refusal must not enqueue the closing action"
            );
            assert_eq!(nux_semantic_snapshot_free(still_disabled), NuxStatus::Ok);
            data.with_downcast_mut::<SemanticData, _>(|data| data.set_is_disabled(false))
                .unwrap();
            let enabled = capture();
            assert_eq!(
                nux_player_queue_semantic_action(player, enabled, button_id, 0),
                NuxStatus::Ok
            );
            assert_eq!(nux_semantic_snapshot_free(enabled), NuxStatus::Ok);
            let closed = capture();
            assert!(
                !data
                    .with_downcast::<SemanticData, _>(|data| data.is_expanded())
                    .unwrap(),
                "accepted action closes the dropdown"
            );
            assert_eq!(nux_semantic_snapshot_free(closed), NuxStatus::Ok);
            assert_eq!(nux_player_free(player), NuxStatus::Ok);
            assert_eq!(nux_view_model_instance_free(model), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(file), NuxStatus::Ok);
        }
    }

    #[test]
    fn field_string_edits_are_local_to_repeated_occurrences() {
        check_repeated_field_edits(fixture::repeated_nonvisual_fields(), None, false, 1);
    }

    #[test]
    fn native_input_edits_are_local_to_repeated_occurrences() {
        for obscured in [false, true] {
            check_repeated_field_edits(
                fixture::repeated_native_input_fields(obscured),
                Some(obscured),
                false,
                1,
            );
            check_repeated_field_edits(
                fixture::transformed_native_input_fields(obscured),
                Some(obscured),
                true,
                1,
            );
        }
    }

    #[test]
    fn native_inputs_with_same_name_resolve_within_their_field_owner() {
        for obscured in [false, true] {
            check_repeated_field_edits(
                fixture::repeated_pair_native_input_fields(obscured),
                Some(obscured),
                false,
                2,
            );
        }
    }

    fn check_repeated_field_edits(
        bytes: Vec<u8>,
        native_input: Option<bool>,
        transformed: bool,
        fields_per_instance: usize,
    ) {
        check_repeated_field_ownership(
            bytes,
            native_input,
            transformed,
            fields_per_instance,
            false,
        );
    }

    #[test]
    fn native_field_owner_is_local_to_each_repeated_artboard() {
        check_repeated_field_ownership(
            fixture::repeated_owned_native_input_fields(),
            Some(false),
            false,
            2,
            true,
        );
    }

    fn check_repeated_field_ownership(
        bytes: Vec<u8>,
        native_input: Option<bool>,
        transformed: bool,
        fields_per_instance: usize,
        owned: bool,
    ) {
        unsafe {
            let mut file = ptr::null_mut();
            assert_eq!(
                nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            let mut instance = ptr::null_mut();
            assert_eq!(
                nux_artboard_instance_new(file, 1, &mut instance),
                NuxStatus::Ok
            );
            let mut expected_owners = Vec::new();
            let mut expected_models = Vec::new();
            if owned {
                // Static players do not auto-bind authored defaults. Bind each
                // nested occurrence exactly as a host does before presentation.
                let instance = &*instance;
                let artboard = instance.occurrence.instance.borrow();
                let native = artboard.native_handle();
                let hosts =
                    native.with_artboard(|artboard| artboard.base.nested_artboards().to_vec());
                for host in hosts {
                    let child = host
                        .with(|object| object.as_artboard_host().unwrap().artboard_instance(0))
                        .flatten()
                        .unwrap();
                    let model =
                        RuntimeOwnedViewModelInstance::new(artboard.native_file(), 0).unwrap();
                    expected_owners.push(model.instance_identity());
                    child.bind_view_model_instance(Some(model.native_handle()));
                    expected_models.push(model);
                }
            }
            let mut player = ptr::null_mut();
            assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);
            assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
            let capture = || {
                let step = NuxPlayerStep {
                    struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
                    ..Default::default()
                };
                let mut result = ptr::null_mut();
                assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
                let mut info = NuxPlayerSchedulingInfo {
                    struct_size: std::mem::size_of::<NuxPlayerSchedulingInfo>() as u32,
                    ..Default::default()
                };
                assert_eq!(
                    nux_player_step_result_scheduling(result, &mut info),
                    NuxStatus::Ok
                );
                assert_eq!(
                    nux_player_acknowledge_presented(player, info.render_revision),
                    NuxStatus::Ok
                );
                assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
                let mut snapshot = ptr::null_mut();
                assert_eq!(
                    nux_player_semantic_snapshot(player, &mut snapshot),
                    NuxStatus::Ok
                );
                snapshot
            };
            let mut snapshot = capture();
            let mut fields = (&(*snapshot).nodes)
                .iter()
                .filter(|node| node.role == NUX_SEMANTIC_ROLE_TEXT_FIELD)
                .collect::<Vec<_>>();
            fields.sort_by(|a, b| {
                a.min_x
                    .total_cmp(&b.min_x)
                    .then(a.min_y.total_cmp(&b.min_y))
            });
            assert_eq!(
                fields.len(),
                2 * fields_per_instance,
                "all nested fields are presented"
            );
            let ids = fields.iter().map(|field| field.id).collect::<Vec<_>>();
            assert_ne!(ids[0], ids[1]);
            let view = |text: &str| NuxStringView {
                data: text.as_ptr().cast(),
                len: text.len(),
            };
            let mut owners = Vec::new();
            for (index, &id) in ids.iter().enumerate() {
                let mut owner_handle = ptr::null_mut();
                assert_eq!(
                    nux_player_field_view_model_instance(
                        player,
                        snapshot,
                        id,
                        view("editable"),
                        &mut owner_handle
                    ),
                    if owned {
                        NuxStatus::Ok
                    } else {
                        NuxStatus::NotFound
                    },
                    "only fields with an actual context have an owner"
                );
                let mut owner_id = 0;
                if owned {
                    assert_eq!(
                        nux_view_model_instance_identity(owner_handle, &mut owner_id),
                        NuxStatus::Ok
                    );
                    assert_ne!(owner_id, 0);
                    assert_eq!(nux_view_model_instance_free(owner_handle), NuxStatus::Ok);
                } else {
                    assert!(owner_handle.is_null());
                }
                owners.push(owner_id);
                let x = if index < fields_per_instance {
                    60.0
                } else {
                    240.0
                };
                let y = 30.0 + (index % fields_per_instance) as f32 * 50.0;
                let mut geometry = NuxTextInputGeometry {
                    struct_size: std::mem::size_of::<NuxTextInputGeometry>() as u32,
                    ..Default::default()
                };
                let status = nux_player_text_input_geometry(
                    player,
                    snapshot,
                    id,
                    view("editable"),
                    &mut geometry,
                );
                if let Some(obscured) = native_input {
                    assert_eq!(status, NuxStatus::Ok);
                    let expected = if transformed {
                        [0.0, 2.0, -3.0, 0.0, x - 33.0, 44.0]
                    } else {
                        [1.0, 0.0, 0.0, 1.0, x, y]
                    };
                    for (actual, expected) in geometry.world_transform.into_iter().zip(expected) {
                        assert!(
                            (actual - expected).abs() < 0.0001,
                            "actual {actual}, expected {expected}"
                        );
                    }
                    assert_eq!(geometry.obscured, u32::from(obscured));
                    assert_eq!(
                        geometry.has_first_baseline, 0,
                        "fontless fixture has no shaped baseline"
                    );
                } else {
                    assert_eq!(status, NuxStatus::NotFound);
                }
            }
            if owned {
                assert_eq!(owners[0], expected_owners[0]);
                assert_eq!(owners[2], expected_owners[1]);
                assert_eq!(
                    owners[0], owners[1],
                    "fields in one occurrence share their owner"
                );
                assert_eq!(owners[2], owners[3]);
                assert_ne!(
                    owners[0], owners[2],
                    "repeated occurrences have distinct owners"
                );
                let other_before = expected_models[1].string_value_by_property_name("answer");
                let mut handle = ptr::null_mut();
                assert_eq!(
                    nux_player_field_view_model_instance(
                        player,
                        snapshot,
                        ids[0],
                        view("editable"),
                        &mut handle
                    ),
                    NuxStatus::Ok
                );
                let value = b"changed in place";
                let mutation = NuxViewModelMutation {
                    kind: NUX_VIEW_MODEL_MUTATION_KIND_SET_STRING,
                    instance: handle,
                    path: view("answer"),
                    bytes_value: NuxByteView {
                        data: value.as_ptr(),
                        len: value.len(),
                    },
                    ..NuxViewModelMutation::default()
                };
                let batch = NuxViewModelMutationBatch {
                    mutations: &mutation,
                    mutation_count: 1,
                    ..NuxViewModelMutationBatch::default()
                };
                let mut result = ptr::null_mut();
                assert_eq!(nux_view_model_mutate(&batch, &mut result), NuxStatus::Ok);
                assert_eq!(nux_view_model_mutation_result_free(result), NuxStatus::Ok);
                assert_eq!(nux_view_model_instance_free(handle), NuxStatus::Ok);
                assert_eq!(
                    expected_models[0]
                        .string_value_by_property_name("answer")
                        .as_deref(),
                    Some(value.as_slice()),
                    "the acquired handle edits the existing occurrence, not a copy"
                );
                assert_eq!(
                    expected_models[1].string_value_by_property_name("answer"),
                    other_before
                );
                assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
                snapshot = capture();
            }
            for edit in ["first edit", "日本語 e\u{301}🙂", ""] {
                assert_eq!(
                    nux_player_field_string_set(
                        player,
                        snapshot,
                        ids[0],
                        view("editable"),
                        view(edit)
                    ),
                    NuxStatus::Ok
                );
                let mut stale_geometry = NuxTextInputGeometry {
                    struct_size: std::mem::size_of::<NuxTextInputGeometry>() as u32,
                    ..Default::default()
                };
                let mut stale_owner = ptr::null_mut();
                assert_eq!(
                    nux_player_field_view_model_instance(
                        player,
                        snapshot,
                        ids[0],
                        view("editable"),
                        &mut stale_owner
                    ),
                    NuxStatus::HandleMismatch
                );
                assert!(stale_owner.is_null());
                assert_eq!(
                    nux_player_text_input_geometry(
                        player,
                        snapshot,
                        ids[0],
                        view("editable"),
                        &mut stale_geometry
                    ),
                    NuxStatus::HandleMismatch
                );
                assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
                snapshot = capture();
                for (index, &id) in ids.iter().enumerate() {
                    if owned {
                        let mut handle = ptr::null_mut();
                        assert_eq!(
                            nux_player_field_view_model_instance(
                                player,
                                snapshot,
                                id,
                                view("editable"),
                                &mut handle
                            ),
                            NuxStatus::Ok
                        );
                        let mut owner = 0;
                        assert_eq!(
                            nux_view_model_instance_identity(handle, &mut owner),
                            NuxStatus::Ok
                        );
                        assert_eq!(nux_view_model_instance_free(handle), NuxStatus::Ok);
                        assert_eq!(
                            owner, owners[index],
                            "settling a value does not replace its owning instance"
                        );
                    }
                    let expected = if index == 0 { edit } else { "editable value" };
                    let mut bytes = [0u8; 64];
                    let mut length = 0;
                    assert_eq!(
                        nux_player_field_string_copy(
                            player,
                            snapshot,
                            id,
                            view("editable"),
                            bytes.as_mut_ptr(),
                            bytes.len(),
                            &mut length
                        ),
                        NuxStatus::Ok
                    );
                    if native_input == Some(true) {
                        assert!(
                            bytes.get(..length) == Some(expected.as_bytes()),
                            "secure field copy matches its expected value"
                        );
                    } else {
                        assert_eq!(&bytes[..length], expected.as_bytes());
                    }
                }
                assert!(
                    (&(*snapshot).nodes)
                        .iter()
                        .all(|node| node.value.is_empty()),
                    "editable text is not included in semantic captures"
                );
            }
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            assert_eq!(nux_player_free(player), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(file), NuxStatus::Ok);
        }
    }

    #[test]
    fn editable_text_world_transform_includes_compound_parent_pose() {
        // Expected matrices are independent affine arithmetic, not runtime
        // decomposition. Nonuniform scale followed by rotation must retain
        // the entire basis; local Node.x/y alone cannot locate the editor.
        for (authored, expected) in [
            (
                [24.0, 24.0, 0.0, 1.0, 1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0, 1.0, 24.0, 24.0],
            ),
            (
                [24.0, 24.0, std::f32::consts::FRAC_PI_2, 2.0, 3.0, 7.0, 11.0],
                [0.0, 2.0, -3.0, 0.0, -9.0, 38.0],
            ),
            (
                [24.0, 264.0, 0.0, -2.0, 0.5, 7.0, 11.0],
                [-2.0, 0.0, 0.0, 0.5, 10.0, 269.5],
            ),
        ] {
            let bytes = fixture::transformed_compound_text_artboard(authored);
            unsafe {
                let mut file = ptr::null_mut();
                assert_eq!(
                    nux_file_import(
                        bytes.as_ptr(),
                        bytes.len(),
                        &NuxRenderCallbacks::default(),
                        &mut file
                    ),
                    NuxStatus::Ok
                );
                let mut instance = ptr::null_mut();
                assert_eq!(
                    nux_artboard_instance_new(file, 0, &mut instance),
                    NuxStatus::Ok
                );
                let mut player = ptr::null_mut();
                assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);
                let step = NuxPlayerStep {
                    struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
                    ..Default::default()
                };
                let mut result = ptr::null_mut();
                assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
                let name = "field/name";
                let mut geometry = NuxTextRunGeometry {
                    struct_size: std::mem::size_of::<NuxTextRunGeometry>() as u32,
                    ..Default::default()
                };
                assert_eq!(
                    nux_player_text_run_geometry(
                        player,
                        result,
                        NuxStringView {
                            data: name.as_ptr().cast(),
                            len: name.len()
                        },
                        &mut geometry
                    ),
                    NuxStatus::Ok
                );
                let actual = geometry.world_transform;
                for (actual, expected) in actual.into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 0.0001,
                        "actual {actual}, expected {expected}; authored {authored:?}"
                    );
                }
                assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
                assert_eq!(nux_player_free(player), NuxStatus::Ok);
                assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
                assert_eq!(nux_file_free(file), NuxStatus::Ok);
            }
        }
    }

    #[test]
    fn text_run_association_uses_the_presented_owner_and_rejects_ambiguity() {
        check_text_run_association(false);
        check_text_run_association(true);
    }

    fn check_text_run_association(compound: bool) {
        use nuxie::runtime::{core::CoreType, text::text_value_run::TextValueRun};
        let bytes = if compound {
            fixture::compound_semantic_text_artboard()
        } else {
            fixture::semantic_text_artboard()
        };
        let bytes = fixture::with_string_properties(bytes, &["editable", "duplicate", "duplicate"]);
        unsafe {
            let mut file = ptr::null_mut();
            assert_eq!(
                nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            let mut instance = ptr::null_mut();
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            let mut player = ptr::null_mut();
            assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);
            assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
            let capture = || {
                let step = NuxPlayerStep {
                    struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
                    ..Default::default()
                };
                let mut result = ptr::null_mut();
                assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
                let mut info = NuxPlayerSchedulingInfo {
                    struct_size: std::mem::size_of::<NuxPlayerSchedulingInfo>() as u32,
                    ..Default::default()
                };
                assert_eq!(
                    nux_player_step_result_scheduling(result, &mut info),
                    NuxStatus::Ok
                );
                assert_eq!(
                    nux_player_acknowledge_presented(player, info.render_revision),
                    NuxStatus::Ok
                );
                assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
                let mut snapshot = ptr::null_mut();
                assert_eq!(
                    nux_player_semantic_snapshot(player, &mut snapshot),
                    NuxStatus::Ok
                );
                snapshot
            };
            let first = capture();
            let artboard = (&(*player).artboard).instance.borrow().native_handle();
            let runs = artboard.with_artboard(|a| {
                a.objects()
                    .iter()
                    .flatten()
                    .filter(|object| object.is_type_of(TextValueRun::TYPE_KEY))
                    .cloned()
                    .collect::<Vec<_>>()
            });
            assert_eq!(
                (&(*first).nodes).len(),
                if compound { 2 } else { 1 },
                "fixture has the authored field owner and optional inner text"
            );
            let id = (&(*first).nodes)
                .iter()
                .find(|node| node.label == "Name")
                .unwrap()
                .id;
            let data = artboard
                .with_artboard(|a| {
                    a.objects()
                        .iter()
                        .flatten()
                        .find(|object| object.is_type_of(SemanticData::TYPE_KEY))
                        .cloned()
                })
                .unwrap();
            let run = runs.first().unwrap();
            let name = "field/name".to_owned();
            let view = NuxStringView {
                data: name.as_ptr().cast(),
                len: name.len(),
            };
            let mut found = u32::MAX;
            assert_eq!(
                nux_player_semantic_node_for_text_run(player, first, view, &mut found),
                NuxStatus::NotFound
            );
            assert_eq!(found, 0);
            assert_eq!(nux_semantic_snapshot_free(first), NuxStatus::Ok);
            data.with_downcast_mut::<SemanticData, _>(|data| data.set_role(6));
            let mut snapshot = capture();
            assert_eq!(
                nux_player_semantic_node_for_text_run(player, snapshot, view, &mut found),
                NuxStatus::Ok
            );
            assert_eq!(found, id);
            let manager = artboard
                .with_artboard(|artboard| artboard.semantic_manager())
                .unwrap();
            let field = manager
                .with_semantic_manager(|manager| manager.node_by_id(id))
                .unwrap();
            let property =
                field_string_property(&field, "editable").expect("field-owned value resolves");
            assert_eq!(
                nuxie::runtime::generated::core_registry::CoreRegistry::get_string_handle(
                    &property, 246
                ),
                Some("editable value".into()),
            );
            assert!(matches!(
                field_string_property(&field, "absent"),
                Err(NuxStatus::NotFound)
            ));
            assert!(
                matches!(
                    field_string_property(&field, "field/name"),
                    Err(NuxStatus::NotFound)
                ),
                "a drawable TextValueRun is not an editable-value property"
            );
            assert!(matches!(
                field_string_property(&field, "duplicate"),
                Err(NuxStatus::InvalidArgument)
            ));
            assert!(matches!(
                field_string_property(&field, ""),
                Err(NuxStatus::InvalidArgument)
            ));
            assert!(matches!(
                field_string_property(&field, &"x".repeat(4097)),
                Err(NuxStatus::LimitExceeded)
            ));
            let string_view = |text: &str| NuxStringView {
                data: text.as_ptr().cast(),
                len: text.len(),
            };
            let property_name = string_view("editable");
            let mut length = 999;
            assert_eq!(
                nux_player_field_string_copy(
                    player,
                    snapshot,
                    id,
                    property_name,
                    ptr::null_mut(),
                    0,
                    &mut length
                ),
                NuxStatus::Ok
            );
            assert_eq!(length, "editable value".len());
            let mut short = [0xab; 2];
            assert_eq!(
                nux_player_field_string_copy(
                    player,
                    snapshot,
                    id,
                    property_name,
                    short.as_mut_ptr(),
                    short.len(),
                    &mut length
                ),
                NuxStatus::LimitExceeded
            );
            assert_eq!(short, [0xab; 2], "short reads cannot copy partial secrets");
            assert_eq!(
                nux_player_field_string_set(
                    player,
                    snapshot,
                    id,
                    string_view("absent"),
                    string_view("rejected")
                ),
                NuxStatus::NotFound
            );
            assert_eq!(
                nux_player_field_string_set(
                    player,
                    snapshot,
                    id,
                    property_name,
                    string_view("editable value")
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_validate_semantic_snapshot(player, snapshot),
                NuxStatus::Ok,
                "no-op writes preserve the presented revision"
            );
            assert_eq!(
                nux_player_field_string_set(
                    player,
                    snapshot,
                    id,
                    property_name,
                    string_view("秘密 🦊")
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_field_string_set(
                    player,
                    snapshot,
                    id,
                    property_name,
                    string_view("stale")
                ),
                NuxStatus::HandleMismatch
            );
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            snapshot = capture();
            let mut copied = [0u8; 64];
            assert_eq!(
                nux_player_field_string_copy(
                    player,
                    snapshot,
                    id,
                    property_name,
                    copied.as_mut_ptr(),
                    copied.len(),
                    &mut length
                ),
                NuxStatus::Ok
            );
            assert_eq!(&copied[..length], "秘密 🦊".as_bytes());
            assert!(
                (&(*snapshot).nodes)
                    .iter()
                    .all(|node| !node.value.contains("秘密")),
                "non-rendering values do not enter ordinary semantic captures"
            );
            data.with_downcast_mut::<SemanticData, _>(|data| {
                data.set_state_flags(SemanticState::READ_ONLY.0)
            });
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            snapshot = capture();
            assert_eq!(
                nux_player_field_string_set(
                    player,
                    snapshot,
                    id,
                    property_name,
                    string_view("forbidden")
                ),
                NuxStatus::NotFound
            );
            assert_eq!(
                nux_player_field_string_copy(
                    player,
                    snapshot,
                    id,
                    property_name,
                    copied.as_mut_ptr(),
                    copied.len(),
                    &mut length
                ),
                NuxStatus::Ok
            );
            assert_eq!(&copied[..length], "秘密 🦊".as_bytes());
            data.with_downcast_mut::<SemanticData, _>(|data| data.set_state_flags(0));
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            snapshot = capture();
            if compound {
                let inner = artboard.with_artboard(|artboard| {
                    artboard
                        .objects()
                        .iter()
                        .flatten()
                        .find(|object| {
                            object.is_type_of(SemanticData::TYPE_KEY) && *object != &data
                        })
                        .cloned()
                        .unwrap()
                });
                inner.with_downcast_mut::<SemanticData, _>(|data| data.set_role(6));
                let ambiguous = capture();
                assert_eq!(
                    nux_player_semantic_node_for_text_run(player, ambiguous, view, &mut found),
                    NuxStatus::InvalidArgument,
                    "two semantic field owners on the exact text ancestry must not silently choose one"
                );
                assert_eq!(found, 0);
                assert_eq!(nux_semantic_snapshot_free(ambiguous), NuxStatus::Ok);
                assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
                inner.with_downcast_mut::<SemanticData, _>(|data| data.set_role(7));
                snapshot = capture();
                assert_eq!(
                    nux_player_semantic_node_for_text_run(player, snapshot, view, &mut found),
                    NuxStatus::Ok
                );
                assert_eq!(found, id);
            }
            let missing = "not an authored run";
            assert_eq!(
                nux_player_semantic_node_for_text_run(
                    player,
                    snapshot,
                    NuxStringView {
                        data: missing.as_ptr().cast(),
                        len: missing.len()
                    },
                    &mut found
                ),
                NuxStatus::NotFound
            );
            assert_eq!(found, 0);
            // A second occurrence cannot use this capture even when its file and names match.
            let mut other_instance = ptr::null_mut();
            let mut other = ptr::null_mut();
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut other_instance),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_new_static(other_instance, &mut other),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_semantic_node_for_text_run(other, snapshot, view, &mut found),
                NuxStatus::HandleMismatch
            );
            nux_player_free(other);
            nux_artboard_instance_free(other_instance);
            // Ambiguous authored names fail instead of silently associating the first field.
            let duplicate = runs
                .iter()
                .find(|candidate| *candidate != run)
                .expect("fixture has multiple text runs");
            assert!(
                nuxie::runtime::generated::core_registry::CoreRegistry::set_string_handle(
                    duplicate,
                    nuxie::runtime::generated::component_base::ComponentBase::NAME_PROPERTY_KEY
                        .into(),
                    name.clone()
                )
            );
            assert_eq!(
                nux_player_semantic_node_for_text_run(player, snapshot, view, &mut found),
                NuxStatus::InvalidArgument
            );
            assert_eq!(found, 0);
            let changed_text = b"new private field value";
            let mutation = NuxTextRunMutation {
                name: view,
                text: NuxByteView {
                    data: changed_text.as_ptr(),
                    len: changed_text.len(),
                },
            };
            let batch = NuxTextRunMutationBatch {
                mutations: &mutation,
                mutation_count: 1,
                ..Default::default()
            };
            assert_eq!(
                nux_artboard_instance_set_text_runs(instance, &batch, ptr::null_mut()),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_semantic_node_for_text_run(player, snapshot, view, &mut found),
                NuxStatus::HandleMismatch
            );
            assert_eq!(found, 0);
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            nux_player_free(player);
            nux_artboard_instance_free(instance);
            nux_file_free(file);
        }
    }

    #[test]
    fn capture_rejects_over_budget_clip_and_recovers_without_partial_handle() {
        use nuxie::runtime::{
            generated::{core_registry::CoreRegistry, layout_component_base::LayoutComponentBase},
            math::path_types::PathDirection,
        };
        let root = std::env::var_os("RIVE_RUNTIME_DIR")
            .unwrap_or_else(|| "/Users/levi/dev/oss/rive-runtime".into());
        let bytes = std::fs::read(
            std::path::PathBuf::from(root).join("tests/unit_tests/assets/semantic/simpsons.riv"),
        )
        .unwrap();
        let mut file = ptr::null_mut();
        let mut instance = ptr::null_mut();
        let mut player = ptr::null_mut();
        unsafe {
            assert_eq!(
                nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);
            assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
            let native = (&(*player).artboard).instance.borrow().native_handle();
            assert!(CoreRegistry::set_bool_handle(
                &native.core_handle(),
                LayoutComponentBase::CLIP_PROPERTY_KEY.into(),
                true
            ));
            let step = NuxPlayerStep {
                struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
                ..Default::default()
            };
            let mut result = ptr::null_mut();
            assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
            let mut scheduling = NuxPlayerSchedulingInfo {
                struct_size: std::mem::size_of::<NuxPlayerSchedulingInfo>() as u32,
                ..Default::default()
            };
            assert_eq!(
                nux_player_step_result_scheduling(result, &mut scheduling),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_acknowledge_presented(player, scheduling.render_revision),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
            let mut snapshot = ptr::null_mut();
            assert_eq!(
                nux_player_semantic_snapshot(player, &mut snapshot),
                NuxStatus::Ok
            );
            assert!(
                !(*snapshot).nodes.is_empty(),
                "fixture must expose semantic controls"
            );
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            // Replace the already-built rendered clip with an equivalent, valid
            // nonzero path that exceeds the semantic computation budget.
            native.with_artboard_mut(|artboard| {
                let bounds = artboard.bounds();
                let mut path = artboard.local_path().unwrap();
                path.rewind();
                for _ in 0..5000 {
                    path.add_rect(bounds, PathDirection::Clockwise);
                }
            });
            snapshot = ptr::dangling_mut();
            assert_eq!(
                nux_player_semantic_snapshot(player, &mut snapshot),
                NuxStatus::LimitExceeded
            );
            assert!(
                snapshot.is_null(),
                "failure must never publish a partial capture"
            );
            native.with_artboard_mut(|artboard| {
                let bounds = artboard.bounds();
                let mut path = artboard.local_path().unwrap();
                path.rewind();
                path.add_rect(bounds, PathDirection::Clockwise);
            });
            assert_eq!(
                nux_player_semantic_snapshot(player, &mut snapshot),
                NuxStatus::Ok
            );
            assert!(!(*snapshot).nodes.is_empty());
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            assert_eq!(nux_player_free(player), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(file), NuxStatus::Ok);
        }
    }

    #[test]
    fn bounded_copy_owns_text_and_omits_obscured_values() {
        let mut source = vec![SemanticsDiffNode {
            label: "Password".into(),
            value: "private".into(),
            state_flags: SemanticState::OBSCURED.0,
            ..Default::default()
        }];
        let capture = copy_nodes(&source).unwrap();
        source[0].label.clear();
        assert_eq!(capture[0].label, "Password");
        assert_eq!(capture[0].value, "");
        assert_eq!(source[0].value, "private");
        assert_eq!(
            copy_nodes(&vec![SemanticsDiffNode::default(); MAX_NODES + 1]).unwrap_err(),
            NuxStatus::LimitExceeded
        );
        source[0].hint = "x".repeat(MAX_TEXT_BYTES);
        assert_eq!(copy_nodes(&source).unwrap_err(), NuxStatus::LimitExceeded);
    }

    #[test]
    fn snapshot_handle_enforces_lifetime_and_creator_thread() {
        let snapshot = Box::into_raw(Box::new(NuxSemanticSnapshot {
            occurrence: std::rc::Weak::new(),
            render_revision: 7,
            tree_version: 2,
            actions: vec![0],
            node_regions: vec![-1],
            regions: Vec::new(),
            region_constraints: Vec::new(),
            engine_scroll_ids: Vec::new(),
            nodes: vec![SemanticsDiffNode {
                label: "Continue".into(),
                ..Default::default()
            }],
        }));
        register_handle(
            snapshot,
            HandleKind::SemanticSnapshot,
            std::thread::current().id(),
        );
        let address = snapshot as usize;
        let wrong_thread = std::thread::spawn(move || unsafe {
            nux_semantic_snapshot_free(address as *mut NuxSemanticSnapshot)
        })
        .join()
        .unwrap();
        assert_eq!(wrong_thread, NuxStatus::WrongThread);
        let mut view = NuxSemanticNodeView {
            struct_size: std::mem::size_of::<NuxSemanticNodeView>() as u32,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_semantic_snapshot_node(snapshot, 0, &mut view),
                NuxStatus::Ok
            );
            assert_eq!(
                std::slice::from_raw_parts(view.label.data.cast::<u8>(), view.label.len),
                b"Continue"
            );
            assert_eq!(
                nux_semantic_snapshot_node(snapshot, 1, &mut view),
                NuxStatus::NotFound
            );
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
            assert_ne!(
                nux_semantic_snapshot_node(snapshot, 0, &mut view),
                NuxStatus::Ok
            );
            assert_eq!(nux_semantic_snapshot_free(ptr::null_mut()), NuxStatus::Ok);
        }
    }
}

#[cfg(test)]
#[path = "field_read_tests.rs"]
mod field_read_tests;

#[cfg(test)]
#[path = "scroll_region_tests.rs"]
mod scroll_region_tests;

#[cfg(test)]
#[path = "semantic_reveal_tests.rs"]
mod semantic_reveal_tests;

#[cfg(test)]
#[path = "semantic_bounds_capture_tests.rs"]
mod semantic_bounds_capture_tests;
