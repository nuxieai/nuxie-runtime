//! CSS-mode content is read in the order it is written, whatever moves
//! where its boxes sit; Rive-made content keeps upstream's visual order,
//! top edge then left edge (UNIV-7562). Each page is played by a
//! state-machine page player with the semantic tree built, as the SDKs play
//! it, and read through the semantic manager's capture: each node, depth
//! first, each among its siblings by its sibling index.
//!
//! Oracle: the order the fixture writes its records in, and for Rive-made
//! content the shapes' places, which the fixture writes too. Each test
//! first checks that where the boxes sit differs from the order they are
//! written in, so the two orders are told apart.
use super::*;
use crate::page_player::{PagePlayer, Playback, Step};
use crate::{ArtboardInstance, File, RuntimeFactoryHandle, RuntimeFileHandle};
use nuxie_binary::{
    FixtureProperty, FixtureRecord, FixtureValue, RuntimeFile, encode_runtime_file,
};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

/// The frames a page is played before it is read, enough for its layout
/// and its records' bounds.
const FRAMES: usize = 5;

fn record(owner: &str, values: Vec<(&str, FixtureValue)>) -> FixtureRecord {
    let def = nuxie_schema::definition_by_name(owner).unwrap();
    FixtureRecord {
        type_key: def.type_key.int,
        properties: values
            .into_iter()
            .map(|(name, value)| {
                let key = std::iter::once(def.name)
                    .chain(def.ancestors.iter().copied())
                    .filter_map(nuxie_schema::definition_by_name)
                    .flat_map(|d| d.properties)
                    .find(|p| p.name == name)
                    .unwrap_or_else(|| panic!("{owner}.{name}"))
                    .key
                    .int;
                FixtureProperty { key, value }
            })
            .collect(),
    }
}

/// A state machine with one empty layer, so a page player plays it.
fn machine() -> Vec<FixtureRecord> {
    use FixtureValue::String as Str;
    vec![
        record("StateMachine", vec![("name", Str("machine".into()))]),
        record("StateMachineLayer", vec![("name", Str("layer".into()))]),
        record("EntryState", vec![]),
        record("AnyState", vec![]),
        record("ExitState", vec![]),
    ]
}

/// A CSS box at local id `id` under `parent`, 100 by 40 and not shrinking,
/// carrying a button record read as `label` (`id` to `id + 3`).
fn css_button(id: u64, parent: u64, label: &str) -> Vec<FixtureRecord> {
    use FixtureValue::{Double, String as Str, Uint};
    vec![
        record(
            "LayoutComponent",
            vec![
                ("name", Str(label.into())),
                ("parentId", Uint(parent)),
                ("styleId", Uint(id + 1)),
            ],
        ),
        record("LayoutComponentStyle", vec![("parentId", Uint(id))]),
        record(
            "LayoutCssStyle",
            vec![
                ("parentId", Uint(id)),
                ("flexShrink", Double(0.0)),
                ("widthKind", Uint(1)),
                ("width", Double(100.0)),
                ("heightKind", Uint(1)),
                ("height", Double(40.0)),
            ],
        ),
        record(
            "SemanticData",
            vec![
                ("parentId", Uint(id)),
                ("role", Uint(1)),
                ("label", Str(label.into())),
            ],
        ),
    ]
}

/// A Rive shape at local id `id` under `parent`, a 40 by 20 rectangle
/// centred on (`x`, `y`), carrying a button record read as `label` (`id`
/// to `id + 4`).
fn shape_button(id: u64, parent: u64, x: f32, y: f32, label: &str) -> Vec<FixtureRecord> {
    use FixtureValue::{Double, String as Str, Uint};
    vec![
        record(
            "Shape",
            vec![
                ("parentId", Uint(parent)),
                ("x", Double(x)),
                ("y", Double(y)),
            ],
        ),
        record(
            "Rectangle",
            vec![
                ("parentId", Uint(id)),
                ("width", Double(40.0)),
                ("height", Double(20.0)),
            ],
        ),
        record("Fill", vec![("parentId", Uint(id))]),
        record("SolidColor", vec![("parentId", Uint(id + 2))]),
        record(
            "SemanticData",
            vec![
                ("parentId", Uint(id)),
                ("role", Uint(1)),
                ("label", Str(label.into())),
            ],
        ),
    ]
}

/// A CSS artboard 320 by 400, a flex row reversed, so its first child sits
/// at its right edge: "First", then, when `card` is set, a nested
/// [`rive_card`] at (0, 200), then "Second". "First" is written first and
/// sits right of "Second".
fn css_page(card: bool) -> Vec<u8> {
    use FixtureValue::{Double, Uint};
    let mut records = vec![
        record("Backboard", vec![]),
        record(
            "Artboard",
            vec![
                ("width", Double(320.0)),
                ("height", Double(400.0)),
                ("styleId", Uint(1)),
            ],
        ), // 0
        record("LayoutComponentStyle", vec![("parentId", Uint(0))]), // 1
        record(
            "LayoutCssStyle",
            vec![
                ("parentId", Uint(0)),
                ("display", Uint(1)),
                ("flexDirection", Uint(1)),
            ],
        ), // 2
    ];
    records.extend(css_button(3, 0, "First")); // 3 to 6
    let mut next = 7;
    if card {
        records.push(record(
            "NestedArtboard",
            vec![
                ("parentId", Uint(0)),
                ("artboardId", Uint(1)),
                ("x", Double(0.0)),
                ("y", Double(200.0)),
            ],
        )); // 7
        next = 8;
    }
    records.extend(css_button(next, 0, "Second"));
    records.extend(machine());
    if card {
        records.extend(rive_card());
    }
    encode_runtime_file(&RuntimeFile::from_fixture_records(records).unwrap()).unwrap()
}

/// A Rive-made artboard 200 by 100 with no CSS record: "Card right" at
/// (150, 50), then "Card left" at (50, 50). "Card right" is written first
/// and sits right of "Card left".
fn rive_card() -> Vec<FixtureRecord> {
    use FixtureValue::{Double, String as Str};
    let mut records = vec![record(
        "Artboard",
        vec![
            ("name", Str("Card".into())),
            ("width", Double(200.0)),
            ("height", Double(100.0)),
            ("originX", Double(0.0)),
            ("originY", Double(0.0)),
        ],
    )]; // 0
    records.extend(shape_button(1, 0, 150.0, 50.0, "Card right")); // 1 to 5
    records.extend(shape_button(6, 0, 50.0, 50.0, "Card left")); // 6 to 10
    records
}

/// The same shape as [`css_page`] made in Rive: a 320 by 400 artboard with
/// no CSS record, "First" at (260, 40), then "Second" at (60, 40). "First"
/// is written first and sits right of "Second".
fn rive_page() -> Vec<u8> {
    use FixtureValue::Double;
    let mut records = vec![
        record("Backboard", vec![]),
        record(
            "Artboard",
            vec![("width", Double(320.0)), ("height", Double(400.0))],
        ), // 0
    ];
    records.extend(shape_button(1, 0, 260.0, 40.0, "First")); // 1 to 5
    records.extend(shape_button(6, 0, 60.0, 40.0, "Second")); // 6 to 10
    records.extend(machine());
    encode_runtime_file(&RuntimeFile::from_fixture_records(records).unwrap()).unwrap()
}

/// `bytes`' first artboard, with the semantic tree built, played for
/// [`FRAMES`] frames; then its capture.
fn played(bytes: &[u8]) -> Vec<SemanticsDiffNode> {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file: RuntimeFileHandle = File::import(
        bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .expect("the page imports");
    let mut board = ArtboardInstance::from_native(file.clone(), 0).unwrap();
    let mut playback = Playback::StateMachine(Box::new(
        board
            .state_machine_instance(0)
            .expect("the page's state machine"),
    ));
    let manager = RuntimeSemanticManagerHandle::new(SemanticManager::new());
    board
        .native_handle()
        .build_semantic_tree(Some(manager.clone()), None);
    let player = PagePlayer::default();
    for _ in 0..FRAMES {
        player
            .step(
                &mut board,
                &mut playback,
                Step {
                    elapsed_seconds: 1.0 / 60.0,
                    ..Default::default()
                },
                &[],
                None,
            )
            .unwrap_or_else(|error| panic!("a step: {:?}: {}", error.kind, error.message));
    }
    manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec())
}

/// Each node's label in reading order: depth first, each among its
/// siblings by its sibling index.
fn read(nodes: &[SemanticsDiffNode]) -> Vec<String> {
    fn visit(nodes: &[SemanticsDiffNode], parent: i32, read: &mut Vec<String>) {
        let mut children: Vec<&SemanticsDiffNode> = nodes
            .iter()
            .filter(|node| node.parent_id == parent)
            .collect();
        children.sort_by_key(|node| node.sibling_index);
        for node in children {
            read.push(node.label.clone());
            visit(nodes, node.id as i32, read);
        }
    }
    let mut read = Vec::new();
    visit(nodes, -1, &mut read);
    read
}

/// The left edge of the node read as `label`.
fn left(nodes: &[SemanticsDiffNode], label: &str) -> f32 {
    nodes
        .iter()
        .find(|node| node.label == label)
        .unwrap_or_else(|| panic!("no node {label}: {:?}", read(nodes)))
        .min_x
}

/// A CSS-mode sibling list whose boxes sit in the reverse of their written
/// order, a reversed row, is read in written order: "First", then
/// "Second".
#[test]
fn a_css_row_reversed_is_read_in_written_order() {
    let nodes = played(&css_page(false));
    assert!(
        left(&nodes, "Second") < left(&nodes, "First"),
        "the row is reversed: {nodes:?}"
    );
    assert_eq!(read(&nodes), ["First", "Second"]);
}

/// The same shape made in Rive keeps upstream's visual order: "Second",
/// at the left, before "First".
#[test]
fn the_same_shape_made_in_rive_is_read_by_position() {
    let nodes = played(&rive_page());
    assert!(
        left(&nodes, "Second") < left(&nodes, "First"),
        "\"Second\" sits left: {nodes:?}"
    );
    assert_eq!(read(&nodes), ["Second", "First"]);
}

/// A Rive-made artboard nested in a CSS-mode page sorts its inside by
/// position, "Card left" before "Card right", and its boundary takes its
/// written place among the page's siblings: between "First" and "Second",
/// though it sits below both.
#[test]
fn a_rive_artboard_in_a_css_page_reads_by_position_at_its_written_place() {
    let nodes = played(&css_page(true));
    assert!(
        left(&nodes, "Card left") < left(&nodes, "Card right"),
        "\"Card left\" sits left: {nodes:?}"
    );
    assert_eq!(read(&nodes), ["First", "Card left", "Card right", "Second"]);
}
