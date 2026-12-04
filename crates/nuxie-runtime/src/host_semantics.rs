//! Typed host observations over settled translated artboard occurrences.
//!
//! This module deliberately retains no parallel scene graph. Every read walks
//! the exact occurrence handles owned by the translated runtime, and every
//! write goes through the generated property callback path of that owner.

use std::{collections::HashSet, ops::Range};

use nuxie_render_api::{Aabb, Mat2D, Vec2D};

use crate::{
    ArtboardInstance, RuntimeGeometryHitOccurrence, RuntimeGeometryHitPathSegment,
    RuntimeListRowKey, StateMachineEventContext, StateMachineInputKind,
    mechanical_port::source::{
        animation::{
            nested_state_machine::NestedStateMachine,
            state_machine_instance::RuntimeStateMachineInstanceHandle,
        },
        artboard::{Artboard, RuntimeArtboardInstanceHandle, RuntimeArtboardInstanceWeakHandle},
        artboard_component_list::ArtboardComponentList,
        assets::image_asset::ImageAsset,
        constraints::scrolling::{scroll_constraint::ScrollConstraint, scroll_physics},
        core::{CoreHandle, field_types::core_string_type::CoreStringType},
        drawable::{Drawable, RuntimeDrawableOccurrence},
        generated::{
            assets::drawable_asset_base::DrawableAssetBase,
            core_registry::{CoreCapabilities, CoreRegistry},
        },
        math::{
            aabb::Aabb as NativeAabb, mat2d::Mat2D as NativeMat2D, vec2d::Vec2D as NativeVec2D,
        },
        semantic::semantic_role::SemanticRole,
        text::{
            cursor::{Cursor, CursorPosition},
            fully_shaped_text::FullyShapedText,
            text::{StyledText, Text},
        },
        text_engine::TextOverflow,
        viewmodel::viewmodel_instance_boolean::ViewModelInstanceBoolean,
    },
};

/// One exact descent edge from a root artboard to a mounted child occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeArtboardOccurrenceSegment {
    NestedArtboard {
        host_local_id: usize,
    },
    ComponentListItem {
        host_local_id: usize,
        item_index: usize,
        /// Stable identity of the retained list item handle at observation time.
        occurrence_identity: u64,
    },
}

/// Opaque equality token for settled semantic geometry in one occurrence.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SemanticGeometryRevision {
    occurrence_identity: u64,
    fingerprint: u64,
}

impl std::fmt::Debug for SemanticGeometryRevision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SemanticGeometryRevision(..)")
    }
}

/// Solved border box retained by one translated `LayoutComponent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RuntimeLayoutBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// One currently retained child Artboard occurrence owned by an exact
/// `NestedArtboard` or `ArtboardComponentList` host.
///
/// Cloning this value copies only weak occurrence identity and mount fences;
/// it never extends the translated host's child lifetime, instantiates a
/// fallback child, or copies scene state. Every observation and write
/// revalidates the complete translated host path, so a detached nested child
/// or a virtualized list row reused for another item fails closed.
#[derive(Clone)]
pub struct RuntimeNestedArtboardOccurrence {
    native: RuntimeArtboardInstanceWeakHandle,
    instance_identity: u64,
    mounts: Vec<RuntimeNestedArtboardMount>,
}

#[derive(Clone)]
struct RuntimeNestedArtboardMount {
    parent: RuntimeArtboardInstanceWeakHandle,
    host: CoreHandle,
    list_item: Option<CoreHandle>,
    child: RuntimeArtboardInstanceWeakHandle,
}

impl RuntimeNestedArtboardMount {
    fn is_current(&self) -> bool {
        let Some(parent) = self.parent.upgrade() else {
            return false;
        };
        let host_is_mounted = parent.with_artboard(|parent| {
            parent
                .base
                .objects()
                .iter()
                .flatten()
                .any(|object| object == &self.host)
        });
        if !host_is_mounted {
            return false;
        }
        let current = if let Some(expected_item) = self.list_item.as_ref() {
            self.host
                .with_downcast::<ArtboardComponentList, _>(|list| {
                    list.row_instance_for_item(expected_item)
                })
                .flatten()
        } else {
            self.host
                .with(|object| object.as_nested_artboard()?.artboard_instance_default())
                .flatten()
        };
        current.is_some_and(|current| current.downgrade().ptr_eq(&self.child))
    }
}

impl std::fmt::Debug for RuntimeNestedArtboardOccurrence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeNestedArtboardOccurrence")
            .field("instance_identity", &self.instance_identity())
            .field("artboard_dimensions", &self.artboard_dimensions())
            .finish()
    }
}

impl RuntimeNestedArtboardOccurrence {
    fn from_native(
        native: RuntimeArtboardInstanceHandle,
        mounts: Vec<RuntimeNestedArtboardMount>,
    ) -> Self {
        Self {
            instance_identity: retained_occurrence_identity(&native.core_handle()),
            native: native.downgrade(),
            mounts,
        }
    }

    /// Whether this exact child is still mounted at every retained host edge.
    pub fn is_current(&self) -> bool {
        self.native.upgrade().is_some()
            && self
                .mounts
                .iter()
                .all(RuntimeNestedArtboardMount::is_current)
    }

    fn current_native(&self) -> Option<RuntimeArtboardInstanceHandle> {
        self.is_current().then(|| self.native.upgrade()).flatten()
    }

    /// The object at `local_id` in this occurrence, while it is mounted.
    pub(crate) fn object_handle(&self, local_id: usize) -> Option<CoreHandle> {
        let native = self.current_native()?;
        let local_id = u32::try_from(local_id).ok()?;
        native.with_artboard(|artboard| artboard.base.resolve_handle(local_id))
    }

    /// This occurrence's artboard, while it is mounted.
    pub(crate) fn artboard(&self) -> Option<RuntimeArtboardInstanceHandle> {
        self.current_native()
    }

    /// The object that hosts this occurrence in the artboard above it, while
    /// it is mounted.
    pub(crate) fn host(&self) -> Option<CoreHandle> {
        self.current_native()?;
        self.mounts.last().map(|mount| mount.host.clone())
    }

    /// The list item of the row this occurrence is, when its host is a list,
    /// while it is mounted.
    pub(crate) fn host_list_item(&self) -> Option<CoreHandle> {
        self.current_native()?;
        self.mounts.last()?.list_item.clone()
    }

    /// Opaque identity of this exact retained occurrence.
    pub fn instance_identity(&self) -> u64 {
        self.instance_identity
    }

    pub fn artboard_dimensions(&self) -> Option<(f32, f32)> {
        let native = self.current_native()?;
        Some(native.with_artboard(|artboard| {
            (artboard.base.layout_width(), artboard.base.layout_height())
        }))
    }

    /// Set the translated Artboard's width and height through its generated
    /// callbacks. The result reports whether either exact value changed.
    pub fn set_artboard_dimensions(&mut self, width: f32, height: f32) -> bool {
        let Some(native) = self.current_native() else {
            return false;
        };
        let (current_width, current_height) =
            native.with_artboard(|artboard| (artboard.base.width(), artboard.base.height()));
        let width_changed = current_width != width;
        let height_changed = current_height != height;
        // `set_size` uses the translated occurrence setter, which releases
        // the Artboard borrow before synchronous root-layout callbacks re-enter
        // this same owner.
        native.set_size(width, height);
        width_changed || height_changed
    }

    /// Read a string from this exact, still-mounted occurrence.
    pub fn string_property(&self, local_id: usize, key: u16) -> Option<String> {
        if CoreRegistry::property_field_id(i32::from(key)) != CoreStringType::ID {
            return None;
        }
        let object = self.object_handle(local_id)?;
        let supported = object
            .with(|object| CoreRegistry::object_supports_property(object, u32::from(key)))
            .unwrap_or(false);
        if !supported {
            return None;
        }
        CoreRegistry::get_string_handle(&object, i32::from(key))
    }

    /// Change a string through its generated callback without changing the
    /// source Artboard or another mounted occurrence. Returns whether it changed.
    pub fn set_string_property(
        &mut self,
        local_id: usize,
        key: u16,
        value: impl Into<String>,
    ) -> bool {
        if CoreRegistry::property_field_id(i32::from(key)) != CoreStringType::ID {
            return false;
        }
        let Some(object) = self.object_handle(local_id) else {
            return false;
        };
        let supported = object
            .with(|object| CoreRegistry::object_supports_property(object, u32::from(key)))
            .unwrap_or(false);
        if !supported {
            return false;
        }
        let Some(before) = CoreRegistry::get_string_handle(&object, i32::from(key)) else {
            return false;
        };
        let value = value.into();
        if before == value || !CoreRegistry::set_string_handle(&object, i32::from(key), value) {
            return false;
        }
        CoreRegistry::get_string_handle(&object, i32::from(key))
            .is_some_and(|after| after != before)
    }

    pub fn set_double_property(&mut self, local_id: usize, key: u16, value: f32) -> bool {
        let Some(object) = self.object_handle(local_id) else {
            return false;
        };
        let supported = object
            .with(|object| CoreRegistry::object_supports_property(object, u32::from(key)))
            .unwrap_or(false);
        if !supported {
            return false;
        }
        let Some(before) = CoreRegistry::get_double_handle(&object, i32::from(key)) else {
            return false;
        };
        if before == value || !CoreRegistry::set_double_handle(&object, i32::from(key), value) {
            return false;
        }
        CoreRegistry::get_double_handle(&object, i32::from(key))
            .is_some_and(|after| after != before)
    }

    pub fn set_color_property(&mut self, local_id: usize, key: u16, value: u32) -> bool {
        let Some(object) = self.object_handle(local_id) else {
            return false;
        };
        let supported = object
            .with(|object| CoreRegistry::object_supports_property(object, u32::from(key)))
            .unwrap_or(false);
        if !supported {
            return false;
        }
        let value = value as i32;
        let Some(before) = CoreRegistry::get_color_handle(&object, i32::from(key)) else {
            return false;
        };
        if before == value || !CoreRegistry::set_color_handle(&object, i32::from(key), value) {
            return false;
        }
        CoreRegistry::get_color_handle(&object, i32::from(key)).is_some_and(|after| after != before)
    }

    pub fn update_components(&mut self) -> bool {
        self.current_native()
            .is_some_and(|native| native.update_pass(true))
    }
}

/// World-space endpoints of one caret in the exact settled Text occurrence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretGeometry {
    pub top: Vec2D,
    pub bottom: Vec2D,
}

/// Read-only state of one exact translated `ScrollConstraint` occurrence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RuntimeScrollConstraintSnapshot {
    pub constraint_local_id: usize,
    /// The constraint's whole-file record position. None when its source
    /// carries no file-record identity, as after a per-artboard replacement.
    pub constraint_authored_id: Option<u32>,
    pub content_local_id: usize,
    /// The content's whole-file record position, None as above.
    pub content_authored_id: Option<u32>,
    pub offset: (f32, f32),
    pub lower_bound: (f32, f32),
    pub upper_bound: (f32, f32),
    pub clamped_offset: (f32, f32),
    pub physics_present: bool,
    pub physics_running: bool,
    pub velocity: (f32, f32),
    pub scroll_active: bool,
}

/// One exact drawable occurrence and its settled world-space bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeGeometryHit {
    pub path: Vec<RuntimeGeometryHitPathSegment>,
    pub occurrence: Vec<RuntimeGeometryHitOccurrence>,
    pub bounds: Aabb,
    pub text_value: Option<String>,
}

impl StateMachineEventContext {
    /// Preserve the exact rendered occurrence that caused a pointer event.
    pub fn from_geometry_hit(hit: &RuntimeGeometryHit) -> Self {
        Self::new(hit.path.clone(), hit.occurrence.clone())
    }
}

/// One retained `Text` drawable occurrence and its resolved value.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeSemanticTextHit {
    pub path: Vec<RuntimeGeometryHitPathSegment>,
    pub occurrence: Vec<RuntimeGeometryHitOccurrence>,
    pub bounds: Aabb,
    pub value: String,
}

/// A host-supplied intrinsic image size conflicts with the exact asset owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeImageDimensionConflict {
    asset_global: u32,
    expected: (u32, u32),
    actual: (u32, u32),
}

impl std::fmt::Display for RuntimeImageDimensionConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "image asset {} has registered dimensions {}x{} but received {}x{}",
            self.asset_global, self.expected.0, self.expected.1, self.actual.0, self.actual.1,
        )
    }
}

impl std::error::Error for RuntimeImageDimensionConflict {}

fn native_to_render_matrix(value: NativeMat2D) -> Mat2D {
    Mat2D(*value.values())
}

fn native_to_render_bounds(value: NativeAabb) -> Aabb {
    Aabb::new(value.left(), value.top(), value.right(), value.bottom())
}

fn render_to_native_point(value: Vec2D) -> NativeVec2D {
    NativeVec2D::new(value.x, value.y)
}

fn transform_bounds(bounds: NativeAabb, transform: NativeMat2D) -> Aabb {
    native_to_render_bounds(transform.map_bounding_box(bounds))
}

fn semantic_bounds(bounds: NativeAabb, transform: NativeMat2D) -> Option<Aabb> {
    if bounds.is_empty_or_nan() {
        return None;
    }
    let world_bounds = transform.map_bounding_box(bounds);
    if world_bounds.is_empty_or_nan() {
        return None;
    }
    Some(native_to_render_bounds(world_bounds))
}

pub(crate) fn source_artboard_global_id(artboard: &RuntimeArtboardInstanceHandle) -> Option<u32> {
    let source = artboard.with_artboard(|artboard| artboard.base.artboard_source_handle())?;
    source.source_global_id()
}

fn source_object_global_id(
    artboard: &RuntimeArtboardInstanceHandle,
    local_id: usize,
) -> Option<u32> {
    let source = artboard.with_artboard(|artboard| artboard.base.artboard_source_handle())?;
    let source_object = source
        .with_downcast::<Artboard, _>(|source| source.objects().get(local_id).cloned())
        .flatten()
        .flatten()?;
    source_object.source_global_id()
}

fn local_id_for_handle(
    artboard: &RuntimeArtboardInstanceHandle,
    handle: &CoreHandle,
) -> Option<usize> {
    artboard.with_artboard(|artboard| usize::try_from(artboard.object_index(handle)).ok())
}

pub(crate) fn retained_occurrence_identity(handle: &CoreHandle) -> u64 {
    let (arena, slot, generation) = handle.identity_key();
    let mut value = 0xcbf2_9ce4_8422_2325u64;
    for part in [arena as u64, slot as u64, generation] {
        value ^= part;
        value = value.wrapping_mul(0x100_0000_01b3);
    }
    value
}

fn source_artboard_name(artboard: &RuntimeArtboardInstanceHandle) -> Option<String> {
    let source = artboard.with_artboard(|artboard| artboard.base.artboard_source_handle())?;
    source.with_downcast::<Artboard, _>(|source| source.base.name().to_owned())
}

fn retained_child_artboards(
    artboard: &RuntimeArtboardInstanceHandle,
) -> Vec<RuntimeNestedArtboardMount> {
    // The translated Artboard's private `artboard_hosts` vector is populated
    // while walking this authored object array. Filter that same array instead
    // of concatenating its type-specific caches, which would reorder an
    // authored NestedArtboard/List/NestedArtboard sequence.
    let hosts = artboard.with_artboard(|artboard| artboard.base.objects().to_vec());
    let mut children = Vec::new();
    for host in hosts.into_iter().flatten() {
        if let Some(nested) = host
            .with(|object| object.as_nested_artboard()?.artboard_instance_default())
            .flatten()
        {
            children.push(RuntimeNestedArtboardMount {
                parent: artboard.downgrade(),
                host,
                list_item: None,
                child: nested.downgrade(),
            });
            continue;
        }
        if let Some(retained) = host.with_downcast::<ArtboardComponentList, _>(|list| {
            (0..list.artboard_count())
                .filter_map(|index| {
                    Some((
                        list.list_item(index as i32)?,
                        list.artboard_instance(index as i32)?,
                    ))
                })
                .collect::<Vec<_>>()
        }) {
            children.extend(retained.into_iter().map(|(list_item, child)| {
                RuntimeNestedArtboardMount {
                    parent: artboard.downgrade(),
                    host: host.clone(),
                    list_item: Some(list_item),
                    child: child.downgrade(),
                }
            }));
        }
    }
    children
}

fn collect_nested_artboards_named(
    artboard: &RuntimeArtboardInstanceHandle,
    source_name: &str,
    ancestors: &mut HashSet<(usize, usize, u64)>,
    mounts: &mut Vec<RuntimeNestedArtboardMount>,
    output: &mut Vec<RuntimeNestedArtboardOccurrence>,
) {
    for mount in retained_child_artboards(artboard) {
        let Some(child) = mount.child.upgrade() else {
            continue;
        };
        mounts.push(mount);
        if source_artboard_name(&child).as_deref() == Some(source_name) {
            output.push(RuntimeNestedArtboardOccurrence::from_native(
                child.clone(),
                mounts.clone(),
            ));
        }
        let identity = child.core_handle().identity_key();
        if ancestors.insert(identity) {
            collect_nested_artboards_named(&child, source_name, ancestors, mounts, output);
            ancestors.remove(&identity);
        }
        mounts.pop();
    }
}

fn snapshot_scroll_constraint(
    artboard: &RuntimeArtboardInstanceHandle,
    constraint_local_id: usize,
    handle: &CoreHandle,
) -> Option<RuntimeScrollConstraintSnapshot> {
    handle
        .with_downcast::<ScrollConstraint, _>(|constraint| {
            let content = constraint.content_handle()?;
            let content_local_id = local_id_for_handle(artboard, &content)?;
            let physics = constraint.physics();
            let physics_running = physics.as_ref().is_some_and(|physics| {
                physics
                    .with(|physics| {
                        scroll_physics::from_core(physics).is_some_and(|p| p.is_running())
                    })
                    .unwrap_or(false)
            });
            Some(RuntimeScrollConstraintSnapshot {
                constraint_local_id,
                constraint_authored_id: source_object_global_id(artboard, constraint_local_id),
                content_local_id,
                content_authored_id: source_object_global_id(artboard, content_local_id),
                offset: (constraint.offset_x(), constraint.offset_y()),
                lower_bound: (constraint.max_offset_x(), constraint.max_offset_y()),
                upper_bound: (constraint.min_offset_x(), constraint.min_offset_y()),
                clamped_offset: (constraint.clamped_offset_x(), constraint.clamped_offset_y()),
                physics_present: physics.is_some(),
                physics_running,
                velocity: (constraint.velocity_x(), constraint.velocity_y()),
                scroll_active: constraint.scroll_active(),
            })
        })
        .flatten()
}

fn scroll_snapshots(
    artboard: &RuntimeArtboardInstanceHandle,
) -> Vec<RuntimeScrollConstraintSnapshot> {
    let objects = artboard.with_artboard(|artboard| artboard.objects().to_vec());
    objects
        .into_iter()
        .enumerate()
        .filter_map(|(local_id, object)| snapshot_scroll_constraint(artboard, local_id, &object?))
        .collect()
}

impl ArtboardInstance {
    /// Opaque identity of this exact retained root occurrence.
    pub fn instance_identity(&self) -> u64 {
        retained_occurrence_identity(&self.native_handle().core_handle())
    }

    /// Visit retained nested and component-list children in translated host
    /// order, depth first, and return every occurrence whose exact source
    /// Artboard has `source_artboard_name`.
    pub fn nested_artboard_occurrences_named(
        &self,
        source_artboard_name: &str,
    ) -> Vec<RuntimeNestedArtboardOccurrence> {
        let root = self.native_handle();
        let mut ancestors = HashSet::from([root.core_handle().identity_key()]);
        let mut mounts = Vec::new();
        let mut output = Vec::new();
        collect_nested_artboards_named(
            &root,
            source_artboard_name,
            &mut ancestors,
            &mut mounts,
            &mut output,
        );
        output
    }

    /// Resolve an observed nested/list hit path into a weak, mount-fenced
    /// occurrence. An empty path denotes the root, not a nested occurrence.
    pub fn nested_artboard_occurrence(
        &self,
        path: &[RuntimeArtboardOccurrenceSegment],
    ) -> Option<RuntimeNestedArtboardOccurrence> {
        if path.is_empty() {
            return None;
        }
        let mut parent = self.native_handle();
        let mut mounts = Vec::with_capacity(path.len());
        for segment in path {
            let child = resolve_occurrence_artboard(&parent, std::slice::from_ref(segment))?;
            let host_local_id = match *segment {
                RuntimeArtboardOccurrenceSegment::NestedArtboard { host_local_id }
                | RuntimeArtboardOccurrenceSegment::ComponentListItem { host_local_id, .. } => {
                    host_local_id
                }
            };
            let host = parent.with_artboard(|root| {
                root.base.resolve_handle(u32::try_from(host_local_id).ok()?)
            })?;
            let list_item = match *segment {
                RuntimeArtboardOccurrenceSegment::NestedArtboard { .. } => None,
                RuntimeArtboardOccurrenceSegment::ComponentListItem { item_index, .. } => {
                    let index = i32::try_from(item_index).ok()?;
                    Some(host.with_downcast::<ArtboardComponentList, _>(|list| {
                        list.list_item(index)
                    })??)
                }
            };
            mounts.push(RuntimeNestedArtboardMount {
                parent: parent.downgrade(),
                host,
                list_item,
                child: child.downgrade(),
            });
            parent = child;
        }
        Some(RuntimeNestedArtboardOccurrence::from_native(parent, mounts))
    }

    /// Resolve a path of nested artboard hosts, as a reported event's path
    /// carries it, into a weak, mount-fenced occurrence. Each segment names a
    /// host by its local id in the artboard the path has reached, together
    /// with that artboard's file-global id. None when the path is empty, or
    /// a segment names no object, an object that hosts no nested artboard,
    /// or an artboard other than the one the path has reached, or the hosted
    /// occurrence is not mounted.
    pub fn nested_artboard_occurrence_on_path(
        &self,
        path: &[RuntimeGeometryHitPathSegment],
    ) -> Option<RuntimeNestedArtboardOccurrence> {
        self.nested_artboard_occurrence_on_keyed_path(path, &[])
    }

    /// Resolve a path that may pass through keyed list rows, as a report
    /// from a keyed row carries it, into a weak, mount-fenced occurrence.
    /// Each segment names a host by its local id in the artboard the path
    /// has reached, with that artboard's file-global id: a nested artboard,
    /// or a keyed list, whose row is named by the next of `rows`, which must
    /// name the same host. None when the path is empty; when a segment names
    /// no object, an object that hosts nothing, or an artboard other than the
    /// one the path has reached; when a keyed list step has no row key, or a
    /// row key names a nested artboard step, a list that is not keyed or a
    /// key not mounted there; when row keys are left over; or when the
    /// occurrence reached is not mounted.
    pub fn nested_artboard_occurrence_on_keyed_path(
        &self,
        path: &[RuntimeGeometryHitPathSegment],
        rows: &[RuntimeListRowKey],
    ) -> Option<RuntimeNestedArtboardOccurrence> {
        if path.is_empty() {
            return None;
        }
        let mut rows = rows.iter().peekable();
        let mut parent = self.native_handle();
        let mut mounts = Vec::with_capacity(path.len());
        for segment in path {
            if source_artboard_global_id(&parent) != Some(segment.artboard_global_id) {
                return None;
            }
            let host = parent.with_artboard(|artboard| {
                artboard
                    .base
                    .resolve_handle(u32::try_from(segment.local_id).ok()?)
            })?;
            let names_row = rows.peek().is_some_and(|row| {
                row.artboard_global_id == segment.artboard_global_id
                    && row.host_local_id == segment.local_id
            });
            let nested = host
                .with(|object| {
                    object
                        .as_nested_artboard()
                        .map(|nested| nested.artboard_instance_default())
                })
                .flatten();
            let (child, list_item) = match nested {
                Some(child) => {
                    if names_row {
                        return None;
                    }
                    (child?, None)
                }
                None => {
                    let row = rows.next().filter(|_| names_row)?;
                    let (item, child) = host
                        .with_downcast::<ArtboardComponentList, _>(|list| {
                            list.is_keyed().then(|| list.keyed_row(&row.key)).flatten()
                        })
                        .flatten()?;
                    (child, Some(item))
                }
            };
            mounts.push(RuntimeNestedArtboardMount {
                parent: parent.downgrade(),
                host,
                list_item,
                child: child.downgrade(),
            });
            parent = child;
        }
        if rows.next().is_some() {
            return None;
        }
        Some(RuntimeNestedArtboardOccurrence::from_native(parent, mounts))
    }

    pub fn scroll_constraint_occurrences(&self) -> Vec<RuntimeScrollConstraintSnapshot> {
        scroll_snapshots(&self.native_handle())
    }

    pub fn scroll_constraint_for_content(
        &self,
        content_local_id: usize,
    ) -> Option<RuntimeScrollConstraintSnapshot> {
        self.scroll_constraint_occurrences()
            .into_iter()
            .find(|snapshot| snapshot.content_local_id == content_local_id)
    }

    pub fn scroll_constraint_for_authored_id(
        &self,
        constraint_authored_id: u32,
    ) -> Option<RuntimeScrollConstraintSnapshot> {
        self.scroll_constraint_occurrences()
            .into_iter()
            .find(|snapshot| snapshot.constraint_authored_id == Some(constraint_authored_id))
    }

    pub fn scroll_constraint_for_content_authored_id(
        &self,
        content_authored_id: u32,
    ) -> Option<RuntimeScrollConstraintSnapshot> {
        self.scroll_constraint_occurrences()
            .into_iter()
            .find(|snapshot| snapshot.content_authored_id == Some(content_authored_id))
    }

    pub fn layout_bounds(&self, local_id: usize) -> Option<RuntimeLayoutBounds> {
        let bounds = self.object_handle(local_id)?.with(|object| {
            object
                .as_layout_component()
                .map(|layout| layout.layout_bounds())
        })??;
        Some(RuntimeLayoutBounds {
            x: bounds.left(),
            y: bounds.top(),
            width: bounds.width(),
            height: bounds.height(),
        })
    }

    pub fn world_transform(&mut self, local_id: usize) -> Option<Mat2D> {
        self.update_components();
        let transform = self.object_handle(local_id)?.with(|object| {
            object
                .as_world_transform_component()
                .map(|component| component.world_transform())
        })??;
        Some(native_to_render_matrix(transform))
    }

    /// The translated constraint owner applies scroll directly to the retained
    /// world transform, so this is an observation of that same canonical value.
    pub fn world_transform_with_scroll(&mut self, local_id: usize) -> Option<Mat2D> {
        self.world_transform(local_id)
    }

    pub fn world_bounds(&mut self, local_id: usize) -> Option<Aabb> {
        self.update_components();
        let handle = self.object_handle(local_id)?;
        let (bounds, world, render_opacity) = handle.with(|object| {
            Some((
                object.semantic_provider_local_bounds()?,
                object.as_world_transform_component()?.world_transform(),
                object.as_transform_component()?.render_opacity(),
            ))
        })??;
        if !(render_opacity > 0.0) {
            return None;
        }
        semantic_bounds(bounds, world)
    }

    pub fn scrolled_layout_bounds(&mut self, local_id: usize) -> Option<RuntimeLayoutBounds> {
        self.update_components();
        let layout = self.layout_bounds(local_id)?;
        let queried = self.object_handle(local_id)?;
        let mut child = queried.clone();
        let mut current = queried.with(|object| object.component_parent_handle())?;
        let mut displacement = NativeVec2D::default();
        while let Some(ancestor) = current {
            let child_world = child.with(|object| {
                object
                    .as_world_transform_component()
                    .map(|component| component.world_transform())
            })??;
            let (constraints, parent) = ancestor.with(|object| {
                let transform = object.as_transform_component()?;
                Some((
                    transform.constraints().to_vec(),
                    object.component_parent_handle(),
                ))
            })??;
            for constraint in constraints {
                // As drawn: an RTL CSS viewport mirrors its offset.
                let offset = constraint.with_downcast::<ScrollConstraint, _>(|scroll| {
                    let displacement = scroll.displacement();
                    NativeVec2D::new(displacement.x, displacement.y)
                });
                if let Some(offset) = offset {
                    // `constrainChild` post-multiplies this translation onto
                    // the direct branch child's exact world matrix. Its
                    // translation changes, but its linear part does not.
                    let values = child_world.values();
                    displacement.x += values[0].mul_add(offset.x, values[2] * offset.y);
                    displacement.y += values[1].mul_add(offset.x, values[3] * offset.y);
                }
            }
            child = ancestor;
            current = parent;
        }
        Some(RuntimeLayoutBounds {
            x: layout.x + displacement.x,
            y: layout.y + displacement.y,
            ..layout
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GeometryVisibility {
    Visible,
    Retained,
}

fn drawable_chain(
    artboard: &RuntimeArtboardInstanceHandle,
    visibility: GeometryVisibility,
) -> Vec<RuntimeDrawableOccurrence> {
    if visibility == GeometryVisibility::Retained {
        return artboard
            .with_artboard(|artboard| artboard.objects().to_vec())
            .into_iter()
            .flatten()
            .filter(|handle| {
                handle
                    .with(|object| object.as_drawable().is_some())
                    .unwrap_or(false)
            })
            .map(RuntimeDrawableOccurrence::authored)
            .collect();
    }
    let mut result = Vec::new();
    let mut current = artboard.with_artboard(|artboard| artboard.base.first_drawable());
    while let Some(drawable) = current {
        current = drawable.with(Drawable::prev_drawable).flatten();
        if drawable.will_draw() {
            result.push(drawable);
        }
    }
    result
}

/// Our layer (docs/CSS_LAYOUT.md, 4): a CSS box paints itself, so a box
/// whose own paints include a visible one is geometry, as a painted shape
/// is. Retained geometry counts every CSS box with paints.
fn css_box_paints(
    object: &dyn crate::source::core::CoreObject,
    visibility: GeometryVisibility,
) -> bool {
    let Some(layout) = object.as_layout_component() else {
        return false;
    };
    if !layout.is_css_mode() || object.as_artboard().is_some() {
        return false;
    }
    let paints = object
        .as_shape_paint_container()
        .map(|container| container.shape_paints().to_vec())
        .unwrap_or_default();
    if visibility == GeometryVisibility::Retained {
        return !paints.is_empty();
    }
    let opacity = object
        .as_drawable()
        .map_or(0.0, |drawable| drawable.render_opacity());
    opacity.is_finite()
        && opacity > 0.0
        && paints.iter().any(|paint| layout.css_own_paint_draws(paint))
}

/// Geometry bounds in root space, optionally clipped from an owner outward.
fn geometry_visible_bounds(
    clip_owner: &CoreHandle,
    bounds: NativeAabb,
    artboard_to_root: NativeMat2D,
    clip: bool,
    spaces: &[(CoreHandle, NativeMat2D)],
) -> Option<NativeAabb> {
    // An empty shape's local bounds are the inverted expansion sentinel;
    // transforming it would turn it into a huge rectangle.
    if bounds.is_empty_or_nan() {
        return None;
    }
    if !clip {
        return Some(artboard_to_root.map_bounding_box(bounds));
    }
    let corners = [
        NativeVec2D::new(bounds.left(), bounds.top()),
        NativeVec2D::new(bounds.right(), bounds.top()),
        NativeVec2D::new(bounds.right(), bounds.bottom()),
        NativeVec2D::new(bounds.left(), bounds.bottom()),
    ]
    .map(|point| artboard_to_root * point);
    let visible = crate::source::semantic::semantic_provider::rendered_geometry_visible_bounds(
        clip_owner, corners, spaces,
    )?;
    Some(NativeAabb::new(
        visible.min_x,
        visible.min_y,
        visible.max_x,
        visible.max_y,
    ))
}

fn css_box_visible_bounds(
    handle: &CoreHandle,
    artboard_to_root: NativeMat2D,
    clip: bool,
    spaces: &[(CoreHandle, NativeMat2D)],
) -> Option<NativeAabb> {
    let bounds = handle
        .with_mut(|object| {
            let layout = object.as_layout_component_mut()?;
            let mut bounds = NativeAabb::default();
            layout.painted_world_bounds(&mut bounds);
            Some(bounds)
        })
        .flatten()?;
    geometry_visible_bounds(handle, bounds, artboard_to_root, clip, spaces)
}

/// Whether a painted CSS box's own paint covers `point` (in its artboard),
/// before ancestor clipping in the shared rendered clip walker.
fn css_box_paints_at(handle: &CoreHandle, point: NativeVec2D) -> bool {
    handle
        .with(|object| {
            let layout = object.as_layout_component()?;
            let mut inverse = NativeMat2D::identity();
            if !layout
                .base
                .base
                .base
                .base
                .world_transform()
                .invert(&mut inverse)
            {
                return None;
            }
            Some(layout.css_paint_contains(inverse * point))
        })
        .flatten()
        .unwrap_or(false)
}

/// Test the drawable itself in drawing space. Host geometry applies the
/// rendered clip walker separately, without the interaction parent chain.
fn authored_geometry_contains_point(handle: &CoreHandle, point: NativeVec2D) -> bool {
    handle
        .with_mut(|object| {
            // The drawable's own answer to whether it is shown, as the draw
            // and the interaction hit test ask it (`Drawable::is_hidden`,
            // widened by a layout box's collapse).
            if object.as_drawable().is_none() || object.drawable_is_hidden() {
                return false;
            }
            if let Some(shape) = object.as_shape_mut() {
                return shape.hit_test_aabb(point) && shape.hit_test_hi_fi(point, 2.0);
            }
            if let Some(input) = object.as_text_input_mut() {
                return input.contains_point(point);
            }
            // Text keeps its bounds-based selection from the query's
            // prefilter. Its native point test adds only the parent chain.
            if object.as_text().is_some() {
                return true;
            }
            let Some(world) = object
                .as_world_transform_component()
                .map(|node| node.world_transform())
            else {
                return false;
            };
            let mut inverse = NativeMat2D::identity();
            if !world.invert(&mut inverse) {
                return false;
            }
            let local = inverse * point;
            if let Some(geometry) = object
                .as_layout_component()
                .and_then(|layout| layout.css_box_geometry())
            {
                return crate::css_layout::paint::overflow_clip_contains(
                    local,
                    geometry.bounds,
                    geometry.radii,
                    (true, true),
                );
            }
            object
                .semantic_provider_local_bounds()
                .is_some_and(|bounds| bounds.contains(local))
        })
        .unwrap_or(false)
}

fn authored_geometry_is_catalogued(handle: &CoreHandle, visibility: GeometryVisibility) -> bool {
    handle
        .with(|object| {
            // Native TextInput bounds describe shaped text, not the whole
            // editable field. The declared semantic field's layout remains a
            // hit target when its text is empty or the user clicks padding.
            // Its own box remains a target through the rendered clip walker.
            let is_field_layout = object.as_layout_component().is_some()
                && object.as_container_component().is_some_and(|component| {
                    component.children().iter().any(|child| {
                        child
                            .with(|child| {
                                child.as_semantic_data().is_some_and(|data| {
                                    data.base.role() == SemanticRole::TextField as u32
                                })
                            })
                            .unwrap_or(false)
                    })
                });
            if object.as_text().is_some() || object.as_text_input().is_some() || is_field_layout {
                if visibility == GeometryVisibility::Retained {
                    return true;
                }
                let Some(drawable) = object.as_drawable() else {
                    return false;
                };
                let render_opacity = drawable.render_opacity();
                return render_opacity.is_finite() && render_opacity > 0.0;
            }
            if object.as_shape().is_none() {
                return false;
            }
            if visibility == GeometryVisibility::Retained {
                return true;
            }
            object.as_shape_paint_container().is_some_and(|container| {
                container.shape_paints().iter().any(|paint| {
                    paint
                        .with(|paint| {
                            paint
                                .as_shape_paint_behavior()
                                .is_some_and(|paint| paint.should_draw())
                        })
                        .unwrap_or(false)
                })
            })
        })
        .unwrap_or(false)
}

fn collect_geometry(
    artboard: &RuntimeArtboardInstanceHandle,
    artboard_to_root: NativeMat2D,
    parent_spaces: &[(CoreHandle, NativeMat2D)],
    path_prefix: &[RuntimeGeometryHitPathSegment],
    occurrence: &[RuntimeGeometryHitOccurrence],
    visibility: GeometryVisibility,
    query: Option<Vec2D>,
    output: &mut Vec<RuntimeGeometryHit>,
) {
    let Some(artboard_global_id) = source_artboard_global_id(artboard) else {
        return;
    };
    // Match drawing's frame-origin translation and artboard rotation and
    // scale. Paths, child bounds and host transforms all start in the
    // artboard's drawing space.
    let (drawing_to_root, frame_offset) = artboard.with_artboard(|instance| {
        let root = &instance.base;
        let frame_offset = if root.frame_origin() {
            root.content_origin()
        } else {
            NativeVec2D::default()
        };
        (
            artboard_to_root * NativeMat2D::from_translation(frame_offset) * root.self_transform(),
            frame_offset,
        )
    });
    let mut spaces = parent_spaces.to_vec();
    spaces.push((artboard.core_handle(), drawing_to_root));
    // Our layer: a CSS artboard that paints itself is the bottom geometry.
    // It is seen, and selected, where it paints (docs/CSS_LAYOUT.md, 4.5).
    if let Some((handle, painted, covers)) = artboard.with_artboard(|instance| {
        let root = &instance.base;
        let layout = &root.base.base;
        // `display: none` and `visibility: hidden` leave it nothing visible,
        // as its draw reads them (`css_own_paints_hidden`); retained
        // geometry counts hidden geometry too.
        let visible = layout.is_css_mode()
            && (visibility == GeometryVisibility::Retained || !layout.css_own_paints_hidden())
            && layout
                .shape_paint_container()
                .shape_paints()
                .iter()
                .any(|paint| {
                    visibility == GeometryVisibility::Retained || layout.css_own_paint_draws(paint)
                });
        if !visible {
            return None;
        }
        // Test its own paint in layout space. The shared walker below
        // applies its frame clip and every clip through its hosts.
        let covers = query.map(|point| {
            let mut inverse = NativeMat2D::identity();
            if !drawing_to_root.invert(&mut inverse) {
                return false;
            }
            let point = inverse * render_to_native_point(point);
            let local = point + root.content_origin();
            layout.css_paint_contains(local)
        });
        Some((
            crate::source::core::CoreObject::core(root).handle()?,
            root.css_painted_bounds()
                .map(|bounds| bounds.offset(-frame_offset.x, -frame_offset.y)),
            covers,
        ))
    }) && covers.is_none_or(|covers| covers)
        && query.is_none_or(|point| {
            crate::source::semantic::semantic_provider::rendered_geometry_contains_point(
                &handle,
                render_to_native_point(point),
                &spaces,
            )
        })
        && let Some(local_id) = local_id_for_handle(artboard, &handle)
        && let Some(bounds) = painted
            .and_then(|painted| {
                geometry_visible_bounds(
                    &handle,
                    painted,
                    drawing_to_root,
                    visibility == GeometryVisibility::Visible,
                    &spaces,
                )
            })
            .filter(|bounds| !bounds.is_empty_or_nan())
            .map(native_to_render_bounds)
    {
        let mut path = path_prefix.to_vec();
        path.push(RuntimeGeometryHitPathSegment {
            artboard_global_id,
            local_id,
        });
        output.push(RuntimeGeometryHit {
            path,
            occurrence: occurrence.to_vec(),
            bounds,
            text_value: None,
        });
    }
    for drawable in drawable_chain(artboard, visibility) {
        // A CSS box's own paint draws through its proxy, below its children.
        let (handle, painted_box) = match drawable.authored_handle() {
            Some(handle) => {
                let painted = visibility == GeometryVisibility::Retained
                    && handle
                        .with(|object| css_box_paints(object, visibility))
                        .unwrap_or(false);
                (handle, painted)
            }
            None => {
                let RuntimeDrawableOccurrence::RuntimeProxy(proxy) = &drawable else {
                    continue;
                };
                // A flying copy's entry is no box's own paint; its anchor's
                // proxy already lists that box.
                if crate::css_layout::lift::lift_of(&drawable).is_some() {
                    continue;
                }
                let owner = proxy.borrow().owner_handle();
                if !owner
                    .with(|object| css_box_paints(object, visibility))
                    .unwrap_or(false)
                {
                    continue;
                }
                (owner, true)
            }
        };
        let Some(local_id) = local_id_for_handle(artboard, &handle) else {
            continue;
        };
        let mut path = path_prefix.to_vec();
        path.push(RuntimeGeometryHitPathSegment {
            artboard_global_id,
            local_id,
        });

        if painted_box {
            let render_bounds = |bounds: NativeAabb| {
                Some(bounds)
                    .filter(|bounds| !bounds.is_empty_or_nan())
                    .map(native_to_render_bounds)
            };
            let visible = css_box_visible_bounds(
                &handle,
                drawing_to_root,
                visibility == GeometryVisibility::Visible,
                &spaces,
            )
            .and_then(render_bounds);
            // Visible-geometry selection: where the box paints, inside its
            // ancestors' clips (docs/CSS_LAYOUT.md, 4.5). Taps keep the
            // rounded border box through interaction hit testing.
            let Some(bounds) = visible else {
                continue;
            };
            if let Some(point) = query {
                if !bounds.contains(point) {
                    continue;
                }
                let mut inverse = NativeMat2D::identity();
                if !drawing_to_root.invert(&mut inverse) {
                    continue;
                }
                let artboard_point = inverse * render_to_native_point(point);
                if !css_box_paints_at(&handle, artboard_point)
                    || !crate::source::semantic::semantic_provider::rendered_geometry_contains_point(
                        &handle,
                        render_to_native_point(point),
                        &spaces,
                    )
                {
                    continue;
                }
            }
            output.push(RuntimeGeometryHit {
                path,
                occurrence: occurrence.to_vec(),
                bounds,
                text_value: None,
            });
            continue;
        }

        if let Some((child, host_transform)) = handle
            .with(|object| {
                let nested = object.as_nested_artboard()?;
                let host = object.as_artboard_host()?;
                Some((
                    nested.artboard_instance_default()?,
                    host.world_transform_for_artboard(artboard.downgrade()),
                ))
            })
            .flatten()
        {
            collect_geometry(
                &child,
                drawing_to_root * host_transform,
                &spaces,
                &path,
                occurrence,
                visibility,
                query,
                output,
            );
            continue;
        }

        if handle.is_type_of(ArtboardComponentList::TYPE_KEY) {
            let indices = handle
                .with_downcast_mut::<ArtboardComponentList, _>(|list| {
                    if visibility == GeometryVisibility::Visible {
                        list.ensure_ordered_list_indices();
                        list.ordered_list_indices().to_vec()
                    } else {
                        (0..list.artboard_count())
                            .filter_map(|index| i32::try_from(index).ok())
                            .collect()
                    }
                })
                .unwrap_or_default();
            for item_index in indices {
                let Some((child, item, child_transform)) = handle
                    .with_downcast::<ArtboardComponentList, _>(|list| {
                        let child = list.artboard_instance(item_index)?;
                        let item = list.list_item(item_index)?;
                        let transform = list.draw_transform_for_index(item_index)?;
                        Some((child, item, transform))
                    })
                    .flatten()
                else {
                    continue;
                };
                let Ok(item_index) = usize::try_from(item_index) else {
                    continue;
                };
                let mut child_occurrence = occurrence.to_vec();
                child_occurrence.push(RuntimeGeometryHitOccurrence {
                    artboard_global_id,
                    host_local_id: local_id,
                    item_index,
                    occurrence_identity: retained_occurrence_identity(&item),
                });
                collect_geometry(
                    &child,
                    drawing_to_root * child_transform,
                    &spaces,
                    &path,
                    &child_occurrence,
                    visibility,
                    query,
                    output,
                );
            }
            continue;
        }

        if !authored_geometry_is_catalogued(&handle, visibility) {
            continue;
        }

        let Some((local_bounds, world)) = handle
            .with(|object| {
                Some((
                    object.semantic_provider_local_bounds()?,
                    object.as_world_transform_component()?.world_transform(),
                ))
            })
            .flatten()
        else {
            continue;
        };
        let root_transform = drawing_to_root * world;
        // Visible bounds take the same clips, from the drawable outward, as
        // the point test below and as drawing: its artboard's frame when that
        // artboard clips, its hosts' clips, and any clipping shapes.
        let Some(bounds) = geometry_visible_bounds(
            &handle,
            local_bounds,
            root_transform,
            visibility == GeometryVisibility::Visible,
            &spaces,
        )
        .filter(|bounds| !bounds.is_empty_or_nan())
        .map(native_to_render_bounds) else {
            continue;
        };
        if ![bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y]
            .into_iter()
            .all(f32::is_finite)
        {
            continue;
        }
        if let Some(point) = query {
            if !bounds.contains(point) {
                continue;
            }
            let mut inverse = NativeMat2D::identity();
            if !drawing_to_root.invert(&mut inverse) {
                continue;
            }
            let local_point = inverse * render_to_native_point(point);
            if !authored_geometry_contains_point(&handle, local_point)
                || !crate::source::semantic::semantic_provider::rendered_geometry_contains_point(
                    &handle,
                    render_to_native_point(point),
                    &spaces,
                )
            {
                continue;
            }
        }
        output.push(RuntimeGeometryHit {
            path,
            occurrence: occurrence.to_vec(),
            bounds,
            text_value: None,
        });
    }
}

impl ArtboardInstance {
    fn geometry_with_bounds(
        &mut self,
        visibility: GeometryVisibility,
        query: Option<Vec2D>,
    ) -> Vec<RuntimeGeometryHit> {
        self.update_components();
        let mut output = Vec::new();
        collect_geometry(
            &self.native_handle(),
            NativeMat2D::identity(),
            &[],
            &[],
            &[],
            visibility,
            query,
            &mut output,
        );
        output
    }

    pub fn hit_test_segments_with_bounds(&mut self, point: Vec2D) -> Vec<RuntimeGeometryHit> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return Vec::new();
        }
        let mut hits = self.geometry_with_bounds(GeometryVisibility::Visible, Some(point));
        hits.reverse();
        hits
    }

    pub fn visible_geometry_with_bounds(&mut self) -> Vec<RuntimeGeometryHit> {
        self.geometry_with_bounds(GeometryVisibility::Visible, None)
    }

    pub fn retained_geometry_with_bounds(&mut self) -> Vec<RuntimeGeometryHit> {
        self.geometry_with_bounds(GeometryVisibility::Retained, None)
    }
}

fn collect_semantic_text(
    artboard: &RuntimeArtboardInstanceHandle,
    artboard_to_root: NativeMat2D,
    path_prefix: &[RuntimeGeometryHitPathSegment],
    occurrence: &[RuntimeGeometryHitOccurrence],
    output: &mut Vec<RuntimeSemanticTextHit>,
) {
    let Some(artboard_global_id) = source_artboard_global_id(artboard) else {
        return;
    };
    for drawable in drawable_chain(artboard, GeometryVisibility::Visible) {
        let Some(handle) = drawable.authored_handle() else {
            continue;
        };
        let Some(local_id) = local_id_for_handle(artboard, &handle) else {
            continue;
        };
        let mut path = path_prefix.to_vec();
        path.push(RuntimeGeometryHitPathSegment {
            artboard_global_id,
            local_id,
        });

        if let Some((child, host_transform)) = handle
            .with(|object| {
                let nested = object.as_nested_artboard()?;
                let host = object.as_artboard_host()?;
                Some((
                    nested.artboard_instance_default()?,
                    host.world_transform_for_artboard(artboard.downgrade()),
                ))
            })
            .flatten()
        {
            collect_semantic_text(
                &child,
                artboard_to_root * host_transform,
                &path,
                occurrence,
                output,
            );
            continue;
        }

        if handle.is_type_of(ArtboardComponentList::TYPE_KEY) {
            let indices = handle
                .with_downcast_mut::<ArtboardComponentList, _>(|list| {
                    list.ensure_ordered_list_indices();
                    list.ordered_list_indices().to_vec()
                })
                .unwrap_or_default();
            for item_index in indices {
                let Some((child, item, child_transform)) = handle
                    .with_downcast::<ArtboardComponentList, _>(|list| {
                        Some((
                            list.artboard_instance(item_index)?,
                            list.list_item(item_index)?,
                            list.draw_transform_for_index(item_index)?,
                        ))
                    })
                    .flatten()
                else {
                    continue;
                };
                let Ok(item_index) = usize::try_from(item_index) else {
                    continue;
                };
                let mut child_occurrence = occurrence.to_vec();
                child_occurrence.push(RuntimeGeometryHitOccurrence {
                    artboard_global_id,
                    host_local_id: local_id,
                    item_index,
                    occurrence_identity: retained_occurrence_identity(&item),
                });
                collect_semantic_text(
                    &child,
                    artboard_to_root * child_transform,
                    &path,
                    &child_occurrence,
                    output,
                );
            }
            continue;
        }

        let Some((local_bounds, world, value)) = handle
            .with_mut(|object| {
                if let Some(input) = object.as_text_input_mut() {
                    let render_opacity = input.base.render_opacity();
                    if !render_opacity.is_finite() || render_opacity <= 0.0 {
                        return None;
                    }
                    let bounds = input.local_bounds();
                    let world = input.base.world_transform();
                    // Inspection must never carry secure source text into
                    // diagnostics, recordings, or downstream serialization.
                    let value = if input.base.obscured() {
                        "[REDACTED]".to_owned()
                    } else {
                        input.raw_text_input().text()
                    };
                    return Some((bounds, world, value));
                }
                let text = object.as_text()?;
                let render_opacity = text.base.render_opacity();
                if !render_opacity.is_finite() || render_opacity <= 0.0 {
                    return None;
                }
                Some((
                    text.local_bounds(),
                    object.as_world_transform_component()?.world_transform(),
                    text.settled_text_value(),
                ))
            })
            .flatten()
        else {
            continue;
        };
        let bounds = transform_bounds(local_bounds, artboard_to_root * world);
        if ![bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y]
            .into_iter()
            .all(f32::is_finite)
        {
            continue;
        }
        output.push(RuntimeSemanticTextHit {
            path,
            occurrence: occurrence.to_vec(),
            bounds,
            value,
        });
    }
}

impl ArtboardInstance {
    pub fn semantic_text_with_bounds(&mut self) -> Vec<RuntimeSemanticTextHit> {
        self.update_components();
        let mut output = Vec::new();
        collect_semantic_text(
            &self.native_handle(),
            NativeMat2D::identity(),
            &[],
            &[],
            &mut output,
        );
        output
    }
}

struct TextQuery {
    value: String,
    indices: Option<crate::css_text::TextIndexMap>,
    shape: FullyShapedText,
    world: NativeMat2D,
}

fn build_text_query(handle: &CoreHandle) -> Option<TextQuery> {
    handle
        .with_downcast_mut::<Text, _>(|text| {
            if text.have_modifiers()
                || !matches!(text.overflow(), TextOverflow::Visible | TextOverflow::Fit)
            {
                return None;
            }
            let world = text.shape_world_transform();
            if !world.values().iter().all(|value| value.is_finite())
                || !text.effective_width().is_finite()
                || !text.effective_height().is_finite()
                || !text.base.paragraph_spacing().is_finite()
            {
                return None;
            }
            if let Some(shape) = text.css_selection_shape() {
                let styled = text.styled_text();
                return Some(TextQuery {
                    value: styled
                        .source_unichars()
                        .iter()
                        .map(|&cp| char::from_u32(cp).unwrap_or(char::REPLACEMENT_CHARACTER))
                        .collect(),
                    indices: styled.css_indices().cloned(),
                    shape,
                    world,
                });
            }
            let mut styled = StyledText::default();
            if !text.make_styled(&mut styled, true, 1.0) {
                return None;
            }
            let value = styled
                .unichars()
                .iter()
                .map(|value| char::from_u32(*value).unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect::<String>();
            let mut code_points = styled.unichars().to_vec();
            let mut runs = Vec::new();
            styled.swap_runs(&mut runs);
            if runs.is_empty()
                || runs.iter().any(|run| {
                    run.font.is_none()
                        || !run.size.is_finite()
                        || !run.line_height.is_finite()
                        || !run.letter_spacing.is_finite()
                })
            {
                return None;
            }
            let mut shape = FullyShapedText::default();
            shape.shape(
                &mut code_points,
                &mut runs,
                text.effective_sizing(),
                text.effective_width(),
                text.effective_height(),
                text.align(),
                text.wrap(),
                text.text_origin(),
                text.overflow(),
                text.base.paragraph_spacing(),
            );
            if (!value.is_empty() && shape.ordered_lines().is_empty())
                || ![
                    shape.bounds().left(),
                    shape.bounds().top(),
                    shape.bounds().right(),
                    shape.bounds().bottom(),
                ]
                .into_iter()
                .all(f32::is_finite)
            {
                return None;
            }
            Some(TextQuery {
                value,
                indices: None,
                shape,
                world,
            })
        })
        .flatten()
}

fn byte_to_code_point(value: &str, byte_offset: usize) -> Option<u32> {
    value.is_char_boundary(byte_offset).then_some(())?;
    u32::try_from(value[..byte_offset].chars().count()).ok()
}

fn code_point_to_byte(value: &str, code_point: u32) -> Option<usize> {
    let code_point = usize::try_from(code_point).ok()?;
    if code_point == value.chars().count() {
        return Some(value.len());
    }
    value
        .char_indices()
        .nth(code_point)
        .map(|(offset, _)| offset)
}

impl ArtboardInstance {
    pub fn text_caret(&mut self, local_id: usize, byte_offset: usize) -> Option<CaretGeometry> {
        self.update_components();
        let query = build_text_query(&self.object_handle(local_id)?)?;
        let code_point = byte_to_code_point(&query.value, byte_offset)?;
        let code_point = query
            .indices
            .as_ref()
            .map_or(code_point, |map| map.to_display(code_point));
        let position = CursorPosition::at_index(code_point, &query.shape.layout_view());
        let visual = position.visual_position(&query.shape.layout_view());
        if !visual.found() {
            return None;
        }
        let top = query.world * NativeVec2D::new(visual.x(), visual.top());
        let bottom = query.world * NativeVec2D::new(visual.x(), visual.bottom());
        if ![top.x, top.y, bottom.x, bottom.y]
            .into_iter()
            .all(f32::is_finite)
        {
            return None;
        }
        Some(CaretGeometry {
            top: Vec2D::new(top.x, top.y),
            bottom: Vec2D::new(bottom.x, bottom.y),
        })
    }

    pub fn text_hit(&mut self, local_id: usize, point: Vec2D) -> Option<usize> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return None;
        }
        self.update_components();
        let query = build_text_query(&self.object_handle(local_id)?)?;
        let mut inverse = NativeMat2D::identity();
        if !query.world.invert(&mut inverse) {
            return None;
        }
        let local = inverse * render_to_native_point(point);
        if !local.x.is_finite() || !local.y.is_finite() {
            return None;
        }
        let layout = query.shape.layout_view();
        let position = CursorPosition::from_translation(local, &layout);
        let source = query
            .indices
            .as_ref()
            .map_or(position, |map| map.hit_position(position, local, &layout));
        code_point_to_byte(&query.value, source.code_point_index())
    }

    pub fn text_selection_rects(&mut self, local_id: usize, range: Range<usize>) -> Vec<Aabb> {
        if range.start >= range.end {
            return Vec::new();
        }
        self.update_components();
        let Some(query) = self
            .object_handle(local_id)
            .as_ref()
            .and_then(build_text_query)
        else {
            return Vec::new();
        };
        let Some(start) = byte_to_code_point(&query.value, range.start) else {
            return Vec::new();
        };
        let Some(end) = byte_to_code_point(&query.value, range.end) else {
            return Vec::new();
        };
        let start = query
            .indices
            .as_ref()
            .map_or(start, |map| map.to_display(start));
        let end = query
            .indices
            .as_ref()
            .map_or(end, |map| map.to_display(end));
        let mut cursor = Cursor::new(
            CursorPosition::unresolved(start),
            CursorPosition::unresolved(end),
        );
        cursor.resolve_line_positions(&query.shape.layout_view());
        let mut rectangles = Vec::new();
        cursor.selection_rects(&mut rectangles, &query.shape.layout_view());
        let rectangles = rectangles
            .into_iter()
            .map(|bounds| transform_bounds(bounds, query.world))
            .collect::<Vec<_>>();
        rectangles
            .iter()
            .all(|bounds| {
                [bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y]
                    .into_iter()
                    .all(f32::is_finite)
            })
            .then_some(rectangles)
            .unwrap_or_default()
    }
}

fn resolve_occurrence_artboard(
    root: &RuntimeArtboardInstanceHandle,
    occurrence: &[RuntimeArtboardOccurrenceSegment],
) -> Option<RuntimeArtboardInstanceHandle> {
    let mut artboard = root.clone();
    for segment in occurrence {
        artboard = match *segment {
            RuntimeArtboardOccurrenceSegment::NestedArtboard { host_local_id } => artboard
                .with_artboard(|artboard| {
                    artboard
                        .base
                        .resolve_handle(u32::try_from(host_local_id).ok()?)?
                        .with(|object| object.as_nested_artboard()?.artboard_instance_default())
                        .flatten()
                })?,
            RuntimeArtboardOccurrenceSegment::ComponentListItem {
                host_local_id,
                item_index,
                occurrence_identity,
            } => artboard.with_artboard(|artboard| {
                let list = artboard
                    .base
                    .resolve_handle(u32::try_from(host_local_id).ok()?)?;
                let item_index = i32::try_from(item_index).ok()?;
                let (item, child) = list
                    .with_downcast::<ArtboardComponentList, _>(|list| {
                        Some((
                            list.list_item(item_index)?,
                            list.artboard_instance(item_index)?,
                        ))
                    })
                    .flatten()?;
                (retained_occurrence_identity(&item) == occurrence_identity).then_some(child)
            })?,
        };
    }
    (!occurrence.is_empty()).then_some(artboard)
}

fn occurrence_machine(
    root: &RuntimeArtboardInstanceHandle,
    occurrence: &[RuntimeArtboardOccurrenceSegment],
    state_machine_index: usize,
) -> Option<RuntimeStateMachineInstanceHandle> {
    let (last, prefix) = occurrence.split_last()?;
    let parent = if prefix.is_empty() {
        root.clone()
    } else {
        resolve_occurrence_artboard(root, prefix)?
    };
    match *last {
        RuntimeArtboardOccurrenceSegment::NestedArtboard { host_local_id } => {
            parent.with_artboard(|artboard| {
                let nested = artboard
                    .base
                    .resolve_handle(u32::try_from(host_local_id).ok()?)?;
                nested.with(|object| {
                    let nested = object.as_nested_artboard()?;
                    nested.nested_animations().iter().find_map(|animation| {
                        animation
                            .with_downcast::<NestedStateMachine, _>(|machine| {
                                (machine.base.animation_id() as usize == state_machine_index)
                                    .then(|| machine.state_machine_instance())
                                    .flatten()
                            })
                            .flatten()
                    })
                })?
            })
        }
        RuntimeArtboardOccurrenceSegment::ComponentListItem {
            host_local_id,
            item_index,
            occurrence_identity,
        } => parent.with_artboard(|artboard| {
            let list = artboard
                .base
                .resolve_handle(u32::try_from(host_local_id).ok()?)?;
            let item_index = i32::try_from(item_index).ok()?;
            let (item, child, machine) = list
                .with_downcast::<ArtboardComponentList, _>(|list| {
                    Some((
                        list.list_item(item_index)?,
                        list.artboard_instance(item_index)?,
                        list.state_machine_instance(item_index)?,
                    ))
                })
                .flatten()?;
            if retained_occurrence_identity(&item) != occurrence_identity {
                return None;
            }
            let expected =
                child.with_artboard(|child| child.state_machine_handle_at(state_machine_index))?;
            machine
                .with_instance(|instance| instance.state_machine() == expected)
                .then_some(machine)
        }),
    }
}

fn machine_input_kind(
    machine: &RuntimeStateMachineInstanceHandle,
    input_index: usize,
) -> Option<StateMachineInputKind> {
    let input_index = u32::try_from(input_index).ok()?;
    machine.with_instance(|machine| {
        if machine.bool_input(input_index).is_some() {
            Some(StateMachineInputKind::Bool)
        } else if machine.number_input(input_index).is_some() {
            Some(StateMachineInputKind::Number)
        } else if machine.trigger_input(input_index).is_some() {
            Some(StateMachineInputKind::Trigger)
        } else {
            None
        }
    })
}

impl ArtboardInstance {
    pub fn occurrence_state_machine_input(
        &self,
        occurrence: &[RuntimeArtboardOccurrenceSegment],
        state_machine_index: usize,
        name: &str,
    ) -> Option<(usize, StateMachineInputKind)> {
        let machine = occurrence_machine(&self.native_handle(), occurrence, state_machine_index)?;
        let input_index = machine.with_instance(|instance| {
            (0..instance.input_count()).find(|&index| {
                instance
                    .input(index)
                    .is_some_and(|input| input.name() == name)
            })
        })?;
        Some((input_index, machine_input_kind(&machine, input_index)?))
    }

    pub fn set_occurrence_state_machine_bool(
        &mut self,
        occurrence: &[RuntimeArtboardOccurrenceSegment],
        state_machine_index: usize,
        input_index: usize,
        value: bool,
    ) -> Option<bool> {
        let machine = occurrence_machine(&self.native_handle(), occurrence, state_machine_index)?;
        let input_index = u32::try_from(input_index).ok()?;
        machine.with_instance_mut(|machine| {
            let input = machine.bool_input_mut(input_index)?;
            let changed = input.value() != value;
            input.set_value(value);
            Some(changed)
        })
    }

    pub fn occurrence_view_model_boolean(
        &self,
        occurrence: &[RuntimeArtboardOccurrenceSegment],
        source_path: &[u32],
    ) -> Option<bool> {
        let artboard = resolve_occurrence_artboard(&self.native_handle(), occurrence)?;
        let context = artboard.with_artboard(|artboard| artboard.base.data_context())?;
        let property =
            context.with_context(|context| context.get_view_model_property(source_path))?;
        property.with_downcast::<ViewModelInstanceBoolean, _>(ViewModelInstanceBoolean::value)
    }
}

impl ArtboardInstance {
    /// The translated runtime has no retained semantic-geometry revision
    /// authority. Hashing surrounding values would invent one, so hosts fail
    /// closed until the canonical owner exposes an exact revision.
    pub fn try_semantic_geometry_revision(&self) -> Option<SemanticGeometryRevision> {
        None
    }

    /// Register editor-supplied intrinsic dimensions on the exact ImageAsset.
    pub fn register_image_dimensions(
        &mut self,
        asset_global_id: u32,
        width: u32,
        height: u32,
    ) -> Result<(), RuntimeImageDimensionConflict> {
        let asset = self.native_file().with_file(|file| {
            file.assets()
                .iter()
                .find(|asset| {
                    asset.source_global_id() == Some(asset_global_id)
                        && asset
                            .with(|asset| asset.as_any().is::<ImageAsset>())
                            .unwrap_or(false)
                })
                .cloned()
        });
        let Some(asset) = asset else {
            return Ok(());
        };
        let previous = asset
            .with_downcast::<ImageAsset, _>(|asset| (asset.base.width(), asset.base.height()))
            .unwrap_or_default();
        let actual = (width, height);
        if previous.0 > 0.0 && previous.1 > 0.0 && previous != (width as f32, height as f32) {
            return Err(RuntimeImageDimensionConflict {
                asset_global: asset_global_id,
                expected: (previous.0 as u32, previous.1 as u32),
                actual,
            });
        }
        CoreRegistry::set_double_handle(
            &asset,
            i32::from(DrawableAssetBase::WIDTH_PROPERTY_KEY),
            width as f32,
        );
        CoreRegistry::set_double_handle(
            &asset,
            i32::from(DrawableAssetBase::HEIGHT_PROPERTY_KEY),
            height as f32,
        );
        Ok(())
    }
}

impl RuntimeStateMachineInstanceHandle {
    /// Opt-in host admission for a semantic action. See `docs/PORTING.md` (X4).
    /// Returns false for an unavailable action or a disabled/hidden target,
    /// semantic ancestor, or invisible source (including zero opacity).
    /// Accepted actions remain queued if eligibility changes before advance.
    /// The raw `fire_semantic_action` entry point retains upstream behavior.
    pub fn fire_semantic_action_checked(&self, node_id: u32, action_type: u8) -> bool {
        use crate::mechanical_port::source::{
            animation::semantic_listener_group::SemanticActionType,
            semantic::semantic_node::SemanticNode,
        };

        let Some(manager) = self.with_instance(|machine| machine.semantic_manager()) else {
            return false;
        };
        let node = manager.with_semantic_manager_mut(|manager| {
            manager.snapshot();
            manager.node_by_id(node_id)
        });
        let Some(node) = node else {
            return false;
        };
        if !SemanticNode::is_action_eligible(&node) {
            return false;
        }
        let Some(data) = node.borrow().semantic_data.clone() else {
            return false;
        };
        data.with(|owner| {
            let Some(data) = owner.as_semantic_data() else {
                return false;
            };
            if !data.supports_semantic_action(action_type) {
                return false;
            }
            match SemanticActionType::from_raw(u32::from(action_type)) {
                Some(SemanticActionType::Tap) => data.fire_semantic_tap(),
                Some(SemanticActionType::Increase) => data.fire_semantic_increase(),
                Some(SemanticActionType::Decrease) => data.fire_semantic_decrease(),
                None => return false,
            }
            true
        })
        .unwrap_or(false)
    }
}
