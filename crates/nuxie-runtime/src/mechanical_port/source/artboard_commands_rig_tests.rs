//! Our layer (UNIV-7604, UNIV-7400): a rig built by command draws as the
//! same rig loaded from a file the HTML compiler made. Each file under
//! `fixtures/rig/` was published from the HTML beside it
//! (`fixtures/rig/README.md`). The rigged drawing (the `<svg>`'s box with
//! everything under it) is taken out of the file to make a prelude, then
//! created on an instance of the prelude by one batch, as the machine will
//! create a rigged drawing; the result must equal the file loaded whole,
//! and stay equal after `Set`s of bone and target rotations.
//!
//! What `artboard_commands_tests.rs` covers is not repeated here: the
//! straight and cubic weights, the skin and tendon, and the IK chain of its
//! `skinned_path` and `skinned_scene`, with their set-equivalence loop and
//! the values set only on a new object.
use super::artboard_commands_tests::{
    Field, Live, Record, Snapshot, Translation, first_difference, key, read_riv,
};
use super::*;
use crate::mechanical_port::source::generated::component_base::ComponentBase;

const BONES: &[u8] = include_bytes!("../../../../../fixtures/rig/bones.riv");
const SKIN: &[u8] = include_bytes!("../../../../../fixtures/rig/skin.riv");
const CONSTRAINTS: &[u8] = include_bytes!("../../../../../fixtures/rig/constraints.riv");

/// The six constraint kinds other than IK, each of which the constraints
/// file has on a bone.
const CONSTRAINT_KINDS: [&str; 6] = [
    "DistanceConstraint",
    "RotationConstraint",
    "TranslationConstraint",
    "ScaleConstraint",
    "TransformConstraint",
    "FollowPathConstraint",
];

/// A compiled file and its rigged drawing, made ready to build by command.
struct Rig {
    name: &'static str,
    file: &'static [u8],
    translation: Translation,
    /// The rigged drawing's box, by table index.
    element: usize,
    /// Every record within the drawing, by table index.
    within: Vec<bool>,
}

fn is_component(record: &Record) -> bool {
    crate::make_core(record.kind.into()).is_some_and(|object| object.as_component().is_some())
}

/// Read `bytes`, whose first artboard holds one rigged drawing. Its table is
/// the artboard's components (records of other kinds, such as a data bind,
/// take no slot). The drawing is the smallest layout box holding every bone.
/// The prelude is the file without the drawing's records, with every slot
/// a remaining record names moved down to match; every other record (view
/// models before the artboard, data binds, the artboards and state
/// machines after it) is written as it is.
fn rig(name: &'static str, file: &'static [u8]) -> Rig {
    let riv = read_riv(file).unwrap_or_else(|error| panic!("{name}: {error}"));
    let start = riv
        .records
        .iter()
        .position(|record| record.kind == ArtboardBase::TYPE_KEY)
        .unwrap_or_else(|| panic!("{name}: no artboard"));
    let end = riv.records[start + 1..]
        .iter()
        .position(|record| record.kind == ArtboardBase::TYPE_KEY)
        .map_or(riv.records.len(), |at| start + 1 + at);
    let slots: Vec<usize> = (start..end)
        .filter(|at| is_component(&riv.records[*at]))
        .collect();
    let table: Vec<Record> = slots.iter().map(|at| riv.records[*at].clone()).collect();
    let parents: Vec<usize> = table
        .iter()
        .map(|record| record.parent() as usize)
        .collect();
    let mut translation = Translation {
        prelude: Vec::new(),
        table,
        in_prelude: Vec::new(),
        parents,
        elements: Vec::new(),
        animations: Vec::new(),
        head: Vec::new(),
        tail: Vec::new(),
    };
    let bones: Vec<usize> = (1..translation.table.len())
        .filter(|at| translation.table[*at].is_a("Bone"))
        .collect();
    assert!(!bones.is_empty(), "{name}: no bones");
    let element = (1..translation.table.len())
        .filter(|at| translation.table[*at].is_a("LayoutComponent"))
        .map(|at| (at, translation.within(at)))
        .filter(|(_, within)| bones.iter().all(|bone| within[*bone]))
        .min_by_key(|(_, within)| within.iter().filter(|inside| **inside).count())
        .map(|(at, _)| at)
        .unwrap_or_else(|| panic!("{name}: no box holds every bone"));
    let within = translation.within(element);
    let mut next = 0;
    translation.in_prelude = within
        .iter()
        .map(|inside| {
            (!inside).then(|| {
                next += 1;
                next - 1
            })
        })
        .collect();
    let mut prelude = riv.header.clone();
    for record in &riv.records[..start] {
        record.write(&mut prelude, |_, value| value);
    }
    let mut slot = None;
    for at in start..end {
        let record = &riv.records[at];
        if !is_component(record) {
            // A record of another kind belongs to the component before it.
            let owner: usize = slot.expect("the artboard comes first");
            assert!(
                !within[owner],
                "{name}: a {} belongs to the drawing",
                record.name()
            );
            record.write(&mut prelude, |_, value| value);
            continue;
        }
        let index = slots.binary_search(&at).expect("a slot");
        slot = Some(index);
        if within[index] {
            continue;
        }
        let names = |key: u16| {
            key == ComponentBase::PARENT_ID_PROPERTY_KEY
                || super::artboard_commands::is_table_id(record.kind, key)
        };
        let in_prelude = &translation.in_prelude;
        record.write(&mut prelude, |key, value| {
            if names(key) && (value as usize) < in_prelude.len() {
                u64::from(in_prelude[value as usize].unwrap_or_else(|| {
                    panic!("{name}: a {} outside names the drawing", record.name())
                }))
            } else {
                value
            }
        });
    }
    for record in &riv.records[end..] {
        record.write(&mut prelude, |_, value| value);
    }
    translation.prelude = prelude;
    Rig {
        name,
        file,
        translation,
        element,
        within,
    }
}

fn rigs() -> Vec<Rig> {
    vec![
        rig("bones", BONES),
        rig("skin", SKIN),
        rig("constraints", CONSTRAINTS),
    ]
}

impl Rig {
    /// The prelude with the drawing created by one batch, in the file's
    /// order: each record takes its table index as its id.
    fn built(&self) -> Live {
        let live = Live::load(&self.translation.prelude)
            .unwrap_or_else(|| panic!("{}: the prelude does not load", self.name));
        let none = vec![false; self.translation.table.len()];
        let commands = self
            .translation
            .commands(&mut live.ids(), &self.within, &none)
            .unwrap_or_else(|error| panic!("{}: {error:?}", self.name));
        live.apply(&commands)
            .unwrap_or_else(|error| panic!("{}: batch refused: {error}", self.name));
        live
    }

    fn loaded(&self) -> Live {
        Live::load(self.file).unwrap_or_else(|| panic!("{}: does not load", self.name))
    }

    /// The table indices within the drawing of the records of `kind` (or a
    /// kind derived from it) named `named`.
    fn named(&self, kind: &str, named: &str) -> Vec<usize> {
        let name_key = key("Component", "name");
        (1..self.translation.table.len())
            .filter(|at| self.within[*at])
            .filter(|at| {
                let record = &self.translation.table[*at];
                record.is_a(kind)
                    && record.props.iter().any(|(property, field)| {
                        *property == name_key
                            && matches!(field, Field::Bytes(bytes) if bytes == named.as_bytes())
                    })
            })
            .collect()
    }

    fn rotation(&self, at: usize) -> f32 {
        let rotation = key("TransformComponent", "rotation");
        self.translation.table[at]
            .props
            .iter()
            .find_map(|(property, field)| match field {
                Field::Double(value) if *property == rotation => Some(*value),
                _ => None,
            })
            .unwrap_or(0.0)
    }

    /// The kinds of the records within the drawing.
    fn kinds(&self) -> Vec<String> {
        (0..self.translation.table.len())
            .filter(|at| self.within[*at])
            .map(|at| self.translation.table[at].name())
            .collect()
    }
}

/// Each rigged drawing, created by one batch on its prelude, equals the
/// file the HTML compiler made, loaded whole: tree, draw list, dependency
/// order, dependents, layout frames and the recorded frame, at time zero
/// and 0.1 s later.
#[test]
fn a_rig_built_by_command_equals_the_compiled_file() {
    for rig in rigs() {
        assert_ne!(rig.element, 0, "{}", rig.name);
        let reference = rig.loaded().snapshots();
        let built = rig.built().snapshots();
        assert_eq!(
            first_difference(&reference, &built),
            None,
            "{}: built by command",
            rig.name
        );
    }
}

/// What each compiled file is relied on to hold within its drawing, so a
/// change of the compiler that drops a piece fails here and not silently.
#[test]
fn each_compiled_rig_holds_what_it_is_for() {
    let rigs = rigs();
    let count = |rig: &Rig, kind: &str| rig.kinds().iter().filter(|name| *name == kind).count();
    // Bones: four held parts and their pieces, each under a copy of its
    // bone's chain, and the rig's own chain.
    let bones = &rigs[0];
    assert_eq!(bones.named("Bone", "elbow").len(), 2, "elbow and one copy");
    assert_eq!(bones.named("Bone", "shoulder").len(), 3);
    assert!(bones.named("Bone", "spine").len() >= 5);
    assert!(count(bones, "Skin") == 0 && count(bones, "Weight") == 0);
    // Skin: a path bent by solved cubic weights over two tendons.
    let skin = &rigs[1];
    assert_eq!(count(skin, "Skin"), 1);
    assert_eq!(count(skin, "Tendon"), 2);
    assert_eq!(count(skin, "CubicWeight"), 5);
    // Constraints: each of the six other than IK, on its bone and on that
    // bone's copy above the part it holds.
    let constraints = &rigs[2];
    for kind in CONSTRAINT_KINDS {
        assert_eq!(count(constraints, kind), 2, "{kind}");
    }
    assert_eq!(count(constraints, "IKConstraint"), 0);
}

/// One pose: each named bone turned by its amount from rest, on every copy
/// of it.
type Pose = &'static [(&'static str, f32)];

/// The sets of a pose on `rig`'s bones: table index and the rotation it is
/// given.
fn pose_sets(rig: &Rig, pose: Pose) -> Vec<(usize, f32)> {
    let mut sets = Vec::new();
    for (name, turn) in pose {
        let found = rig.named("Bone", name);
        assert!(!found.is_empty(), "{}: {name}", rig.name);
        sets.extend(found.into_iter().map(|at| (at, rig.rotation(at) + turn)));
    }
    sets
}

/// What the constraints of `kind` in the drawing follow, as drawn: each
/// constraint's `targetId` when it is a shape or a box (a transform in
/// local space follows the target's box), or the shape it is under when the
/// target is a point the compiler put in a shape.
fn targets_of(rig: &Rig, kind: &str) -> Vec<usize> {
    let target = key("TargetedConstraint", "targetId");
    let table = &rig.translation.table;
    let mut found: Vec<usize> = (1..table.len())
        .filter(|at| rig.within[*at] && table[*at].name() == kind)
        .filter_map(|at| table[at].uint(target))
        .map(|at| {
            let mut at = at as usize;
            while !table[at].is_a("Shape") && !table[at].is_a("LayoutComponent") {
                assert_ne!(at, 0, "{}: {kind} follows no shape", rig.name);
                at = rig.translation.parents[at];
            }
            at
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// After one frame, `sets` (table index, rotation) are given three ways and
/// must draw alike:
///
/// - F: the file, by a batch naming each loaded object;
/// - C: the drawing built by command, by a batch naming each by its id;
/// - D: the file, each rotation written by its setter with no batch, as an
///   animation writes it; nothing is rebuilt.
///
/// D is the reference for F, so no comparison rests on the rebuild a batch
/// of sets does today (UNIV-7695 takes it away). Each is also checked
/// against the file at rest: a pose that `shows` draws differently, so the
/// pose is seen; one that does not draws the same, as where a constraint
/// at full strength sets the bone's turn itself.
fn rotations_draw_alike(rig: &Rig, label: &str, sets: &[(usize, f32)], shows: bool) {
    let rotation = key("TransformComponent", "rotation");
    assert!(
        sets.iter().all(|(at, _)| rig.within[*at]),
        "{} {label}: every object set is in the drawing",
        rig.name
    );
    let file = rig.loaded();
    file.frame(0.0);
    let batch: Vec<Command> = sets
        .iter()
        .map(|(at, value)| Command::Set {
            object: ObjectRef::Loaded(*at as u32),
            property: rotation,
            value: CommandValue::Number(*value),
        })
        .collect();
    file.apply(&batch)
        .unwrap_or_else(|error| panic!("{} {label}: file batch refused: {error}", rig.name));
    let built = rig.built();
    built.frame(0.0);
    let batch: Vec<Command> = sets
        .iter()
        .map(|(at, value)| Command::Set {
            object: ObjectRef::Id(*at as CommandId),
            property: rotation,
            value: CommandValue::Number(*value),
        })
        .collect();
    built
        .apply(&batch)
        .unwrap_or_else(|error| panic!("{} {label}: built batch refused: {error}", rig.name));
    let direct = rig.loaded();
    direct.frame(0.0);
    for (at, value) in sets {
        assert!(
            CoreRegistry::set_double_handle(&direct.loaded(*at), i32::from(rotation), *value),
            "{} {label}: slot {at} takes a rotation",
            rig.name
        );
    }
    let rest = rig.loaded();
    rest.frame(0.0);
    let rest: [Snapshot; 2] = rest.snapshots();
    let direct = direct.snapshots();
    assert_eq!(
        first_difference(&rest, &direct).is_some(),
        shows,
        "{} {label}: the pose draws differently from rest",
        rig.name
    );
    assert_eq!(
        first_difference(&direct, &file.snapshots()),
        None,
        "{} {label}: the file's batch of sets against its setters",
        rig.name
    );
    assert_eq!(
        first_difference(&direct, &built.snapshots()),
        None,
        "{} {label}: built by command, then set, against the file's setters",
        rig.name
    );
}

/// Bones holding parts through copies of their chains: each bone turned
/// alone, on every copy, and all of them at once.
#[test]
fn held_parts_turn_alike_built_or_loaded() {
    let rig = rig("bones", BONES);
    let poses: &[(&str, Pose)] = &[
        ("spine", &[("spine", 0.3)]),
        ("neck", &[("neck", -0.5)]),
        ("shoulder", &[("shoulder", -0.6)]),
        ("elbow", &[("elbow", 0.7)]),
        (
            "all",
            &[
                ("spine", -0.2),
                ("neck", 0.4),
                ("shoulder", -0.5),
                ("elbow", 0.6),
            ],
        ),
    ];
    for (label, pose) in poses {
        rotations_draw_alike(&rig, label, &pose_sets(&rig, pose), true);
    }
}

/// A path bent by solved weights over two bones: each bone turned alone and
/// all at once.
#[test]
fn a_skinned_path_bends_alike_built_or_loaded() {
    let rig = rig("skin", SKIN);
    let poses: &[(&str, Pose)] = &[
        ("spine", &[("spine", 0.3)]),
        ("shoulder", &[("shoulder", -0.6)]),
        ("elbow", &[("elbow", 0.7)]),
        (
            "all",
            &[("spine", -0.2), ("shoulder", -0.5), ("elbow", 0.6)],
        ),
    ];
    for (label, pose) in poses {
        rotations_draw_alike(&rig, label, &pose_sets(&rig, pose), true);
    }
}

/// The six constraints other than IK: each constrained bone turned, the
/// base all hang from turned, and what each constraint follows turned.
#[test]
fn constraints_follow_alike_built_or_loaded() {
    let rig = rig("constraints", CONSTRAINTS);
    // A transform constraint puts its bone onto its target, turned as the
    // target is: the bone's own turn does not show under it.
    let bones: &[(&str, Pose, bool)] = &[
        ("base", &[("base", 0.2)], true),
        ("distance", &[("distance", 0.5)], true),
        ("rotation", &[("rotation", 0.5)], true),
        ("translation", &[("translation", 0.5)], true),
        ("scale", &[("scale", 0.5)], true),
        ("transform", &[("transform", 0.5)], false),
        ("follow", &[("follow", 0.5)], true),
    ];
    for (label, pose, shows) in bones {
        rotations_draw_alike(&rig, label, &pose_sets(&rig, pose), *shows);
    }
    for kind in CONSTRAINT_KINDS {
        let targets = targets_of(&rig, kind);
        assert_eq!(targets.len(), 1, "{kind}");
        let sets: Vec<(usize, f32)> = targets
            .into_iter()
            .map(|at| (at, rig.rotation(at) + 0.6))
            .collect();
        rotations_draw_alike(&rig, &format!("{kind}'s target"), &sets, true);
    }
}
