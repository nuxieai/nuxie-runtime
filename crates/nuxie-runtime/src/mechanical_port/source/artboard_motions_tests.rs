//! Our layer (UNIV-7604, stage 3b): linear motion by command
//! (artboard_motions.rs). The oracle replays real files' animations: each
//! animation's records become a definition made by command and played on
//! the objects its keyed objects name, and every frame must equal the file
//! loaded with that animation alone, advanced by the same elapsed times.
use super::*;
use crate::live_move_fixture::{V, obj};
use crate::mechanical_port::source::{
    animation::{keyed_object::KeyedObject, linear_animation_instance::take_keyed_callbacks},
    generated::{
        animation::{
            keyed_object_base::KeyedObjectBase, keyed_property_base::KeyedPropertyBase,
            linear_animation_base::LinearAnimationBase,
        },
        world_transform_component_base::WorldTransformComponentBase,
    },
    layout_component::LayoutComponentFlags,
};
use artboard_commands::artboard_motions::{Part, definition_part};

/// Ids the oracle gives, above the tree's and rising in the order its batch
/// gives them: the interpolators a definition makes for itself, in the order
/// it first names them, then its parts, by record, then its motion.
const INTERPOLATOR_IDS: CommandId = 1_000_000;
const PART_IDS: CommandId = 2_000_000;
const MOTION_IDS: CommandId = 3_000_000;

/// At most this many animations of one source are replayed.
const ANIMATIONS_PER_SOURCE: usize = 3;

/// Draw one frame of `live` into a fresh recording, with no advance.
fn draw(live: &Live) -> String {
    live.factory.borrow_mut().clear();
    let mut renderer = live.factory.borrow().make_renderer();
    live.instance.draw(&mut renderer);
    live.factory
        .borrow()
        .canonical_recording()
        .stream()
        .to_owned()
}

/// What a keyed property of a target reads, in words.
fn keyed_value(object: &CoreHandle, key: u32) -> String {
    let Ok(key) = i32::try_from(key) else {
        return String::new();
    };
    match CoreRegistry::property_field_id(key) {
        0 => format!("{:?}", CoreRegistry::get_uint_handle(object, key)),
        1 => format!("{:?}", CoreRegistry::get_string_handle(object, key)),
        2 => format!("{:?}", CoreRegistry::get_double_handle(object, key)),
        3 => format!("{:?}", CoreRegistry::get_color_handle(object, key)),
        4 => format!("{:?}", CoreRegistry::get_bool_handle(object, key)),
        _ => String::new(),
    }
}

/// A target's world transform and opacity, in words.
fn placed(object: &CoreHandle) -> String {
    object
        .with(|object| {
            object.as_world_transform_component().map(|component| {
                format!(
                    "{:?} opacity {:?}",
                    component.world_transform(),
                    component.child_opacity()
                )
            })
        })
        .flatten()
        .unwrap_or_default()
}

/// One frame of a motion, compared by value.
#[derive(Debug, PartialEq)]
struct MotionFrame {
    snapshot: Snapshot,
    /// Each keyed property of each target: slot, key and what it reads.
    keyed: Vec<String>,
    /// Each target's world transform and opacity, by slot.
    placed: Vec<String>,
    /// The keyed callbacks the frame reported: target place, key, elapsed.
    callbacks: Vec<String>,
}

impl MotionFrame {
    fn of(live: &Live, targets: &[Option<CoreHandle>], keys: &[(u32, u32)]) -> Self {
        let stream = draw(live);
        let (_, order) = tree_paths(&live.root);
        let paths: HashMap<CoreHandle, String> = order.into_iter().collect();
        let callbacks = take_keyed_callbacks()
            .into_iter()
            .map(|(target, key, elapsed)| {
                format!(
                    "{} {key} {elapsed:?}",
                    paths
                        .get(&target)
                        .map_or("outside the tree", String::as_str)
                )
            })
            .collect();
        let target = |slot: u32| targets.get(slot as usize).cloned().flatten();
        Self {
            snapshot: Snapshot::of(&live.root, stream),
            keyed: keys
                .iter()
                .map(|(slot, key)| {
                    format!(
                        "{slot} {key} {}",
                        target(*slot).map_or_else(String::new, |object| keyed_value(&object, *key))
                    )
                })
                .collect(),
            placed: targets
                .iter()
                .map(|object| object.as_ref().map_or_else(String::new, placed))
                .collect(),
            callbacks,
        }
    }

    fn difference(&self, other: &Self) -> Option<String> {
        self.snapshot
            .difference(&other.snapshot)
            .or_else(|| {
                (self.keyed != other.keyed)
                    .then(|| format!("keyed values {:?} vs {:?}", self.keyed, other.keyed))
            })
            .or_else(|| {
                (self.placed != other.placed)
                    .then(|| format!("placement {:?} vs {:?}", self.placed, other.placed))
            })
            .or_else(|| {
                (self.callbacks != other.callbacks).then(|| {
                    format!(
                        "keyed callbacks {:?} vs {:?}",
                        self.callbacks, other.callbacks
                    )
                })
            })
    }
}

/// A command value for one decoded field of a definition record, or None
/// for a field the kind's decoder does not read.
fn field_value(record: &Record, key: u16, field: &Field) -> Result<Option<CommandValue>, String> {
    let mut scratch = crate::make_core(record.kind.into()).ok_or("unknown kind")?;
    let mut bytes = Vec::new();
    Record {
        kind: 0,
        props: vec![(key, field.clone())],
    }
    .write(&mut bytes, |_, value| value);
    let mut reader = BinaryReader::new(&bytes);
    reader.read_var_uint64();
    let read_key = reader.read_var_uint64() as u16;
    if !scratch.deserialize(read_key, &mut reader) {
        return Ok(None);
    }
    Ok(Some(match field {
        Field::Uint(value) => CommandValue::Unsigned(
            u32::try_from(*value).map_err(|_| format!("{}: {key} too large", record.name()))?,
        ),
        Field::Bytes(bytes) => {
            let declared = nuxie_schema::property_by_key_in_hierarchy(record.kind, key)
                .map(|(_, property)| property.declared_type);
            if declared == Some("Bytes") {
                CommandValue::Bytes(bytes.clone())
            } else {
                CommandValue::Text(
                    String::from_utf8(bytes.clone())
                        .map_err(|_| format!("{}: {key} is not text", record.name()))?,
                )
            }
        }
        Field::Double(value) => CommandValue::Number(*value),
        Field::Color(value) => CommandValue::Color(*value),
        Field::Bool(value) => CommandValue::Bool(*value),
        Field::Raw(_) => return Err(format!("{}: {key} of no field kind", record.name())),
    }))
}

/// One animation of a source, replayed.
struct MotionCase {
    /// The commands that make the definition and play it, after the tree.
    commands: Vec<Command>,
    /// The file loaded with this animation alone.
    file: Vec<u8>,
    /// The table index of each slot's target.
    targets: Vec<usize>,
    /// Each keyed property: slot and key.
    keys: Vec<(u32, u32)>,
    /// The animation's length in seconds.
    seconds: f32,
    /// Interpolators the definition makes for itself, rather than naming
    /// the loaded ones.
    makes_interpolators: bool,
    marks: Vec<&'static str>,
}

/// The commands for animation `index` of `translation`, played as motion
/// `MOTION_IDS + index`, with its loop replaced by `loop_value` when given,
/// and with interpolators made by the batch when `make_interpolators`.
fn motion_case(
    translation: &Translation,
    index: usize,
    loop_value: Option<u32>,
    make_interpolators: bool,
) -> Result<MotionCase, String> {
    let records = &translation.animations[index];
    let table = &translation.table;
    // The tree is made whole first (`tree_commands`).
    let ids = translation.ids_after(&translation.all());
    let mut targets: Vec<usize> = Vec::new();
    let mut keys = Vec::new();
    let mut commands = Vec::new();
    let mut interpolators: Vec<usize> = Vec::new();
    let mut parts = Vec::new();
    let mut slot = 0;
    let mut marks = Vec::new();
    for (at, record) in records.iter().enumerate() {
        let id = PART_IDS + at as CommandId;
        parts.push(Command::Create {
            id,
            kind: record.kind,
            parent: None,
            after: None,
        });
        for (key, field) in &record.props {
            let set = |value| Command::Set {
                object: ObjectRef::Id(id),
                property: *key,
                value,
            };
            if record.is_a("KeyedObject") && *key == KeyedObjectBase::OBJECT_ID_PROPERTY_KEY {
                let Field::Uint(named) = field else {
                    return Err("objectId of no whole number".to_owned());
                };
                let named = *named as usize;
                if named >= table.len() {
                    return Err("KeyedObject names no object".to_owned());
                }
                slot = match targets.iter().position(|target| *target == named) {
                    Some(at) => at,
                    None => {
                        targets.push(named);
                        targets.len() - 1
                    }
                };
                parts.push(set(CommandValue::Unsigned(slot as u32)));
                continue;
            }
            if record.is_a("LinearAnimation")
                && *key == LinearAnimationBase::LOOP_VALUE_PROPERTY_KEY
                && loop_value.is_some()
            {
                continue;
            }
            if artboard_commands::is_table_id(record.kind, *key) {
                let Field::Uint(named) = field else {
                    return Err("an id of no whole number".to_owned());
                };
                let named = *named as usize;
                if named >= table.len() {
                    continue;
                }
                let reference = if make_interpolators && table[named].is_a("KeyFrameInterpolator") {
                    let at = interpolators
                        .iter()
                        .position(|made| *made == named)
                        .unwrap_or_else(|| {
                            interpolators.push(named);
                            interpolators.len() - 1
                        });
                    ObjectRef::Id(INTERPOLATOR_IDS + at as CommandId)
                } else {
                    translation.reference(&ids, named)
                };
                parts.push(set(CommandValue::Id(reference)));
                continue;
            }
            if let Some(value) = field_value(record, *key, field)? {
                parts.push(set(value));
            }
        }
        if record.is_a("KeyedProperty") {
            let key = record
                .uint(KeyedPropertyBase::PROPERTY_KEY_PROPERTY_KEY)
                .unwrap_or(0) as u32;
            keys.push((slot as u32, key));
            let target = &table[targets[slot]];
            if key == u32::from(LayoutComponentBase::CLIP_PROPERTY_KEY) {
                marks.push("clip");
            }
            if crate::css_layout::paint_order::is_transform_property(key)
                && target.is_a("LayoutComponent")
            {
                marks.push("transform");
            }
            if crate::css_layout::record::is_layout_key(key) && target.is_a("LayoutCssStyle") {
                marks.push("layout");
            }
        }
    }
    if let Some(loop_value) = loop_value {
        parts.push(Command::Set {
            object: ObjectRef::Id(PART_IDS),
            property: LinearAnimationBase::LOOP_VALUE_PROPERTY_KEY,
            value: CommandValue::Unsigned(loop_value),
        });
    }
    for (at, named) in interpolators.iter().enumerate() {
        let record = &table[*named];
        let id = INTERPOLATOR_IDS + at as CommandId;
        commands.push(Command::Create {
            id,
            kind: record.kind,
            parent: None,
            after: None,
        });
        for (key, field) in &record.props {
            if let Some(value) = field_value(record, *key, field)? {
                commands.push(Command::Set {
                    object: ObjectRef::Id(id),
                    property: *key,
                    value,
                });
            }
        }
    }
    commands.extend(parts);
    commands.push(Command::Play {
        motion: MOTION_IDS + index as CommandId,
        definition: ObjectRef::Id(PART_IDS),
        targets: targets
            .iter()
            .map(|target| Some(translation.reference(&ids, *target)))
            .collect(),
    });
    // The file side: this animation alone, its loop replaced the same way.
    let mut file = translation.head.clone();
    for record in table {
        record.write(&mut file, |_, value| value);
    }
    for record in records {
        let mut record = record.clone();
        if let Some(loop_value) = loop_value
            && record.is_a("LinearAnimation")
        {
            record
                .props
                .retain(|(key, _)| *key != LinearAnimationBase::LOOP_VALUE_PROPERTY_KEY);
            record.props.push((
                LinearAnimationBase::LOOP_VALUE_PROPERTY_KEY,
                Field::Uint(loop_value.into()),
            ));
        }
        record.write(&mut file, |_, value| value);
    }
    file.extend_from_slice(&translation.tail);
    let animation = &records[0];
    let fps = animation
        .uint(LinearAnimationBase::FPS_PROPERTY_KEY)
        .unwrap_or(60)
        .max(1) as f32;
    let duration = animation
        .uint(LinearAnimationBase::DURATION_PROPERTY_KEY)
        .unwrap_or(60) as f32;
    marks.sort_unstable();
    marks.dedup();
    Ok(MotionCase {
        commands,
        file,
        targets,
        keys,
        seconds: duration / fps,
        makes_interpolators: !interpolators.is_empty(),
        marks,
    })
}

/// The tree commands of `translation`, made whole in one batch.
fn tree_commands(translation: &Translation) -> Result<Vec<Command>, String> {
    let none = vec![false; translation.table.len()];
    translation
        .commands(&mut Ids::default(), &translation.all(), &none)
        .map_err(|error| format!("{error:?}"))
}

/// Each slot's target in `live`, the command side: as the commands name it.
fn command_targets(
    live: &Live,
    translation: &Translation,
    case: &MotionCase,
) -> Vec<Option<CoreHandle>> {
    let ids = translation.ids_after(&translation.all());
    case.targets
        .iter()
        .map(|index| match translation.reference(&ids, *index) {
            ObjectRef::Loaded(place) => live.table().get(place as usize).cloned().flatten(),
            ObjectRef::Id(id) => live.instance.command_object(id),
        })
        .collect()
}

/// Each slot's target in the file loaded whole.
fn file_targets(live: &Live, case: &MotionCase) -> Vec<Option<CoreHandle>> {
    let table = live.table();
    case.targets
        .iter()
        .map(|index| table.get(*index).cloned().flatten())
        .collect()
}

/// Play `case` over `steps` both ways; `idle` frames of 1/60 s pass first,
/// and when `late` the motion is played only after them, by a batch of its
/// own (the file's animation starts then too). The first difference, in
/// words, or None.
fn replay(
    translation: &Translation,
    case: &MotionCase,
    steps: &[f32],
    idle: usize,
    late: bool,
    callbacks: &mut usize,
) -> Result<Option<String>, String> {
    let tree = tree_commands(translation)?;
    let commands = Live::load(&translation.prelude).ok_or("the prelude does not load")?;
    let mut batch = tree;
    if !late {
        batch.extend(case.commands.iter().cloned());
    }
    commands
        .apply(&batch)
        .map_err(|error| format!("batch refused: {error}"))?;
    let file = Live::load(&case.file).ok_or("the file does not load")?;
    let mut animation = if late {
        None
    } else {
        Some(file.instance.animation_at(0).ok_or("no animation")?)
    };
    for _ in 0..idle {
        commands.instance.advance_default(1.0 / 60.0);
        match animation.as_mut() {
            Some(animation) => {
                animation.advance_and_apply(1.0 / 60.0);
            }
            None => {
                file.instance.advance_default(1.0 / 60.0);
            }
        }
    }
    if late {
        commands
            .apply(&case.commands)
            .map_err(|error| format!("late play refused: {error}"))?;
        animation = Some(file.instance.animation_at(0).ok_or("no animation")?);
    }
    let mut animation = animation.expect("started");
    let command_side = command_targets(&commands, translation, case);
    let file_side = file_targets(&file, case);
    take_keyed_callbacks();
    for (at, elapsed) in steps.iter().enumerate() {
        commands.instance.advance_default(*elapsed);
        let ours = MotionFrame::of(&commands, &command_side, &case.keys);
        animation.advance_and_apply(*elapsed);
        let theirs = MotionFrame::of(&file, &file_side, &case.keys);
        if let Some(difference) = ours.difference(&theirs) {
            return Ok(Some(format!("step {at} ({elapsed} s): {difference}")));
        }
        *callbacks += ours.callbacks.len();
    }
    Ok(None)
}

/// The elapsed sequences each animation is replayed over: fixed frames, an
/// irregular run with zero steps, and steps that cross the animation's
/// ends, under each loop.
fn sequences(seconds: f32) -> Vec<(&'static str, Option<u32>, Vec<f32>)> {
    let across = if seconds > 0.0 { seconds * 0.37 } else { 0.1 };
    vec![
        ("fixed 1/60", None, vec![1.0 / 60.0; 40]),
        (
            "irregular",
            None,
            vec![
                0.016, 0.0, 0.033, 0.0, 0.0, 0.007, 0.05, 0.0, 0.1, 0.021, 0.0, 0.3,
            ],
        ),
        ("across ends, one shot", Some(0), vec![across; 10]),
        ("across ends, loop", Some(1), vec![across; 10]),
        ("across ends, ping-pong", Some(2), vec![across; 10]),
    ]
}

#[derive(Default)]
struct MotionTally {
    sources: usize,
    with_animations: usize,
    motions_tried: usize,
    runs_matched: usize,
    late_matched: usize,
    made_interpolators: usize,
    callbacks: usize,
    not_tried: std::collections::BTreeMap<String, usize>,
    marks: std::collections::BTreeMap<&'static str, usize>,
    mismatches: Vec<String>,
}

impl MotionTally {
    fn not_tried(&mut self, reason: &str) {
        let key = reason.chars().take(80).collect();
        *self.not_tried.entry(key).or_default() += 1;
    }

    /// Replay every animation of the source `bytes` (up to
    /// `ANIMATIONS_PER_SOURCE`), under every sequence, late, and with its
    /// interpolators made by the batch.
    fn replay_source(&mut self, label: &str, bytes: &[u8]) {
        self.sources += 1;
        let translation = match translate_in(bytes, true) {
            Ok(translation) => translation,
            Err(reason) => {
                self.not_tried(&format!("source: {reason}"));
                return;
            }
        };
        if translation.animations.is_empty() {
            return;
        }
        self.with_animations += 1;
        for index in 0..translation.animations.len().min(ANIMATIONS_PER_SOURCE) {
            let case = match motion_case(&translation, index, None, false) {
                Ok(case) => case,
                Err(reason) => {
                    self.not_tried(&format!("animation: {reason}"));
                    continue;
                }
            };
            let label = format!("{label} animation {index}");
            let mut runs: Vec<(String, MotionCase, Vec<f32>, usize, bool)> = Vec::new();
            for (sequence, loop_value, steps) in sequences(case.seconds) {
                match motion_case(&translation, index, loop_value, false) {
                    Ok(looped) => runs.push((sequence.to_owned(), looped, steps, 0, false)),
                    Err(reason) => self.not_tried(&format!("animation: {reason}")),
                }
            }
            runs.push(("late".to_owned(), case, vec![1.0 / 60.0; 20], 5, true));
            if let Ok(made) = motion_case(&translation, index, None, true)
                && made.makes_interpolators
            {
                runs.push((
                    "interpolators made".to_owned(),
                    made,
                    vec![1.0 / 60.0; 40],
                    0,
                    false,
                ));
            }
            let mut tried = false;
            for (sequence, case, steps, idle, late) in runs {
                let mut callbacks = 0;
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    replay(&translation, &case, &steps, idle, late, &mut callbacks)
                }));
                match outcome {
                    Ok(Ok(None)) => {
                        tried = true;
                        self.runs_matched += 1;
                        self.callbacks += callbacks;
                        if late {
                            self.late_matched += 1;
                        }
                        if sequence == "interpolators made" {
                            self.made_interpolators += 1;
                        }
                        for mark in &case.marks {
                            *self.marks.entry(mark).or_default() += 1;
                        }
                    }
                    Ok(Ok(Some(difference))) => {
                        tried = true;
                        self.mismatches
                            .push(format!("{label}, {sequence}: {difference}"));
                    }
                    Ok(Err(reason)) => self.not_tried(&reason),
                    Err(payload) => {
                        tried = true;
                        self.mismatches.push(format!(
                            "{label}, {sequence}: panicked: {}",
                            panic_message(payload.as_ref())
                        ));
                    }
                }
            }
            if tried {
                self.motions_tried += 1;
            }
        }
    }

    fn print(&self) {
        eprintln!(
            "[motions] sources {}, with animations that translate {}, motions tried {}, \
             runs matched {} (late {}, interpolators made {}), keyed callbacks compared {}, \
             marks exercised {:?}",
            self.sources,
            self.with_animations,
            self.motions_tried,
            self.runs_matched,
            self.late_matched,
            self.made_interpolators,
            self.callbacks,
            self.marks
        );
        for (reason, count) in &self.not_tried {
            eprintln!("[motions]   not tried ({count}): {reason}");
        }
        for mismatch in &self.mismatches {
            eprintln!("[motions]   MISMATCH {mismatch}");
        }
    }
}

/// Every animation of every source the tree oracle replays, kept with its
/// file (up to `ANIMATIONS_PER_SOURCE` of each), made as a definition by
/// command and played on the objects its keyed objects name, equals the
/// file loaded with that animation alone, frame for frame: over fixed
/// frames, an irregular run with zero steps, and steps across its ends
/// under each loop; played late, after idle frames; and with its
/// interpolators made by the batch. Compared each frame: the tree, draw
/// list, dependency order, dependents, layout frames and recorded frame,
/// every keyed value, every target's world transform and opacity, and the
/// keyed callbacks reported.
#[test]
#[ignore = "oracle: every animation of every source replayed as a motion by command"]
fn a_motion_by_command_equals_the_files_animation() {
    let mut tally = MotionTally::default();
    for (family, name, bytes) in sources() {
        tally.replay_source(&format!("{family} {name}"), bytes);
    }
    tally.print();
    assert!(tally.motions_tried > 0, "the oracle replays some motion");
    assert!(tally.late_matched > 0, "the oracle replays some late play");
    assert!(tally.mismatches.is_empty(), "{:#?}", tally.mismatches);
}

/// flex_row with an event (21), a cubic (22) and an elastic (23)
/// interpolator, and one animation of a second at 60 fps keying box "a"
/// (6): its opacity through the cubic, its clip, its rotation through the
/// elastic; its CSS record's width (8); and the event's trigger at frames
/// 0, 10 and 40.
fn animated_by_hand() -> Vec<u8> {
    use V::*;
    let mut b = fixtures::flex_row();
    obj(&mut b, "Event", &[("name", S("e")), ("parentId", U(0))]);
    obj(
        &mut b,
        "CubicEaseInterpolator",
        &[
            ("x1", F(0.42)),
            ("y1", F(0.0)),
            ("x2", F(0.58)),
            ("y2", F(1.0)),
        ],
    );
    obj(
        &mut b,
        "ElasticInterpolator",
        &[
            ("easingValue", U(1)),
            ("amplitude", F(1.0)),
            ("period", F(0.5)),
        ],
    );
    obj(
        &mut b,
        "LinearAnimation",
        &[("name", S("m")), ("fps", U(60)), ("duration", U(60))],
    );
    let double = |b: &mut Vec<u8>, frame: u64, value: f32, interpolator: Option<u64>| {
        let mut props = vec![("frame", U(frame)), ("value", F(value))];
        if let Some(interpolator) = interpolator {
            props.extend([
                ("interpolationType", U(2)),
                ("interpolatorId", U(interpolator)),
            ]);
        } else {
            props.push(("interpolationType", U(1)));
        }
        obj(b, "KeyFrameDouble", &props);
    };
    let keyed = |b: &mut Vec<u8>, key: u16| {
        obj(b, "KeyedProperty", &[("propertyKey", U(key.into()))]);
    };
    obj(&mut b, "KeyedObject", &[("objectId", U(6))]);
    keyed(&mut b, OPACITY);
    double(&mut b, 0, 1.0, Some(22));
    double(&mut b, 60, 0.25, None);
    keyed(&mut b, key("LayoutComponent", "clip"));
    obj(
        &mut b,
        "KeyFrameBool",
        &[("frame", U(0)), ("value", B(true))],
    );
    obj(
        &mut b,
        "KeyFrameBool",
        &[("frame", U(30)), ("value", B(false))],
    );
    keyed(&mut b, key("LayoutComponent", "rotation"));
    double(&mut b, 0, 0.0, Some(23));
    double(&mut b, 60, 0.5, None);
    obj(&mut b, "KeyedObject", &[("objectId", U(8))]);
    keyed(&mut b, key("LayoutCssStyle", "width"));
    double(&mut b, 0, 40.0, None);
    double(&mut b, 60, 80.0, None);
    obj(&mut b, "KeyedObject", &[("objectId", U(21))]);
    keyed(&mut b, key("Event", "trigger"));
    obj(&mut b, "KeyFrameCallback", &[("frame", U(0))]);
    obj(&mut b, "KeyFrameCallback", &[("frame", U(10))]);
    obj(&mut b, "KeyFrameCallback", &[("frame", U(40))]);
    b
}

/// The oracle over one animation made by hand, so each thing no source
/// animation has is replayed too: the marks for a keyed clip, transform and
/// layout key, cubic and elastic interpolators (named as loaded, and made
/// by the batch), and keyed callbacks.
#[test]
fn a_motion_made_by_hand_equals_the_files_animation() {
    let mut tally = MotionTally::default();
    tally.replay_source("by hand", &animated_by_hand());
    tally.print();
    assert!(tally.mismatches.is_empty(), "{:#?}", tally.mismatches);
    assert_eq!(tally.motions_tried, 1, "{:?}", tally.not_tried);
    assert_eq!(tally.runs_matched, 7, "{:?}", tally.not_tried);
    assert_eq!(tally.made_interpolators, 1);
    assert_eq!(
        tally.marks.keys().copied().collect::<Vec<_>>(),
        ["clip", "layout", "transform"]
    );
    assert!(tally.callbacks > 0, "keyed callbacks are compared");
}

// ---- Definitions made by hand ----

pub(super) const OPACITY: u16 = WorldTransformComponentBase::OPACITY_PROPERTY_KEY;

pub(super) fn part(id: CommandId, name: &str) -> Command {
    Command::Create {
        id,
        kind: kind(name),
        parent: None,
        after: None,
    }
}

pub(super) fn set(id: CommandId, owner: &str, name: &str, value: CommandValue) -> Command {
    Command::Set {
        object: ObjectRef::Id(id),
        property: key(owner, name),
        value,
    }
}

/// A definition `id` of one second at 60 fps, with `loop_value`, keying
/// the opacity of each slot in `slots` from 1 to 0 over the second. Its
/// parts take the ids after `id`.
pub(super) fn fade(id: CommandId, loop_value: u32, slots: &[u32]) -> Vec<Command> {
    keying(id, loop_value, slots, OPACITY)
}

/// The first whole frame that is not an `f32`: 2^24 + 1 reads as 2^24.
const PAST_F32: u32 = (1 << 24) + 1;

/// An animation `id` with `loop_value` over a work area from frame 2^24 to
/// `PAST_F32`: one frame as whole numbers, none as playback reads them.
fn work_area_past_f32(id: CommandId, loop_value: u32) -> Vec<Command> {
    vec![
        part(id, "LinearAnimation"),
        set(
            id,
            "LinearAnimation",
            "loopValue",
            CommandValue::Unsigned(loop_value),
        ),
        set(
            id,
            "LinearAnimation",
            "enableWorkArea",
            CommandValue::Bool(true),
        ),
        set(
            id,
            "LinearAnimation",
            "workStart",
            CommandValue::Unsigned(PAST_F32 - 1),
        ),
        set(
            id,
            "LinearAnimation",
            "workEnd",
            CommandValue::Unsigned(PAST_F32),
        ),
    ]
}

/// A cubic interpolator's `y1`, a property a definition can key.
fn y1() -> u16 {
    key("CubicEaseInterpolator", "y1")
}

/// `fade`, keying `property` of each slot from 1 to 0.
fn keying(id: CommandId, loop_value: u32, slots: &[u32], property: u16) -> Vec<Command> {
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
    ];
    let mut next = id + 1;
    for slot in slots {
        commands.extend([
            part(next, "KeyedObject"),
            set(
                next,
                "KeyedObject",
                "objectId",
                CommandValue::Unsigned(*slot),
            ),
            part(next + 1, "KeyedProperty"),
            set(
                next + 1,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(property.into()),
            ),
        ]);
        for (frame, value) in [(0, 1.0), (60, 0.0)] {
            let at = next + 2 + CommandId::from(frame / 60);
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
        next += 4;
    }
    commands
}

pub(super) fn play(
    motion: CommandId,
    definition: CommandId,
    targets: &[Option<ObjectRef>],
) -> Command {
    Command::Play {
        motion,
        definition: ObjectRef::Id(definition),
        targets: targets.to_vec(),
    }
}

fn opacity(object: &CoreHandle) -> f32 {
    CoreRegistry::get_double_handle(object, OPACITY.into()).expect("an opacity")
}

/// flex_row with boxes 100 and 200 made after box "a".
fn two_boxes() -> Live {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = box_commands(100, ObjectRef::Loaded(3), Some(ObjectRef::Loaded(6)), 0);
    commands.extend(box_commands(
        200,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Id(100)),
        fixtures::RED,
    ));
    live.apply(&commands).expect("two boxes");
    live.frame(0.0);
    live
}

/// A one-shot motion plays to its end and stops there, on the frame clock:
/// it starts at zero when its batch lands, its values follow the definition
/// frame by frame, and nothing is applied once it ends.
#[test]
fn a_motion_plays_from_its_batch_to_its_end() {
    let live = two_boxes();
    let mut commands = fade(1000, 0, &[0]);
    commands.push(play(5001, 1000, &[Some(ObjectRef::Id(100))]));
    let applied = live.apply(&commands).expect("the motion plays");
    assert_eq!(applied.played, [5001]);
    assert_eq!(applied.created.first(), Some(&1000));
    let boxed = live.object(100);
    assert_eq!(
        opacity(&boxed),
        1.0,
        "nothing applies before the first advance"
    );
    live.frame(0.25);
    assert!((opacity(&boxed) - 0.75).abs() < 1e-5);
    live.frame(0.5);
    assert!((opacity(&boxed) - 0.25).abs() < 1e-5);
    live.root.with_downcast::<Artboard, _>(|artboard| {
        assert_eq!(artboard.playing_motions(), [5001]);
    });
    live.frame(0.5);
    assert_eq!(opacity(&boxed), 0.0);
    assert_eq!(Artboard::take_ended_motions(&live.root, usize::MAX), [5001]);
    assert_eq!(
        Artboard::take_ended_motions(&live.root, usize::MAX),
        Vec::<CommandId>::new()
    );
    // Ended: a value set now stays.
    live.apply(&[Command::Set {
        object: ObjectRef::Id(100),
        property: OPACITY,
        value: CommandValue::Number(0.5),
    }])
    .expect("a set");
    live.frame(0.1);
    assert_eq!(opacity(&boxed), 0.5);
    // Ending it again leaves it as it is.
    let ended = live
        .apply(&[Command::End { motion: 5001 }])
        .expect("an end of an ended motion");
    assert!(ended.ended.is_empty() && !ended.rebuilt);
}

/// A motion id is given from the same mark as an object's: a `Play` whose
/// id is at or below an id given before it (here the last part of the
/// definition it plays, made earlier in its batch) is refused, and the
/// batch with it.
#[test]
fn a_motion_id_at_or_below_the_mark_is_refused() {
    let live = two_boxes();
    let mut commands = fade(1000, 0, &[0]);
    commands.push(play(150, 1000, &[Some(ObjectRef::Id(100))]));
    let error = live.apply(&commands).expect_err("refused");
    assert_eq!(
        (error.command, error.problem),
        (
            commands.len() - 1,
            BatchProblem::IdNotAboveMark {
                id: 150,
                mark: 1004
            }
        )
    );
    live.root.with_downcast::<Artboard, _>(|artboard| {
        assert!(artboard.playing_motions().is_empty());
        assert!(artboard.command_definition(1000).is_none());
    });
}

/// `End` stops a playing motion where it is; a definition from an earlier
/// batch plays again under a new motion id.
#[test]
fn end_stops_a_motion_and_a_definition_plays_again() {
    let live = two_boxes();
    let mut commands = fade(1000, 1, &[0]);
    commands.push(play(5001, 1000, &[Some(ObjectRef::Id(100))]));
    live.apply(&commands).expect("the motion plays");
    live.frame(0.25);
    let ended = live
        .apply(&[Command::End { motion: 5001 }])
        .expect("the motion ends");
    assert_eq!(ended.ended, [5001]);
    let boxed = live.object(100);
    let at = opacity(&boxed);
    live.frame(0.25);
    assert_eq!(opacity(&boxed), at);
    live.apply(&[play(5002, 1000, &[Some(ObjectRef::Id(200))])])
        .expect("the definition plays again");
    live.frame(0.5);
    assert!((opacity(&live.object(200)) - 0.5).abs() < 1e-5);
    assert_eq!(opacity(&boxed), at);
}

/// No rebuild of the derived lists while motions play.
#[test]
fn motions_play_with_no_rebuild() {
    let live = two_boxes();
    let mut commands = fade(1000, 2, &[0, 1]);
    commands.push(play(
        5001,
        1000,
        &[Some(ObjectRef::Id(100)), Some(ObjectRef::Id(200))],
    ));
    live.apply(&commands).expect("the motion plays");
    let before = Artboard::rebuilds();
    for _ in 0..60 {
        live.frame(1.0 / 60.0);
    }
    assert_eq!(
        Artboard::rebuilds(),
        before,
        "no rebuild while motions play"
    );
    assert!(opacity(&live.object(200)) < 1.0);
}

/// UNIV-7695: a batch of definition parts only, or of an `End` only,
/// rebuilds nothing: a definition has no parent and is in no derived list,
/// and an end writes nothing. A `Play` rebuilds once, since it marks its
/// targets (clip, transform, layout) and the rebuild reads the marks.
#[test]
fn only_a_play_rebuilds_among_motion_commands() {
    let live = two_boxes();
    let before = Artboard::rebuilds();
    let defined = live
        .apply(&fade(1000, 1, &[0]))
        .expect("the definition is made");
    assert!(!defined.rebuilt);
    assert_eq!(
        Artboard::rebuilds(),
        before,
        "a definition rebuilds nothing"
    );
    let played = live
        .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(100))])])
        .expect("the motion plays");
    assert!(played.rebuilt);
    assert_eq!(Artboard::rebuilds(), before + 1, "a play rebuilds once");
    let ended = live
        .apply(&[Command::End { motion: 5001 }])
        .expect("the motion ends");
    assert_eq!(
        (ended.ended.as_slice(), ended.rebuilt),
        (&[5001][..], false)
    );
    assert_eq!(Artboard::rebuilds(), before + 1, "an end rebuilds nothing");
}

/// A target dropped while its motion plays, on an instance with no machine
/// bound: nothing panics, and the other targets go on as they do in a run
/// whose definition never named it.
#[test]
fn a_dropped_target_leaves_the_others_as_if_never_named() {
    let both = two_boxes();
    let mut commands = fade(1000, 1, &[0, 1]);
    commands.push(play(
        5001,
        1000,
        &[Some(ObjectRef::Id(100)), Some(ObjectRef::Id(200))],
    ));
    both.apply(&commands).expect("the motion plays");
    let one = two_boxes();
    let mut commands = fade(1000, 1, &[1]);
    commands.push(play(5001, 1000, &[None, Some(ObjectRef::Id(200))]));
    one.apply(&commands).expect("the motion plays");
    for _ in 0..10 {
        both.frame(1.0 / 60.0);
        one.frame(1.0 / 60.0);
    }
    let drop = [Command::Drop {
        exit: None,
        element: ObjectRef::Id(100),
    }];
    both.apply(&drop).expect("the target drops");
    one.apply(&drop).expect("the same box drops");
    for elapsed in [1.0 / 60.0, 0.0, 0.3, 1.0 / 60.0, 0.7] {
        let a = Snapshot::of(&both.root, both.frame(elapsed));
        let b = Snapshot::of(&one.root, one.frame(elapsed));
        assert_eq!(a.difference(&b), None);
        assert_eq!(opacity(&both.object(200)), opacity(&one.object(200)));
    }
}

/// A target moved while its motion plays, under the same parent and under
/// another, keeps its motion: its keyed values and the motion's time are
/// those of a run where it did not move.
#[test]
fn a_moved_target_keeps_its_motion() {
    for parent in [ObjectRef::Loaded(3), ObjectRef::Id(200)] {
        let still = two_boxes();
        let moved = two_boxes();
        for live in [&still, &moved] {
            let mut commands = fade(1000, 2, &[0, 1]);
            commands.push(play(
                5001,
                1000,
                &[Some(ObjectRef::Id(100)), Some(ObjectRef::Id(200))],
            ));
            live.apply(&commands).expect("the motion plays");
            for _ in 0..10 {
                live.frame(1.0 / 60.0);
            }
        }
        let after = match parent {
            ObjectRef::Loaded(_) => Some(ObjectRef::Id(200)),
            ObjectRef::Id(_) => None,
        };
        let applied = moved
            .apply(&[Command::Move {
                id: ObjectRef::Id(100),
                parent,
                after,
            }])
            .expect("the target moves");
        assert_eq!(applied.moved, [ObjectRef::Id(100)]);
        for elapsed in [1.0 / 60.0, 0.4, 0.0, 0.9] {
            still.frame(elapsed);
            moved.frame(elapsed);
            for id in [100, 200] {
                assert_eq!(
                    opacity(&still.object(id)),
                    opacity(&moved.object(id)),
                    "{id}"
                );
            }
        }
    }
}

/// `Play` writes on each target what keying it marks (a box's clip key
/// marks its clip as dynamic; a transform key marks the box's transform
/// keyed), before the batch's rebuild, and never edits the shared
/// definition: the same definition played on a target that lacks a keyed
/// property is refused, not pruned.
#[test]
fn play_marks_its_targets_and_leaves_the_definition() {
    let live = two_boxes();
    let clip = key("LayoutComponent", "clip");
    let x = key("LayoutComponent", "x");
    let mut commands = vec![
        part(1000, "LinearAnimation"),
        part(1001, "KeyedObject"),
        set(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(1002, "KeyedProperty"),
        set(
            1002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(clip.into()),
        ),
        part(1003, "KeyFrameBool"),
        set(1003, "KeyFrameBool", "value", CommandValue::Bool(true)),
        part(1004, "KeyedProperty"),
        set(
            1004,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(x.into()),
        ),
        part(1005, "KeyFrameDouble"),
    ];
    let flags = |live: &Live| {
        live.object(100)
            .with_downcast::<LayoutComponent, _>(|layout| {
                (
                    layout.has_layout_flag(LayoutComponentFlags::ForceDrawableProxy),
                    layout.transform_keyed(),
                )
            })
            .expect("a box")
    };
    live.apply(&commands).expect("the definition is made");
    assert_eq!(flags(&live), (false, false), "a definition marks nothing");
    commands.clear();
    commands.push(play(5001, 1000, &[Some(ObjectRef::Id(100))]));
    let applied = live.apply(&commands).expect("the motion plays");
    assert!(applied.rebuilt, "a play rebuilds after its marks");
    assert_eq!(flags(&live), (true, true));
    let definition = live.root.with_downcast::<Artboard, _>(|artboard| {
        artboard.command_definition(1001).expect("the keyed object")
    });
    let count = |definition: &Option<CoreHandle>| {
        definition
            .as_ref()
            .and_then(|object| {
                object.with_downcast::<KeyedObject, _>(KeyedObject::num_keyed_properties)
            })
            .unwrap_or(0)
    };
    assert_eq!(count(&definition), 2);
    // A fill has neither key: refused whole, the definition as it was.
    let error = live
        .apply(&[play(5002, 1000, &[Some(ObjectRef::Id(103))])])
        .expect_err("a target lacking a key");
    assert_eq!(
        error.problem,
        BatchProblem::TargetLacksProperty {
            slot: 0,
            property: clip.into()
        }
    );
    assert_eq!(count(&definition), 2);
}

/// A refusal case: what an earlier batch applied, the batch refused, and
/// why.
pub(super) type RefusalCase = (Vec<Command>, Vec<Command>, BatchProblem);

/// The instance every case of `motion_refusal_cases` starts from: flex_row,
/// drawn once.
pub(super) fn motion_refusal_start() -> Live {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    live.frame(0.0);
    live
}

/// A batch refused for any motion rule changes nothing: the table, ids,
/// order, dependents, registrations and frame (`kept`), and the
/// definitions and motions.
#[test]
fn each_motion_refusal_restores_exactly() {
    for (setup, commands, wanted) in motion_refusal_cases() {
        let live = motion_refusal_start();
        if !setup.is_empty() {
            live.apply(&setup).expect("the setup applies");
        }
        let motions = |live: &Live| {
            live.root.with_downcast::<Artboard, _>(|artboard| {
                (
                    artboard.playing_motions(),
                    [1, 1000, 1001, 1100].map(|id| artboard.command_definition(id)),
                )
            })
        };
        let before = (kept(&live, &[1, 1100]), motions(&live));
        let error = live.apply(&commands).expect_err("refused");
        assert_eq!(error.problem, wanted, "{commands:?}");
        assert_eq!(
            (kept(&live, &[1, 1100]), motions(&live)),
            before,
            "a refused batch changes nothing: {wanted:?}"
        );
    }
}

/// Each motion rule's refusal, on `motion_refusal_start`.
pub(super) fn motion_refusal_cases() -> Vec<RefusalCase> {
    let opacity_key = || CommandValue::Unsigned(OPACITY.into());
    let definition = || fade(1000, 0, &[0]);
    let with = |extra: Vec<Command>| {
        let mut commands = definition();
        commands.extend(extra);
        commands
    };
    vec![
        (
            Vec::new(),
            vec![Command::Create {
                id: 1,
                kind: LAYOUT_COMPONENT,
                parent: None,
                after: None,
            }],
            BatchProblem::ParentMissing,
        ),
        (
            Vec::new(),
            vec![create(1, kind("LinearAnimation"), ObjectRef::Loaded(3))],
            BatchProblem::DefinitionHasParent,
        ),
        (
            Vec::new(),
            vec![part(1, "KeyedObject")],
            BatchProblem::NoOwner {
                kind: kind("KeyedObject"),
            },
        ),
        (
            Vec::new(),
            vec![
                part(1, "LinearAnimation"),
                part(2, "KeyedObject"),
                part(3, "KeyedProperty"),
                set(3, "KeyedProperty", "propertyKey", opacity_key()),
            ],
            BatchProblem::NoKeyFrames,
        ),
        (
            Vec::new(),
            vec![
                part(1, "LinearAnimation"),
                part(2, "KeyedObject"),
                part(3, "KeyedProperty"),
                part(4, "KeyFrameDouble"),
                set(
                    4,
                    "KeyFrameDouble",
                    "interpolatorId",
                    CommandValue::Id(ObjectRef::Loaded(3)),
                ),
            ],
            BatchProblem::WrongKind {
                property: key("KeyFrameDouble", "interpolatorId"),
                kind: LAYOUT_COMPONENT,
            },
        ),
        (
            Vec::new(),
            vec![
                part(1, "LinearAnimation"),
                set(1, "LinearAnimation", "loopValue", CommandValue::Unsigned(3)),
            ],
            BatchProblem::ValueOutOfRange {
                property: LinearAnimationBase::LOOP_VALUE_PROPERTY_KEY,
            },
        ),
        (
            Vec::new(),
            vec![
                part(1, "LinearAnimation"),
                set(1, "LinearAnimation", "fps", CommandValue::Unsigned(0)),
            ],
            BatchProblem::ValueOutOfRange {
                property: LinearAnimationBase::FPS_PROPERTY_KEY,
            },
        ),
        // A loop and a ping-pong over no frames: a duration of 0, and a
        // work area that ends where it starts.
        (
            Vec::new(),
            vec![
                part(1, "LinearAnimation"),
                set(1, "LinearAnimation", "duration", CommandValue::Unsigned(0)),
                set(1, "LinearAnimation", "loopValue", CommandValue::Unsigned(1)),
            ],
            BatchProblem::LoopHasNoLength,
        ),
        (
            Vec::new(),
            with(vec![
                part(1100, "LinearAnimation"),
                set(
                    1100,
                    "LinearAnimation",
                    "loopValue",
                    CommandValue::Unsigned(2),
                ),
                set(
                    1100,
                    "LinearAnimation",
                    "enableWorkArea",
                    CommandValue::Bool(true),
                ),
                set(
                    1100,
                    "LinearAnimation",
                    "workStart",
                    CommandValue::Unsigned(30),
                ),
                set(
                    1100,
                    "LinearAnimation",
                    "workEnd",
                    CommandValue::Unsigned(30),
                ),
            ]),
            BatchProblem::LoopHasNoLength,
        ),
        // A work area whose ends differ as whole frames and are one `f32`,
        // as playback reads them: a loop and a ping-pong over no time.
        (
            Vec::new(),
            work_area_past_f32(1, 1),
            BatchProblem::LoopHasNoLength,
        ),
        (
            Vec::new(),
            work_area_past_f32(1, 2),
            BatchProblem::LoopHasNoLength,
        ),
        // A definition part is never a motion's target: an interpolator
        // made earlier in the batch, keyed by a definition made after it.
        (
            Vec::new(),
            {
                let mut commands = vec![part(900, "CubicEaseInterpolator")];
                commands.extend(keying(1000, 0, &[0], y1()));
                commands.push(play(5001, 1000, &[Some(ObjectRef::Id(900))]));
                commands
            },
            BatchProblem::DefinitionIsFixed(ObjectRef::Id(900)),
        ),
        (
            Vec::new(),
            vec![
                part(1, "CubicEaseInterpolator"),
                create(2, LAYOUT_COMPONENT, ObjectRef::Id(1)),
            ],
            BatchProblem::ParentNotInTree(ObjectRef::Id(1)),
        ),
        (
            Vec::new(),
            with(vec![play(5001, 1001, &[Some(ObjectRef::Loaded(6))])]),
            BatchProblem::NotAMotionDefinition(ObjectRef::Id(1001)),
        ),
        (
            Vec::new(),
            vec![play(5001, 1000, &[Some(ObjectRef::Loaded(6))])],
            BatchProblem::NotAMotionDefinition(ObjectRef::Id(1000)),
        ),
        (
            Vec::new(),
            with(vec![play(5001, 1000, &[])]),
            BatchProblem::SlotOutOfRange { slot: 0 },
        ),
        (
            Vec::new(),
            with(vec![play(5001, 1000, &[Some(ObjectRef::Loaded(7))])]),
            BatchProblem::TargetLacksProperty {
                slot: 0,
                property: OPACITY.into(),
            },
        ),
        (
            Vec::new(),
            with(vec![play(5001, 1000, &[Some(ObjectRef::Id(5))])]),
            BatchProblem::NoSuchObject(ObjectRef::Id(5)),
        ),
        (
            Vec::new(),
            with(vec![play(1000, 1000, &[Some(ObjectRef::Loaded(6))])]),
            BatchProblem::IdNotAboveMark {
                id: 1000,
                mark: 1004,
            },
        ),
        (
            Vec::new(),
            vec![Command::End { motion: 7 }],
            BatchProblem::NoSuchMotion(7),
        ),
        // Against what an earlier batch made.
        (
            with(vec![
                part(1100, "CubicEaseInterpolator"),
                play(5001, 1000, &[Some(ObjectRef::Loaded(6))]),
            ]),
            vec![set(
                1000,
                "LinearAnimation",
                "fps",
                CommandValue::Unsigned(30),
            )],
            BatchProblem::DefinitionIsFixed(ObjectRef::Id(1000)),
        ),
        (
            with(vec![part(1100, "CubicEaseInterpolator")]),
            vec![set(
                1100,
                "CubicEaseInterpolator",
                "x1",
                CommandValue::Number(0.5),
            )],
            BatchProblem::DefinitionIsFixed(ObjectRef::Id(1100)),
        ),
        // An interpolator an earlier batch made, as a later batch's target.
        (
            {
                let mut commands = vec![part(900, "CubicEaseInterpolator")];
                commands.extend(keying(1000, 0, &[0], y1()));
                commands
            },
            vec![play(5001, 1000, &[Some(ObjectRef::Id(900))])],
            BatchProblem::DefinitionIsFixed(ObjectRef::Id(900)),
        ),
        // Nothing is made under one either, asked by the same predicate.
        (
            with(vec![part(1100, "CubicEaseInterpolator")]),
            vec![create(1200, LAYOUT_COMPONENT, ObjectRef::Id(1100))],
            BatchProblem::ParentNotInTree(ObjectRef::Id(1100)),
        ),
        // A motion's id and an object's are given from one mark.
        (
            with(vec![play(5001, 1000, &[Some(ObjectRef::Loaded(6))])]),
            vec![play(5001, 1000, &[Some(ObjectRef::Loaded(11))])],
            BatchProblem::IdNotAboveMark {
                id: 5001,
                mark: 5001,
            },
        ),
        (
            with(vec![play(5001, 1000, &[Some(ObjectRef::Loaded(6))])]),
            vec![create(5001, LAYOUT_COMPONENT, ObjectRef::Loaded(3))],
            BatchProblem::IdNotAboveMark {
                id: 5001,
                mark: 5001,
            },
        ),
    ]
}

/// Every definition kind a batch makes (every kind of animation, keyed
/// object, keyed property, key frame and interpolator but the scripted one,
/// which is refused, and every kind of a state machine's parts), with each
/// property its schema gives: a `Set` in the batch that makes it is refused
/// by name, or its getter reads the value back. None is accepted and
/// ignored.
#[test]
fn a_set_on_a_new_definition_part_is_refused_or_read_back() {
    let base = |kind: u16, part_of: Part| -> (Vec<Command>, CommandId) {
        let made = Command::Create {
            id: 9,
            kind,
            parent: None,
            after: None,
        };
        let frame = || part(10, "KeyFrameDouble");
        let name = nuxie_schema::definition_by_type_key(kind)
            .expect("a kind")
            .name;
        // A machine with a layer and its entry state: what a machine's
        // state, transition, condition or blend animation needs to run.
        let machine = |input: Option<&str>| {
            let mut commands = vec![part(1, "StateMachine")];
            commands.extend(input.map(|input| part(2, input)));
            commands.extend([part(3, "StateMachineLayer"), part(4, "EntryState")]);
            commands
        };
        let first = || CommandValue::Unsigned(0);
        let to_entry = |id: CommandId| set(id, "StateTransition", "stateToId", first());
        match part_of {
            Part::Machine => (vec![made], 9),
            Part::Input => (vec![part(1, "StateMachine"), made], 9),
            Part::Layer => (
                vec![part(1, "StateMachine"), made, part(10, "EntryState")],
                9,
            ),
            Part::State => {
                let mut commands = machine(None);
                commands.push(made);
                (commands, 9)
            }
            Part::Transition => {
                let mut commands = machine(None);
                commands.extend([made, to_entry(9)]);
                (commands, 9)
            }
            Part::Condition => {
                let input = name.replace("TransitionBoolCondition", "StateMachineBool");
                let input = input.replace("TransitionNumberCondition", "StateMachineNumber");
                let input = input.replace("TransitionTriggerCondition", "StateMachineTrigger");
                let mut commands = machine(Some(&input));
                commands.extend([
                    part(5, "StateTransition"),
                    to_entry(5),
                    made,
                    set(9, "TransitionInputCondition", "inputId", first()),
                ]);
                (commands, 9)
            }
            Part::BlendAnimation => {
                let owner = if name == "BlendAnimation1D" {
                    "BlendState1DInput"
                } else {
                    "BlendStateDirect"
                };
                let mut commands = machine(Some("StateMachineNumber"));
                commands.extend([part(5, owner), made]);
                if name == "BlendAnimationDirect" {
                    commands.push(set(9, name, "inputId", first()));
                }
                (commands, 9)
            }
            Part::Animation | Part::Interpolator | Part::Event => (vec![made], 9),
            Part::FireEvent => {
                let mut commands = machine(None);
                commands.push(made);
                (commands, 9)
            }
            Part::KeyedObject => (vec![part(1, "LinearAnimation"), made], 9),
            Part::Follow => (
                vec![
                    part(1, "LinearAnimation"),
                    made,
                    set(
                        9,
                        "AnimationFollow",
                        "rangeEnd",
                        CommandValue::Number(100.0),
                    ),
                ],
                9,
            ),
            Part::KeyedProperty => (
                vec![
                    part(1, "LinearAnimation"),
                    part(2, "KeyedObject"),
                    made,
                    frame(),
                ],
                9,
            ),
            Part::KeyFrame => (
                vec![
                    part(1, "LinearAnimation"),
                    part(2, "KeyedObject"),
                    part(3, "KeyedProperty"),
                    made,
                ],
                9,
            ),
        }
    };
    let mut kinds = Vec::new();
    let mut refused_kinds = Vec::new();
    let (mut refused, mut read_back) = (0, 0);
    let mut ignored = Vec::new();
    for definition in nuxie_schema::generated::DEFINITIONS {
        let kind = definition.type_key.int;
        let Some(part_of) = definition_part(kind) else {
            continue;
        };
        if definition.abstract_ {
            continue;
        }
        if artboard_commands::refused_kind(kind).is_some() {
            refused_kinds.push(definition.name);
            continue;
        }
        kinds.push(definition.name);
        let (commands, id) = base(kind, part_of);
        let probe = made_by(&commands).unwrap_or_else(|| panic!("{} is made", definition.name));
        let object = |live: &Live| {
            live.root
                .with_downcast::<Artboard, _>(|artboard| {
                    artboard
                        .command_definition(id)
                        .or_else(|| artboard.command_object(id))
                })
                .flatten()
                .unwrap_or_else(|| panic!("{} made", definition.name))
        };
        for property in properties_of(definition) {
            let Some((value, wanted)) = changed_value(&object(&probe), kind, property) else {
                continue;
            };
            let mut batch = commands.clone();
            batch.push(Command::Set {
                object: ObjectRef::Id(id),
                property: property.key.int,
                value: value.clone(),
            });
            match try_made(&batch) {
                Err(reason) if reason.starts_with("panicked") => ignored.push(format!(
                    "{}.{} = {value:?} {reason}",
                    definition.name, property.name
                )),
                Err(_) => refused += 1,
                Ok(live) => {
                    let read = read_value(&object(&live), property);
                    if read == wanted {
                        read_back += 1;
                    } else {
                        ignored.push(format!(
                            "{}.{} = {value:?} reads {read}",
                            definition.name, property.name
                        ));
                    }
                }
            }
        }
    }
    eprintln!(
        "definition kinds {}: {kinds:?}; refused kinds {refused_kinds:?}; sets refused \
         {refused}, read back {read_back}, accepted and ignored {}",
        kinds.len(),
        ignored.len()
    );
    assert!(refused_kinds.contains(&"ScriptedInterpolator"));
    assert!(kinds.len() >= 15, "{kinds:?}");
    let machine_kinds = [
        "StateMachine",
        "StateMachineBool",
        "StateMachineNumber",
        "StateMachineTrigger",
        "StateMachineLayer",
        "AnimationState",
        "AnyState",
        "EntryState",
        "ExitState",
        "BlendState1DInput",
        "BlendStateDirect",
        "StateTransition",
        "BlendStateTransition",
        "TransitionBoolCondition",
        "TransitionNumberCondition",
        "TransitionTriggerCondition",
        "BlendAnimation1D",
        "BlendAnimationDirect",
    ];
    for name in machine_kinds {
        assert!(kinds.contains(&name), "{name} is made: {kinds:?}");
    }
    assert!(ignored.is_empty(), "{ignored:#?}");
}

/// A text run's `styleId` is read again when set (TextValueRun::
/// style_id_changed): set on a run from an earlier batch to a second text
/// style, it equals the run created with that style.
#[test]
fn a_text_runs_style_set_later_equals_the_style_created_with() {
    let way = kinds_and_ways()
        .into_iter()
        .find(|(definition, _)| definition.name == "TextValueRun")
        .and_then(|(_, way)| way.ok())
        .expect("a text run is made");
    let mut scene = way;
    scene.push(Command::Create {
        id: 250,
        kind: kind("TextStylePaint"),
        parent: Some(ObjectRef::Id(120)),
        after: Some(ObjectRef::Id(200)),
    });
    assert!(made_by(&scene).is_some(), "a second style is made");
    let property = properties_of(nuxie_schema::definition_by_name("TextValueRun").expect("kind"))
        .find(|property| property.name == "styleId")
        .expect("styleId");
    let outcome = set_equivalence_with(
        &scene,
        200,
        kind("TextValueRun"),
        property,
        vec![CommandValue::Id(ObjectRef::Id(250))],
    );
    match outcome {
        Equivalence::Equal => {}
        Equivalence::Different(difference)
        | Equivalence::WithinComposerJudgment(difference)
        | Equivalence::HeldImageStale(difference) => panic!("{difference}"),
        Equivalence::Refused => panic!("refused"),
        Equivalence::NotTakenAtCreate => panic!("not taken at create"),
    }
}

/// The player reports a one-shot motion that reached its end, once, among
/// the step's events.
#[test]
fn the_player_reports_a_motion_that_ended() {
    use crate::ArtboardInstance;
    use crate::page_player::{PagePlayer, Playback, Step};
    let mut bytes = fixtures::flex_row();
    obj(&mut bytes, "StateMachine", &[("name", V::S("m"))]);
    let live = Live::load(&bytes).expect("flex row with a machine");
    let mut commands = fade(1000, 0, &[0]);
    commands.push(play(5004, 1000, &[Some(ObjectRef::Loaded(6))]));
    live.apply(&commands).expect("the motion plays");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let machine = board.state_machine_instance(0).expect("the machine");
    let mut playback = Playback::StateMachine(Box::new(machine));
    let player = PagePlayer::default();
    let mut ended = Vec::new();
    for _ in 0..80 {
        let output = player
            .step(
                &mut board,
                &mut playback,
                Step {
                    elapsed_seconds: 1.0 / 60.0,
                    ..Step::default()
                },
                &[],
                None,
            )
            .expect("the step");
        ended.extend(output.events.iter().filter_map(|event| event.motion_ended));
    }
    assert_eq!(ended, [5004]);
    assert_eq!(opacity(&live.loaded(6)), 0.0);
}

/// A one-shot motion over no frames (a duration of 0, and a work area that
/// ends before it starts) is taken: it applies its pose, a finite one, and
/// ends at its first advance.
#[test]
fn a_one_shot_over_no_frames_holds_its_pose() {
    let work_area = vec![
        set(
            1000,
            "LinearAnimation",
            "enableWorkArea",
            CommandValue::Bool(true),
        ),
        set(
            1000,
            "LinearAnimation",
            "workStart",
            CommandValue::Unsigned(40),
        ),
        set(
            1000,
            "LinearAnimation",
            "workEnd",
            CommandValue::Unsigned(20),
        ),
    ];
    let duration = vec![set(
        1000,
        "LinearAnimation",
        "duration",
        CommandValue::Unsigned(0),
    )];
    for timing in [duration, work_area] {
        let live = two_boxes();
        let mut commands = fade(1000, 0, &[0]);
        // After the fade's own timing sets, before its keyed objects.
        commands.splice(4..4, timing);
        commands.push(play(5001, 1000, &[Some(ObjectRef::Id(100))]));
        live.apply(&commands).expect("the motion plays");
        for elapsed in [0.0, 1.0 / 60.0, 0.5] {
            live.frame(elapsed);
            assert!(opacity(&live.object(100)).is_finite());
        }
        assert_eq!(Artboard::take_ended_motions(&live.root, usize::MAX), [5001]);
    }
}

/// An id key frame whose value names an object dropped after the motion
/// was played applies nothing, as a gone target does: a Solo keyed to box
/// 200 keeps the active child a later `Set` gives it once box 200 is gone.
#[test]
fn an_id_key_frame_naming_a_dropped_object_applies_nothing() {
    use crate::mechanical_port::source::solo::Solo;
    let live = two_boxes();
    let active_key = key("Solo", "activeComponentId");
    let mut commands = box_commands(300, ObjectRef::Loaded(3), Some(ObjectRef::Id(200)), 0);
    commands.extend([
        Command::Create {
            id: 310,
            kind: kind("Solo"),
            parent: Some(ObjectRef::Id(300)),
            after: Some(ObjectRef::Id(303)),
        },
        Command::Create {
            id: 311,
            kind: kind("Node"),
            parent: Some(ObjectRef::Id(310)),
            after: None,
        },
        Command::Create {
            id: 312,
            kind: kind("Node"),
            parent: Some(ObjectRef::Id(310)),
            after: Some(ObjectRef::Id(311)),
        },
    ]);
    live.apply(&commands).expect("a box holding a solo");
    live.apply(&[
        part(1000, "LinearAnimation"),
        part(1001, "KeyedObject"),
        part(1002, "KeyedProperty"),
        set(
            1002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(active_key.into()),
        ),
        part(1003, "KeyFrameId"),
        set(
            1003,
            "KeyFrameId",
            "value",
            CommandValue::Id(ObjectRef::Id(200)),
        ),
        play(5001, 1000, &[Some(ObjectRef::Id(310))]),
    ])
    .expect("the motion plays");
    let solo = live.object(310);
    let slot = |id: CommandId| {
        live.root
            .with_downcast::<Artboard, _>(|artboard| artboard.command_slot(id))
            .flatten()
            .and_then(|slot| u32::try_from(slot).ok())
    };
    let stored = || CoreRegistry::get_uint_handle(&solo, active_key.into());
    let active = |solo: &CoreHandle| {
        solo.with_downcast::<Solo, _>(|solo| solo.active_component())
            .flatten()
    };
    let box_200 = slot(200);
    live.frame(1.0 / 60.0);
    assert_eq!(stored(), box_200, "the key frame applies");
    live.apply(&[
        Command::Drop {
            element: ObjectRef::Id(200),
            exit: None,
        },
        Command::Set {
            object: ObjectRef::Id(310),
            property: active_key,
            value: CommandValue::Id(ObjectRef::Id(312)),
        },
    ])
    .expect("box 200 drops");
    let node_312 = slot(312);
    for elapsed in [1.0 / 60.0, 0.0, 0.25] {
        live.frame(elapsed);
        assert_eq!(stored(), node_312);
        assert_eq!(active(&solo), Some(live.object(312)));
    }
    live.root.with_downcast::<Artboard, _>(|artboard| {
        assert_eq!(artboard.playing_motions(), [5001], "the motion goes on");
    });
}

/// A page player's step on `board` of `elapsed` seconds.
fn player_step(
    player: &crate::page_player::PagePlayer,
    board: &mut crate::ArtboardInstance,
    playback: &mut crate::page_player::Playback,
    elapsed: f32,
) -> crate::page_player::Output {
    player
        .step(
            board,
            playback,
            crate::page_player::Step {
                elapsed_seconds: elapsed,
                ..crate::page_player::Step::default()
            },
            &[],
            None,
        )
        .expect("the step")
}

/// A motion plays on a static page: while it plays, the page advances by
/// the step's elapsed time, keeps going and is not settled; the step that
/// ends it reports it; after that, as on a static page with no motion, no
/// time passes and nothing keeps going.
#[test]
fn a_motion_plays_on_a_static_page() {
    use crate::ArtboardInstance;
    use crate::page_player::{PagePlayer, Playback};
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();
    for _ in 0..2 {
        player_step(&player, &mut board, &mut playback, 0.25);
    }
    let quiet = player_step(&player, &mut board, &mut playback, 0.25);
    assert!(!quiet.keep_going && !quiet.dirty && quiet.settled);

    let mut commands = fade(1000, 0, &[0]);
    commands.push(play(5001, 1000, &[Some(ObjectRef::Loaded(6))]));
    live.apply(&commands).expect("the motion plays");
    let boxed = live.loaded(6);
    for expected in [0.75, 0.5, 0.25] {
        let output = player_step(&player, &mut board, &mut playback, 0.25);
        assert!((opacity(&boxed) - expected).abs() < 1e-5);
        assert!(output.keep_going && output.dirty && !output.settled);
        assert!(
            output
                .events
                .iter()
                .all(|event| event.motion_ended.is_none())
        );
    }
    let last = player_step(&player, &mut board, &mut playback, 0.25);
    assert_eq!(opacity(&boxed), 0.0);
    assert!(last.settled);
    let ended: Vec<_> = last.events.iter().filter_map(|e| e.motion_ended).collect();
    assert_eq!(ended, [5001]);
    let after = player_step(&player, &mut board, &mut playback, 0.25);
    assert!(!after.keep_going && !after.dirty && after.settled);
}

/// Three pages a motion plays on, each with nothing of its own to play
/// after its first second: a static page (flex row), a state machine whose
/// one layer plays a six-frame animation once from entry and then rests,
/// and that animation played as a linear page, which finishes. The
/// animation keys nothing, so only a motion moves the page.
fn idle_pages() -> [(&'static str, Vec<u8>); 3] {
    use V::*;
    // Six frames at 60 fps, done within the first step.
    let mut short = fixtures::flex_row();
    obj(
        &mut short,
        "LinearAnimation",
        &[("name", S("short")), ("fps", U(60)), ("duration", U(6))],
    );
    let mut with_machine = short.clone();
    obj(&mut with_machine, "StateMachine", &[("name", S("m"))]);
    obj(
        &mut with_machine,
        "StateMachineLayer",
        &[("name", S("main"))],
    );
    obj(&mut with_machine, "EntryState", &[]);
    obj(&mut with_machine, "StateTransition", &[("stateToId", U(1))]);
    obj(
        &mut with_machine,
        "AnimationState",
        &[("animationId", U(0))],
    );
    [
        ("static", fixtures::flex_row()),
        ("state machine", with_machine),
        ("finished linear animation", short),
    ]
}

/// What plays the idle page `label` (`idle_pages`) on `board`.
fn idle_page_playback(
    label: &str,
    board: &mut crate::ArtboardInstance,
) -> crate::page_player::Playback {
    use crate::page_player::Playback;
    match label {
        "static" => Playback::StaticArtboard,
        "state machine" => {
            Playback::StateMachine(Box::new(board.state_machine_instance(0).expect(label)))
        }
        _ => Playback::LinearAnimation(Box::new(board.linear_animation_instance(0).expect(label))),
    }
}

/// More one-shot motions end in one step than two steps' reports may hold
/// (4096 each), on a page with nothing else to do, whatever plays it. Each
/// step reports as many as fit, in the order they ended, and the rest wait
/// for the steps after it. A step after which any still waits is not
/// settled, since the page owes a step to report it; the step that reports
/// the last one is. Over the steps each is reported once, in order, and
/// the backlog fails no step.
#[test]
fn a_page_is_not_settled_while_ended_motions_wait_to_be_reported() {
    use crate::ArtboardInstance;
    use crate::page_player::PagePlayer;
    const STEP_EVENTS: u32 = 4096;
    let motions: Vec<CommandId> =
        (10_001..=10_000 + 2 * CommandId::from(STEP_EVENTS) + 4).collect();
    for (label, bytes) in idle_pages() {
        let live = Live::load(&bytes).expect(label);
        let mut board =
            ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
        let mut playback = idle_page_playback(label, &mut board);
        let player = PagePlayer::default();
        // The page's own playback runs out first.
        for _ in 0..4 {
            player_step(&player, &mut board, &mut playback, 0.25);
        }
        let mut commands = fade(1000, 0, &[0]);
        commands.extend(
            motions
                .iter()
                .map(|motion| play(*motion, 1000, &[Some(ObjectRef::Loaded(6))])),
        );
        live.apply(&commands).expect(label);
        let mut reported = Vec::new();
        // Each motion is a second long: a step of two seconds ends them
        // all, and quarter-second steps follow.
        for (step, elapsed) in [2.0, 0.25, 0.25, 0.25].into_iter().enumerate() {
            let output = player_step(&player, &mut board, &mut playback, elapsed);
            let ended: Vec<_> = output
                .events
                .iter()
                .filter_map(|e| e.motion_ended)
                .collect();
            assert!(
                ended.len() <= STEP_EVENTS as usize,
                "{label}: step {step} reports {}",
                ended.len()
            );
            reported.extend(ended);
            assert_eq!(
                output.settled,
                reported.len() == motions.len(),
                "{label}: step {step} settled with {} of {} reported",
                reported.len(),
                motions.len()
            );
            if reported.len() == motions.len() {
                break;
            }
        }
        assert_eq!(
            reported, motions,
            "{label}: each once, in the order they ended"
        );
        let after = player_step(&player, &mut board, &mut playback, 0.25);
        assert!(after.settled && after.events.is_empty(), "{label}: after");
    }
}

/// A burst of motions, one-second and three-second ones played in turn,
/// some ended by command: each advance takes the motions that end out of
/// the playing list, which keeps the order they were played in, and queues
/// them in the order they ended; a motion ended by command leaves the list
/// and is not queued.
#[test]
fn a_mixed_burst_keeps_playing_order_and_queues_in_end_order() {
    let live = two_boxes();
    let mut commands = fade(1000, 0, &[0]);
    commands.extend(fade(2000, 0, &[0]));
    commands.push(set(
        2000,
        "LinearAnimation",
        "duration",
        CommandValue::Unsigned(180),
    ));
    // Odd ids are a second long, even ids three seconds.
    let motions: Vec<CommandId> = (10_001..=14_000).collect();
    let length = |motion: CommandId| if motion % 2 == 1 { 1000 } else { 2000 };
    commands.extend(
        motions
            .iter()
            .map(|motion| play(*motion, length(*motion), &[Some(ObjectRef::Id(100))])),
    );
    live.apply(&commands).expect("the burst plays");
    let playing = || {
        live.root
            .with_downcast::<Artboard, _>(|artboard| artboard.playing_motions())
            .expect("a live artboard")
    };
    let take = || Artboard::take_ended_motions(&live.root, usize::MAX);
    // Every fourth long one is ended by command before it ends.
    let stopped: Vec<CommandId> = motions.iter().copied().filter(|m| m % 4 == 0).collect();
    live.frame(0.5);
    live.apply(
        &stopped
            .iter()
            .map(|motion| Command::End { motion: *motion })
            .collect::<Vec<_>>(),
    )
    .expect("the ends apply");
    assert!(take().is_empty(), "an end by command is not queued");
    let short: Vec<CommandId> = motions.iter().copied().filter(|m| m % 2 == 1).collect();
    let long: Vec<CommandId> = motions.iter().copied().filter(|m| m % 4 == 2).collect();
    let mut both = short.clone();
    both.extend(long.iter().copied());
    both.sort();
    assert_eq!(playing(), both, "in the order they were played");
    live.frame(1.0);
    assert_eq!(take(), short, "the short ones, in the order they ended");
    assert_eq!(playing(), long, "the rest, in the order they were played");
    live.frame(2.0);
    assert_eq!(take(), long, "the long ones, in the order they ended");
    assert!(playing().is_empty());
}

/// The record of motions played and the playing list never disagree: after
/// each batch and each advance, through plays, ends by reaching the end, ends
/// by command (in the batch that plays the motion and in a later one), and
/// replays of every kind of played id, each refused and changing nothing.
#[test]
fn the_record_of_motions_played_agrees_with_the_playing_list() {
    let live = two_boxes();
    let target = [Some(ObjectRef::Id(100))];
    let state = || {
        live.root
            .with_downcast::<Artboard, _>(|artboard| {
                (artboard.motions_agree(), artboard.playing_motions())
            })
            .expect("a live artboard")
    };
    let after = |step: &str, wanted: &[CommandId]| {
        let (agree, playing) = state();
        assert!(agree, "the record and the list disagree after {step}");
        assert_eq!(playing, wanted, "playing after {step}");
    };
    let refused = |commands: &[Command], wanted: BatchProblem, playing: &[CommandId]| {
        let error = live.apply(commands).expect_err("refused");
        assert_eq!(error.problem, wanted, "{commands:?}");
        after(&format!("the refused {commands:?}"), playing);
    };
    after("nothing", &[]);

    // A one-shot (5001) and two loops (5002, 5003); 5003 ends in the batch
    // that plays it. Each replay below is at or below the mark.
    let mut commands = fade(1000, 0, &[0]);
    commands.extend(fade(2000, 1, &[0]));
    commands.extend([
        play(5001, 1000, &target),
        play(5002, 2000, &target),
        play(5003, 2000, &target),
        Command::End { motion: 5003 },
    ]);
    live.apply(&commands).expect("the first batch");
    after("the first batch", &[5001, 5002]);
    live.frame(0.5);
    after("the first advance", &[5001, 5002]);

    // Replays of a playing id and of one ended in the batch that played it.
    refused(
        &[play(5001, 1000, &target)],
        BatchProblem::IdNotAboveMark {
            id: 5001,
            mark: 5003,
        },
        &[5001, 5002],
    );
    refused(
        &[play(5003, 2000, &target)],
        BatchProblem::IdNotAboveMark {
            id: 5003,
            mark: 5003,
        },
        &[5001, 5002],
    );
    // Ended by command in a later batch, with a new one played after it.
    live.apply(&[Command::End { motion: 5002 }, play(5004, 1000, &target)])
        .expect("the second batch");
    after("the second batch", &[5001, 5004]);
    // 5001 reaches its end; 5004 is half way.
    live.frame(0.6);
    after("the second advance", &[5004]);
    assert_eq!(Artboard::take_ended_motions(&live.root, usize::MAX), [5001]);

    // Replays of an id that reached its end and of one ended by command.
    refused(
        &[play(5001, 1000, &target)],
        BatchProblem::IdNotAboveMark {
            id: 5001,
            mark: 5004,
        },
        &[5004],
    );
    refused(
        &[play(5002, 2000, &target)],
        BatchProblem::IdNotAboveMark {
            id: 5002,
            mark: 5004,
        },
        &[5004],
    );
    refused(
        &[play(5005, 2000, &target), play(5005, 1000, &target)],
        BatchProblem::IdNotAboveMark {
            id: 5005,
            mark: 5005,
        },
        &[5004],
    );
    refused(
        &[Command::End { motion: 9 }],
        BatchProblem::NoSuchMotion(9),
        &[5004],
    );
    // Ends of ended motions change nothing; a loop plays.
    let applied = live
        .apply(&[
            Command::End { motion: 5001 },
            Command::End { motion: 5002 },
            play(5005, 2000, &target),
        ])
        .expect("the third batch");
    assert!(applied.ended.is_empty());
    after("the third batch", &[5004, 5005]);
    live.frame(1.0);
    after("the third advance", &[5005]);
    assert_eq!(Artboard::take_ended_motions(&live.root, usize::MAX), [5004]);

    // The last one ends by command, then a replay of it is refused.
    live.apply(&[Command::End { motion: 5005 }])
        .expect("the fourth batch");
    after("the fourth batch", &[]);
    live.frame(1.0);
    after("the fourth advance", &[]);
    refused(
        &[play(5005, 2000, &target)],
        BatchProblem::IdNotAboveMark {
            id: 5005,
            mark: 5005,
        },
        &[],
    );
}

/// A page that owes its driver a report, and nothing else, is not settled.
/// On a static page, whose own playback is always settled, a motion ends
/// with a driver that writes nothing: the host has its report in the step
/// it ends, and the driver in the first round of the next step. The step it
/// ends in is not settled, though nothing plays and its driver changed
/// nothing; the step that hands it over is.
#[test]
fn a_page_whose_driver_is_owed_a_report_is_not_settled() {
    use crate::ArtboardInstance;
    use crate::page_player::{
        DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneWriter,
    };
    use std::{cell::RefCell, rc::Rc};
    /// Writes nothing; logs the motions each round is told ended.
    struct Listening(Rc<RefCell<Vec<CommandId>>>);
    impl HostDriver for Listening {
        fn drive(
            &mut self,
            round: DriverRound<'_>,
            _: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            self.0.borrow_mut().extend(
                round
                    .reports
                    .iter()
                    .filter_map(|report| report.motion_ended),
            );
            Ok(())
        }
    }
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();
    let heard = Rc::new(RefCell::new(Vec::new()));
    player
        .set_driver(Some(Box::new(Listening(heard.clone()))))
        .expect("a driver");
    assert!(player_step(&player, &mut board, &mut playback, 0.25).settled);
    let mut commands = fade(1000, 0, &[0]);
    commands.push(play(5001, 1000, &[Some(ObjectRef::Loaded(6))]));
    live.apply(&commands).expect("the motion plays");
    let ending = player_step(&player, &mut board, &mut playback, 2.0);
    let ended: Vec<_> = ending
        .events
        .iter()
        .filter_map(|e| e.motion_ended)
        .collect();
    assert_eq!(ended, [5001], "the host has it in the step it ends");
    assert!(heard.borrow().is_empty(), "the driver has not heard it");
    assert!(!ending.settled, "the page owes its driver the report");
    let handed = player_step(&player, &mut board, &mut playback, 0.25);
    assert_eq!(*heard.borrow(), [5001], "the driver hears it once");
    assert!(handed.events.is_empty(), "not to the host a second time");
    assert!(handed.settled);
}

/// A motion in flight leaves the page unsettled at every step, one of zero
/// time too, whatever plays the page: nothing (a static page), a state
/// machine, or a linear animation that has finished. The zero-time step
/// keeps going, as a playing animation does, and is dirty exactly when the
/// same page's zero-time step with no motion is.
#[test]
fn a_motion_in_flight_leaves_every_page_unsettled_at_a_zero_time_step() {
    use crate::ArtboardInstance;
    use crate::page_player::PagePlayer;
    for (label, bytes) in idle_pages() {
        let live = Live::load(&bytes).expect(label);
        let mut board =
            ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
        let mut playback = idle_page_playback(label, &mut board);
        let player = PagePlayer::default();
        // The page's own playback runs out first.
        for _ in 0..3 {
            player_step(&player, &mut board, &mut playback, 0.25);
        }
        // A timed step: a state machine keeps going at every zero-time step
        // (host_state_machine.rs, `seconds == 0.0`), motion or not.
        let quiet = player_step(&player, &mut board, &mut playback, 0.25);
        assert!(quiet.settled, "{label}: settled before the motion");
        // A zero-time step after a timed one, with no motion: whether it is
        // dirty is the page's own answer. A finished linear page's is yes:
        // each timed step past its end spills time, and every advance
        // clears the spill first (linear_animation_instance.rs, as upstream
        // linear_animation_instance.cpp:294), and the spill is part of
        // what the linear branch compares to say the step changed
        // (host_animation.rs, `state_observation`). A static page and the
        // state machine have no such state.
        let baseline = player_step(&player, &mut board, &mut playback, 0.0);
        assert_eq!(
            baseline.dirty,
            label == "finished linear animation",
            "{label}: a zero-time step's own dirty"
        );
        player_step(&player, &mut board, &mut playback, 0.25);

        let mut commands = fade(1000, 0, &[0]);
        commands.push(play(5001, 1000, &[Some(ObjectRef::Loaded(6))]));
        live.apply(&commands).expect(label);
        let moving = player_step(&player, &mut board, &mut playback, 0.25);
        assert!(!moving.settled, "{label}: settled while the motion moves");
        let zero = player_step(&player, &mut board, &mut playback, 0.0);
        assert!(
            !zero.settled && zero.keep_going,
            "{label}: a zero-time step with a motion in flight: settled {}, keep_going {}",
            zero.settled,
            zero.keep_going
        );
        // The motion in flight changes nothing of that: it moves by nothing
        // at zero time, and pending continuation is not a change.
        assert_eq!(
            zero.dirty, baseline.dirty,
            "{label}: the zero-time step's dirty with a motion in flight"
        );
        let after = player_step(&player, &mut board, &mut playback, 0.25);
        assert!(!after.settled, "{label}: settled after the zero-time step");
    }
}

/// A keyed callback at a motion's very start, and each later one, is
/// reported once: the settle passes after a driver's rounds advance the
/// instance by zero, and an advance by zero reports nothing. On that route
/// (a page player whose driver writes in three rounds of every step, each
/// followed by a settle) a motion on a static page reports, step for step,
/// the keyed callbacks the file's own animation reports on a linear page.
#[test]
fn settle_passes_report_no_keyed_callback_again() {
    use crate::ArtboardInstance;
    use crate::page_player::{
        DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject, SceneWriter,
    };
    /// Writes the artboard's opacity in a step's first three rounds (the
    /// artboard is the one object both sides loaded).
    struct Rounds(u32);
    impl HostDriver for Rounds {
        fn drive(
            &mut self,
            round: DriverRound<'_>,
            scene: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            if round.index < 3 {
                self.0 += 1;
                let value = 0.5 + (self.0 % 10) as f32 / 20.0;
                scene
                    .set_number(&SceneObject::root(0), OPACITY, value)
                    .map_err(|error| DriverFault(format!("{error:?}")))?;
            }
            Ok(())
        }
    }
    let bytes = animated_by_hand();
    let translation = translate_in(&bytes, true).expect("the fixture translates");
    let case = motion_case(&translation, 0, None, false).expect("its animation");
    let live = Live::load(&translation.prelude).expect("the prelude loads");
    let mut batch = tree_commands(&translation).expect("its tree");
    batch.extend(case.commands.iter().cloned());
    live.apply(&batch).expect("the motion plays");
    let file = Live::load(&bytes).expect("the file loads");

    let mut ours =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut ours_playback = Playback::StaticArtboard;
    let ours_player = PagePlayer::default();
    ours_player
        .set_driver(Some(Box::new(Rounds(0))))
        .expect("a driver");
    let mut theirs =
        ArtboardInstance::from_native_handle(file._file.clone(), 0, file.instance.clone());
    let mut theirs_playback = Playback::LinearAnimation(Box::new(
        theirs.linear_animation_instance(0).expect("the animation"),
    ));
    let theirs_player = PagePlayer::default();
    theirs_player
        .set_driver(Some(Box::new(Rounds(0))))
        .expect("a driver");

    take_keyed_callbacks();
    let (mut reported, mut expected) = (Vec::new(), Vec::new());
    let steps = [
        1.0 / 60.0,
        0.0,
        1.0 / 60.0,
        0.1,
        0.0,
        0.05,
        1.0 / 60.0,
        0.3,
        0.2,
        0.4,
    ];
    for elapsed in steps {
        player_step(&ours_player, &mut ours, &mut ours_playback, elapsed);
        reported.push(take_keyed_callbacks().len());
        let output = player_step(&theirs_player, &mut theirs, &mut theirs_playback, elapsed);
        // The file's side logs its callbacks too; they are counted from its
        // events.
        take_keyed_callbacks();
        expected.push(
            output
                .events
                .iter()
                .filter(|event| event.name.as_deref() == Some(b"e".as_slice()))
                .count(),
        );
    }
    assert_eq!(reported, expected, "keyed callbacks per step");
    assert!(
        expected[0] > 0,
        "the frame 0 callback is reported in the first step"
    );
    assert_eq!(expected.iter().sum::<usize>(), 3, "each callback once");
}

// ---- Degenerate timing in a file ----

/// flex_row with a cubic interpolator (21) and one animation with the
/// timing `timing`, keying box "a" (6): opacity 0.3 at frame 10 (through the
/// cubic) to 0.9 at 50, rotation 0.7 at 20 to 1.5 at 40; and its CSS
/// record's (8) width 55 at frame 0 to 80 at 60. Each first key frame's
/// value differs from what the box loads with.
fn timed_by_hand(timing: &[(&'static str, V)]) -> Vec<u8> {
    use V::*;
    let mut b = fixtures::flex_row();
    obj(
        &mut b,
        "CubicEaseInterpolator",
        &[
            ("x1", F(0.42)),
            ("y1", F(0.0)),
            ("x2", F(0.58)),
            ("y2", F(1.0)),
        ],
    );
    let mut animation = vec![("name", S("held"))];
    animation.extend(timing.iter().cloned());
    obj(&mut b, "LinearAnimation", &animation);
    let double = |b: &mut Vec<u8>, frame: u64, value: f32, interpolator: Option<u64>| {
        let mut props = vec![("frame", U(frame)), ("value", F(value))];
        if let Some(interpolator) = interpolator {
            props.extend([
                ("interpolationType", U(2)),
                ("interpolatorId", U(interpolator)),
            ]);
        } else {
            props.push(("interpolationType", U(1)));
        }
        obj(b, "KeyFrameDouble", &props);
    };
    let keyed = |b: &mut Vec<u8>, key: u16| {
        obj(b, "KeyedProperty", &[("propertyKey", U(key.into()))]);
    };
    obj(&mut b, "KeyedObject", &[("objectId", U(6))]);
    keyed(&mut b, OPACITY);
    double(&mut b, 10, 0.3, Some(21));
    double(&mut b, 50, 0.9, None);
    keyed(&mut b, key("LayoutComponent", "rotation"));
    double(&mut b, 20, 0.7, None);
    double(&mut b, 40, 1.5, None);
    obj(&mut b, "KeyedObject", &[("objectId", U(8))]);
    keyed(&mut b, key("LayoutCssStyle", "width"));
    double(&mut b, 0, 55.0, None);
    double(&mut b, 60, 80.0, None);
    b
}

/// A file whose animation has a frame rate of 0, or loops or ping-pongs
/// over no frames, is read and holds the pose at its start: every keyed
/// value is finite, each advance returns (even by a million seconds), the
/// instance does not keep going, and the pose never changes. Its start is
/// frame 0 unless a work area moves it: there every keyed property shows
/// its first key frame's value, as any animation does before its first key
/// frame. A work area whose end is before its start holds at the start.
#[test]
fn a_file_with_no_time_holds_its_pose() {
    use crate::ArtboardInstance;
    use crate::live_move_fixture::paint_header;
    use crate::page_player::{PagePlayer, Playback};
    use V::*;
    let rotation = u32::from(key("LayoutComponent", "rotation"));
    let width = u32::from(key("LayoutCssStyle", "width"));
    let first = [0.3, 0.7, 55.0];
    // At frame 50: opacity's last key frame, rotation past its last, width
    // a linear 50/60 of the way.
    let at_fifty = [0.9, 1.5, 55.0 + 25.0 * 50.0 / 60.0];
    let cases: [(&str, Vec<(&'static str, V)>, [f32; 3]); 5] = [
        (
            "fps 0, one shot",
            vec![("fps", U(0)), ("duration", U(60))],
            first,
        ),
        (
            "fps 0, ping-pong",
            vec![("fps", U(0)), ("duration", U(60)), ("loopValue", U(2))],
            first,
        ),
        (
            "ping-pong over duration 0",
            vec![("fps", U(60)), ("duration", U(0)), ("loopValue", U(2))],
            first,
        ),
        (
            "loop over duration 0",
            vec![("fps", U(60)), ("duration", U(0)), ("loopValue", U(1))],
            first,
        ),
        (
            "loop over a work area 50..20",
            vec![
                ("fps", U(60)),
                ("duration", U(60)),
                ("loopValue", U(1)),
                ("enableWorkArea", B(true)),
                ("workStart", U(50)),
                ("workEnd", U(20)),
            ],
            at_fifty,
        ),
    ];
    for (label, timing, held) in cases {
        let live = Live::load(&timed_by_hand(&timing)).expect(label);
        let boxed = live.loaded(6);
        let css = live.loaded(8);
        let mut board =
            ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
        let mut playback =
            Playback::LinearAnimation(Box::new(board.linear_animation_instance(0).expect(label)));
        let player = PagePlayer::default();
        for (step, elapsed) in [1.0 / 60.0, 0.5, 0.0, 7.0, 1.0e6, 1.0 / 60.0]
            .into_iter()
            .enumerate()
        {
            let output = player_step(&player, &mut board, &mut playback, elapsed);
            let read = |object: &CoreHandle, key: u32| {
                CoreRegistry::get_double_handle(object, key as i32).expect(label)
            };
            let pose = [
                read(&boxed, u32::from(OPACITY)),
                read(&boxed, rotation),
                read(&css, width),
            ];
            assert!(
                pose.iter().all(|value| value.is_finite()),
                "{label}: {pose:?}"
            );
            for (value, held) in pose.iter().zip(held) {
                assert!((value - held).abs() < 1e-4, "{label} step {step}: {pose:?}");
            }
            if step > 0 {
                assert!(!output.keep_going, "{label} step {step} keeps going");
            }
        }
    }
}

/// The pose of the "held" animation of `bytes` (`timed_by_hand`) after
/// each of a run of advances, and whether it keeps going after each.
fn poses_over_advances(bytes: &[u8]) -> Vec<([f32; 3], bool)> {
    use crate::ArtboardInstance;
    use crate::page_player::{PagePlayer, Playback};
    let live = Live::load(bytes).expect("the file");
    let boxed = live.loaded(6);
    let css = live.loaded(8);
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::LinearAnimation(Box::new(
        board.linear_animation_instance(0).expect("its animation"),
    ));
    let player = PagePlayer::default();
    let read = |object: &CoreHandle, key: u16| {
        CoreRegistry::get_double_handle(object, i32::from(key)).expect("a value")
    };
    [1.0 / 60.0, 0.5, 0.0, 7.0, 1.0e6, 1.0 / 60.0]
        .into_iter()
        .map(|elapsed| {
            let output = player_step(&player, &mut board, &mut playback, elapsed);
            let pose = [
                read(&boxed, OPACITY),
                read(&boxed, key("LayoutComponent", "rotation")),
                read(&css, key("LayoutCssStyle", "width")),
            ];
            (pose, output.keep_going)
        })
        .collect()
}

/// A file whose animation loops or ping-pongs over a work area from frame
/// 2^24 to 2^24 + 1, one frame as whole numbers and none as playback reads
/// them, is read and holds the pose at its start, as other timing with no
/// time does: every keyed value is finite (a loop took a remainder modulo
/// 0), each advance returns (a ping-pong turned at both ends forever), and
/// it does not keep going. At frame 2^24 every keyed property is past its
/// last key frame. Each plays on a thread of its own under one bound, so a
/// hang fails the test rather than spinning it.
#[test]
fn a_file_whose_work_area_is_one_f32_holds_its_pose() {
    use V::*;
    let (sender, receiver) = std::sync::mpsc::channel();
    for loop_value in [1u64, 2] {
        let bytes = timed_by_hand(&[
            ("fps", U(60)),
            ("duration", U(60)),
            ("loopValue", U(loop_value)),
            ("enableWorkArea", B(true)),
            ("workStart", U(u64::from(PAST_F32 - 1))),
            ("workEnd", U(u64::from(PAST_F32))),
        ]);
        let sender = sender.clone();
        std::thread::spawn(move || {
            let _ = sender.send((loop_value, poses_over_advances(&bytes)));
        });
    }
    drop(sender);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let held = [0.9, 1.5, 80.0];
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let (loop_value, poses) = receiver
            .recv_timeout(left)
            .unwrap_or_else(|error| panic!("an advance did not return ({error:?})"));
        for (step, (pose, keep_going)) in poses.iter().enumerate() {
            for (value, held) in pose.iter().zip(held) {
                assert!(
                    (value - held).abs() < 1e-4,
                    "loop {loop_value} step {step}: {pose:?}"
                );
            }
            // From the second step, as `a_file_with_no_time_holds_its_pose`
            // asks it: the step that starts a playback answers going on.
            assert!(
                step == 0 || !keep_going,
                "loop {loop_value} step {step} keeps going"
            );
        }
    }
}

/// A file's own animation keys a property of an interpolator the file
/// loaded (a curve's `y1`): it loads and plays as before. That a definition
/// part is never a motion's target is a limit on batches only.
#[test]
fn a_files_animation_keying_its_own_interpolator_plays() {
    use crate::ArtboardInstance;
    use crate::live_move_fixture::paint_header;
    use crate::page_player::{PagePlayer, Playback};
    use V::*;
    let mut bytes = fixtures::flex_row();
    // At table index 21, as in `timed_by_hand`.
    obj(
        &mut bytes,
        "CubicEaseInterpolator",
        &[
            ("x1", F(0.42)),
            ("y1", F(0.0)),
            ("x2", F(0.58)),
            ("y2", F(1.0)),
        ],
    );
    obj(
        &mut bytes,
        "LinearAnimation",
        &[("name", S("curve")), ("fps", U(60)), ("duration", U(60))],
    );
    obj(&mut bytes, "KeyedObject", &[("objectId", U(21))]);
    obj(
        &mut bytes,
        "KeyedProperty",
        &[("propertyKey", U(y1().into()))],
    );
    for (frame, value) in [(0, 0.0), (60, 1.0)] {
        obj(
            &mut bytes,
            "KeyFrameDouble",
            &[
                ("frame", U(frame)),
                ("value", F(value)),
                ("interpolationType", U(1)),
            ],
        );
    }
    let live = Live::load(&bytes).expect("the file");
    let curve = live.loaded(21);
    assert_eq!(
        curve.core_type().and_then(definition_part),
        Some(Part::Interpolator)
    );
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::LinearAnimation(Box::new(
        board.linear_animation_instance(0).expect("its animation"),
    ));
    let player = PagePlayer::default();
    for expected in [0.25, 0.5, 0.75] {
        player_step(&player, &mut board, &mut playback, 0.25);
        let read = CoreRegistry::get_double_handle(&curve, i32::from(y1())).expect("a y1");
        assert!((read - expected).abs() < 1e-5, "{read}, not {expected}");
    }
}

/// An animation at the largest frame rate a file can carry (`u32::MAX`),
/// keying box "a"'s opacity from 1 at frame 0 to 0 at frame 2^31 (half its
/// duration of `u32::MAX` frames, so half a second): its key seconds and its
/// clock read the one rate, so a quarter second in shows 0.5, loaded from a
/// file and made by a batch alike, to the bit.
#[test]
fn a_huge_frame_rate_times_keys_and_clock_alike_in_file_and_batch() {
    use crate::ArtboardInstance;
    use crate::live_move_fixture::paint_header;
    use crate::page_player::{PagePlayer, Playback};
    use V::*;
    let half = 1u32 << 31;
    let mut bytes = fixtures::flex_row();
    obj(
        &mut bytes,
        "LinearAnimation",
        &[
            ("name", S("huge")),
            ("fps", U(u32::MAX.into())),
            ("duration", U(u32::MAX.into())),
        ],
    );
    obj(&mut bytes, "KeyedObject", &[("objectId", U(6))]);
    obj(
        &mut bytes,
        "KeyedProperty",
        &[("propertyKey", U(OPACITY.into()))],
    );
    for (frame, value) in [(0, 1.0), (half, 0.0)] {
        obj(
            &mut bytes,
            "KeyFrameDouble",
            &[
                ("frame", U(frame.into())),
                ("value", F(value)),
                ("interpolationType", U(1)),
            ],
        );
    }
    let file = Live::load(&bytes).expect("the file");
    let mut file_board =
        ArtboardInstance::from_native_handle(file._file.clone(), 0, file.instance.clone());
    let mut file_playback = Playback::LinearAnimation(Box::new(
        file_board
            .linear_animation_instance(0)
            .expect("its animation"),
    ));
    let file_player = PagePlayer::default();

    let batch = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = vec![
        part(1000, "LinearAnimation"),
        set(
            1000,
            "LinearAnimation",
            "fps",
            CommandValue::Unsigned(u32::MAX),
        ),
        set(
            1000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(u32::MAX),
        ),
        part(1001, "KeyedObject"),
        set(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(1002, "KeyedProperty"),
        set(
            1002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(OPACITY.into()),
        ),
    ];
    for (at, frame, value) in [(1003, 0, 1.0), (1004, half, 0.0)] {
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
    commands.push(play(5001, 1000, &[Some(ObjectRef::Loaded(6))]));
    batch.apply(&commands).expect("the motion plays");
    let mut batch_board =
        ArtboardInstance::from_native_handle(batch._file.clone(), 0, batch.instance.clone());
    let mut batch_playback = Playback::StaticArtboard;
    let batch_player = PagePlayer::default();

    for expected in [0.75, 0.5, 0.25] {
        player_step(&file_player, &mut file_board, &mut file_playback, 0.125);
        player_step(&batch_player, &mut batch_board, &mut batch_playback, 0.125);
        let (from_file, from_batch) = (opacity(&file.loaded(6)), opacity(&batch.loaded(6)));
        assert!(
            (from_file - expected).abs() < 1e-3,
            "the file shows {from_file}, not {expected}"
        );
        assert_eq!(from_file.to_bits(), from_batch.to_bits(), "file and batch");
    }
}

/// A script reads an animation at fps 0 through the reader's rate: its
/// duration is finite and equals the reader's, and setting its time by
/// frames or by percentage holds the pose at the start (each first key
/// frame's value), with nothing non-finite reaching a property.
#[test]
fn a_script_reads_an_animation_with_no_frame_rate_as_the_reader_does() {
    use crate::{ArtboardInstance, ScriptAnimationTime, ScriptArtboard};
    use V::*;
    let live =
        Live::load(&timed_by_hand(&[("fps", U(0)), ("duration", U(60))])).expect("the fixture");
    let reader = ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone())
        .linear_animation_instance(0)
        .expect("the animation")
        .duration_seconds();
    let mut artboard =
        crate::native_script_artboard(live._file.clone(), live.instance.clone(), None, None)
            .expect("a script artboard");
    let mut animation = artboard
        .animation("held")
        .expect("the lookup")
        .expect("the animation");
    assert!(animation.duration().is_finite());
    assert_eq!(animation.duration(), reader);
    assert_eq!(reader, 60.0, "60 frames at the rate 0 reads as");
    let boxed = live.loaded(6);
    let css = live.loaded(8);
    let width = i32::from(key("LayoutCssStyle", "width"));
    for (value, mode) in [
        (30.0, ScriptAnimationTime::Frames),
        (0.5, ScriptAnimationTime::Percentage),
        (2.0, ScriptAnimationTime::Seconds),
    ] {
        artboard
            .set_animation_time(&mut animation, value, mode)
            .expect("the time is set");
        assert_eq!(opacity(&boxed), 0.3, "{mode:?}");
        assert_eq!(
            CoreRegistry::get_double_handle(&css, width),
            Some(55.0),
            "{mode:?}"
        );
    }
}

/// How many animations of the corpus a reader would hold: a frame rate of
/// 0, or a loop or ping-pong over no frames. Reported, for the record that
/// no file the oracles replay changes.
#[test]
#[ignore = "oracle: every animation of every source read for a timing that holds"]
fn degenerate_timing_in_the_corpus() {
    use crate::mechanical_port::source::animation::linear_animation::LinearAnimation;
    let (mut files, mut animations, mut held) = (0, 0, Vec::new());
    for (family, name, bytes) in sources() {
        let Some(live) = Live::load(bytes) else {
            continue;
        };
        files += 1;
        for artboard in live._file.with_file(File::artboards) {
            let handles: Vec<CoreHandle> = artboard
                .with_downcast::<Artboard, _>(|artboard| {
                    (0..artboard.animation_count())
                        .filter_map(|index| artboard.animation_handle_at(index))
                        .collect()
                })
                .unwrap_or_default();
            for handle in handles {
                animations += 1;
                let holds = handle
                    .with_downcast::<LinearAnimation, _>(|animation| {
                        animation.base.cells().holds_pose()
                    })
                    .unwrap_or(false);
                if holds {
                    held.push(format!("{family} {name}"));
                }
            }
        }
    }
    eprintln!(
        "[timing] files loaded {files}, linear animations {animations}, held {}: {held:?}",
        held.len()
    );
    assert!(animations > 0, "the corpus has animations");
}

#[path = "artboard_exits_tests.rs"]
pub(super) mod exits;

// Stage 3c: animators by command.
#[path = "artboard_animators_tests.rs"]
mod animators;

/// Stage 4d: a command-played `LinearAnimation` with a `KeyFrameCallback`
/// targeting a command-created `Part::Event` (`Event.trigger`) fires that
/// authored event through `PagePlayer` at the cue frame and reports
/// `motion_ended` when the one-shot animation finishes.
#[test]
fn command_linear_animation_callback_event_reports_through_page_player() {
    use crate::ArtboardInstance;
    use crate::page_player::{PagePlayer, Playback};

    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();

    let mut commands = vec![
        part(900, "Event"),
        set(
            900,
            "Component",
            "name",
            CommandValue::Text("cue.hit".into()),
        ),
        part(1000, "LinearAnimation"),
        set(1000, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            1000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(60),
        ),
        part(1001, "KeyedObject"),
        set(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(1002, "KeyedProperty"),
        set(
            1002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(OPACITY)),
        ),
        part(1003, "KeyFrameDouble"),
        set(1003, "KeyFrame", "frame", CommandValue::Unsigned(0)),
        set(1003, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
        set(
            1003,
            "InterpolatingKeyFrame",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1004, "KeyFrameDouble"),
        set(1004, "KeyFrame", "frame", CommandValue::Unsigned(60)),
        set(1004, "KeyFrameDouble", "value", CommandValue::Number(0.0)),
        part(1005, "KeyedObject"),
        set(1005, "KeyedObject", "objectId", CommandValue::Unsigned(1)),
        part(1006, "KeyedProperty"),
        set(
            1006,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(key("Event", "trigger"))),
        ),
        part(1007, "KeyFrameCallback"),
        set(1007, "KeyFrame", "frame", CommandValue::Unsigned(30)),
    ];
    commands.push(play(
        5001,
        1000,
        &[Some(ObjectRef::Loaded(6)), Some(ObjectRef::Id(900))],
    ));
    live.apply(&commands).expect("callback motion plays");

    // Step 1: 0.25s (frame 15) — before the cue at frame 30.
    let s1 = player_step(&player, &mut board, &mut playback, 0.25);
    assert!(
        s1.events.is_empty(),
        "no cue before frame 30: {:?}",
        s1.events
    );
    assert!(s1.keep_going && !s1.settled);

    // Step 2: 0.50s (frame 30) — crosses cue, animation still running.
    let s2 = player_step(&player, &mut board, &mut playback, 0.30);
    let cue_names: Vec<String> = s2
        .events
        .iter()
        .filter(|event| event.motion_ended.is_none())
        .filter_map(|event| event.name.as_deref())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    assert_eq!(cue_names, vec!["cue.hit"]);
    assert_eq!(s2.events[0].event_core_type, u32::from(kind("Event")));
    assert!(s2.keep_going && !s2.settled);

    // Step 3: finish the 1.0s animation — `motion_ended` fires and page settles.
    let s3 = player_step(&player, &mut board, &mut playback, 0.50);
    let ended: Vec<CommandId> = s3.events.iter().filter_map(|e| e.motion_ended).collect();
    assert_eq!(ended, vec![5001]);
    assert!(s3.settled);
}

/// Stage 4d: a command-played `StateMachine` animator with `StateMachineFireEvent`
/// (`on enter`) fires its event through `PagePlayer`, settles to
/// `owes_time == false` / `QuietState::Quiet` once its one-shot state finishes,
/// and wakes back to `owes_time == true` on `Command::Fire` to transition and
/// fire the next state's event before settling again.
#[test]
fn command_animator_fire_event_and_settle_wake_lifecycle() {
    use crate::ArtboardInstance;
    use crate::mechanical_port::source::artboard::QuietState;
    use crate::page_player::{PagePlayer, Playback};

    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();

    // Two short one-shot timelines (0.2s each) and two events.
    let mut commands = vec![
        part(900, "Event"),
        set(
            900,
            "Component",
            "name",
            CommandValue::Text("entered.idle".into()),
        ),
        part(901, "Event"),
        set(
            901,
            "Component",
            "name",
            CommandValue::Text("entered.active".into()),
        ),
        // Animation 1000: 12 frames at 60fps (0.2s), opacity 1 -> 0.5
        part(1000, "LinearAnimation"),
        set(1000, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            1000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(12),
        ),
        part(1001, "KeyedObject"),
        set(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(1002, "KeyedProperty"),
        set(
            1002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(OPACITY)),
        ),
        part(1003, "KeyFrameDouble"),
        set(1003, "KeyFrame", "frame", CommandValue::Unsigned(0)),
        set(1003, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
        set(
            1003,
            "InterpolatingKeyFrame",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1004, "KeyFrameDouble"),
        set(1004, "KeyFrame", "frame", CommandValue::Unsigned(12)),
        set(1004, "KeyFrameDouble", "value", CommandValue::Number(0.5)),
        // Animation 1100: 12 frames at 60fps (0.2s), opacity 0.5 -> 0.1
        part(1100, "LinearAnimation"),
        set(1100, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            1100,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(12),
        ),
        part(1101, "KeyedObject"),
        set(1101, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(1102, "KeyedProperty"),
        set(
            1102,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(OPACITY)),
        ),
        part(1103, "KeyFrameDouble"),
        set(1103, "KeyFrame", "frame", CommandValue::Unsigned(0)),
        set(1103, "KeyFrameDouble", "value", CommandValue::Number(0.5)),
        set(
            1103,
            "InterpolatingKeyFrame",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1104, "KeyFrameDouble"),
        set(1104, "KeyFrame", "frame", CommandValue::Unsigned(12)),
        set(1104, "KeyFrameDouble", "value", CommandValue::Number(0.1)),
        // Animator StateMachine 1200 with trigger input 1201
        part(1200, "StateMachine"),
        part(1201, "StateMachineTrigger"),
        part(1202, "StateMachineLayer"),
        // State 0: Entry -> State 1 (Idle)
        part(1203, "EntryState"),
        part(1204, "StateTransition"),
        set(
            1204,
            "StateTransition",
            "stateToId",
            CommandValue::Unsigned(1),
        ),
        // State 1: Idle (fires "entered.idle" AtStart, transitions to State 2 on trigger 0)
        part(1205, "AnimationState"),
        set(
            1205,
            "AnimationState",
            "animationId",
            CommandValue::Id(ObjectRef::Id(1000)),
        ),
        part(1206, "StateMachineFireEvent"),
        set(
            1206,
            "StateMachineFireEvent",
            "eventId",
            CommandValue::Id(ObjectRef::Id(900)),
        ),
        set(
            1206,
            "StateMachineFireAction",
            "occursValue",
            CommandValue::Unsigned(0),
        ),
        part(1207, "StateTransition"),
        set(
            1207,
            "StateTransition",
            "stateToId",
            CommandValue::Unsigned(2),
        ),
        part(1208, "TransitionTriggerCondition"),
        set(
            1208,
            "TransitionInputCondition",
            "inputId",
            CommandValue::Unsigned(0),
        ),
        // State 2: Active (fires "entered.active" AtStart)
        part(1209, "AnimationState"),
        set(
            1209,
            "AnimationState",
            "animationId",
            CommandValue::Id(ObjectRef::Id(1100)),
        ),
        part(1210, "StateMachineFireEvent"),
        set(
            1210,
            "StateMachineFireEvent",
            "eventId",
            CommandValue::Id(ObjectRef::Id(901)),
        ),
        set(
            1210,
            "StateMachineFireAction",
            "occursValue",
            CommandValue::Unsigned(0),
        ),
    ];
    commands.push(play(6001, 1200, &[Some(ObjectRef::Loaded(6))]));
    live.apply(&commands).expect("animator plays");
    assert!(Artboard::has_playing_motions(&live.root));

    let names_of = |output: &crate::page_player::Output| -> Vec<String> {
        output
            .events
            .iter()
            .filter_map(|e| e.name.as_deref())
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .collect()
    };

    // First step enters Idle and fires "entered.idle".
    let s1 = player_step(&player, &mut board, &mut playback, 0.1);
    assert_eq!(names_of(&s1), vec!["entered.idle"]);
    assert!(s1.keep_going && !s1.settled);

    // Advance past Idle's 0.2s duration until settled.
    let mut settled = false;
    for _ in 0..5 {
        let out = player_step(&player, &mut board, &mut playback, 0.15);
        assert!(names_of(&out).is_empty());
        if out.settled && !out.keep_going {
            settled = true;
            break;
        }
    }
    assert!(settled, "settled command animator must stop owing time");
    assert!(!Artboard::has_playing_motions(&live.root));
    assert_eq!(
        live.root
            .with_downcast::<Artboard, _>(Artboard::row_quiet_state),
        Some(QuietState::Quiet)
    );

    // Fire trigger 1201: wakes `owes_time` immediately and transitions to Active.
    live.apply(&[Command::Fire {
        motion: 6001,
        input: 1201,
    }])
    .expect("trigger fires");
    assert!(Artboard::has_playing_motions(&live.root));
    assert_eq!(
        live.root
            .with_downcast::<Artboard, _>(Artboard::row_quiet_state),
        Some(QuietState::Busy)
    );

    let s_wake = player_step(&player, &mut board, &mut playback, 0.1);
    assert_eq!(names_of(&s_wake), vec!["entered.active"]);
    assert!(s_wake.keep_going && !s_wake.settled);

    // Active finishes and settles back to Quiet.
    let mut settled_again = false;
    for _ in 0..5 {
        let out = player_step(&player, &mut board, &mut playback, 0.15);
        if out.settled && !out.keep_going {
            settled_again = true;
            break;
        }
    }
    assert!(
        settled_again,
        "animator settles again after Active finishes"
    );
    assert!(!Artboard::has_playing_motions(&live.root));
    assert!((opacity(&live.loaded(6)) - 0.1).abs() < 1e-4);
}

/// Stage 4d: command motions played on a mounted `ArtboardComponentList` row
/// report `KeyFrameCallback`, `StateMachineFireEvent`, and `motion_ended`
/// through `PagePlayer` with the row's path, occurrence, and keyed row bytes.
#[test]
fn mounted_row_command_motion_ended_and_events_report_with_row_context() {
    use crate::ArtboardInstance;
    use crate::keyed_rows_fixture::{Cards, keyed_plans_fixture, page as keyed_page};
    use crate::page_player::{
        DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject, SceneWriter,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    let bytes = keyed_plans_fixture(Cards::Keyed);
    let live = Live::load(&bytes).expect("keyed plans fixture");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();
    let page_global_id =
        crate::host_semantics::source_artboard_global_id(&live.instance).expect("page global id");

    let row_key = b"row-motion".to_vec();
    let seen: Rc<RefCell<Vec<(Option<String>, Option<CommandId>, Vec<u8>)>>> =
        Rc::new(RefCell::new(Vec::new()));

    struct RowMotionDriver {
        mounted: bool,
        page_global_id: u32,
        row_key: Vec<u8>,
        seen: Rc<RefCell<Vec<(Option<String>, Option<CommandId>, Vec<u8>)>>>,
    }

    impl HostDriver for RowMotionDriver {
        fn drive(
            &mut self,
            round: DriverRound<'_>,
            scene: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            for report in round.reports {
                let key_bytes = report
                    .context
                    .as_ref()
                    .and_then(|c| c.rows().first())
                    .map(|r| r.key.to_vec())
                    .unwrap_or_default();
                let name = report
                    .name
                    .as_deref()
                    .map(|n| String::from_utf8_lossy(n).into_owned());
                self.seen
                    .borrow_mut()
                    .push((name, report.motion_ended, key_bytes));
            }
            if self.mounted {
                return Ok(());
            }
            self.mounted = true;
            let list = SceneObject::root(keyed_page::CARDS);
            scene
                .mount_row(&list, &self.row_key)
                .expect("mounts keyed row");
            let row_path = vec![crate::RuntimeGeometryHitPathSegment {
                artboard_global_id: self.page_global_id,
                local_id: keyed_page::CARDS,
            }];
            let row_keys = vec![crate::RuntimeListRowKey {
                artboard_global_id: self.page_global_id,
                host_local_id: keyed_page::CARDS,
                key: self.row_key.clone().into_boxed_slice(),
            }];
            let row_root = SceneObject::in_rows(row_path, row_keys, 0);
            // Create a box, two events, a one-shot linear animation with cue,
            // and an animator with StateMachineFireEvent inside the mounted row.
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
                    CommandValue::Text("row.cue".into()),
                ),
                part(201, "Event"),
                set(
                    201,
                    "Component",
                    "name",
                    CommandValue::Text("row.entered".into()),
                ),
                // Linear animation 300: 0.4s (24 frames @ 60fps), cue at frame 12 (0.2s)
                part(300, "LinearAnimation"),
                set(300, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
                set(
                    300,
                    "LinearAnimation",
                    "duration",
                    CommandValue::Unsigned(24),
                ),
                part(301, "KeyedObject"),
                set(301, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
                part(302, "KeyedProperty"),
                set(
                    302,
                    "KeyedProperty",
                    "propertyKey",
                    CommandValue::Unsigned(u32::from(OPACITY)),
                ),
                part(303, "KeyFrameDouble"),
                set(303, "KeyFrame", "frame", CommandValue::Unsigned(0)),
                set(303, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
                part(304, "KeyFrameDouble"),
                set(304, "KeyFrame", "frame", CommandValue::Unsigned(24)),
                set(304, "KeyFrameDouble", "value", CommandValue::Number(0.2)),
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
                set(307, "KeyFrame", "frame", CommandValue::Unsigned(12)),
                // Animator 400: Entry -> State(anim 310, 0.2s) firing "row.entered"
                part(310, "LinearAnimation"),
                set(310, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
                set(
                    310,
                    "LinearAnimation",
                    "duration",
                    CommandValue::Unsigned(12),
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
                play(
                    5001,
                    300,
                    &[Some(ObjectRef::Id(100)), Some(ObjectRef::Id(200))],
                ),
                play(5002, 400, &[]),
            ];
            scene
                .apply_commands(&row_root, &batch)
                .expect("row batch applies");
            Ok(())
        }
    }

    player
        .set_driver(Some(Box::new(RowMotionDriver {
            mounted: false,
            page_global_id,
            row_key: row_key.clone(),
            seen: Rc::clone(&seen),
        })))
        .expect("driver set");

    let mut step_events = Vec::new();
    let mut settled = false;
    for _ in 0..8 {
        let out = player_step(&player, &mut board, &mut playback, 0.15);
        for event in &out.events {
            let ctx = event.context.as_ref().expect("mounted row carries context");
            assert_eq!(ctx.path().len(), 1);
            assert_eq!(ctx.path()[0].local_id, keyed_page::CARDS);
            assert_eq!(ctx.rows().len(), 1);
            assert_eq!(ctx.rows()[0].key.as_ref(), row_key.as_slice());
            assert!(event.source_artboard_global_id.is_some());
            step_events.push((
                event
                    .name
                    .as_deref()
                    .map(|n| String::from_utf8_lossy(n).into_owned()),
                event.motion_ended,
            ));
        }
        if out.settled && !out.keep_going && step_events.iter().any(|(_, end)| *end == Some(5001)) {
            settled = true;
            break;
        }
    }
    assert!(settled, "mounted row motions settle cleanly");
    assert!(
        step_events.contains(&(Some("row.entered".into()), None)),
        "animator StateMachineFireEvent missing: {step_events:?}"
    );
    assert!(
        step_events.contains(&(Some("row.cue".into()), None)),
        "linear KeyFrameCallback cue missing: {step_events:?}"
    );
    assert!(
        step_events.contains(&(None, Some(5001))),
        "mounted row motion_ended missing: {step_events:?}"
    );
    // Driver also received all three reports tagged with `row_key`.
    let driver_seen = seen.borrow();
    assert!(driver_seen.contains(&(Some("row.entered".into()), None, row_key.clone())));
    assert!(driver_seen.contains(&(Some("row.cue".into()), None, row_key.clone())));
    assert!(driver_seen.contains(&(None, Some(5001), row_key)));
}

/// Stage 4d validation: `Part::Event` and `Part::FireEvent` enforce parentless
/// creation, fixed definitions, owner presence, and `Event` target typing.
#[test]
fn command_event_and_fire_event_refusals() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");

    // 1. Event with a parent -> DefinitionHasParent
    let err = live
        .apply(&[Command::Create {
            id: 100,
            kind: kind("Event"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        }])
        .expect_err("Event cannot have a parent");
    assert_eq!(err.problem, BatchProblem::DefinitionHasParent);

    // 2. StateMachineFireEvent with no state/transition owner -> NoOwner
    let err = live
        .apply(&[
            part(101, "StateMachine"),
            part(102, "StateMachineFireEvent"),
        ])
        .expect_err("FireEvent requires a state or transition owner");
    assert_eq!(
        err.problem,
        BatchProblem::NoOwner {
            kind: kind("StateMachineFireEvent")
        }
    );

    // 3. StateMachineFireEvent.eventId naming a LayoutComponent -> WrongKind
    let err = live
        .apply(&[
            part(103, "StateMachine"),
            part(104, "StateMachineLayer"),
            part(105, "EntryState"),
            part(106, "StateMachineFireEvent"),
            set(
                106,
                "StateMachineFireEvent",
                "eventId",
                CommandValue::Id(ObjectRef::Loaded(6)),
            ),
        ])
        .expect_err("eventId must name an Event");
    assert_eq!(
        err.problem,
        BatchProblem::WrongKind {
            property: key("StateMachineFireEvent", "eventId"),
            kind: kind("LayoutComponent"),
        }
    );

    // 4. Set on an Event created in an earlier batch -> DefinitionIsFixed
    live.apply(&[
        part(200, "Event"),
        set(200, "Component", "name", CommandValue::Text("fixed".into())),
    ])
    .expect("Event created");
    let err = live
        .apply(&[set(
            200,
            "Component",
            "name",
            CommandValue::Text("mutated".into()),
        )])
        .expect_err("existing Event is fixed");
    assert_eq!(
        err.problem,
        BatchProblem::DefinitionIsFixed(ObjectRef::Id(200))
    );
}

/// UNIV-8289 [P1]: zero-time frames (`dt == 0.0`) must never mark an active
/// command animator settled, and multiple events fired in one step resolve
/// their local indices cleanly via the O(N) lookup table.
#[test]
fn command_animator_survives_zero_time_frame_without_settling() {
    use crate::ArtboardInstance;
    use crate::mechanical_port::source::artboard::QuietState;
    use crate::page_player::{PagePlayer, Playback};

    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();

    // 30-frame (0.5s @ 60fps) animation with opacity 1.0 -> 0.0 and TWO cue
    // events at frame 15 (0.25s) to also cover the multi-event index map path.
    let commands = vec![
        part(900, "Event"),
        set(
            900,
            "Component",
            "name",
            CommandValue::Text("zero.cue.a".into()),
        ),
        part(901, "Event"),
        set(
            901,
            "Component",
            "name",
            CommandValue::Text("zero.cue.b".into()),
        ),
        part(1000, "LinearAnimation"),
        set(1000, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            1000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(30),
        ),
        part(1001, "KeyedObject"),
        set(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(1002, "KeyedProperty"),
        set(
            1002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(OPACITY)),
        ),
        part(1003, "KeyFrameDouble"),
        set(1003, "KeyFrame", "frame", CommandValue::Unsigned(0)),
        set(1003, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
        set(
            1003,
            "InterpolatingKeyFrame",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1004, "KeyFrameDouble"),
        set(1004, "KeyFrame", "frame", CommandValue::Unsigned(30)),
        set(1004, "KeyFrameDouble", "value", CommandValue::Number(0.0)),
        part(1005, "KeyedObject"),
        set(1005, "KeyedObject", "objectId", CommandValue::Unsigned(1)),
        part(1006, "KeyedProperty"),
        set(
            1006,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(key("Event", "trigger"))),
        ),
        part(1007, "KeyFrameCallback"),
        set(1007, "KeyFrame", "frame", CommandValue::Unsigned(15)),
        part(1008, "KeyedObject"),
        set(1008, "KeyedObject", "objectId", CommandValue::Unsigned(2)),
        part(1009, "KeyedProperty"),
        set(
            1009,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(key("Event", "trigger"))),
        ),
        part(1010, "KeyFrameCallback"),
        set(1010, "KeyFrame", "frame", CommandValue::Unsigned(15)),
        part(1200, "StateMachine"),
        part(1201, "StateMachineLayer"),
        part(1202, "EntryState"),
        part(1203, "StateTransition"),
        set(
            1203,
            "StateTransition",
            "stateToId",
            CommandValue::Unsigned(1),
        ),
        part(1204, "AnimationState"),
        set(
            1204,
            "AnimationState",
            "animationId",
            CommandValue::Id(ObjectRef::Id(1000)),
        ),
        play(
            6100,
            1200,
            &[
                Some(ObjectRef::Loaded(6)),
                Some(ObjectRef::Id(900)),
                Some(ObjectRef::Id(901)),
            ],
        ),
    ];
    live.apply(&commands).expect("animator plays");

    // Two consecutive zero-time frames (initial entry + subsequent zero-time
    // layout/settle tick) must keep the unfinished animator unsettled and
    // owing time.
    for tick in 0..2 {
        let out = player_step(&player, &mut board, &mut playback, 0.0);
        assert!(
            Artboard::has_playing_motions(&live.root),
            "zero-time tick {tick} must not settle active command animator"
        );
        assert_eq!(
            live.root
                .with_downcast::<Artboard, _>(Artboard::row_quiet_state),
            Some(QuietState::Busy),
            "zero-time tick {tick} must keep owes_time busy"
        );
        assert!(
            out.keep_going && !out.settled,
            "zero-time tick {tick} must keep_going and stay unsettled"
        );
    }

    // Subsequent positive-time frame advances past frame 15 and fires both cues
    // with distinct valid local indices.
    let s_mid = player_step(&player, &mut board, &mut playback, 0.30);
    let mid_events: Vec<(String, usize)> = s_mid
        .events
        .iter()
        .filter(|e| e.motion_ended.is_none())
        .map(|e| {
            (
                String::from_utf8_lossy(e.name.as_deref().unwrap_or_default()).into_owned(),
                e.event_local_index,
            )
        })
        .collect();
    assert_eq!(mid_events.len(), 2, "both cues fired: {mid_events:?}");
    assert_eq!(mid_events[0].0, "zero.cue.a");
    assert_eq!(mid_events[1].0, "zero.cue.b");
    assert_ne!(mid_events[0].1, usize::MAX);
    assert_ne!(mid_events[1].1, usize::MAX);
    assert_ne!(mid_events[0].1, mid_events[1].1);
    assert!(
        opacity(&live.loaded(6)) < 0.6,
        "opacity moved after zero-time frames: {}",
        opacity(&live.loaded(6))
    );
    assert!(s_mid.keep_going && !s_mid.settled);

    // Finish the 0.5s animation and verify it settles cleanly.
    let mut settled = false;
    for _ in 0..4 {
        let out = player_step(&player, &mut board, &mut playback, 0.25);
        if out.settled && !out.keep_going {
            settled = true;
            break;
        }
    }
    assert!(settled, "animator settles once positive time finishes it");
    assert!(!Artboard::has_playing_motions(&live.root));
    assert_eq!(
        live.root
            .with_downcast::<Artboard, _>(Artboard::row_quiet_state),
        Some(QuietState::Quiet)
    );
    assert!((opacity(&live.loaded(6)) - 0.0).abs() < 1e-4);
}

/// UNIV-8289 [P2]: `visit_live_artboards` must not drain queued completions or
/// command-motion events from a hosted `NestedArtboard` whose ancestor is
/// sleeping via `Command::Sleep` (even while an awake sibling host is active),
/// and must preserve and drain them once the ancestor wakes.
#[test]
fn sleeping_nested_host_preserves_motion_reports_until_wake() {
    use crate::ArtboardInstance;
    use crate::live_move_fixture::paint_header;
    use crate::page_player::{PagePlayer, Playback};
    use V::*;

    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    // Artboard 0 (outer, 200x200) with two sibling LayoutComponents:
    // - row_a (slot 3) -> nested_a (slot 6)
    // - row_b (slot 7) -> nested_b (slot 10)
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("outer")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    // row_a (slot 3)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("row_a")),
            ("parentId", U(0)),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(4)),
        ],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
    ); // 5
    obj(
        &mut b,
        "NestedArtboard",
        &[
            ("name", S("nested_a")),
            ("parentId", U(3)),
            ("artboardId", U(1)),
        ],
    ); // 6
    // row_b (slot 7)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("row_b")),
            ("parentId", U(0)),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(8)),
        ],
    ); // 7
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(7))]); // 8
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(7)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
    ); // 9
    obj(
        &mut b,
        "NestedArtboard",
        &[
            ("name", S("nested_b")),
            ("parentId", U(7)),
            ("artboardId", U(1)),
        ],
    ); // 10

    // Artboard 1 (inner, 100x100) with one LayoutComponent target (slot 3).
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("inner")),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("target")),
            ("parentId", U(0)),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(4)),
        ],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
    ); // 5

    let live = Live::load(&b).expect("two-host nested fixture");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();

    let nested_instance = |slot: usize| {
        live.loaded(slot)
            .with(|o| o.as_nested_artboard()?.artboard_instance_default())
            .flatten()
            .expect("mounted nested artboard")
    };
    let child_a = nested_instance(6);
    let child_b = nested_instance(10);

    let play_cue_motion = |motion_id: CommandId, cue_name: &str| {
        vec![
            part(900, "Event"),
            set(
                900,
                "Component",
                "name",
                CommandValue::Text(cue_name.into()),
            ),
            part(1000, "LinearAnimation"),
            set(1000, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
            set(
                1000,
                "LinearAnimation",
                "duration",
                CommandValue::Unsigned(12),
            ),
            part(1001, "KeyedObject"),
            set(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
            part(1002, "KeyedProperty"),
            set(
                1002,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(u32::from(OPACITY)),
            ),
            part(1003, "KeyFrameDouble"),
            set(1003, "KeyFrame", "frame", CommandValue::Unsigned(0)),
            set(1003, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
            part(1004, "KeyFrameDouble"),
            set(1004, "KeyFrame", "frame", CommandValue::Unsigned(12)),
            set(1004, "KeyFrameDouble", "value", CommandValue::Number(0.2)),
            part(1005, "KeyedObject"),
            set(1005, "KeyedObject", "objectId", CommandValue::Unsigned(1)),
            part(1006, "KeyedProperty"),
            set(
                1006,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(u32::from(key("Event", "trigger"))),
            ),
            part(1007, "KeyFrameCallback"),
            set(1007, "KeyFrame", "frame", CommandValue::Unsigned(6)),
            play(
                motion_id,
                1000,
                &[Some(ObjectRef::Loaded(3)), Some(ObjectRef::Id(900))],
            ),
        ]
    };

    child_a
        .apply_commands(&play_cue_motion(7101, "sleep.a"))
        .expect("child_a motion plays");
    child_b
        .apply_commands(&play_cue_motion(7102, "awake.b"))
        .expect("child_b motion plays");

    // Pre-queue a completion and a command-motion event on child_a, then put
    // its ancestor row_a (slot 3) to sleep while row_b stays awake.
    Artboard::advance_motions_handle(
        &child_a.core_handle(),
        0.25,
        crate::mechanical_port::source::advance_flags::AdvanceFlags::NEW_FRAME,
    );
    assert_eq!(Artboard::ended_motion_count(&child_a.core_handle()), 1);
    assert!(Artboard::has_command_motion_events_in_tree(
        &child_a.core_handle()
    ));

    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Loaded(3)],
        asleep: true,
    }])
    .expect("row_a sleeps");

    // Step outer board: awake sibling child_b finishes and drains BOTH its cue
    // event and completion, while sleeping child_a's queued reports are NOT
    // drained and do not block outer settlement.
    let s_asleep = player_step(&player, &mut board, &mut playback, 0.25);
    let asleep_cues: Vec<String> = s_asleep
        .events
        .iter()
        .filter(|e| e.motion_ended.is_none())
        .filter_map(|e| e.name.as_deref())
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect();
    let asleep_ended: Vec<CommandId> = s_asleep
        .events
        .iter()
        .filter_map(|e| e.motion_ended)
        .collect();
    assert_eq!(asleep_cues, vec!["awake.b"]);
    assert_eq!(asleep_ended, vec![7102]);
    assert!(
        s_asleep.settled,
        "sleeping host's queued reports must not keep outer board unsettled (settled={}, keep_going={})",
        s_asleep.settled, s_asleep.keep_going
    );
    // A subsequent idle step while row_a is still asleep stays completely quiet
    // and settled without draining child_a's preserved reports.
    let s_still_asleep = player_step(&player, &mut board, &mut playback, 0.016);
    assert!(s_still_asleep.events.is_empty());
    assert!(
        s_still_asleep.settled && !s_still_asleep.keep_going,
        "outer board stays quiet while sleeping host holds reports (settled={}, keep_going={})",
        s_still_asleep.settled,
        s_still_asleep.keep_going
    );
    assert_eq!(
        Artboard::ended_motion_count(&child_a.core_handle()),
        1,
        "sleeping child_a completion must remain preserved"
    );
    assert!(
        Artboard::has_command_motion_events_in_tree(&child_a.core_handle()),
        "sleeping child_a command motion event must remain preserved"
    );

    // Wake row_a: preserved reports from child_a now drain with slot 6 path.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Loaded(3)],
        asleep: false,
    }])
    .expect("row_a wakes");
    let s_awake = player_step(&player, &mut board, &mut playback, 0.0);
    let awake_cues: Vec<(String, usize)> = s_awake
        .events
        .iter()
        .filter(|e| e.motion_ended.is_none())
        .map(|e| {
            (
                String::from_utf8_lossy(e.name.as_deref().unwrap_or_default()).into_owned(),
                e.context.as_ref().expect("nested context").path()[0].local_id,
            )
        })
        .collect();
    let awake_ended: Vec<(CommandId, usize)> = s_awake
        .events
        .iter()
        .filter_map(|e| {
            Some((
                e.motion_ended?,
                e.context.as_ref().expect("nested context").path()[0].local_id,
            ))
        })
        .collect();
    assert_eq!(awake_cues, vec![("sleep.a".to_owned(), 6)]);
    assert_eq!(awake_ended, vec![(7101, 6)]);
    assert_eq!(Artboard::ended_motion_count(&child_a.core_handle()), 0);
    assert!(!Artboard::has_command_motion_events_in_tree(
        &child_a.core_handle()
    ));
    let s_after_wake = player_step(&player, &mut board, &mut playback, 0.016);
    assert!(s_after_wake.events.is_empty());
    assert!(
        s_after_wake.settled && !s_after_wake.keep_going,
        "outer board settles once woken reports drain (settled={}, keep_going={})",
        s_after_wake.settled,
        s_after_wake.keep_going
    );
}

/// UNIV-8289 [P2]: a mounted keyed row whose row key alone exceeds
/// `MAX_PLAYER_STEP_RESULT_BYTES` cannot fit even an empty step budget. Its
/// un-deliverable completion must be drained without deadlocking settlement
/// or starving a subsequent normal sibling row's completion.
#[test]
fn oversized_mounted_row_completion_does_not_deadlock_or_starve_sibling() {
    use crate::ArtboardInstance;
    use crate::keyed_rows_fixture::{Cards, keyed_plans_fixture, page as keyed_page};
    use crate::page_player::{
        DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject, SceneWriter,
    };

    let bytes = keyed_plans_fixture(Cards::Keyed);
    let live = Live::load(&bytes).expect("keyed plans fixture");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();
    let page_global_id =
        crate::host_semantics::source_artboard_global_id(&live.instance).expect("page global id");

    let huge_key = vec![b'k'; 8 * 1024 * 1024 + 64];
    let normal_key = b"ok-sibling".to_vec();

    struct TwoRowDriver {
        mounted: bool,
        page_global_id: u32,
        huge_key: Vec<u8>,
        normal_key: Vec<u8>,
    }

    impl HostDriver for TwoRowDriver {
        fn drive(
            &mut self,
            _round: DriverRound<'_>,
            scene: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            if self.mounted {
                return Ok(());
            }
            self.mounted = true;
            let list = SceneObject::root(keyed_page::CARDS);
            scene
                .mount_row(&list, &self.huge_key)
                .expect("mounts huge row");
            scene
                .mount_row(&list, &self.normal_key)
                .expect("mounts normal row");

            let start_motion = |scene: &mut SceneWriter<'_>, key: &[u8], motion_id: CommandId| {
                let row_path = vec![crate::RuntimeGeometryHitPathSegment {
                    artboard_global_id: self.page_global_id,
                    local_id: keyed_page::CARDS,
                }];
                let row_keys = vec![crate::RuntimeListRowKey {
                    artboard_global_id: self.page_global_id,
                    host_local_id: keyed_page::CARDS,
                    key: key.to_vec().into_boxed_slice(),
                }];
                let row_root = SceneObject::in_rows(row_path, row_keys, 0);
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
                    part(300, "LinearAnimation"),
                    set(300, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
                    set(
                        300,
                        "LinearAnimation",
                        "duration",
                        CommandValue::Unsigned(6),
                    ),
                    part(301, "KeyedObject"),
                    set(301, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
                    part(302, "KeyedProperty"),
                    set(
                        302,
                        "KeyedProperty",
                        "propertyKey",
                        CommandValue::Unsigned(u32::from(OPACITY)),
                    ),
                    part(303, "KeyFrameDouble"),
                    set(303, "KeyFrame", "frame", CommandValue::Unsigned(0)),
                    set(303, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
                    part(304, "KeyFrameDouble"),
                    set(304, "KeyFrame", "frame", CommandValue::Unsigned(6)),
                    set(304, "KeyFrameDouble", "value", CommandValue::Number(0.5)),
                    play(motion_id, 300, &[Some(ObjectRef::Id(100))]),
                ];
                scene
                    .apply_commands(&row_root, &batch)
                    .expect("row batch applies");
            };
            start_motion(scene, &self.huge_key, 7201);
            start_motion(scene, &self.normal_key, 7202);
            Ok(())
        }
    }

    player
        .set_driver(Some(Box::new(TwoRowDriver {
            mounted: false,
            page_global_id,
            huge_key,
            normal_key: normal_key.clone(),
        })))
        .expect("driver set");

    // Step 1 mounts both rows and starts both 0.1s motions.
    let _s1 = player_step(&player, &mut board, &mut playback, 0.0);
    // Step 2 advances past 0.1s: huge row's un-deliverable completion is
    // discarded while normal sibling row's completion is still delivered.
    let s2 = player_step(&player, &mut board, &mut playback, 0.20);
    let delivered: Vec<(CommandId, Vec<u8>)> = s2
        .events
        .iter()
        .filter_map(|e| {
            Some((
                e.motion_ended?,
                e.context.as_ref()?.rows().first()?.key.to_vec(),
            ))
        })
        .collect();
    assert_eq!(delivered, vec![(7202, normal_key)]);
    assert!(
        !Artboard::has_ended_motions_in_tree(&live.root),
        "oversized completion must not remain stuck in ended queue"
    );
    // One more step delivers the carried sibling report to the driver and
    // settles the page completely.
    let s3 = player_step(&player, &mut board, &mut playback, 0.0);
    assert!(
        s3.settled && !s3.keep_going,
        "page must settle cleanly after oversized completion is discarded"
    );
}

/// UNIV-8289: a genuinely idle command animator (for example, an `EntryState`
/// with no outgoing transitions) must settle immediately on a `0.0`-second
/// advance instead of keeping `owes_time` true indefinitely.
#[test]
fn idle_entry_state_only_animator_settles_at_zero_dt() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    live.apply(&[
        part(400, "StateMachine"),
        part(401, "StateMachineLayer"),
        part(402, "EntryState"),
        play(5001, 400, &[]),
    ])
    .expect("idle EntryState-only animator plays");
    assert!(
        live.root
            .artboard_dirty_handle()
            .is_some_and(|dirty| dirty.owes_time()),
        "newly played animator owes its initial frame"
    );
    live.instance.advance_default(0.0);
    assert!(
        !live
            .root
            .artboard_dirty_handle()
            .is_some_and(|dirty| dirty.owes_time()),
        "idle EntryState-only animator settles immediately at dt == 0.0"
    );
}

/// UNIV-8289: `AnimationStateInstance::has_remaining_motion` must respect
/// `AnimationState::speed` (reverse one-shot starts active at `dt == 0.0`,
/// settles once it reaches start; zero-speed settles immediately at `dt == 0.0`).
#[test]
fn reverse_and_zero_speed_animation_states_settle_correctly_at_zero_dt() {
    // 1. Reverse-playing one-shot (`speed = -1.0`, duration = 12 frames = 0.2s).
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    live.apply(&[
        part(300, "LinearAnimation"),
        set(300, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            300,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(12),
        ),
        part(301, "KeyedObject"),
        set(301, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(302, "KeyedProperty"),
        set(
            302,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(OPACITY)),
        ),
        part(303, "KeyFrameDouble"),
        set(303, "KeyFrame", "frame", CommandValue::Unsigned(0)),
        set(303, "KeyFrameDouble", "value", CommandValue::Number(0.2)),
        part(304, "KeyFrameDouble"),
        set(304, "KeyFrame", "frame", CommandValue::Unsigned(12)),
        set(304, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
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
            CommandValue::Id(ObjectRef::Id(300)),
        ),
        set(404, "AnimationState", "speed", CommandValue::Number(-1.0)),
        play(5001, 400, &[Some(ObjectRef::Loaded(6))]),
    ])
    .expect("reverse animator plays");

    // Step 0 (dt == 0.0): transitions into reverse AnimationState at time = duration -> stays active!
    live.instance.advance_default(0.0);
    assert!(
        live.root
            .artboard_dirty_handle()
            .is_some_and(|dirty| dirty.owes_time()),
        "reverse one-shot at duration must stay active across dt == 0.0"
    );
    // Repeated dt == 0.0 step must also keep owing time until positive time finishes it.
    live.instance.advance_default(0.0);
    assert!(
        live.root
            .artboard_dirty_handle()
            .is_some_and(|dirty| dirty.owes_time()),
        "reverse one-shot must still owe time on second dt == 0.0 step"
    );

    // Advance past 0.2s so reverse one-shot reaches start (0.0) and finishes.
    live.instance.advance_default(0.25);
    assert!(
        !live
            .root
            .artboard_dirty_handle()
            .is_some_and(|dirty| dirty.owes_time()),
        "finished reverse one-shot settles after reaching start"
    );
    // Subsequent dt == 0.0 step stays settled.
    live.instance.advance_default(0.0);
    assert!(
        !live
            .root
            .artboard_dirty_handle()
            .is_some_and(|dirty| dirty.owes_time()),
        "finished reverse one-shot stays settled at dt == 0.0"
    );

    // 2. Zero-speed AnimationState settles immediately on dt == 0.0 after entering.
    let zero = Live::load(&fixtures::flex_row()).expect("flex row");
    zero.apply(&[
        part(300, "LinearAnimation"),
        set(300, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            300,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(12),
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
            CommandValue::Id(ObjectRef::Id(300)),
        ),
        set(404, "AnimationState", "speed", CommandValue::Number(0.0)),
        play(5001, 400, &[]),
    ])
    .expect("zero-speed animator plays");
    // First dt == 0.0 transitions from EntryState -> AnimationState (active = true).
    zero.instance.advance_default(0.0);
    // Next dt == 0.0 is now in speed == 0.0 state with no transition -> settles immediately!
    zero.instance.advance_default(0.0);
    assert!(
        !zero
            .root
            .artboard_dirty_handle()
            .is_some_and(|dirty| dirty.owes_time()),
        "zero-speed AnimationState settles at dt == 0.0"
    );
}
