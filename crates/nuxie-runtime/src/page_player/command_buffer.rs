//! Our layer (UNIV-7604): the byte form of a batch of commands, as a host
//! hands one to a driver round across the C interface
//! (`nux_scene_writer_apply_commands`), and the codes a refusal carries
//! there.
//!
//! A buffer decodes into the same `Command` values the Rust route takes, so
//! there is one check and one apply (`Artboard::apply_commands`): the bytes
//! route and the in-process route answer the same for the same batch. A
//! buffer is borrowed for the call and kept by nothing.
//!
//! The layout, every number little-endian:
//!
//! - A header of 24 bytes: the magic `NXCB`; the format revision (`u16`,
//!   1); two reserved bytes, zero; the buffer's exact length in bytes
//!   (`u64`); and the schema digest the producer was built against (`u64`,
//!   [`SCHEMA_DIGEST`]).
//! - Then records, one per command, in batch order, up to the end. There is
//!   no record count: the header's length ends them. Each starts with its
//!   tag (`u16`), two reserved bytes (zero) and its own length in bytes
//!   (`u32`, the header included), which is a multiple of four, so every
//!   record starts four-aligned; and that length is exactly what its
//!   contents take.
//! - An object reference is 12 bytes: its kind (`u32`: 1 an object the
//!   instance was loaded with, by table index; 2 an object created by
//!   command, by its id; 0 none, only where the command takes none) and its
//!   value (`u64`, zero with kind 0). A command id is 64 bits wide
//!   ([`CommandId`]: ids are never given twice, and a 32-bit counter at a
//!   sustained thousand creates a second runs out in about 49 days); a
//!   table index keeps the table's 32 bits, so a loaded reference whose
//!   value does not fit them is malformed.
//! - `Create` (tag 1, 44 bytes): id (`u64`), kind (`u16`, a type key), two
//!   reserved bytes, parent reference, after reference (0 for first). A
//!   part of a motion's definition (`artboard_motions`: an animation, keyed
//!   object, keyed property, key frame or interpolator) is a `Create` whose
//!   parent is 0, none.
//! - `Set` (tag 2): object reference, property key (`u16`), value kind
//!   (`u8`), a reserved byte, then the value: a number (1) as its `f32` bit
//!   pattern, a whole number (2) as `u32`, a bool (3) as a `u32` that is 0
//!   or 1, a color (4) as `u32` (0xAARRGGBB); text (5) and bytes (6) as a
//!   `u32` length, the bytes, and zero bytes up to the next multiple of
//!   four; an object (7) as a reference; a file asset by its name (8) as
//!   text is.
//! - `Drop` (tag 3): the element's reference, and that is all (20 bytes)
//!   for a drop with no exit. A drop with an exit goes on with the exit's
//!   motion, as a `Play` gives one: 36 bytes, and 12 more for each target.
//! - `Move` (tag 4, 44 bytes): the box's, the parent's and the after
//!   references (0 for first).
//! - `Play` (tag 5): the motion id (`u64`), then its motion: the
//!   definition's reference, the target count (`u32`) and one reference
//!   for each target slot, 0 for a slot left empty. 32 bytes, and 12 more
//!   for each target.
//! - `End` (tag 6, 16 bytes): the motion id (`u64`).
//! - `PlayFollow` (tag 7): the motion id (`u64`), the source reference (0 for
//!   none), then its motion (definition reference, target count `u32`, and one
//!   reference per slot). 44 bytes, and 12 more for each target.
//! - `BindSource` (tag 8, 28 bytes): the motion id (`u64`) and the source
//!   reference (0 for none).
//! - `Bind` (tag 9, 32 bytes): the motion id (`u64`), the target slot (`u32`)
//!   and the object reference.
//! - `Input` (tag 10): the motion id (`u64`), the input id (`u64`), value kind
//!   (`u8`), three reserved bytes (zero), then the value, as `Set` carries one.
//! - `Fire` (tag 11, 24 bytes): the motion id (`u64`) and the input id (`u64`).
//! - `Sleep` (tag 12): asleep (`u32`, 0 for awake or 1 for asleep), the id
//!   count (`u32`), and one reference for each id (layout box or motion id).
//!   16 bytes, and 12 more for each id.
//!
//! Every command the engine takes has a record, and the encoder is one
//! match over `Command` with no other arm, so a command added to `Command`
//! does not compile until it has one. What the decoder reads is exactly
//! what the encoder writes.
//!
//! How the format grows. A command gains a record under a new tag, or a
//! new length of a record it already has, as `Drop` gained its exit; the
//! bytes of a record already written never change meaning, so the revision
//! stays and a buffer written for an older reader reads as it did. Only a
//! buffer that was refused can come to mean something: a `Create` whose
//! parent is none, refused as a missing reference before stage 3e, is now a
//! definition part (and a tree kind made with none is the engine's
//! refusal, `ParentMissing`). A reader older than a record refuses a buffer
//! holding it whole, as an unknown tag or a record longer than its
//! contents, naming the byte and the record. The revision moves only if a
//! record's existing bytes come to read differently.
//!
//! A buffer is a compiler's output, not an author's file, so a malformed
//! one is refused whole, naming the byte where it went wrong and the record
//! it was in: a short or over-long buffer, another magic, revision or
//! schema digest, a reserved or padding byte that is not zero, an unknown
//! tag, reference kind or value kind, a bool other than 0 or 1, text that
//! is not UTF-8, a record cut short or longer than its contents (a target
//! count included, checked against the record's length before anything is
//! kept for it), a loaded reference past the table index's 32 bits.
//! Nothing in a well-formed buffer is held to a bound of the format's own:
//! a text, bytes or target list is bounded by its record's `u32` length,
//! which is all a record can hold, and whatever the engine does with a
//! value it does on both routes alike (a number that is not finite is the
//! engine's refusal; a value past a limit the engine keeps is held there,
//! never refused).
use super::{CommandRefusal, SceneObject, SceneWriteError, SceneWriter};
use crate::mechanical_port::source::artboard::{
    BatchApplied, BatchProblem, Command, CommandId, CommandValue, ObjectRef, SurfaceFlight,
};

/// The first four bytes of every buffer.
pub const MAGIC: [u8; 4] = *b"NXCB";
/// The format revision this runtime reads.
pub const REVISION: u16 = 1;
/// The header's length in bytes.
pub const HEADER_LEN: usize = 24;
/// A record header's length in bytes: tag, reserved, length.
const RECORD_HEADER_LEN: usize = 8;
/// A reference's length in bytes: kind (`u32`) and value (`u64`).
const REFERENCE_LEN: usize = 12;
/// What a `Set` record holds before its value: header, object reference,
/// property key, value kind, reserved byte.
const SET_PREFIX_LEN: usize = RECORD_HEADER_LEN + REFERENCE_LEN + 4;
/// A `Drop` record with no exit: header and element.
const DROP_LEN: usize = RECORD_HEADER_LEN + REFERENCE_LEN;
/// A `Play` record before its motion: header and motion id.
const PLAY_PREFIX_LEN: usize = RECORD_HEADER_LEN + 8;
/// A motion with no target: the definition and the target count.
const MOTION_LEN: usize = REFERENCE_LEN + 4;
/// An `End` record: header and motion id.
const END_LEN: usize = RECORD_HEADER_LEN + 8;
/// A `PlayFollow` record before its motion: header, motion id and source.
const PLAY_FOLLOW_PREFIX_LEN: usize = RECORD_HEADER_LEN + 8 + REFERENCE_LEN;
/// A `BindSource` record: header, motion id and source.
const BIND_SOURCE_LEN: usize = RECORD_HEADER_LEN + 8 + REFERENCE_LEN;
/// A `Bind` record: header, motion id, slot and object.
const BIND_LEN: usize = RECORD_HEADER_LEN + 8 + 4 + REFERENCE_LEN;
/// What an `Input` record holds before its value: header, motion id, input id,
/// value kind, three reserved bytes.
const INPUT_PREFIX_LEN: usize = RECORD_HEADER_LEN + 8 + 8 + 4;
/// A `Fire` record: header, motion id and input id.
const FIRE_LEN: usize = RECORD_HEADER_LEN + 8 + 8;
/// A `Sleep` record before its ids: header, asleep bool (`u32`) and id count (`u32`).
const SLEEP_PREFIX_LEN: usize = RECORD_HEADER_LEN + 4 + 4;
/// A `BeginFlights` record before its flights: header and flight count (`u32`).
const BEGIN_FLIGHTS_PREFIX_LEN: usize = RECORD_HEADER_LEN + 4;
/// One `SurfaceFlight` entry: 7 object references (`record`, `element`,
/// `from`, `to`, `anchor`, `from_row_root`, `to_row_root`).
const SURFACE_FLIGHT_LEN: usize = 7 * REFERENCE_LEN;
/// An `EndFlights` record: header only.
const END_FLIGHTS_LEN: usize = RECORD_HEADER_LEN;

/// Record tags.
pub const TAG_CREATE: u16 = 1;
pub const TAG_SET: u16 = 2;
pub const TAG_DROP: u16 = 3;
pub const TAG_MOVE: u16 = 4;
pub const TAG_PLAY: u16 = 5;
pub const TAG_END: u16 = 6;
pub const TAG_PLAY_FOLLOW: u16 = 7;
pub const TAG_BIND_SOURCE: u16 = 8;
pub const TAG_BIND: u16 = 9;
pub const TAG_INPUT: u16 = 10;
pub const TAG_FIRE: u16 = 11;
pub const TAG_SLEEP: u16 = 12;
pub const TAG_BEGIN_FLIGHTS: u16 = 13;
pub const TAG_END_FLIGHTS: u16 = 14;

/// Reference kinds: none (only where a command takes none), an object the
/// instance was loaded with by table index, an object created by its id.
pub const REFERENCE_NONE: u32 = 0;
pub const REFERENCE_LOADED: u32 = 1;
pub const REFERENCE_ID: u32 = 2;

/// Value kinds of a `Set` record.
pub const VALUE_NUMBER: u8 = 1;
pub const VALUE_UNSIGNED: u8 = 2;
pub const VALUE_BOOL: u8 = 3;
pub const VALUE_COLOR: u8 = 4;
pub const VALUE_TEXT: u8 = 5;
pub const VALUE_BYTES: u8 = 6;
pub const VALUE_ID: u8 = 7;
pub const VALUE_ASSET: u8 = 8;

/// A digest of the schema the runtime reads commands by: every definition's
/// type key and name, and each of its properties' key, name, declared type
/// and field kind, in the schema's order. A producer writes the digest it
/// was built against into each buffer; a buffer with another is refused
/// whole, since its type and property keys may mean something else here.
pub const SCHEMA_DIGEST: u64 = schema_digest(nuxie_schema::generated::DEFINITIONS);

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

const fn fnv(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut at = 0;
    while at < bytes.len() {
        hash ^= bytes[at] as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        at += 1;
    }
    hash
}

/// `fnv` over `text` and a zero byte, so that names run together cannot
/// collide.
const fn fnv_text(hash: u64, text: &str) -> u64 {
    fnv(fnv(hash, text.as_bytes()), &[0])
}

const fn schema_digest(definitions: &[nuxie_schema::Definition]) -> u64 {
    let mut hash = FNV_OFFSET;
    let mut index = 0;
    while index < definitions.len() {
        let definition = &definitions[index];
        hash = fnv(hash, &definition.type_key.int.to_le_bytes());
        hash = fnv_text(hash, definition.name);
        let properties = definition.properties;
        let mut property = 0;
        while property < properties.len() {
            let entry = &properties[property];
            hash = fnv(hash, &entry.key.int.to_le_bytes());
            hash = fnv_text(hash, entry.name);
            hash = fnv_text(hash, entry.declared_type);
            hash = fnv(hash, &[entry.runtime_type as u8]);
            property += 1;
        }
        index += 1;
    }
    hash
}

/// A batch the buffer cannot carry, naming the command by its index. Every
/// command has a record; only its size can be past what one holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// The command's value or targets are too long for a record, whose
    /// length is a `u32`.
    TooLong { command: usize },
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLong { command } => write!(
                f,
                "command {command} does not fit a record of 4 GiB less one byte"
            ),
        }
    }
}

impl std::error::Error for EncodeError {}

/// The buffer for `commands`, with this runtime's schema digest.
pub fn encode_commands(commands: &[Command]) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::with_capacity(HEADER_LEN + 44 * commands.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&REVISION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    // The length, written once the records are.
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&SCHEMA_DIGEST.to_le_bytes());
    for (index, command) in commands.iter().enumerate() {
        let too_long = EncodeError::TooLong { command: index };
        let start = out.len();
        // One arm for each command, and no other: a command added to
        // `Command` has no buffer until it has a record here.
        match command {
            Command::Create {
                id,
                kind,
                parent,
                after,
            } => {
                put_record_header(&mut out, TAG_CREATE);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&kind.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                put_reference(&mut out, *parent);
                put_reference(&mut out, *after);
            }
            Command::Set {
                object,
                property,
                value,
            } => {
                put_record_header(&mut out, TAG_SET);
                put_reference(&mut out, Some(*object));
                out.extend_from_slice(&property.to_le_bytes());
                out.extend_from_slice(&[value_kind(value), 0]);
                put_value(&mut out, value, too_long)?;
            }
            Command::Drop { element, exit } => {
                put_record_header(&mut out, TAG_DROP);
                put_reference(&mut out, Some(*element));
                if let Some((definition, targets)) = exit {
                    put_motion(&mut out, *definition, targets, too_long)?;
                }
            }
            Command::Move { id, parent, after } => {
                put_record_header(&mut out, TAG_MOVE);
                put_reference(&mut out, Some(*id));
                put_reference(&mut out, Some(*parent));
                put_reference(&mut out, *after);
            }
            Command::Play {
                motion,
                definition,
                targets,
            } => {
                put_record_header(&mut out, TAG_PLAY);
                out.extend_from_slice(&motion.to_le_bytes());
                put_motion(&mut out, *definition, targets, too_long)?;
            }
            Command::PlayFollow {
                motion,
                definition,
                targets,
                source,
            } => {
                put_record_header(&mut out, TAG_PLAY_FOLLOW);
                out.extend_from_slice(&motion.to_le_bytes());
                put_reference(&mut out, *source);
                put_motion(&mut out, *definition, targets, too_long)?;
            }
            Command::BindSource { motion, source } => {
                put_record_header(&mut out, TAG_BIND_SOURCE);
                out.extend_from_slice(&motion.to_le_bytes());
                put_reference(&mut out, *source);
            }
            Command::End { motion } => {
                put_record_header(&mut out, TAG_END);
                out.extend_from_slice(&motion.to_le_bytes());
            }
            Command::Bind {
                motion,
                slot,
                object,
            } => {
                put_record_header(&mut out, TAG_BIND);
                out.extend_from_slice(&motion.to_le_bytes());
                out.extend_from_slice(&slot.to_le_bytes());
                put_reference(&mut out, Some(*object));
            }
            Command::Input {
                motion,
                input,
                value,
            } => {
                put_record_header(&mut out, TAG_INPUT);
                out.extend_from_slice(&motion.to_le_bytes());
                out.extend_from_slice(&input.to_le_bytes());
                out.extend_from_slice(&[value_kind(value), 0, 0, 0]);
                put_value(&mut out, value, too_long)?;
            }
            Command::Fire { motion, input } => {
                put_record_header(&mut out, TAG_FIRE);
                out.extend_from_slice(&motion.to_le_bytes());
                out.extend_from_slice(&input.to_le_bytes());
            }
            Command::Sleep { ids, asleep } => {
                put_record_header(&mut out, TAG_SLEEP);
                out.extend_from_slice(&u32::from(*asleep).to_le_bytes());
                let count = u32::try_from(ids.len()).map_err(|_| too_long)?;
                out.extend_from_slice(&count.to_le_bytes());
                for &id in ids {
                    put_reference(&mut out, Some(id));
                }
            }
            Command::BeginFlights { flights } => {
                put_record_header(&mut out, TAG_BEGIN_FLIGHTS);
                let count = u32::try_from(flights.len()).map_err(|_| too_long)?;
                out.extend_from_slice(&count.to_le_bytes());
                for flight in flights {
                    put_reference(&mut out, Some(flight.record));
                    put_reference(&mut out, Some(flight.element));
                    put_reference(&mut out, Some(flight.from));
                    put_reference(&mut out, Some(flight.to));
                    put_reference(&mut out, Some(flight.anchor));
                    put_reference(&mut out, flight.from_row_root);
                    put_reference(&mut out, flight.to_row_root);
                }
            }
            Command::EndFlights => {
                put_record_header(&mut out, TAG_END_FLIGHTS);
            }
        }
        let length = u32::try_from(out.len() - start).map_err(|_| too_long)?;
        out[start + 4..start + 8].copy_from_slice(&length.to_le_bytes());
    }
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_le_bytes());
    Ok(out)
}

/// A record's tag, its reserved bytes and a zero length, which the encoder
/// writes once the record's contents are.
fn put_record_header(out: &mut Vec<u8>, tag: u16) {
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
}

fn put_reference(out: &mut Vec<u8>, object: Option<ObjectRef>) {
    let (kind, value): (u32, u64) = match object {
        None => (REFERENCE_NONE, 0),
        Some(ObjectRef::Loaded(index)) => (REFERENCE_LOADED, u64::from(index)),
        Some(ObjectRef::Id(id)) => (REFERENCE_ID, id),
    };
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&value.to_le_bytes());
}

/// A motion as `Play` and an exit give one: the definition, the target
/// count and a reference for each slot, none for an empty one.
fn put_motion(
    out: &mut Vec<u8>,
    definition: ObjectRef,
    targets: &[Option<ObjectRef>],
    too_long: EncodeError,
) -> Result<(), EncodeError> {
    put_reference(out, Some(definition));
    let count = u32::try_from(targets.len()).map_err(|_| too_long)?;
    out.extend_from_slice(&count.to_le_bytes());
    for target in targets {
        put_reference(out, *target);
    }
    Ok(())
}

fn value_kind(value: &CommandValue) -> u8 {
    match value {
        CommandValue::Number(_) => VALUE_NUMBER,
        CommandValue::Unsigned(_) => VALUE_UNSIGNED,
        CommandValue::Bool(_) => VALUE_BOOL,
        CommandValue::Color(_) => VALUE_COLOR,
        CommandValue::Text(_) => VALUE_TEXT,
        CommandValue::Bytes(_) => VALUE_BYTES,
        CommandValue::Id(_) => VALUE_ID,
        CommandValue::Asset(_) => VALUE_ASSET,
    }
}

fn put_value(
    out: &mut Vec<u8>,
    value: &CommandValue,
    too_long: EncodeError,
) -> Result<(), EncodeError> {
    match value {
        CommandValue::Number(number) => out.extend_from_slice(&number.to_bits().to_le_bytes()),
        CommandValue::Unsigned(value) | CommandValue::Color(value) => {
            out.extend_from_slice(&value.to_le_bytes())
        }
        CommandValue::Bool(value) => out.extend_from_slice(&u32::from(*value).to_le_bytes()),
        CommandValue::Text(text) | CommandValue::Asset(text) => {
            put_bytes(out, text.as_bytes(), too_long)?
        }
        CommandValue::Bytes(bytes) => put_bytes(out, bytes, too_long)?,
        CommandValue::Id(object) => put_reference(out, Some(*object)),
    }
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8], too_long: EncodeError) -> Result<(), EncodeError> {
    let length = u32::try_from(bytes.len()).map_err(|_| too_long)?;
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(bytes);
    out.resize(out.len() + padding(bytes.len()), 0);
    Ok(())
}

/// The zero bytes after `length` bytes up to the next multiple of four.
fn padding(length: usize) -> usize {
    (4 - length % 4) % 4
}

/// Why a buffer was refused whole, where, and in which record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError {
    /// The byte the problem is at, from the start of the buffer.
    pub offset: usize,
    /// The position in the batch of the record it is in; none in the
    /// header.
    pub command: Option<usize>,
    pub problem: DecodeProblem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeProblem {
    /// Shorter than a header.
    TooShort {
        length: usize,
    },
    /// The first four bytes are not `NXCB`.
    BadMagic,
    /// A format revision this runtime does not read.
    UnknownRevision(u16),
    /// The header's length is not the buffer's.
    LengthMismatch {
        declared: u64,
        actual: u64,
    },
    /// The producer was built against another schema ([`SCHEMA_DIGEST`]).
    SchemaMismatch {
        buffer: u64,
        runtime: u64,
    },
    /// A reserved byte is not zero.
    ReservedNotZero,
    /// Fewer bytes are left than a record header, or than the record's
    /// length.
    Truncated,
    /// A record length shorter than a record header, or not a multiple of
    /// four.
    BadRecordLength(u32),
    UnknownTag(u16),
    /// The record's length is not what its contents take.
    RecordLength {
        declared: u32,
        expected: u64,
    },
    UnknownReferenceKind(u32),
    /// A reference the command needs names no object (kind 0).
    MissingReference,
    UnknownValueKind(u8),
    /// A bool other than 0 or 1.
    BoolNotCanonical(u32),
    /// Text that is not UTF-8.
    NotUtf8,
    /// A byte after text or bytes, up to the record's end, is not zero.
    PaddingNotZero,
    /// A loaded reference whose value does not fit a table index (`u32`).
    LoadedIndexTooWide(u64),
}

impl DecodeProblem {
    /// The problem's stable code: what a refusal carries across the C
    /// interface (`NuxSceneCommandOutcome::problem`).
    pub fn code(&self) -> u32 {
        match self {
            Self::TooShort { .. } => 1,
            Self::BadMagic => 2,
            Self::UnknownRevision(_) => 3,
            Self::LengthMismatch { .. } => 4,
            Self::SchemaMismatch { .. } => 5,
            Self::ReservedNotZero => 6,
            Self::Truncated => 7,
            Self::BadRecordLength(_) => 8,
            Self::UnknownTag(_) => 9,
            Self::RecordLength { .. } => 10,
            Self::UnknownReferenceKind(_) => 11,
            Self::MissingReference => 12,
            Self::UnknownValueKind(_) => 13,
            Self::BoolNotCanonical(_) => 14,
            Self::NotUtf8 => 15,
            Self::PaddingNotZero => 16,
            Self::LoadedIndexTooWide(_) => 17,
        }
    }
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "byte {}", self.offset)?;
        if let Some(command) = self.command {
            write!(f, ", command {command}")?;
        }
        match &self.problem {
            DecodeProblem::SchemaMismatch { buffer, runtime } => write!(
                f,
                ": the buffer's schema digest {buffer:#018x} is not this runtime's \
                 {runtime:#018x}"
            ),
            problem => write!(f, ": {problem:?}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Reads one buffer, front to back, never past its end.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    command: Option<usize>,
}

impl<'a> Reader<'a> {
    fn fail(&self, offset: usize, problem: DecodeProblem) -> DecodeError {
        DecodeError {
            offset,
            command: self.command,
            problem,
        }
    }

    /// The next `N` bytes. Every read is inside a record whose length was
    /// checked against the buffer, or inside the header.
    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let bytes = self
            .bytes
            .get(self.at..self.at + N)
            .and_then(|bytes| <[u8; N]>::try_from(bytes).ok())
            .ok_or_else(|| self.fail(self.at, DecodeProblem::Truncated))?;
        self.at += N;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        self.take().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        self.take().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, DecodeError> {
        self.take().map(u64::from_le_bytes)
    }

    fn reserved_u8(&mut self) -> Result<(), DecodeError> {
        let at = self.at;
        match self.u8()? {
            0 => Ok(()),
            _ => Err(self.fail(at, DecodeProblem::ReservedNotZero)),
        }
    }

    fn reserved_u16(&mut self) -> Result<(), DecodeError> {
        let at = self.at;
        match self.u16()? {
            0 => Ok(()),
            _ => Err(self.fail(at, DecodeProblem::ReservedNotZero)),
        }
    }

    /// A reference; none only when `optional`.
    fn reference(&mut self, optional: bool) -> Result<Option<ObjectRef>, DecodeError> {
        let at = self.at;
        let kind = self.u32()?;
        let value_at = self.at;
        let value = self.u64()?;
        match kind {
            REFERENCE_NONE if !optional => Err(self.fail(at, DecodeProblem::MissingReference)),
            REFERENCE_NONE if value != 0 => {
                Err(self.fail(value_at, DecodeProblem::ReservedNotZero))
            }
            REFERENCE_NONE => Ok(None),
            REFERENCE_LOADED => u32::try_from(value)
                .map(|index| Some(ObjectRef::Loaded(index)))
                .map_err(|_| self.fail(value_at, DecodeProblem::LoadedIndexTooWide(value))),
            REFERENCE_ID => Ok(Some(ObjectRef::Id(value))),
            kind => Err(self.fail(at, DecodeProblem::UnknownReferenceKind(kind))),
        }
    }

    fn object(&mut self) -> Result<ObjectRef, DecodeError> {
        Ok(self.reference(false)?.expect("a required reference"))
    }

    /// A motion, as `Play` and an exit give one, read to the end of the
    /// record that starts at `start` and declares `declared` bytes at
    /// `length_at`: its definition, its target count and its targets. The
    /// count is held to what the record's length holds before anything is
    /// kept for the targets, so nothing past the buffer's own size is ever
    /// allocated.
    fn motion(
        &mut self,
        start: usize,
        length_at: usize,
        declared: u32,
    ) -> Result<(ObjectRef, Vec<Option<ObjectRef>>), DecodeError> {
        let definition = self.object()?;
        let count = self.u32()?;
        let expected = (self.at - start) as u64 + REFERENCE_LEN as u64 * u64::from(count);
        if u64::from(declared) != expected {
            return Err(self.fail(
                length_at,
                DecodeProblem::RecordLength { declared, expected },
            ));
        }
        let mut targets = Vec::with_capacity(count as usize);
        for _ in 0..count {
            targets.push(self.reference(true)?);
        }
        Ok((definition, targets))
    }

    /// A `CommandValue`, as `Set` and `Input` carry one, read to the end of
    /// the record that starts at `start` with prefix `prefix_len`, total
    /// length `size` (`declared`), declared at `length_at`.
    #[allow(clippy::too_many_arguments)]
    fn value(
        &mut self,
        kind_at: usize,
        kind: u8,
        prefix_len: usize,
        start: usize,
        size: usize,
        length_at: usize,
        declared: u32,
    ) -> Result<CommandValue, DecodeError> {
        let expect = |reader: &Self, expected: usize| {
            if size == expected {
                Ok(())
            } else {
                Err(reader.fail(
                    length_at,
                    DecodeProblem::RecordLength {
                        declared,
                        expected: expected as u64,
                    },
                ))
            }
        };
        match kind {
            VALUE_NUMBER | VALUE_UNSIGNED | VALUE_BOOL | VALUE_COLOR => {
                expect(self, prefix_len + 4)?;
                let value_at = self.at;
                let bits = self.u32()?;
                match kind {
                    VALUE_NUMBER => Ok(CommandValue::Number(f32::from_bits(bits))),
                    VALUE_UNSIGNED => Ok(CommandValue::Unsigned(bits)),
                    VALUE_COLOR => Ok(CommandValue::Color(bits)),
                    _ => match bits {
                        0 => Ok(CommandValue::Bool(false)),
                        1 => Ok(CommandValue::Bool(true)),
                        bits => Err(self.fail(value_at, DecodeProblem::BoolNotCanonical(bits))),
                    },
                }
            }
            VALUE_ID => {
                expect(self, prefix_len + REFERENCE_LEN)?;
                Ok(CommandValue::Id(self.object()?))
            }
            VALUE_TEXT | VALUE_BYTES | VALUE_ASSET => {
                let count = self.u32()?;
                let expected =
                    (prefix_len as u64 + 4) + u64::from(count) + padding(count as usize) as u64;
                if size as u64 != expected {
                    return Err(self.fail(
                        length_at,
                        DecodeProblem::RecordLength { declared, expected },
                    ));
                }
                let content_at = self.at;
                let content = &self.bytes[content_at..content_at + count as usize];
                let pad_at = content_at + count as usize;
                if let Some(nonzero) = self.bytes[pad_at..start + size]
                    .iter()
                    .position(|byte| *byte != 0)
                {
                    return Err(self.fail(pad_at + nonzero, DecodeProblem::PaddingNotZero));
                }
                self.at = start + size;
                if kind == VALUE_BYTES {
                    Ok(CommandValue::Bytes(content.to_vec()))
                } else {
                    let text = std::str::from_utf8(content).map_err(|error| {
                        self.fail(content_at + error.valid_up_to(), DecodeProblem::NotUtf8)
                    })?;
                    if kind == VALUE_TEXT {
                        Ok(CommandValue::Text(text.to_owned()))
                    } else {
                        Ok(CommandValue::Asset(text.to_owned()))
                    }
                }
            }
            kind => Err(self.fail(kind_at, DecodeProblem::UnknownValueKind(kind))),
        }
    }
}

/// The commands `bytes` holds, or why the buffer is refused whole.
pub fn decode_commands(bytes: &[u8]) -> Result<Vec<Command>, DecodeError> {
    let mut reader = Reader {
        bytes,
        at: 0,
        command: None,
    };
    if bytes.len() < HEADER_LEN {
        return Err(reader.fail(
            0,
            DecodeProblem::TooShort {
                length: bytes.len(),
            },
        ));
    }
    if reader.take::<4>()? != MAGIC {
        return Err(reader.fail(0, DecodeProblem::BadMagic));
    }
    let revision = reader.u16()?;
    if revision != REVISION {
        return Err(reader.fail(4, DecodeProblem::UnknownRevision(revision)));
    }
    reader.reserved_u16()?;
    let declared = reader.u64()?;
    let actual = bytes.len() as u64;
    if declared != actual {
        return Err(reader.fail(8, DecodeProblem::LengthMismatch { declared, actual }));
    }
    let digest = reader.u64()?;
    if digest != SCHEMA_DIGEST {
        return Err(reader.fail(
            16,
            DecodeProblem::SchemaMismatch {
                buffer: digest,
                runtime: SCHEMA_DIGEST,
            },
        ));
    }
    let mut commands = Vec::new();
    while reader.at < bytes.len() {
        reader.command = Some(commands.len());
        let start = reader.at;
        if bytes.len() - start < RECORD_HEADER_LEN {
            return Err(reader.fail(start, DecodeProblem::Truncated));
        }
        let tag = reader.u16()?;
        reader.reserved_u16()?;
        let length = reader.u32()?;
        let length_at = start + 4;
        let size = length as usize;
        if size < RECORD_HEADER_LEN || size % 4 != 0 {
            return Err(reader.fail(length_at, DecodeProblem::BadRecordLength(length)));
        }
        if size > bytes.len() - start {
            return Err(reader.fail(length_at, DecodeProblem::Truncated));
        }
        let wrong_length = |reader: &Reader<'_>, expected: usize| {
            reader.fail(
                length_at,
                DecodeProblem::RecordLength {
                    declared: length,
                    expected: expected as u64,
                },
            )
        };
        let expect = |reader: &Reader<'_>, expected: usize| {
            if size == expected {
                Ok(())
            } else {
                Err(wrong_length(reader, expected))
            }
        };
        // Within the record only: each length is checked before what it
        // covers is read, so a read never passes the record's end.
        let mut record = Reader {
            bytes: &bytes[..start + size],
            at: reader.at,
            command: reader.command,
        };
        let command = match tag {
            TAG_CREATE => {
                expect(&reader, RECORD_HEADER_LEN + 12 + 2 * REFERENCE_LEN)?;
                let id: CommandId = record.u64()?;
                let kind = record.u16()?;
                record.reserved_u16()?;
                // None: a part of a motion's definition.
                let parent = record.reference(true)?;
                let after = record.reference(true)?;
                Command::Create {
                    id,
                    kind,
                    parent,
                    after,
                }
            }
            TAG_SET => {
                if size < SET_PREFIX_LEN + 4 {
                    return Err(wrong_length(&reader, SET_PREFIX_LEN + 4));
                }
                let object = record.object()?;
                let property = record.u16()?;
                let kind_at = record.at;
                let kind = record.u8()?;
                record.reserved_u8()?;
                let value = record.value(
                    kind_at,
                    kind,
                    SET_PREFIX_LEN,
                    start,
                    size,
                    length_at,
                    length,
                )?;
                Command::Set {
                    object,
                    property,
                    value,
                }
            }
            TAG_DROP => {
                // No exit, or an exit's motion after the element.
                if size != DROP_LEN && size < DROP_LEN + MOTION_LEN {
                    return Err(wrong_length(
                        &reader,
                        if size < DROP_LEN {
                            DROP_LEN
                        } else {
                            DROP_LEN + MOTION_LEN
                        },
                    ));
                }
                let element = record.object()?;
                let exit = if size == DROP_LEN {
                    None
                } else {
                    Some(record.motion(start, length_at, length)?)
                };
                Command::Drop { element, exit }
            }
            TAG_MOVE => {
                expect(&reader, RECORD_HEADER_LEN + 3 * REFERENCE_LEN)?;
                let id = record.object()?;
                let parent = record.object()?;
                let after = record.reference(true)?;
                Command::Move { id, parent, after }
            }
            TAG_PLAY => {
                if size < PLAY_PREFIX_LEN + MOTION_LEN {
                    return Err(wrong_length(&reader, PLAY_PREFIX_LEN + MOTION_LEN));
                }
                let motion: CommandId = record.u64()?;
                let (definition, targets) = record.motion(start, length_at, length)?;
                Command::Play {
                    motion,
                    definition,
                    targets,
                }
            }
            TAG_END => {
                expect(&reader, END_LEN)?;
                Command::End {
                    motion: record.u64()?,
                }
            }
            TAG_PLAY_FOLLOW => {
                if size < PLAY_FOLLOW_PREFIX_LEN + MOTION_LEN {
                    return Err(wrong_length(&reader, PLAY_FOLLOW_PREFIX_LEN + MOTION_LEN));
                }
                let motion: CommandId = record.u64()?;
                let source = record.reference(true)?;
                let (definition, targets) = record.motion(start, length_at, length)?;
                Command::PlayFollow {
                    motion,
                    definition,
                    targets,
                    source,
                }
            }
            TAG_BIND_SOURCE => {
                expect(&reader, BIND_SOURCE_LEN)?;
                let motion: CommandId = record.u64()?;
                let source = record.reference(true)?;
                Command::BindSource { motion, source }
            }
            TAG_BIND => {
                expect(&reader, BIND_LEN)?;
                let motion: CommandId = record.u64()?;
                let slot = record.u32()?;
                let object = record.object()?;
                Command::Bind {
                    motion,
                    slot,
                    object,
                }
            }
            TAG_INPUT => {
                if size < INPUT_PREFIX_LEN + 4 {
                    return Err(wrong_length(&reader, INPUT_PREFIX_LEN + 4));
                }
                let motion: CommandId = record.u64()?;
                let input: CommandId = record.u64()?;
                let kind_at = record.at;
                let kind = record.u8()?;
                record.reserved_u8()?;
                record.reserved_u8()?;
                record.reserved_u8()?;
                let value = record.value(
                    kind_at,
                    kind,
                    INPUT_PREFIX_LEN,
                    start,
                    size,
                    length_at,
                    length,
                )?;
                Command::Input {
                    motion,
                    input,
                    value,
                }
            }
            TAG_FIRE => {
                expect(&reader, FIRE_LEN)?;
                let motion: CommandId = record.u64()?;
                let input: CommandId = record.u64()?;
                Command::Fire { motion, input }
            }
            TAG_SLEEP => {
                if size < SLEEP_PREFIX_LEN {
                    return Err(wrong_length(&reader, SLEEP_PREFIX_LEN));
                }
                let asleep_at = record.at;
                let asleep = match record.u32()? {
                    0 => false,
                    1 => true,
                    bits => {
                        return Err(record.fail(asleep_at, DecodeProblem::BoolNotCanonical(bits)));
                    }
                };
                let count = record.u32()?;
                let expected = SLEEP_PREFIX_LEN as u64 + u64::from(count) * REFERENCE_LEN as u64;
                if size as u64 != expected {
                    return Err(record.fail(
                        length_at,
                        DecodeProblem::RecordLength {
                            declared: length,
                            expected,
                        },
                    ));
                }
                let mut ids = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    ids.push(record.object()?);
                }
                Command::Sleep { ids, asleep }
            }
            TAG_BEGIN_FLIGHTS => {
                if size < BEGIN_FLIGHTS_PREFIX_LEN {
                    return Err(wrong_length(&reader, BEGIN_FLIGHTS_PREFIX_LEN));
                }
                let count = record.u32()?;
                let expected = (BEGIN_FLIGHTS_PREFIX_LEN as u64)
                    .checked_add(u64::from(count) * SURFACE_FLIGHT_LEN as u64)
                    .unwrap_or(u64::MAX);
                if size as u64 != expected {
                    return Err(record.fail(
                        length_at,
                        DecodeProblem::RecordLength {
                            declared: length,
                            expected,
                        },
                    ));
                }
                let mut flights = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    flights.push(SurfaceFlight {
                        record: record.object()?,
                        element: record.object()?,
                        from: record.object()?,
                        to: record.object()?,
                        anchor: record.object()?,
                        from_row_root: record.reference(true)?,
                        to_row_root: record.reference(true)?,
                    });
                }
                Command::BeginFlights { flights }
            }
            TAG_END_FLIGHTS => {
                expect(&reader, END_FLIGHTS_LEN)?;
                Command::EndFlights
            }
            tag => return Err(reader.fail(start, DecodeProblem::UnknownTag(tag))),
        };
        debug_assert_eq!(record.at, start + size, "a record is read to its end");
        reader.at = start + size;
        commands.push(command);
    }
    Ok(commands)
}

/// The kind of a refusal, as the C interface reports it
/// (`NuxSceneCommandOutcome::refusal`); 0 is a batch that applied.
pub mod refusal {
    /// The batch applied.
    pub const APPLIED: u32 = 0;
    /// The buffer is malformed (`DecodeProblem`), refused whole.
    pub const BUFFER: u32 = 1;
    /// The buffer was made against another schema
    /// (`DecodeProblem::SchemaMismatch`), refused whole.
    pub const SCHEMA: u32 = 2;
    /// The target names no instance the round can reach
    /// (`SceneWriteError`).
    pub const TARGET: u32 = 3;
    /// The engine refused a command, or attaching what the batch created
    /// failed (`BatchProblem`).
    pub const COMMAND: u32 = 4;
}

impl CommandRefusal {
    /// The kind of refusal ([`refusal`]).
    pub fn kind(&self) -> u32 {
        match self {
            Self::Buffer(DecodeError {
                problem: DecodeProblem::SchemaMismatch { .. },
                ..
            }) => refusal::SCHEMA,
            Self::Buffer(_) => refusal::BUFFER,
            Self::Target(_) => refusal::TARGET,
            Self::Batch(_) => refusal::COMMAND,
        }
    }

    /// The problem's stable code within its kind: `DecodeProblem::code`,
    /// `scene_write_error_code` or `batch_problem_code`.
    pub fn problem_code(&self) -> u32 {
        match self {
            Self::Buffer(error) => error.problem.code(),
            Self::Target(error) => scene_write_error_code(*error),
            Self::Batch(error) => batch_problem_code(&error.problem),
        }
    }

    /// The position in the batch of the command refused, or of the record
    /// a malformation is in.
    pub fn command_index(&self) -> Option<usize> {
        match self {
            Self::Buffer(error) => error.command,
            Self::Target(_) => None,
            Self::Batch(error) => Some(error.command),
        }
    }

    /// The byte a malformation is at.
    pub fn byte_offset(&self) -> Option<usize> {
        match self {
            Self::Buffer(error) => Some(error.offset),
            Self::Target(_) | Self::Batch(_) => None,
        }
    }
}

/// A target refusal's stable code. A new problem takes the next code; a
/// code is never given to another problem.
pub fn scene_write_error_code(error: SceneWriteError) -> u32 {
    match error {
        SceneWriteError::NotFound => 1,
        SceneWriteError::PathNotFound => 2,
        SceneWriteError::UnknownProperty => 3,
        SceneWriteError::InvalidValue => 4,
        SceneWriteError::NotKeyedList => 5,
        SceneWriteError::NoRowArtboard => 6,
        SceneWriteError::NotRowArtboard => 7,
        SceneWriteError::KeyExists => 8,
        SceneWriteError::KeyNotFound => 9,
        SceneWriteError::PlaceOutOfRange => 10,
        SceneWriteError::NotReplaceable => 11,
        SceneWriteError::UnknownInput => 12,
        SceneWriteError::UnknownObjectKind => 13,
    }
}

/// An engine refusal's stable code. A new problem takes the next code; a
/// code is never given to another problem. Retired with the problem they
/// named: 2 (an id in use) and 3 (a dropped id), which one id mark replaced
/// (65).
pub fn batch_problem_code(problem: &BatchProblem) -> u32 {
    match problem {
        BatchProblem::NotAnInstance => 1,
        BatchProblem::UnknownKind(_) => 4,
        BatchProblem::NotAComponent(_) => 5,
        BatchProblem::RefusedKind { .. } => 6,
        BatchProblem::NoSuchObject(_) => 7,
        BatchProblem::BeingDropped(_) => 8,
        BatchProblem::ParentNotLayoutBox(_) => 9,
        BatchProblem::ParentNotNew(_) => 10,
        BatchProblem::AfterNotChild { .. } => 11,
        // 12 was `AfterNotLast`, lifted when `Create` under a new parent took
        // any earlier child or none as `after` (UNIV-7604); it is retired.
        BatchProblem::ParentIdNotSettable => 13,
        BatchProblem::PropertyNotOnKind { .. } => 14,
        BatchProblem::ValueDoesNotFit { .. } => 15,
        BatchProblem::ValueOutOfRange { .. } => 16,
        BatchProblem::NotFinite { .. } => 17,
        BatchProblem::NamesItself { .. } => 18,
        BatchProblem::BytesOnExistingObject { .. } => 19,
        BatchProblem::ResolvedOnlyAtAttach { .. } => 20,
        BatchProblem::NoChangeCallback { .. } => 21,
        BatchProblem::ValueNotRead { .. } => 22,
        BatchProblem::NotAFileProperty { .. } => 23,
        BatchProblem::ReadOnlyAtLoad { .. } => 24,
        BatchProblem::NamesAnAsset { .. } => 25,
        BatchProblem::DropNotLayoutBox(_) => 26,
        // 27 was `DropWhileStateMachineBound`, lifted when a bound state
        // machine's derived hit lists left out leaving boxes (UNIV-8172); it
        // is retired.
        BatchProblem::DropRoot => 28,
        BatchProblem::DropNewObject(_) => 29,
        BatchProblem::DropInsideDrop { .. } => 30,
        BatchProblem::DropTwice(_) => 31,
        BatchProblem::RegistersOnExisting { .. } => 32,
        BatchProblem::DropCutsReference { .. } => 33,
        BatchProblem::MoveNotLayoutBox(_) => 34,
        BatchProblem::MoveRoot => 35,
        BatchProblem::MoveFromNonLayoutBox(_) => 36,
        BatchProblem::MoveNewObject(_) => 37,
        BatchProblem::MoveTwice(_) => 38,
        BatchProblem::MoveUnderItself(_) => 39,
        // 40 was `MoveWhileStateMachineBound`, which stage 2 lifted
        // (UNIV-7709); it is retired.
        BatchProblem::MoveHoldsHost { .. } => 41,
        BatchProblem::Lifecycle { .. } => 42,
        BatchProblem::UnknownAsset { .. } => 43,
        BatchProblem::AmbiguousAsset { .. } => 44,
        BatchProblem::ShapeAboveBox { .. } => 45,
        BatchProblem::MoveOutsideLayout { .. } => 46,
        BatchProblem::ParentMissing => 47,
        BatchProblem::DefinitionHasParent => 48,
        BatchProblem::ParentNotInTree(_) => 49,
        BatchProblem::NoOwner { .. } => 50,
        BatchProblem::DefinitionIsFixed(_) => 51,
        BatchProblem::WrongKind { .. } => 52,
        BatchProblem::NoKeyFrames => 53,
        BatchProblem::NotAMotionDefinition(_) => 54,
        BatchProblem::SlotOutOfRange { .. } => 55,
        BatchProblem::SlotEmpty { .. } => 56,
        BatchProblem::TargetLacksProperty { .. } => 57,
        BatchProblem::NoSuchMotion(_) => 58,
        BatchProblem::LoopHasNoLength => 59,
        BatchProblem::Leaving(_) => 60,
        BatchProblem::ExitWhileLeaving(_) => 61,
        BatchProblem::ExitLoops => 62,
        BatchProblem::ExitTargetOutside { .. } => 63,
        BatchProblem::ExitSplitsReference { .. } => 64,
        BatchProblem::IdNotAboveMark { .. } => 65,
        BatchProblem::NoSuchPhysics { .. } => 66,
        BatchProblem::OwnerOfWrongKind { .. } => 67,
        BatchProblem::NoEntryState => 68,
        BatchProblem::StateOutOfRange { .. } => 69,
        BatchProblem::InvalidHold { .. } => 70,
        BatchProblem::NoSuchInput { .. } => 71,
        BatchProblem::InputOfWrongKind { .. } => 72,
        BatchProblem::NotAnAnimator(_) => 73,
        BatchProblem::NotPlaying(_) => 74,
        BatchProblem::NotAnInput(_) => 75,
        BatchProblem::WrongInputKind(_) => 76,
        BatchProblem::InputNotFinite(_) => 77,
        BatchProblem::TooManyLayers => 78,
        BatchProblem::DuplicateFollow => 79,
        BatchProblem::FollowDefinitionPropertyNotSettable { .. } => 80,
        BatchProblem::FollowRangeEmpty => 81,
        BatchProblem::FollowDefinitionRequiresPlayFollow => 82,
        BatchProblem::DefinitionHasNoFollow => 83,
        BatchProblem::NotCssMode => 84,
        BatchProblem::NotAFollowSource { .. } => 85,
        BatchProblem::NotAFollowMotion(_) => 86,
        BatchProblem::ParentNotScriptedDrawable(_) => 87,
        BatchProblem::MissingScriptAsset => 88,
        BatchProblem::AssetNotImage { .. } => 89,
        BatchProblem::AssetNotVideo { .. } => 90,
        BatchProblem::SleepNotLayoutBox(_) => 91,
        BatchProblem::SleepRoot => 92,
        BatchProblem::InvalidFlight(_) => 93,
    }
}

impl SceneWriter<'_> {
    /// Apply the batch the buffer `bytes` holds to the instance `target`
    /// names (`apply_commands`), inside the driver round. A malformed
    /// buffer, or one made against another schema, is refused whole before
    /// any command is read (`CommandRefusal::Buffer`) and changes nothing;
    /// a well-formed one is the batch its commands are, on the same check
    /// and apply as `apply_commands`.
    pub fn apply_command_buffer(
        &mut self,
        target: &SceneObject,
        bytes: &[u8],
    ) -> Result<BatchApplied, CommandRefusal> {
        let commands = decode_commands(bytes).map_err(CommandRefusal::Buffer)?;
        self.apply_commands(target, &commands)
    }
}
