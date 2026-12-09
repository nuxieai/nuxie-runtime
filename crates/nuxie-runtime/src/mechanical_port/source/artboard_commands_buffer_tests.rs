//! Our layer (UNIV-7604): the byte form of a batch
//! (`page_player::command_buffer`). Every command and value kind goes
//! there and back; each malformation is refused whole with its code, its
//! byte and its record, and changes nothing; mutated buffers are refused
//! whole or applied whole and never panic; and a batch as bytes answers
//! and builds exactly as the same batch as values, over every source the
//! oracles qualify. (Every oracle and test that applies through
//! `Live::apply` takes the bytes route as well.)
use super::driver_tests::Page;
use super::*;
use crate::page_player::CommandRefusal;
use crate::page_player::command_buffer::{
    DecodeError, DecodeProblem, HEADER_LEN, MAGIC, REVISION, SCHEMA_DIGEST, decode_commands,
    encode_commands, refusal,
};
use std::collections::BTreeSet;

/// One of each command kind, value kind and reference kind, with and
/// without `after`, text and bytes of every padding.
fn every_kind() -> Vec<Command> {
    let set = |value| Command::Set {
        object: ObjectRef::Id(7),
        property: 0xbeef,
        value,
    };
    vec![
        Command::Create {
            id: 7,
            kind: LAYOUT_COMPONENT,
            parent: Some(ObjectRef::Loaded(3)),
            after: None,
        },
        Command::Create {
            id: CommandId::MAX,
            kind: u16::MAX,
            parent: Some(ObjectRef::Id(1 << 32)),
            after: Some(ObjectRef::Loaded(u32::MAX)),
        },
        set(CommandValue::Number(-0.0)),
        set(CommandValue::Number(f32::NAN)),
        set(CommandValue::Number(f32::INFINITY)),
        set(CommandValue::Number(1.5e-42)),
        set(CommandValue::Unsigned(u32::MAX)),
        set(CommandValue::Bool(false)),
        set(CommandValue::Bool(true)),
        set(CommandValue::Color(0x80ff_2010)),
        set(CommandValue::Text(String::new())),
        set(CommandValue::Text("a".to_owned())),
        set(CommandValue::Text("ab".to_owned())),
        set(CommandValue::Text("abc".to_owned())),
        set(CommandValue::Text("é漢🙂".to_owned())),
        set(CommandValue::Bytes(Vec::new())),
        set(CommandValue::Bytes(vec![0])),
        set(CommandValue::Bytes(vec![0, 255, 0, 255, 0])),
        set(CommandValue::Id(ObjectRef::Loaded(0))),
        set(CommandValue::Id(ObjectRef::Id(0))),
        set(CommandValue::Asset(String::new())),
        set(CommandValue::Asset("face".to_owned())),
        Command::Drop {
            element: ObjectRef::Loaded(6),
            exit: None,
        },
        Command::Drop {
            element: ObjectRef::Id(u64::from(u32::MAX) + 9),
            exit: None,
        },
        Command::Move {
            id: ObjectRef::Loaded(16),
            parent: ObjectRef::Id(7),
            after: None,
        },
        Command::Move {
            id: ObjectRef::Id(8),
            parent: ObjectRef::Loaded(3),
            after: Some(ObjectRef::Id(9)),
        },
        // Stage 3e: the parts of a motion's definition, `Play`, `End` and a
        // `Drop` with an exit. A part with an `after` decodes; the engine
        // refuses it (`DefinitionHasParent`).
        Command::Create {
            id: 11,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Create {
            id: CommandId::MAX - 1,
            kind: 0,
            parent: None,
            after: Some(ObjectRef::Id(1 << 40)),
        },
        Command::Play {
            motion: CommandId::MAX,
            definition: ObjectRef::Id(11),
            targets: Vec::new(),
        },
        Command::Play {
            motion: 3,
            definition: ObjectRef::Loaded(5),
            targets: vec![
                Some(ObjectRef::Id(1 << 40)),
                None,
                Some(ObjectRef::Loaded(u32::MAX)),
            ],
        },
        Command::End { motion: 3 },
        Command::End {
            motion: CommandId::MAX,
        },
        Command::Drop {
            element: ObjectRef::Id(7),
            exit: Some((ObjectRef::Id(11), Vec::new())),
        },
        Command::Drop {
            element: ObjectRef::Loaded(6),
            exit: Some((ObjectRef::Id(11), vec![Some(ObjectRef::Id(7)), None])),
        },
        Command::PlayFollow {
            motion: CommandId::MAX - 2,
            definition: ObjectRef::Id(11),
            targets: Vec::new(),
            source: None,
        },
        Command::PlayFollow {
            motion: 4,
            definition: ObjectRef::Loaded(5),
            targets: vec![
                Some(ObjectRef::Id(1 << 40)),
                None,
                Some(ObjectRef::Loaded(u32::MAX)),
            ],
            source: Some(ObjectRef::Id(1 << 35)),
        },
        Command::BindSource {
            motion: 4,
            source: None,
        },
        Command::BindSource {
            motion: CommandId::MAX - 2,
            source: Some(ObjectRef::Loaded(9)),
        },
        Command::Bind {
            motion: 5003,
            slot: 2,
            object: ObjectRef::Id(100),
        },
        Command::Input {
            motion: 5003,
            input: 1001,
            value: CommandValue::Bool(true),
        },
        Command::Input {
            motion: 5003,
            input: 1002,
            value: CommandValue::Number(f32::from_bits(0x7fc0_1234)),
        },
        Command::Fire {
            motion: 5003,
            input: 1003,
        },
        Command::Sleep {
            ids: vec![
                ObjectRef::Loaded(7),
                ObjectRef::Id(100),
                ObjectRef::Id(5001),
            ],
            asleep: true,
        },
        Command::Sleep {
            ids: vec![],
            asleep: false,
        },
        Command::BeginFlights {
            flights: vec![
                SurfaceFlight {
                    record: ObjectRef::Id(6001),
                    element: ObjectRef::Id(100),
                    from: ObjectRef::Id(100),
                    to: ObjectRef::Id(200),
                    anchor: ObjectRef::Id(200),
                    from_row_root: Some(ObjectRef::Id(10)),
                    to_row_root: Some(ObjectRef::Id(20)),
                },
                SurfaceFlight {
                    record: ObjectRef::Id(6002),
                    element: ObjectRef::Id(200),
                    from: ObjectRef::Id(100),
                    to: ObjectRef::Id(200),
                    anchor: ObjectRef::Id(200),
                    from_row_root: None,
                    to_row_root: None,
                },
            ],
        },
        Command::BeginFlights { flights: vec![] },
        Command::EndFlights,
    ]
}

/// Which record a command takes, one name for each command and form. A
/// command added to `Command` does not compile here until it is named, and
/// `every_command_and_value_kind_round_trips` then fails until the encoder
/// writes it: the encoder refuses no command.
fn form(command: &Command) -> &'static str {
    match command {
        Command::Create {
            parent: Some(_), ..
        } => "create",
        Command::Create { parent: None, .. } => "definition part",
        Command::Set { .. } => "set",
        Command::Drop { exit: None, .. } => "drop",
        Command::Drop { exit: Some(_), .. } => "drop with an exit",
        Command::Move { .. } => "move",
        Command::Play { .. } => "play",
        Command::PlayFollow { .. } => "play follow",
        Command::BindSource { .. } => "bind source",
        Command::End { .. } => "end",
        Command::Bind { .. } => "bind",
        Command::Input { .. } => "input",
        Command::Fire { .. } => "fire",
        Command::Sleep { .. } => "sleep",
        Command::BeginFlights { .. } => "begin flights",
        Command::EndFlights => "end flights",
    }
}

/// Every form `form` names.
const FORMS: [&str; 16] = [
    "create",
    "definition part",
    "set",
    "drop",
    "drop with an exit",
    "move",
    "play",
    "play follow",
    "bind source",
    "end",
    "bind",
    "input",
    "fire",
    "sleep",
    "begin flights",
    "end flights",
];

/// The forms `commands` holds.
fn forms(commands: &[Command]) -> BTreeSet<&'static str> {
    commands.iter().map(form).collect()
}

/// Whether two batches are the same, numbers compared bit for bit.
fn same_bits(a: &[Command], b: &[Command]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (
                Command::Set {
                    object: a_object,
                    property: a_property,
                    value: CommandValue::Number(a_number),
                },
                Command::Set {
                    object: b_object,
                    property: b_property,
                    value: CommandValue::Number(b_number),
                },
            ) => {
                a_object == b_object
                    && a_property == b_property
                    && a_number.to_bits() == b_number.to_bits()
            }
            (
                Command::Input {
                    motion: a_motion,
                    input: a_input,
                    value: CommandValue::Number(a_number),
                },
                Command::Input {
                    motion: b_motion,
                    input: b_input,
                    value: CommandValue::Number(b_number),
                },
            ) => {
                a_motion == b_motion
                    && a_input == b_input
                    && a_number.to_bits() == b_number.to_bits()
            }
            (a, b) => a == b,
        })
}

/// Every command kind and value kind decodes to what was encoded, bit for
/// bit, each record four-aligned and as long as its contents. Every form a
/// command takes is among them, so the buffer carries every batch the
/// engine takes.
#[test]
fn every_command_and_value_kind_round_trips() {
    let commands = every_kind();
    assert_eq!(forms(&commands), BTreeSet::from(FORMS));
    let bytes = encode_commands(&commands).expect("encodes");
    let decoded = decode_commands(&bytes).expect("decodes");
    assert!(same_bits(&decoded, &commands), "{decoded:?}");
    assert_eq!(encode_commands(&decoded).expect("encodes again"), bytes);
    // Each command alone, so each record's length is seen.
    let lengths: Vec<usize> = commands
        .iter()
        .map(|command| {
            encode_commands(std::slice::from_ref(command))
                .expect("encodes")
                .len()
                - HEADER_LEN
        })
        .collect();
    assert_eq!(
        lengths,
        [
            44, 44, 28, 28, 28, 28, 28, 28, 28, 28, 28, 32, 32, 32, 40, 28, 32, 36, 36, 36, 28, 32,
            20, 20, 44, 44, 44, 44, 32, 68, 16, 16, 36, 60, 44, 80, 28, 28, 32, 32, 32, 24, 52, 16
        ]
    );
    let empty = encode_commands(&[]).expect("encodes");
    assert_eq!(empty.len(), HEADER_LEN);
    assert_eq!(decode_commands(&empty), Ok(Vec::new()));
}

/// A command id past 32 bits goes through bytes and the engine whole: an
/// element created with ids above `u32::MAX` is named by them in a later
/// `Set`, `Move` and `Drop`, and the receipts give them back unchanged.
#[test]
fn an_id_past_32_bits_round_trips_through_bytes_and_the_engine() {
    let id: CommandId = u64::from(u32::MAX) + 1_000;
    let commands = box_commands(id, ObjectRef::Loaded(3), Some(ObjectRef::Loaded(6)), 0);
    let bytes = encode_commands(&commands).expect("encodes");
    assert_eq!(decode_commands(&bytes), Ok(commands.clone()));
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let created = live.apply(&commands).expect("created");
    assert_eq!(created.created, (id..id + 5).collect::<Vec<_>>());
    assert!(live.object(id).is_alive());
    let moved = live
        .apply(&[
            Command::Set {
                object: ObjectRef::Id(id + 4),
                property: key("SolidColor", "colorValue"),
                value: CommandValue::Color(fixtures::GREEN),
            },
            Command::Move {
                id: ObjectRef::Id(id),
                parent: ObjectRef::Loaded(3),
                after: Some(ObjectRef::Loaded(16)),
            },
        ])
        .expect("set and moved");
    assert_eq!(moved.moved, [ObjectRef::Id(id)]);
    let dropped = live
        .apply(&[Command::Drop {
            element: ObjectRef::Id(id),
            exit: None,
        }])
        .expect("dropped");
    assert_eq!(
        dropped.dropped,
        (id..id + 5).map(ObjectRef::Id).collect::<Vec<_>>()
    );
    assert_eq!(
        live.apply(&commands[..1])
            .map(|_| ())
            .map_err(|error| error.problem),
        Err(BatchProblem::IdNotAboveMark { id, mark: id + 4 })
    );
    assert_eq!(
        live.root
            .with_downcast::<Artboard, _>(Artboard::command_id_mark)
            .flatten(),
        Some(id + 4),
        "the mark holds an id past 32 bits"
    );
}

/// The layout, byte for byte, of a small batch: what a producer in another
/// language writes.
#[test]
fn a_buffer_is_laid_out_as_documented() {
    let width = key("LayoutCssStyle", "width");
    let bytes = encode_commands(&[
        Command::Drop {
            element: ObjectRef::Loaded(6),
            exit: None,
        },
        Command::Set {
            object: ObjectRef::Id(100),
            property: width,
            value: CommandValue::Text("ab".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Loaded(8),
            property: width,
            value: CommandValue::Number(60.0),
        },
    ])
    .expect("encodes");
    let mut expected = Vec::new();
    expected.extend_from_slice(b"NXCB");
    expected.extend_from_slice(&[1, 0, 0, 0]);
    expected.extend_from_slice(&(24u64 + 20 + 32 + 28).to_le_bytes());
    expected.extend_from_slice(&SCHEMA_DIGEST.to_le_bytes());
    expected.extend_from_slice(&[3, 0, 0, 0, 20, 0, 0, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
    expected.extend_from_slice(&[
        2, 0, 0, 0, 32, 0, 0, 0, 2, 0, 0, 0, 100, 0, 0, 0, 0, 0, 0, 0,
    ]);
    expected.extend_from_slice(&width.to_le_bytes());
    expected.extend_from_slice(&[5, 0, 2, 0, 0, 0, b'a', b'b', 0, 0]);
    expected.extend_from_slice(&[2, 0, 0, 0, 28, 0, 0, 0, 1, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0]);
    expected.extend_from_slice(&width.to_le_bytes());
    expected.extend_from_slice(&[1, 0]);
    expected.extend_from_slice(&60.0f32.to_bits().to_le_bytes());
    assert_eq!(bytes, expected);
    assert_eq!(&bytes[..4], &MAGIC);
    assert_eq!(REVISION, 1);
}

/// The records stage 3e adds, byte for byte: a definition part is a
/// `Create` whose parent is none; `Play` (tag 5) is its motion id, its
/// definition, a target count and the targets; `End` (tag 6) is its motion
/// id; a `Drop` with an exit is the drop's record followed by the exit's
/// definition, count and targets. A record that was already there keeps its
/// bytes (`a_buffer_is_laid_out_as_documented`).
#[test]
fn the_motion_records_are_laid_out_as_documented() {
    let bytes = encode_commands(&[
        Command::Create {
            id: 0x0102_0304_0506_0708,
            kind: 31,
            parent: None,
            after: None,
        },
        Command::Play {
            motion: 9,
            definition: ObjectRef::Id(0x0102_0304_0506_0708),
            targets: vec![Some(ObjectRef::Loaded(6)), None],
        },
        Command::End { motion: 9 },
        Command::Drop {
            element: ObjectRef::Loaded(11),
            exit: Some((ObjectRef::Id(1000), vec![Some(ObjectRef::Id(1 << 33))])),
        },
    ])
    .expect("encodes");
    let reference = |kind: u32, value: u64| {
        let mut bytes = kind.to_le_bytes().to_vec();
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes
    };
    let mut expected = Vec::new();
    expected.extend_from_slice(b"NXCB");
    expected.extend_from_slice(&[1, 0, 0, 0]);
    expected.extend_from_slice(&(24u64 + 44 + 56 + 16 + 48).to_le_bytes());
    expected.extend_from_slice(&SCHEMA_DIGEST.to_le_bytes());
    // A definition part: a create with no parent and no after.
    expected.extend_from_slice(&[1, 0, 0, 0, 44, 0, 0, 0]);
    expected.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    expected.extend_from_slice(&[31, 0, 0, 0]);
    expected.extend(reference(0, 0));
    expected.extend(reference(0, 0));
    // Play: motion 9, definition, two targets, the second slot empty.
    expected.extend_from_slice(&[5, 0, 0, 0, 56, 0, 0, 0]);
    expected.extend_from_slice(&9u64.to_le_bytes());
    expected.extend(reference(2, 0x0102_0304_0506_0708));
    expected.extend_from_slice(&2u32.to_le_bytes());
    expected.extend(reference(1, 6));
    expected.extend(reference(0, 0));
    // End: motion 9.
    expected.extend_from_slice(&[6, 0, 0, 0, 16, 0, 0, 0]);
    expected.extend_from_slice(&9u64.to_le_bytes());
    // Drop with an exit: the element, then the exit.
    expected.extend_from_slice(&[3, 0, 0, 0, 48, 0, 0, 0]);
    expected.extend(reference(1, 11));
    expected.extend(reference(2, 1000));
    expected.extend_from_slice(&1u32.to_le_bytes());
    expected.extend(reference(2, 1 << 33));
    assert_eq!(bytes, expected);
}

/// The batch the refusal table mutates, on `fixtures::flex_row`: a create
/// (bytes 24 to 68), a text set (68 to 100), a number set (100 to 128), a
/// drop (128 to 148) and a move (148 to 192).
fn table_base() -> Vec<u8> {
    let bytes = encode_commands(&[
        Command::Create {
            id: 100,
            kind: LAYOUT_COMPONENT,
            parent: Some(ObjectRef::Loaded(3)),
            after: Some(ObjectRef::Loaded(6)),
        },
        Command::Set {
            object: ObjectRef::Id(100),
            property: key("LayoutComponent", "name"),
            value: CommandValue::Text("ab".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Loaded(8),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(60.0),
        },
        Command::Drop {
            element: ObjectRef::Loaded(11),
            exit: None,
        },
        Command::Move {
            id: ObjectRef::Loaded(16),
            parent: ObjectRef::Loaded(3),
            after: None,
        },
    ])
    .expect("encodes");
    assert_eq!(bytes.len(), 192);
    bytes
}

fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// Write the buffer's own length into its header.
fn fix_length(bytes: &mut [u8]) {
    let length = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&length.to_le_bytes());
}

type Mutation = fn(&mut Vec<u8>);

/// Each malformation of the table's base, with the byte, the record and
/// the problem it is refused with.
fn malformations() -> Vec<(&'static str, Mutation, usize, Option<usize>, DecodeProblem)> {
    let digest_flipped = SCHEMA_DIGEST ^ 1;
    vec![
        (
            "empty",
            |bytes| bytes.clear(),
            0,
            None,
            DecodeProblem::TooShort { length: 0 },
        ),
        (
            "shorter than a header",
            |bytes| bytes.truncate(23),
            0,
            None,
            DecodeProblem::TooShort { length: 23 },
        ),
        (
            "another magic",
            |bytes| bytes[3] = b'C',
            0,
            None,
            DecodeProblem::BadMagic,
        ),
        (
            "another revision",
            |bytes| put_u16(bytes, 4, 2),
            4,
            None,
            DecodeProblem::UnknownRevision(2),
        ),
        (
            "a reserved header byte",
            |bytes| bytes[7] = 1,
            6,
            None,
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a header length past the end",
            |bytes| bytes[8] += 4,
            8,
            None,
            DecodeProblem::LengthMismatch {
                declared: 196,
                actual: 192,
            },
        ),
        (
            "bytes past the header's length",
            |bytes| bytes.extend_from_slice(&[0; 4]),
            8,
            None,
            DecodeProblem::LengthMismatch {
                declared: 192,
                actual: 196,
            },
        ),
        (
            "another schema",
            |bytes| bytes[16] ^= 1,
            16,
            None,
            DecodeProblem::SchemaMismatch {
                buffer: digest_flipped,
                runtime: SCHEMA_DIGEST,
            },
        ),
        (
            "a record cut before its header ends",
            |bytes| {
                bytes.extend_from_slice(&[2, 0, 0, 0]);
                fix_length(bytes);
            },
            192,
            Some(5),
            DecodeProblem::Truncated,
        ),
        (
            "an unknown tag",
            |bytes| put_u16(bytes, 24, 13),
            24,
            Some(0),
            DecodeProblem::UnknownTag(13),
        ),
        (
            "a reserved record byte",
            |bytes| bytes[26] = 1,
            26,
            Some(0),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a record length off the alignment",
            |bytes| put_u32(bytes, 28, 30),
            28,
            Some(0),
            DecodeProblem::BadRecordLength(30),
        ),
        (
            "a record length inside its own header",
            |bytes| put_u32(bytes, 28, 4),
            28,
            Some(0),
            DecodeProblem::BadRecordLength(4),
        ),
        (
            "a record past the end",
            |bytes| put_u32(bytes, 152, 48),
            152,
            Some(4),
            DecodeProblem::Truncated,
        ),
        (
            // A create's length is fixed; a drop's grows with an exit
            // (`motion_malformations`).
            "a record longer than its contents",
            |bytes| put_u32(bytes, 28, 48),
            28,
            Some(0),
            DecodeProblem::RecordLength {
                declared: 48,
                expected: 44,
            },
        ),
        (
            "a set shorter than its smallest value",
            |bytes| put_u32(bytes, 72, 20),
            72,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 20,
                expected: 28,
            },
        ),
        (
            "a text longer than its record",
            |bytes| put_u32(bytes, 92, 7),
            72,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 32,
                expected: 36,
            },
        ),
        (
            "a create's reserved bytes",
            |bytes| bytes[42] = 1,
            42,
            Some(0),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a drop with no element",
            |bytes| put_u32(bytes, 136, 0),
            136,
            Some(3),
            DecodeProblem::MissingReference,
        ),
        (
            "an unknown reference kind",
            |bytes| put_u32(bytes, 44, 3),
            44,
            Some(0),
            DecodeProblem::UnknownReferenceKind(3),
        ),
        (
            "no after with a value",
            |bytes| {
                put_u32(bytes, 56, 0);
                put_u32(bytes, 60, 5);
            },
            60,
            Some(0),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a loaded index past a table index's 32 bits",
            |bytes| bytes[116] = 1,
            112,
            Some(2),
            DecodeProblem::LoadedIndexTooWide((1 << 32) + 8),
        ),
        (
            "an unknown value kind",
            |bytes| bytes[122] = 9,
            122,
            Some(2),
            DecodeProblem::UnknownValueKind(9),
        ),
        (
            "a set's reserved byte",
            |bytes| bytes[123] = 1,
            123,
            Some(2),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a bool other than 0 or 1",
            |bytes| bytes[122] = 3,
            124,
            Some(2),
            DecodeProblem::BoolNotCanonical(60.0f32.to_bits()),
        ),
        (
            "padding that is not zero",
            |bytes| bytes[99] = 1,
            99,
            Some(1),
            DecodeProblem::PaddingNotZero,
        ),
        (
            "text that is not UTF-8",
            |bytes| bytes[97] = 0xff,
            97,
            Some(1),
            DecodeProblem::NotUtf8,
        ),
        (
            "a move with no parent",
            |bytes| put_u32(bytes, 168, 0),
            168,
            Some(4),
            DecodeProblem::MissingReference,
        ),
    ]
}

/// Each malformation is refused whole, before any command is read, with
/// its problem, its byte and its record, through the driver route too,
/// where it is no change and the page is as a page that was handed
/// nothing. The base buffer itself applies.
#[test]
fn a_malformed_buffer_is_refused_whole_with_its_byte_and_record() {
    let mut codes = HashSet::new();
    for (name, mutate, offset, command, problem) in malformations() {
        let mut bytes = table_base();
        mutate(&mut bytes);
        codes.insert(problem.code());
        refused_whole(name, bytes, offset, command, problem);
    }
    assert_eq!(codes.len(), 17, "every decode problem is in the table");
    assert_eq!(
        decode_commands(&table_base()).map(|batch| batch.len()),
        Ok(5)
    );
}

/// `bytes` is refused with `problem` at `offset` in record `command`, by
/// the decoder and through the driver route, where it is no change and the
/// page is as a page that was handed nothing.
fn refused_whole(
    name: &str,
    bytes: Vec<u8>,
    offset: usize,
    command: Option<usize>,
    problem: DecodeProblem,
) {
    let expected = DecodeError {
        offset,
        command,
        problem: problem.clone(),
    };
    assert_eq!(decode_commands(&bytes), Err(expected.clone()), "{name}");
    let mut page = Page::new(Live::load(&fixtures::flex_row()).expect("flex row"), false);
    let mut untouched = Page::new(Live::load(&fixtures::flex_row()).expect("flex row"), false);
    let (output, answer) = page.step_with_bytes(bytes);
    let refused = answer.expect_err(name);
    assert_eq!(refused, CommandRefusal::Buffer(expected), "{name}");
    assert_eq!(refused.byte_offset(), Some(offset), "{name}");
    assert_eq!(refused.command_index(), command, "{name}");
    assert_eq!(refused.problem_code(), problem.code(), "{name}");
    let kind = match problem {
        DecodeProblem::SchemaMismatch { .. } => refusal::SCHEMA,
        _ => refusal::BUFFER,
    };
    assert_eq!(refused.kind(), kind, "{name}");
    assert_eq!(output.driver_rounds, 1, "{name}: no change");
    untouched.step(1.0 / 60.0);
    assert_eq!(
        first_difference(&untouched.live.snapshots(), &page.live.snapshots()),
        None,
        "{name}: nothing changed"
    );
}

/// The batch the motion refusal table mutates: a definition part (bytes 24
/// to 68), a `Play` of two targets (68 to 124: motion at 76, definition at
/// 84, count at 96, targets at 100 and 112), an `End` (124 to 140) and a
/// `Drop` with an exit of one target (140 to 188: element at 148,
/// definition at 160, count at 172, target at 176).
fn motion_table_base() -> Vec<u8> {
    let bytes = encode_commands(&[
        Command::Create {
            id: 1000,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Play {
            motion: 1,
            definition: ObjectRef::Id(1000),
            targets: vec![Some(ObjectRef::Loaded(6)), None],
        },
        Command::End { motion: 1 },
        Command::Drop {
            element: ObjectRef::Loaded(11),
            exit: Some((ObjectRef::Id(1000), vec![Some(ObjectRef::Loaded(11))])),
        },
    ])
    .expect("encodes");
    assert_eq!(bytes.len(), 188);
    bytes
}

/// Each malformation of the motion table's base: lengths that disagree
/// with a count, a count past what the buffer holds (refused before
/// anything is kept for it), a definition that names nothing, a target of
/// an unknown kind, and the rest of what any record can get wrong. The new
/// records hold no number, so nothing in them can fail to be finite: a
/// definition's numbers travel in `Set` records.
fn motion_malformations() -> Vec<(&'static str, Mutation, usize, Option<usize>, DecodeProblem)> {
    vec![
        (
            "a play cut inside its definition",
            |bytes| put_u32(bytes, 72, 24),
            72,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 24,
                expected: 32,
            },
        ),
        (
            "a play counting more targets than it holds",
            |bytes| put_u32(bytes, 96, 3),
            72,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 56,
                expected: 68,
            },
        ),
        (
            "a play counting fewer targets than it holds",
            |bytes| put_u32(bytes, 96, 1),
            72,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 56,
                expected: 44,
            },
        ),
        (
            "a play counting the most targets a count holds",
            |bytes| put_u32(bytes, 96, u32::MAX),
            72,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 56,
                expected: 32 + 12 * u64::from(u32::MAX),
            },
        ),
        (
            "a play with no definition",
            |bytes| put_u32(bytes, 84, 0),
            84,
            Some(1),
            DecodeProblem::MissingReference,
        ),
        (
            "a play target of an unknown kind",
            |bytes| put_u32(bytes, 100, 7),
            100,
            Some(1),
            DecodeProblem::UnknownReferenceKind(7),
        ),
        (
            "an empty play target with a value",
            |bytes| put_u32(bytes, 116, 9),
            116,
            Some(1),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a play target past a table index's 32 bits",
            |bytes| bytes[108] = 1,
            104,
            Some(1),
            DecodeProblem::LoadedIndexTooWide((1 << 32) + 6),
        ),
        (
            "a play's reserved bytes",
            |bytes| bytes[70] = 1,
            70,
            Some(1),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a play past the end",
            |bytes| put_u32(bytes, 72, 200),
            72,
            Some(1),
            DecodeProblem::Truncated,
        ),
        (
            "a buffer cut inside a play's targets",
            |bytes| {
                bytes.truncate(116);
                fix_length(bytes);
            },
            72,
            Some(1),
            DecodeProblem::Truncated,
        ),
        (
            "an end longer than its motion",
            |bytes| put_u32(bytes, 128, 20),
            128,
            Some(2),
            DecodeProblem::RecordLength {
                declared: 20,
                expected: 16,
            },
        ),
        (
            "an end shorter than its motion",
            |bytes| put_u32(bytes, 128, 12),
            128,
            Some(2),
            DecodeProblem::RecordLength {
                declared: 12,
                expected: 16,
            },
        ),
        (
            "a drop between its two lengths",
            |bytes| put_u32(bytes, 144, 28),
            144,
            Some(3),
            DecodeProblem::RecordLength {
                declared: 28,
                expected: 36,
            },
        ),
        (
            "an exit with no definition",
            |bytes| put_u32(bytes, 160, 0),
            160,
            Some(3),
            DecodeProblem::MissingReference,
        ),
        (
            "an exit counting more targets than it holds",
            |bytes| put_u32(bytes, 172, 2),
            144,
            Some(3),
            DecodeProblem::RecordLength {
                declared: 48,
                expected: 60,
            },
        ),
        (
            "an exit target of an unknown kind",
            |bytes| put_u32(bytes, 176, 3),
            176,
            Some(3),
            DecodeProblem::UnknownReferenceKind(3),
        ),
        (
            "an unknown tag past the motion, follow and animator records",
            |bytes| put_u16(bytes, 124, 13),
            124,
            Some(2),
            DecodeProblem::UnknownTag(13),
        ),
    ]
}

/// The follow records, byte for byte: `PlayFollow` (tag 7) is its motion id,
/// its optional source reference, its definition reference, target count and
/// targets; `BindSource` (tag 8) is its motion id and optional source
/// reference.
#[test]
fn the_follow_records_are_laid_out_as_documented() {
    let bytes = encode_commands(&[
        Command::PlayFollow {
            motion: 12,
            definition: ObjectRef::Id(1000),
            targets: vec![Some(ObjectRef::Loaded(6)), None],
            source: Some(ObjectRef::Loaded(9)),
        },
        Command::PlayFollow {
            motion: 13,
            definition: ObjectRef::Id(1000),
            targets: Vec::new(),
            source: None,
        },
        Command::BindSource {
            motion: 12,
            source: Some(ObjectRef::Id(0x0102_0304_0506_0708)),
        },
        Command::BindSource {
            motion: 13,
            source: None,
        },
    ])
    .expect("encodes");
    let reference = |kind: u32, value: u64| {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend_from_slice(&value.to_le_bytes());
        out
    };
    let mut expected = Vec::new();
    expected.extend_from_slice(b"NXCB");
    expected.extend_from_slice(&[1, 0, 0, 0]);
    expected.extend_from_slice(&(24u64 + 68 + 44 + 28 + 28).to_le_bytes());
    expected.extend_from_slice(&SCHEMA_DIGEST.to_le_bytes());
    // PlayFollow (tag 7), connected source, two targets (68 bytes).
    expected.extend_from_slice(&[7, 0, 0, 0, 68, 0, 0, 0]);
    expected.extend_from_slice(&12u64.to_le_bytes());
    expected.extend(reference(1, 9));
    expected.extend(reference(2, 1000));
    expected.extend_from_slice(&2u32.to_le_bytes());
    expected.extend(reference(1, 6));
    expected.extend(reference(0, 0));
    // PlayFollow (tag 7), unconnected source, zero targets (44 bytes).
    expected.extend_from_slice(&[7, 0, 0, 0, 44, 0, 0, 0]);
    expected.extend_from_slice(&13u64.to_le_bytes());
    expected.extend(reference(0, 0));
    expected.extend(reference(2, 1000));
    expected.extend_from_slice(&0u32.to_le_bytes());
    // BindSource (tag 8), connected source (28 bytes).
    expected.extend_from_slice(&[8, 0, 0, 0, 28, 0, 0, 0]);
    expected.extend_from_slice(&12u64.to_le_bytes());
    expected.extend(reference(2, 0x0102_0304_0506_0708));
    // BindSource (tag 8), unconnected source (28 bytes).
    expected.extend_from_slice(&[8, 0, 0, 0, 28, 0, 0, 0]);
    expected.extend_from_slice(&13u64.to_le_bytes());
    expected.extend(reference(0, 0));
    assert_eq!(bytes, expected);
}

/// Base buffer for follow-record malformation tests:
/// - record 0 (`PlayFollow`, bytes 24..92): header 24..32, motion 32..40,
///   source 40..52, definition 52..64, count 64..68, target 0 68..80,
///   target 1 80..92.
/// - record 1 (`BindSource`, bytes 92..120): header 92..100, motion 100..108,
///   source 108..120.
fn follow_table_base() -> Vec<u8> {
    let bytes = encode_commands(&[
        Command::PlayFollow {
            motion: 12,
            definition: ObjectRef::Id(1000),
            targets: vec![Some(ObjectRef::Loaded(6)), None],
            source: Some(ObjectRef::Loaded(9)),
        },
        Command::BindSource {
            motion: 12,
            source: None,
        },
    ])
    .expect("encodes");
    assert_eq!(bytes.len(), 120);
    bytes
}

#[test]
fn a_malformed_follow_record_is_refused_whole_with_its_byte_and_record() {
    let cases: Vec<(&'static str, Mutation, usize, Option<usize>, DecodeProblem)> = vec![
        (
            "a play follow cut before its target count",
            |bytes| put_u32(bytes, 28, 36),
            28,
            Some(0),
            DecodeProblem::RecordLength {
                declared: 36,
                expected: 44,
            },
        ),
        (
            "a play follow counting more targets than it holds",
            |bytes| put_u32(bytes, 64, 3),
            28,
            Some(0),
            DecodeProblem::RecordLength {
                declared: 68,
                expected: 80,
            },
        ),
        (
            "a play follow counting fewer targets than it holds",
            |bytes| put_u32(bytes, 64, 1),
            28,
            Some(0),
            DecodeProblem::RecordLength {
                declared: 68,
                expected: 56,
            },
        ),
        (
            "a play follow counting u32::MAX targets",
            |bytes| put_u32(bytes, 64, u32::MAX),
            28,
            Some(0),
            DecodeProblem::RecordLength {
                declared: 68,
                expected: 44 + 12 * u64::from(u32::MAX),
            },
        ),
        (
            "a play follow with an unknown source reference kind",
            |bytes| put_u32(bytes, 40, 3),
            40,
            Some(0),
            DecodeProblem::UnknownReferenceKind(3),
        ),
        (
            "a play follow with no source but non-zero value",
            |bytes| {
                put_u32(bytes, 40, 0);
                put_u32(bytes, 44, 5);
            },
            44,
            Some(0),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a play follow with no definition",
            |bytes| put_u32(bytes, 52, 0),
            52,
            Some(0),
            DecodeProblem::MissingReference,
        ),
        (
            "a play follow target of unknown kind",
            |bytes| put_u32(bytes, 68, 7),
            68,
            Some(0),
            DecodeProblem::UnknownReferenceKind(7),
        ),
        (
            "a play follow empty target with non-zero value",
            |bytes| put_u32(bytes, 84, 1),
            84,
            Some(0),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a play follow reserved header byte",
            |bytes| bytes[26] = 1,
            26,
            Some(0),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a bind source shorter than its layout",
            |bytes| put_u32(bytes, 96, 20),
            96,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 20,
                expected: 28,
            },
        ),
        (
            "a bind source longer than its layout",
            |bytes| {
                bytes.extend_from_slice(&[0; 4]);
                put_u32(bytes, 96, 32);
                fix_length(bytes);
            },
            96,
            Some(1),
            DecodeProblem::RecordLength {
                declared: 32,
                expected: 28,
            },
        ),
        (
            "a bind source with no source and non-zero value",
            |bytes| put_u32(bytes, 112, 9),
            112,
            Some(1),
            DecodeProblem::ReservedNotZero,
        ),
        (
            "a bind source with unknown reference kind",
            |bytes| put_u32(bytes, 108, 4),
            108,
            Some(1),
            DecodeProblem::UnknownReferenceKind(4),
        ),
        (
            "a bind source loaded index past 32 bits",
            |bytes| {
                put_u32(bytes, 108, 1);
                bytes[116] = 1;
            },
            112,
            Some(1),
            DecodeProblem::LoadedIndexTooWide(1 << 32),
        ),
        (
            "a bind source reserved header byte",
            |bytes| bytes[94] = 1,
            94,
            Some(1),
            DecodeProblem::ReservedNotZero,
        ),
    ];
    for (name, mutate, offset, command, problem) in cases {
        let mut bytes = follow_table_base();
        mutate(&mut bytes);
        refused_whole(name, bytes, offset, command, problem);
    }
    assert_eq!(
        decode_commands(&follow_table_base()).map(|batch| batch.len()),
        Ok(2)
    );
}

/// Follow refusals take the next free codes starting at 79, in declaration order.
#[test]
fn each_follow_refusal_has_the_next_code() {
    use crate::page_player::command_buffer::batch_problem_code;
    let source = ObjectRef::Loaded(6);
    for (problem, code) in [
        (BatchProblem::DuplicateFollow, 79),
        (
            BatchProblem::FollowDefinitionPropertyNotSettable { property: 60038 },
            80,
        ),
        (BatchProblem::FollowRangeEmpty, 81),
        (BatchProblem::FollowDefinitionRequiresPlayFollow, 82),
        (BatchProblem::DefinitionHasNoFollow, 83),
        (BatchProblem::NotCssMode, 84),
        (BatchProblem::NotAFollowSource { source, kind: 409 }, 85),
        (BatchProblem::NotAFollowMotion(42), 86),
    ] {
        assert_eq!(batch_problem_code(&problem), code, "{problem:?}");
    }
}

/// Stage 3e: each malformation of a motion record is refused whole with
/// its byte and record, through the driver route too, and nothing changes;
/// nothing is allocated for a count before the record is known to hold it.
/// The base itself decodes to its four commands.
#[test]
fn a_malformed_motion_record_is_refused_whole_with_its_byte_and_record() {
    for (name, mutate, offset, command, problem) in motion_malformations() {
        let mut bytes = motion_table_base();
        mutate(&mut bytes);
        refused_whole(name, bytes, offset, command, problem);
    }
    assert_eq!(
        decode_commands(&motion_table_base()).map(|batch| batch.len()),
        Ok(4)
    );
}

/// The two refusals that name what a caller does instead (UNIV-7831,
/// UNIV-7833) have their own stable codes, which a C outcome carries as its
/// `problem`, and the refusal's words carry the alternative.
#[test]
fn a_refusal_that_names_an_alternative_carries_its_code_and_the_alternative() {
    use crate::page_player::command_buffer::batch_problem_code;
    for (problem, code, instead) in [
        (
            BatchProblem::ShapeAboveBox {
                element: ObjectRef::Loaded(3),
                instead: INSTEAD_OF_A_BOX_UNDER_A_SHAPE,
            },
            45,
            INSTEAD_OF_A_BOX_UNDER_A_SHAPE,
        ),
        (
            BatchProblem::MoveOutsideLayout {
                element: ObjectRef::Loaded(3),
                instead: INSTEAD_OF_A_MOVE_OUTSIDE_LAYOUT,
            },
            46,
            INSTEAD_OF_A_MOVE_OUTSIDE_LAYOUT,
        ),
    ] {
        assert_eq!(batch_problem_code(&problem), code);
        let refusal = CommandRefusal::Batch(BatchError {
            command: 0,
            problem,
        });
        assert_eq!(refusal.kind(), refusal::COMMAND);
        assert_eq!(refusal.problem_code(), code);
        assert!(refusal.to_string().contains(instead), "{refusal}");
    }
}

/// Stage 3e adds records under revision 1 and changes the bytes of none: a
/// producer that writes only the four records it had before writes the
/// same bytes and they read as the same batch, a `Drop` with no exit among
/// them. One answer moves: a `Create` whose parent is none was a malformed
/// buffer (`MissingReference`, buffer code 12) and is now a definition
/// part, so a tree kind made with none is the engine's refusal
/// (`ParentMissing`, command code 47), refused whole as before.
#[test]
fn a_buffer_of_the_first_four_records_reads_as_it_did() {
    use crate::page_player::command_buffer::batch_problem_code;
    let batch = [
        Command::Create {
            id: 100,
            kind: LAYOUT_COMPONENT,
            parent: Some(ObjectRef::Loaded(3)),
            after: Some(ObjectRef::Loaded(6)),
        },
        Command::Set {
            object: ObjectRef::Id(100),
            property: key("LayoutComponent", "name"),
            value: CommandValue::Text("ab".to_owned()),
        },
        Command::Drop {
            element: ObjectRef::Loaded(11),
            exit: None,
        },
        Command::Move {
            id: ObjectRef::Loaded(16),
            parent: ObjectRef::Loaded(3),
            after: None,
        },
    ];
    let bytes = encode_commands(&batch).expect("encodes");
    // The bytes `table_base` pins, less its number set.
    let mut before = table_base();
    before.drain(100..128);
    fix_length(&mut before);
    assert_eq!(bytes, before);
    assert_eq!(decode_commands(&bytes).expect("decodes"), batch);

    let mut parentless = table_base();
    put_u32(&mut parentless, 44, 0);
    put_u32(&mut parentless, 48, 0);
    let decoded = decode_commands(&parentless).expect("a definition part");
    assert!(matches!(
        decoded[0],
        Command::Create {
            id: 100,
            parent: None,
            ..
        }
    ));
    let mut page = Page::new(Live::load(&fixtures::flex_row()).expect("flex row"), false);
    let (_, answer) = page.step_with_bytes(parentless);
    let refused = answer.expect_err("a box with no parent");
    assert_eq!(refused.kind(), refusal::COMMAND);
    assert_eq!(refused.command_index(), Some(0));
    assert_eq!(
        refused.problem_code(),
        batch_problem_code(&BatchProblem::ParentMissing)
    );
    assert_eq!(refused.problem_code(), 47);
}

/// Our layer (UNIV-7710): stage 3d's refusals take the codes after 59, in
/// the order they are declared.
#[test]
fn each_exit_refusal_has_the_next_code() {
    use crate::page_player::command_buffer::batch_problem_code;
    let element = ObjectRef::Loaded(6);
    for (problem, code) in [
        (BatchProblem::Leaving(element), 60),
        (BatchProblem::ExitWhileLeaving(element), 61),
        (BatchProblem::ExitLoops, 62),
        (BatchProblem::ExitTargetOutside { slot: 0 }, 63),
        (
            BatchProblem::ExitSplitsReference {
                holder: element,
                holder_kind: 0,
                property: 0,
                named: element,
                instead: "",
            },
            64,
        ),
    ] {
        assert_eq!(batch_problem_code(&problem), code, "{problem:?}");
    }
}

/// Our layer (UNIV-7710): stage 3c's refusals take the codes after 66, in
/// the order they are declared. 65 and 66 are taken by the change that
/// creates objects by id; a code is never reused.
#[test]
fn each_animator_refusal_has_its_code() {
    use crate::page_player::command_buffer::batch_problem_code;
    for (problem, code) in [
        (BatchProblem::OwnerOfWrongKind { kind: 0, owner: 0 }, 67),
        (BatchProblem::NoEntryState, 68),
        (BatchProblem::StateOutOfRange { state: 0 }, 69),
        (BatchProblem::InvalidHold { rule: "" }, 70),
        (BatchProblem::NoSuchInput { input: 0 }, 71),
        (BatchProblem::InputOfWrongKind { input: 0 }, 72),
        (BatchProblem::NotAnAnimator(1), 73),
        (BatchProblem::NotPlaying(1), 74),
        (BatchProblem::NotAnInput(1), 75),
        (BatchProblem::WrongInputKind(1), 76),
        (BatchProblem::InputNotFinite(1), 77),
        (BatchProblem::TooManyLayers, 78),
    ] {
        assert_eq!(batch_problem_code(&problem), code, "{problem:?}");
    }
}

/// A schema mismatch names both digests.
#[test]
fn a_schema_mismatch_names_both_digests() {
    let mut bytes = encode_commands(&[]).expect("encodes");
    bytes[16..24].copy_from_slice(&0x0123_4567_89ab_cdefu64.to_le_bytes());
    let error = decode_commands(&bytes).expect_err("refused");
    let reason = CommandRefusal::Buffer(error).to_string();
    assert!(reason.contains("0x0123456789abcdef"), "{reason}");
    assert!(
        reason.contains(&format!("{SCHEMA_DIGEST:#018x}")),
        "{reason}"
    );
}

/// A seeded generator, so the fuzz run is the same every time.
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }
}

/// Where each record of a well-formed buffer starts and ends.
fn records(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut at = HEADER_LEN;
    let mut found = Vec::new();
    while let Some(length) = bytes.get(at + 4..at + 8) {
        let length = u32::from_le_bytes(length.try_into().expect("4 bytes")) as usize;
        // A mutation may have broken a length: the records end there.
        if length < 8 || at + length > bytes.len() {
            break;
        }
        found.push((at, at + length));
        at += length;
    }
    found
}

/// One to three mutations of `base`: a byte flipped, a word overwritten
/// with a value near the edges of what it holds, the buffer cut, or a
/// record dropped, doubled or moved, the header's length kept in step
/// where the cut or the records change it, so most mutations reach the
/// records and many reach the engine.
fn mutate(rng: &mut SplitMix, base: &[u8]) -> Vec<u8> {
    let mut bytes = base.to_vec();
    for _ in 0..=rng.below(3) {
        let spans = records(&bytes);
        if spans.is_empty() {
            break;
        }
        match rng.below(6) {
            0 => {
                let at = HEADER_LEN + rng.below(bytes.len() - HEADER_LEN);
                bytes[at] ^= 1 << rng.below(8);
            }
            1 => {
                let words = (bytes.len() - HEADER_LEN) / 4;
                let at = HEADER_LEN + 4 * rng.below(words);
                let value = match rng.below(6) {
                    0 => 0,
                    1 => 1,
                    2 => 2,
                    3 => u32::MAX,
                    4 => rng.below(64) as u32,
                    _ => rng.next() as u32,
                };
                put_u32(&mut bytes, at, value);
            }
            2 => {
                let words = (bytes.len() - HEADER_LEN) / 4;
                bytes.truncate(HEADER_LEN + 4 * rng.below(words));
                fix_length(&mut bytes);
            }
            3 => {
                let (start, end) = spans[rng.below(spans.len())];
                bytes.drain(start..end);
                fix_length(&mut bytes);
            }
            4 => {
                let (start, end) = spans[rng.below(spans.len())];
                let record = bytes[start..end].to_vec();
                let (at, _) = spans[rng.below(spans.len())];
                bytes.splice(at..at, record);
                fix_length(&mut bytes);
            }
            _ => {
                let (start, end) = spans[rng.below(spans.len())];
                let record: Vec<u8> = bytes.drain(start..end).collect();
                let rest = records(&bytes);
                let at = rest
                    .get(rng.below(rest.len() + 1))
                    .map_or(bytes.len(), |(at, _)| *at);
                bytes.splice(at..at, record);
                fix_length(&mut bytes);
            }
        }
    }
    bytes
}

const FUZZ_SEEDS: [u64; 3] = [0x5eed_0001, 0x5eed_0002, 0x5eed_0003];
const FUZZ_SOURCES: usize = 4;
const FUZZ_CASES: usize = 150;

/// Mutated buffers of whole builds of the first CSS scenes that build, and
/// of one batch of every form a command takes (motion definitions, `Play`,
/// `End` and an exit among them): each is refused whole, by the decoder or
/// by the engine, leaving the instance as an untouched twin, or is applied
/// whole, creating every object its batch creates. Nothing panics. Fixed
/// seeds.
#[test]
fn a_mutated_buffer_is_refused_whole_or_applied_whole() {
    let mut bases = Vec::new();
    for (name, bytes) in css_scenes() {
        if bases.len() == FUZZ_SOURCES {
            break;
        }
        let Ok(translation) = translate(&bytes) else {
            continue;
        };
        let none = vec![false; translation.table.len()];
        let Ok(commands) = translation.commands(&mut Ids::default(), &translation.all(), &none)
        else {
            continue;
        };
        if build_whole(&translation).is_err() {
            continue;
        }
        let buffer = encode_commands(&commands).expect("encodes");
        bases.push((name.clone(), translation.prelude.clone(), buffer));
    }
    assert_eq!(bases.len(), FUZZ_SOURCES);
    // Stage 3e: one batch of every form, on flex_row.
    let mut motions = every_form_scenario().swap_remove(0).0;
    motions.extend([
        Command::BindSource {
            motion: 5003,
            source: None,
        },
        Command::Bind {
            motion: 5004,
            slot: 0,
            object: ObjectRef::Id(200),
        },
        Command::Input {
            motion: 5004,
            input: 4001,
            value: CommandValue::Bool(true),
        },
        Command::Fire {
            motion: 5004,
            input: 4002,
        },
        Command::End { motion: 5002 },
        Command::Move {
            id: ObjectRef::Loaded(16),
            parent: ObjectRef::Loaded(3),
            after: None,
        },
        Command::Drop {
            element: ObjectRef::Loaded(11),
            exit: Some((ObjectRef::Id(1000), vec![Some(ObjectRef::Loaded(11))])),
        },
        Command::Drop {
            element: ObjectRef::Loaded(6),
            exit: None,
        },
        Command::Sleep {
            ids: vec![ObjectRef::Loaded(16), ObjectRef::Id(5004)],
            asleep: true,
        },
    ]);
    assert_eq!(forms(&motions), BTreeSet::from(FORMS));
    Live::load(&fixtures::flex_row())
        .expect("flex row")
        .apply_values(&motions)
        .expect("the batch of every form applies");
    bases.push((
        "every form".to_owned(),
        fixtures::flex_row(),
        encode_commands(&motions).expect("encodes"),
    ));
    let (mut by_decoder, mut by_engine, mut applied) = (0, 0, 0);
    for seed in FUZZ_SEEDS {
        let mut rng = SplitMix(seed);
        for (name, prelude, base) in &bases {
            for case in 0..FUZZ_CASES {
                let bytes = mutate(&mut rng, base);
                let decoded = catch_unwind(AssertUnwindSafe(|| decode_commands(&bytes)))
                    .unwrap_or_else(|_| panic!("{name} seed {seed:#x} case {case}: decode panics"));
                let Ok(commands) = decoded else {
                    by_decoder += 1;
                    continue;
                };
                let live = Live::load(prelude).expect("the prelude loads");
                let twin = Live::load(prelude).expect("the prelude loads");
                live.frame(0.0);
                twin.frame(0.0);
                let answer = catch_unwind(AssertUnwindSafe(|| live.apply_values(&commands)))
                    .unwrap_or_else(|_| {
                        panic!("{name} seed {seed:#x} case {case}: apply panics: {commands:?}")
                    });
                match answer {
                    Ok(receipt) => {
                        let creates = commands
                            .iter()
                            .filter(|command| matches!(command, Command::Create { .. }))
                            .count();
                        assert_eq!(receipt.created.len(), creates, "{name} case {case}");
                        catch_unwind(AssertUnwindSafe(|| live.snapshots())).unwrap_or_else(|_| {
                            panic!("{name} seed {seed:#x} case {case}: a frame panics")
                        });
                        applied += 1;
                    }
                    Err(_) => {
                        assert_eq!(
                            first_difference(&twin.snapshots(), &live.snapshots()),
                            None,
                            "{name} seed {seed:#x} case {case}: a refused batch changed the tree"
                        );
                        by_engine += 1;
                    }
                }
            }
        }
    }
    eprintln!(
        "[buffer fuzz] {} cases: refused by the decoder {by_decoder}, by the engine \
         {by_engine}, applied {applied}",
        FUZZ_SEEDS.len() * bases.len() * FUZZ_CASES
    );
    assert!(by_decoder > 0 && by_engine > 0 && applied > 0);
}

/// What a receipt says, without the removed handles, which belong to one
/// instance.
fn said(receipt: &BatchApplied) -> (Vec<CommandId>, Vec<ObjectRef>, Vec<ObjectRef>, u64, bool) {
    (
        receipt.created.clone(),
        receipt.dropped.clone(),
        receipt.moved.clone(),
        receipt.revision,
        receipt.rebuilt,
    )
}

/// Every qualifying source's whole build, the late create of its first
/// element and the drop of that element, each as bytes on one instance and
/// as values on another, answer the same receipt or refusal and leave the
/// same tree.
#[test]
#[ignore = "oracle: bytes against values over every qualifying source"]
fn a_batch_as_bytes_equals_the_batch_as_values() {
    let mut tallies = std::collections::BTreeMap::new();
    let mut compared = 0;
    for (_, name, translation, _) in qualifying(&mut tallies) {
        let none = vec![false; translation.table.len()];
        // Each pair of instances is one history: the whole build then the
        // drop, or the build without the first element then its late create.
        let mut whole_ids = Ids::default();
        let Ok(whole) = translation.commands(&mut whole_ids, &translation.all(), &none) else {
            continue;
        };
        let element = translation.elements.first().copied();
        let late = element.and_then(|element| {
            let within = translation.within(element);
            let made: Vec<bool> = translation
                .all()
                .iter()
                .zip(&within)
                .map(|(all, within)| *all && !within)
                .collect();
            let mut ids = Ids::default();
            Some((
                translation.commands(&mut ids, &made, &none).ok()?,
                translation.commands(&mut ids, &within, &made).ok()?,
            ))
        });
        let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
            let pair = || -> (Live, Live) {
                let values = Live::load(&translation.prelude).expect("the prelude loads");
                let bytes = Live::load(&translation.prelude).expect("the prelude loads");
                (values, bytes)
            };
            let same = |what: &str,
                        values: &Live,
                        bytes: &Live,
                        commands: &[Command]|
             -> Result<(), String> {
                let by_values = values.apply_values(commands);
                let by_bytes = bytes.apply(commands);
                let answers = (
                    by_values.as_ref().map(said).map_err(Clone::clone),
                    by_bytes.as_ref().map(said).map_err(Clone::clone),
                );
                if answers.0 != answers.1 {
                    return Err(format!("{what}: {:?} vs {:?}", answers.0, answers.1));
                }
                match first_difference(&values.snapshots(), &bytes.snapshots()) {
                    None => Ok(()),
                    Some(difference) => Err(format!("{what}: {difference}")),
                }
            };
            let (values, bytes) = pair();
            same("whole build", &values, &bytes, &whole)?;
            if let Some(element) = element {
                same(
                    "drop",
                    &values,
                    &bytes,
                    &[Command::Drop {
                        element: translation.reference(&whole_ids, element),
                        exit: None,
                    }],
                )?;
            }
            if let Some((without, late)) = &late {
                let (values, bytes) = pair();
                same("build without", &values, &bytes, without)?;
                same("late create", &values, &bytes, late)?;
            }
            Ok(())
        }));
        match outcome {
            Ok(Ok(())) => compared += 1,
            Ok(Err(difference)) => panic!("{name}: {difference}"),
            Err(_) => panic!("{name}: panics"),
        }
    }
    eprintln!("[buffer] sources whose bytes equal their values: {compared}");
    assert!(compared > 0);
}

/// On the driver route, a whole build handed as bytes and the same batch
/// handed as values give the same receipt and the same page, on a page
/// with a machine (creates and sets) and on a static page.
#[test]
fn a_buffer_in_a_driver_round_equals_the_batch_as_values() {
    let (translation, _) = super::driver_tests::measuring_scene();
    let none = vec![false; translation.table.len()];
    let whole = translation
        .commands(&mut Ids::default(), &translation.all(), &none)
        .expect("the scene is commands");
    for machine in [true, false] {
        let mut by_values = Page::new(Live::load(&translation.prelude).expect("loads"), machine);
        let mut by_bytes = Page::new(Live::load(&translation.prelude).expect("loads"), machine);
        let (values_output, values) = by_values.step_with(whole.clone());
        let (bytes_output, bytes) =
            by_bytes.step_with_bytes(encode_commands(&whole).expect("encodes"));
        let (values, bytes) = (values.expect("applies"), bytes.expect("applies"));
        assert_eq!(said(&values), said(&bytes));
        assert_eq!(values_output.driver_rounds, bytes_output.driver_rounds);
        assert_eq!(
            first_difference(&by_values.live.snapshots(), &by_bytes.live.snapshots()),
            None
        );
    }
}

/// What a receipt says, the motions it started and ended among it.
type Said = (
    (Vec<CommandId>, Vec<ObjectRef>, Vec<ObjectRef>, u64, bool),
    Vec<CommandId>,
    Vec<CommandId>,
);

fn said_whole(receipt: &BatchApplied) -> Said {
    (said(receipt), receipt.played.clone(), receipt.ended.clone())
}

/// The batches of `every_command_form_as_bytes_equals_the_batch_as_values`
/// on flex_row, with the elapsed times played after each: boxes, two
/// definitions and two motions; a definition played again, an end, a move
/// and a set; a box leaving with its exit; a loaded box dropped at once,
/// then on past the exit's end.
fn every_form_scenario() -> Vec<(Vec<Command>, Vec<f32>)> {
    use super::motions::{OPACITY, fade, play};
    let frames = vec![0.0, 1.0 / 60.0, 1.0 / 60.0, 0.3, 0.0, 0.25];
    // Box 100 goes first, so a batch may drop any loaded box with it.
    let mut first = box_commands(100, ObjectRef::Loaded(3), None, 0);
    first.extend(box_commands(
        200,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Id(100)),
        fixtures::RED,
    ));
    first.extend(fade(1000, 0, &[0]));
    first.extend(fade(2000, 1, &[0, 1]));
    first.extend(fade(3000, 0, &[0]));
    first.push(Command::Create {
        id: 3020,
        kind: kind("AnimationFollow"),
        parent: None,
        after: None,
    });
    first.push(Command::Set {
        object: ObjectRef::Id(3020),
        property: key("AnimationFollow", "rangeStart"),
        value: CommandValue::Number(0.0),
    });
    first.push(Command::Set {
        object: ObjectRef::Id(3020),
        property: key("AnimationFollow", "rangeEnd"),
        value: CommandValue::Number(100.0),
    });
    first.push(Command::Create {
        id: 4000,
        kind: kind("StateMachine"),
        parent: None,
        after: None,
    });
    first.push(Command::Create {
        id: 4001,
        kind: kind("StateMachineBool"),
        parent: None,
        after: None,
    });
    first.push(Command::Create {
        id: 4002,
        kind: kind("StateMachineTrigger"),
        parent: None,
        after: None,
    });
    first.push(Command::Create {
        id: 4003,
        kind: kind("StateMachineLayer"),
        parent: None,
        after: None,
    });
    first.push(Command::Create {
        id: 4004,
        kind: kind("EntryState"),
        parent: None,
        after: None,
    });
    first.push(Command::Create {
        id: 4005,
        kind: kind("StateTransition"),
        parent: None,
        after: None,
    });
    first.push(Command::Set {
        object: ObjectRef::Id(4005),
        property: key("StateTransition", "stateToId"),
        value: CommandValue::Unsigned(1),
    });
    first.push(Command::Create {
        id: 4006,
        kind: kind("AnimationState"),
        parent: None,
        after: None,
    });
    first.push(Command::Set {
        object: ObjectRef::Id(4006),
        property: key("AnimationState", "animationId"),
        value: CommandValue::Id(ObjectRef::Id(1000)),
    });
    // Every id a batch gives rises above the instance's mark: the definitions
    // give 1000 to 4006, so the motions take 5001 and up.
    first.push(play(5001, 1000, &[Some(ObjectRef::Id(100))]));
    first.push(play(
        5002,
        2000,
        &[Some(ObjectRef::Id(200)), Some(ObjectRef::Loaded(16))],
    ));
    first.push(Command::PlayFollow {
        motion: 5003,
        definition: ObjectRef::Id(3000),
        targets: vec![Some(ObjectRef::Loaded(16))],
        source: None,
    });
    first.push(play(5004, 4000, &[None]));
    vec![
        (first, frames.clone()),
        (
            vec![
                play(5005, 1000, &[Some(ObjectRef::Id(200))]),
                Command::BindSource {
                    motion: 5003,
                    source: None,
                },
                Command::Bind {
                    motion: 5004,
                    slot: 0,
                    object: ObjectRef::Loaded(6),
                },
                Command::Input {
                    motion: 5004,
                    input: 4001,
                    value: CommandValue::Bool(true),
                },
                Command::Fire {
                    motion: 5004,
                    input: 4002,
                },
                Command::End { motion: 5002 },
                Command::Move {
                    id: ObjectRef::Loaded(16),
                    parent: ObjectRef::Loaded(3),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Loaded(16),
                    property: OPACITY,
                    value: CommandValue::Number(0.5),
                },
                Command::Sleep {
                    ids: vec![ObjectRef::Loaded(16), ObjectRef::Id(5005)],
                    asleep: true,
                },
            ],
            frames.clone(),
        ),
        (
            vec![Command::Sleep {
                ids: vec![ObjectRef::Loaded(16), ObjectRef::Id(5005)],
                asleep: false,
            }],
            frames.clone(),
        ),
        (
            vec![Command::Drop {
                element: ObjectRef::Id(100),
                exit: Some((ObjectRef::Id(1000), vec![Some(ObjectRef::Id(100))])),
            }],
            frames.clone(),
        ),
        (
            vec![Command::Drop {
                element: ObjectRef::Loaded(11),
                exit: None,
            }],
            vec![0.0, 0.5, 0.5, 0.1, 0.0],
        ),
    ]
}

/// Stage 3e, 1d's proof over every form a command takes: one scenario
/// holding each (`FORMS`), applied as values to one instance and as bytes
/// (encoded, decoded to the same batch, applied) to another, answers the
/// same receipt for every batch, the motions played and ended among it,
/// and draws the same frames, with the same tree, lists and layout, at
/// every advance after it, through a motion's end and an exit's.
#[test]
fn every_command_form_as_bytes_equals_the_batch_as_values() {
    let scenario = every_form_scenario();
    let all: Vec<Command> = scenario
        .iter()
        .flat_map(|(batch, _)| batch.iter().cloned())
        .collect();
    assert_eq!(forms(&all), BTreeSet::from(FORMS));
    let values = Live::load(&fixtures::flex_row()).expect("flex row");
    let bytes = Live::load(&fixtures::flex_row()).expect("flex row");
    values.frame(0.0);
    bytes.frame(0.0);
    let mut ended = false;
    for (index, (batch, frames)) in scenario.iter().enumerate() {
        let by_values = values.apply_values(batch).expect("applies as values");
        let by_bytes = bytes.apply(batch).expect("applies as bytes");
        assert_eq!(
            said_whole(&by_values),
            said_whole(&by_bytes),
            "batch {index}"
        );
        for (step, elapsed) in frames.iter().enumerate() {
            let a = Snapshot::of(&values.root, values.frame(*elapsed));
            let b = Snapshot::of(&bytes.root, bytes.frame(*elapsed));
            assert_eq!(a.difference(&b), None, "batch {index}, step {step}");
        }
        let taken = (
            Artboard::take_ended_motions(&values.root, usize::MAX),
            Artboard::take_ended_motions(&bytes.root, usize::MAX),
        );
        assert_eq!(taken.0, taken.1, "batch {index}: the motions that ended");
        ended |= !taken.0.is_empty();
    }
    assert!(ended, "a motion ends on both");
    assert!(
        values.instance.command_object(100).is_none()
            && bytes.instance.command_object(100).is_none(),
        "the exit ended and dropped its box on both"
    );
}

/// Stage 3e: every refusal the motion and exit rules give, and a definition
/// number that is not finite, is the same refusal through bytes as through
/// values (the same command, the same problem) and leaves both instances
/// alike; through a driver round it is refused whole as a command with
/// that problem's stable code. Every code from 47 to 64 is among them.
#[test]
fn each_motion_and_exit_refusal_is_the_same_through_bytes() {
    use super::motions::exits::{
        exit_refusal_cases, exit_refusal_start, exit_split_cases, exit_split_start,
    };
    use super::motions::{RefusalCase, motion_refusal_cases, motion_refusal_start, part, set};
    use crate::page_player::command_buffer::batch_problem_code;
    let not_finite: Vec<RefusalCase> = vec![(
        Vec::new(),
        vec![
            part(1, "LinearAnimation"),
            part(2, "KeyedObject"),
            part(3, "KeyedProperty"),
            set(
                3,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(super::motions::OPACITY.into()),
            ),
            part(4, "KeyFrameDouble"),
            set(4, "KeyFrameDouble", "value", CommandValue::Number(f32::NAN)),
        ],
        BatchProblem::NotFinite {
            property: key("KeyFrameDouble", "value"),
        },
    )];
    let tables: [(fn() -> Live, Vec<RefusalCase>); 4] = [
        (motion_refusal_start, motion_refusal_cases()),
        (motion_refusal_start, not_finite),
        (exit_refusal_start, exit_refusal_cases()),
        (exit_split_start, exit_split_cases()),
    ];
    let mut codes = BTreeSet::new();
    for (start, cases) in tables {
        for (setup, commands, wanted) in cases {
            let [values, bytes, driven] = [start(), start(), start()];
            if !setup.is_empty() {
                for live in [&values, &bytes, &driven] {
                    live.apply_values(&setup).expect("the setup applies");
                }
            }
            let by_values = values.apply_values(&commands).expect_err("refused");
            assert_eq!(by_values.problem, wanted, "{commands:?}");
            let by_bytes = bytes.apply(&commands).expect_err("refused as bytes");
            assert_eq!(by_bytes, by_values, "{commands:?}");
            assert_eq!(
                first_difference(&values.snapshots(), &bytes.snapshots()),
                None,
                "{wanted:?}"
            );
            let mut page = Page::new(driven, false);
            let (_, answer) = page.step_with_bytes(encode_commands(&commands).expect("encodes"));
            let refused = answer.expect_err("refused in a round");
            assert_eq!(refused, CommandRefusal::Batch(by_values.clone()));
            assert_eq!(refused.kind(), refusal::COMMAND);
            assert_eq!(refused.command_index(), Some(by_values.command));
            assert_eq!(refused.problem_code(), batch_problem_code(&wanted));
            codes.insert(batch_problem_code(&wanted));
        }
    }
    let motion_and_exit_codes: BTreeSet<u32> = (47..=64).collect();
    assert!(
        codes.is_superset(&motion_and_exit_codes),
        "missing: {:?}",
        motion_and_exit_codes.difference(&codes).collect::<Vec<_>>()
    );
}

/// Stage 3e, on the driver route: a batch that makes a definition, plays
/// it and starts a box leaving with it, then one that ends a motion, handed
/// as bytes and as values to two static pages, answer the same receipts
/// and step the same pages, the player's report of the motion that ended
/// among them.
#[test]
fn a_motion_buffer_in_a_driver_round_equals_the_batch_as_values() {
    let scenario = every_form_scenario();
    let mut by_values = Page::new(Live::load(&fixtures::flex_row()).expect("loads"), false);
    let mut by_bytes = Page::new(Live::load(&fixtures::flex_row()).expect("loads"), false);
    let mut reported = Vec::new();
    for (index, (batch, frames)) in scenario.into_iter().enumerate() {
        let (values_output, values) = by_values.step_with(batch.clone());
        let (bytes_output, bytes) =
            by_bytes.step_with_bytes(encode_commands(&batch).expect("encodes"));
        let (values, bytes) = (values.expect("applies"), bytes.expect("applies"));
        assert_eq!(said_whole(&values), said_whole(&bytes), "batch {index}");
        for (values_output, bytes_output) in std::iter::once((values_output, bytes_output)).chain(
            frames
                .iter()
                .map(|elapsed| (by_values.step(*elapsed), by_bytes.step(*elapsed))),
        ) {
            assert_eq!(values_output.driver_rounds, bytes_output.driver_rounds);
            let ended = |output: &crate::page_player::Output| -> Vec<CommandId> {
                output
                    .events
                    .iter()
                    .filter_map(|event| event.motion_ended)
                    .collect()
            };
            assert_eq!(ended(&values_output), ended(&bytes_output), "batch {index}");
            reported.extend(ended(&values_output));
        }
        assert_eq!(
            first_difference(&by_values.live.snapshots(), &by_bytes.live.snapshots()),
            None,
            "batch {index}"
        );
    }
    assert!(!reported.is_empty(), "a motion's end is reported on both");
}

/// Stage 3c records (`Bind` tag 9, `Input` tag 10, `Fire` tag 11): each
/// round-trips through bytes and values, and malformed bytes (wrong length,
/// non-zero reserved bytes, missing object reference, non-canonical bool)
/// are refused whole at the offending byte.
#[test]
fn bind_input_and_fire_records_round_trip_and_refuse_malformed_bytes() {
    use crate::page_player::command_buffer::{TAG_BIND, TAG_FIRE, TAG_INPUT};
    assert_eq!(TAG_BIND, 9);
    assert_eq!(TAG_INPUT, 10);
    assert_eq!(TAG_FIRE, 11);
    let batch = vec![
        Command::Bind {
            motion: 5001,
            slot: 2,
            object: ObjectRef::Id(700),
        },
        Command::Input {
            motion: 5001,
            input: 1002,
            value: CommandValue::Bool(true),
        },
        Command::Input {
            motion: 5001,
            input: 1003,
            value: CommandValue::Number(1.25),
        },
        Command::Input {
            motion: 5001,
            input: 1004,
            value: CommandValue::Text("abc".to_owned()),
        },
        Command::Fire {
            motion: 5001,
            input: 1005,
        },
    ];
    let bytes = encode_commands(&batch).expect("encodes");
    assert_eq!(decode_commands(&bytes).expect("decodes"), batch);

    // Non-zero reserved byte in `Input` header (offset 24 + 25..28).
    let mut bad_reserved = encode_commands(&[batch[1].clone()]).expect("encodes");
    bad_reserved[24 + 26] = 1;
    let err = decode_commands(&bad_reserved).expect_err("reserved byte refused");
    assert_eq!(err.offset, 24 + 26);
    assert_eq!(err.problem, DecodeProblem::ReservedNotZero);

    // `Bind` with missing object reference (kind 0).
    let mut bad_bind = encode_commands(&[batch[0].clone()]).expect("encodes");
    put_u32(&mut bad_bind, 24 + 20, 0);
    let err = decode_commands(&bad_bind).expect_err("missing reference refused");
    assert_eq!(err.offset, 24 + 20);
    assert_eq!(err.problem, DecodeProblem::MissingReference);

    // `Fire` with wrong length (28 instead of 24).
    let mut bad_fire = encode_commands(&[batch[4].clone()]).expect("encodes");
    bad_fire.extend_from_slice(&[0, 0, 0, 0]);
    put_u32(&mut bad_fire, 24 + 4, 28);
    fix_length(&mut bad_fire);
    let err = decode_commands(&bad_fire).expect_err("wrong length refused");
    assert_eq!(err.offset, 24 + 4);
    assert_eq!(
        err.problem,
        DecodeProblem::RecordLength {
            declared: 28,
            expected: 24,
        }
    );
}

/// Stage 8 `Sleep` record (tag 12): round-trips through bytes and values, and
/// refuses malformed bytes (wrong length, non-canonical bool, missing object
/// reference, overflowed count) at the offending byte.
#[test]
fn sleep_record_round_trips_and_refuses_malformed_bytes() {
    use crate::page_player::command_buffer::{TAG_SLEEP, batch_problem_code};
    assert_eq!(TAG_SLEEP, 12);
    assert_eq!(
        batch_problem_code(&BatchProblem::SleepNotLayoutBox(ObjectRef::Id(1))),
        91
    );
    assert_eq!(batch_problem_code(&BatchProblem::SleepRoot), 92);

    let batch = vec![
        Command::Sleep {
            ids: vec![
                ObjectRef::Loaded(6),
                ObjectRef::Id(100),
                ObjectRef::Id(5001),
            ],
            asleep: true,
        },
        Command::Sleep {
            ids: vec![],
            asleep: false,
        },
    ];
    let bytes = encode_commands(&batch).expect("encodes");
    assert_eq!(decode_commands(&bytes).expect("decodes"), batch);

    // Non-canonical bool in `asleep` field (offset 24 + 8).
    let mut bad_bool = encode_commands(&[batch[0].clone()]).expect("encodes");
    put_u32(&mut bad_bool, 24 + 8, 2);
    let err = decode_commands(&bad_bool).expect_err("non-canonical bool refused");
    assert_eq!(err.offset, 24 + 8);
    assert_eq!(err.problem, DecodeProblem::BoolNotCanonical(2));

    // Missing object reference (kind 0) in `ids` (offset 24 + 16).
    let mut bad_ref = encode_commands(&[batch[0].clone()]).expect("encodes");
    put_u32(&mut bad_ref, 24 + 16, 0);
    let err = decode_commands(&bad_ref).expect_err("missing reference refused");
    assert_eq!(err.offset, 24 + 16);
    assert_eq!(err.problem, DecodeProblem::MissingReference);

    // Over-long count (u32::MAX) refused before allocating.
    let mut bad_count = encode_commands(&[batch[1].clone()]).expect("encodes");
    put_u32(&mut bad_count, 24 + 12, u32::MAX);
    let err = decode_commands(&bad_count).expect_err("count mismatch refused");
    assert_eq!(err.offset, 24 + 4);
    assert_eq!(
        err.problem,
        DecodeProblem::RecordLength {
            declared: 16,
            expected: 16 + 12 * u64::from(u32::MAX),
        }
    );

    // Short record (12 bytes < 16 byte prefix).
    let mut short = encode_commands(&[batch[1].clone()]).expect("encodes");
    short.truncate(24 + 12);
    put_u32(&mut short, 24 + 4, 12);
    fix_length(&mut short);
    let err = decode_commands(&short).expect_err("short sleep record refused");
    assert_eq!(err.offset, 24 + 4);
    assert_eq!(
        err.problem,
        DecodeProblem::RecordLength {
            declared: 12,
            expected: 16,
        }
    );
}
