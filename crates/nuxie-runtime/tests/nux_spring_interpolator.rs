//! SpringInterpolator (Nuxie type 60004) read from a file and played on a
//! key: the duration form fills its gap and lands on the next key, and the
//! physics form plays in real time from its key and holds the next key's
//! value once it rests. These are local regressions for a Nuxie record, not
//! upstream-authored cases.
use nuxie_binary::{
    FixtureProperty, FixtureRecord, FixtureValue, RuntimeFile, encode_runtime_file,
};
use nuxie_render_api::{PersistentFactory, RecordingFactory};
use nuxie_runtime::source::generated::node_base::NodeBase;
use nuxie_runtime::spring_interpolator::{
    BOUNCE_PROPERTY_KEY, DAMPING_PROPERTY_KEY, MASS_PROPERTY_KEY, STIFFNESS_PROPERTY_KEY,
    duration_ease, physics_progress, rest_time,
};
use nuxie_runtime::{ArtboardInstance, File, RuntimeFactoryHandle, RuntimeFileHandle};

const FPS: u32 = 60;
/// The key's gap: two seconds.
const GAP_FRAMES: u32 = 120;
const GAP: f32 = 2.0;
const TRAVEL: f32 = 100.0;
// Artboard-local ids: the artboard 0, the keyed node 1, the curve 2.
const NODE: usize = 1;
const CURVE: usize = 2;

fn property(owner: &str, name: &str, value: FixtureValue) -> FixtureProperty {
    let definition = nuxie_schema::definition_by_name(owner).unwrap();
    let property = std::iter::once(definition.name)
        .chain(definition.ancestors.iter().copied())
        .filter_map(nuxie_schema::definition_by_name)
        .flat_map(|owner| owner.properties)
        .find(|property| property.name == name)
        .unwrap_or_else(|| panic!("{owner}.{name}"));
    FixtureProperty {
        key: property.key.int,
        value,
    }
}

fn record(owner: &str, properties: Vec<FixtureProperty>) -> FixtureRecord {
    FixtureRecord {
        type_key: nuxie_schema::definition_by_name(owner)
            .unwrap()
            .type_key
            .int,
        properties,
    }
}

fn key(frame: u32, value: f32) -> FixtureRecord {
    record(
        "KeyFrameDouble",
        vec![
            property("KeyFrameDouble", "frame", FixtureValue::Uint(frame.into())),
            property("KeyFrameDouble", "value", FixtureValue::Double(value)),
            property("KeyFrameDouble", "interpolationType", FixtureValue::Uint(2)),
            property(
                "KeyFrameDouble",
                "interpolatorId",
                FixtureValue::Uint(CURVE as u64),
            ),
        ],
    )
}

/// A node whose y moves from 0 to TRAVEL over GAP seconds under a
/// SpringInterpolator with `curve`'s properties, written by their schema
/// names.
fn import(curve: &[(&str, f32)]) -> (PersistentFactory<RecordingFactory>, RuntimeFileHandle) {
    let records = vec![
        record("Backboard", vec![]),
        record(
            "Artboard",
            vec![
                property("LayoutComponent", "width", FixtureValue::Double(100.0)),
                property("LayoutComponent", "height", FixtureValue::Double(100.0)),
            ],
        ),
        record(
            "Node",
            vec![property("Node", "parentId", FixtureValue::Uint(0))],
        ),
        record(
            "SpringInterpolator",
            curve
                .iter()
                .map(|&(name, value)| {
                    property("SpringInterpolator", name, FixtureValue::Double(value))
                })
                .collect(),
        ),
        record(
            "LinearAnimation",
            vec![
                property("LinearAnimation", "fps", FixtureValue::Uint(FPS.into())),
                property(
                    "LinearAnimation",
                    "duration",
                    FixtureValue::Uint(GAP_FRAMES.into()),
                ),
            ],
        ),
        record(
            "KeyedObject",
            vec![property(
                "KeyedObject",
                "objectId",
                FixtureValue::Uint(NODE as u64),
            )],
        ),
        record(
            "KeyedProperty",
            vec![property(
                "KeyedProperty",
                "propertyKey",
                FixtureValue::Uint(NodeBase::Y_PROPERTY_KEY.into()),
            )],
        ),
        key(0, 0.0),
        key(GAP_FRAMES, TRAVEL),
    ];
    let bytes = encode_runtime_file(&RuntimeFile::from_fixture_records(records).unwrap()).unwrap();
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .expect("a file with a SpringInterpolator imports");
    (factory, file)
}

/// The node's y at each of `times`, playing the timeline.
fn play(file: &RuntimeFileHandle, times: &[f32]) -> Vec<f32> {
    let mut artboard = ArtboardInstance::from_native(file.clone(), 0).unwrap();
    let mut animation = artboard.linear_animation_instance(0).unwrap();
    times
        .iter()
        .map(|&time| {
            artboard
                .apply_linear_animation_instance_at(&mut animation, time, 1.0)
                .unwrap();
            artboard
                .double_property(NODE, NodeBase::Y_PROPERTY_KEY)
                .unwrap()
        })
        .collect()
}

fn curve_property(file: &RuntimeFileHandle, key: u16) -> f32 {
    ArtboardInstance::from_native(file.clone(), 0)
        .unwrap()
        .double_property(CURVE, key)
        .unwrap()
}

#[test]
fn the_record_round_trips_through_import() {
    let (_factory, file) = import(&[
        ("bounce", 0.25),
        ("stiffness", 170.0),
        ("damping", 26.0),
        ("mass", 2.0),
    ]);
    assert_eq!(curve_property(&file, BOUNCE_PROPERTY_KEY), 0.25);
    assert_eq!(curve_property(&file, STIFFNESS_PROPERTY_KEY), 170.0);
    assert_eq!(curve_property(&file, DAMPING_PROPERTY_KEY), 26.0);
    assert_eq!(curve_property(&file, MASS_PROPERTY_KEY), 2.0);

    // A record that writes nothing has the defaults: the duration form at
    // no bounce, with the physics form's damping and mass waiting.
    let (_factory, file) = import(&[]);
    assert_eq!(curve_property(&file, BOUNCE_PROPERTY_KEY), 0.0);
    assert_eq!(curve_property(&file, STIFFNESS_PROPERTY_KEY), 0.0);
    assert_eq!(curve_property(&file, DAMPING_PROPERTY_KEY), 10.0);
    assert_eq!(curve_property(&file, MASS_PROPERTY_KEY), 1.0);
}

#[test]
fn the_duration_form_fills_its_gap_on_a_key() {
    let times = [0.0, 0.2, 0.5, 1.0, 1.5, 1.9, GAP];
    for bounce in [0.0_f32, 0.4] {
        let (_factory, file) = import(&[("bounce", bounce)]);
        let played = play(&file, &times);
        for (&time, &y) in times.iter().zip(&played) {
            let expected = TRAVEL * duration_ease(bounce, time / GAP);
            assert!(
                (y - expected).abs() < 1e-3,
                "bounce {bounce} at {time}: {y} {expected}"
            );
        }
        assert_eq!(*played.last().unwrap(), TRAVEL);
        if bounce == 0.0 {
            // Short of its key until the gap's end: it fills the whole gap.
            assert!(played[5] < TRAVEL, "{}", played[5]);
        }
    }
}

#[test]
fn the_physics_form_plays_in_real_time_and_holds_at_rest() {
    let (k, c, m) = (100.0_f32, 10.0_f32, 1.0_f32);
    let rest = rest_time(k, c, m) as f32;
    assert!(rest < GAP, "{rest}");
    let (_factory, file) = import(&[("stiffness", k), ("damping", c), ("mass", m)]);
    let times = [
        0.05,
        0.1,
        0.25,
        0.5,
        1.0,
        rest - 0.01,
        rest + 0.01,
        1.8,
        GAP,
    ];
    let played = play(&file, &times);
    for (&time, &y) in times.iter().zip(&played) {
        // Real time from the key, whatever the gap.
        let expected = TRAVEL * physics_progress(k, c, m, time);
        assert!((y - expected).abs() < 1e-3, "at {time}: {y} {expected}");
    }
    // It overshoots on the way, then holds the next key's value from rest.
    assert!(played.iter().any(|&y| y > TRAVEL));
    for &y in &played[6..] {
        assert_eq!(y, TRAVEL);
    }
}
