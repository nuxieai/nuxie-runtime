//! A host driver on a player, at the C edge.
//!
//! A host registers a table of function pointers and a context pointer. In
//! every ordinary `nux_player_step` the player calls `drive` once after its
//! advance and again after each round that changed the scene, up to
//! `NUX_PLAYER_DRIVER_MAX_ROUNDS`. During that call the host may write
//! properties, reset subtrees and apply batches of commands that build and
//! edit an instance's tree through the `NuxSceneWriter` it receives;
//! the writer is valid only until `drive` returns.
use std::ffi::c_void;
#[cfg(feature = "legacy-runtime")]
use std::thread;

#[cfg(feature = "legacy-runtime")]
use nuxie::page_player::{
    CommandRefusal, DriverFault, DriverRound, FieldText, HostDriver, MAX_DRIVER_ROUNDS, ObjectRef,
    OwnedPlayerEvent, RuntimeGeometryHitPathSegment, RuntimeListRowKey, SceneObject,
    SceneWriteError, SceneWriter,
};
#[cfg(not(feature = "legacy-runtime"))]
use nuxie::page_player::{
    CommandRefusal, MAX_DRIVER_ROUNDS, ObjectRef, RuntimeGeometryHitPathSegment, RuntimeListRowKey,
    SceneObject, SceneWriteError,
};

#[cfg(not(feature = "legacy-runtime"))]
struct SceneWriter<'a>(std::marker::PhantomData<&'a ()>);
#[cfg(not(feature = "legacy-runtime"))]
impl<'a> SceneWriter<'a> {
    fn set_number(&mut self, _: &SceneObject, _: u16, _: f32) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn set_unsigned(&mut self, _: &SceneObject, _: u16, _: u32) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn set_bool(&mut self, _: &SceneObject, _: u16, _: bool) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn set_color(&mut self, _: &SceneObject, _: u16, _: u32) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn set_text(&mut self, _: &SceneObject, _: u16, _: &str) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn reset(&mut self, _: &SceneObject) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn replace_instance(&mut self, _: &SceneObject) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn mount_row(&mut self, _: &SceneObject, _: &[u8]) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn mount_row_from(
        &mut self,
        _: &SceneObject,
        _: &[u8],
        _: u32,
    ) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn remove_row(&mut self, _: &SceneObject, _: &[u8]) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn move_row(&mut self, _: &SceneObject, _: &[u8], _: usize) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn set_row_input_number(
        &mut self,
        _: &SceneObject,
        _: &[u8],
        _: &str,
        _: f32,
    ) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
    fn set_row_input_bool(
        &mut self,
        _: &SceneObject,
        _: &[u8],
        _: &str,
        _: bool,
    ) -> Result<bool, SceneWriteError> {
        Err(SceneWriteError::NotFound)
    }
}

use super::{
    HandleKind, NuxByteView, NuxPlayer, NuxPlayerEventPropertyView, NuxStatus, NuxStringView,
    enter_handle, ffi_guard, optional_byte_view, struct_size_supports, with_utf8_view,
    write_caller_struct,
};
#[cfg(feature = "legacy-runtime")]
use super::{event_property_view, page_status, register_handle, remove_handle, status_code};

/// The most rounds a driver is asked in one step. A driver still writing in
/// the last round is cut off; the step returns unsettled and the next step
/// carries on.
pub const NUX_PLAYER_DRIVER_MAX_ROUNDS: usize = 8;

const _: () = assert!(NUX_PLAYER_DRIVER_MAX_ROUNDS == MAX_DRIVER_ROUNDS);

/// One object of the player's artboard, or of one nested artboard or keyed
/// list row occurrence under it. Fields may be appended; initialize
/// `struct_size` to `sizeof(NuxSceneObject)`.
///
/// `path` leads from the player's artboard to the occurrence that holds the
/// object: the host of each nested artboard or keyed list on the way, each by
/// its local id in the artboard the path has reached, with that artboard's
/// file-global id, as a report's `path` carries it. `row_keys` names the row
/// of each keyed list step, in path order, as a report's `row_keys` carries
/// them. NULL with `path_len` 0 names the player's own artboard; a caller
/// whose `struct_size` ends before `path` names it too, and one whose
/// `struct_size` ends before `row_keys` names no row.
///
/// `object_kind` says how the object is named in the artboard instance the
/// path leads to, with the kinds a command buffer names objects by:
/// `NUX_SCENE_COMMAND_OBJECT_LOADED` (1) by `local_id`, its local id there;
/// `NUX_SCENE_COMMAND_OBJECT_ID` (2) by `created_id`, the id the batch of
/// commands that created it gave it (`nux_scene_writer_apply_commands`), for
/// as long as it lives, and `local_id` is not read. 0, as a struct left
/// zeroed holds it, names a loaded object too, and so does a caller whose
/// `struct_size` ends before `object_kind`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxSceneObject {
    pub struct_size: u32,
    pub local_id: usize,
    pub path: *const NuxScenePathSegment,
    pub path_len: usize,
    pub row_keys: *const NuxSceneRowKey,
    pub row_key_count: usize,
    /// Read when `object_kind` is `NUX_SCENE_COMMAND_OBJECT_ID`. It comes
    /// before the kind so that no target pads the struct ahead of it.
    pub created_id: u64,
    /// 0, `NUX_SCENE_COMMAND_OBJECT_LOADED` or `NUX_SCENE_COMMAND_OBJECT_ID`.
    pub object_kind: u32,
}

pub const NUX_SCENE_OBJECT_MIN_SIZE: usize =
    std::mem::offset_of!(NuxSceneObject, local_id) + std::mem::size_of::<usize>();

/// The size of a `NuxSceneObject` that carries a path.
pub const NUX_SCENE_OBJECT_PATH_SIZE: usize =
    std::mem::offset_of!(NuxSceneObject, path_len) + std::mem::size_of::<usize>();

/// The size of a `NuxSceneObject` that carries row keys.
pub const NUX_SCENE_OBJECT_ROWS_SIZE: usize =
    std::mem::offset_of!(NuxSceneObject, row_key_count) + std::mem::size_of::<usize>();

/// The size of a `NuxSceneObject` that can name a created object: the whole
/// struct, trailing padding included, since that is the size a header gives.
pub const NUX_SCENE_OBJECT_ID_SIZE: usize = std::mem::size_of::<NuxSceneObject>();

/// Where one field of `NuxSceneObject` sits: its offset, size and alignment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SceneObjectFieldPlace {
    pub(crate) offset: usize,
    #[allow(dead_code)]
    pub(crate) size: usize,
    pub(crate) align: usize,
}

macro_rules! scene_object_field {
    ($field:ident: $type:ty) => {
        SceneObjectFieldPlace {
            offset: std::mem::offset_of!(NuxSceneObject, $field),
            size: std::mem::size_of::<$type>(),
            align: std::mem::align_of::<$type>(),
        }
    };
}

/// Every field of `NuxSceneObject`, in order. A host's struct of a given
/// size holds the fields that start within it, and aligns as they do
/// (`scene_object_align`). A test lays these end to end and checks they make
/// the whole struct, so a field appended without a place here fails it.
pub(crate) const NUX_SCENE_OBJECT_FIELDS: [SceneObjectFieldPlace; 8] = [
    scene_object_field!(struct_size: u32),
    scene_object_field!(local_id: usize),
    scene_object_field!(path: *const NuxScenePathSegment),
    scene_object_field!(path_len: usize),
    scene_object_field!(row_keys: *const NuxSceneRowKey),
    scene_object_field!(row_key_count: usize),
    scene_object_field!(created_id: u64),
    scene_object_field!(object_kind: u32),
];

/// The alignment of a host's `NuxSceneObject` that is `size` bytes long,
/// laid out as `fields` (`NUX_SCENE_OBJECT_FIELDS` on this target): the
/// largest of the fields that start within it.
pub(crate) fn scene_object_align(fields: &[SceneObjectFieldPlace], size: usize) -> usize {
    fields
        .iter()
        .filter(|field| field.offset < size)
        .map(|field| field.align)
        .max()
        .unwrap_or(std::mem::align_of::<u32>())
}

/// One keyed list row on the way from the player's artboard to an
/// occurrence: the list's host, by its local id in the artboard with
/// `artboard_global_id`, and the bytes of the key the row was mounted by.
/// The engine compares a key only for equality. In a report, `key` borrows
/// the round. This record's layout is fixed.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NuxSceneRowKey {
    pub artboard_global_id: u32,
    pub host_local_id: usize,
    pub key: NuxByteView,
}

/// One nested artboard on the way from the player's artboard to where an
/// event was reported. This record's layout is fixed.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NuxScenePathSegment {
    pub artboard_global_id: u32,
    pub local_id: usize,
}

/// One list row on the way from the player's artboard to where an event was
/// reported. This record's layout is fixed.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NuxSceneListItem {
    pub artboard_global_id: u32,
    pub host_local_id: usize,
    pub item_index: usize,
    pub occurrence_identity: u64,
}

/// One reported event, as a driver sees it. Every view borrows the round and
/// is valid only during the `drive` call that received it.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxPlayerDriverReport {
    pub struct_size: u32,
    pub event_local_index: usize,
    pub event_core_type: u32,
    pub name: NuxStringView,
    pub url: NuxStringView,
    pub target: NuxStringView,
    pub seconds_delay: f32,
    pub has_source_artboard_global_id: bool,
    pub source_artboard_global_id: u32,
    /// Whether a listener's action reported the event. Events reported by a
    /// state, a transition or a timeline have no listener target.
    pub has_listener_target: bool,
    /// Local id of the listener's target object, in the artboard the path
    /// leads to (the player's artboard when the path is empty).
    pub listener_target_local_id: usize,
    pub path: *const NuxScenePathSegment,
    pub path_len: usize,
    pub list_items: *const NuxSceneListItem,
    pub list_item_count: usize,
    /// `property_count` views, `property_stride` bytes apart.
    pub properties: *const NuxPlayerEventPropertyView,
    pub property_count: usize,
    pub property_stride: usize,
    /// The row of each keyed list step of `path`, in path order. A report
    /// from a row of a list that is not keyed has none; its rows are in
    /// `list_items`.
    pub row_keys: *const NuxSceneRowKey,
    pub row_key_count: usize,
    /// Whether the reporting listener is on a text field. A report whose
    /// `struct_size` ends before `has_field_text` carries no field text.
    pub has_field_text: bool,
    /// The text in the field the reporting listener is on, as it stood when
    /// the event was reported. Valid only during the `drive` call.
    pub field_text: NuxStringView,
    /// Whether this report is a command-played one-shot motion reaching its
    /// end (`Play`), rather than a scene event. A report whose `struct_size`
    /// ends before `has_motion_ended` carries no motion-ended id.
    pub has_motion_ended: bool,
    /// The `CommandId` given to `Play` for the one-shot motion that reached
    /// its end, valid when `has_motion_ended` is true (`0` otherwise).
    pub motion_ended: u64,
}

/// The size of a `NuxPlayerDriverReport` that carries field text.
pub const NUX_PLAYER_DRIVER_REPORT_FIELD_TEXT_SIZE: usize =
    std::mem::offset_of!(NuxPlayerDriverReport, field_text) + std::mem::size_of::<NuxStringView>();

/// The size of a `NuxPlayerDriverReport` that carries `motion_ended`.
pub const NUX_PLAYER_DRIVER_REPORT_MOTION_ENDED_SIZE: usize =
    std::mem::offset_of!(NuxPlayerDriverReport, motion_ended) + std::mem::size_of::<u64>();

/// One round of a step. `reports` holds `report_count` reports,
/// `report_stride` bytes apart: in round 0 the step's own reports and any the
/// previous step's last round left, later the reports of the previous
/// round's settle.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxPlayerDriverRound {
    pub struct_size: u32,
    pub index: usize,
    pub reports: *const NuxPlayerDriverReport,
    pub report_count: usize,
    pub report_stride: usize,
}

pub(crate) type NuxPlayerDriverDriveFn = unsafe extern "C" fn(
    *mut c_void,
    *const NuxPlayerDriverRound,
    *mut NuxSceneWriter,
) -> NuxStatus;

pub(crate) type NuxPlayerDriverReleaseFn = unsafe extern "C" fn(*mut c_void);

pub(crate) enum WriterBackend {
    #[cfg(feature = "legacy-runtime")]
    Legacy(*mut SceneWriter<'static>),
    Engine(*mut nuxie::engine::EngineWriter<'static>),
}

/// Writes into the player's artboard, valid for one `drive` call.
pub struct NuxSceneWriter {
    pub(crate) backend: WriterBackend,
    /// What each `nux_scene_writer_apply_commands` call of this turn
    /// answered, which its outcome's views borrow until the turn ends.
    pub(crate) outcomes: Vec<CommandOutcome>,
}

/// A host driver: `drive` is required; `release`, when set, is called once
/// with `context` when the driver is cleared or replaced, or its player is
/// freed. A status other than OK from `drive` fails the step and poisons the
/// player, since the step's advance and earlier writes cannot be undone.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxPlayerDriver {
    pub struct_size: u32,
    pub context: *mut c_void,
    pub drive: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            round: *const NuxPlayerDriverRound,
            writer: *mut NuxSceneWriter,
        ) -> NuxStatus,
    >,
    pub release: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

pub const NUX_PLAYER_DRIVER_MIN_SIZE: usize =
    std::mem::offset_of!(NuxPlayerDriver, release) + std::mem::size_of::<usize>();

#[cfg(feature = "legacy-runtime")]
struct CDriver {
    context: *mut c_void,
    drive: unsafe extern "C" fn(
        *mut c_void,
        *const NuxPlayerDriverRound,
        *mut NuxSceneWriter,
    ) -> NuxStatus,
    release: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[cfg(feature = "legacy-runtime")]
impl Drop for CDriver {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            unsafe { release(self.context) };
        }
    }
}

#[cfg(feature = "legacy-runtime")]
struct ReportViews {
    reports: Vec<NuxPlayerDriverReport>,
    _paths: Vec<Vec<NuxScenePathSegment>>,
    _list_items: Vec<Vec<NuxSceneListItem>>,
    _properties: Vec<Vec<NuxPlayerEventPropertyView>>,
    _row_keys: Vec<Vec<NuxSceneRowKey>>,
}

#[cfg(feature = "legacy-runtime")]
fn report_views(events: &[OwnedPlayerEvent]) -> ReportViews {
    let mut paths: Vec<Vec<NuxScenePathSegment>> = Vec::with_capacity(events.len());
    let mut list_items: Vec<Vec<NuxSceneListItem>> = Vec::with_capacity(events.len());
    let mut properties = Vec::with_capacity(events.len());
    let mut row_keys: Vec<Vec<NuxSceneRowKey>> = Vec::with_capacity(events.len());
    for event in events {
        let context = event.context.as_ref();
        paths.push(
            context
                .map(|context| {
                    context
                        .path()
                        .iter()
                        .map(|segment| NuxScenePathSegment {
                            artboard_global_id: segment.artboard_global_id,
                            local_id: segment.local_id,
                        })
                        .collect()
                })
                .unwrap_or_default(),
        );
        list_items.push(
            context
                .map(|context| {
                    context
                        .occurrence()
                        .iter()
                        .map(|item| NuxSceneListItem {
                            artboard_global_id: item.artboard_global_id,
                            host_local_id: item.host_local_id,
                            item_index: item.item_index,
                            occurrence_identity: item.occurrence_identity,
                        })
                        .collect()
                })
                .unwrap_or_default(),
        );
        properties.push(
            event
                .properties
                .iter()
                .map(event_property_view)
                .collect::<Vec<_>>(),
        );
        row_keys.push(
            context
                .map(|context| {
                    context
                        .rows()
                        .iter()
                        .map(|row| NuxSceneRowKey {
                            artboard_global_id: row.artboard_global_id,
                            host_local_id: row.host_local_id,
                            key: NuxByteView {
                                data: row.key.as_ptr(),
                                len: row.key.len(),
                            },
                        })
                        .collect()
                })
                .unwrap_or_default(),
        );
    }
    let reports = events
        .iter()
        .zip(&paths)
        .zip(&list_items)
        .zip(&properties)
        .zip(&row_keys)
        .map(
            |((((event, path), items), props), rows)| NuxPlayerDriverReport {
                struct_size: u32::try_from(std::mem::size_of::<NuxPlayerDriverReport>())
                    .unwrap_or(u32::MAX),
                event_local_index: event.event_local_index,
                event_core_type: event.event_core_type,
                name: optional_byte_view(event.name.as_deref()),
                url: optional_byte_view(event.url.as_deref()),
                target: optional_byte_view(event.target.as_deref()),
                seconds_delay: event.seconds_delay,
                has_source_artboard_global_id: event.source_artboard_global_id.is_some(),
                source_artboard_global_id: event.source_artboard_global_id.unwrap_or(0),
                has_listener_target: event.listener_target_local_id.is_some(),
                listener_target_local_id: event.listener_target_local_id.unwrap_or(0),
                path: path.as_ptr(),
                path_len: path.len(),
                list_items: items.as_ptr(),
                list_item_count: items.len(),
                properties: props.as_ptr(),
                property_count: props.len(),
                property_stride: std::mem::size_of::<NuxPlayerEventPropertyView>(),
                row_keys: rows.as_ptr(),
                row_key_count: rows.len(),
                has_field_text: event.field_text.is_some(),
                field_text: optional_byte_view(event.field_text.as_ref().map(FieldText::as_bytes)),
                has_motion_ended: event.motion_ended.is_some(),
                motion_ended: event.motion_ended.unwrap_or(0),
            },
        )
        .collect();
    ReportViews {
        reports,
        _paths: paths,
        _list_items: list_items,
        _properties: properties,
        _row_keys: row_keys,
    }
}

#[cfg(feature = "legacy-runtime")]
impl HostDriver for CDriver {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        let views = report_views(round.reports);
        let round_view = NuxPlayerDriverRound {
            struct_size: u32::try_from(std::mem::size_of::<NuxPlayerDriverRound>())
                .unwrap_or(u32::MAX),
            index: round.index,
            reports: views.reports.as_ptr(),
            report_count: views.reports.len(),
            report_stride: std::mem::size_of::<NuxPlayerDriverReport>(),
        };
        let writer = Box::into_raw(Box::new(NuxSceneWriter {
            backend: WriterBackend::Legacy(
                (scene as *mut SceneWriter<'_>).cast::<SceneWriter<'static>>(),
            ),
            outcomes: Vec::new(),
        }));
        register_handle(writer, HandleKind::SceneWriter, thread::current().id());
        let status = unsafe { (self.drive)(self.context, &round_view, writer) };
        // The writer ends with the turn: a call made with it later finds no
        // handle.
        let removed = remove_handle(writer, HandleKind::SceneWriter);
        unsafe { drop(Box::from_raw(writer)) };
        drop(views);
        if let Err(status) = removed {
            return Err(DriverFault(format!(
                "player driver writer could not be closed: {}",
                status_code(status)
            )));
        }
        if status == NuxStatus::Ok {
            Ok(())
        } else {
            Err(DriverFault(format!(
                "player driver returned {}",
                status_code(status)
            )))
        }
    }
}

/// Set the player's driver, replacing and releasing any earlier one. `drive`
/// must be set. The driver table is copied; `context` must stay valid until
/// `release` is called (or, without `release`, until the driver is cleared or
/// the player freed). Fails with REENTRANT_CALL from inside a step.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_driver_set(
    player: *mut NuxPlayer,
    driver: *const NuxPlayerDriver,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        if driver.is_null() {
            return NuxStatus::NullArgument;
        }
        let caller_size = unsafe { driver.cast::<u32>().read() };
        if !struct_size_supports(caller_size, NUX_PLAYER_DRIVER_MIN_SIZE) {
            return NuxStatus::InvalidStructSize;
        }
        let table = unsafe { driver.read() };
        let Some(drive) = table.drive else {
            return NuxStatus::NullArgument;
        };
        let _player_call = match enter_handle(player, HandleKind::Player) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        let Some(player) = (unsafe { player.as_ref() }) else {
            return NuxStatus::NullArgument;
        };
        if let Some(engine_cell) = player.artboard.engine.as_ref() {
            let Ok(mut engine) = engine_cell.try_borrow_mut() else {
                return NuxStatus::ReentrantCall;
            };
            let engine_driver = super::engine_backend::EngineCDriver {
                context: table.context,
                drive,
                release: table.release,
            };
            engine.player.set_driver(Some(Box::new(engine_driver)));
            return NuxStatus::Ok;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            let driver = CDriver {
                context: table.context,
                drive,
                release: table.release,
            };
            match player.page_player.set_driver(Some(Box::new(driver))) {
                Ok(previous) => {
                    drop(previous);
                    NuxStatus::Ok
                }
                Err(error) => page_status(error.kind),
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            NuxStatus::RuntimeError
        }
    })
}

/// Clear the player's driver, releasing it. Clearing a player with no driver
/// succeeds. Fails with REENTRANT_CALL from inside a step.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_player_driver_clear(player: *mut NuxPlayer) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _player_call = match enter_handle(player, HandleKind::Player) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        let Some(player) = (unsafe { player.as_ref() }) else {
            return NuxStatus::NullArgument;
        };
        if let Some(engine_cell) = player.artboard.engine.as_ref() {
            let Ok(mut engine) = engine_cell.try_borrow_mut() else {
                return NuxStatus::ReentrantCall;
            };
            engine.player.set_driver(None);
            return NuxStatus::Ok;
        }
        #[cfg(feature = "legacy-runtime")]
        {
            match player.page_player.set_driver(None) {
                Ok(previous) => {
                    drop(previous);
                    NuxStatus::Ok
                }
                Err(error) => page_status(error.kind),
            }
        }
        #[cfg(not(feature = "legacy-runtime"))]
        {
            NuxStatus::RuntimeError
        }
    })
}

pub(crate) fn write_status_pub(error: SceneWriteError) -> NuxStatus {
    write_status(error)
}

fn write_status(error: SceneWriteError) -> NuxStatus {
    match error {
        SceneWriteError::NotFound
        | SceneWriteError::PathNotFound
        | SceneWriteError::KeyNotFound
        | SceneWriteError::NoRowArtboard => NuxStatus::NotFound,
        SceneWriteError::UnknownProperty
        | SceneWriteError::InvalidValue
        | SceneWriteError::NotKeyedList
        | SceneWriteError::NotRowArtboard
        | SceneWriteError::KeyExists
        | SceneWriteError::PlaceOutOfRange
        | SceneWriteError::NotReplaceable
        | SceneWriteError::UnknownInput
        | SceneWriteError::UnknownObjectKind => NuxStatus::InvalidArgument,
    }
}

/// Borrow `len` bytes at `data`: NULL is allowed only with `len` 0.
unsafe fn byte_slice<'a>(data: *const u8, len: usize) -> Result<&'a [u8], NuxStatus> {
    if len == 0 {
        return Ok(&[]);
    }
    if data.is_null() {
        return Err(NuxStatus::NullArgument);
    }
    Ok(unsafe { std::slice::from_raw_parts(data, len) })
}

/// Why a host's scene object names no object.
pub(crate) enum SceneObjectFault {
    /// The struct cannot be read: NULL_ARGUMENT for a NULL struct or a NULL
    /// pointer it gives with a length, INVALID_STRUCT_SIZE for a size no
    /// header gave. Answered by its status alone.
    Unreadable(NuxStatus),
    /// The struct reads, and names nothing a write can reach: list rows with
    /// no path through to them, or an object kind this runtime does not
    /// know. A batch apply refuses it as a target, with its outcome written.
    Target(SceneWriteError),
}

impl SceneObjectFault {
    /// The status a call that reads a scene object answers for this fault.
    pub(crate) fn status(self) -> NuxStatus {
        match self {
            Self::Unreadable(status) => status,
            Self::Target(error) => write_status(error),
        }
    }
}

/// The object a host's scene object names, or the status its fault answers
/// (`SceneObjectFault::status`).
pub(crate) unsafe fn read_scene_object(
    object: *const NuxSceneObject,
) -> Result<SceneObject, NuxStatus> {
    unsafe { read_scene_target(object) }.map_err(SceneObjectFault::status)
}

/// The object a host's scene object names, or why it names none.
unsafe fn read_scene_target(
    object: *const NuxSceneObject,
) -> Result<SceneObject, SceneObjectFault> {
    use SceneObjectFault::{Target, Unreadable};
    if object.is_null() {
        return Err(Unreadable(NuxStatus::NullArgument));
    }
    let caller_size = unsafe { object.cast::<u32>().read() };
    if !struct_size_supports(caller_size, NUX_SCENE_OBJECT_MIN_SIZE) {
        return Err(Unreadable(NuxStatus::InvalidStructSize));
    }
    let caller_size = caller_size as usize;
    // A caller built before the path, the row keys or the id were appended
    // passes a shorter struct: 16 bytes names an object of the player's own
    // artboard, 32 a path with no row keys, 48 a loaded object. Only the
    // prefix the caller wrote is read.
    let known = [
        NUX_SCENE_OBJECT_MIN_SIZE,
        NUX_SCENE_OBJECT_PATH_SIZE,
        NUX_SCENE_OBJECT_ROWS_SIZE,
    ];
    if caller_size < NUX_SCENE_OBJECT_ID_SIZE && !known.contains(&caller_size) {
        return Err(Unreadable(NuxStatus::InvalidStructSize));
    }
    let mut value = NuxSceneObject {
        struct_size: 0,
        local_id: 0,
        path: std::ptr::null(),
        path_len: 0,
        row_keys: std::ptr::null(),
        row_key_count: 0,
        object_kind: NUX_SCENE_COMMAND_OBJECT_NONE,
        created_id: 0,
    };
    let prefix = caller_size.min(std::mem::size_of::<NuxSceneObject>());
    unsafe {
        std::ptr::copy_nonoverlapping(object.cast::<u8>(), (&raw mut value).cast::<u8>(), prefix);
    }
    let named = |path, rows| match value.object_kind {
        NUX_SCENE_COMMAND_OBJECT_NONE | NUX_SCENE_COMMAND_OBJECT_LOADED => {
            Ok(SceneObject::in_rows(path, rows, value.local_id))
        }
        NUX_SCENE_COMMAND_OBJECT_ID => Ok(SceneObject::created(path, rows, value.created_id)),
        _ => Err(Target(SceneWriteError::UnknownObjectKind)),
    };
    if value.path_len == 0 {
        return if value.row_key_count == 0 {
            named(Vec::new(), Vec::new())
        } else {
            // Row keys need a path through the lists they name.
            Err(Target(SceneWriteError::PathNotFound))
        };
    }
    if value.path.is_null() {
        return Err(Unreadable(NuxStatus::NullArgument));
    }
    let path = unsafe { std::slice::from_raw_parts(value.path, value.path_len) }
        .iter()
        .map(|segment| RuntimeGeometryHitPathSegment {
            artboard_global_id: segment.artboard_global_id,
            local_id: segment.local_id,
        })
        .collect();
    if value.row_key_count == 0 {
        return named(path, Vec::new());
    }
    if value.row_keys.is_null() {
        return Err(Unreadable(NuxStatus::NullArgument));
    }
    let rows = unsafe { std::slice::from_raw_parts(value.row_keys, value.row_key_count) }
        .iter()
        .map(|row| {
            Ok(RuntimeListRowKey {
                artboard_global_id: row.artboard_global_id,
                host_local_id: row.host_local_id,
                key: unsafe { byte_slice(row.key.data, row.key.len) }
                    .map_err(Unreadable)?
                    .into(),
            })
        })
        .collect::<Result<Vec<_>, SceneObjectFault>>()?;
    named(path, rows)
}

/// Run one writer call: check the writer is this turn's, read the object,
/// write `changed` when the caller asked for it.
fn with_writer(
    writer: *mut NuxSceneWriter,
    object: *const NuxSceneObject,
    out_changed: *mut bool,
    engine_body: impl FnOnce(
        &mut nuxie::engine::EngineWriter<'static>,
        nuxie::engine::ObjectRef,
    ) -> Result<bool, NuxStatus>,
    legacy_body: impl FnOnce(&mut SceneWriter<'static>, &SceneObject) -> Result<bool, SceneWriteError>,
) -> NuxStatus {
    {
        let _writer_call = match enter_handle(writer, HandleKind::SceneWriter) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        let object = match unsafe { read_scene_object(object) } {
            Ok(object) => object,
            Err(status) => return status,
        };
        // The handle is registered only while its turn's `drive` call runs,
        // and the turn holds the scene borrowed for exactly that long.
        #[cfg(not(feature = "legacy-runtime"))]
        let _ = legacy_body;
        match unsafe { &(*writer).backend } {
            WriterBackend::Engine(writer_ptr) => {
                let Some(engine_writer) = (unsafe { writer_ptr.as_mut() }) else {
                    return NuxStatus::RuntimeError;
                };
                let Some(target) = crate::engine_backend::scene_object_to_engine_ref(&object)
                else {
                    return NuxStatus::NotFound;
                };
                if engine_writer
                    .scene()
                    .object_schema_type_key(target)
                    .is_none()
                {
                    return NuxStatus::NotFound;
                }
                match engine_body(engine_writer, target) {
                    Ok(changed) => {
                        if !out_changed.is_null() {
                            unsafe { *out_changed = changed };
                        }
                        NuxStatus::Ok
                    }
                    Err(status) => status,
                }
            }
            #[cfg(feature = "legacy-runtime")]
            WriterBackend::Legacy(scene_ptr) => {
                let Some(scene) = (unsafe { scene_ptr.as_mut() }) else {
                    return NuxStatus::RuntimeError;
                };
                match legacy_body(scene, &object) {
                    Ok(changed) => {
                        if !out_changed.is_null() {
                            unsafe { *out_changed = changed };
                        }
                        NuxStatus::Ok
                    }
                    Err(error) => write_status(error),
                }
            }
        }
    }
}

fn engine_require_property_kind(
    engine: &nuxie::engine::EngineWriter<'_>,
    target: nuxie::engine::ObjectRef,
    property_key: u16,
    expected: nuxie::engine::DriverPropertyKind,
) -> Result<(), NuxStatus> {
    match engine
        .scene()
        .object_supports_driver_property(target, property_key, expected)
    {
        None => Err(NuxStatus::NotFound),
        Some(false) => Err(NuxStatus::InvalidArgument),
        Some(true) => Ok(()),
    }
}

/// Set a number property of `object` by property key. `out_changed`, when
/// not NULL, receives whether the value changed. Inside an instance a
/// driver page step carries, the value eases from the one it held to
/// `value` over the rest of the flight, and is `value` once the step lands
/// or is cancelled; a path through the placement the instance left leads
/// nowhere until then. NOT_FOUND for an unknown object or a path that leads
/// to no mounted nested artboard occurrence; INVALID_ARGUMENT for a key the
/// object has no number property of, or a value that is not finite.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_set_number(
    writer: *mut NuxSceneWriter,
    object: *const NuxSceneObject,
    property_key: u16,
    value: f32,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_writer(
            writer,
            object,
            out_changed,
            |engine, target| {
                if !value.is_finite() {
                    return Err(NuxStatus::InvalidArgument);
                }
                engine_require_property_kind(
                    engine,
                    target,
                    property_key,
                    nuxie::engine::DriverPropertyKind::Number,
                )?;
                Ok(engine.set_number(target, property_key, value))
            },
            |scene, object| scene.set_number(object, property_key, value),
        )
    })
}

/// Set an unsigned property (a count, an id, an enum such as a layout
/// record's display) of `object` by property key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_set_unsigned(
    writer: *mut NuxSceneWriter,
    object: *const NuxSceneObject,
    property_key: u16,
    value: u32,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_writer(
            writer,
            object,
            out_changed,
            |engine, target| {
                engine_require_property_kind(
                    engine,
                    target,
                    property_key,
                    nuxie::engine::DriverPropertyKind::Unsigned,
                )?;
                Ok(engine.set_unsigned(target, property_key, value))
            },
            |scene, object| scene.set_unsigned(object, property_key, value),
        )
    })
}

/// Set a boolean property of `object` by property key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_set_bool(
    writer: *mut NuxSceneWriter,
    object: *const NuxSceneObject,
    property_key: u16,
    value: bool,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_writer(
            writer,
            object,
            out_changed,
            |engine, target| {
                engine_require_property_kind(
                    engine,
                    target,
                    property_key,
                    nuxie::engine::DriverPropertyKind::Bool,
                )?;
                Ok(engine.set_bool(target, property_key, value))
            },
            |scene, object| scene.set_bool(object, property_key, value),
        )
    })
}

/// Set a color property of `object` by property key, as 0xAARRGGBB. Inside
/// an instance a driver page step carries, it eases as a number does
/// (nux_scene_writer_set_number).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_set_color(
    writer: *mut NuxSceneWriter,
    object: *const NuxSceneObject,
    property_key: u16,
    value: u32,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_writer(
            writer,
            object,
            out_changed,
            |engine, target| {
                engine_require_property_kind(
                    engine,
                    target,
                    property_key,
                    nuxie::engine::DriverPropertyKind::Color,
                )?;
                Ok(engine.set_color(target, property_key, value))
            },
            |scene, object| scene.set_color(object, property_key, value),
        )
    })
}

/// Set a text property of `object` by property key, such as a text run's
/// text. `value` must be UTF-8; it is copied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_set_text(
    writer: *mut NuxSceneWriter,
    object: *const NuxSceneObject,
    property_key: u16,
    value: NuxStringView,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let text = match with_utf8_view(value, str::to_owned) {
            Ok(text) => text,
            Err(status) => return status,
        };
        with_writer(
            writer,
            object,
            out_changed,
            |engine, target| {
                engine_require_property_kind(
                    engine,
                    target,
                    property_key,
                    nuxie::engine::DriverPropertyKind::Text,
                )?;
                Ok(engine.set_text(target, property_key, &text))
            },
            |scene, object| scene.set_text(object, property_key, &text),
        )
    })
}

/// Reset what the engine holds under `object`, the object included. A reset
/// returns the engine's state holders under the object to their start and
/// leaves every property value alone, whoever wrote it. So a property that
/// an animation or a state wrote, and that the starting state does not key,
/// keeps its value until something writes it. The state holders are scroll
/// positions, typed text, nested artboards' state machines and animations,
/// list rows, the artboard a paint paints with, layout motion in flight, and
/// the presses and hovers the player's listeners hold there. `out_changed`,
/// when not NULL, receives whether anything was reset.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_reset(
    writer: *mut NuxSceneWriter,
    object: *const NuxSceneObject,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_writer(
            writer,
            object,
            out_changed,
            |_engine, _target| Ok(false),
            |scene, object| scene.reset(object),
        )
    })
}

/// `NuxSceneCommandOutcome::refusal`: the batch applied.
pub const NUX_SCENE_COMMAND_REFUSAL_NONE: u32 = 0;
/// The buffer is malformed, refused whole: `byte_offset` names the byte
/// where it went wrong and `command_index`, when set, the record it was in.
pub const NUX_SCENE_COMMAND_REFUSAL_BUFFER: u32 = 1;
/// The buffer was made against another schema, refused whole; `reason`
/// names both digests.
pub const NUX_SCENE_COMMAND_REFUSAL_SCHEMA: u32 = 2;
/// The target names no artboard instance the round can reach, or names its
/// object by a kind this runtime does not know.
pub const NUX_SCENE_COMMAND_REFUSAL_TARGET: u32 = 3;
/// The engine refused the command at `command_index`, or attaching what the
/// batch created failed; nothing changed.
pub const NUX_SCENE_COMMAND_REFUSAL_COMMAND: u32 = 4;

/// The first four bytes of a command buffer, "NXCB", read as a
/// little-endian `uint32_t`.
pub const NUX_SCENE_COMMAND_BUFFER_MAGIC: u32 = 0x4243584E;
/// The command buffer revision this runtime reads.
pub const NUX_SCENE_COMMAND_BUFFER_REVISION: u16 = 1;
/// The command buffer header's size in bytes.
pub const NUX_SCENE_COMMAND_BUFFER_HEADER_SIZE: usize = 24;
/// The schema digest this runtime reads command buffers by. A buffer that
/// carries another is refused whole.
pub const NUX_SCENE_COMMAND_SCHEMA_DIGEST: u64 = 0x7f84b1bf89cb753d;
/// Command record tags. A `Create` whose parent is
/// `NUX_SCENE_COMMAND_OBJECT_NONE` makes a part of a motion's definition; a
/// `Drop` record longer than its element carries an exit, as a `Play`
/// record carries its motion. A runtime older than a record refuses a
/// buffer holding it whole (`NUX_SCENE_COMMAND_REFUSAL_BUFFER`).
pub const NUX_SCENE_COMMAND_TAG_CREATE: u16 = 1;
pub const NUX_SCENE_COMMAND_TAG_SET: u16 = 2;
pub const NUX_SCENE_COMMAND_TAG_DROP: u16 = 3;
pub const NUX_SCENE_COMMAND_TAG_MOVE: u16 = 4;
pub const NUX_SCENE_COMMAND_TAG_PLAY: u16 = 5;
pub const NUX_SCENE_COMMAND_TAG_END: u16 = 6;
pub const NUX_SCENE_COMMAND_TAG_PLAY_FOLLOW: u16 = 7;
pub const NUX_SCENE_COMMAND_TAG_BIND_SOURCE: u16 = 8;
pub const NUX_SCENE_COMMAND_TAG_BIND: u16 = 9;
pub const NUX_SCENE_COMMAND_TAG_INPUT: u16 = 10;
pub const NUX_SCENE_COMMAND_TAG_FIRE: u16 = 11;
pub const NUX_SCENE_COMMAND_TAG_SLEEP: u16 = 12;
pub const NUX_SCENE_COMMAND_TAG_BEGIN_FLIGHTS: u16 = 13;
pub const NUX_SCENE_COMMAND_TAG_END_FLIGHTS: u16 = 14;
/// Object reference kinds, in a buffer and in `NuxSceneCommandObject`: none
/// (where a command takes none), an object the instance was loaded with by
/// its table index, an object created by command by its id.
pub const NUX_SCENE_COMMAND_OBJECT_NONE: u32 = 0;
pub const NUX_SCENE_COMMAND_OBJECT_LOADED: u32 = 1;
pub const NUX_SCENE_COMMAND_OBJECT_ID: u32 = 2;
/// Value kinds of a `Set` record.
pub const NUX_SCENE_COMMAND_VALUE_NUMBER: u8 = 1;
pub const NUX_SCENE_COMMAND_VALUE_UNSIGNED: u8 = 2;
pub const NUX_SCENE_COMMAND_VALUE_BOOL: u8 = 3;
pub const NUX_SCENE_COMMAND_VALUE_COLOR: u8 = 4;
pub const NUX_SCENE_COMMAND_VALUE_TEXT: u8 = 5;
pub const NUX_SCENE_COMMAND_VALUE_BYTES: u8 = 6;
pub const NUX_SCENE_COMMAND_VALUE_ID: u8 = 7;
pub const NUX_SCENE_COMMAND_VALUE_ASSET: u8 = 8;

// The header carries these as literals; each is the runtime's own.
#[cfg(feature = "legacy-runtime")]
const _: () = {
    use nuxie::page_player::command_buffer as buffer;
    use nuxie::page_player::command_buffer::refusal;
    assert!(NUX_SCENE_COMMAND_REFUSAL_NONE == refusal::APPLIED);
    assert!(NUX_SCENE_COMMAND_REFUSAL_BUFFER == refusal::BUFFER);
    assert!(NUX_SCENE_COMMAND_REFUSAL_SCHEMA == refusal::SCHEMA);
    assert!(NUX_SCENE_COMMAND_REFUSAL_TARGET == refusal::TARGET);
    assert!(NUX_SCENE_COMMAND_REFUSAL_COMMAND == refusal::COMMAND);
    assert!(NUX_SCENE_COMMAND_BUFFER_MAGIC == u32::from_le_bytes(buffer::MAGIC));
    assert!(NUX_SCENE_COMMAND_BUFFER_REVISION == buffer::REVISION);
    assert!(NUX_SCENE_COMMAND_BUFFER_HEADER_SIZE == buffer::HEADER_LEN);
    assert!(NUX_SCENE_COMMAND_SCHEMA_DIGEST == buffer::SCHEMA_DIGEST);
    assert!(NUX_SCENE_COMMAND_TAG_CREATE == buffer::TAG_CREATE);
    assert!(NUX_SCENE_COMMAND_TAG_SET == buffer::TAG_SET);
    assert!(NUX_SCENE_COMMAND_TAG_DROP == buffer::TAG_DROP);
    assert!(NUX_SCENE_COMMAND_TAG_MOVE == buffer::TAG_MOVE);
    assert!(NUX_SCENE_COMMAND_TAG_PLAY == buffer::TAG_PLAY);
    assert!(NUX_SCENE_COMMAND_TAG_END == buffer::TAG_END);
    assert!(NUX_SCENE_COMMAND_TAG_PLAY_FOLLOW == buffer::TAG_PLAY_FOLLOW);
    assert!(NUX_SCENE_COMMAND_TAG_BIND_SOURCE == buffer::TAG_BIND_SOURCE);
    assert!(NUX_SCENE_COMMAND_TAG_BIND == buffer::TAG_BIND);
    assert!(NUX_SCENE_COMMAND_TAG_INPUT == buffer::TAG_INPUT);
    assert!(NUX_SCENE_COMMAND_TAG_FIRE == buffer::TAG_FIRE);
    assert!(NUX_SCENE_COMMAND_TAG_SLEEP == buffer::TAG_SLEEP);
    assert!(NUX_SCENE_COMMAND_TAG_BEGIN_FLIGHTS == buffer::TAG_BEGIN_FLIGHTS);
    assert!(NUX_SCENE_COMMAND_TAG_END_FLIGHTS == buffer::TAG_END_FLIGHTS);
    assert!(NUX_SCENE_COMMAND_OBJECT_NONE == buffer::REFERENCE_NONE);
    assert!(NUX_SCENE_COMMAND_OBJECT_LOADED == buffer::REFERENCE_LOADED);
    assert!(NUX_SCENE_COMMAND_OBJECT_ID == buffer::REFERENCE_ID);
    assert!(NUX_SCENE_COMMAND_VALUE_NUMBER == buffer::VALUE_NUMBER);
    assert!(NUX_SCENE_COMMAND_VALUE_UNSIGNED == buffer::VALUE_UNSIGNED);
    assert!(NUX_SCENE_COMMAND_VALUE_BOOL == buffer::VALUE_BOOL);
    assert!(NUX_SCENE_COMMAND_VALUE_COLOR == buffer::VALUE_COLOR);
    assert!(NUX_SCENE_COMMAND_VALUE_TEXT == buffer::VALUE_TEXT);
    assert!(NUX_SCENE_COMMAND_VALUE_BYTES == buffer::VALUE_BYTES);
    assert!(NUX_SCENE_COMMAND_VALUE_ID == buffer::VALUE_ID);
    assert!(NUX_SCENE_COMMAND_VALUE_ASSET == buffer::VALUE_ASSET);
};

/// An object as a batch's receipt names it: `kind` is
/// `NUX_SCENE_COMMAND_OBJECT_LOADED` with its table index in `value`, or
/// `NUX_SCENE_COMMAND_OBJECT_ID` with the id its create gave it. A command
/// id is 64 bits wide, as in a buffer: ids are never given twice, and a
/// 32-bit counter at a sustained thousand creates a second runs out in
/// about 49 days. `reserved` is zero. This record's layout is fixed.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NuxSceneCommandObject {
    pub kind: u32,
    pub reserved: u32,
    pub value: u64,
}

/// What `nux_scene_writer_apply_commands` answered. Fields may be appended;
/// initialize `struct_size` to `sizeof(NuxSceneCommandOutcome)`.
///
/// `refusal` is `NUX_SCENE_COMMAND_REFUSAL_NONE` for a batch that applied,
/// and then the receipt fields hold what it did; otherwise it is the kind of
/// refusal, `problem` its stable code within that kind, and nothing changed.
/// `reason` describes a refusal in words, for logs. The views (`reason`,
/// `created`, `dropped`, `moved`, `played`, `ended`) point into memory the
/// writer owns. An outcome whose `struct_size` ends at `moved_count`, as
/// one did before `played` and `ended` were added, is written up to there
/// and not past it. Each call's views stay valid and unchanged, later calls
/// in the same turn included, until the `drive` call that received the
/// writer returns; the writer and every view it gave are then freed. Copy
/// what is needed before `drive` returns, and never free or write through a
/// view. A view with a count of zero may hold any pointer and is not read.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NuxSceneCommandOutcome {
    pub struct_size: u32,
    /// One of the `NUX_SCENE_COMMAND_REFUSAL_*` constants.
    pub refusal: u32,
    /// The refusal's code within its kind; 0 for a batch that applied.
    pub problem: u32,
    /// Whether `command_index` names the command refused, or the record a
    /// malformation is in.
    pub has_command_index: bool,
    pub command_index: usize,
    /// Whether `byte_offset` names the byte of the buffer where it went
    /// wrong (a malformed buffer only).
    pub has_byte_offset: bool,
    pub byte_offset: usize,
    pub reason: NuxStringView,
    /// The instance's tree revision after the batch: a batch that creates,
    /// drops or moves anything, or starts a box leaving, moves it by one.
    pub revision: u64,
    /// Whether the batch rebuilt what the instance derives: it created,
    /// dropped or moved anything, set a property of the `Tree` class (a
    /// box's `clip`), or started a motion or an exit. A batch of other sets
    /// does not rebuild.
    pub rebuilt: bool,
    /// The ids of the objects created, in batch order (64 bits, as in a
    /// buffer).
    pub created: *const u64,
    pub created_count: usize,
    /// Every object taken out, in table order: each dropped element with
    /// everything under it.
    pub dropped: *const NuxSceneCommandObject,
    pub dropped_count: usize,
    /// The boxes moved, in batch order, each as its move named it.
    pub moved: *const NuxSceneCommandObject,
    pub moved_count: usize,
    /// The motions the batch started with `Play`, in batch order, by
    /// motion id (64 bits, as in a buffer).
    pub played: *const u64,
    pub played_count: usize,
    /// The motions the batch named in `End`, in batch order, one that had
    /// ended already included.
    pub ended: *const u64,
    pub ended_count: usize,
}

/// The smallest outcome a caller may hand: one that ends at `moved_count`,
/// as the outcome did before `played` and `ended` were appended.
pub const NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE: usize =
    std::mem::offset_of!(NuxSceneCommandOutcome, moved_count) + std::mem::size_of::<usize>();

/// The storage an outcome's views borrow.
pub(crate) struct CommandOutcome {
    pub(crate) reason: String,
    pub(crate) created: Vec<u64>,
    pub(crate) dropped: Vec<NuxSceneCommandObject>,
    pub(crate) moved: Vec<NuxSceneCommandObject>,
    pub(crate) played: Vec<u64>,
    pub(crate) ended: Vec<u64>,
}

pub(crate) fn command_object(object: &ObjectRef) -> NuxSceneCommandObject {
    match *object {
        ObjectRef::Loaded(index) => NuxSceneCommandObject {
            kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            reserved: 0,
            value: u64::from(index),
        },
        ObjectRef::Id(value) => NuxSceneCommandObject {
            kind: NUX_SCENE_COMMAND_OBJECT_ID,
            reserved: 0,
            value,
        },
    }
}

/// Apply the batch of commands in the buffer `commands` to the artboard
/// instance `target` names, inside this round: the player's own artboard
/// (local id 0 with no path), or the artboard of the nested occurrence or
/// keyed list row its path and rows lead to (local id 0 there). The buffer
/// is read during the call and not kept; its layout is the
/// `NUX_SCENE_COMMAND_BUFFER_*` header followed by one record per command
/// (docs/page-player.md, "Host driver"). The batch is checked whole and
/// applied whole or not at all, and a batch that applied counts as a change,
/// so the round settles and lays it out in this step.
///
/// `out_outcome` is required and receives the receipt or the refusal. The
/// status alone says whether it was written. These always write it, and its
/// `struct_size` then reads the smaller of the caller's size and this
/// runtime's: OK for a batch that applied; INVALID_ARGUMENT for a malformed
/// buffer, one made against another schema, a batch the engine refused, or
/// a target whose `object_kind` this runtime does not know; NOT_FOUND for a
/// target that leads nowhere (list rows named with no path included). On a
/// player whose state machine is bound to its artboard (every page with a
/// machine), drops and moves are refused and creates and sets apply. No
/// other status writes a byte of `out_outcome`, its `struct_size` included,
/// or applies anything: NULL_ARGUMENT for a NULL `writer`, `out_outcome` or
/// `target`, a NULL path, row keys or row key bytes the target gives with a
/// length, or a NULL `commands` with a length; INVALID_STRUCT_SIZE for an
/// outcome too small or a target of a size no header gave; HANDLE_MISMATCH
/// for a writer whose turn has ended; WRONG_THREAD, REENTRANT_CALL and
/// RUNTIME_ERROR as for any handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_apply_commands(
    writer: *mut NuxSceneWriter,
    target: *const NuxSceneObject,
    commands: *const u8,
    commands_len: usize,
    out_outcome: *mut NuxSceneCommandOutcome,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let _writer_call = match enter_handle(writer, HandleKind::SceneWriter) {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        // The outcome is checked before anything applies, so an applied
        // batch always has its receipt read back.
        if out_outcome.is_null() {
            return NuxStatus::NullArgument;
        }
        let caller_size = unsafe { out_outcome.cast::<u32>().read() };
        if !struct_size_supports(caller_size, NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE) {
            return NuxStatus::InvalidStructSize;
        }
        // A target that cannot be read answers its status with nothing
        // written. One that reads but names nothing a write can reach (rows
        // with no path, an unknown object kind) is refused as a target, with
        // the outcome written, as a path that leads nowhere is.
        let target = match unsafe { read_scene_target(target) } {
            Ok(target) => Ok(target),
            Err(SceneObjectFault::Target(error)) => Err(CommandRefusal::Target(error)),
            Err(SceneObjectFault::Unreadable(status)) => return status,
        };
        let bytes = match unsafe { byte_slice(commands, commands_len) } {
            Ok(bytes) => bytes,
            Err(status) => return status,
        };
        // The handle is registered only while its turn's `drive` call runs,
        // and the turn holds the scene borrowed for exactly that long.
        let Some(writer) = (unsafe { writer.as_mut() }) else {
            return NuxStatus::RuntimeError;
        };
        let (status, stored, refusal, problem, command_index, byte_offset, revision, rebuilt) =
            match writer.backend {
                WriterBackend::Engine(engine_ptr) => {
                    let Some(engine_writer) = (unsafe { engine_ptr.as_mut() }) else {
                        return NuxStatus::RuntimeError;
                    };
                    let out =
                        super::engine_backend::apply_engine_commands(engine_writer, target, bytes);
                    (
                        out.status,
                        out.stored,
                        out.refusal,
                        out.problem,
                        out.command_index,
                        out.byte_offset,
                        out.revision,
                        out.rebuilt,
                    )
                }
                #[cfg(feature = "legacy-runtime")]
                WriterBackend::Legacy(scene_ptr) => {
                    let Some(scene) = (unsafe { scene_ptr.as_mut() }) else {
                        return NuxStatus::RuntimeError;
                    };
                    let answer =
                        target.and_then(|target| scene.apply_command_buffer(&target, bytes));
                    let (status, stored) = match &answer {
                        Ok(receipt) => (
                            NuxStatus::Ok,
                            CommandOutcome {
                                reason: String::new(),
                                created: receipt.created.clone(),
                                dropped: receipt.dropped.iter().map(command_object).collect(),
                                moved: receipt.moved.iter().map(command_object).collect(),
                                played: receipt.played.clone(),
                                ended: receipt.ended.clone(),
                            },
                        ),
                        Err(refusal) => (
                            match refusal {
                                CommandRefusal::Target(error) => write_status(*error),
                                CommandRefusal::Batch(_) | CommandRefusal::Buffer(_) => {
                                    NuxStatus::InvalidArgument
                                }
                            },
                            CommandOutcome {
                                reason: refusal.to_string(),
                                created: Vec::new(),
                                dropped: Vec::new(),
                                moved: Vec::new(),
                                played: Vec::new(),
                                ended: Vec::new(),
                            },
                        ),
                    };
                    let (refusal, problem, command_index, byte_offset) = match &answer {
                        Ok(_) => (NUX_SCENE_COMMAND_REFUSAL_NONE, 0, None, None),
                        Err(refusal) => (
                            refusal.kind(),
                            refusal.problem_code(),
                            refusal.command_index(),
                            refusal.byte_offset(),
                        ),
                    };
                    let (revision, rebuilt) = answer
                        .as_ref()
                        .map_or((0, false), |receipt| (receipt.revision, receipt.rebuilt));
                    (
                        status,
                        stored,
                        refusal,
                        problem,
                        command_index,
                        byte_offset,
                        revision,
                        rebuilt,
                    )
                }
            };
        writer.outcomes.push(stored);
        let stored = writer.outcomes.last().expect("just stored");
        let outcome = NuxSceneCommandOutcome {
            struct_size: u32::try_from(std::mem::size_of::<NuxSceneCommandOutcome>())
                .unwrap_or(u32::MAX),
            refusal,
            problem,
            has_command_index: command_index.is_some(),
            command_index: command_index.unwrap_or(0),
            has_byte_offset: byte_offset.is_some(),
            byte_offset: byte_offset.unwrap_or(0),
            reason: optional_byte_view(Some(stored.reason.as_bytes())),
            revision,
            rebuilt,
            created: stored.created.as_ptr(),
            created_count: stored.created.len(),
            dropped: stored.dropped.as_ptr(),
            dropped_count: stored.dropped.len(),
            moved: stored.moved.as_ptr(),
            moved_count: stored.moved.len(),
            played: stored.played.as_ptr(),
            played_count: stored.played.len(),
            ended: stored.ended.as_ptr(),
            ended_count: stored.ended.len(),
        };
        match unsafe {
            write_caller_struct(out_outcome, &outcome, NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE)
        } {
            Ok(()) => status,
            Err(status) => status,
        }
    })
}

#[cfg(test)]
#[path = "scene_commands_tests.rs"]
mod scene_commands_tests;

/// Test support for what a buffer cannot carry yet: a `Drop` with an exit has
/// no buffer record until stage 3e, so a test hands `commands` as values to
/// the instance `target` names, through the same writer a buffer's batch
/// goes through in `nux_scene_writer_apply_commands`.
#[cfg(test)]
pub(crate) fn apply_commands_as_values(
    writer: *mut NuxSceneWriter,
    target: &NuxSceneObject,
    commands: &[nuxie::page_player::Command],
) -> Result<(), CommandRefusal> {
    let target = unsafe { read_scene_object(target) }.expect("a scene object");
    let writer = unsafe { writer.as_mut() }.expect("a writer");
    let WriterBackend::Legacy(scene_ptr) = writer.backend else {
        panic!("apply_commands_as_values requires a legacy writer");
    };
    let scene = unsafe { scene_ptr.as_mut() }.expect("a scene");
    scene.apply_commands(&target, commands).map(|_| ())
}

/// Replace the instance the nested artboard host `host` holds with a fresh
/// instance of the same artboard, made from the file: its objects hold the
/// file's values, its scripts run their setup, and nothing the old instance
/// played or was written reaches it. The old instance and its scripts are
/// discarded at once. The host keeps its nested animations, which start
/// again on the new instance at their entries; its focus, accessibility
/// place and layout take the new instance, which plays its first frame, so
/// an object inside it can be written in the same round. `out_changed`, when
/// not NULL, receives true. NOT_FOUND for an object that is not found or a
/// path that leads nowhere; INVALID_ARGUMENT for an object that hosts no
/// nested artboard or nothing now, or one a live move, a bound artboard
/// property or a view model owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_replace_instance(
    writer: *mut NuxSceneWriter,
    host: *const NuxSceneObject,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_writer(
            writer,
            host,
            out_changed,
            |_engine, _target| Err(NuxStatus::InvalidArgument),
            |scene, host| scene.replace_instance(host),
        )
    })
}

/// Run one row call on the keyed list `list` with `key`: check the writer is
/// this turn's, read the list and the key, write `changed` when the caller
/// asked for it.
fn with_row(
    writer: *mut NuxSceneWriter,
    list: *const NuxSceneObject,
    key: NuxByteView,
    out_changed: *mut bool,
    body: impl FnOnce(&mut SceneWriter<'static>, &SceneObject, &[u8]) -> Result<bool, SceneWriteError>,
) -> NuxStatus {
    let key = match unsafe { byte_slice(key.data, key.len) } {
        Ok(key) => key,
        Err(status) => return status,
    };
    with_writer(
        writer,
        list,
        out_changed,
        |_engine, _target| Err(NuxStatus::InvalidArgument),
        |scene, list| body(scene, list, key),
    )
}

/// Mount a row by `key` at the end of the keyed list `list`: a fresh
/// instance of the list's row artboard with its machine at entry and the
/// file's values. An object inside the row can be written in the same
/// round. The key's bytes are copied and compared only for equality.
/// `out_changed`, when not NULL, receives true. NOT_FOUND for a list that
/// is not found, or whose row artboard the file does not have;
/// INVALID_ARGUMENT for an object that is not a keyed list, or a key already
/// mounted there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_mount_row(
    writer: *mut NuxSceneWriter,
    list: *const NuxSceneObject,
    key: NuxByteView,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_row(writer, list, key, out_changed, |scene, list, key| {
            scene.mount_row(list, key)
        })
    })
}

/// Mount a row by `key` at the end of the keyed list `list`, as
/// `nux_scene_writer_mount_row` does, made from `artboard`: an index into the
/// file's artboards that the list declares, its row artboard or one of its
/// further declared artboards. `out_changed`, when not NULL, receives true.
/// NOT_FOUND for a list that is not found, or a declared artboard the file
/// does not have; INVALID_ARGUMENT for an object that is not a keyed list,
/// an artboard the list does not declare, or a key already mounted there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_mount_row_from(
    writer: *mut NuxSceneWriter,
    list: *const NuxSceneObject,
    key: NuxByteView,
    artboard: u32,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_row(writer, list, key, out_changed, |scene, list, key| {
            scene.mount_row_from(list, key, artboard)
        })
    })
}

/// Remove the row mounted by `key` from the keyed list `list`. Its
/// instance, machine and every state they hold are discarded; a later mount
/// of the same key makes a new row. `out_changed`, when not NULL, receives
/// true. NOT_FOUND for a list that is not found or a key not mounted there;
/// INVALID_ARGUMENT for an object that is not a keyed list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_remove_row(
    writer: *mut NuxSceneWriter,
    list: *const NuxSceneObject,
    key: NuxByteView,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_row(writer, list, key, out_changed, |scene, list, key| {
            scene.remove_row(list, key)
        })
    })
}

/// Move the row mounted by `key` to `place` among the keyed list's rows, 0
/// being the first; the other rows keep their order, and the row keeps its
/// instance and all its state. `out_changed`, when not NULL, receives
/// whether its place changed. NOT_FOUND for a list that is not found or a
/// key not mounted there; INVALID_ARGUMENT for an object that is not a
/// keyed list or a place past the last row.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_move_row(
    writer: *mut NuxSceneWriter,
    list: *const NuxSceneObject,
    key: NuxByteView,
    place: usize,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        with_row(writer, list, key, out_changed, |scene, list, key| {
            scene.move_row(list, key, place)
        })
    })
}

/// Set the number input named `input` of the machine the keyed list `list`
/// plays on the row mounted by `key`: the row artboard's default machine, or
/// its first. A row mounted in the same round has its machine already. A new
/// value wakes a quiet row, and the round's settle lets the machine take a
/// transition it opens within the step; a sleeping row keeps the value until
/// it wakes. `out_changed`, when not NULL, receives whether the value
/// changed. NOT_FOUND for a list that is not found or a key not mounted
/// there; INVALID_ARGUMENT for an object that is not a keyed list, a value
/// that is not finite, a row with no machine, or an input the machine does
/// not have by that name as a number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_set_row_input_number(
    writer: *mut NuxSceneWriter,
    list: *const NuxSceneObject,
    key: NuxByteView,
    input: NuxStringView,
    value: f32,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let input = match with_utf8_view(input, str::to_owned) {
            Ok(input) => input,
            Err(status) => return status,
        };
        with_row(writer, list, key, out_changed, |scene, list, key| {
            scene.set_row_input_number(list, key, &input, value)
        })
    })
}

/// Set the bool input named `input` of the machine the keyed list `list`
/// plays on the row mounted by `key`, as
/// `nux_scene_writer_set_row_input_number` does. INVALID_ARGUMENT for an
/// input the machine does not have by that name as a bool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nux_scene_writer_set_row_input_bool(
    writer: *mut NuxSceneWriter,
    list: *const NuxSceneObject,
    key: NuxByteView,
    input: NuxStringView,
    value: bool,
    out_changed: *mut bool,
) -> NuxStatus {
    ffi_guard(NuxStatus::RuntimeError, || {
        let input = match with_utf8_view(input, str::to_owned) {
            Ok(input) => input,
            Err(status) => return status,
        };
        with_row(writer, list, key, out_changed, |scene, list, key| {
            scene.set_row_input_bool(list, key, &input, value)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuxie::page_player::{OwnedPlayerEventProperty, OwnedPlayerEventPropertyValue};
    use nuxie_runtime::{
        RuntimeGeometryHitOccurrence, RuntimeGeometryHitPathSegment, StateMachineEventContext,
    };

    /// A report's C view carries its listener target, path, list rows and
    /// properties, each pointing at storage that holds what the event holds.
    #[test]
    fn a_report_view_carries_target_path_rows_and_properties() {
        let event = OwnedPlayerEvent {
            context: Some(StateMachineEventContext::new(
                vec![RuntimeGeometryHitPathSegment {
                    artboard_global_id: 7,
                    local_id: 11,
                }],
                vec![RuntimeGeometryHitOccurrence {
                    artboard_global_id: 7,
                    host_local_id: 5,
                    item_index: 2,
                    occurrence_identity: 41,
                }],
            )),
            source_artboard_global_id: Some(3),
            event_local_index: 4,
            event_core_type: 128,
            name: Some(b"tap".to_vec().into_boxed_slice()),
            url: None,
            target: None,
            seconds_delay: 0.0,
            properties: vec![OwnedPlayerEventProperty {
                name: Some(b"count".to_vec().into_boxed_slice()),
                value: OwnedPlayerEventPropertyValue::Number(2.5),
            }],
            view_model_instance_id: None,
            listener_target_local_id: Some(9),
            field_text: Some(FieldText::new("ada")),
            motion_ended: None,
        };
        let unheard = OwnedPlayerEvent {
            context: None,
            listener_target_local_id: None,
            properties: Vec::new(),
            field_text: None,
            ..event.clone()
        };
        let events = [event, unheard];
        let views = report_views(&events);
        let [heard, unheard] = views.reports.as_slice() else {
            panic!("two reports");
        };
        assert!(heard.has_listener_target);
        assert_eq!(heard.listener_target_local_id, 9);
        assert!(heard.has_source_artboard_global_id);
        assert_eq!(heard.source_artboard_global_id, 3);
        assert_eq!((heard.event_local_index, heard.event_core_type), (4, 128));
        let name =
            unsafe { std::slice::from_raw_parts(heard.name.data.cast::<u8>(), heard.name.len) };
        assert_eq!(name, b"tap");
        let path = unsafe { std::slice::from_raw_parts(heard.path, heard.path_len) };
        assert_eq!(
            path.iter()
                .map(|segment| (segment.artboard_global_id, segment.local_id))
                .collect::<Vec<_>>(),
            [(7, 11)]
        );
        let rows = unsafe { std::slice::from_raw_parts(heard.list_items, heard.list_item_count) };
        assert_eq!(
            rows.iter()
                .map(|row| (row.host_local_id, row.item_index, row.occurrence_identity))
                .collect::<Vec<_>>(),
            [(5, 2, 41)]
        );
        assert_eq!(heard.property_count, 1);
        assert_eq!(
            heard.property_stride,
            std::mem::size_of::<NuxPlayerEventPropertyView>()
        );
        let property = unsafe { &*heard.properties };
        assert_eq!(property.number_value, 2.5);

        assert!(heard.struct_size as usize >= NUX_PLAYER_DRIVER_REPORT_FIELD_TEXT_SIZE);
        assert!(heard.has_field_text);
        let text = unsafe {
            std::slice::from_raw_parts(heard.field_text.data.cast::<u8>(), heard.field_text.len)
        };
        assert_eq!(text, b"ada");

        assert!(!unheard.has_listener_target);
        assert_eq!(
            (
                unheard.path_len,
                unheard.list_item_count,
                unheard.property_count
            ),
            (0, 0, 0)
        );
        assert!(!unheard.has_field_text);
        assert_eq!(unheard.field_text.len, 0);
    }

    /// The field text is appended after every earlier field, so a host built
    /// before it reads what it did, and a report's `struct_size` covers it.
    #[test]
    fn a_report_appends_its_field_text_after_the_row_keys() {
        use std::mem::{offset_of, size_of};
        let rows_end = offset_of!(NuxPlayerDriverReport, row_key_count) + size_of::<usize>();
        assert!(offset_of!(NuxPlayerDriverReport, has_field_text) >= rows_end);
        assert!(
            offset_of!(NuxPlayerDriverReport, field_text)
                > offset_of!(NuxPlayerDriverReport, has_field_text)
        );
        assert!(NUX_PLAYER_DRIVER_REPORT_FIELD_TEXT_SIZE <= size_of::<NuxPlayerDriverReport>());
        assert!(
            offset_of!(NuxPlayerDriverReport, has_motion_ended)
                >= NUX_PLAYER_DRIVER_REPORT_FIELD_TEXT_SIZE
        );
        assert!(
            offset_of!(NuxPlayerDriverReport, motion_ended)
                > offset_of!(NuxPlayerDriverReport, has_motion_ended)
        );
        assert_eq!(
            NUX_PLAYER_DRIVER_REPORT_MOTION_ENDED_SIZE,
            size_of::<NuxPlayerDriverReport>()
        );
    }

    /// A `NuxSceneObject` as a caller built before the path was appended
    /// lays it out.
    #[repr(C)]
    struct OldSceneObject {
        struct_size: u32,
        local_id: usize,
    }

    /// What the driver below was told, call by call.
    #[derive(Default)]
    struct Answers {
        answers: Vec<(&'static str, NuxStatus, bool)>,
    }

    const WIDTH: u16 = 61022;
    const TEXT: u16 = 268;

    unsafe fn answer(
        answers: &mut Answers,
        what: &'static str,
        call: impl FnOnce(*mut bool) -> NuxStatus,
    ) {
        let mut changed = false;
        let status = call(&mut changed);
        answers.answers.push((what, status, changed));
    }

    /// On the "chosen" report, writes through the report's path and through
    /// an old-size object, and tries every way a path can be refused.
    unsafe extern "C" fn drive_chosen(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        use nuxie_runtime::occurrence_fixture::{card, page};
        let answers = unsafe { &mut *context.cast::<Answers>() };
        let round = unsafe { &*round };
        let reports = unsafe { std::slice::from_raw_parts(round.reports, round.report_count) };
        for report in reports {
            let name = unsafe {
                std::slice::from_raw_parts(report.name.data.cast::<u8>(), report.name.len)
            };
            if name != b"chosen" {
                continue;
            }
            let object = |local_id, path, path_len| NuxSceneObject {
                struct_size: u32::try_from(std::mem::size_of::<NuxSceneObject>()).unwrap(),
                local_id,
                path,
                path_len,
                row_keys: std::ptr::null(),
                row_key_count: 0,
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                created_id: 0,
            };
            unsafe {
                let old = OldSceneObject {
                    struct_size: u32::try_from(std::mem::size_of::<OldSceneObject>()).unwrap(),
                    local_id: page::BELOW_RECORD,
                };
                answer(answers, "old size names the page", |changed| {
                    nux_scene_writer_set_number(
                        writer,
                        (&raw const old).cast(),
                        WIDTH,
                        120.0,
                        changed,
                    )
                });
                let run = object(card::RUN, report.path, report.path_len);
                let text = "Chosen";
                answer(answers, "the report's path", |changed| {
                    nux_scene_writer_set_text(
                        writer,
                        &run,
                        TEXT,
                        NuxStringView {
                            data: text.as_ptr().cast(),
                            len: text.len(),
                        },
                        changed,
                    )
                });
                let null = object(card::RUN, std::ptr::null(), 1);
                answer(answers, "a null path with a length", |changed| {
                    nux_scene_writer_set_number(writer, &null, WIDTH, 1.0, changed)
                });
                let mut short = run;
                short.struct_size =
                    u32::try_from(std::mem::offset_of!(NuxSceneObject, path_len)).unwrap();
                answer(answers, "a size that ends inside the path", |changed| {
                    nux_scene_writer_set_number(writer, &short, WIDTH, 1.0, changed)
                });
                let nowhere = [NuxScenePathSegment {
                    artboard_global_id: (*report.path).artboard_global_id,
                    local_id: 999,
                }];
                let lost = object(card::RUN, nowhere.as_ptr(), 1);
                answer(answers, "a path that leads nowhere", |changed| {
                    nux_scene_writer_set_number(writer, &lost, WIDTH, 1.0, changed)
                });
                let reset = object(card::FIELD_BOX, nowhere.as_ptr(), 1);
                answer(answers, "a reset on a path that leads nowhere", |changed| {
                    nux_scene_writer_reset(writer, &reset, changed)
                });
            }
        }
        NuxStatus::Ok
    }

    unsafe fn step(player: *mut NuxPlayer, pointers: &[crate::NuxPlayerPointerEvent]) {
        let step = crate::NuxPlayerStep {
            pointers: pointers.as_ptr(),
            pointer_count: pointers.len(),
            elapsed_seconds: 1.0 / 60.0,
            ..crate::NuxPlayerStep::default()
        };
        let mut result = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                crate::nux_player_step(player, &step, &mut result),
                NuxStatus::Ok
            );
            crate::nux_player_step_result_free(result);
        }
    }

    /// Through the C edge, an old-size `NuxSceneObject` names an object of
    /// the player's own artboard, and one with a report's path names that
    /// object in the use the report came from, not in the other use. A null
    /// path with a length, a size that ends inside the path and a path that
    /// leads nowhere are refused and change nothing.
    #[test]
    fn a_scene_object_path_writes_one_use_and_an_old_size_writes_the_page() {
        use nuxie::runtime::{
            generated::core_registry::CoreRegistry, layout_component::LayoutComponent,
            nested_artboard_layout::NestedArtboardLayout,
        };
        use nuxie_runtime::occurrence_fixture::{
            PageMachine, RUN_TEXT, card, page, two_uses_fixture,
        };
        let bytes = two_uses_fixture(PageMachine::OneLayer);
        let mut file = std::ptr::null_mut();
        let mut instance = std::ptr::null_mut();
        let mut player = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                crate::nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &crate::NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_new_default(instance, &mut player),
                NuxStatus::Ok
            );
            for _ in 0..60 {
                step(player, &[]);
            }
        }
        let page_board = unsafe { &*player }
            .artboard
            .instance
            .borrow()
            .native_handle();
        let object = |board: &nuxie::RuntimeArtboardInstanceHandle, local_id: usize| {
            board
                .with_artboard(|board| board.objects()[local_id].clone())
                .expect("an object")
        };
        let card_of = |host| {
            object(&page_board, host)
                .with_downcast::<NestedArtboardLayout, _>(|host| {
                    (
                        host.layout_bounds(),
                        host.base.base.artboard_instance_handle(0),
                    )
                })
                .and_then(|(bounds, card)| Some((bounds, card?)))
                .expect("a hosted card")
        };
        let run_text = |host| {
            CoreRegistry::get_string_handle(&object(&card_of(host).1, card::RUN), i32::from(TEXT))
                .expect("the run's text")
        };
        let (host, first) = card_of(page::FIRST);
        let button = object(&first, card::BUTTON)
            .with_downcast::<LayoutComponent, _>(|button| button.layout_bounds())
            .expect("the button");
        let (x, y) = (
            host.left() + button.left() + button.width() / 2.0,
            host.top() + button.top() + button.height() / 2.0,
        );

        let mut answers = Answers::default();
        let driver = NuxPlayerDriver {
            struct_size: u32::try_from(std::mem::size_of::<NuxPlayerDriver>()).unwrap(),
            context: (&raw mut answers).cast(),
            drive: Some(drive_chosen),
            release: None,
        };
        let pointer = |kind| crate::NuxPlayerPointerEvent {
            kind,
            x,
            y,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        };
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            step(
                player,
                &[
                    pointer(crate::NUX_PLAYER_POINTER_KIND_DOWN),
                    pointer(crate::NUX_PLAYER_POINTER_KIND_UP),
                ],
            );
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        }
        assert_eq!(
            answers.answers,
            [
                ("old size names the page", NuxStatus::Ok, true),
                ("the report's path", NuxStatus::Ok, true),
                ("a null path with a length", NuxStatus::NullArgument, false),
                (
                    "a size that ends inside the path",
                    NuxStatus::InvalidStructSize,
                    false
                ),
                ("a path that leads nowhere", NuxStatus::NotFound, false),
                (
                    "a reset on a path that leads nowhere",
                    NuxStatus::NotFound,
                    false
                ),
            ]
        );
        assert_eq!(run_text(page::FIRST), "Chosen");
        assert_eq!(run_text(page::SECOND), RUN_TEXT);
        assert_eq!(
            CoreRegistry::get_double_handle(
                &object(&page_board, page::BELOW_RECORD),
                i32::from(WIDTH)
            ),
            Some(120.0)
        );
        unsafe {
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }

    /// A `NuxSceneObject` as a caller built before the row keys were
    /// appended lays it out.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PathSceneObject {
        struct_size: u32,
        local_id: usize,
        path: *const NuxScenePathSegment,
        path_len: usize,
    }

    /// What the keyed rows driver does next, and what it was told.
    #[derive(Default)]
    struct Rows {
        next: Option<unsafe fn(&mut Rows, *mut NuxSceneWriter)>,
        answers: Vec<(&'static str, NuxStatus, bool)>,
        heard: Vec<(Vec<(u32, usize)>, Vec<(u32, usize, Vec<u8>)>)>,
    }

    fn key(bytes: &[u8]) -> NuxByteView {
        NuxByteView {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    fn sized<T>() -> u32 {
        u32::try_from(std::mem::size_of::<T>()).unwrap()
    }

    /// The "Cards" list as each size of caller names it.
    fn cards_list() -> (OldSceneObject, PathSceneObject, NuxSceneObject) {
        use nuxie_runtime::keyed_rows_fixture::page;
        (
            OldSceneObject {
                struct_size: sized::<OldSceneObject>(),
                local_id: page::CARDS,
            },
            PathSceneObject {
                struct_size: sized::<PathSceneObject>(),
                local_id: page::CARDS,
                path: std::ptr::null(),
                path_len: 0,
            },
            NuxSceneObject {
                struct_size: sized::<NuxSceneObject>(),
                local_id: page::CARDS,
                path: std::ptr::null(),
                path_len: 0,
                row_keys: std::ptr::null(),
                row_key_count: 0,
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                created_id: 0,
            },
        )
    }

    /// Mount three rows, one through each size of caller, and write the
    /// footer through an old-size object.
    unsafe fn mount_three(rows: &mut Rows, writer: *mut NuxSceneWriter) {
        use nuxie_runtime::keyed_rows_fixture::page;
        let (old, path, new) = cards_list();
        unsafe {
            answer_rows(rows, "mount through a 16 byte object", |changed| {
                nux_scene_writer_mount_row(
                    writer,
                    (&raw const old).cast(),
                    key(b"monthly"),
                    changed,
                )
            });
            answer_rows(rows, "mount through a 32 byte object", |changed| {
                nux_scene_writer_mount_row(
                    writer,
                    (&raw const path).cast(),
                    key(b"yearly"),
                    changed,
                )
            });
            answer_rows(rows, "mount through a 48 byte object", |changed| {
                nux_scene_writer_mount_row(writer, &new, key(b"lifetime"), changed)
            });
            let footer = OldSceneObject {
                struct_size: sized::<OldSceneObject>(),
                local_id: page::FOOTER_RECORD,
            };
            answer_rows(rows, "an old size names the page", |changed| {
                nux_scene_writer_set_number(
                    writer,
                    (&raw const footer).cast(),
                    WIDTH,
                    120.0,
                    changed,
                )
            });
        }
    }

    /// Move, remove, and every way a row call is refused.
    unsafe fn reorder(rows: &mut Rows, writer: *mut NuxSceneWriter) {
        use nuxie_runtime::keyed_rows_fixture::page;
        let (_, _, list) = cards_list();
        let footer = NuxSceneObject {
            local_id: page::FOOTER,
            ..list
        };
        unsafe {
            answer_rows(rows, "move", |changed| {
                nux_scene_writer_move_row(writer, &list, key(b"lifetime"), 0, changed)
            });
            answer_rows(rows, "remove", |changed| {
                nux_scene_writer_remove_row(writer, &list, key(b"monthly"), changed)
            });
            answer_rows(rows, "move a key not mounted", |changed| {
                nux_scene_writer_move_row(writer, &list, key(b"monthly"), 0, changed)
            });
            answer_rows(rows, "mount a key mounted", |changed| {
                nux_scene_writer_mount_row(writer, &list, key(b"yearly"), changed)
            });
            answer_rows(rows, "move past the end", |changed| {
                nux_scene_writer_move_row(writer, &list, key(b"yearly"), 2, changed)
            });
            answer_rows(rows, "mount on an object that is not a list", |changed| {
                nux_scene_writer_mount_row(writer, &footer, key(b"weekly"), changed)
            });
            answer_rows(rows, "a null key with a length", |changed| {
                nux_scene_writer_mount_row(
                    writer,
                    &list,
                    NuxByteView {
                        data: std::ptr::null(),
                        len: 3,
                    },
                    changed,
                )
            });
        }
    }

    unsafe fn answer_rows(
        rows: &mut Rows,
        what: &'static str,
        call: impl FnOnce(*mut bool) -> NuxStatus,
    ) {
        let mut changed = false;
        let status = call(&mut changed);
        rows.answers.push((what, status, changed));
    }

    /// Runs the next step's work in round 0; on the "chosen" report, keeps
    /// its path and row keys and writes through them, and tries the ways a
    /// row key can be refused.
    unsafe extern "C" fn drive_rows(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        use nuxie_runtime::keyed_rows_fixture::card;
        let rows = unsafe { &mut *context.cast::<Rows>() };
        let round = unsafe { &*round };
        if round.index == 0
            && let Some(next) = rows.next.take()
        {
            unsafe { next(rows, writer) };
        }
        let reports = unsafe { std::slice::from_raw_parts(round.reports, round.report_count) };
        for report in reports {
            let name = unsafe {
                std::slice::from_raw_parts(report.name.data.cast::<u8>(), report.name.len)
            };
            if name != b"chosen" {
                continue;
            }
            let path = unsafe { std::slice::from_raw_parts(report.path, report.path_len) };
            let keys = unsafe { std::slice::from_raw_parts(report.row_keys, report.row_key_count) };
            rows.heard.push((
                path.iter()
                    .map(|segment| (segment.artboard_global_id, segment.local_id))
                    .collect(),
                keys.iter()
                    .map(|row| {
                        (row.artboard_global_id, row.host_local_id, unsafe {
                            std::slice::from_raw_parts(row.key.data, row.key.len).to_vec()
                        })
                    })
                    .collect(),
            ));
            let run = NuxSceneObject {
                struct_size: sized::<NuxSceneObject>(),
                local_id: card::RUN,
                path: report.path,
                path_len: report.path_len,
                row_keys: report.row_keys,
                row_key_count: report.row_key_count,
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                created_id: 0,
            };
            let text = "Chosen";
            unsafe {
                answer_rows(rows, "the report's path and key", |changed| {
                    nux_scene_writer_set_text(
                        writer,
                        &run,
                        TEXT,
                        NuxStringView {
                            data: text.as_ptr().cast(),
                            len: text.len(),
                        },
                        changed,
                    )
                });
                let mut no_keys = run;
                no_keys.struct_size = sized::<PathSceneObject>();
                answer_rows(
                    rows,
                    "the report's path through a 32 byte object",
                    |changed| nux_scene_writer_set_number(writer, &no_keys, WIDTH, 1.0, changed),
                );
                let mut inside = run;
                inside.struct_size =
                    u32::try_from(std::mem::offset_of!(NuxSceneObject, row_key_count)).unwrap();
                answer_rows(rows, "a size that ends inside the row keys", |changed| {
                    nux_scene_writer_set_number(writer, &inside, WIDTH, 1.0, changed)
                });
                let mut null = run;
                null.row_keys = std::ptr::null();
                answer_rows(rows, "null row keys with a count", |changed| {
                    nux_scene_writer_set_number(writer, &null, WIDTH, 1.0, changed)
                });
                let unknown = [NuxSceneRowKey {
                    key: key(b"weekly"),
                    ..*report.row_keys
                }];
                let mut lost = run;
                lost.row_keys = unknown.as_ptr();
                answer_rows(rows, "a key not mounted", |changed| {
                    nux_scene_writer_set_number(writer, &lost, WIDTH, 1.0, changed)
                });
            }
        }
        NuxStatus::Ok
    }

    /// Through the C edge: the three row calls mount, move and remove rows by
    /// key, a 16 or 32 byte `NuxSceneObject` still names the list and the
    /// page, a report from a row carries its key beside its path, and the
    /// path and key handed back write that row only. Each refusal changes
    /// nothing.
    #[test]
    fn row_calls_and_row_keys_through_the_c_edge() {
        use nuxie::runtime::{
            artboard_component_list::ArtboardComponentList, generated::core_registry::CoreRegistry,
            layout_component::LayoutComponent,
        };
        use nuxie_runtime::keyed_rows_fixture::{Cards, RUN_TEXT, card, keyed_plans_fixture, page};
        let bytes = keyed_plans_fixture(Cards::Keyed);
        let mut file = std::ptr::null_mut();
        let mut instance = std::ptr::null_mut();
        let mut player = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                crate::nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &crate::NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_new_default(instance, &mut player),
                NuxStatus::Ok
            );
        }
        let mut rows = Rows::default();
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut rows).cast(),
            drive: Some(drive_rows),
            release: None,
        };
        rows.next = Some(mount_three);
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            for _ in 0..60 {
                step(player, &[]);
            }
        }
        let page_board = unsafe { &*player }
            .artboard
            .instance
            .borrow()
            .native_handle();
        let object = |board: &nuxie::RuntimeArtboardInstanceHandle, local_id: usize| {
            board
                .with_artboard(|board| board.objects()[local_id].clone())
                .expect("an object")
        };
        let list = object(&page_board, page::CARDS);
        let keys = || {
            list.with_downcast::<ArtboardComponentList, _>(|list| {
                list.row_keys()
                    .into_iter()
                    .map(|key| String::from_utf8_lossy(key).into_owned())
                    .collect::<Vec<_>>()
            })
            .expect("the list")
        };
        let row = |index: i32| {
            list.with_downcast::<ArtboardComponentList, _>(|list| list.artboard_instance(index))
                .flatten()
                .expect("a row")
        };
        let run_text = |index| {
            CoreRegistry::get_string_handle(&object(&row(index), card::RUN), i32::from(TEXT))
                .expect("the run's text")
        };
        assert_eq!(keys(), ["monthly", "yearly", "lifetime"]);

        let yearly = row(1);
        let button = object(&yearly, card::BUTTON)
            .with_downcast::<LayoutComponent, _>(|button| button.layout_bounds())
            .expect("the button");
        let (x, y) = yearly.with_artboard(|row| (row.layout_x(), row.layout_y()));
        let (x, y) = (
            x + button.left() + button.width() / 2.0,
            y + button.top() + button.height() / 2.0,
        );
        let pointer = |kind| crate::NuxPlayerPointerEvent {
            kind,
            x,
            y,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        };
        unsafe {
            step(
                player,
                &[
                    pointer(crate::NUX_PLAYER_POINTER_KIND_DOWN),
                    pointer(crate::NUX_PLAYER_POINTER_KIND_UP),
                ],
            );
        }
        assert_eq!(run_text(1), "Chosen");
        assert_eq!(run_text(0), RUN_TEXT);
        assert_eq!(run_text(2), RUN_TEXT);
        let page_id = rows.heard[0].0[0].0;
        assert_eq!(
            rows.heard,
            [(
                vec![(page_id, page::CARDS)],
                vec![(page_id, page::CARDS, b"yearly".to_vec())]
            )]
        );

        rows.next = Some(reorder);
        unsafe {
            step(player, &[]);
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        }
        assert_eq!(keys(), ["lifetime", "yearly"]);
        assert_eq!(run_text(1), "Chosen");
        assert_eq!(
            rows.answers,
            [
                ("mount through a 16 byte object", NuxStatus::Ok, true),
                ("mount through a 32 byte object", NuxStatus::Ok, true),
                ("mount through a 48 byte object", NuxStatus::Ok, true),
                ("an old size names the page", NuxStatus::Ok, true),
                ("the report's path and key", NuxStatus::Ok, true),
                (
                    "the report's path through a 32 byte object",
                    NuxStatus::NotFound,
                    false
                ),
                (
                    "a size that ends inside the row keys",
                    NuxStatus::InvalidStructSize,
                    false
                ),
                ("null row keys with a count", NuxStatus::NullArgument, false),
                ("a key not mounted", NuxStatus::NotFound, false),
                ("move", NuxStatus::Ok, true),
                ("remove", NuxStatus::Ok, true),
                ("move a key not mounted", NuxStatus::NotFound, false),
                ("mount a key mounted", NuxStatus::InvalidArgument, false),
                ("move past the end", NuxStatus::InvalidArgument, false),
                (
                    "mount on an object that is not a list",
                    NuxStatus::InvalidArgument,
                    false
                ),
                ("a null key with a length", NuxStatus::NullArgument, false),
            ]
        );
        assert_eq!(
            CoreRegistry::get_double_handle(
                &object(&page_board, page::FOOTER_RECORD),
                i32::from(WIDTH)
            ),
            Some(120.0)
        );
        unsafe {
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }

    /// Mount rows from each artboard the list declares, and from ones it
    /// does not.
    unsafe fn mount_declared(rows: &mut Rows, writer: *mut NuxSceneWriter) {
        use nuxie_runtime::keyed_rows_fixture::{BANNER_ARTBOARD, CARD_ARTBOARD, MISSING_ARTBOARD};
        let (_, _, list) = cards_list();
        unsafe {
            answer_rows(rows, "mount from the card", |changed| {
                nux_scene_writer_mount_row_from(writer, &list, key(b"card"), CARD_ARTBOARD, changed)
            });
            answer_rows(rows, "mount from the banner", |changed| {
                nux_scene_writer_mount_row_from(
                    writer,
                    &list,
                    key(b"banner"),
                    BANNER_ARTBOARD,
                    changed,
                )
            });
            answer_rows(rows, "mount from the page", |changed| {
                nux_scene_writer_mount_row_from(writer, &list, key(b"page"), 0, changed)
            });
            answer_rows(rows, "mount from past the artboards", |changed| {
                nux_scene_writer_mount_row_from(
                    writer,
                    &list,
                    key(b"gone"),
                    MISSING_ARTBOARD,
                    changed,
                )
            });
            answer_rows(rows, "mount from the row artboard", |changed| {
                nux_scene_writer_mount_row(writer, &list, key(b"plain"), changed)
            });
        }
    }

    /// Through the C edge: a keyed list that declares the card and the
    /// banner mounts a row from each; an artboard it does not declare is
    /// refused with INVALID_ARGUMENT and mounts nothing; the plain mount
    /// still makes a card.
    #[test]
    fn mount_row_from_through_the_c_edge() {
        use nuxie::runtime::artboard_component_list::ArtboardComponentList;
        use nuxie_runtime::keyed_rows_fixture::{
            BANNER_ARTBOARD, CARD_ARTBOARD, Cards, keyed_plans_fixture, page,
        };
        let bytes = keyed_plans_fixture(Cards::WithBanner);
        let mut file = std::ptr::null_mut();
        let mut instance = std::ptr::null_mut();
        let mut player = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                crate::nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &crate::NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_new_default(instance, &mut player),
                NuxStatus::Ok
            );
        }
        let mut rows = Rows {
            next: Some(mount_declared),
            ..Rows::default()
        };
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut rows).cast(),
            drive: Some(drive_rows),
            release: None,
        };
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            step(player, &[]);
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        }
        assert_eq!(
            rows.answers,
            [
                ("mount from the card", NuxStatus::Ok, true),
                ("mount from the banner", NuxStatus::Ok, true),
                ("mount from the page", NuxStatus::InvalidArgument, false),
                (
                    "mount from past the artboards",
                    NuxStatus::InvalidArgument,
                    false
                ),
                ("mount from the row artboard", NuxStatus::Ok, true),
            ]
        );
        let occurrence = unsafe { &*player }.artboard.instance.borrow();
        let (page_board, file_handle) = (occurrence.native_handle(), occurrence.native_file());
        drop(occurrence);
        let list = page_board
            .with_artboard(|board| board.objects()[page::CARDS].clone())
            .expect("the list");
        let sources = list
            .with_downcast::<ArtboardComponentList, _>(|list| {
                list.row_keys()
                    .into_iter()
                    .enumerate()
                    .map(|(index, key)| {
                        let source = list
                            .artboard_instance(index as i32)
                            .expect("a laid out row")
                            .with_artboard(|row| row.artboard_source_handle())
                            .expect("the row's source");
                        (String::from_utf8_lossy(key).into_owned(), source)
                    })
                    .collect::<Vec<_>>()
            })
            .expect("the list");
        let artboard = |index: u32| {
            file_handle
                .with_file(|file| file.artboard_at_source(index as usize))
                .expect("a file artboard")
        };
        assert_eq!(
            sources,
            [
                ("card".to_owned(), artboard(CARD_ARTBOARD)),
                ("banner".to_owned(), artboard(BANNER_ARTBOARD)),
                ("plain".to_owned(), artboard(CARD_ARTBOARD)),
            ]
        );
        unsafe {
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }

    /// A player of the file `bytes`' first artboard: the file, the instance
    /// and the player.
    fn open_player(
        bytes: &[u8],
    ) -> (
        *mut crate::NuxFile,
        *mut crate::NuxArtboardInstance,
        *mut NuxPlayer,
    ) {
        let mut file = std::ptr::null_mut();
        let mut instance = std::ptr::null_mut();
        let mut player = std::ptr::null_mut();
        unsafe {
            let caps = crate::NuxVideoPlaybackCapabilities {
                playback_available: 1,
                ..Default::default()
            };
            let mut result = std::ptr::null_mut();
            let status = crate::nux_file_import_with_video_capabilities(
                bytes.as_ptr(),
                bytes.len(),
                &crate::NuxRenderCallbacks::default(),
                &caps,
                &mut file,
                &mut result,
            );
            let message = if result.is_null() {
                String::new()
            } else {
                String::from_utf8_lossy(&(*result).message).into_owned()
            };
            crate::nux_capi_result_free(result);
            assert_eq!(status, NuxStatus::Ok, "{message}");
            assert_eq!(
                crate::nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_new_default(instance, &mut player),
                NuxStatus::Ok
            );
        }
        (file, instance, player)
    }

    fn string(value: &str) -> NuxStringView {
        NuxStringView {
            data: value.as_ptr().cast(),
            len: value.len(),
        }
    }

    /// Through the C edge, on a driver page (`isPageRows`): a row the driver
    /// mounted sleeps and wakes by its key, the index call names the same
    /// row, and the content height reads the top row awake. A key not
    /// mounted, a name that is no list, a collapsed value past 1 and a NULL
    /// key with a length are refused, as is the key call on a `screens` page,
    /// whose list is not keyed.
    #[test]
    fn keyed_row_sleep_through_the_c_edge() {
        use nuxie::runtime::artboard_component_list::ArtboardComponentList;
        use nuxie_runtime::keyed_rows_fixture::{BANNER_HEIGHT, Cards, keyed_plans_fixture, page};
        let bytes = keyed_plans_fixture(Cards::PageRows);
        let (file, instance, player) = open_player(&bytes);
        let mut rows = Rows {
            next: Some(mount_declared),
            ..Rows::default()
        };
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut rows).cast(),
            drive: Some(drive_rows),
            release: None,
        };
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            for _ in 0..60 {
                step(player, &[]);
            }
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        }
        let list = unsafe { &*player }
            .artboard
            .instance
            .borrow()
            .native_handle()
            .with_artboard(|board| board.objects()[page::CARDS].clone())
            .expect("the list");
        // A sleeping row is laid out without a node of its own.
        let asleep = |key: &[u8]| {
            list.with_downcast::<ArtboardComponentList, _>(|list| {
                let index = list
                    .row_keys()
                    .iter()
                    .position(|row| *row == key)
                    .expect("a mounted row");
                list.layout_node(index as i32).is_none()
            })
            .expect("the list")
        };
        let height = || {
            let mut height = 0.0;
            let status = unsafe { crate::nux_player_content_height(player, &mut height) };
            (status, height)
        };
        let sleep = |key: &[u8], collapsed: u8| unsafe {
            crate::nux_player_set_keyed_row_collapsed(
                player,
                string("Cards"),
                self::key(key),
                collapsed,
            )
        };
        // The rows are card, banner, plain (a card): plain is on top.
        let (status, card_height) = height();
        assert_eq!(status, NuxStatus::Ok);
        assert!(card_height > BANNER_HEIGHT, "{card_height}");
        unsafe {
            assert_eq!(sleep(b"plain", 1), NuxStatus::Ok);
            step(player, &[]);
        }
        assert!(asleep(b"plain"));
        let (status, banner) = height();
        assert_eq!(status, NuxStatus::Ok);
        assert!((banner - BANNER_HEIGHT).abs() < 0.05, "{banner}");
        unsafe {
            assert_eq!(
                crate::nux_player_set_row_collapsed(player, string("Cards"), 2, 0),
                NuxStatus::Ok
            );
            step(player, &[]);
        }
        assert!(!asleep(b"plain"));
        assert_eq!(height(), (NuxStatus::Ok, card_height));
        unsafe {
            assert_eq!(
                crate::nux_player_set_row_collapsed(player, string("Cards"), 1, 1),
                NuxStatus::Ok
            );
        }
        assert!(asleep(b"banner"));
        unsafe {
            assert_eq!(sleep(b"banner", 0), NuxStatus::Ok);
        }
        assert!(!asleep(b"banner"));

        unsafe {
            assert_eq!(sleep(b"gone", 1), NuxStatus::InvalidArgument);
            assert_eq!(sleep(b"card", 2), NuxStatus::InvalidArgument);
            assert_eq!(
                crate::nux_player_set_keyed_row_collapsed(
                    player,
                    string("Heading"),
                    key(b"card"),
                    1
                ),
                NuxStatus::InvalidArgument
            );
            assert_eq!(
                crate::nux_player_set_keyed_row_collapsed(
                    player,
                    string("Cards"),
                    NuxByteView {
                        data: std::ptr::null(),
                        len: 3,
                    },
                    1
                ),
                NuxStatus::NullArgument
            );
        }
        assert!(!asleep(b"card"));
        unsafe {
            step(player, &[]);
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }

        let bytes = nuxie_runtime::live_move_fixture::record_free_page_fixture();
        let (file, instance, player) = open_player(&bytes);
        unsafe {
            step(player, &[]);
            assert_eq!(
                crate::nux_player_set_keyed_row_collapsed(player, string("screens"), key(b"A"), 1),
                NuxStatus::InvalidArgument
            );
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }

    /// What the phases driver does in its next round 0, what it was
    /// answered, and the name and row keys of every report it heard.
    #[derive(Default)]
    struct Phases {
        next: Option<unsafe fn(&mut Phases, *mut NuxSceneWriter)>,
        answers: Vec<(&'static str, NuxStatus, bool)>,
        heard: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    }

    unsafe fn answer_phases(
        phases: &mut Phases,
        what: &'static str,
        call: impl FnOnce(*mut bool) -> NuxStatus,
    ) {
        let mut changed = false;
        let status = call(&mut changed);
        phases.answers.push((what, status, changed));
    }

    unsafe extern "C" fn drive_phases(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        let phases = unsafe { &mut *context.cast::<Phases>() };
        let round = unsafe { &*round };
        if round.index == 0
            && let Some(next) = phases.next.take()
        {
            unsafe { next(phases, writer) };
        }
        let reports = unsafe { std::slice::from_raw_parts(round.reports, round.report_count) };
        for report in reports {
            let name = unsafe {
                std::slice::from_raw_parts(report.name.data.cast::<u8>(), report.name.len)
            };
            let keys = unsafe { std::slice::from_raw_parts(report.row_keys, report.row_key_count) };
            phases.heard.push((
                name.to_vec(),
                keys.iter()
                    .map(|row| {
                        unsafe { std::slice::from_raw_parts(row.key.data, row.key.len) }.to_vec()
                    })
                    .collect(),
            ));
        }
        NuxStatus::Ok
    }

    /// Mount two cards and a banner.
    unsafe fn mount_phase_rows(phases: &mut Phases, writer: *mut NuxSceneWriter) {
        use nuxie_runtime::keyed_rows_fixture::{BANNER_ARTBOARD, CARD_ARTBOARD};
        let (_, _, list) = cards_list();
        for (row, artboard) in [
            (b"a".as_slice(), CARD_ARTBOARD),
            (b"b".as_slice(), CARD_ARTBOARD),
            (b"banner".as_slice(), BANNER_ARTBOARD),
        ] {
            unsafe {
                answer_phases(phases, "mount", |changed| {
                    nux_scene_writer_mount_row_from(writer, &list, key(row), artboard, changed)
                });
            }
        }
    }

    /// Write the entering phase and step 7 into row "b", and try each
    /// refusal.
    unsafe fn write_phases(phases: &mut Phases, writer: *mut NuxSceneWriter) {
        use nuxie_runtime::keyed_rows_fixture::{PHASE_ENTERING, STEP, page};
        let (_, _, list) = cards_list();
        let heading = NuxSceneObject {
            local_id: page::HEADING,
            ..list
        };
        unsafe {
            answer_phases(phases, "phase", |changed| {
                nux_scene_writer_set_row_input_number(
                    writer,
                    &list,
                    key(b"b"),
                    string("phase"),
                    PHASE_ENTERING,
                    changed,
                )
            });
            answer_phases(phases, "step", |changed| {
                nux_scene_writer_set_row_input_number(
                    writer,
                    &list,
                    key(b"b"),
                    string("step"),
                    STEP,
                    changed,
                )
            });
            answer_phases(phases, "reduced motion as the file has it", |changed| {
                nux_scene_writer_set_row_input_bool(
                    writer,
                    &list,
                    key(b"b"),
                    string("reduceMotion"),
                    false,
                    changed,
                )
            });
            answer_phases(phases, "a key not mounted", |changed| {
                nux_scene_writer_set_row_input_number(
                    writer,
                    &list,
                    key(b"gone"),
                    string("phase"),
                    1.0,
                    changed,
                )
            });
            answer_phases(phases, "not a keyed list", |changed| {
                nux_scene_writer_set_row_input_number(
                    writer,
                    &heading,
                    key(b"b"),
                    string("phase"),
                    1.0,
                    changed,
                )
            });
            answer_phases(phases, "an unknown input", |changed| {
                nux_scene_writer_set_row_input_bool(
                    writer,
                    &list,
                    key(b"b"),
                    string("phase"),
                    true,
                    changed,
                )
            });
            answer_phases(phases, "a row with no machine", |changed| {
                nux_scene_writer_set_row_input_number(
                    writer,
                    &list,
                    key(b"banner"),
                    string("phase"),
                    1.0,
                    changed,
                )
            });
            answer_phases(phases, "not finite", |changed| {
                nux_scene_writer_set_row_input_number(
                    writer,
                    &list,
                    key(b"b"),
                    string("phase"),
                    f32::NAN,
                    changed,
                )
            });
            answer_phases(phases, "a NULL key with a length", |changed| {
                nux_scene_writer_set_row_input_number(
                    writer,
                    &list,
                    NuxByteView {
                        data: std::ptr::null(),
                        len: 1,
                    },
                    string("phase"),
                    1.0,
                    changed,
                )
            });
        }
    }

    /// Through the C edge, on a driver page: the driver writes the entering
    /// phase into row "b" and hears the "entered" report with "b"'s key, and
    /// the refused writes return their statuses. A row step begins and ends
    /// by key, and its refusals return INVALID_ARGUMENT or NULL_ARGUMENT, as
    /// the row call does on a `screens` page.
    #[test]
    fn row_phases_and_row_steps_through_the_c_edge() {
        use nuxie_runtime::keyed_rows_fixture::{Cards, keyed_plans_fixture};
        let bytes = keyed_plans_fixture(Cards::PagePhases);
        let (file, instance, player) = open_player(&bytes);
        let mut phases = Phases {
            next: Some(mount_phase_rows),
            ..Phases::default()
        };
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut phases).cast(),
            drive: Some(drive_phases),
            release: None,
        };
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            for _ in 0..60 {
                step(player, &[]);
            }
        }
        assert!(
            phases
                .answers
                .iter()
                .all(|(_, status, changed)| *status == NuxStatus::Ok && *changed)
        );
        phases.answers.clear();
        phases.next = Some(write_phases);
        unsafe {
            for _ in 0..40 {
                step(player, &[]);
            }
        }
        let answers = phases
            .answers
            .iter()
            .map(|(what, status, changed)| (*what, *status, *changed))
            .collect::<Vec<_>>();
        assert_eq!(
            answers,
            [
                ("phase", NuxStatus::Ok, true),
                ("step", NuxStatus::Ok, true),
                ("reduced motion as the file has it", NuxStatus::Ok, false),
                ("a key not mounted", NuxStatus::NotFound, false),
                ("not a keyed list", NuxStatus::InvalidArgument, false),
                ("an unknown input", NuxStatus::InvalidArgument, false),
                ("a row with no machine", NuxStatus::InvalidArgument, false),
                ("not finite", NuxStatus::InvalidArgument, false),
                ("a NULL key with a length", NuxStatus::NullArgument, false),
            ]
        );
        assert_eq!(
            phases.heard,
            [(b"entered".to_vec(), vec![b"b".to_vec()])],
            "the completion report carries the row's key"
        );

        unsafe {
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
            assert_eq!(
                crate::nux_player_step_begin_row(player, key(b"b")),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_step_begin_row(player, key(b"a")),
                NuxStatus::InvalidArgument,
                "a step is running"
            );
            assert_eq!(
                crate::nux_player_step_end_row(player, key(b"a")),
                NuxStatus::InvalidArgument,
                "another row"
            );
            step(player, &[]);
            assert_eq!(
                crate::nux_player_step_end_row(player, key(b"b")),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_step_end_row(player, key(b"b")),
                NuxStatus::InvalidArgument,
                "no step is running"
            );
            assert_eq!(
                crate::nux_player_step_begin_row(player, key(b"gone")),
                NuxStatus::InvalidArgument
            );
            assert_eq!(
                crate::nux_player_step_begin_row(
                    player,
                    NuxByteView {
                        data: std::ptr::null(),
                        len: 1,
                    }
                ),
                NuxStatus::NullArgument
            );
            assert_eq!(
                crate::nux_player_set_keyed_row_collapsed(player, string("Cards"), key(b"a"), 1),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_step_begin_row(player, key(b"a")),
                NuxStatus::InvalidArgument,
                "a sleeping row"
            );
            step(player, &[]);
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }

        let bytes = nuxie_runtime::live_move_fixture::record_free_page_fixture();
        let (file, instance, player) = open_player(&bytes);
        unsafe {
            step(player, &[]);
            assert_eq!(
                crate::nux_player_step_begin_row(player, key(b"A")),
                NuxStatus::InvalidArgument,
                "a screens page names its Screens by name"
            );
            assert_eq!(
                crate::nux_player_step_end_row(player, key(b"A")),
                NuxStatus::InvalidArgument
            );
            step(player, &[]);
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }

    /// Mounts a driver page's rows "a", of A, and "b", of B, in its first
    /// round 0, and records each answer.
    unsafe extern "C" fn drive_between(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        use nuxie_runtime::live_move_fixture::{DRIVER_A, DRIVER_B, DRIVER_ROWS};
        let answers = unsafe { &mut *context.cast::<Vec<NuxStatus>>() };
        if unsafe { (*round).index } != 0 || !answers.is_empty() {
            return NuxStatus::Ok;
        }
        let list = NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: DRIVER_ROWS,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        for (row, artboard) in [(b"a".as_slice(), DRIVER_A), (b"b".as_slice(), DRIVER_B)] {
            let mut changed = false;
            answers.push(unsafe {
                nux_scene_writer_mount_row_from(writer, &list, key(row), artboard, &mut changed)
            });
        }
        NuxStatus::Ok
    }

    /// Through the C edge, on a driver page: a named step begins and lands
    /// between two rows named by key, and back again. A second begin, a
    /// nameless row step while it runs, an end that names other rows or
    /// another step, an end with no step running, a kind mismatch, one key
    /// for both ends, a key not mounted and an unknown name return
    /// INVALID_ARGUMENT, and a NULL key or name with a length NULL_ARGUMENT.
    /// The nameless row step still runs beside it.
    #[test]
    fn steps_between_rows_through_the_c_edge() {
        use crate::{nux_player_step_begin_between as begin, nux_player_step_end_between as end};
        use nuxie_runtime::live_move_fixture::{DriverPage, driver_page_fixture};
        let bytes = driver_page_fixture(DriverPage::TwoVersions);
        let (file, instance, player) = open_player(&bytes);
        let mut answers = Vec::<NuxStatus>::new();
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut answers).cast(),
            drive: Some(drive_between),
            release: None,
        };
        let null = NuxByteView {
            data: std::ptr::null(),
            len: 1,
        };
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            step(player, &[]);
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        }
        assert_eq!(answers, [NuxStatus::Ok, NuxStatus::Ok]);
        unsafe {
            assert_eq!(
                begin(player, key(b"a"), key(b"b"), string("t1")),
                NuxStatus::Ok
            );
            for (status, why) in [
                (
                    begin(player, key(b"a"), key(b"b"), string("t1")),
                    "a step is running",
                ),
                (
                    crate::nux_player_step_begin_row(player, key(b"b")),
                    "a step is running",
                ),
                (
                    end(player, key(b"b"), key(b"a"), string("t1")),
                    "other rows",
                ),
                (
                    end(player, key(b"a"), key(b"b"), string("back")),
                    "another step",
                ),
                (
                    crate::nux_player_step_end_row(player, key(b"b")),
                    "not a row step",
                ),
            ] {
                assert_eq!(status, NuxStatus::InvalidArgument, "{why}");
            }
            step(player, &[]);
            assert_eq!(
                end(player, key(b"a"), key(b"b"), string("t1")),
                NuxStatus::Ok
            );
            for (status, why) in [
                (
                    end(player, key(b"a"), key(b"b"), string("t1")),
                    "no step is running",
                ),
                (
                    begin(player, key(b"b"), key(b"a"), string("t1")),
                    "a kind mismatch",
                ),
                (
                    begin(player, key(b"a"), key(b"a"), string("t1")),
                    "one row for both ends",
                ),
                (
                    begin(player, key(b"a"), key(b"gone"), string("t1")),
                    "a key not mounted",
                ),
                (
                    begin(player, key(b"a"), key(b"b"), string("nope")),
                    "an unknown name",
                ),
            ] {
                assert_eq!(status, NuxStatus::InvalidArgument, "{why}");
            }
            assert_eq!(
                begin(player, null, key(b"b"), string("t1")),
                NuxStatus::NullArgument
            );
            assert_eq!(
                begin(player, key(b"a"), null, string("t1")),
                NuxStatus::NullArgument
            );
            assert_eq!(
                begin(
                    player,
                    key(b"a"),
                    key(b"b"),
                    NuxStringView {
                        data: std::ptr::null(),
                        len: 1,
                    }
                ),
                NuxStatus::NullArgument
            );
            assert_eq!(
                end(player, null, key(b"b"), string("t1")),
                NuxStatus::NullArgument
            );
            assert_eq!(
                crate::nux_player_step_begin_row(player, key(b"b")),
                NuxStatus::Ok
            );
            step(player, &[]);
            assert_eq!(
                crate::nux_player_step_end_row(player, key(b"b")),
                NuxStatus::Ok
            );
            assert_eq!(
                begin(player, key(b"b"), key(b"a"), string("back")),
                NuxStatus::Ok
            );
            step(player, &[]);
            assert_eq!(
                end(player, key(b"b"), key(b"a"), string("back")),
                NuxStatus::Ok
            );
            step(player, &[]);
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }

    /// What the carrying driver does in its next round 0, and what it was
    /// told.
    struct Carrying {
        ids: nuxie_runtime::live_move_fixture::DriverCarryIds,
        next: Option<u8>,
        answers: Vec<(&'static str, NuxStatus, bool)>,
    }

    /// In its round 0: first mounts rows "a", of A, and "b", of B; then,
    /// with the step in flight, writes a color into the carried unit through
    /// b's placement, the same color again, a text, and a color through a's
    /// emptied placement; then, after landing, the color through a's
    /// placement again, and `replace_instance` on a's unit.
    unsafe extern "C" fn drive_carrying(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        use nuxie_runtime::live_move_fixture::{
            CARRY_COLOR, CARRY_EDIT, DRIVER_A, DRIVER_B, DRIVER_ROWS,
        };
        let carrying = unsafe { &mut *context.cast::<Carrying>() };
        if unsafe { (*round).index } != 0 {
            return NuxStatus::Ok;
        }
        let Some(next) = carrying.next.take() else {
            return NuxStatus::Ok;
        };
        let ids = &carrying.ids;
        let list = NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: DRIVER_ROWS,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        let row = |name: &'static [u8], board: u32, host: usize| {
            (
                [
                    NuxScenePathSegment {
                        artboard_global_id: ids.page,
                        local_id: DRIVER_ROWS,
                    },
                    NuxScenePathSegment {
                        artboard_global_id: board,
                        local_id: host,
                    },
                ],
                [NuxSceneRowKey {
                    artboard_global_id: ids.page,
                    host_local_id: DRIVER_ROWS,
                    key: key(name),
                }],
            )
        };
        let (a_path, a_rows) = row(b"a", ids.a, ids.unit_host[0]);
        let (b_path, b_rows) = row(b"b", ids.b, ids.unit_host[1]);
        let inside =
            |path: &[NuxScenePathSegment], rows: &[NuxSceneRowKey], local| NuxSceneObject {
                struct_size: sized::<NuxSceneObject>(),
                local_id: local,
                path: path.as_ptr(),
                path_len: path.len(),
                row_keys: rows.as_ptr(),
                row_key_count: rows.len(),
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                created_id: 0,
            };
        let (a_color, b_color, b_edit) = (
            inside(&a_path, &a_rows, CARRY_COLOR),
            inside(&b_path, &b_rows, CARRY_COLOR),
            inside(&b_path, &b_rows, CARRY_EDIT),
        );
        let a_unit = inside(&a_path[..1], &a_rows, ids.unit_host[0]);
        let answers = &mut carrying.answers;
        let mut answer = |what, call: &dyn Fn(*mut bool) -> NuxStatus| {
            let mut changed = false;
            answers.push((what, call(&mut changed), changed));
        };
        unsafe {
            match next {
                0 => {
                    for (name, artboard) in
                        [(b"a".as_slice(), DRIVER_A), (b"b".as_slice(), DRIVER_B)]
                    {
                        answer("mount", &|changed| {
                            nux_scene_writer_mount_row_from(
                                writer,
                                &list,
                                key(name),
                                artboard,
                                changed,
                            )
                        });
                    }
                }
                1 => {
                    answer("color in flight", &|changed| {
                        nux_scene_writer_set_color(writer, &b_color, 37, 0xff0000ff, changed)
                    });
                    answer("the same color", &|changed| {
                        nux_scene_writer_set_color(writer, &b_color, 37, 0xff0000ff, changed)
                    });
                    answer("text in flight", &|changed| {
                        nux_scene_writer_set_text(writer, &b_edit, 817, string("two"), changed)
                    });
                    answer("color through the emptied placement", &|changed| {
                        nux_scene_writer_set_color(writer, &a_color, 37, 0xff00ff00, changed)
                    });
                }
                _ => {
                    answer("color after landing", &|changed| {
                        nux_scene_writer_set_color(writer, &a_color, 37, 0xff00ff00, changed)
                    });
                    answer("replace the carry host", &|changed| {
                        nux_scene_writer_replace_instance(writer, &a_unit, changed)
                    });
                }
            }
        }
        NuxStatus::Ok
    }

    /// 4.5, through the C edge: a named step between two rows of a driver
    /// page carries the use "unit" in the shape the Nux compiler writes it.
    /// In flight, a color written through the arriving placement changes
    /// it (the same color again does not), a text changes it, and a write
    /// through the emptied placement is NOT_FOUND and changes nothing. After
    /// landing the emptied placement holds a fresh instance the same path
    /// writes, and the carry host still refuses `replace_instance`.
    #[test]
    fn a_step_between_rows_carries_an_instance_through_the_c_edge() {
        use crate::{nux_player_step_begin_between as begin, nux_player_step_end_between as end};
        use nuxie_runtime::live_move_fixture::{
            DriverCarry, driver_carry_fixture, driver_carry_ids,
        };
        let bytes = driver_carry_fixture(DriverCarry::Use);
        let (file, instance, player) = open_player(&bytes);
        let mut carrying = Carrying {
            ids: driver_carry_ids(DriverCarry::Use),
            next: Some(0),
            answers: Vec::new(),
        };
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut carrying).cast(),
            drive: Some(drive_carrying),
            release: None,
        };
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            step(player, &[]);
            assert_eq!(
                begin(player, key(b"a"), key(b"b"), string("t1")),
                NuxStatus::Ok
            );
            carrying.next = Some(1);
            step(player, &[]);
            assert_eq!(
                end(player, key(b"a"), key(b"b"), string("t1")),
                NuxStatus::Ok
            );
            carrying.next = Some(2);
            step(player, &[]);
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        }
        assert_eq!(
            carrying.answers,
            [
                ("mount", NuxStatus::Ok, true),
                ("mount", NuxStatus::Ok, true),
                ("color in flight", NuxStatus::Ok, true),
                ("the same color", NuxStatus::Ok, false),
                ("text in flight", NuxStatus::Ok, true),
                (
                    "color through the emptied placement",
                    NuxStatus::NotFound,
                    false
                ),
                ("color after landing", NuxStatus::Ok, true),
                ("replace the carry host", NuxStatus::InvalidArgument, false),
            ]
        );
        unsafe {
            step(player, &[]);
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }

    /// A driver that runs `next`, when set, in its next round 0, and keeps
    /// what each call it made answered.
    #[derive(Default)]
    struct Scripted {
        next: Option<Box<dyn FnOnce(*mut NuxSceneWriter) -> Vec<NuxStatus>>>,
        answers: Vec<NuxStatus>,
    }

    unsafe extern "C" fn drive_scripted(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        let scripted = unsafe { &mut *context.cast::<Scripted>() };
        if unsafe { (*round).index } != 0 {
            return NuxStatus::Ok;
        }
        if let Some(next) = scripted.next.take() {
            let answers = next(writer);
            scripted.answers.extend(answers);
        }
        NuxStatus::Ok
    }

    /// The driver page's list "rows", as a driver names it.
    fn rows_list() -> NuxSceneObject {
        NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: nuxie_runtime::live_move_fixture::DRIVER_ROWS,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        }
    }

    /// The path to the use "unit" on the row mounted by `row` and its list
    /// row, for `driver_carry_fixture(DriverCarry::Use)`: "a" of A, "b" of B.
    fn unit_path(row: &'static [u8]) -> ([NuxScenePathSegment; 2], [NuxSceneRowKey; 1]) {
        use nuxie_runtime::live_move_fixture::{DRIVER_ROWS, DriverCarry, driver_carry_ids};
        let ids = driver_carry_ids(DriverCarry::Use);
        let (board, host) = if row == b"a" {
            (ids.a, ids.unit_host[0])
        } else {
            (ids.b, ids.unit_host[1])
        };
        (
            [
                NuxScenePathSegment {
                    artboard_global_id: ids.page,
                    local_id: DRIVER_ROWS,
                },
                NuxScenePathSegment {
                    artboard_global_id: board,
                    local_id: host,
                },
            ],
            [NuxSceneRowKey {
                artboard_global_id: ids.page,
                host_local_id: DRIVER_ROWS,
                key: key(row),
            }],
        )
    }

    /// The text of the field "edit" inside the use "unit" on row `row`, read
    /// through the C read in the state `step` names: its text, or the
    /// status the read gave.
    unsafe fn unit_text(
        player: *mut NuxPlayer,
        step: *const crate::NuxPlayerStepResult,
        row: &'static [u8],
    ) -> Result<String, NuxStatus> {
        let (path, rows) = unit_path(row);
        let object = NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: nuxie_runtime::live_move_fixture::CARRY_EDIT,
            path: path.as_ptr(),
            path_len: path.len(),
            row_keys: rows.as_ptr(),
            row_key_count: rows.len(),
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        let mut length = 0;
        let status = unsafe {
            crate::nux_player_scene_text_copy(
                player,
                step,
                &object,
                std::ptr::null_mut(),
                0,
                &mut length,
            )
        };
        if status != NuxStatus::Ok {
            return Err(status);
        }
        let mut buffer = vec![0u8; length];
        let status = unsafe {
            crate::nux_player_scene_text_copy(
                player,
                step,
                &object,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut length,
            )
        };
        if status != NuxStatus::Ok {
            return Err(status);
        }
        Ok(String::from_utf8(buffer).unwrap())
    }

    /// Steps the player once and reads the text of "edit" inside each row's
    /// use "unit", "a" then "b", in the state that step leaves.
    unsafe fn step_and_read(player: *mut NuxPlayer) -> [Result<String, NuxStatus>; 2] {
        let step = crate::NuxPlayerStep {
            elapsed_seconds: 1.0 / 60.0,
            ..crate::NuxPlayerStep::default()
        };
        let mut result = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                crate::nux_player_step(player, &step, &mut result),
                NuxStatus::Ok
            );
            let read = [
                unit_text(player, result, b"a"),
                unit_text(player, result, b"b"),
            ];
            crate::nux_player_step_result_free(result);
            read
        }
    }

    /// 4.5, through the C edge: a host reads where a driver page's carried
    /// instance is by reading through each use's path, with
    /// `nux_player_scene_text_copy`, in the Nux compiler's `Use` shape. The
    /// text "carried" is typed into row "a"'s use before each step, so the
    /// carried instance tells itself from a fresh one, whose text is the
    /// file's, empty. Each case begins t1 from "a" to "b" and steps once:
    /// in flight the arriving use reads "carried" and the use it left is
    /// NOT_FOUND. Then:
    /// - landed: both resolve, "b" the carried text, "a" a fresh instance's;
    /// - "b" removed mid-step: the instance is back in "a", "b" NOT_FOUND;
    /// - "a" removed mid-step: it stays in "b", "a" NOT_FOUND;
    /// - after landing, back from "b" to "a" begun ("a" moved above "b"):
    ///   in flight "a" reads it and "b" is NOT_FOUND; "a" removed mid-step
    ///   puts it back in "b", and "b" removed mid-step leaves it in "a".
    #[test]
    fn a_host_reads_where_a_carried_instance_is_through_the_c_edge() {
        use crate::{nux_player_step_begin_between as begin, nux_player_step_end_between as end};
        use nuxie_runtime::live_move_fixture::{
            CARRY_EDIT, DRIVER_A, DRIVER_B, DriverCarry, driver_carry_fixture,
        };
        #[derive(Clone, Copy, Debug)]
        enum Then {
            Land,
            Remove(&'static [u8]),
            BackRemove(&'static [u8]),
        }
        fn text(value: &str) -> Result<String, NuxStatus> {
            Ok(value.to_owned())
        }
        const GONE: Result<String, NuxStatus> = Err(NuxStatus::NotFound);
        let bytes = driver_carry_fixture(DriverCarry::Use);
        for then in [
            Then::Land,
            Then::Remove(b"b"),
            Then::Remove(b"a"),
            Then::BackRemove(b"a"),
            Then::BackRemove(b"b"),
        ] {
            let (file, instance, player) = open_player(&bytes);
            let mut scripted = Scripted::default();
            let driver = NuxPlayerDriver {
                struct_size: sized::<NuxPlayerDriver>(),
                context: (&raw mut scripted).cast(),
                drive: Some(drive_scripted),
                release: None,
            };
            // Mounts "a" of A and "b" of B, and types into "a"'s use.
            scripted.next = Some(Box::new(|writer| unsafe {
                let list = rows_list();
                let mut answers = Vec::new();
                for (row, artboard) in [(b"a".as_slice(), DRIVER_A), (b"b".as_slice(), DRIVER_B)] {
                    answers.push(nux_scene_writer_mount_row_from(
                        writer,
                        &list,
                        key(row),
                        artboard,
                        std::ptr::null_mut(),
                    ));
                }
                let (path, rows) = unit_path(b"a");
                let edit = NuxSceneObject {
                    struct_size: sized::<NuxSceneObject>(),
                    local_id: CARRY_EDIT,
                    path: path.as_ptr(),
                    path_len: path.len(),
                    row_keys: rows.as_ptr(),
                    row_key_count: rows.len(),
                    object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
                    created_id: 0,
                };
                answers.push(nux_scene_writer_set_text(
                    writer,
                    &edit,
                    817,
                    string("carried"),
                    std::ptr::null_mut(),
                ));
                answers
            }));
            let remove =
                |row: &'static [u8]| -> Box<dyn FnOnce(*mut NuxSceneWriter) -> Vec<NuxStatus>> {
                    Box::new(move |writer| unsafe {
                        vec![nux_scene_writer_remove_row(
                            writer,
                            &rows_list(),
                            key(row),
                            std::ptr::null_mut(),
                        )]
                    })
                };
            unsafe {
                assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
                assert_eq!(
                    step_and_read(player),
                    [text("carried"), text("")],
                    "{then:?}: at rest, each use its own"
                );
                assert_eq!(
                    begin(player, key(b"a"), key(b"b"), string("t1")),
                    NuxStatus::Ok
                );
                assert_eq!(
                    step_and_read(player),
                    [GONE, text("carried")],
                    "{then:?}: in flight forward"
                );
                match then {
                    Then::Land => {
                        assert_eq!(
                            end(player, key(b"a"), key(b"b"), string("t1")),
                            NuxStatus::Ok
                        );
                        assert_eq!(
                            step_and_read(player),
                            [text(""), text("carried")],
                            "landed: the use left holds a fresh instance"
                        );
                    }
                    Then::Remove(row) => {
                        scripted.next = Some(remove(row));
                        let expected = if row == b"b" {
                            [text("carried"), GONE]
                        } else {
                            [GONE, text("carried")]
                        };
                        assert_eq!(step_and_read(player), expected, "{then:?}: cancelled");
                        assert_eq!(
                            end(player, key(b"a"), key(b"b"), string("t1")),
                            NuxStatus::InvalidArgument,
                            "{then:?}: nothing to land"
                        );
                    }
                    Then::BackRemove(row) => {
                        assert_eq!(
                            end(player, key(b"a"), key(b"b"), string("t1")),
                            NuxStatus::Ok
                        );
                        scripted.next = Some(Box::new(|writer| unsafe {
                            vec![nux_scene_writer_move_row(
                                writer,
                                &rows_list(),
                                key(b"a"),
                                1,
                                std::ptr::null_mut(),
                            )]
                        }));
                        assert_eq!(step_and_read(player), [text(""), text("carried")]);
                        assert_eq!(
                            begin(player, key(b"b"), key(b"a"), string("back")),
                            NuxStatus::Ok
                        );
                        assert_eq!(
                            step_and_read(player),
                            [text("carried"), GONE],
                            "{then:?}: in flight back"
                        );
                        scripted.next = Some(remove(row));
                        let expected = if row == b"a" {
                            [GONE, text("carried")]
                        } else {
                            [text("carried"), GONE]
                        };
                        assert_eq!(step_and_read(player), expected, "{then:?}: cancelled");
                    }
                }
                assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
            }
            assert!(
                scripted
                    .answers
                    .iter()
                    .all(|status| *status == NuxStatus::Ok),
                "{then:?}: {:?}",
                scripted.answers
            );
            unsafe {
                assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
                assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
                assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
            }
        }
    }

    /// What the replacing driver does in its next round 0, and what it was
    /// told.
    #[derive(Default)]
    struct Replace {
        armed: bool,
        answers: Vec<(&'static str, NuxStatus, bool)>,
    }

    /// When armed, replaces the first use's instance, then tries the ways a
    /// replacement is refused.
    unsafe extern "C" fn drive_replace(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        use nuxie_runtime::occurrence_fixture::page;
        let replace = unsafe { &mut *context.cast::<Replace>() };
        if unsafe { (*round).index } != 0 || !std::mem::take(&mut replace.armed) {
            return NuxStatus::Ok;
        }
        let object = |local_id| NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        let calls: [(&'static str, Option<NuxSceneObject>); 4] = [
            ("the first use", Some(object(page::FIRST))),
            ("an object that hosts nothing", Some(object(page::BELOW))),
            ("an object that is not there", Some(object(999))),
            ("a null host", None),
        ];
        for (what, host) in calls {
            let host = host.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
            let mut changed = false;
            let status = unsafe { nux_scene_writer_replace_instance(writer, host, &mut changed) };
            replace.answers.push((what, status, changed));
        }
        NuxStatus::Ok
    }

    /// Through the C edge, a host is given a fresh instance of its artboard:
    /// the first use's card is a new instance whose machine starts its intro
    /// again, the other use keeps its instance. What is not a host, what is
    /// not there and a null host are refused.
    #[test]
    fn a_host_is_given_a_fresh_instance_through_the_c_edge() {
        use nuxie::runtime::generated::core_registry::CoreRegistry;
        use nuxie_runtime::occurrence_fixture::{
            DOT_TRAVEL, PageMachine, card, page, two_uses_fixture,
        };
        const X: u16 = 13;
        let bytes = two_uses_fixture(PageMachine::OneLayer);
        let mut file = std::ptr::null_mut();
        let mut instance = std::ptr::null_mut();
        let mut player = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                crate::nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &crate::NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_new_default(instance, &mut player),
                NuxStatus::Ok
            );
            for _ in 0..60 {
                step(player, &[]);
            }
        }
        let page_board = unsafe { &*player }
            .artboard
            .instance
            .borrow()
            .native_handle();
        let card_of = |host: usize| {
            page_board
                .with_artboard(|board| board.objects()[host].clone())
                .and_then(|host| {
                    host.with(|host| host.as_nested_artboard()?.artboard_instance_default())
                        .flatten()
                })
                .expect("a hosted card")
        };
        let dot_x = |host: usize| {
            let dot = card_of(host)
                .with_artboard(|card| card.objects()[card::DOT].clone())
                .expect("the dot");
            CoreRegistry::get_double_handle(&dot, i32::from(X)).expect("the dot's x")
        };
        let (first, second) = (
            card_of(page::FIRST).core_handle(),
            card_of(page::SECOND).core_handle(),
        );
        assert_eq!(
            (dot_x(page::FIRST), dot_x(page::SECOND)),
            (DOT_TRAVEL, DOT_TRAVEL)
        );

        let mut replace = Replace {
            armed: true,
            ..Replace::default()
        };
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut replace).cast(),
            drive: Some(drive_replace),
            release: None,
        };
        unsafe {
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            step(player, &[]);
            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        }
        assert_eq!(
            replace.answers,
            [
                ("the first use", NuxStatus::Ok, true),
                (
                    "an object that hosts nothing",
                    NuxStatus::InvalidArgument,
                    false
                ),
                ("an object that is not there", NuxStatus::NotFound, false),
                ("a null host", NuxStatus::NullArgument, false),
            ]
        );
        assert_ne!(card_of(page::FIRST).core_handle(), first);
        assert_eq!(card_of(page::SECOND).core_handle(), second);
        assert_eq!((dot_x(page::FIRST), dot_x(page::SECOND)), (0.0, DOT_TRAVEL));
        unsafe {
            assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
            assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
        }
    }
}
