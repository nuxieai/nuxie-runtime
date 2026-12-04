//! `nux_scene_writer_apply_commands` through the C edge (UNIV-7604): a
//! batch in a driver round with its receipt read back, each kind of refusal
//! read back, the calls that apply nothing, and a call after the turn.
use super::*;
use nuxie::page_player::command_buffer::{SCHEMA_DIGEST, encode_commands};
use nuxie::page_player::{Command, CommandValue};

/// A batch's outcome as the driver read it during its turn.
#[derive(Debug, Default)]
struct Read {
    status: Option<NuxStatus>,
    refusal: u32,
    problem: u32,
    command_index: Option<usize>,
    byte_offset: Option<usize>,
    reason: String,
    revision: u64,
    rebuilt: bool,
    created: Vec<u64>,
    dropped: Vec<NuxSceneCommandObject>,
    moved: Vec<NuxSceneCommandObject>,
}

/// One call the driver makes in its first round.
enum Call {
    /// A buffer, applied to the object at `local_id` through `path`.
    Apply {
        bytes: Vec<u8>,
        path: Vec<NuxScenePathSegment>,
    },
    /// A buffer with no outcome to write to.
    NoOutcome(Vec<u8>),
    /// A buffer with an outcome whose `struct_size` is too small.
    ShortOutcome(Vec<u8>),
    /// A buffer applied to a list row named with no path through to it.
    RowsWithNoPath(Vec<u8>),
}

#[derive(Default)]
struct Driver {
    calls: Vec<Call>,
    read: Vec<Read>,
    writer: Option<usize>,
}

fn size_of_u32<T>() -> u32 {
    u32::try_from(std::mem::size_of::<T>()).unwrap()
}

fn empty_outcome() -> NuxSceneCommandOutcome {
    NuxSceneCommandOutcome {
        struct_size: size_of_u32::<NuxSceneCommandOutcome>(),
        refusal: u32::MAX,
        problem: 0,
        has_command_index: false,
        command_index: 0,
        has_byte_offset: false,
        byte_offset: 0,
        reason: NuxStringView::default(),
        revision: 0,
        rebuilt: false,
        created: std::ptr::null(),
        created_count: 0,
        dropped: std::ptr::null(),
        dropped_count: 0,
        moved: std::ptr::null(),
        moved_count: 0,
    }
}

unsafe fn view<T: Copy>(data: *const T, len: usize) -> Vec<T> {
    if len == 0 {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(data, len) }.to_vec()
}

unsafe extern "C" fn drive(
    context: *mut c_void,
    round: *const NuxPlayerDriverRound,
    writer: *mut NuxSceneWriter,
) -> NuxStatus {
    let driver = unsafe { &mut *context.cast::<Driver>() };
    driver.writer = Some(writer as usize);
    if unsafe { (*round).index } != 0 {
        return NuxStatus::Ok;
    }
    for call in std::mem::take(&mut driver.calls) {
        let mut rows = Vec::new();
        let (bytes, path, outcome_kind) = match call {
            Call::Apply { bytes, path } => (bytes, path, 0),
            Call::NoOutcome(bytes) => (bytes, Vec::new(), 1),
            Call::ShortOutcome(bytes) => (bytes, Vec::new(), 2),
            Call::RowsWithNoPath(bytes) => {
                rows.push(NuxSceneRowKey {
                    artboard_global_id: 0,
                    host_local_id: 0,
                    key: NuxByteView {
                        data: b"row".as_ptr(),
                        len: 3,
                    },
                });
                (bytes, Vec::new(), 0)
            }
        };
        let target = NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: 0,
            path: path.as_ptr(),
            path_len: path.len(),
            row_keys: rows.as_ptr(),
            row_key_count: rows.len(),
        };
        let mut outcome = empty_outcome();
        let out: *mut NuxSceneCommandOutcome = match outcome_kind {
            0 => &raw mut outcome,
            1 => std::ptr::null_mut(),
            _ => {
                outcome.struct_size = 8;
                &raw mut outcome
            }
        };
        let status = unsafe {
            nux_scene_writer_apply_commands(writer, &target, bytes.as_ptr(), bytes.len(), out)
        };
        let reason = unsafe { view(outcome.reason.data.cast::<u8>(), outcome.reason.len) };
        driver.read.push(Read {
            status: Some(status),
            refusal: outcome.refusal,
            problem: outcome.problem,
            command_index: outcome.has_command_index.then_some(outcome.command_index),
            byte_offset: outcome.has_byte_offset.then_some(outcome.byte_offset),
            reason: String::from_utf8(reason).unwrap(),
            revision: outcome.revision,
            rebuilt: outcome.rebuilt,
            created: unsafe { view(outcome.created, outcome.created_count) },
            dropped: unsafe { view(outcome.dropped, outcome.dropped_count) },
            moved: unsafe { view(outcome.moved, outcome.moved_count) },
        });
    }
    NuxStatus::Ok
}

fn kind(name: &str) -> u16 {
    nuxie_schema::definition_by_name(name)
        .unwrap_or_else(|| panic!("type {name}"))
        .type_key
        .int
}

/// A box `id` and its style `id + 1` under the page's artboard, first.
fn a_box(id: u64) -> Vec<u8> {
    let style_id = nuxie_schema::definition_by_name("LayoutComponent")
        .into_iter()
        .chain(
            nuxie_schema::definition_by_name("LayoutComponent")
                .map(|definition| definition.ancestors)
                .unwrap_or_default()
                .iter()
                .filter_map(|name| nuxie_schema::definition_by_name(name)),
        )
        .flat_map(|definition| definition.properties)
        .find(|property| property.name == "styleId")
        .expect("styleId")
        .key
        .int;
    encode_commands(&[
        Command::Create {
            id,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: id + 1,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(id)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(id),
            property: style_id,
            value: CommandValue::Id(ObjectRef::Id(id + 1)),
        },
    ])
    .expect("encodes")
}

unsafe fn step(player: *mut NuxPlayer) {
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
        crate::nux_player_step_result_free(result);
    }
}

/// On a page played on a machine bound to its root: a batch that creates a
/// box applies in the round and its receipt reads back; a drop is refused
/// by the engine (the machine holds the root), a malformed buffer and one
/// of another schema are refused whole naming where and why, a target path
/// that leads nowhere is refused, and so are list rows named with no path,
/// each with its outcome written; a call with no outcome or a short one
/// applies nothing; and a call after the turn finds no writer.
#[test]
fn a_batch_applies_in_a_round_and_its_receipt_and_refusals_read_back() {
    use nuxie_runtime::occurrence_fixture::{PageMachine, page, two_uses_fixture};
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
        step(player);
    }

    let mut bad_magic = a_box(10);
    bad_magic[0] = b'X';
    let mut other_schema = a_box(10);
    other_schema[16] ^= 0xff;
    let drop_below = encode_commands(&[Command::Drop {
        element: ObjectRef::Loaded(u32::try_from(page::BELOW).unwrap()),
        exit: None,
    }])
    .unwrap();
    let nowhere = vec![NuxScenePathSegment {
        artboard_global_id: 0,
        local_id: 999,
    }];
    // Command ids are 64 bits wide through the C edge too.
    let id = (1 << 32) + 50;
    let mut driver = Driver {
        calls: vec![
            Call::NoOutcome(a_box(id)),
            Call::ShortOutcome(a_box(id)),
            Call::Apply {
                bytes: a_box(id),
                path: Vec::new(),
            },
            Call::Apply {
                bytes: drop_below,
                path: Vec::new(),
            },
            Call::Apply {
                bytes: bad_magic,
                path: Vec::new(),
            },
            Call::Apply {
                bytes: other_schema.clone(),
                path: Vec::new(),
            },
            Call::Apply {
                bytes: a_box(10),
                path: nowhere,
            },
            Call::RowsWithNoPath(a_box(10)),
        ],
        ..Driver::default()
    };
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    unsafe {
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
        step(player);
    }
    let [
        no_outcome,
        short,
        applied,
        dropped,
        magic,
        schema,
        lost,
        rows,
    ] = driver.read.as_slice()
    else {
        panic!("eight calls: {:?}", driver.read);
    };

    assert_eq!(no_outcome.status, Some(NuxStatus::NullArgument));
    assert_eq!(short.status, Some(NuxStatus::InvalidStructSize));
    // Neither applied: the same ids are free for the next call.
    assert_eq!(applied.status, Some(NuxStatus::Ok), "{applied:?}");
    assert_eq!(applied.refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
    assert_eq!((applied.problem, applied.command_index), (0, None));
    assert_eq!(applied.created, [id, id + 1]);
    assert!(applied.dropped.is_empty() && applied.moved.is_empty());
    assert_eq!(applied.revision, 1);
    assert!(applied.rebuilt);
    assert!(applied.reason.is_empty());

    assert_eq!(dropped.status, Some(NuxStatus::InvalidArgument));
    assert_eq!(dropped.refusal, NUX_SCENE_COMMAND_REFUSAL_COMMAND);
    assert_eq!(
        dropped.problem,
        nuxie::page_player::command_buffer::batch_problem_code(
            &nuxie::page_player::BatchProblem::DropWhileStateMachineBound
        )
    );
    assert_eq!(dropped.command_index, Some(0));
    assert_eq!(dropped.byte_offset, None);
    assert!(
        dropped.reason.contains("DropWhileStateMachineBound"),
        "{}",
        dropped.reason
    );
    assert!(dropped.created.is_empty());

    assert_eq!(magic.status, Some(NuxStatus::InvalidArgument));
    assert_eq!(magic.refusal, NUX_SCENE_COMMAND_REFUSAL_BUFFER);
    assert_eq!((magic.byte_offset, magic.command_index), (Some(0), None));
    assert!(magic.reason.contains("BadMagic"), "{}", magic.reason);

    assert_eq!(schema.status, Some(NuxStatus::InvalidArgument));
    assert_eq!(schema.refusal, NUX_SCENE_COMMAND_REFUSAL_SCHEMA);
    assert_eq!(schema.byte_offset, Some(16));
    let buffer_digest = u64::from_le_bytes(other_schema[16..24].try_into().unwrap());
    assert!(
        schema.reason.contains(&format!("{buffer_digest:#018x}"))
            && schema.reason.contains(&format!("{SCHEMA_DIGEST:#018x}")),
        "{}",
        schema.reason
    );

    assert_eq!(lost.status, Some(NuxStatus::NotFound));
    assert_eq!(lost.refusal, NUX_SCENE_COMMAND_REFUSAL_TARGET);
    // List rows named with no path lead nowhere too, and say so the same
    // way: NOT_FOUND always comes with the outcome written.
    assert_eq!(rows.status, Some(NuxStatus::NotFound));
    assert_eq!(rows.refusal, NUX_SCENE_COMMAND_REFUSAL_TARGET);
    assert_eq!(rows.problem, lost.problem);
    assert!(rows.created.is_empty());

    // The writer ended with its turn.
    let stale = driver.writer.expect("the driver ran") as *mut NuxSceneWriter;
    let target = NuxSceneObject {
        struct_size: size_of_u32::<NuxSceneObject>(),
        local_id: 0,
        path: std::ptr::null(),
        path_len: 0,
        row_keys: std::ptr::null(),
        row_key_count: 0,
    };
    let batch = a_box(60);
    let mut outcome = empty_outcome();
    unsafe {
        assert_eq!(
            nux_scene_writer_apply_commands(
                stale,
                &target,
                batch.as_ptr(),
                batch.len(),
                &mut outcome
            ),
            NuxStatus::HandleMismatch
        );
        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
        assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
    }
    assert_eq!(outcome.refusal, u32::MAX, "nothing was written");
}
