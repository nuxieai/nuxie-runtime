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
    ]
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
            (a, b) => a == b,
        })
}

/// Every command kind and value kind decodes to what was encoded, bit for
/// bit, each record four-aligned and as long as its contents.
#[test]
fn every_command_and_value_kind_round_trips() {
    let commands = every_kind();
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
            20, 20, 44, 44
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
        Err(BatchProblem::IdDropped(id))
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
            |bytes| put_u16(bytes, 24, 9),
            24,
            Some(0),
            DecodeProblem::UnknownTag(9),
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
            "a record longer than its contents",
            |bytes| put_u32(bytes, 132, 48),
            132,
            Some(3),
            DecodeProblem::RecordLength {
                declared: 48,
                expected: 20,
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
            "a create with no parent",
            |bytes| put_u32(bytes, 44, 0),
            44,
            Some(0),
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
        let expected = DecodeError {
            offset,
            command,
            problem: problem.clone(),
        };
        assert_eq!(decode_commands(&bytes), Err(expected.clone()), "{name}");
        codes.insert(problem.code());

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
    assert_eq!(codes.len(), 17, "every decode problem is in the table");
    assert_eq!(
        decode_commands(&table_base()).map(|batch| batch.len()),
        Ok(5)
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

/// Revision 1 has records for a `Create` with a parent, `Set`, `Drop` and
/// `Move` only: a batch with a definition part (a `Create` with no parent),
/// a `Play`, an `End`, a `Bind`, an `Input` or a `Fire` is not encoded,
/// naming that command, and nothing the encoder writes decodes to one.
#[test]
fn a_motion_command_has_no_record_in_revision_one() {
    use crate::page_player::command_buffer::EncodeError;
    let tree = Command::Create {
        id: 1,
        kind: LAYOUT_COMPONENT,
        parent: Some(ObjectRef::Loaded(3)),
        after: None,
    };
    for motion in [
        Command::Create {
            id: 2,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Play {
            motion: 3,
            definition: ObjectRef::Id(2),
            targets: vec![Some(ObjectRef::Id(1))],
        },
        Command::End { motion: 3 },
        Command::Bind {
            motion: 3,
            slot: 0,
            object: ObjectRef::Id(1),
        },
        Command::Input {
            motion: 3,
            input: 4,
            value: CommandValue::Bool(true),
        },
        Command::Fire {
            motion: 3,
            input: 4,
        },
    ] {
        assert_eq!(
            encode_commands(&[tree.clone(), motion.clone()]),
            Err(EncodeError::NotInRevision { command: 1 }),
            "{motion:?}"
        );
    }
    let bytes = encode_commands(std::slice::from_ref(&tree)).expect("encodes");
    assert_eq!(decode_commands(&bytes).expect("decodes"), [tree]);
}

/// Our layer (UNIV-7710): a `Drop` with an exit has no record in revision 1
/// either (stage 3e): it is not encoded, naming it. A `Drop` with no exit
/// encodes as before and decodes with none.
#[test]
fn a_drop_with_an_exit_has_no_record_in_revision_one() {
    use crate::page_player::command_buffer::EncodeError;
    let plain = Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    };
    let leaving = Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: Some((ObjectRef::Id(2), vec![Some(ObjectRef::Loaded(6))])),
    };
    assert_eq!(
        encode_commands(&[plain.clone(), leaving]),
        Err(EncodeError::NotInRevision { command: 1 })
    );
    let bytes = encode_commands(std::slice::from_ref(&plain)).expect("encodes");
    assert_eq!(bytes.len(), HEADER_LEN + 20);
    assert_eq!(decode_commands(&bytes).expect("decodes"), [plain]);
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

/// Mutated buffers of whole builds of the first CSS scenes that build:
/// each is refused whole, by the decoder or by the engine, leaving the
/// instance as an untouched twin, or is applied whole, creating every
/// object its batch creates. Nothing panics. Fixed seeds.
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
        let Ok(commands) = translation.commands(&translation.all(), &none) else {
            continue;
        };
        if build_whole(&translation).is_err() {
            continue;
        }
        let buffer = encode_commands(&commands).expect("encodes");
        bases.push((name.clone(), translation.prelude.clone(), buffer));
    }
    assert_eq!(bases.len(), FUZZ_SOURCES);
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
        FUZZ_SEEDS.len() * FUZZ_SOURCES * FUZZ_CASES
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
        let Ok(whole) = translation.commands(&translation.all(), &none) else {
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
            Some((
                translation.commands(&made, &none).ok()?,
                translation.commands(&within, &made).ok()?,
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
                        element: translation.reference(element),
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
        .commands(&translation.all(), &none)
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
