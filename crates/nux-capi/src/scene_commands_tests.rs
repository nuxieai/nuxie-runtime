//! `nux_scene_writer_apply_commands` through the C edge (UNIV-7604): a
//! batch in a driver round with its receipt read back, each kind of refusal
//! read back, the calls that apply nothing, and a call after the turn; and
//! (stage 3e) motions and exits through the C function, answering and
//! drawing as the same batches as values do.
use super::*;
use nuxie::page_player::command_buffer::{SCHEMA_DIGEST, encode_commands};
use nuxie::page_player::{Command, CommandValue};
use std::cell::RefCell;
use std::rc::Rc;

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
    played: Vec<u64>,
    ended: Vec<u64>,
    /// For an outcome that ends at `moved_count`: whether the guard bytes
    /// past it are as the caller left them.
    played_untouched: bool,
    /// The outcome's `struct_size` after the call.
    struct_size: u32,
}

/// What a caller built against the header before `played` and `ended` has
/// past its outcome: other memory, here guard bytes.
const GUARD: u8 = 0xa5;

/// Whether the bytes past `moved_count` in `outcome` are all guard bytes.
fn guard_intact(outcome: *const NuxSceneCommandOutcome) -> bool {
    let tail = std::mem::size_of::<NuxSceneCommandOutcome>() - NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE;
    // SAFETY: `outcome` points at a whole outcome, and the tail is inside it.
    unsafe {
        std::slice::from_raw_parts(
            outcome.cast::<u8>().add(NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE),
            tail,
        )
    }
    .iter()
    .all(|byte| *byte == GUARD)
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
    /// Buffers applied one after another with one outcome that ends at
    /// `moved_count`, followed by guard bytes, as a host built before
    /// `played` and `ended` were added hands one, its `struct_size` set
    /// once and never again.
    OldOutcome(Vec<Vec<u8>>),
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
        played: std::ptr::null(),
        played_count: 0,
        ended: std::ptr::null(),
        ended_count: 0,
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
        let (buffers, path, outcome_kind) = match call {
            Call::Apply { bytes, path } => (vec![bytes], path, 0),
            Call::NoOutcome(bytes) => (vec![bytes], Vec::new(), 1),
            Call::ShortOutcome(bytes) => (vec![bytes], Vec::new(), 2),
            Call::RowsWithNoPath(bytes) => {
                rows.push(NuxSceneRowKey {
                    artboard_global_id: 0,
                    host_local_id: 0,
                    key: NuxByteView {
                        data: b"row".as_ptr(),
                        len: 3,
                    },
                });
                (vec![bytes], Vec::new(), 0)
            }
            Call::OldOutcome(buffers) => (buffers, Vec::new(), 3),
        };
        let target = NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: 0,
            path: path.as_ptr(),
            path_len: path.len(),
            row_keys: rows.as_ptr(),
            row_key_count: rows.len(),
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        let mut outcome = empty_outcome();
        let out: *mut NuxSceneCommandOutcome = match outcome_kind {
            0 => &raw mut outcome,
            1 => std::ptr::null_mut(),
            2 => {
                outcome.struct_size = 8;
                &raw mut outcome
            }
            _ => {
                outcome.struct_size = u32::try_from(NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE).unwrap();
                let out = &raw mut outcome;
                // SAFETY: the tail is inside the outcome.
                unsafe {
                    std::ptr::write_bytes(
                        out.cast::<u8>().add(NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE),
                        GUARD,
                        std::mem::size_of::<NuxSceneCommandOutcome>()
                            - NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE,
                    );
                }
                out
            }
        };
        for bytes in buffers {
            let status = unsafe {
                nux_scene_writer_apply_commands(writer, &target, bytes.as_ptr(), bytes.len(), out)
            };
            let reason = unsafe { view(outcome.reason.data.cast::<u8>(), outcome.reason.len) };
            let played_untouched = outcome_kind == 3 && guard_intact(&raw const outcome);
            let (played, ended) = if outcome_kind == 3 {
                (Vec::new(), Vec::new())
            } else {
                unsafe {
                    (
                        view(outcome.played, outcome.played_count),
                        view(outcome.ended, outcome.ended_count),
                    )
                }
            };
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
                played,
                ended,
                played_untouched,
                struct_size: outcome.struct_size,
            });
        }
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
/// box applies in the round and its receipt reads back; a drop of the root
/// is refused by the engine, a malformed buffer and one
/// of another schema are refused whole naming where and why, a target path
/// that leads nowhere is refused, and so are list rows named with no path,
/// each with its outcome written; a call with no outcome or a short one
/// applies nothing; and a call after the turn finds no writer.
#[test]
fn a_batch_applies_in_a_round_and_its_receipt_and_refusals_read_back() {
    use nuxie_runtime::occurrence_fixture::{PageMachine, two_uses_fixture};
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
    let drop_root = encode_commands(&[Command::Drop {
        element: ObjectRef::Loaded(0),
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
                bytes: drop_root,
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
            &nuxie::page_player::BatchProblem::DropRoot
        )
    );
    assert_eq!(dropped.command_index, Some(0));
    assert_eq!(dropped.byte_offset, None);
    assert!(dropped.reason.contains("DropRoot"), "{}", dropped.reason);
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
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        created_id: 0,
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

// ---- Stage 3e: motions through the C edge ----

/// The key of property `name` on kind `owner` or a kind it derives from.
fn key(owner: &str, name: &str) -> u16 {
    let definition =
        nuxie_schema::definition_by_name(owner).unwrap_or_else(|| panic!("type {owner}"));
    std::iter::once(definition)
        .chain(
            definition
                .ancestors
                .iter()
                .filter_map(|ancestor| nuxie_schema::definition_by_name(ancestor)),
        )
        .flat_map(|definition| definition.properties)
        .find(|property| property.name == name)
        .unwrap_or_else(|| panic!("{owner}.{name}"))
        .key
        .int
}

fn part(id: u64, name: &str) -> Command {
    Command::Create {
        id,
        kind: kind(name),
        parent: None,
        after: None,
    }
}

fn set(id: u64, owner: &str, name: &str, value: CommandValue) -> Command {
    Command::Set {
        object: ObjectRef::Id(id),
        property: key(owner, name),
        value,
    }
}

/// A definition `id` of one second at 60 fps with `loop_value`, keying the
/// opacity of slot 0 from 1 to 0. Its parts take the four ids after `id`.
fn fade(id: u64, loop_value: u32) -> Vec<Command> {
    let mut commands = vec![
        part(id, "LinearAnimation"),
        set(id, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            id,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(60),
        ),
        set(
            id,
            "LinearAnimation",
            "loopValue",
            CommandValue::Unsigned(loop_value),
        ),
        part(id + 1, "KeyedObject"),
        set(id + 1, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(id + 2, "KeyedProperty"),
        set(
            id + 2,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(key("LayoutComponent", "opacity").into()),
        ),
    ];
    for (at, frame, value) in [(id + 3, 0, 1.0), (id + 4, 60, 0.0)] {
        commands.extend([
            part(at, "KeyFrameDouble"),
            set(at, "KeyFrameDouble", "frame", CommandValue::Unsigned(frame)),
            set(
                at,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            set(at, "KeyFrameDouble", "value", CommandValue::Number(value)),
        ]);
    }
    commands
}

fn play(motion: u64, definition: u64, targets: &[Option<ObjectRef>]) -> Command {
    Command::Play {
        motion,
        definition: ObjectRef::Id(definition),
        targets: targets.to_vec(),
    }
}

/// What one batch answered, as a C outcome reads or as the in-process
/// answer is.
#[derive(Debug, PartialEq)]
struct Answer {
    refusal: u32,
    problem: u32,
    command_index: Option<usize>,
    revision: u64,
    rebuilt: bool,
    created: Vec<u64>,
    dropped: Vec<NuxSceneCommandObject>,
    moved: Vec<NuxSceneCommandObject>,
    played: Vec<u64>,
    ended: Vec<u64>,
}

impl Answer {
    fn of(read: &Read) -> Self {
        Self {
            refusal: read.refusal,
            problem: read.problem,
            command_index: read.command_index,
            revision: read.revision,
            rebuilt: read.rebuilt,
            created: read.created.clone(),
            dropped: read.dropped.clone(),
            moved: read.moved.clone(),
            played: read.played.clone(),
            ended: read.ended.clone(),
        }
    }

    fn in_process(answer: &Result<nuxie::page_player::BatchApplied, CommandRefusal>) -> Self {
        match answer {
            Ok(receipt) => Self {
                refusal: NUX_SCENE_COMMAND_REFUSAL_NONE,
                problem: 0,
                command_index: None,
                revision: receipt.revision,
                rebuilt: receipt.rebuilt,
                created: receipt.created.clone(),
                dropped: receipt.dropped.iter().map(command_object).collect(),
                moved: receipt.moved.iter().map(command_object).collect(),
                played: receipt.played.clone(),
                ended: receipt.ended.clone(),
            },
            Err(refusal) => Self {
                refusal: refusal.kind(),
                problem: refusal.problem_code(),
                command_index: refusal.command_index(),
                revision: 0,
                rebuilt: false,
                created: Vec::new(),
                dropped: Vec::new(),
                moved: Vec::new(),
                played: Vec::new(),
                ended: Vec::new(),
            },
        }
    }
}

/// A Rust driver that applies each batch it is handed as values, in its
/// step's first round: the in-process route.
struct ValuesDriver {
    pending: Rc<RefCell<Vec<Vec<Command>>>>,
    answers: Rc<RefCell<Vec<Result<nuxie::page_player::BatchApplied, CommandRefusal>>>>,
}

impl nuxie::page_player::HostDriver for ValuesDriver {
    fn drive(
        &mut self,
        round: nuxie::page_player::DriverRound<'_>,
        scene: &mut nuxie::page_player::SceneWriter<'_>,
    ) -> Result<(), nuxie::page_player::DriverFault> {
        if round.index != 0 {
            return Ok(());
        }
        let root = nuxie::page_player::SceneObject::root(0);
        for batch in self.pending.borrow_mut().drain(..) {
            let answer = scene.apply_commands(&root, &batch);
            self.answers.borrow_mut().push(answer);
        }
        Ok(())
    }
}

/// What a drawing calls, in order: each transform, opacity, color and path
/// drawn.
type DrawLog = RefCell<Vec<String>>;

unsafe extern "C" fn log_save(user: *mut c_void) {
    unsafe { &*user.cast::<DrawLog>() }
        .borrow_mut()
        .push("save".into());
}

unsafe extern "C" fn log_restore(user: *mut c_void) {
    unsafe { &*user.cast::<DrawLog>() }
        .borrow_mut()
        .push("restore".into());
}

unsafe extern "C" fn log_transform(user: *mut c_void, values: *const f32) {
    let values = unsafe { std::slice::from_raw_parts(values, 6) };
    unsafe { &*user.cast::<DrawLog>() }
        .borrow_mut()
        .push(format!("transform {values:?}"));
}

unsafe extern "C" fn log_opacity(user: *mut c_void, opacity: f32) {
    unsafe { &*user.cast::<DrawLog>() }
        .borrow_mut()
        .push(format!("opacity {opacity}"));
}

unsafe extern "C" fn log_color(user: *mut c_void, paint: u64, color: u32) {
    unsafe { &*user.cast::<DrawLog>() }
        .borrow_mut()
        .push(format!("color {paint} {color:#010x}"));
}

unsafe extern "C" fn log_draw(user: *mut c_void, path: u64, paint: u64) {
    unsafe { &*user.cast::<DrawLog>() }
        .borrow_mut()
        .push(format!("draw {path} {paint}"));
}

/// A static player of the page fixture with no machine, drawing into
/// `log`.
struct Twin {
    file: *mut crate::NuxFile,
    instance: *mut crate::NuxArtboardInstance,
    player: *mut NuxPlayer,
    log: Box<DrawLog>,
}

impl Twin {
    fn new() -> Self {
        use nuxie_runtime::occurrence_fixture::{PageMachine, two_uses_fixture};
        let bytes = two_uses_fixture(PageMachine::None);
        let log = Box::new(DrawLog::default());
        let callbacks = crate::NuxRenderCallbacks {
            user_data: std::ptr::from_ref::<DrawLog>(&log).cast_mut().cast(),
            save: Some(log_save),
            restore: Some(log_restore),
            transform: Some(log_transform),
            modulate_opacity: Some(log_opacity),
            render_paint_color: Some(log_color),
            draw_path: Some(log_draw),
            ..crate::NuxRenderCallbacks::default()
        };
        let mut twin = Self {
            file: std::ptr::null_mut(),
            instance: std::ptr::null_mut(),
            player: std::ptr::null_mut(),
            log,
        };
        unsafe {
            assert_eq!(
                crate::nux_file_import(bytes.as_ptr(), bytes.len(), &callbacks, &mut twin.file),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_artboard_instance_new(twin.file, 0, &mut twin.instance),
                NuxStatus::Ok
            );
            assert_eq!(
                crate::nux_player_new_static(twin.instance, &mut twin.player),
                NuxStatus::Ok
            );
        }
        twin
    }

    /// Step by `elapsed`, then draw: the motions that ended in the step, and
    /// what the drawing called.
    fn step(&self, elapsed: f32) -> (Vec<u64>, Vec<String>) {
        let step = crate::NuxPlayerStep {
            elapsed_seconds: elapsed,
            ..crate::NuxPlayerStep::default()
        };
        let mut result = std::ptr::null_mut();
        let ended = unsafe {
            assert_eq!(
                crate::nux_player_step(self.player, &step, &mut result),
                NuxStatus::Ok
            );
            let ended = (*result)
                .events
                .iter()
                .filter_map(|event| event.motion_ended)
                .collect();
            crate::nux_player_step_result_free(result);
            ended
        };
        self.log.borrow_mut().clear();
        unsafe {
            assert_eq!(
                crate::nux_artboard_instance_draw(self.instance),
                NuxStatus::Ok
            );
        }
        (ended, std::mem::take(&mut *self.log.borrow_mut()))
    }
}

impl Drop for Twin {
    fn drop(&mut self) {
        unsafe {
            assert_eq!(nux_player_driver_clear(self.player), NuxStatus::Ok);
            assert_eq!(crate::nux_player_free(self.player), NuxStatus::Ok);
            assert_eq!(
                crate::nux_artboard_instance_free(self.instance),
                NuxStatus::Ok
            );
            assert_eq!(crate::nux_file_free(self.file), NuxStatus::Ok);
        }
    }
}

/// Stage 3e: a host defines a motion, plays it, ends one, starts a box
/// leaving with an exit and is refused for each motion rule, all through
/// `nux_scene_writer_apply_commands`, on one static page; a twin page's Rust
/// driver hands the same batches as values. Every outcome reads the same
/// (the receipt with the motions played and ended, or the refusal's kind,
/// code and command), every step reports the same motions ended, and every
/// frame draws the same.
#[test]
fn a_motion_batch_through_the_c_function_equals_the_batch_as_values() {
    use nuxie_runtime::occurrence_fixture::page;
    let below = ObjectRef::Loaded(u32::try_from(page::BELOW).unwrap());
    // "Below" draws nothing of its own; the first card's host does, so its
    // fade shows in the drawing.
    let first_card = ObjectRef::Loaded(u32::try_from(page::FIRST).unwrap());
    let mut first = fade(1000, 0);
    first.extend(fade(2000, 1));
    // Every id a batch gives rises above the instance's mark: the fades
    // give 1000 to 2004, so the motions take 5001 and up.
    first.push(play(5001, 1000, &[Some(first_card)]));
    first.push(play(5002, 2000, &[Some(below)]));
    let refused = vec![
        vec![part(6000, "KeyedObject")],
        vec![play(5003, 999, &[Some(below)])],
        vec![play(5003, 1000, &[])],
        vec![Command::Drop {
            element: below,
            exit: Some((ObjectRef::Id(1000), vec![None])),
        }],
        vec![Command::End { motion: 77 }],
        vec![Command::Drop {
            element: below,
            exit: Some((ObjectRef::Id(2000), vec![Some(below)])),
        }],
    ];
    let steps: Vec<(Vec<Vec<Command>>, Vec<f32>)> = vec![
        (vec![first], vec![1.0 / 60.0, 0.25, 0.0, 0.25]),
        (refused, vec![1.0 / 60.0]),
        (
            vec![vec![Command::End { motion: 5002 }]],
            vec![1.0 / 60.0, 0.3, 0.3],
        ),
        (
            vec![vec![Command::Drop {
                element: below,
                exit: Some((ObjectRef::Id(1000), vec![Some(below)])),
            }]],
            vec![1.0 / 60.0, 0.5, 0.5, 0.1],
        ),
    ];

    let by_bytes = Twin::new();
    let by_values = Twin::new();
    let mut driver = Driver::default();
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    let pending = Rc::new(RefCell::new(Vec::new()));
    let answers = Rc::new(RefCell::new(Vec::new()));
    unsafe {
        assert_eq!(
            nux_player_driver_set(by_bytes.player, &table),
            NuxStatus::Ok
        );
        (*by_values.player)
            .page_player
            .set_driver(Some(Box::new(ValuesDriver {
                pending: Rc::clone(&pending),
                answers: Rc::clone(&answers),
            })))
            .expect("the values driver is set");
    }
    assert_eq!(by_bytes.step(0.0), by_values.step(0.0));
    let mut kinds = std::collections::BTreeSet::new();
    let mut ended = Vec::new();
    // The drawings while the first batch's motions run.
    let mut fading = std::collections::BTreeSet::new();
    for (index, (batches, frames)) in steps.into_iter().enumerate() {
        driver.calls = batches
            .iter()
            .map(|batch| Call::Apply {
                bytes: encode_commands(batch).expect("encodes"),
                path: Vec::new(),
            })
            .collect();
        *pending.borrow_mut() = batches;
        let first = (by_bytes.step(1.0 / 60.0), by_values.step(1.0 / 60.0));
        assert_eq!(first.0, first.1, "step {index}");
        let read: Vec<Answer> = driver
            .read
            .drain(..)
            .map(|read| Answer::of(&read))
            .collect();
        let values: Vec<Answer> = answers
            .borrow_mut()
            .drain(..)
            .map(|answer| Answer::in_process(&answer))
            .collect();
        assert_eq!(read, values, "step {index}");
        kinds.extend(read.iter().map(|answer| (answer.refusal, answer.problem)));
        for elapsed in frames {
            let (bytes, values) = (by_bytes.step(elapsed), by_values.step(elapsed));
            assert_eq!(bytes, values, "step {index}, {elapsed}");
            ended.extend(bytes.0);
            if index == 0 {
                assert!(!bytes.1.is_empty(), "the page draws");
                fading.insert(bytes.1);
            }
        }
    }
    let code = |problem: nuxie::page_player::BatchProblem| {
        nuxie::page_player::command_buffer::batch_problem_code(&problem)
    };
    use nuxie::page_player::BatchProblem;
    for wanted in [
        code(BatchProblem::NoOwner {
            kind: kind("KeyedObject"),
        }),
        code(BatchProblem::NotAMotionDefinition(ObjectRef::Id(999))),
        code(BatchProblem::SlotOutOfRange { slot: 0 }),
        code(BatchProblem::SlotEmpty { slot: 0 }),
        code(BatchProblem::NoSuchMotion(77)),
        code(BatchProblem::ExitLoops),
    ] {
        assert!(
            kinds.contains(&(NUX_SCENE_COMMAND_REFUSAL_COMMAND, wanted)),
            "code {wanted}: {kinds:?}"
        );
    }
    assert!(kinds.contains(&(NUX_SCENE_COMMAND_REFUSAL_NONE, 0)));
    assert!(
        ended.contains(&5001),
        "the one-shot motion's end is reported"
    );
    assert!(fading.len() > 1, "the motion is drawn: {fading:?}");
}

/// A host built against the header before stage 3e hands an outcome that
/// ends at `moved_count`, with other memory after it, and sets its
/// `struct_size` once: each call takes it and writes it whole, leaves its
/// `struct_size` as the host set it and writes nothing past it, so a second
/// call with the same outcome writes nothing past it either. The motions
/// played and ended are left for a newer host to read.
#[test]
fn an_outcome_that_ends_at_moved_count_is_written_and_nothing_past_it() {
    use nuxie_runtime::occurrence_fixture::page;
    let below = Some(ObjectRef::Loaded(u32::try_from(page::BELOW).unwrap()));
    let twin = Twin::new();
    let mut commands = fade(1000, 0);
    commands.push(play(5001, 1000, &[below]));
    let mut driver = Driver {
        calls: vec![
            Call::OldOutcome(vec![
                encode_commands(&commands).expect("encodes"),
                encode_commands(&[play(5003, 1000, &[below])]).expect("encodes"),
            ]),
            Call::Apply {
                bytes: encode_commands(&[play(5004, 1000, &[below])]).expect("encodes"),
                path: Vec::new(),
            },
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
        assert_eq!(nux_player_driver_set(twin.player, &table), NuxStatus::Ok);
    }
    twin.step(1.0 / 60.0);
    let [old, again, new] = driver.read.as_slice() else {
        panic!("three calls: {:?}", driver.read);
    };
    assert_eq!(old.status, Some(NuxStatus::Ok), "{old:?}");
    assert_eq!(old.created, (1000..1005).collect::<Vec<_>>());
    assert_eq!(again.status, Some(NuxStatus::Ok), "{again:?}");
    assert_eq!(again.refusal, NUX_SCENE_COMMAND_REFUSAL_NONE, "{again:?}");
    for read in [old, again] {
        assert_eq!(
            read.struct_size as usize, NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE,
            "the host's struct_size is left as it set it"
        );
        assert!(read.played_untouched, "nothing is written past moved_count");
    }
    assert_eq!(new.played, [5004]);
    assert_eq!(new.struct_size, size_of_u32::<NuxSceneCommandOutcome>());
    assert_eq!(
        NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE,
        std::mem::offset_of!(NuxSceneCommandOutcome, played)
    );
}

/// Every caller-sized output goes through one helper, so the rule holds for
/// each struct, here `NuxPlayerStepInfo`, which grew past its V3 prefix
/// before stage 3e: a caller that states the prefix keeps that
/// `struct_size`, and the guard bytes past it are untouched however often
/// the struct is reused; a caller that states more than this runtime knows
/// is told what was written.
#[test]
fn a_caller_struct_keeps_the_size_its_caller_stated() {
    use crate::{NUX_PLAYER_STEP_INFO_V3_MIN_SIZE, NuxPlayerStepInfo};
    let prefix = NUX_PLAYER_STEP_INFO_V3_MIN_SIZE;
    let whole = std::mem::size_of::<NuxPlayerStepInfo>();
    assert!(prefix < whole, "the struct grew past its V3 prefix");
    let value = NuxPlayerStepInfo {
        keep_going: true,
        pointer_result_count: 7,
        ..NuxPlayerStepInfo::default()
    };
    // A prefix-sized caller, then guard bytes, in memory as long as the
    // whole struct.
    let mut caller = std::mem::MaybeUninit::<NuxPlayerStepInfo>::uninit();
    let out = caller.as_mut_ptr();
    unsafe {
        std::ptr::write_bytes(out.cast::<u8>(), GUARD, whole);
        out.cast::<u32>().write(u32::try_from(prefix).unwrap());
    }
    for _ in 0..2 {
        assert_eq!(unsafe { write_caller_struct(out, &value, prefix) }, Ok(()));
        let bytes = unsafe { std::slice::from_raw_parts(out.cast::<u8>(), whole) };
        assert_eq!(
            u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as usize,
            prefix
        );
        assert!(bytes[prefix..].iter().all(|byte| *byte == GUARD));
    }
    // A caller from a later header, larger than this runtime's struct.
    #[repr(C)]
    struct Later {
        info: std::mem::MaybeUninit<NuxPlayerStepInfo>,
        appended: [u8; 16],
    }
    let mut later = Later {
        info: std::mem::MaybeUninit::uninit(),
        appended: [GUARD; 16],
    };
    let out = later.info.as_mut_ptr();
    unsafe {
        std::ptr::write_bytes(out.cast::<u8>(), GUARD, whole);
        out.cast::<u32>()
            .write(u32::try_from(std::mem::size_of::<Later>()).unwrap());
    }
    assert_eq!(unsafe { write_caller_struct(out, &value, prefix) }, Ok(()));
    let stated = unsafe { (*out).struct_size };
    assert_eq!(
        stated as usize, whole,
        "a later caller is told what was written"
    );
    assert!(later.appended.iter().all(|byte| *byte == GUARD));
}

/// One way to call `nux_scene_writer_apply_commands` in a sweep of every
/// status it answers: `call` makes the call with the writer and an outcome
/// whose bytes are all `GUARD` but its `struct_size`, `outcome_size`.
struct StatusCase {
    name: &'static str,
    outcome_size: u32,
    call: Box<dyn Fn(*mut NuxSceneWriter, *mut NuxSceneCommandOutcome) -> NuxStatus>,
}

/// What a sweep call left in its outcome.
#[derive(Debug)]
struct StatusAnswer {
    name: &'static str,
    status: NuxStatus,
    /// Whether any byte after `struct_size` changed.
    written: bool,
    struct_size: u32,
    refusal: Option<u32>,
    reason: String,
}

/// Run `case` with a fresh guarded outcome.
fn status_answer(case: &StatusCase, writer: *mut NuxSceneWriter) -> StatusAnswer {
    let size = std::mem::size_of::<NuxSceneCommandOutcome>();
    let mut buffer = vec![0_u64; size.div_ceil(8)];
    let outcome = buffer.as_mut_ptr().cast::<NuxSceneCommandOutcome>();
    // SAFETY: the buffer holds a whole outcome, aligned for it.
    unsafe {
        std::ptr::write_bytes(outcome.cast::<u8>(), GUARD, size);
        outcome.cast::<u32>().write(case.outcome_size);
    }
    let status = (case.call)(writer, outcome);
    // SAFETY: as above. The bytes are read as bytes, and as an outcome only
    // when the call wrote it whole.
    let bytes = unsafe { std::slice::from_raw_parts(outcome.cast::<u8>(), size) };
    let written = bytes[4..].iter().any(|byte| *byte != GUARD);
    let struct_size = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let (refusal, reason) = if written && case.outcome_size as usize == size {
        let outcome = unsafe { outcome.read() };
        let reason = unsafe { view(outcome.reason.data.cast::<u8>(), outcome.reason.len) };
        (Some(outcome.refusal), String::from_utf8(reason).unwrap())
    } else {
        (None, String::new())
    };
    StatusAnswer {
        name: case.name,
        status,
        written,
        struct_size,
        refusal,
        reason,
    }
}

#[derive(Default)]
struct StatusSweep {
    cases: Vec<StatusCase>,
    answers: Vec<StatusAnswer>,
    writer: Option<usize>,
}

unsafe extern "C" fn sweep_drive(
    context: *mut c_void,
    round: *const NuxPlayerDriverRound,
    writer: *mut NuxSceneWriter,
) -> NuxStatus {
    let sweep = unsafe { &mut *context.cast::<StatusSweep>() };
    sweep.writer = Some(writer as usize);
    if unsafe { (*round).index } != 0 {
        return NuxStatus::Ok;
    }
    for case in std::mem::take(&mut sweep.cases) {
        sweep.answers.push(status_answer(&case, writer));
    }
    NuxStatus::Ok
}

/// The player's own artboard, as a scene object of `struct_size` and
/// `object_kind`, with `path` and `rows`.
fn root_target(
    struct_size: u32,
    object_kind: u32,
    path: &[NuxScenePathSegment],
    rows: &[NuxSceneRowKey],
) -> NuxSceneObject {
    NuxSceneObject {
        struct_size,
        local_id: 0,
        path: path.as_ptr(),
        path_len: path.len(),
        row_keys: rows.as_ptr(),
        row_key_count: rows.len(),
        object_kind,
        created_id: 0,
    }
}

/// Every status `nux_scene_writer_apply_commands` answers, each by every
/// way to reach it, called with an outcome filled with guard bytes. OK,
/// INVALID_ARGUMENT and NOT_FOUND always write the outcome, its
/// `struct_size` then reading the smaller of the caller's size and this
/// runtime's. No other status writes a byte of it or changes its
/// `struct_size`. A target whose `object_kind` is unknown is refused with
/// the outcome written, naming the target. REENTRANT_CALL and
/// RUNTIME_ERROR come from the writer's handle check, the first thing the
/// call does, as WRONG_THREAD does, and are not reached here.
#[test]
fn every_status_writes_the_outcome_as_the_header_says() {
    use nuxie_runtime::occurrence_fixture::{PageMachine, page, two_uses_fixture};
    let fixture = two_uses_fixture(PageMachine::OneLayer);
    let (mut file, mut instance, mut player) = (
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    unsafe {
        assert_eq!(
            crate::nux_file_import(
                fixture.as_ptr(),
                fixture.len(),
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
    let whole = size_of_u32::<NuxSceneCommandOutcome>();
    let first_size = u32::try_from(NUX_SCENE_COMMAND_OUTCOME_MIN_SIZE).unwrap();
    // Each batch gives ids above every earlier one's, so only the case
    // decides the answer.
    let id = std::cell::Cell::new(100_u64);
    let next_box = || {
        id.set(id.get() + 10);
        a_box(id.get())
    };
    type Sweeping = Box<dyn Fn(*mut NuxSceneWriter, *mut NuxSceneCommandOutcome) -> NuxStatus>;
    type Writer = *mut NuxSceneWriter;
    type Out = *mut NuxSceneCommandOutcome;
    fn apply(bytes: Vec<u8>, target: NuxSceneObject) -> Sweeping {
        Box::new(move |writer: Writer, out: Out| unsafe {
            nux_scene_writer_apply_commands(writer, &target, bytes.as_ptr(), bytes.len(), out)
        })
    }
    let loaded = NUX_SCENE_COMMAND_OBJECT_LOADED;
    let current = size_of_u32::<NuxSceneObject>();
    let nowhere = [NuxScenePathSegment {
        artboard_global_id: 0,
        local_id: 999,
    }];
    let a_row = [NuxSceneRowKey {
        artboard_global_id: 0,
        host_local_id: 0,
        key: NuxByteView {
            data: b"row".as_ptr(),
            len: 3,
        },
    }];
    let a_row_without_bytes = [NuxSceneRowKey {
        artboard_global_id: 0,
        host_local_id: 0,
        key: NuxByteView {
            data: std::ptr::null(),
            len: 3,
        },
    }];
    let root = || root_target(current, loaded, &[], &[]);
    let mut bad_magic = next_box();
    bad_magic[0] = b'X';
    let mut other_schema = next_box();
    other_schema[16] ^= 0xff;
    // A slot the instance never loaded: a drop of a loaded box applies
    // under the page's machine (stage 2, UNIV-7709).
    let drop_below = encode_commands(&[Command::Drop {
        element: ObjectRef::Loaded(u32::MAX),
        exit: None,
    }])
    .unwrap();
    let mut no_path = root();
    no_path.path = std::ptr::null();
    no_path.path_len = 1;
    fn case(name: &'static str, outcome_size: u32, call: Sweeping) -> StatusCase {
        StatusCase {
            name,
            outcome_size,
            call,
        }
    }
    let cases = vec![
        case("a batch that applies", whole, apply(next_box(), root())),
        case(
            "a batch that applies, to an outcome of its first size",
            first_size,
            apply(next_box(), root()),
        ),
        case(
            "a batch the engine refuses",
            whole,
            apply(drop_below, root()),
        ),
        case("a malformed buffer", whole, apply(bad_magic, root())),
        case(
            "a buffer of another schema",
            whole,
            apply(other_schema, root()),
        ),
        case(
            "a target of an unknown object kind",
            whole,
            apply(next_box(), root_target(current, 3, &[], &[])),
        ),
        case(
            "a target path that leads nowhere",
            whole,
            apply(next_box(), root_target(current, loaded, &nowhere, &[])),
        ),
        case(
            "list rows named with no path",
            whole,
            apply(next_box(), root_target(current, loaded, &[], &a_row)),
        ),
        case("a NULL writer", whole, {
            let (bytes, target) = (next_box(), root());
            Box::new(move |_: Writer, out: Out| unsafe {
                nux_scene_writer_apply_commands(
                    std::ptr::null_mut(),
                    &target,
                    bytes.as_ptr(),
                    bytes.len(),
                    out,
                )
            })
        }),
        case("a NULL target", whole, {
            let bytes = next_box();
            Box::new(move |writer: Writer, out: Out| unsafe {
                nux_scene_writer_apply_commands(
                    writer,
                    std::ptr::null(),
                    bytes.as_ptr(),
                    bytes.len(),
                    out,
                )
            })
        }),
        case(
            "a target with a NULL path and a length",
            whole,
            apply(next_box(), no_path),
        ),
        case(
            "a target row key with NULL bytes and a length",
            whole,
            apply(
                next_box(),
                root_target(current, loaded, &nowhere, &a_row_without_bytes),
            ),
        ),
        case("NULL commands with a length", whole, {
            let target = root();
            Box::new(move |writer: Writer, out: Out| unsafe {
                nux_scene_writer_apply_commands(writer, &target, std::ptr::null(), 24, out)
            })
        }),
        case("an outcome too small", 8, apply(next_box(), root())),
        case(
            "a target of a size no header gave",
            whole,
            apply(next_box(), root_target(20, loaded, &[], &[])),
        ),
        case("a writer called from another thread", whole, {
            let bytes = next_box();
            Box::new(move |writer: Writer, out: Out| {
                let (writer, out, bytes) = (writer as usize, out as usize, bytes.clone());
                std::thread::spawn(move || {
                    let target = root_target(current, loaded, &[], &[]);
                    unsafe {
                        nux_scene_writer_apply_commands(
                            writer as *mut NuxSceneWriter,
                            &target,
                            bytes.as_ptr(),
                            bytes.len(),
                            out as *mut NuxSceneCommandOutcome,
                        )
                    }
                })
                .join()
                .expect("the thread returns")
            })
        }),
    ];
    let mut sweep = StatusSweep {
        cases,
        ..StatusSweep::default()
    };
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut sweep).cast(),
        drive: Some(sweep_drive),
        release: None,
    };
    unsafe {
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
        step(player);
    }
    // The writer ended with its turn.
    let stale = case(
        "a writer whose turn has ended",
        whole,
        apply(next_box(), root()),
    );
    let writer = sweep.writer.expect("the driver ran") as *mut NuxSceneWriter;
    sweep.answers.push(status_answer(&stale, writer));
    unsafe {
        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(crate::nux_player_free(player), NuxStatus::Ok);
        assert_eq!(crate::nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(crate::nux_file_free(file), NuxStatus::Ok);
    }

    let wanted = [
        ("a batch that applies", NuxStatus::Ok, whole),
        (
            "a batch that applies, to an outcome of its first size",
            NuxStatus::Ok,
            first_size,
        ),
        (
            "a batch the engine refuses",
            NuxStatus::InvalidArgument,
            whole,
        ),
        ("a malformed buffer", NuxStatus::InvalidArgument, whole),
        (
            "a buffer of another schema",
            NuxStatus::InvalidArgument,
            whole,
        ),
        (
            "a target of an unknown object kind",
            NuxStatus::InvalidArgument,
            whole,
        ),
        (
            "a target path that leads nowhere",
            NuxStatus::NotFound,
            whole,
        ),
        ("list rows named with no path", NuxStatus::NotFound, whole),
        ("a NULL writer", NuxStatus::NullArgument, whole),
        ("a NULL target", NuxStatus::NullArgument, whole),
        (
            "a target with a NULL path and a length",
            NuxStatus::NullArgument,
            whole,
        ),
        (
            "a target row key with NULL bytes and a length",
            NuxStatus::NullArgument,
            whole,
        ),
        (
            "NULL commands with a length",
            NuxStatus::NullArgument,
            whole,
        ),
        ("an outcome too small", NuxStatus::InvalidStructSize, 8),
        (
            "a target of a size no header gave",
            NuxStatus::InvalidStructSize,
            whole,
        ),
        (
            "a writer called from another thread",
            NuxStatus::WrongThread,
            whole,
        ),
        (
            "a writer whose turn has ended",
            NuxStatus::HandleMismatch,
            whole,
        ),
    ];
    // Written or not, `struct_size` reads what the caller stated, since no
    // caller here states more than this runtime's size.
    assert_eq!(
        sweep
            .answers
            .iter()
            .map(|answer| (answer.name, answer.status, answer.struct_size))
            .collect::<Vec<_>>(),
        wanted,
        "{:#?}",
        sweep.answers
    );
    for answer in &sweep.answers {
        let writes = matches!(
            answer.status,
            NuxStatus::Ok | NuxStatus::InvalidArgument | NuxStatus::NotFound
        );
        assert_eq!(answer.written, writes, "{answer:?}");
    }
    let unknown = sweep
        .answers
        .iter()
        .find(|answer| answer.name == "a target of an unknown object kind")
        .expect("answered");
    assert_eq!(
        unknown.refusal,
        Some(NUX_SCENE_COMMAND_REFUSAL_TARGET),
        "{unknown:?}"
    );
    assert!(unknown.reason.contains("UnknownObjectKind"), "{unknown:?}");
}

/// Follow motions (`Part::Follow`, `PlayFollow` tag 7, `BindSource` tag 8,
/// `End`) and their refusals (codes 79..=86) work through
/// `nux_scene_writer_apply_commands` and match the in-process values route.
#[test]
fn a_follow_batch_through_the_c_function_equals_the_batch_as_values() {
    use nuxie_runtime::occurrence_fixture::page;
    assert_eq!(NUX_SCENE_COMMAND_TAG_PLAY_FOLLOW, 7);
    assert_eq!(NUX_SCENE_COMMAND_TAG_BIND_SOURCE, 8);
    let first_card = ObjectRef::Loaded(u32::try_from(page::FIRST).unwrap());
    let below = ObjectRef::Loaded(u32::try_from(page::BELOW).unwrap());

    let mut start = fade(1000, 0);
    start.extend([
        part(1020, "AnimationFollow"),
        set(
            1020,
            "AnimationFollow",
            "rangeStart",
            CommandValue::Number(0.0),
        ),
        set(
            1020,
            "AnimationFollow",
            "rangeEnd",
            CommandValue::Number(200.0),
        ),
        Command::PlayFollow {
            motion: 5001,
            definition: ObjectRef::Id(1000),
            targets: vec![Some(first_card)],
            source: None,
        },
    ]);
    let steps: Vec<Vec<Vec<Command>>> = vec![
        vec![start],
        vec![
            vec![Command::BindSource {
                motion: 5001,
                source: None,
            }],
            vec![Command::BindSource {
                motion: 5001,
                source: Some(below),
            }],
            vec![Command::BindSource {
                motion: 9999,
                source: None,
            }],
        ],
        vec![vec![Command::End { motion: 5001 }]],
    ];

    let by_bytes = Twin::new();
    let by_values = Twin::new();
    let mut driver = Driver::default();
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    let pending: Rc<RefCell<Vec<Vec<Command>>>> = Rc::default();
    let answers: Rc<RefCell<Vec<Result<nuxie::page_player::BatchApplied, CommandRefusal>>>> =
        Rc::default();
    let values_driver = ValuesDriver {
        pending: Rc::clone(&pending),
        answers: Rc::clone(&answers),
    };
    unsafe {
        assert_eq!(
            nux_player_driver_set(by_bytes.player, &table),
            NuxStatus::Ok
        );
        (*by_values.player)
            .page_player
            .set_driver(Some(Box::new(values_driver)))
            .expect("the values driver is set");
    }

    let mut seen_problems = Vec::new();
    for batches in steps {
        driver.calls = batches
            .iter()
            .map(|batch| Call::Apply {
                bytes: encode_commands(batch).expect("encodes"),
                path: Vec::new(),
            })
            .collect();
        *pending.borrow_mut() = batches;
        let (b_ended, b_draw) = by_bytes.step(0.0);
        let (v_ended, v_draw) = by_values.step(0.0);
        assert!(b_ended.is_empty() && v_ended.is_empty());
        assert_eq!(b_draw, v_draw);
        let b_out: Vec<Answer> = driver.read.drain(..).map(|r| Answer::of(&r)).collect();
        let v_out: Vec<Answer> = answers
            .borrow_mut()
            .drain(..)
            .map(|a| Answer::in_process(&a))
            .collect();
        assert_eq!(b_out, v_out);
        for answer in &b_out {
            if answer.refusal != NUX_SCENE_COMMAND_REFUSAL_NONE {
                seen_problems.push(answer.problem);
            }
        }
    }
    assert_eq!(seen_problems, vec![85, 86]);
}

/// Animator commands (`Bind` tag 9, `Input` tag 10, `Fire` tag 11) and their
/// refusals work through `nux_scene_writer_apply_commands` and match the
/// in-process values route.
#[test]
fn an_animator_batch_through_the_c_function_equals_the_batch_as_values() {
    use nuxie_runtime::occurrence_fixture::page;
    assert_eq!(NUX_SCENE_COMMAND_TAG_BIND, 9);
    assert_eq!(NUX_SCENE_COMMAND_TAG_INPUT, 10);
    assert_eq!(NUX_SCENE_COMMAND_TAG_FIRE, 11);
    let first_card = ObjectRef::Loaded(u32::try_from(page::FIRST).unwrap());

    let mut start = fade(1000, 0);
    start.extend([
        part(2000, "StateMachine"),
        part(2001, "StateMachineBool"),
        part(2002, "StateMachineTrigger"),
        part(2003, "StateMachineLayer"),
        part(2004, "EntryState"),
        part(2005, "StateTransition"),
        set(
            2005,
            "StateTransition",
            "stateToId",
            CommandValue::Unsigned(1),
        ),
        part(2006, "AnimationState"),
        set(
            2006,
            "AnimationState",
            "animationId",
            CommandValue::Id(ObjectRef::Id(1000)),
        ),
        Command::Play {
            motion: 5001,
            definition: ObjectRef::Id(2000),
            targets: vec![None],
        },
    ]);
    let steps: Vec<Vec<Vec<Command>>> = vec![
        vec![start],
        vec![
            vec![
                Command::Bind {
                    motion: 5001,
                    slot: 0,
                    object: first_card,
                },
                Command::Input {
                    motion: 5001,
                    input: 2001,
                    value: CommandValue::Bool(true),
                },
                Command::Fire {
                    motion: 5001,
                    input: 2002,
                },
            ],
            vec![Command::Input {
                motion: 5001,
                input: 2001,
                value: CommandValue::Number(1.0),
            }],
            vec![Command::Fire {
                motion: 5001,
                input: 2000,
            }],
        ],
        vec![
            vec![Command::End { motion: 5001 }],
            vec![Command::Fire {
                motion: 5001,
                input: 2002,
            }],
        ],
    ];

    let by_bytes = Twin::new();
    let by_values = Twin::new();
    let mut driver = Driver::default();
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    let pending: Rc<RefCell<Vec<Vec<Command>>>> = Rc::default();
    let answers: Rc<RefCell<Vec<Result<nuxie::page_player::BatchApplied, CommandRefusal>>>> =
        Rc::default();
    let values_driver = ValuesDriver {
        pending: Rc::clone(&pending),
        answers: Rc::clone(&answers),
    };
    unsafe {
        assert_eq!(
            nux_player_driver_set(by_bytes.player, &table),
            NuxStatus::Ok
        );
        (*by_values.player)
            .page_player
            .set_driver(Some(Box::new(values_driver)))
            .expect("the values driver is set");
    }

    let mut seen_problems = Vec::new();
    for batches in steps {
        driver.calls = batches
            .iter()
            .map(|batch| Call::Apply {
                bytes: encode_commands(batch).expect("encodes"),
                path: Vec::new(),
            })
            .collect();
        *pending.borrow_mut() = batches;
        let (b_ended, b_draw) = by_bytes.step(1.0 / 60.0);
        let (v_ended, v_draw) = by_values.step(1.0 / 60.0);
        assert!(b_ended.is_empty() && v_ended.is_empty());
        assert_eq!(b_draw, v_draw);
        let b_out: Vec<Answer> = driver.read.drain(..).map(|r| Answer::of(&r)).collect();
        let v_out: Vec<Answer> = answers
            .borrow_mut()
            .drain(..)
            .map(|a| Answer::in_process(&a))
            .collect();
        assert_eq!(b_out, v_out);
        for answer in &b_out {
            if answer.refusal != NUX_SCENE_COMMAND_REFUSAL_NONE {
                seen_problems.push(answer.problem);
            }
        }
    }
    assert_eq!(seen_problems, vec![76, 75, 74]);
}

/// Creating a `DragSource` by command buffer, dragging its box past 64 points,
/// and lifting reports the swipe through `NuxPlayerStepInfo::swipe_count` and
/// `nux_player_step_result_swipe`, and enforces CAPI argument checks.
#[test]
fn a_drag_source_swipe_reports_through_nux_player_step_result_swipe() {
    use crate::{
        NUX_PLAYER_POINTER_KIND_DOWN, NUX_PLAYER_POINTER_KIND_MOVE, NUX_PLAYER_POINTER_KIND_UP,
        NUX_PLAYER_SWIPE_DIRECTION_RIGHT, NuxPlayerPointerEvent, NuxPlayerStep, NuxPlayerStepInfo,
        NuxPlayerSwipe, nux_artboard_instance_free, nux_artboard_instance_new, nux_file_free,
        nux_file_import, nux_player_free, nux_player_new_default, nux_player_step,
        nux_player_step_result_free, nux_player_step_result_info, nux_player_step_result_swipe,
    };
    use nuxie_runtime::occurrence_fixture::{PageMachine, two_uses_fixture};

    let bytes = two_uses_fixture(PageMachine::OneLayer);
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_import(
                bytes.as_ptr(),
                bytes.len(),
                &crate::NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
    }

    let mut driver = Driver::default();
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    unsafe {
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
    }

    let create_batch = vec![
        Command::Create {
            id: 500,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 501,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(500)),
            after: None,
        },
        set(
            500,
            "LayoutComponent",
            "styleId",
            CommandValue::Id(ObjectRef::Id(501)),
        ),
        Command::Create {
            id: 502,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(500)),
            after: Some(ObjectRef::Id(501)),
        },
        set(
            502,
            "LayoutCssStyle",
            "flexShrink",
            CommandValue::Number(0.0),
        ),
        set(
            502,
            "LayoutCssStyle",
            "widthKind",
            CommandValue::Unsigned(1),
        ),
        set(502, "LayoutCssStyle", "width", CommandValue::Number(120.0)),
        set(
            502,
            "LayoutCssStyle",
            "heightKind",
            CommandValue::Unsigned(1),
        ),
        set(502, "LayoutCssStyle", "height", CommandValue::Number(120.0)),
        Command::Create {
            id: 503,
            kind: kind("DragSource"),
            parent: Some(ObjectRef::Id(500)),
            after: Some(ObjectRef::Id(502)),
        },
        set(503, "DragSource", "axis", CommandValue::Unsigned(1)),
        set(503, "DragSource", "armedPositive", CommandValue::Bool(true)),
        set(503, "DragSource", "travel", CommandValue::Number(100.0)),
    ];
    driver.calls = vec![Call::Apply {
        bytes: encode_commands(&create_batch).expect("encodes drag create"),
        path: Vec::new(),
    }];
    unsafe {
        step(player);
    }
    assert_eq!(driver.read.len(), 1);
    assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

    // Drag right by 80 points and lift in one C player step.
    let pointers = [
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_DOWN,
            x: 20.0,
            y: 20.0,
            pointer_id: 7,
            timestamp_seconds: 0.0,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_MOVE,
            x: 100.0,
            y: 20.0,
            pointer_id: 7,
            timestamp_seconds: 0.05,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_UP,
            x: 100.0,
            y: 20.0,
            pointer_id: 7,
            timestamp_seconds: 0.1,
        },
    ];
    let step_input = NuxPlayerStep {
        struct_size: size_of_u32::<NuxPlayerStep>(),
        elapsed_seconds: 0.016,
        pointers: pointers.as_ptr(),
        pointer_count: pointers.len(),
        ..NuxPlayerStep::default()
    };
    let mut result = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_player_step(player, &step_input, &mut result),
            NuxStatus::Ok
        );
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(
            nux_player_step_result_info(result, &mut info),
            NuxStatus::Ok
        );
        assert_eq!(info.swipe_count, 1);

        let mut swipe = NuxPlayerSwipe {
            struct_size: size_of_u32::<NuxPlayerSwipe>(),
            direction: u32::MAX,
            object: NuxSceneCommandObject {
                kind: 0,
                reserved: 0,
                value: 0,
            },
            path: std::ptr::null(),
            path_len: usize::MAX,
            row_keys: std::ptr::null(),
            row_key_count: usize::MAX,
        };
        assert_eq!(
            nux_player_step_result_swipe(result, 0, &mut swipe),
            NuxStatus::Ok
        );
        assert_eq!(swipe.direction, NUX_PLAYER_SWIPE_DIRECTION_RIGHT);
        assert_eq!(swipe.object.kind, NUX_SCENE_COMMAND_OBJECT_ID);
        assert_eq!(swipe.object.value, 500);
        assert!(swipe.path.is_null());
        assert_eq!(swipe.path_len, 0);
        assert!(swipe.row_keys.is_null());
        assert_eq!(swipe.row_key_count, 0);

        // Older caller whose NuxPlayerSwipe ends at `object` (24 bytes) still works.
        #[repr(C)]
        struct OldSwipe {
            struct_size: u32,
            direction: u32,
            object: NuxSceneCommandObject,
        }
        let mut old_swipe = OldSwipe {
            struct_size: size_of_u32::<OldSwipe>(),
            direction: u32::MAX,
            object: NuxSceneCommandObject {
                kind: 0,
                reserved: 0,
                value: 0,
            },
        };
        assert_eq!(
            nux_player_step_result_swipe(result, 0, (&raw mut old_swipe).cast::<NuxPlayerSwipe>()),
            NuxStatus::Ok
        );
        assert_eq!(old_swipe.struct_size, size_of_u32::<OldSwipe>());
        assert_eq!(old_swipe.direction, NUX_PLAYER_SWIPE_DIRECTION_RIGHT);
        assert_eq!(old_swipe.object.kind, NUX_SCENE_COMMAND_OBJECT_ID);
        assert_eq!(old_swipe.object.value, 500);

        // Out-of-bounds index -> NotFound; null output -> NullArgument; short struct_size -> InvalidStructSize.
        assert_eq!(
            nux_player_step_result_swipe(result, 1, &mut swipe),
            NuxStatus::NotFound
        );
        assert_eq!(
            nux_player_step_result_swipe(result, 0, std::ptr::null_mut()),
            NuxStatus::NullArgument
        );
        swipe.struct_size = 4;
        assert_eq!(
            nux_player_step_result_swipe(result, 0, &mut swipe),
            NuxStatus::InvalidStructSize
        );
        nux_player_step_result_free(result);
        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// A swipe inside a nested artboard instance reports its `path` through
/// `NuxPlayerSwipe`, and a swipe inside a keyed list row reports both `path`
/// and `row_keys` (borrowing the step result cleanly).
#[test]
fn a_nested_and_list_row_swipe_reports_path_and_row_keys_through_capi() {
    use crate::{
        NUX_PLAYER_POINTER_KIND_DOWN, NUX_PLAYER_POINTER_KIND_MOVE, NUX_PLAYER_POINTER_KIND_UP,
        NUX_PLAYER_SWIPE_DIRECTION_RIGHT, NuxPlayerPointerEvent, NuxPlayerStep, NuxPlayerStepInfo,
        NuxPlayerSwipe, NuxScenePathSegment, NuxSceneRowKey, nux_artboard_instance_free,
        nux_artboard_instance_new, nux_file_free, nux_file_import, nux_player_free,
        nux_player_new_default, nux_player_step, nux_player_step_result_free,
        nux_player_step_result_info, nux_player_step_result_swipe,
    };
    use nuxie_runtime::keyed_rows_fixture::{Cards, keyed_plans_fixture, page as keyed_page};

    let bytes = keyed_plans_fixture(Cards::Keyed);
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_import(
                bytes.as_ptr(),
                bytes.len(),
                &crate::NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
    }

    // In keyed_plans_fixture: 0=Backboard, 1=FontAsset, 2=FileAssetContents, 3=Plans Artboard.
    let page_global_id: u32 = 3;

    struct MountAndAttach {
        done: bool,
        page_global_id: u32,
    }
    unsafe extern "C" fn drive_mount(
        context: *mut std::ffi::c_void,
        _round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        let state = unsafe { &mut *context.cast::<MountAndAttach>() };
        if state.done {
            return NuxStatus::Ok;
        }
        state.done = true;
        let list = NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: keyed_page::CARDS,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            created_id: 0,
            object_kind: 0,
        };
        let key = b"row-b";
        let key_view = crate::NuxByteView {
            data: key.as_ptr(),
            len: key.len(),
        };
        let mut mounted = false;
        let status =
            unsafe { crate::nux_scene_writer_mount_row(writer, &list, key_view, &mut mounted) };
        if status != NuxStatus::Ok {
            return status;
        }
        let batch = vec![
            Command::Create {
                id: 900,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 901,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(900)),
                after: None,
            },
            set(
                900,
                "LayoutComponent",
                "styleId",
                CommandValue::Id(ObjectRef::Id(901)),
            ),
            Command::Create {
                id: 902,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(900)),
                after: Some(ObjectRef::Id(901)),
            },
            set(
                902,
                "LayoutCssStyle",
                "flexShrink",
                CommandValue::Number(0.0),
            ),
            set(
                902,
                "LayoutCssStyle",
                "widthKind",
                CommandValue::Unsigned(1),
            ),
            set(902, "LayoutCssStyle", "width", CommandValue::Number(120.0)),
            set(
                902,
                "LayoutCssStyle",
                "heightKind",
                CommandValue::Unsigned(1),
            ),
            set(902, "LayoutCssStyle", "height", CommandValue::Number(40.0)),
            Command::Create {
                id: 903,
                kind: kind("DragSource"),
                parent: Some(ObjectRef::Id(900)),
                after: Some(ObjectRef::Id(902)),
            },
            set(903, "DragSource", "axis", CommandValue::Unsigned(1)),
            set(903, "DragSource", "armedPositive", CommandValue::Bool(true)),
            set(903, "DragSource", "travel", CommandValue::Number(100.0)),
        ];
        let encoded = encode_commands(&batch).expect("encode batch");
        let path = [NuxScenePathSegment {
            artboard_global_id: state.page_global_id,
            local_id: keyed_page::CARDS,
        }];
        let row_keys = [NuxSceneRowKey {
            artboard_global_id: state.page_global_id,
            host_local_id: keyed_page::CARDS,
            key: key_view,
        }];
        let target = NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: 0,
            path: path.as_ptr(),
            path_len: path.len(),
            row_keys: row_keys.as_ptr(),
            row_key_count: row_keys.len(),
            created_id: 0,
            object_kind: 0,
        };
        let mut outcome = empty_outcome();
        unsafe {
            nux_scene_writer_apply_commands(
                writer,
                &target,
                encoded.as_ptr(),
                encoded.len(),
                &mut outcome,
            )
        }
    }

    let mut state = MountAndAttach {
        done: false,
        page_global_id,
    };
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut state).cast(),
        drive: Some(drive_mount),
        release: None,
    };
    unsafe {
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
        step(player);
        step(player);
    }

    // Locate the created box (id 900) inside row "row-b" in page coordinates.
    let (cx, cy) = {
        use nuxie_runtime::source::artboard_component_list::ArtboardComponentList;
        let inst = unsafe { &*instance };
        let board = inst.occurrence.instance.borrow();
        let path = vec![nuxie_runtime::RuntimeGeometryHitPathSegment {
            artboard_global_id: page_global_id,
            local_id: keyed_page::CARDS,
        }];
        let rows = vec![nuxie_runtime::RuntimeListRowKey {
            artboard_global_id: page_global_id,
            host_local_id: keyed_page::CARDS,
            key: b"row-b".as_slice().into(),
        }];
        let box_handle = nuxie_runtime::page_player::scene_object_handle(
            &board,
            &nuxie_runtime::page_player::SceneObject::created(path, rows, 900),
        )
        .expect("box 900 in row-b");
        let box_bounds = box_handle
            .with(|o| o.as_layout_component().expect("layout").layout_bounds())
            .expect("bounds");
        let local_center = nuxie_runtime::source::math::vec2d::Vec2D::new(
            (box_bounds.left() + box_bounds.right()) * 0.5,
            (box_bounds.top() + box_bounds.bottom()) * 0.5,
        );
        let list = board
            .native_handle()
            .with_artboard(|ab| ab.objects()[keyed_page::CARDS].clone().unwrap());
        let wt = list
            .with_downcast::<ArtboardComponentList, _>(|list| {
                let row_ab = list.artboard_instance(0).expect("row 0");
                list.world_transform_for_artboard(&row_ab)
            })
            .expect("list");
        let p = wt * local_center;
        (p.x, p.y)
    };

    let pointers = [
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_DOWN,
            x: cx,
            y: cy,
            pointer_id: 3,
            timestamp_seconds: 0.0,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_MOVE,
            x: cx + 80.0,
            y: cy,
            pointer_id: 3,
            timestamp_seconds: 0.05,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_UP,
            x: cx + 80.0,
            y: cy,
            pointer_id: 3,
            timestamp_seconds: 0.1,
        },
    ];
    let step_input = NuxPlayerStep {
        struct_size: size_of_u32::<NuxPlayerStep>(),
        elapsed_seconds: 0.016,
        pointers: pointers.as_ptr(),
        pointer_count: pointers.len(),
        ..NuxPlayerStep::default()
    };
    let mut result = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_player_step(player, &step_input, &mut result),
            NuxStatus::Ok
        );
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(
            nux_player_step_result_info(result, &mut info),
            NuxStatus::Ok
        );
        assert_eq!(info.swipe_count, 1);

        let mut swipe = NuxPlayerSwipe {
            struct_size: size_of_u32::<NuxPlayerSwipe>(),
            direction: u32::MAX,
            object: NuxSceneCommandObject {
                kind: 0,
                reserved: 0,
                value: 0,
            },
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
        };
        assert_eq!(
            nux_player_step_result_swipe(result, 0, &mut swipe),
            NuxStatus::Ok
        );
        assert_eq!(swipe.direction, NUX_PLAYER_SWIPE_DIRECTION_RIGHT);
        assert_eq!(swipe.object.kind, NUX_SCENE_COMMAND_OBJECT_ID);
        assert_eq!(swipe.object.value, 900);
        assert_eq!(swipe.path_len, 1);
        assert!(!swipe.path.is_null());
        let seg = *swipe.path;
        assert_eq!(seg.artboard_global_id, page_global_id);
        assert_eq!(seg.local_id, keyed_page::CARDS);
        assert_eq!(swipe.row_key_count, 1);
        assert!(!swipe.row_keys.is_null());
        let rk = *swipe.row_keys;
        assert_eq!(rk.artboard_global_id, page_global_id);
        assert_eq!(rk.host_local_id, keyed_page::CARDS);
        let key_bytes = std::slice::from_raw_parts(rk.key.data, rk.key.len);
        assert_eq!(key_bytes, b"row-b");

        nux_player_step_result_free(result);
        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// `nux_player_set_drag_start_distance` defaults to 4 points, accepts a
/// host-configured distance such as 10 points (9.9 stays a tap, 10.1 starts
/// the drag), and refuses negative or non-finite values while keeping the
/// previous value.
#[test]
fn nux_player_set_drag_start_distance_controls_threshold_and_refuses_bad_input() {
    use crate::{
        NUX_PLAYER_POINTER_KIND_DOWN, NUX_PLAYER_POINTER_KIND_MOVE, NUX_PLAYER_POINTER_KIND_UP,
        NuxPlayerPointerEvent, NuxPlayerStep, NuxPlayerStepInfo, nux_artboard_instance_free,
        nux_artboard_instance_new, nux_file_free, nux_file_import, nux_player_free,
        nux_player_new_default, nux_player_new_static, nux_player_set_drag_start_distance,
        nux_player_step, nux_player_step_result_free, nux_player_step_result_info,
    };
    use nuxie_runtime::occurrence_fixture::{PageMachine, two_uses_fixture};

    let bytes = two_uses_fixture(PageMachine::OneLayer);
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_import(
                bytes.as_ptr(),
                bytes.len(),
                &crate::NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
    }

    let mut driver = Driver::default();
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    unsafe {
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
    }

    let create_batch = vec![
        Command::Create {
            id: 500,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 501,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(500)),
            after: None,
        },
        set(
            500,
            "LayoutComponent",
            "styleId",
            CommandValue::Id(ObjectRef::Id(501)),
        ),
        Command::Create {
            id: 502,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(500)),
            after: Some(ObjectRef::Id(501)),
        },
        set(
            502,
            "LayoutCssStyle",
            "flexShrink",
            CommandValue::Number(0.0),
        ),
        set(
            502,
            "LayoutCssStyle",
            "widthKind",
            CommandValue::Unsigned(1),
        ),
        set(502, "LayoutCssStyle", "width", CommandValue::Number(120.0)),
        set(
            502,
            "LayoutCssStyle",
            "heightKind",
            CommandValue::Unsigned(1),
        ),
        set(502, "LayoutCssStyle", "height", CommandValue::Number(120.0)),
        set(
            502,
            "LayoutCssStyle",
            "pressable",
            CommandValue::Unsigned(1),
        ),
        Command::Create {
            id: 503,
            kind: kind("DragSource"),
            parent: Some(ObjectRef::Id(500)),
            after: Some(ObjectRef::Id(502)),
        },
        set(503, "DragSource", "axis", CommandValue::Unsigned(1)),
        set(503, "DragSource", "armedPositive", CommandValue::Bool(true)),
        set(503, "DragSource", "armedNegative", CommandValue::Bool(true)),
    ];
    driver.calls = vec![Call::Apply {
        bytes: encode_commands(&create_batch).expect("encodes pressable drag create"),
        path: Vec::new(),
    }];
    unsafe {
        step(player);
    }
    assert_eq!(driver.read.len(), 1);
    assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

    let run_gesture = |pointer_id: i32, dx: f32| -> (usize, usize) {
        let pointers = [
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_DOWN,
                x: 20.0,
                y: 20.0,
                pointer_id,
                timestamp_seconds: 0.0,
            },
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_MOVE,
                x: 20.0 + dx,
                y: 20.0,
                pointer_id,
                timestamp_seconds: 0.05,
            },
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_UP,
                x: 20.0 + dx,
                y: 20.0,
                pointer_id,
                timestamp_seconds: 0.1,
            },
        ];
        let step_input = NuxPlayerStep {
            struct_size: size_of_u32::<NuxPlayerStep>(),
            elapsed_seconds: 0.016,
            pointers: pointers.as_ptr(),
            pointer_count: pointers.len(),
            ..NuxPlayerStep::default()
        };
        let mut result = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                nux_player_step(player, &step_input, &mut result),
                NuxStatus::Ok
            );
            let mut info = NuxPlayerStepInfo::default();
            assert_eq!(
                nux_player_step_result_info(result, &mut info),
                NuxStatus::Ok
            );
            let counts = (info.taken_pointer_count, info.press_count);
            nux_player_step_result_free(result);
            counts
        }
    };

    // Default 4 points: 3.9 stays a tap, 4.1 starts drag.
    assert_eq!(run_gesture(1, 3.9), (0, 1));
    assert_eq!(run_gesture(2, 4.1), (1, 0));

    // Set distance to 10 points; refuse bad inputs and verify 10 points is kept.
    unsafe {
        assert_eq!(
            nux_player_set_drag_start_distance(std::ptr::null_mut(), 10.0),
            NuxStatus::NullArgument
        );
        assert_eq!(
            nux_player_set_drag_start_distance(player, 10.0),
            NuxStatus::Ok
        );
        for bad in [-0.1f32, -10.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                nux_player_set_drag_start_distance(player, bad),
                NuxStatus::InvalidArgument
            );
        }
    }

    // 9.9 stays a tap, 10.1 starts drag.
    assert_eq!(run_gesture(3, 9.9), (0, 1));
    assert_eq!(run_gesture(4, 10.1), (1, 0));

    // Static player also accepts the setter.
    unsafe {
        let mut static_instance = std::ptr::null_mut();
        let mut static_player = std::ptr::null_mut();
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut static_instance),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_new_static(static_instance, &mut static_player),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_set_drag_start_distance(static_player, 10.0),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_free(static_player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(static_instance), NuxStatus::Ok);

        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// Stage 8 `Command::Sleep` (tag 12) and its refusals (`SleepNotLayoutBox` 91,
/// `SleepRoot` 92) work through `nux_scene_writer_apply_commands` and match the
/// in-process values route frame for frame.
#[test]
fn a_sleep_batch_through_the_c_function_equals_the_batch_as_values() {
    assert_eq!(NUX_SCENE_COMMAND_TAG_SLEEP, 12);
    let box_id = ObjectRef::Id(4000);

    let mut start = vec![
        Command::Create {
            id: 4000,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 4001,
            kind: kind("LayoutComponentStyle"),
            parent: Some(box_id),
            after: None,
        },
        Command::Set {
            object: box_id,
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(4001)),
        },
    ];
    start.extend(fade(4500, 0));
    start.push(Command::Play {
        motion: 5001,
        definition: ObjectRef::Id(4500),
        targets: vec![Some(box_id)],
    });
    let steps: Vec<Vec<Vec<Command>>> = vec![
        vec![start],
        vec![
            vec![Command::Sleep {
                ids: vec![box_id, ObjectRef::Id(5001)],
                asleep: true,
            }],
            vec![Command::Sleep {
                ids: vec![ObjectRef::Id(4500)],
                asleep: true,
            }],
            vec![Command::Sleep {
                ids: vec![ObjectRef::Loaded(0)],
                asleep: true,
            }],
        ],
        vec![vec![Command::Sleep {
            ids: vec![box_id, ObjectRef::Id(5001)],
            asleep: false,
        }]],
    ];

    let by_bytes = Twin::new();
    let by_values = Twin::new();
    let mut driver = Driver::default();
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    let pending: Rc<RefCell<Vec<Vec<Command>>>> = Rc::default();
    let answers: Rc<RefCell<Vec<Result<nuxie::page_player::BatchApplied, CommandRefusal>>>> =
        Rc::default();
    let values_driver = ValuesDriver {
        pending: Rc::clone(&pending),
        answers: Rc::clone(&answers),
    };
    unsafe {
        assert_eq!(
            nux_player_driver_set(by_bytes.player, &table),
            NuxStatus::Ok
        );
        (*by_values.player)
            .page_player
            .set_driver(Some(Box::new(values_driver)))
            .expect("the values driver is set");
    }

    let mut seen_problems = Vec::new();
    for batches in steps {
        driver.calls = batches
            .iter()
            .map(|batch| Call::Apply {
                bytes: encode_commands(batch).expect("encodes"),
                path: Vec::new(),
            })
            .collect();
        *pending.borrow_mut() = batches;
        let (b_ended, b_draw) = by_bytes.step(0.25);
        let (v_ended, v_draw) = by_values.step(0.25);
        assert_eq!(b_ended, v_ended);
        assert_eq!(b_draw, v_draw);
        let b_out: Vec<Answer> = driver.read.drain(..).map(|r| Answer::of(&r)).collect();
        let v_out: Vec<Answer> = answers
            .borrow_mut()
            .drain(..)
            .map(|a| Answer::in_process(&a))
            .collect();
        assert_eq!(b_out, v_out);
        for answer in &b_out {
            if answer.refusal != NUX_SCENE_COMMAND_REFUSAL_NONE {
                seen_problems.push(answer.problem);
            }
        }
    }
    assert_eq!(seen_problems, vec![91, 92]);
}

/// Stage 4d C API contract: a mounted keyed list row playing a command
/// `LinearAnimation` (with a `KeyFrameCallback` cue `Event`) and a command
/// `StateMachine` animator (with `StateMachineFireEvent`) delivers the cue
/// event, state-enter event, and `motion_ended` through `NuxPlayerDriverReport`
/// with `has_motion_ended`, `motion_ended`, `path`, and `row_keys` populated.
#[test]
fn driver_report_projects_mounted_row_motion_ended_and_command_events() {
    use crate::{
        NuxByteView, NuxPlayerDriver, NuxPlayerDriverReport, NuxPlayerDriverRound, NuxPlayerStep,
        NuxSceneObject, NuxScenePathSegment, NuxSceneRowKey, NuxSceneWriter,
        nux_artboard_instance_free, nux_artboard_instance_new, nux_file_free, nux_file_import,
        nux_player_driver_clear, nux_player_driver_set, nux_player_free, nux_player_new_static,
        nux_player_step, nux_player_step_result_free, nux_scene_writer_apply_commands,
        nux_scene_writer_mount_row,
    };
    use nuxie_runtime::keyed_rows_fixture::{Cards, keyed_plans_fixture, page as keyed_page};

    #[derive(Default)]
    struct CapiMotionDriver {
        mounted: bool,
        reports: Vec<(Option<String>, bool, u64, usize, Vec<u8>)>,
    }

    unsafe extern "C" fn drive(
        context: *mut std::ffi::c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        let state = unsafe { &mut *context.cast::<CapiMotionDriver>() };
        let round = unsafe { &*round };
        for index in 0..round.report_count {
            let report = unsafe {
                &*(round
                    .reports
                    .cast::<u8>()
                    .add(index * round.report_stride)
                    .cast::<NuxPlayerDriverReport>())
            };
            assert!(
                usize::try_from(report.struct_size).unwrap_or(0)
                    >= crate::NUX_PLAYER_DRIVER_REPORT_MOTION_ENDED_SIZE
            );
            let name = (!report.name.data.is_null() && report.name.len > 0).then(|| {
                let bytes = unsafe {
                    std::slice::from_raw_parts(report.name.data.cast::<u8>(), report.name.len)
                };
                String::from_utf8_lossy(bytes).into_owned()
            });
            let row_key = if report.row_key_count > 0 && !report.row_keys.is_null() {
                let first = unsafe { &*report.row_keys };
                unsafe { std::slice::from_raw_parts(first.key.data, first.key.len) }.to_vec()
            } else {
                Vec::new()
            };
            state.reports.push((
                name,
                report.has_motion_ended,
                report.motion_ended,
                report.path_len,
                row_key,
            ));
        }
        if state.mounted {
            return NuxStatus::Ok;
        }
        state.mounted = true;

        let list = NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: keyed_page::CARDS,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            created_id: 0,
            object_kind: 0,
        };
        let row_key = b"capi-row";
        let key_view = NuxByteView {
            data: row_key.as_ptr(),
            len: row_key.len(),
        };
        let mut changed = false;
        let status = unsafe { nux_scene_writer_mount_row(writer, &list, key_view, &mut changed) };
        if status != NuxStatus::Ok {
            return status;
        }
        // In keyed_plans_fixture: 0=Backboard, 1=FontAsset, 2=FileAssetContents, 3=Plans Artboard.
        let page_global_id: u32 = 3;
        let path = [NuxScenePathSegment {
            artboard_global_id: page_global_id,
            local_id: keyed_page::CARDS,
        }];
        let row_keys = [NuxSceneRowKey {
            artboard_global_id: page_global_id,
            host_local_id: keyed_page::CARDS,
            key: key_view,
        }];
        let row_target = NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: 0,
            path: path.as_ptr(),
            path_len: path.len(),
            row_keys: row_keys.as_ptr(),
            row_key_count: row_keys.len(),
            created_id: 0,
            object_kind: 0,
        };
        let part = |id, name| Command::Create {
            id,
            kind: kind(name),
            parent: None,
            after: None,
        };
        let set = |id, owner, prop, value| Command::Set {
            object: ObjectRef::Id(id),
            property: key(owner, prop),
            value,
        };
        let batch = vec![
            Command::Create {
                id: 100,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 101,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(100)),
                after: None,
            },
            set(
                100,
                "LayoutComponent",
                "styleId",
                CommandValue::Id(ObjectRef::Id(101)),
            ),
            part(200, "Event"),
            set(
                200,
                "Component",
                "name",
                CommandValue::Text("capi.cue".into()),
            ),
            part(201, "Event"),
            set(
                201,
                "Component",
                "name",
                CommandValue::Text("capi.state".into()),
            ),
            // Linear animation 300: 0.3s (18 frames @ 60fps), cue at frame 6 (0.1s)
            part(300, "LinearAnimation"),
            set(300, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
            set(
                300,
                "LinearAnimation",
                "duration",
                CommandValue::Unsigned(18),
            ),
            part(301, "KeyedObject"),
            set(301, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
            part(302, "KeyedProperty"),
            set(
                302,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(u32::from(key("WorldTransformComponent", "opacity"))),
            ),
            part(303, "KeyFrameDouble"),
            set(303, "KeyFrame", "frame", CommandValue::Unsigned(0)),
            set(303, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
            part(304, "KeyFrameDouble"),
            set(304, "KeyFrame", "frame", CommandValue::Unsigned(18)),
            set(304, "KeyFrameDouble", "value", CommandValue::Number(0.0)),
            part(305, "KeyedObject"),
            set(305, "KeyedObject", "objectId", CommandValue::Unsigned(1)),
            part(306, "KeyedProperty"),
            set(
                306,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(u32::from(key("Event", "trigger"))),
            ),
            part(307, "KeyFrameCallback"),
            set(307, "KeyFrame", "frame", CommandValue::Unsigned(6)),
            // Animator 400: Entry -> State(anim 310) firing "capi.state"
            part(310, "LinearAnimation"),
            set(310, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
            set(
                310,
                "LinearAnimation",
                "duration",
                CommandValue::Unsigned(6),
            ),
            part(400, "StateMachine"),
            part(401, "StateMachineLayer"),
            part(402, "EntryState"),
            part(403, "StateTransition"),
            set(
                403,
                "StateTransition",
                "stateToId",
                CommandValue::Unsigned(1),
            ),
            part(404, "AnimationState"),
            set(
                404,
                "AnimationState",
                "animationId",
                CommandValue::Id(ObjectRef::Id(310)),
            ),
            part(405, "StateMachineFireEvent"),
            set(
                405,
                "StateMachineFireEvent",
                "eventId",
                CommandValue::Id(ObjectRef::Id(201)),
            ),
            Command::Play {
                motion: 5001,
                definition: ObjectRef::Id(300),
                targets: vec![Some(ObjectRef::Id(100)), Some(ObjectRef::Id(200))],
            },
            Command::Play {
                motion: 5002,
                definition: ObjectRef::Id(400),
                targets: Vec::new(),
            },
        ];
        let encoded = encode_commands(&batch).expect("encodes batch");
        let mut outcome = empty_outcome();
        let status = unsafe {
            nux_scene_writer_apply_commands(
                writer,
                &row_target,
                encoded.as_ptr(),
                encoded.len(),
                &mut outcome,
            )
        };
        if status != NuxStatus::Ok {
            return status;
        }
        assert_eq!(outcome.refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
        NuxStatus::Ok
    }

    let bytes = keyed_plans_fixture(Cards::Keyed);
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    let mut driver = CapiMotionDriver::default();
    let table = NuxPlayerDriver {
        struct_size: size_of_u32::<NuxPlayerDriver>(),
        context: (&raw mut driver).cast(),
        drive: Some(drive),
        release: None,
    };
    unsafe {
        assert_eq!(
            nux_file_import(
                bytes.as_ptr(),
                bytes.len(),
                &crate::NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
        for _ in 0..6 {
            let step = NuxPlayerStep {
                elapsed_seconds: 0.15,
                ..NuxPlayerStep::default()
            };
            let mut result = std::ptr::null_mut();
            assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
            assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
        }
        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }

    let key = b"capi-row".to_vec();
    assert!(
        driver
            .reports
            .contains(&(Some("capi.state".into()), false, 0, 1, key.clone())),
        "missing capi.state report: {:?}",
        driver.reports
    );
    assert!(
        driver
            .reports
            .contains(&(Some("capi.cue".into()), false, 0, 1, key.clone())),
        "missing capi.cue report: {:?}",
        driver.reports
    );
    assert!(
        driver.reports.contains(&(None, true, 5001, 1, key)),
        "missing mounted-row motion_ended report: {:?}",
        driver.reports
    );
}

#[test]
fn empty_file_capi_surface_registers_assets_builds_tree_handles_press_draws_and_visits_videos() {
    use crate::*;
    use nuxie::page_player::ObjectRef;

    fn prop(type_name: &str, name: &str) -> u16 {
        let def = nuxie_schema::definition_by_name(type_name)
            .unwrap_or_else(|| panic!("type {type_name}"));
        std::iter::once(def)
            .chain(
                def.ancestors
                    .iter()
                    .filter_map(|ancestor| nuxie_schema::definition_by_name(ancestor)),
            )
            .flat_map(|d| d.properties)
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("property {type_name}.{name}"))
            .key
            .int
    }

    unsafe extern "C" fn decode_stub_image(
        _user_data: *mut c_void,
        data: *const u8,
        len: usize,
        out_width: *mut u32,
        out_height: *mut u32,
    ) -> u64 {
        if data.is_null() || len < 4 {
            return 0;
        }
        unsafe {
            *out_width = 48;
            *out_height = 32;
        }
        77
    }

    unsafe extern "C" fn log_draw_image(
        user_data: *mut c_void,
        image: u64,
        _sampler: NuxImageSampler,
        _blend_mode: u8,
        _opacity: f32,
    ) {
        let log = unsafe { &*user_data.cast::<DrawLog>() };
        log.borrow_mut().push(format!("image({image})"));
    }

    unsafe extern "C" fn collect_videos(user_data: *mut c_void, info: *const NuxVideoInfo) {
        let seen = unsafe { &mut *user_data.cast::<Vec<(usize, String)>>() };
        let info = unsafe { &*info };
        let key = if info.source_key.data.is_null() || info.source_key.len == 0 {
            String::new()
        } else {
            let bytes = unsafe {
                std::slice::from_raw_parts(info.source_key.data.cast::<u8>(), info.source_key.len)
            };
            String::from_utf8_lossy(bytes).into_owned()
        };
        seen.push((info.component_id, key));
    }

    let font_bytes: &[u8] = include_bytes!("../../../fixtures/fonts/roboto-input.ttf");
    let log = Box::new(DrawLog::default());
    let callbacks = NuxRenderCallbacks {
        user_data: std::ptr::from_ref::<DrawLog>(&log).cast_mut().cast(),
        save: Some(log_save),
        restore: Some(log_restore),
        transform: Some(log_transform),
        modulate_opacity: Some(log_opacity),
        render_paint_color: Some(log_color),
        draw_path: Some(log_draw),
        decode_image: Some(decode_stub_image),
        draw_image: Some(log_draw_image),
        ..NuxRenderCallbacks::default()
    };

    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        // Invalid dimensions refused.
        assert_eq!(
            nux_file_new_empty(-1.0, 100.0, &callbacks, &mut file),
            NuxStatus::InvalidArgument
        );
        assert!(file.is_null());

        // Construct empty CSS-mode file with zero .riv bytes.
        assert_eq!(
            nux_file_new_empty(320.0, 200.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert!(!file.is_null());

        let mut board_count = 0;
        assert_eq!(
            nux_file_artboard_count(file, &mut board_count),
            NuxStatus::Ok
        );
        assert_eq!(board_count, 1);

        let mut sm_count = 0;
        assert_eq!(
            nux_file_artboard_state_machine_count(file, 0, &mut sm_count),
            NuxStatus::Ok
        );
        assert_eq!(sm_count, 1);

        // Register font, placeholder image, and video directly on NuxFile.
        assert_eq!(
            nux_file_register_font(
                file,
                NuxStringView::from_static("sans"),
                font_bytes.as_ptr(),
                font_bytes.len(),
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_file_register_image(
                file,
                NuxStringView::from_static("pic"),
                std::ptr::null(),
                0,
                48.0,
                32.0,
            ),
            NuxStatus::Ok
        );
        let mp4 = b"ftypmp42";
        assert_eq!(
            nux_file_register_video(
                file,
                NuxStringView::from_static("vid"),
                mp4.as_ptr(),
                mp4.len(),
                NuxStringView::from_static("cdn://vid.mp4"),
                NuxStringView::from_static("video/mp4"),
                120.0,
                80.0,
            ),
            NuxStatus::Ok
        );
        let mut asset_count = 0;
        assert_eq!(nux_file_asset_count(file, &mut asset_count), NuxStatus::Ok);
        assert_eq!(asset_count, 3);

        // Late-arriving image bytes update "pic" in place without adding a 4th asset.
        let fake_png = b"\x89PNG";
        assert_eq!(
            nux_file_register_image(
                file,
                NuxStringView::from_static("pic"),
                fake_png.as_ptr(),
                fake_png.len(),
                48.0,
                32.0,
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_file_asset_count(file, &mut asset_count), NuxStatus::Ok);
        assert_eq!(asset_count, 3);

        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
        assert_eq!(
            nux_player_layout_size_set(player, 320.0, 200.0),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);

        let build = vec![
            Command::Create {
                id: 10,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Create {
                id: 12,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: prop("LayoutCssStyle", "display"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: prop("LayoutCssStyle", "flexDirection"),
                value: CommandValue::Unsigned(2),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: prop("LayoutCssStyle", "width"),
                value: CommandValue::Number(320.0),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: prop("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: prop("LayoutCssStyle", "height"),
                value: CommandValue::Number(200.0),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: prop("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            // Pressable button with flightKey set via Command::Set
            Command::Create {
                id: 20,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Create {
                id: 21,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(20)),
                after: None,
            },
            Command::Create {
                id: 22,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(20)),
                after: Some(ObjectRef::Id(21)),
            },
            Command::Set {
                object: ObjectRef::Id(20),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(21)),
            },
            Command::Set {
                object: ObjectRef::Id(22),
                property: prop("LayoutCssStyle", "width"),
                value: CommandValue::Number(100.0),
            },
            Command::Set {
                object: ObjectRef::Id(22),
                property: prop("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(22),
                property: prop("LayoutCssStyle", "height"),
                value: CommandValue::Number(40.0),
            },
            Command::Set {
                object: ObjectRef::Id(22),
                property: prop("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(22),
                property: prop("LayoutCssStyle", "pressable"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(22),
                property: prop("LayoutCssStyle", "flightKey"),
                value: CommandValue::Unsigned(99),
            },
            Command::Create {
                id: 23,
                kind: kind("Fill"),
                parent: Some(ObjectRef::Id(20)),
                after: Some(ObjectRef::Id(22)),
            },
            Command::Create {
                id: 24,
                kind: kind("SolidColor"),
                parent: Some(ObjectRef::Id(23)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(24),
                property: prop("SolidColor", "colorValue"),
                value: CommandValue::Color(0xFFFF_0000),
            },
            // Image using registered "pic"
            Command::Create {
                id: 30,
                kind: kind("Image"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(20)),
            },
            Command::Set {
                object: ObjectRef::Id(30),
                property: prop("Image", "assetId"),
                value: CommandValue::Asset("pic".to_owned()),
            },
            // Video using registered "vid"
            Command::Create {
                id: 40,
                kind: kind("Video"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(30)),
            },
            Command::Set {
                object: ObjectRef::Id(40),
                property: prop("Video", "assetId"),
                value: CommandValue::Asset("vid".to_owned()),
            },
        ];

        let mut driver = Driver {
            calls: vec![Call::Apply {
                bytes: encode_commands(&build).expect("encode build"),
                path: Vec::new(),
            }],
            ..Driver::default()
        };
        let table = NuxPlayerDriver {
            struct_size: size_of_u32::<NuxPlayerDriver>(),
            context: (&raw mut driver).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);

        // Step 0: build tree & draw.
        let mut step_result = std::ptr::null_mut();
        assert_eq!(
            nux_player_step(player, &NuxPlayerStep::default(), &mut step_result),
            NuxStatus::Ok
        );
        nux_player_step_result_free(step_result);
        assert_eq!(driver.read.len(), 1);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        let ops = log.borrow();
        assert!(
            ops.iter().any(|op| op.starts_with("draw")),
            "expected button fill draw, got {:?}",
            *ops
        );
        assert!(
            ops.iter().any(|op| op == "image(77)"),
            "expected registered image draw, got {:?}",
            *ops
        );
        drop(ops);

        // Videos enumerated through nux_player_visit_videos.
        let mut videos: Vec<(usize, String)> = Vec::new();
        assert_eq!(
            nux_player_visit_videos(player, Some(collect_videos), (&raw mut videos).cast()),
            NuxStatus::Ok
        );
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].1, "cdn://vid.mp4");

        // Tap on the command-built pressable button (50, 20).
        let pointers = [
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_DOWN,
                x: 50.0,
                y: 20.0,
                pointer_id: 0,
                timestamp_seconds: 0.0,
            },
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_UP,
                x: 50.0,
                y: 20.0,
                pointer_id: 0,
                timestamp_seconds: 0.05,
            },
        ];
        let step_tap = NuxPlayerStep {
            pointers: pointers.as_ptr(),
            pointer_count: pointers.len(),
            ..NuxPlayerStep::default()
        };
        let mut tap_result = std::ptr::null_mut();
        assert_eq!(
            nux_player_step(player, &step_tap, &mut tap_result),
            NuxStatus::Ok
        );
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(
            nux_player_step_result_info(tap_result, &mut info),
            NuxStatus::Ok
        );
        assert!(
            info.press_count >= 1,
            "expected tap press on empty-surface button"
        );
        nux_player_step_result_free(tap_result);

        // Sleep the container row via command buffer -> video leaves nux_player_visit_videos.
        driver.calls = vec![Call::Apply {
            bytes: encode_commands(&[Command::Sleep {
                ids: vec![ObjectRef::Id(10)],
                asleep: true,
            }])
            .expect("encode sleep"),
            path: Vec::new(),
        }];
        let mut sleep_result = std::ptr::null_mut();
        assert_eq!(
            nux_player_step(player, &NuxPlayerStep::default(), &mut sleep_result),
            NuxStatus::Ok
        );
        nux_player_step_result_free(sleep_result);
        videos.clear();
        assert_eq!(
            nux_player_visit_videos(player, Some(collect_videos), (&raw mut videos).cast()),
            NuxStatus::Ok
        );
        assert!(
            videos.is_empty(),
            "sleeping container drops video from visitor"
        );

        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[test]
fn nux_file_register_rejects_oversized_lengths_above_isize_max_without_ub() {
    use crate::*;

    let callbacks = NuxRenderCallbacks::default();
    let mut file = std::ptr::null_mut();
    let dummy: u8 = 0;
    let oversized_len = (isize::MAX as usize) + 1;
    let oversized_view = NuxStringView {
        data: (&raw const dummy).cast(),
        len: oversized_len,
    };
    unsafe {
        assert_eq!(
            nux_file_new_empty(100.0, 100.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_file_register_font(
                file,
                NuxStringView::from_static("f"),
                &raw const dummy,
                oversized_len,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_font(file, oversized_view, &raw const dummy, 1),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_image(
                file,
                NuxStringView::from_static("i"),
                &raw const dummy,
                oversized_len,
                10.0,
                10.0,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_image(file, oversized_view, std::ptr::null(), 0, 10.0, 10.0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_video(
                file,
                NuxStringView::from_static("v"),
                &raw const dummy,
                oversized_len,
                NuxStringView::from_static(""),
                NuxStringView::from_static(""),
                10.0,
                10.0,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_video(
                file,
                oversized_view,
                std::ptr::null(),
                0,
                NuxStringView::from_static("k"),
                NuxStringView::from_static("video/mp4"),
                10.0,
                10.0,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_video(
                file,
                NuxStringView::from_static("v"),
                std::ptr::null(),
                0,
                oversized_view,
                NuxStringView::from_static("video/mp4"),
                10.0,
                10.0,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_video(
                file,
                NuxStringView::from_static("v"),
                std::ptr::null(),
                0,
                NuxStringView::from_static("k"),
                oversized_view,
                10.0,
                10.0,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_script(
                file,
                NuxStringView::from_static("s"),
                &raw const dummy,
                oversized_len,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_script(file, oversized_view, &raw const dummy, 1),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_shader(
                file,
                NuxStringView::from_static("sh"),
                &raw const dummy,
                oversized_len,
            ),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_file_register_shader(file, oversized_view, &raw const dummy, 1),
            NuxStatus::InvalidArgument
        );
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[cfg(feature = "scripting")]
#[test]
fn empty_surface_capi_registers_script_and_shader_and_draws_scripted_drawable() {
    use crate::*;

    fn compile_luau_envelope(source: &[u8]) -> Vec<u8> {
        luaur_common::set_all_flags(true);
        let mut output_size = 0;
        let output = luaur_compiler::functions::luau_compile::luau_compile(
            source.as_ptr().cast(),
            source.len(),
            std::ptr::null_mut(),
            &mut output_size,
        );
        assert!(!output.is_null());
        // SAFETY: luaur returns a valid buffer of `output_size` bytes.
        let bytecode = unsafe { std::slice::from_raw_parts(output.cast::<u8>(), output_size) };
        let mut envelope = Vec::with_capacity(output_size + 1);
        envelope.push(0);
        envelope.extend_from_slice(bytecode);
        envelope
    }

    fn rstb_envelope(wgsl: &str) -> Vec<u8> {
        let put_str = |buf: &mut Vec<u8>, s: &str| {
            buf.extend_from_slice(&(s.len() as u16).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        };
        let mut source = vec![2, 0];
        put_str(&mut source, "vs_main");
        put_str(&mut source, "vs_main");
        source.push(1);
        put_str(&mut source, "fs_main");
        put_str(&mut source, "fs_main");
        source.extend_from_slice(&(wgsl.len() as u32).to_le_bytes());
        source.extend_from_slice(wgsl.as_bytes());
        let binding_map: &[u8] = &[
            0x03, 0x02, 0x0e, 0x00, 0x01, 0x00, 0x00, 0x00, 9, 0, 0, 0, 0x00, 0x00, 0x00, 0x02,
            0x00, 0xff, 0xff, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00,
        ];
        let mut payload = vec![0];
        payload.extend_from_slice(&0x5253_5442u32.to_le_bytes());
        payload.extend_from_slice(&4u16.to_le_bytes());
        payload.extend_from_slice(&[2, 0, 0]);
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&(source.len() as u32).to_le_bytes());
        payload.push(16);
        payload.extend_from_slice(&(source.len() as u32).to_le_bytes());
        payload.extend_from_slice(&(binding_map.len() as u32).to_le_bytes());
        payload.extend(source);
        payload.extend_from_slice(binding_map);
        payload
    }

    let wgsl_v1 = "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); } @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
    let wgsl_v2 = "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.5); } @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(0.5); }";
    let shader_v1 = rstb_envelope(wgsl_v1);
    let shader_v2 = rstb_envelope(wgsl_v2);
    let draw_script_v1 = compile_luau_envelope(
        br#"
return function()
    return {
        init = function(self)
            self.path = Path.new()
            self.path:moveTo(Vector.xy(0, 0))
            self.path:lineTo(Vector.xy(32, 0))
            self.path:lineTo(Vector.xy(32, 24))
            self.path:close()
            self.paint = Paint.with({ style = "fill", color = Color.rgb(0, 200, 120) })
            return true
        end,
        draw = function(self, renderer)
            renderer:drawPath(self.path, self.paint)
        end,
    }
end
"#,
    );
    let draw_script_v2 = compile_luau_envelope(
        br#"
return function()
    return {
        init = function(self)
            self.path = Path.new()
            self.path:moveTo(Vector.xy(0, 0))
            self.path:lineTo(Vector.xy(64, 0))
            self.path:lineTo(Vector.xy(64, 48))
            self.path:close()
            self.paint = Paint.with({ style = "fill", color = Color.rgb(120, 0, 200) })
            return true
        end,
        draw = function(self, renderer)
            renderer:drawPath(self.path, self.paint)
            renderer:drawPath(self.path, self.paint)
        end,
    }
end
"#,
    );
    let broken_bytecode = [0u8, 0xff, 0xfe, 0xfd];
    let bad_rstb = [0u8, b'N', b'O', b'P', b'E'];

    let prop = |owner: &str, name: &str| {
        let def = nuxie_schema::definition_by_name(owner).expect("schema owner");
        std::iter::once(def)
            .chain(
                def.ancestors
                    .iter()
                    .filter_map(|ancestor| nuxie_schema::definition_by_name(ancestor)),
            )
            .flat_map(|d| d.properties)
            .find(|p| p.name == name)
            .expect("schema property")
            .key
            .int
    };

    for script_first in [false, true] {
        let log = Box::new(DrawLog::default());
        let callbacks = NuxRenderCallbacks {
            user_data: std::ptr::from_ref::<DrawLog>(&log).cast_mut().cast(),
            draw_path: Some(log_draw),
            ..NuxRenderCallbacks::default()
        };

        let mut file = std::ptr::null_mut();
        let mut instance = std::ptr::null_mut();
        let mut player = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                nux_file_new_empty(160.0, 120.0, &callbacks, &mut file),
                NuxStatus::Ok
            );

            // Refusal paths leave asset table untouched.
            assert_eq!(
                nux_file_register_script(
                    file,
                    NuxStringView::from_static(""),
                    draw_script_v1.as_ptr(),
                    draw_script_v1.len(),
                ),
                NuxStatus::InvalidArgument
            );
            assert_eq!(
                nux_file_register_script(
                    file,
                    NuxStringView::from_static("assets/draw.luau"),
                    std::ptr::null(),
                    0,
                ),
                NuxStatus::InvalidArgument
            );
            assert_eq!(
                nux_file_register_script(
                    file,
                    NuxStringView::from_static("assets/bad.luau"),
                    broken_bytecode.as_ptr(),
                    broken_bytecode.len(),
                ),
                NuxStatus::ImportError
            );
            assert_eq!(
                nux_file_register_shader(
                    file,
                    NuxStringView::from_static(""),
                    shader_v1.as_ptr(),
                    shader_v1.len(),
                ),
                NuxStatus::InvalidArgument
            );
            assert_eq!(
                nux_file_register_shader(
                    file,
                    NuxStringView::from_static("assets/fx.wgsl"),
                    bad_rstb.as_ptr(),
                    bad_rstb.len(),
                ),
                NuxStatus::ImportError
            );
            let mut asset_count = 99;
            assert_eq!(nux_file_asset_count(file, &mut asset_count), NuxStatus::Ok);
            assert_eq!(
                asset_count, 0,
                "failed registrations must roll back cleanly"
            );

            // Register shader and script in either order.
            if script_first {
                assert_eq!(
                    nux_file_register_script(
                        file,
                        NuxStringView::from_static("assets/draw.luau"),
                        draw_script_v1.as_ptr(),
                        draw_script_v1.len(),
                    ),
                    NuxStatus::Ok
                );
                assert_eq!(
                    nux_file_register_shader(
                        file,
                        NuxStringView::from_static("assets/fx.wgsl"),
                        shader_v1.as_ptr(),
                        shader_v1.len(),
                    ),
                    NuxStatus::Ok
                );
            } else {
                assert_eq!(
                    nux_file_register_shader(
                        file,
                        NuxStringView::from_static("assets/fx.wgsl"),
                        shader_v1.as_ptr(),
                        shader_v1.len(),
                    ),
                    NuxStatus::Ok
                );
                assert_eq!(
                    nux_file_register_script(
                        file,
                        NuxStringView::from_static("assets/draw.luau"),
                        draw_script_v1.as_ptr(),
                        draw_script_v1.len(),
                    ),
                    NuxStatus::Ok
                );
            }
            assert_eq!(nux_file_asset_count(file, &mut asset_count), NuxStatus::Ok);
            assert_eq!(asset_count, 2);

            // Inspect asset catalog descriptors.
            let mut kinds = Vec::new();
            for index in 0..asset_count {
                let mut desc = NuxFileAssetDescriptorView::default();
                assert_eq!(
                    nux_file_asset_descriptor(file, index, &mut desc),
                    NuxStatus::Ok
                );
                kinds.push(desc.kind);
            }
            assert!(kinds.contains(&NUX_FILE_ASSET_KIND_SCRIPT));
            assert!(kinds.contains(&NUX_FILE_ASSET_KIND_SHADER));

            // In-place update of shader + script keeps count at 2, and a broken
            // script update rolls back without disturbing the valid v2 script.
            assert_eq!(
                nux_file_register_shader(
                    file,
                    NuxStringView::from_static("assets/fx.wgsl"),
                    shader_v2.as_ptr(),
                    shader_v2.len(),
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_file_register_script(
                    file,
                    NuxStringView::from_static("assets/draw.luau"),
                    draw_script_v2.as_ptr(),
                    draw_script_v2.len(),
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_file_register_script(
                    file,
                    NuxStringView::from_static("assets/draw.luau"),
                    broken_bytecode.as_ptr(),
                    broken_bytecode.len(),
                ),
                NuxStatus::ImportError
            );
            assert_eq!(nux_file_asset_count(file, &mut asset_count), NuxStatus::Ok);
            assert_eq!(asset_count, 2);

            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);

            let build = vec![
                Command::Create {
                    id: 1,
                    kind: kind("LayoutComponent"),
                    parent: Some(ObjectRef::Loaded(0)),
                    after: None,
                },
                Command::Create {
                    id: 2,
                    kind: kind("LayoutComponentStyle"),
                    parent: Some(ObjectRef::Id(1)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(1),
                    property: prop("LayoutComponent", "styleId"),
                    value: CommandValue::Id(ObjectRef::Id(2)),
                },
                Command::Create {
                    id: 10,
                    kind: kind("ScriptedDrawable"),
                    parent: Some(ObjectRef::Id(1)),
                    after: Some(ObjectRef::Id(2)),
                },
                Command::Set {
                    object: ObjectRef::Id(10),
                    property: prop("ScriptedDrawable", "scriptAssetId"),
                    value: CommandValue::Asset("assets/draw.luau".to_owned()),
                },
            ];
            let mut driver = Driver {
                calls: vec![Call::Apply {
                    bytes: encode_commands(&build).expect("encode ScriptedDrawable build"),
                    path: Vec::new(),
                }],
                ..Driver::default()
            };
            let table = NuxPlayerDriver {
                struct_size: size_of_u32::<NuxPlayerDriver>(),
                context: (&raw mut driver).cast(),
                drive: Some(drive),
                release: None,
            };
            assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
            step(player);
            assert_eq!(driver.read.len(), 1);
            assert_eq!(
                driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE,
                "driver read: {:?}",
                driver.read[0]
            );

            assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
            let draw_ops: Vec<String> = log
                .borrow()
                .iter()
                .filter(|op| op.starts_with("draw"))
                .cloned()
                .collect();
            assert_eq!(
                draw_ops.len(),
                2,
                "expected 2 v2 ScriptedDrawable draw ops after context:shader lookup (script_first={script_first}), got {:?}",
                *log.borrow()
            );

            assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
            assert_eq!(nux_player_free(player), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(file), NuxStatus::Ok);
        }
    }
}

/// UNIV-8019: CAPI end-to-end runtime image flow on an empty surface:
/// register placeholder (`bytes = NULL`) -> bind `Image.assetId` (draws nothing)
/// -> late-arriving bytes decode via `nux_file_register_image` (draws image 101)
/// -> live rebind to a second URL (draws image 202) -> clear via
/// `CommandValue::Asset("")` (draws nothing).
#[test]
fn capi_empty_surface_image_live_rebind_and_clear() {
    use crate::*;
    use nuxie::page_player::ObjectRef;

    fn prop(type_name: &str, name: &str) -> u16 {
        let def = nuxie_schema::definition_by_name(type_name)
            .unwrap_or_else(|| panic!("type {type_name}"));
        std::iter::once(def)
            .chain(
                def.ancestors
                    .iter()
                    .filter_map(|ancestor| nuxie_schema::definition_by_name(ancestor)),
            )
            .flat_map(|d| d.properties)
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("property {type_name}.{name}"))
            .key
            .int
    }

    unsafe extern "C" fn decode_by_len(
        _user_data: *mut c_void,
        data: *const u8,
        len: usize,
        out_width: *mut u32,
        out_height: *mut u32,
    ) -> u64 {
        if data.is_null() || len < 4 {
            return 0;
        }
        unsafe {
            *out_width = if len == 6 { 100 } else { 60 };
            *out_height = if len == 6 { 50 } else { 90 };
        }
        if len == 6 { 101 } else { 202 }
    }

    unsafe extern "C" fn log_draw_image(
        user_data: *mut c_void,
        image: u64,
        _sampler: NuxImageSampler,
        _blend_mode: u8,
        _opacity: f32,
    ) {
        let log = unsafe { &*user_data.cast::<DrawLog>() };
        log.borrow_mut().push(format!("image({image})"));
    }

    let log = Box::new(DrawLog::default());
    let callbacks = NuxRenderCallbacks {
        user_data: std::ptr::from_ref::<DrawLog>(&log).cast_mut().cast(),
        save: Some(log_save),
        restore: Some(log_restore),
        transform: Some(log_transform),
        modulate_opacity: Some(log_opacity),
        render_paint_color: Some(log_color),
        draw_path: Some(log_draw),
        decode_image: Some(decode_by_len),
        draw_image: Some(log_draw_image),
        ..NuxRenderCallbacks::default()
    };

    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    let png_a = b"\x89PNG-a"; // len 6 -> handle 101
    let png_b = b"\x89PNG-bb"; // len 7 -> handle 202
    let url_a = "https://cdn.nuxie.ai/runtime-a.png";
    let url_b = "https://cdn.nuxie.ai/runtime-b.png";

    unsafe {
        assert_eq!(
            nux_file_new_empty(320.0, 200.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        // 1. Register placeholder for url_a before applying the command buffer.
        assert_eq!(
            nux_file_register_image(
                file,
                NuxStringView::from_static(url_a),
                std::ptr::null(),
                0,
                1.0,
                1.0,
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
        assert_eq!(
            nux_player_layout_size_set(player, 320.0, 200.0),
            NuxStatus::Ok
        );

        let build = vec![
            Command::Create {
                id: 10,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(11)),
            },
            Command::Create {
                id: 12,
                kind: kind("Image"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: prop("Image", "assetId"),
                value: CommandValue::Asset(url_a.to_owned()),
            },
        ];
        let mut driver = Driver {
            calls: vec![Call::Apply {
                bytes: encode_commands(&build).expect("encode image build"),
                path: Vec::new(),
            }],
            ..Driver::default()
        };
        let table = NuxPlayerDriver {
            struct_size: size_of_u32::<NuxPlayerDriver>(),
            context: (&raw mut driver).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
        step(player);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        // Placeholder draws no image pixels yet.
        log.borrow_mut().clear();
        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        assert!(
            !log.borrow().iter().any(|op| op.starts_with("image(")),
            "placeholder must draw no image before bytes arrive: {:?}",
            *log.borrow()
        );

        // 2. Late-arriving bytes for url_a decode and draw image(101).
        assert_eq!(
            nux_file_register_image(
                file,
                NuxStringView::from_static(url_a),
                png_a.as_ptr(),
                png_a.len(),
                100.0,
                50.0,
            ),
            NuxStatus::Ok
        );
        step(player);
        log.borrow_mut().clear();
        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        assert!(
            log.borrow().iter().any(|op| op == "image(101)"),
            "expected image(101) after late bytes for url_a: {:?}",
            *log.borrow()
        );

        // 3. Register url_b and live-rebind existing Image -> url_b: draws image(202).
        assert_eq!(
            nux_file_register_image(
                file,
                NuxStringView::from_static(url_b),
                png_b.as_ptr(),
                png_b.len(),
                60.0,
                90.0,
            ),
            NuxStatus::Ok
        );
        driver.calls.push(Call::Apply {
            bytes: encode_commands(&[Command::Set {
                object: ObjectRef::Id(12),
                property: prop("Image", "assetId"),
                value: CommandValue::Asset(url_b.to_owned()),
            }])
            .expect("encode live rebind"),
            path: Vec::new(),
        });
        step(player);
        assert_eq!(driver.read[1].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
        log.borrow_mut().clear();
        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        assert!(
            log.borrow().iter().any(|op| op == "image(202)"),
            "expected image(202) after live rebind to url_b: {:?}",
            *log.borrow()
        );
        assert!(
            !log.borrow().iter().any(|op| op == "image(101)"),
            "old image(101) must not draw after live rebind: {:?}",
            *log.borrow()
        );

        // 4. Clear Image live via CommandValue::Asset(""): draws nothing.
        driver.calls.push(Call::Apply {
            bytes: encode_commands(&[Command::Set {
                object: ObjectRef::Id(12),
                property: prop("Image", "assetId"),
                value: CommandValue::Asset(String::new()),
            }])
            .expect("encode live clear"),
            path: Vec::new(),
        });
        step(player);
        assert_eq!(driver.read[2].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
        log.borrow_mut().clear();
        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        assert!(
            !log.borrow().iter().any(|op| op.starts_with("image(")),
            "cleared Image must draw nothing: {:?}",
            *log.borrow()
        );

        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// C API end-to-end `ScriptInputArtboard` command flow: load a multi-artboard
/// file, create `ScriptedDrawable` + `ScriptInputArtboard` bound by name via
/// `CommandValue::Asset`, draw, live rebind to a second artboard, clear via
/// `CommandValue::Asset("")`, and reject an unknown artboard name with code 43.
#[test]
fn capi_script_input_artboard_bind_rebind_and_clear() {
    use crate::*;
    use nuxie::page_player::ObjectRef;

    fn prop(type_name: &str, name: &str) -> u16 {
        let def = nuxie_schema::definition_by_name(type_name)
            .unwrap_or_else(|| panic!("type {type_name}"));
        std::iter::once(def)
            .chain(
                def.ancestors
                    .iter()
                    .filter_map(|ancestor| nuxie_schema::definition_by_name(ancestor)),
            )
            .flat_map(|d| d.properties)
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("property {type_name}.{name}"))
            .key
            .int
    }
    fn push_var_uint(bytes: &mut Vec<u8>, mut value: u64) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            bytes.push(byte);
            if value == 0 {
                break;
            }
        }
    }
    fn push_object(bytes: &mut Vec<u8>, type_name: &str, props: impl FnOnce(&mut Vec<u8>)) {
        push_var_uint(bytes, u64::from(kind(type_name)));
        props(bytes);
        push_var_uint(bytes, 0);
    }
    fn push_uint(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: u64) {
        push_var_uint(bytes, u64::from(prop(type_name, name)));
        push_var_uint(bytes, value);
    }
    fn push_f32(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: f32) {
        push_var_uint(bytes, u64::from(prop(type_name, name)));
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    fn push_color(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: u32) {
        push_var_uint(bytes, u64::from(prop(type_name, name)));
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    fn push_blob(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: &[u8]) {
        push_var_uint(bytes, u64::from(prop(type_name, name)));
        push_var_uint(bytes, value.len() as u64);
        bytes.extend_from_slice(value);
    }
    fn push_string(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: &str) {
        push_blob(bytes, type_name, name, value.as_bytes());
    }
    fn push_card(bytes: &mut Vec<u8>, name: &str, width: f32, height: f32, color: u32) {
        push_object(bytes, "Artboard", |b| {
            push_string(b, "Artboard", "name", name);
            push_f32(b, "Artboard", "width", width);
            push_f32(b, "Artboard", "height", height);
        });
        push_object(bytes, "Shape", |b| {
            push_uint(b, "Shape", "parentId", 0);
        });
        push_object(bytes, "Rectangle", |b| {
            push_uint(b, "Rectangle", "parentId", 1);
            push_f32(b, "Rectangle", "width", width);
            push_f32(b, "Rectangle", "height", height);
        });
        push_object(bytes, "Fill", |b| {
            push_uint(b, "Fill", "parentId", 1);
        });
        push_object(bytes, "SolidColor", |b| {
            push_uint(b, "SolidColor", "parentId", 3);
            push_color(b, "SolidColor", "colorValue", color);
        });
    }

    fn compile_luau_envelope(source: &[u8]) -> Vec<u8> {
        luaur_common::set_all_flags(true);
        let mut output_size = 0;
        let output = luaur_compiler::functions::luau_compile::luau_compile(
            source.as_ptr().cast(),
            source.len(),
            std::ptr::null_mut(),
            &mut output_size,
        );
        assert!(!output.is_null());
        // SAFETY: luaur returns a valid buffer of `output_size` bytes.
        let bytecode = unsafe { std::slice::from_raw_parts(output.cast::<u8>(), output_size) };
        let mut envelope = Vec::with_capacity(output_size + 1);
        envelope.push(0);
        envelope.extend_from_slice(bytecode);
        envelope
    }

    let script_source = br#"
type Host = {
    card: Input<Artboard>,
}
function draw(self: Host, renderer: Renderer)
    if self.card ~= nil then
        self.card:advance(0)
        self.card:draw(renderer)
    end
end
return function(): Node<Host>
    return { card = late(), draw = draw }
end
"#;
    let bytecode = compile_luau_envelope(script_source);

    let mut riv = b"RIVE".to_vec();
    push_var_uint(&mut riv, 7);
    push_var_uint(&mut riv, 0);
    push_var_uint(&mut riv, 991);
    push_var_uint(&mut riv, 0);
    push_object(&mut riv, "Backboard", |_| {});
    push_object(&mut riv, "Artboard", |b| {
        push_string(b, "Artboard", "name", "stage");
        push_f32(b, "Artboard", "width", 200.0);
        push_f32(b, "Artboard", "height", 120.0);
        push_uint(b, "Artboard", "styleId", 1);
    });
    push_object(&mut riv, "LayoutComponentStyle", |b| {
        push_uint(b, "LayoutComponentStyle", "parentId", 0);
    });
    push_object(&mut riv, "LayoutCssStyle", |b| {
        push_uint(b, "LayoutCssStyle", "parentId", 0);
    });
    push_card(&mut riv, "card_a", 40.0, 30.0, 0xffff_0000);
    push_card(&mut riv, "card_b", 80.0, 50.0, 0xff00_00ff);

    let log: DrawLog = std::cell::RefCell::new(Vec::new());
    let callbacks = NuxRenderCallbacks {
        struct_size: size_of_u32::<NuxRenderCallbacks>(),
        user_data: std::ptr::from_ref::<DrawLog>(&log).cast_mut().cast(),
        save: Some(log_save),
        restore: Some(log_restore),
        transform: Some(log_transform),
        modulate_opacity: Some(log_opacity),
        render_paint_color: Some(log_color),
        draw_path: Some(log_draw),
        ..NuxRenderCallbacks::default()
    };

    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_import(riv.as_ptr(), riv.len(), &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_file_register_script(
                file,
                NuxStringView::from_static("assets/host.luau"),
                bytecode.as_ptr(),
                bytecode.len(),
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);

        let build = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(1),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(2)),
            },
            Command::Create {
                id: 10,
                kind: kind("ScriptedDrawable"),
                parent: Some(ObjectRef::Id(1)),
                after: Some(ObjectRef::Id(2)),
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: prop("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("assets/host.luau".to_owned()),
            },
            Command::Create {
                id: 11,
                kind: kind("ScriptInputArtboard"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(11),
                property: prop("ScriptInputArtboard", "name"),
                value: CommandValue::Text("card".to_owned()),
            },
            Command::Set {
                object: ObjectRef::Id(11),
                property: prop("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("card_a".to_owned()),
            },
        ];
        let mut driver = Driver {
            calls: vec![Call::Apply {
                bytes: encode_commands(&build).expect("encode build"),
                path: Vec::new(),
            }],
            ..Driver::default()
        };
        let table = NuxPlayerDriver {
            struct_size: size_of_u32::<NuxPlayerDriver>(),
            context: (&raw mut driver).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
        log.borrow_mut().clear();
        step(player);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        assert!(
            log.borrow().iter().any(|op| op == "color 0 0xffff0000"),
            "expected card_a red color: {:?}",
            *log.borrow()
        );
        assert!(
            log.borrow().iter().any(|op| op.starts_with("draw ")),
            "expected card_a draw op: {:?}",
            *log.borrow()
        );

        // Live rebind to card_b
        driver.calls.push(Call::Apply {
            bytes: encode_commands(&[Command::Set {
                object: ObjectRef::Id(11),
                property: prop("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("card_b".to_owned()),
            }])
            .expect("encode rebind"),
            path: Vec::new(),
        });
        log.borrow_mut().clear();
        step(player);
        assert_eq!(driver.read[1].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        assert!(
            log.borrow().iter().any(|op| op == "color 0 0xff0000ff"),
            "expected card_b blue color after live rebind: {:?}",
            *log.borrow()
        );
        assert!(
            log.borrow().iter().any(|op| op.starts_with("draw ")),
            "expected card_b draw op: {:?}",
            *log.borrow()
        );
        assert!(!log.borrow().iter().any(|op| op == "color 0 0xffff0000"));

        // Clear via Asset("") -> draws nothing
        driver.calls.push(Call::Apply {
            bytes: encode_commands(&[Command::Set {
                object: ObjectRef::Id(11),
                property: prop("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset(String::new()),
            }])
            .expect("encode clear"),
            path: Vec::new(),
        });
        log.borrow_mut().clear();
        step(player);
        assert_eq!(driver.read[2].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
        assert_eq!(nux_artboard_instance_draw(instance), NuxStatus::Ok);
        assert!(
            !log.borrow().iter().any(|op| op.starts_with("draw")),
            "cleared ScriptInputArtboard must draw nothing: {:?}",
            *log.borrow()
        );

        // Unknown artboard name refused with UnknownAsset (code 43)
        driver.calls.push(Call::Apply {
            bytes: encode_commands(&[Command::Set {
                object: ObjectRef::Id(11),
                property: prop("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("does_not_exist".to_owned()),
            }])
            .expect("encode unknown"),
            path: Vec::new(),
        });
        step(player);
        assert_eq!(driver.read[3].refusal, NUX_SCENE_COMMAND_REFUSAL_COMMAND);
        assert_eq!(driver.read[3].problem, 43);

        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// Zero-`.riv` C API end-to-end flow: `nux_file_new_empty` ->
/// `nux_file_register_script` + `nux_file_register_empty_artboard("Card")` ->
/// build `"Card"` via `nux_scene_writer_apply_commands` (`Create`/`Set`/`Move`)
/// -> `nux_file_commit_artboard_instance` -> bind `ScriptInputArtboard`
/// `scene="Card"` on `"main"` -> draw via Luau `self.scene:instance()`.
#[test]
fn capi_empty_surface_zero_riv_register_artboard_commit_and_script_input() {
    use crate::*;
    use nuxie::page_player::ObjectRef;

    fn prop(type_name: &str, name: &str) -> u16 {
        let def = nuxie_schema::definition_by_name(type_name)
            .unwrap_or_else(|| panic!("type {type_name}"));
        std::iter::once(def)
            .chain(
                def.ancestors
                    .iter()
                    .filter_map(|ancestor| nuxie_schema::definition_by_name(ancestor)),
            )
            .flat_map(|d| d.properties)
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("property {type_name}.{name}"))
            .key
            .int
    }
    fn compile_luau_envelope(source: &[u8]) -> Vec<u8> {
        luaur_common::set_all_flags(true);
        let mut output_size = 0;
        let output = luaur_compiler::functions::luau_compile::luau_compile(
            source.as_ptr().cast(),
            source.len(),
            std::ptr::null_mut(),
            &mut output_size,
        );
        assert!(!output.is_null());
        // SAFETY: luaur returns a valid buffer of `output_size` bytes.
        let bytecode = unsafe { std::slice::from_raw_parts(output.cast::<u8>(), output_size) };
        let mut envelope = Vec::with_capacity(output_size + 1);
        envelope.push(0);
        envelope.extend_from_slice(bytecode);
        envelope
    }

    let script_source = br#"
type Host = {
    scene: Input<Artboard>,
    inst: Artboard?,
}
function init(self: Host): boolean
    local inst = self.scene:instance()
    inst:advance(0)
    self.inst = inst
    return true
end
function draw(self: Host, renderer: Renderer)
    if self.inst ~= nil then
        self.inst:draw(renderer)
    end
end
return function(): Node<Host>
    return { scene = late(), inst = nil, init = init, draw = draw }
end
"#;
    let bytecode = compile_luau_envelope(script_source);

    let log: DrawLog = std::cell::RefCell::new(Vec::new());
    let callbacks = NuxRenderCallbacks {
        struct_size: size_of_u32::<NuxRenderCallbacks>(),
        user_data: std::ptr::from_ref::<DrawLog>(&log).cast_mut().cast(),
        save: Some(log_save),
        restore: Some(log_restore),
        transform: Some(log_transform),
        modulate_opacity: Some(log_opacity),
        render_paint_color: Some(log_color),
        draw_path: Some(log_draw),
        ..NuxRenderCallbacks::default()
    };

    let mut file = std::ptr::null_mut();
    let mut card_inst = std::ptr::null_mut();
    let mut card_player = std::ptr::null_mut();
    let mut main_inst = std::ptr::null_mut();
    let mut main_player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_new_empty(200.0, 120.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_file_register_script(
                file,
                NuxStringView::from_static("assets/host.luau"),
                bytecode.as_ptr(),
                bytecode.len(),
            ),
            NuxStatus::Ok
        );

        let mut card_index = usize::MAX;
        assert_eq!(
            nux_file_register_empty_artboard(
                file,
                NuxStringView::from_static("Card"),
                80.0,
                60.0,
                &mut card_index,
            ),
            NuxStatus::Ok
        );
        assert_eq!(card_index, 1);

        let mut count = 0;
        assert_eq!(nux_file_artboard_count(file, &mut count), NuxStatus::Ok);
        assert_eq!(count, 2);
        let mut name_view = NuxStringView::default();
        assert_eq!(
            nux_file_artboard_name(file, card_index, &mut name_view),
            NuxStatus::Ok
        );
        let name = std::str::from_utf8(std::slice::from_raw_parts(
            name_view.data.cast::<u8>(),
            name_view.len,
        ))
        .expect("utf8");
        assert_eq!(name, "Card");

        // Build "Card" via commands (Create red + blue, Move blue before red).
        assert_eq!(
            nux_artboard_instance_new(file, card_index, &mut card_inst),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_new_default(card_inst, &mut card_player),
            NuxStatus::Ok
        );
        let card_commands = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(1),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(2)),
            },
            Command::Create {
                id: 10,
                kind: kind("Shape"),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: kind("Rectangle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(11),
                property: prop("Rectangle", "width"),
                value: CommandValue::Number(30.0),
            },
            Command::Set {
                object: ObjectRef::Id(11),
                property: prop("Rectangle", "height"),
                value: CommandValue::Number(20.0),
            },
            Command::Create {
                id: 12,
                kind: kind("Fill"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
            Command::Create {
                id: 13,
                kind: kind("SolidColor"),
                parent: Some(ObjectRef::Id(12)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(13),
                property: prop("SolidColor", "colorValue"),
                value: CommandValue::Color(0xffff_0000),
            },
        ];
        let mut card_driver = Driver {
            calls: vec![Call::Apply {
                bytes: encode_commands(&card_commands).expect("encode Card commands"),
                path: Vec::new(),
            }],
            ..Driver::default()
        };
        let card_table = NuxPlayerDriver {
            struct_size: size_of_u32::<NuxPlayerDriver>(),
            context: (&raw mut card_driver).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(
            nux_player_driver_set(card_player, &card_table),
            NuxStatus::Ok
        );
        step(card_player);
        assert_eq!(card_driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        assert_eq!(
            nux_file_commit_artboard_instance(file, card_index, card_inst),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_driver_clear(card_player), NuxStatus::Ok);
        assert_eq!(nux_player_free(card_player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(card_inst), NuxStatus::Ok);

        // Now open "main", bind ScriptInputArtboard scene="Card", and draw.
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut main_inst),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_new_default(main_inst, &mut main_player),
            NuxStatus::Ok
        );
        let main_commands = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(1),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(2)),
            },
            Command::Create {
                id: 10,
                kind: kind("ScriptedDrawable"),
                parent: Some(ObjectRef::Id(1)),
                after: Some(ObjectRef::Id(2)),
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: prop("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("assets/host.luau".to_owned()),
            },
            Command::Create {
                id: 11,
                kind: kind("ScriptInputArtboard"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(11),
                property: prop("ScriptInputArtboard", "name"),
                value: CommandValue::Text("scene".to_owned()),
            },
            Command::Set {
                object: ObjectRef::Id(11),
                property: prop("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("Card".to_owned()),
            },
        ];
        let mut main_driver = Driver {
            calls: vec![Call::Apply {
                bytes: encode_commands(&main_commands).expect("encode main commands"),
                path: Vec::new(),
            }],
            ..Driver::default()
        };
        let main_table = NuxPlayerDriver {
            struct_size: size_of_u32::<NuxPlayerDriver>(),
            context: (&raw mut main_driver).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(
            nux_player_driver_set(main_player, &main_table),
            NuxStatus::Ok
        );
        log.borrow_mut().clear();
        step(main_player);
        assert_eq!(main_driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        assert_eq!(nux_artboard_instance_draw(main_inst), NuxStatus::Ok);
        assert!(
            log.borrow().iter().any(|op| op == "color 0 0xffff0000"),
            "expected Card red color via self.scene:instance(): {:?}",
            *log.borrow()
        );
        assert!(
            log.borrow().iter().any(|op| op.starts_with("draw ")),
            "expected Card draw op via self.scene:instance(): {:?}",
            *log.borrow()
        );

        assert_eq!(nux_player_driver_clear(main_player), NuxStatus::Ok);
        assert_eq!(nux_player_free(main_player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(main_inst), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[test]
fn empty_surface_content_height_c_query_tracks_layout_and_sleep_without_changing_render_revision() {
    use crate::*;
    use nuxie::page_player::ObjectRef;

    fn prop(type_name: &str, name: &str) -> u16 {
        let def = nuxie_schema::definition_by_name(type_name)
            .unwrap_or_else(|| panic!("type {type_name}"));
        std::iter::once(def)
            .chain(
                def.ancestors
                    .iter()
                    .filter_map(|ancestor| nuxie_schema::definition_by_name(ancestor)),
            )
            .flat_map(|d| d.properties)
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("property {type_name}.{name}"))
            .key
            .int
    }

    let callbacks = NuxRenderCallbacks::default();
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();

    let make_box_commands = |id: u64, after: Option<ObjectRef>, height: f32| {
        vec![
            Command::Create {
                id,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after,
            },
            Command::Create {
                id: id + 1,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(id)),
                after: None,
            },
            Command::Create {
                id: id + 2,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(id)),
                after: Some(ObjectRef::Id(id + 1)),
            },
            Command::Set {
                object: ObjectRef::Id(id),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(id + 1)),
            },
            Command::Set {
                object: ObjectRef::Id(id + 2),
                property: prop("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(id + 2),
                property: prop("LayoutCssStyle", "height"),
                value: CommandValue::Number(height),
            },
        ]
    };

    unsafe {
        assert_eq!(
            nux_file_new_empty(320.0, 200.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);

        // Null out-pointer is refused.
        assert_eq!(
            nux_player_content_height(player, std::ptr::null_mut()),
            NuxStatus::NullArgument
        );

        // Empty surface with no awake layout children returns NotFound before and after step.
        let mut height = f32::NAN;
        assert_eq!(
            nux_player_content_height(player, &mut height),
            NuxStatus::NotFound
        );
        step(player);
        assert_eq!(
            nux_player_content_height(player, &mut height),
            NuxStatus::NotFound
        );

        // Apply short root (140 < viewport 200) via driver step and query content height.
        let mut driver = Driver {
            calls: vec![Call::Apply {
                bytes: encode_commands(&make_box_commands(10, None, 140.0))
                    .expect("encode short root"),
                path: Vec::new(),
            }],
            ..Driver::default()
        };
        let table = NuxPlayerDriver {
            struct_size: size_of_u32::<NuxPlayerDriver>(),
            context: (&raw mut driver).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);
        step(player);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        let revision = (&*player).artboard.render_revision.get();
        assert_eq!(
            nux_player_content_height(player, &mut height),
            NuxStatus::Ok
        );
        assert!((height - 140.0).abs() < 0.05, "{height}");
        assert_eq!((&*player).artboard.render_revision.get(), revision);

        // Push a tall root (960 > viewport 200) and sleep the first root.
        let mut push_tall = make_box_commands(20, Some(ObjectRef::Id(10)), 960.0);
        push_tall.push(Command::Sleep {
            ids: vec![ObjectRef::Id(10)],
            asleep: true,
        });
        driver.calls = vec![Call::Apply {
            bytes: encode_commands(&push_tall).expect("encode tall root"),
            path: Vec::new(),
        }];
        driver.read.clear();
        step(player);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        let revision = (&*player).artboard.render_revision.get();
        assert_eq!(
            nux_player_content_height(player, &mut height),
            NuxStatus::Ok
        );
        assert!((height - 960.0).abs() < 0.05, "{height}");
        assert_eq!((&*player).artboard.render_revision.get(), revision);

        // Sleep the tall root too: NotFound.
        driver.calls = vec![Call::Apply {
            bytes: encode_commands(&[Command::Sleep {
                ids: vec![ObjectRef::Id(20)],
                asleep: true,
            }])
            .expect("encode sleep tall"),
            path: Vec::new(),
        }];
        driver.read.clear();
        step(player);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
        assert_eq!(
            nux_player_content_height(player, &mut height),
            NuxStatus::NotFound
        );

        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);

        // Non-empty-surface .riv root without a page list is still refused with InvalidArgument.
        let riv_bytes = nuxie_runtime::keyed_rows_fixture::keyed_plans_fixture(
            nuxie_runtime::keyed_rows_fixture::Cards::WithBanner,
        );
        let mut riv_file = std::ptr::null_mut();
        let mut riv_inst = std::ptr::null_mut();
        let mut riv_player = std::ptr::null_mut();
        assert_eq!(
            nux_file_import(
                riv_bytes.as_ptr(),
                riv_bytes.len(),
                &callbacks,
                &mut riv_file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(riv_file, 0, &mut riv_inst),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_new_default(riv_inst, &mut riv_player),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_content_height(riv_player, &mut height),
            NuxStatus::InvalidArgument
        );
        assert_eq!(nux_player_free(riv_player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(riv_inst), NuxStatus::Ok);
        assert_eq!(nux_file_free(riv_file), NuxStatus::Ok);
    }
}

/// Stage 8 (UNIV-8345): `Command::BeginFlights` (tag 13) and
/// `Command::EndFlights` (tag 14) round-trip through the NXCB command buffer,
/// reject malformed lengths, and apply cleanly through `nux_scene_writer_apply_commands`
/// on an empty surface.
#[test]
fn surface_flight_commands_round_trip_and_apply_through_c_api() {
    use crate::*;
    use nuxie::live_move::records::{LiveFlight, RECORD_KEY, RECORD_PROGRESS, RECORD_SIZE_MODE};
    use nuxie::page_player::SurfaceFlight;
    use nuxie::page_player::command_buffer::{
        DecodeProblem, TAG_BEGIN_FLIGHTS, TAG_END_FLIGHTS, batch_problem_code, decode_commands,
    };

    assert_eq!(NUX_SCENE_COMMAND_TAG_BEGIN_FLIGHTS, 13);
    assert_eq!(NUX_SCENE_COMMAND_TAG_END_FLIGHTS, 14);
    assert_eq!(TAG_BEGIN_FLIGHTS, 13);
    assert_eq!(TAG_END_FLIGHTS, 14);
    assert_eq!(
        batch_problem_code(&nuxie::page_player::BatchProblem::InvalidFlight("")),
        93
    );

    let round_trip_cmds = vec![
        Command::BeginFlights {
            flights: vec![
                SurfaceFlight {
                    record: ObjectRef::Id(300),
                    element: ObjectRef::Id(200),
                    from: ObjectRef::Id(100),
                    to: ObjectRef::Id(200),
                    anchor: ObjectRef::Id(200),
                    from_row_root: Some(ObjectRef::Id(90)),
                    to_row_root: None,
                },
                SurfaceFlight {
                    record: ObjectRef::Id(301),
                    element: ObjectRef::Id(100),
                    from: ObjectRef::Id(100),
                    to: ObjectRef::Id(200),
                    anchor: ObjectRef::Id(200),
                    from_row_root: None,
                    to_row_root: Some(ObjectRef::Id(190)),
                },
            ],
        },
        Command::EndFlights,
    ];
    let encoded = encode_commands(&round_trip_cmds).expect("encode flight commands");
    let decoded = decode_commands(&encoded).expect("decode flight commands");
    assert_eq!(decoded, round_trip_cmds);

    // Malformed BeginFlights: declared count (1) disagrees with record length (12 bytes).
    let mut bad_begin = encode_commands(&[Command::BeginFlights { flights: vec![] }]).unwrap();
    // Header is 24 bytes; record header is 8 bytes; count is at offset 32..36.
    bad_begin[32..36].copy_from_slice(&1u32.to_le_bytes());
    let err = decode_commands(&bad_begin).expect_err("count mismatch must fail");
    assert!(matches!(err.problem, DecodeProblem::RecordLength { .. }));

    // Malformed EndFlights: extra 4 bytes past 8-byte header.
    let mut bad_end = encode_commands(&[Command::EndFlights]).unwrap();
    bad_end.extend_from_slice(&0u32.to_le_bytes());
    let new_total = bad_end.len() as u64;
    bad_end[8..16].copy_from_slice(&new_total.to_le_bytes());
    bad_end[28..32].copy_from_slice(&12u32.to_le_bytes());
    let err = decode_commands(&bad_end).expect_err("oversized EndFlights must fail");
    assert!(matches!(err.problem, DecodeProblem::RecordLength { .. }));

    // End-to-end C API empty-surface flight round.
    let callbacks = NuxRenderCallbacks::default();
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_new_empty(400.0, 400.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);

        let mut driver = Driver::default();
        let table = NuxPlayerDriver {
            struct_size: size_of_u32::<NuxPlayerDriver>(),
            context: (&raw mut driver).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &table), NuxStatus::Ok);

        let make_box = |base: u64, after: Option<ObjectRef>, left: f32, top: f32| {
            vec![
                Command::Create {
                    id: base,
                    kind: kind("LayoutComponent"),
                    parent: Some(ObjectRef::Loaded(0)),
                    after,
                },
                Command::Create {
                    id: base + 1,
                    kind: kind("LayoutComponentStyle"),
                    parent: Some(ObjectRef::Id(base)),
                    after: None,
                },
                Command::Create {
                    id: base + 2,
                    kind: kind("LayoutCssStyle"),
                    parent: Some(ObjectRef::Id(base)),
                    after: Some(ObjectRef::Id(base + 1)),
                },
                Command::Set {
                    object: ObjectRef::Id(base),
                    property: key("LayoutComponent", "styleId"),
                    value: CommandValue::Id(ObjectRef::Id(base + 1)),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "position"),
                    value: CommandValue::Unsigned(2),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "insetLeftKind"),
                    value: CommandValue::Unsigned(1),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "insetLeft"),
                    value: CommandValue::Number(left),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "insetTopKind"),
                    value: CommandValue::Unsigned(1),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "insetTop"),
                    value: CommandValue::Number(top),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "widthKind"),
                    value: CommandValue::Unsigned(1),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "width"),
                    value: CommandValue::Number(80.0),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "heightKind"),
                    value: CommandValue::Unsigned(1),
                },
                Command::Set {
                    object: ObjectRef::Id(base + 2),
                    property: key("LayoutCssStyle", "height"),
                    value: CommandValue::Number(40.0),
                },
            ]
        };

        let mut start = make_box(100, None, 10.0, 20.0);
        start.extend(make_box(200, Some(ObjectRef::Id(100)), 180.0, 140.0));
        start.extend([
            Command::Create {
                id: 300,
                kind: LiveFlight::TYPE_KEY,
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_KEY,
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_SIZE_MODE,
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_PROGRESS,
                value: CommandValue::Number(0.5),
            },
            Command::BeginFlights {
                flights: vec![SurfaceFlight {
                    record: ObjectRef::Id(300),
                    element: ObjectRef::Id(200),
                    from: ObjectRef::Id(100),
                    to: ObjectRef::Id(200),
                    anchor: ObjectRef::Id(200),
                    from_row_root: None,
                    to_row_root: None,
                }],
            },
        ]);

        // Also send a bad BeginFlights (naming box 100 as record) to verify refusal code 93.
        let bad_flight = vec![Command::BeginFlights {
            flights: vec![SurfaceFlight {
                record: ObjectRef::Id(100),
                element: ObjectRef::Id(200),
                from: ObjectRef::Id(100),
                to: ObjectRef::Id(200),
                anchor: ObjectRef::Id(200),
                from_row_root: None,
                to_row_root: None,
            }],
        }];

        driver.calls = vec![
            Call::Apply {
                bytes: encode_commands(&start).expect("encode start"),
                path: Vec::new(),
            },
            Call::Apply {
                bytes: encode_commands(&bad_flight).expect("encode bad flight"),
                path: Vec::new(),
            },
        ];
        step(player);
        assert_eq!(driver.read.len(), 2);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);
        assert_eq!(driver.read[1].refusal, NUX_SCENE_COMMAND_REFUSAL_COMMAND);
        assert_eq!(driver.read[1].problem, 93);

        // EndFlights + Drop LiveFlight applies cleanly.
        driver.calls = vec![Call::Apply {
            bytes: encode_commands(&[
                Command::EndFlights,
                Command::Drop {
                    element: ObjectRef::Id(300),
                    exit: None,
                },
            ])
            .expect("encode end + drop"),
            path: Vec::new(),
        }];
        driver.read.clear();
        step(player);
        assert_eq!(driver.read.len(), 1);
        assert_eq!(driver.read[0].refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[test]
fn empty_file_capi_uses_engine_with_zero_mechanical_port_objects() {
    use crate::*;

    let callbacks = NuxRenderCallbacks::default();
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_new_empty(320.0, 200.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        let file_ref = &*file;
        assert!(
            file_ref.engine.is_some(),
            "empty file must use nux-engine backend"
        );
        assert!(
            file_ref.legacy_file().is_err(),
            "empty file must allocate zero mechanical_port File handles"
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        let inst_ref = &*instance;
        assert!(
            inst_ref.occurrence.engine.is_some(),
            "empty artboard occurrence must use nux-engine backend"
        );
        assert!(
            inst_ref.occurrence.legacy_instance().is_err(),
            "empty artboard occurrence must allocate zero mechanical_port ArtboardInstance objects"
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
        let mut info = NuxPlayerInfo::default();
        assert_eq!(nux_player_info(player, &mut info), NuxStatus::Ok);
        assert_eq!(info.kind, NuxPlayerKind::StateMachine);

        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// Stage 5c-2 nux-engine C ABI coverage: `nux_player_island_frames`,
/// `nux_player_text_field_looks`, `nux_player_scene_text_copy`,
/// `nux_player_semantic_snapshot` (scroll regions), `nux_player_semantic_node_for_object`,
/// `nux_player_scroll_region_by`, and `nux_player_reveal_semantic_node` on
/// `nux_file_new_empty` (`EngineFileBackend`, zero `mechanical_port` objects).
#[test]
fn empty_file_capi_engine_island_frames_text_fields_and_semantic_scroll_regions() {
    use crate::island_frames::{NuxIslandClip, NuxIslandFrame, nux_player_island_frames};
    use crate::semantic_snapshot::{
        NuxScrollRegionView, NuxSemanticSnapshotInfo, nux_player_enable_semantics,
        nux_player_reveal_semantic_node, nux_player_scroll_region_by,
        nux_player_semantic_node_for_object, nux_player_semantic_snapshot,
        nux_semantic_snapshot_free, nux_semantic_snapshot_info,
        nux_semantic_snapshot_scroll_region,
    };
    use crate::text_fields::{
        NuxTextFieldLook, NuxTextFieldObjects, nux_player_scene_text_copy, nux_player_text_fields,
    };
    use crate::*;
    use nuxie::page_player::{Command, CommandValue, ObjectRef, command_buffer::encode_commands};

    let css_type = nuxie_runtime::css_layout::keys::LAYOUT_CSS_STYLE;
    let css_w_kind = nuxie_runtime::css_layout::keys::WIDTH_KIND;
    let css_w_val = css_w_kind + 1;
    let css_h_kind = nuxie_runtime::css_layout::keys::HEIGHT_KIND;
    let css_h_val = css_h_kind + 1;
    let css_tl_pct = nuxie_runtime::css_layout::keys::RADIUS_TOP_LEFT_PERCENT;
    let p_solid_color = nuxie_schema::definition_by_name("SolidColor")
        .expect("SolidColor")
        .properties
        .iter()
        .find(|p| p.name == "colorValue")
        .expect("SolidColor.colorValue")
        .key
        .int;
    let t_box = nuxie_schema::definition_by_name("LayoutComponent")
        .expect("LayoutComponent")
        .type_key
        .int;
    let t_text_input = nuxie_schema::definition_by_name("TextInput")
        .expect("TextInput")
        .type_key
        .int;
    let t_text_style = nuxie_schema::definition_by_name("TextStyle")
        .expect("TextStyle")
        .type_key
        .int;
    let t_text_input_text = nuxie_schema::definition_by_name("TextInputText")
        .expect("TextInputText")
        .type_key
        .int;
    let t_fill = nuxie_schema::definition_by_name("Fill")
        .expect("Fill")
        .type_key
        .int;
    let t_solid = nuxie_schema::definition_by_name("SolidColor")
        .expect("SolidColor")
        .type_key
        .int;
    let t_text = nuxie_schema::definition_by_name("Text")
        .expect("Text")
        .type_key
        .int;
    let t_text_run = nuxie_schema::definition_by_name("TextValueRun")
        .expect("TextValueRun")
        .type_key
        .int;
    let t_sem = nuxie_schema::definition_by_name("SemanticData")
        .expect("SemanticData")
        .type_key
        .int;
    let t_scroll = nuxie_schema::definition_by_name("ScrollConstraint")
        .expect("ScrollConstraint")
        .type_key
        .int;

    let commands = vec![
        Command::Create {
            id: 10,
            kind: t_box,
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: css_type,
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_w_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_w_val,
            value: CommandValue::Number(200.0),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_h_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_h_val,
            value: CommandValue::Number(100.0),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: nuxie_runtime::css_layout::keys::OVERFLOW_X,
            value: CommandValue::Unsigned(3),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: nuxie_runtime::css_layout::keys::OVERFLOW_Y,
            value: CommandValue::Unsigned(3),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_tl_pct,
            value: CommandValue::Number(10.0),
        },
        Command::Create {
            id: 12,
            kind: t_scroll,
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: 722,
            value: CommandValue::Unsigned(1),
        },
        Command::Create {
            id: 20,
            kind: t_box,
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Create {
            id: 21,
            kind: css_type,
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_w_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_w_val,
            value: CommandValue::Number(200.0),
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_h_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_h_val,
            value: CommandValue::Number(320.0),
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: nuxie_runtime::css_layout::keys::FLEX_DIRECTION,
            value: CommandValue::Unsigned(2),
        },
        Command::Create {
            id: 30,
            kind: t_box,
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Create {
            id: 31,
            kind: css_type,
            parent: Some(ObjectRef::Id(30)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(31),
            property: css_w_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(31),
            property: css_w_val,
            value: CommandValue::Number(180.0),
        },
        Command::Set {
            object: ObjectRef::Id(31),
            property: css_h_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(31),
            property: css_h_val,
            value: CommandValue::Number(40.0),
        },
        Command::Create {
            id: 32,
            kind: t_sem,
            parent: Some(ObjectRef::Id(30)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(32),
            property: 982,
            value: CommandValue::Unsigned(7),
        },
        Command::Set {
            object: ObjectRef::Id(32),
            property: 983,
            value: CommandValue::Text("Email".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(32),
            property: 1002,
            value: CommandValue::Bool(true),
        },
        Command::Create {
            id: 40,
            kind: t_text_input,
            parent: Some(ObjectRef::Id(30)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(40),
            property: 817,
            value: CommandValue::Text("hello@nuxie.ai".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(40),
            property: 489,
            value: CommandValue::Unsigned(64),
        },
        Command::Set {
            object: ObjectRef::Id(40),
            property: 222,
            value: CommandValue::Unsigned(2),
        },
        Command::Set {
            object: ObjectRef::Id(40),
            property: 1095,
            value: CommandValue::Bool(true),
        },
        Command::Create {
            id: 41,
            kind: t_text_style,
            parent: Some(ObjectRef::Id(40)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(41),
            property: 274,
            value: CommandValue::Number(17.0),
        },
        Command::Create {
            id: 42,
            kind: t_text_input_text,
            parent: Some(ObjectRef::Id(40)),
            after: None,
        },
        Command::Create {
            id: 43,
            kind: t_fill,
            parent: Some(ObjectRef::Id(42)),
            after: None,
        },
        Command::Create {
            id: 44,
            kind: t_solid,
            parent: Some(ObjectRef::Id(43)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(44),
            property: p_solid_color,
            value: CommandValue::Color(0xff11_2233),
        },
        Command::Create {
            id: 50,
            kind: t_text,
            parent: Some(ObjectRef::Id(30)),
            after: None,
        },
        Command::Create {
            id: 51,
            kind: t_text_style,
            parent: Some(ObjectRef::Id(50)),
            after: None,
        },
        Command::Create {
            id: 52,
            kind: t_fill,
            parent: Some(ObjectRef::Id(51)),
            after: None,
        },
        Command::Create {
            id: 53,
            kind: t_solid,
            parent: Some(ObjectRef::Id(52)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(53),
            property: p_solid_color,
            value: CommandValue::Color(0xff88_99aa),
        },
        Command::Create {
            id: 54,
            kind: t_text_run,
            parent: Some(ObjectRef::Id(50)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(54),
            property: 268,
            value: CommandValue::Text("Enter email".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(54),
            property: 272,
            value: CommandValue::Id(ObjectRef::Id(51)),
        },
        Command::Create {
            id: 57,
            kind: t_box,
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(30)),
        },
        Command::Create {
            id: 58,
            kind: css_type,
            parent: Some(ObjectRef::Id(57)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(58),
            property: css_w_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(58),
            property: css_w_val,
            value: CommandValue::Number(180.0),
        },
        Command::Set {
            object: ObjectRef::Id(58),
            property: css_h_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(58),
            property: css_h_val,
            value: CommandValue::Number(220.0),
        },
        Command::Create {
            id: 60,
            kind: t_box,
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(57)),
        },
        Command::Create {
            id: 61,
            kind: css_type,
            parent: Some(ObjectRef::Id(60)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(61),
            property: css_w_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(61),
            property: css_w_val,
            value: CommandValue::Number(180.0),
        },
        Command::Set {
            object: ObjectRef::Id(61),
            property: css_h_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(61),
            property: css_h_val,
            value: CommandValue::Number(40.0),
        },
        Command::Create {
            id: 62,
            kind: t_sem,
            parent: Some(ObjectRef::Id(60)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(62),
            property: 983,
            value: CommandValue::Text("Bottom CTA".to_owned()),
        },
    ];
    let nxcb = encode_commands(&commands).expect("encode stage5c2 nxcb");

    fn scene_obj_root() -> NuxSceneObject {
        NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: 0,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        }
    }
    fn scene_obj_id(created_id: u64) -> NuxSceneObject {
        NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: 0,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_ID,
            created_id,
        }
    }

    struct OneShot {
        bytes: Option<Vec<u8>>,
        status: Option<NuxStatus>,
        refusal: u32,
        problem: u32,
        command_index: usize,
    }
    unsafe extern "C" fn drive(
        context: *mut std::ffi::c_void,
        _round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        let state = unsafe { &mut *context.cast::<OneShot>() };
        if let Some(bytes) = state.bytes.take() {
            let target = scene_obj_root();
            let mut out = empty_outcome();
            let status = unsafe {
                nux_scene_writer_apply_commands(
                    writer,
                    &raw const target,
                    bytes.as_ptr(),
                    bytes.len(),
                    &raw mut out,
                )
            };
            state.status = Some(status);
            state.refusal = out.refusal;
            state.problem = out.problem;
            state.command_index = out.command_index;
        }
        NuxStatus::Ok
    }

    let callbacks = NuxRenderCallbacks {
        struct_size: std::mem::size_of::<NuxRenderCallbacks>() as u32,
        ..NuxRenderCallbacks::default()
    };
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_new_empty(400.0, 200.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
        assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);

        let mut one_shot = OneShot {
            bytes: Some(nxcb),
            status: None,
            refusal: u32::MAX,
            problem: 0,
            command_index: 0,
        };
        let drv = NuxPlayerDriver {
            struct_size: std::mem::size_of::<NuxPlayerDriver>() as u32,
            context: (&raw mut one_shot).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &drv), NuxStatus::Ok);

        let step_in = NuxPlayerStep {
            struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
            elapsed_seconds: 0.0,
            ..NuxPlayerStep::default()
        };
        let mut step_out = std::ptr::null_mut();
        assert_eq!(
            nux_player_step(player, &step_in, &mut step_out),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(
            one_shot.status,
            Some(NuxStatus::Ok),
            "apply_commands failed: refusal={} problem={} cmd_index={}",
            one_shot.refusal,
            one_shot.problem,
            one_shot.command_index
        );
        assert_eq!(one_shot.refusal, NUX_SCENE_COMMAND_REFUSAL_NONE);

        let obj30 = scene_obj_id(30);
        let mut frame = NuxIslandFrame {
            struct_size: std::mem::size_of::<NuxIslandFrame>() as u32,
            ..NuxIslandFrame::default()
        };
        let mut clips = [NuxIslandClip {
            struct_size: std::mem::size_of::<NuxIslandClip>() as u32,
            ..NuxIslandClip::default()
        }; 4];
        let mut clip_total = 0usize;
        assert_eq!(
            nux_player_island_frames(
                player,
                step_out,
                &obj30,
                1,
                &mut frame,
                clips.as_mut_ptr(),
                clips.len(),
                &mut clip_total,
            ),
            NuxStatus::Ok
        );
        assert_eq!(frame.visible, 1);
        assert_eq!(frame.placeable, 1);
        assert!((frame.frame_max_x - 180.0).abs() < 0.01);
        assert!((frame.frame_max_y - 40.0).abs() < 0.01);
        assert_eq!(clip_total, 1);
        assert_eq!(clips[0].bounded_x, 1);
        assert_eq!(clips[0].bounded_y, 1);
        assert!(clips[0].radii[0] > 0.0, "expected non-zero TL radius");

        let obj40 = scene_obj_id(40);
        let obj50 = scene_obj_id(50);
        let req = NuxTextFieldObjects {
            struct_size: std::mem::size_of::<NuxTextFieldObjects>() as u32,
            field: obj40,
            has_placeholder: 1,
            placeholder: obj50,
        };
        let mut look = NuxTextFieldLook {
            struct_size: std::mem::size_of::<NuxTextFieldLook>() as u32,
            ..NuxTextFieldLook::default()
        };
        assert_eq!(
            nux_player_text_fields(player, step_out, &req, 1, &mut look),
            NuxStatus::Ok
        );
        assert!((look.font_size - 17.0).abs() < 0.01);
        assert_eq!(look.color, 0xff11_2233);
        assert_eq!(look.has_placeholder, 1);
        assert_eq!(look.placeholder_color, 0xff88_99aa);
        assert_eq!(look.align, 2);
        assert_eq!(look.obscured, 1);
        assert_eq!(look.max_characters, 64);
        assert_eq!(look.disabled, 1);
        assert_eq!(look.value_length, "hello@nuxie.ai".len());
        assert_eq!(look.placeholder_length, "Enter email".len());

        let mut buf = [0u8; 64];
        let mut len = 0usize;
        assert_eq!(
            nux_player_scene_text_copy(
                player,
                step_out,
                &obj40,
                buf.as_mut_ptr(),
                buf.len(),
                &mut len,
            ),
            NuxStatus::Ok
        );
        assert_eq!(&buf[..len], b"hello@nuxie.ai");
        assert_eq!(
            nux_player_scene_text_copy(
                player,
                step_out,
                &obj50,
                buf.as_mut_ptr(),
                buf.len(),
                &mut len,
            ),
            NuxStatus::Ok
        );
        assert_eq!(&buf[..len], b"Enter email");

        let mut sched1 = NuxPlayerSchedulingInfo::default();
        assert_eq!(
            nux_player_step_result_scheduling(step_out, &mut sched1),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_acknowledge_presented(player, sched1.render_revision),
            NuxStatus::Ok
        );
        let mut snapshot = std::ptr::null_mut();
        assert_eq!(
            nux_player_semantic_snapshot(player, &mut snapshot),
            NuxStatus::Ok
        );
        let mut sinfo = NuxSemanticSnapshotInfo {
            struct_size: std::mem::size_of::<NuxSemanticSnapshotInfo>() as u32,
            ..NuxSemanticSnapshotInfo::default()
        };
        assert_eq!(
            nux_semantic_snapshot_info(snapshot, &mut sinfo),
            NuxStatus::Ok
        );
        assert_eq!(sinfo.node_count, 2);
        assert_eq!(sinfo.scroll_region_count, 1);

        let mut region = NuxScrollRegionView {
            struct_size: std::mem::size_of::<NuxScrollRegionView>() as u32,
            ..NuxScrollRegionView::default()
        };
        assert_eq!(
            nux_semantic_snapshot_scroll_region(snapshot, 0, &mut region),
            NuxStatus::Ok
        );
        assert!(region.range_y > 100.0);
        assert_ne!(
            region.can_scroll & (1 << 1),
            0,
            "scroller should scroll down"
        );

        let obj60 = scene_obj_id(60);
        let mut node60_id = 0u32;
        assert_eq!(
            nux_player_semantic_node_for_object(player, snapshot, &obj60, &mut node60_id),
            NuxStatus::Ok
        );
        assert_ne!(node60_id, 0);

        let mut moved = false;
        assert_eq!(
            nux_player_reveal_semantic_node(player, snapshot, node60_id, &mut moved),
            NuxStatus::Ok
        );
        assert!(moved, "off-screen semantic node 60 must scroll into view");
        assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);

        let mut step2 = std::ptr::null_mut();
        assert_eq!(nux_player_step(player, &step_in, &mut step2), NuxStatus::Ok);
        let mut sched2 = NuxPlayerSchedulingInfo::default();
        assert_eq!(
            nux_player_step_result_scheduling(step2, &mut sched2),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_acknowledge_presented(player, sched2.render_revision),
            NuxStatus::Ok
        );
        let mut snapshot2 = std::ptr::null_mut();
        assert_eq!(
            nux_player_semantic_snapshot(player, &mut snapshot2),
            NuxStatus::Ok
        );
        let mut moved2 = false;
        assert_eq!(
            nux_player_scroll_region_by(player, snapshot2, 0, 0.0, 50.0, &mut moved2),
            NuxStatus::Ok
        );
        assert!(
            moved2,
            "scroll_region_by upward delta must move scrolled region"
        );

        assert_eq!(nux_semantic_snapshot_free(snapshot2), NuxStatus::Ok);
        assert_eq!(nux_player_step_result_free(step2), NuxStatus::Ok);
        assert_eq!(nux_player_step_result_free(step_out), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[test]
fn empty_file_capi_engine_video_semantic_actions_and_text_geometry() {
    use crate::semantic_snapshot::{
        NuxSemanticNodeView, NuxSemanticSnapshotInfo, nux_player_enable_semantics,
        nux_player_queue_semantic_action, nux_player_semantic_node_for_text_run,
        nux_player_semantic_snapshot, nux_semantic_snapshot_free, nux_semantic_snapshot_info,
        nux_semantic_snapshot_node,
    };
    use crate::text_geometry::{
        NuxTextInputGeometry, NuxTextRunGeometry, nux_player_text_input_geometry,
        nux_player_text_run_geometry,
    };
    use crate::video::{
        NuxVideoAction, NuxVideoCaptionCue, NuxVideoEvent, NuxVideoInfo, NuxVideoMediaEvent,
        NuxVideoState, nux_player_video_caption, nux_player_video_command,
        nux_player_video_is_visible, nux_player_video_next_event,
        nux_player_video_next_media_event, nux_player_video_readiness,
        nux_player_video_set_captions, nux_player_video_set_event_mask,
        nux_player_video_set_loop_range, nux_player_video_state, nux_player_video_step,
        nux_player_visit_videos,
    };
    use crate::*;
    use nuxie::page_player::{Command, CommandValue, ObjectRef, command_buffer::encode_commands};

    let css_type = nuxie_runtime::css_layout::keys::LAYOUT_CSS_STYLE;
    let css_w_kind = nuxie_runtime::css_layout::keys::WIDTH_KIND;
    let css_w_val = css_w_kind + 1;
    let css_h_kind = nuxie_runtime::css_layout::keys::HEIGHT_KIND;
    let css_h_val = css_h_kind + 1;
    let css_pressable = nuxie_runtime::css_layout::keys::PRESSABLE;
    let t_box = nuxie_schema::definition_by_name("LayoutComponent")
        .expect("LayoutComponent")
        .type_key
        .int;
    let t_video = nuxie_schema::definition_by_name("Video")
        .expect("Video")
        .type_key
        .int;
    let t_sem = nuxie_schema::definition_by_name("SemanticData")
        .expect("SemanticData")
        .type_key
        .int;
    let t_text = nuxie_schema::definition_by_name("Text")
        .expect("Text")
        .type_key
        .int;
    let t_text_style = nuxie_schema::definition_by_name("TextStyle")
        .expect("TextStyle")
        .type_key
        .int;
    let t_text_run = nuxie_schema::definition_by_name("TextValueRun")
        .expect("TextValueRun")
        .type_key
        .int;
    let t_text_input = nuxie_schema::definition_by_name("TextInput")
        .expect("TextInput")
        .type_key
        .int;

    let commands = vec![
        // Box 10: pressable CTA + Video child + SemanticData
        Command::Create {
            id: 10,
            kind: t_box,
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: css_type,
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_w_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_w_val,
            value: CommandValue::Number(160.0),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_h_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_h_val,
            value: CommandValue::Number(90.0),
        },
        Command::Set {
            object: ObjectRef::Id(11),
            property: css_pressable,
            value: CommandValue::Unsigned(1),
        },
        Command::Create {
            id: 12,
            kind: t_sem,
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: 982,
            value: CommandValue::Unsigned(1), // Button
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: 983,
            value: CommandValue::Text("Play CTA".to_owned()),
        },
        Command::Create {
            id: 15,
            kind: t_video,
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(15),
            property: 4, // Component.name
            value: CommandValue::Text("hero_video".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(15),
            property: 206, // Image.assetId
            value: CommandValue::Asset("hero.mp4".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(15),
            property: 60003, // autoplay
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(15),
            property: 60004, // loop
            value: CommandValue::Bool(true),
        },
        Command::Set {
            object: ObjectRef::Id(15),
            property: 60011, // readiness: wait
            value: CommandValue::Unsigned(1),
        },
        // Box 20: TextField semantic node + named TextInput + named TextValueRun
        Command::Create {
            id: 20,
            kind: t_box,
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(10)),
        },
        Command::Create {
            id: 21,
            kind: css_type,
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_w_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_w_val,
            value: CommandValue::Number(180.0),
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_h_kind,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(21),
            property: css_h_val,
            value: CommandValue::Number(40.0),
        },
        Command::Create {
            id: 22,
            kind: t_sem,
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: 982,
            value: CommandValue::Unsigned(7), // TextField
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: 983,
            value: CommandValue::Text("Name field".to_owned()),
        },
        Command::Create {
            id: 25,
            kind: t_text_input,
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(25),
            property: 4, // Component.name
            value: CommandValue::Text("name_input".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(25),
            property: 1095, // obscured
            value: CommandValue::Bool(true),
        },
        Command::Create {
            id: 30,
            kind: t_text,
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Create {
            id: 31,
            kind: t_text_style,
            parent: Some(ObjectRef::Id(30)),
            after: None,
        },
        Command::Create {
            id: 32,
            kind: t_text_run,
            parent: Some(ObjectRef::Id(30)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(32),
            property: 4, // Component.name
            value: CommandValue::Text("name_run".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(32),
            property: 268,
            value: CommandValue::Text("Alice".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(32),
            property: 272,
            value: CommandValue::Id(ObjectRef::Id(31)),
        },
    ];
    let nxcb = encode_commands(&commands).expect("encode stage5c3 nxcb");

    fn str_view(s: &str) -> NuxStringView {
        NuxStringView {
            data: s.as_ptr().cast(),
            len: s.len(),
        }
    }
    fn scene_obj_root() -> NuxSceneObject {
        NuxSceneObject {
            struct_size: size_of_u32::<NuxSceneObject>(),
            local_id: 0,
            path: std::ptr::null(),
            path_len: 0,
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        }
    }

    struct OneShot {
        bytes: Option<Vec<u8>>,
        status: Option<NuxStatus>,
    }
    unsafe extern "C" fn drive(
        context: *mut std::ffi::c_void,
        _round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        let state = unsafe { &mut *context.cast::<OneShot>() };
        if let Some(bytes) = state.bytes.take() {
            let target = scene_obj_root();
            let mut out = empty_outcome();
            state.status = Some(unsafe {
                nux_scene_writer_apply_commands(
                    writer,
                    &raw const target,
                    bytes.as_ptr(),
                    bytes.len(),
                    &raw mut out,
                )
            });
        }
        NuxStatus::Ok
    }

    unsafe extern "C" fn visit_video_cb(
        user_data: *mut std::ffi::c_void,
        info: *const NuxVideoInfo,
    ) {
        let out = unsafe { &mut *user_data.cast::<Vec<(usize, String, u32)>>() };
        let info = unsafe { &*info };
        let name = if info.component_name.data.is_null() {
            String::new()
        } else {
            let slice = unsafe {
                std::slice::from_raw_parts(
                    info.component_name.data.cast::<u8>(),
                    info.component_name.len,
                )
            };
            String::from_utf8_lossy(slice).into_owned()
        };
        out.push((info.component_id, name, info.wants_play));
    }

    unsafe extern "C" fn action_cb(
        user_data: *mut std::ffi::c_void,
        action: *const NuxVideoAction,
    ) {
        let out = unsafe { &mut *user_data.cast::<Vec<u32>>() };
        out.push(unsafe { (*action).kind });
    }

    unsafe extern "C" fn caption_cb(
        user_data: *mut std::ffi::c_void,
        lang: NuxStringView,
        text: NuxStringView,
    ) {
        let out = unsafe { &mut *user_data.cast::<(String, String)>() };
        let l = unsafe { std::slice::from_raw_parts(lang.data.cast::<u8>(), lang.len) };
        let t = unsafe { std::slice::from_raw_parts(text.data.cast::<u8>(), text.len) };
        *out = (
            String::from_utf8_lossy(l).into_owned(),
            String::from_utf8_lossy(t).into_owned(),
        );
    }

    let callbacks = NuxRenderCallbacks {
        struct_size: std::mem::size_of::<NuxRenderCallbacks>() as u32,
        ..NuxRenderCallbacks::default()
    };
    let mut file = std::ptr::null_mut();
    let mut instance = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_file_new_empty(400.0, 200.0, &callbacks, &mut file),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_file_register_video(
                file,
                str_view("hero.mp4"),
                std::ptr::null(),
                0,
                str_view("hero.mp4"),
                str_view("video/mp4"),
                160.0,
                90.0,
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut instance),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
        assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);

        let mut one_shot = OneShot {
            bytes: Some(nxcb),
            status: None,
        };
        let drv = NuxPlayerDriver {
            struct_size: std::mem::size_of::<NuxPlayerDriver>() as u32,
            context: (&raw mut one_shot).cast(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &drv), NuxStatus::Ok);
        let step_in = NuxPlayerStep {
            struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
            elapsed_seconds: 0.0,
            ..NuxPlayerStep::default()
        };
        let mut step1 = std::ptr::null_mut();
        assert_eq!(nux_player_step(player, &step_in, &mut step1), NuxStatus::Ok);
        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(one_shot.status, Some(NuxStatus::Ok));

        // 1. Video lifecycle over nux-engine backend.
        let mut visited: Vec<(usize, String, u32)> = Vec::new();
        assert_eq!(
            nux_player_visit_videos(player, Some(visit_video_cb), (&raw mut visited).cast()),
            NuxStatus::Ok
        );
        assert_eq!(visited.len(), 1);
        let video_id = visited[0].0;
        assert_eq!(visited[0].1, "hero_video");
        assert_eq!(visited[0].2, 1);

        let mut readiness = 99u32;
        assert_eq!(
            nux_player_video_readiness(player, video_id, 0.0, 5.0, 0, &mut readiness),
            NuxStatus::Ok
        );
        assert_eq!(readiness, 0); // Waiting before frame

        assert_eq!(
            nux_player_video_set_event_mask(player, video_id, 0x1f),
            NuxStatus::Ok
        );
        let mut actions: Vec<u32> = Vec::new();
        assert_eq!(
            nux_player_video_step(
                player,
                video_id,
                1, // ready
                0,
                12.5,
                Some(action_cb),
                (&raw mut actions).cast(),
            ),
            NuxStatus::Ok
        );
        assert!(actions.contains(&0)); // Play action emitted

        let mut vstate = NuxVideoState::default();
        assert_eq!(
            nux_player_video_state(player, video_id, &mut vstate),
            NuxStatus::Ok
        );
        assert_eq!(vstate.has_source, 1);
        assert_eq!(vstate.has_duration, 1);
        assert!((vstate.duration_seconds - 12.5).abs() < 0.01);
        assert_eq!(vstate.looping, 1);

        let mut mev = NuxVideoMediaEvent::default();
        assert_eq!(
            nux_player_video_next_media_event(player, video_id, &mut mev),
            NuxStatus::Ok
        );
        assert_eq!(mev.kind, 4); // DurationChange

        let cue = NuxVideoCaptionCue {
            start_seconds: 0.0,
            end_seconds: 5.0,
            text: str_view("Hello captions"),
        };
        assert_eq!(
            nux_player_video_set_captions(player, video_id, str_view("en"), &cue, 1),
            NuxStatus::Ok
        );
        let mut cap = (String::new(), String::new());
        assert_eq!(
            nux_player_video_caption(player, video_id, Some(caption_cb), (&raw mut cap).cast()),
            NuxStatus::Ok
        );
        assert_eq!(cap.0, "en");
        assert_eq!(cap.1, "Hello captions");

        assert_eq!(
            nux_player_video_set_loop_range(player, video_id, 1.0, 4.0),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_command(player, video_id, 1, 0.0, 0),
            NuxStatus::Ok
        );
        let mut ev = NuxVideoEvent {
            kind: 99,
            state: 99,
        };
        assert_eq!(
            nux_player_video_next_event(player, video_id, &mut ev),
            NuxStatus::Ok
        );
        assert_eq!(ev.kind, 0); // State change event

        let mut visible = 99u32;
        assert_eq!(
            nux_player_video_is_visible(player, video_id, 0.0, 0.0, 200.0, 200.0, &mut visible),
            NuxStatus::Ok
        );

        // 2. Step to establish clean revision, then test text_run_geometry,
        //    semantic_node_for_text_run, text_input_geometry, and queue_semantic_action!
        let mut step2 = std::ptr::null_mut();
        assert_eq!(nux_player_step(player, &step_in, &mut step2), NuxStatus::Ok);
        let mut run_geom = NuxTextRunGeometry {
            struct_size: std::mem::size_of::<NuxTextRunGeometry>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_player_text_run_geometry(player, step2, str_view("name_run"), &mut run_geom),
            NuxStatus::Ok
        );
        assert_eq!(run_geom.has_layout_ancestor, 1);
        assert!((run_geom.layout_ancestor_max_x - 180.0).abs() < 0.01);

        let mut sched2 = NuxPlayerSchedulingInfo::default();
        assert_eq!(
            nux_player_step_result_scheduling(step2, &mut sched2),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_acknowledge_presented(player, sched2.render_revision),
            NuxStatus::Ok
        );
        let mut snapshot = std::ptr::null_mut();
        assert_eq!(
            nux_player_semantic_snapshot(player, &mut snapshot),
            NuxStatus::Ok
        );
        let mut sinfo = NuxSemanticSnapshotInfo {
            struct_size: std::mem::size_of::<NuxSemanticSnapshotInfo>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_semantic_snapshot_info(snapshot, &mut sinfo),
            NuxStatus::Ok
        );
        assert_eq!(sinfo.node_count, 2);

        let mut btn_view = NuxSemanticNodeView {
            struct_size: std::mem::size_of::<NuxSemanticNodeView>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_semantic_snapshot_node(snapshot, 0, &mut btn_view),
            NuxStatus::Ok
        );
        assert_ne!(
            btn_view.actions & 1,
            0,
            "pressable semantic node must expose tap action"
        );

        let mut field_node_id = 0u32;
        assert_eq!(
            nux_player_semantic_node_for_text_run(
                player,
                snapshot,
                str_view("name_run"),
                &mut field_node_id,
            ),
            NuxStatus::Ok
        );
        assert_ne!(field_node_id, 0);

        let mut ti_geom = NuxTextInputGeometry {
            struct_size: std::mem::size_of::<NuxTextInputGeometry>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_player_text_input_geometry(
                player,
                snapshot,
                field_node_id,
                str_view("name_input"),
                &mut ti_geom,
            ),
            NuxStatus::Ok
        );
        assert_eq!(ti_geom.obscured, 1);
        assert_eq!(ti_geom.has_layout_ancestor, 1);

        assert_eq!(
            nux_player_queue_semantic_action(player, snapshot, btn_view.id, 0),
            NuxStatus::Ok
        );

        assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
        assert_eq!(nux_player_step_result_free(step2), NuxStatus::Ok);
        assert_eq!(nux_player_step_result_free(step1), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}
