//! A literal published live-move page, also imported through the C API tests.
#![allow(dead_code)]
use crate::css_layout::keys::FADE_OUTSIDE;
use nuxie_schema::definition_by_name;
#[derive(Clone, Copy)]
pub(crate) enum V<'a> {
    U(u64),
    F(f32),
    S(&'a str),
    B(bool),
    Bytes(&'a [u8]),
    Color(u32),
    /// A signed integer field, zigzag encoded.
    I(i64),
}
fn var(b: &mut Vec<u8>, mut n: u64) {
    while n >= 128 {
        b.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    b.push(n as u8);
}
fn key(kind: &str, name: &str) -> u16 {
    let d = definition_by_name(kind).unwrap_or_else(|| panic!("type {kind}"));
    std::iter::once(d.name)
        .chain(d.ancestors.iter().copied())
        .filter_map(definition_by_name)
        .flat_map(|d| d.properties)
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("{kind}.{name}"))
        .key
        .int
}
pub(crate) fn obj(b: &mut Vec<u8>, kind: &str, props: &[(&str, V<'_>)]) {
    var(
        b,
        definition_by_name(kind)
            .unwrap_or_else(|| panic!("type {kind}"))
            .type_key
            .int
            .into(),
    );
    for (name, v) in props {
        var(b, key(kind, name).into());
        match v {
            V::U(n) => var(b, *n),
            V::F(v) => b.extend(v.to_le_bytes()),
            V::S(s) => {
                var(b, s.len() as u64);
                b.extend(s.as_bytes());
            }
            V::B(v) => b.push(u8::from(*v)),
            V::Bytes(v) => {
                var(b, v.len() as u64);
                b.extend(*v);
            }
            V::Color(c) => b.extend(c.to_le_bytes()),
            V::I(n) => var(b, ((n << 1) ^ (n >> 63)) as u64),
        }
    }
    var(b, 0);
}
fn machine(b: &mut Vec<u8>, animated: bool) {
    use V::*;
    obj(b, "StateMachine", &[("name", S("run"))]);
    if animated {
        obj(b, "StateMachineLayer", &[("name", S("main"))]);
        obj(b, "EntryState", &[]);
        obj(b, "StateTransition", &[("stateToId", U(1))]);
        obj(b, "AnimationState", &[("animationId", U(0))]);
    }
}
/// A layer "pulse" that waits in an idle state and plays animation
/// `animation` when the trigger at `path` fires, as an authored
/// `when="state.go"` does, written as the publisher writes it.
fn pulse_layer(b: &mut Vec<u8>, path: &[u8], animation: u64) {
    use V::*;
    obj(b, "StateMachineLayer", &[("name", S("pulse"))]);
    obj(b, "EntryState", &[]); // 0
    obj(b, "StateTransition", &[("stateToId", U(1))]);
    obj(b, "BlendStateDirect", &[]); // 1, idle
    obj(b, "StateTransition", &[("stateToId", U(2))]);
    obj(b, "BindablePropertyTrigger", &[]);
    bind(
        b,
        key("BindablePropertyTrigger", "propertyValue").into(),
        path,
    );
    obj(b, "TransitionViewModelCondition", &[("opValue", U(0))]);
    obj(b, "TransitionPropertyViewModelComparator", &[]);
    obj(b, "TransitionValueTriggerComparator", &[]);
    obj(b, "AnimationState", &[("animationId", U(animation))]); // 2
}
fn timeline(b: &mut Vec<u8>, name: &str, target: u64, property: u64, a: f32, z: f32) {
    use V::*;
    obj(
        b,
        "LinearAnimation",
        &[
            ("name", S(name)),
            ("fps", U(60)),
            ("duration", U(60)),
            ("loopValue", U(1)),
        ],
    );
    obj(b, "KeyedObject", &[("objectId", U(target))]);
    obj(b, "KeyedProperty", &[("propertyKey", U(property))]);
    obj(
        b,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("value", F(a)),
            ("interpolationType", U(1)),
        ],
    );
    obj(
        b,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("value", F(z)),
            ("interpolationType", U(1)),
        ],
    );
}
pub(crate) fn bind(b: &mut Vec<u8>, property: u64, path: &[u8]) {
    use V::*;
    obj(
        b,
        "DataBindContext",
        &[
            ("propertyKey", U(property)),
            ("sourcePathIds", Bytes(path)),
            ("flags", U(0)),
        ],
    );
}
/// A box at `id` in `parent`, `size` and `left` of it, whose CSS record
/// carries `flight_key` unless it is 0 (`id` to `id + 2`).
fn keyed_box(b: &mut Vec<u8>, parent: u64, id: u64, name: &str, left: f32, flight_key: u64) {
    use V::*;
    obj(
        b,
        "LayoutComponent",
        &[
            ("name", S(name)),
            ("parentId", U(parent)),
            ("styleId", U(id + 1)),
        ],
    );
    obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
    let mut css = vec![
        ("parentId", U(id)),
        ("flexShrink", F(0.0)),
        ("marginLeft", F(left)),
        ("widthKind", U(1)),
        ("width", F(100.0)),
        ("heightKind", U(1)),
        ("height", F(80.0)),
    ];
    if flight_key != 0 {
        css.push(("flightKey", U(flight_key)));
    }
    obj(b, "LayoutCssStyle", &css);
}
/// A placement of the unit at `host_id`, filling nothing: 100 by 80, with its
/// machine, its "bob" and its own model, whose `prop` follows the Screen's
/// `offset`.
fn slot(
    b: &mut Vec<u8>,
    parent: u64,
    host_id: u64,
    name: &str,
    unit: u64,
    screen_model: u8,
    value_props: bool,
    text_two_way: bool,
    reference_prop: bool,
    unit_trigger: bool,
) {
    slot_with_props(b, parent, host_id, name, unit, Some(screen_model));
    if value_props {
        for (kind, id, value, key) in [
            ("ViewModelInstanceColor", 2, V::Color(0), 555),
            ("ViewModelInstanceString", 3, V::S(""), 561),
            ("ViewModelInstanceString", 4, V::S(""), 561),
        ] {
            obj(
                b,
                kind,
                &[
                    ("parentId", V::U(host_id + 3)),
                    ("viewModelPropertyId", V::U(id)),
                    ("propertyValue", value),
                ],
            );
            if id != 4 || screen_model != 1 {
                obj(
                    b,
                    "DataBindContext",
                    &[
                        ("propertyKey", V::U(key)),
                        ("sourcePathIds", V::Bytes(&[screen_model, (id - 1) as u8])),
                        ("flags", V::U(if id == 4 && text_two_way { 2 } else { 0 })),
                    ],
                );
            }
        }
    }
    if reference_prop {
        // A model reference can't push, so this two-way binding is polled.
        obj(
            b,
            "ViewModelInstanceViewModel",
            &[
                ("parentId", V::U(host_id + 3)),
                ("viewModelPropertyId", V::U(5)),
                ("propertyValue", V::U(0)),
            ],
        );
        obj(
            b,
            "DataBindContext",
            &[
                ("propertyKey", V::U(577)),
                ("sourcePathIds", V::Bytes(&[screen_model, 4])),
                ("flags", V::U(2)),
            ],
        );
    }
    if unit_trigger {
        // The slot's own instance of the Unit model's trigger `go`.
        obj(
            b,
            "ViewModelInstanceTrigger",
            &[
                ("parentId", V::U(host_id + 3)),
                ("viewModelPropertyId", V::U(2)),
                ("propertyValue", V::U(0)),
            ],
        );
    }
}
fn slot_with_props(
    b: &mut Vec<u8>,
    parent: u64,
    host_id: u64,
    name: &str,
    unit: u64,
    screen_model: Option<u8>,
) {
    use V::*;
    obj(
        b,
        "NestedArtboardLayout",
        &[
            ("name", S(name)),
            ("parentId", U(parent)),
            ("artboardId", U(unit)),
            ("instanceWidth", F(100.0)),
            ("instanceHeight", F(80.0)),
            ("instanceWidthScaleType", U(0)),
            ("instanceHeightScaleType", U(0)),
            ("isStateful", B(true)),
        ],
    );
    obj(
        b,
        "NestedStateMachine",
        &[("parentId", U(host_id)), ("animationId", U(0))],
    );
    obj(
        b,
        "NestedSimpleAnimation",
        &[
            ("parentId", U(host_id)),
            ("animationId", U(1)),
            ("isPlaying", B(true)),
        ],
    );
    obj(
        b,
        "ViewModelInstance",
        &[("viewModelId", U(0)), ("parentId", U(host_id))],
    );
    obj(
        b,
        "ViewModelInstanceNumber",
        &[
            ("parentId", U(host_id + 3)),
            ("viewModelPropertyId", U(0)),
            ("propertyValue", F(0.0)),
        ],
    );
    obj(
        b,
        "ViewModelInstanceNumber",
        &[
            ("parentId", U(host_id + 3)),
            ("viewModelPropertyId", U(1)),
            ("propertyValue", F(0.0)),
        ],
    );
    if let Some(screen_model) = screen_model {
        bind(b, 575, &[screen_model, 0]);
    }
}

pub fn fixture(rows: usize) -> Vec<u8> {
    build(rows, Options::default())
}
/// Live steps and marked slots under the compiler's root naming contract.
pub fn live_page_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            page_shape: true,
            ..Options::default()
        },
    )
}
/// Decoder lifecycle regression, separate from all exported device fixtures.
pub fn playing_video_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            playing_video: true,
            ..Options::default()
        },
    )
}
pub fn control_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            controls: true,
            ..Options::default()
        },
    )
}
/// Slots and unit nodes have explicit semantics for snapshot identity tests.
pub fn semantic_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            semantics: true,
            ..Options::default()
        },
    )
}
/// Drawing regression with actual per-row path tangents and unequal row scales.
pub fn follow_path_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            follow_path: true,
            ..Options::default()
        },
    )
}
/// A unit can itself host a list. Tests populate it through the native list API.
pub fn semantic_nested_list_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            semantics: true,
            nested_list: true,
            ..Options::default()
        },
    )
}
/// The page is supplied through a global override, without a main-model bind.
pub fn global_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            globals: true,
            ..Options::default()
        },
    )
}
#[derive(Default)]
struct Options {
    parity_counter: bool,
    controls: bool,
    playing_video: bool,
    semantics: bool,
    scripted: bool,
    keyed: bool,
    two_versions: bool,
    ordinary: bool,
    page_shape: bool,
    scale: bool,
    invalid_plan: u8,
    overlapping_units: bool,
    follow_path: bool,
    nested_list: bool,
    globals: bool,
    page_unit: bool,
    value_props: bool,
    text_two_way: bool,
    paint_list: bool,
    unnamed_screen: bool,
    empty_screens: bool,
    overshoot: bool,
    unit_writes: bool,
    entry_event: bool,
    reference_prop: bool,
    /// With `two_versions`: both Screens' copies on unit key 1 and one
    /// definition, flown as two copies with two flight keys and no
    /// `transfers`.
    same_key_copies: bool,
    /// What t1 and back write for `transfers`, in place of the fixture's
    /// own statement (one instance unless `two_versions`).
    mark: Option<bool>,
    /// With `two_versions`: t1 and back name one flight key, the leaving
    /// copy's.
    one_flight_key: bool,
    /// With `keyed`: each step names the timeline on B that keys its flight
    /// slots (`flightAnimationId`), and the timeline keys them as the compiler
    /// does. See `flight_animation_fixture`.
    flight_animation: Option<FlightWindow>,
    /// With `flight_animation`: t1 names an animation index B doesn't have.
    missing_animation: bool,
    /// The Unit model's default instance's `count`, in place of 0. Every
    /// slot still authors its own `count` as 0.
    default_count: Option<f32>,
    /// Each Screen's model has a trigger `go` after `offset`, and each
    /// Screen's machine a layer "pulse" that plays its timeline "pulse"
    /// when `go` fires; the Unit model and machine likewise. See
    /// `row_trigger_fixture`.
    row_trigger: bool,
    /// The page also carries `isPageRows`: on its `screens` list, and on a
    /// keyed list "rows" of its own (rows of Screen A, none mounted) after
    /// its other objects. See `page_rows_screens_fixture`.
    page_rows: bool,
    /// The page's list is a driver page's: keyed, named "rows", its rows
    /// made from A (`rowArtboardId`) or B (a `KeyedRowArtboard`), marked
    /// `isPageRows`, and bound to no model. See `driver_page_fixture`.
    driver_page: bool,
    /// With `two_versions`: A also holds flight records 21 to 24 and a
    /// flight timeline, and the page steps `same` and `same.reverse` from A
    /// to A. See `DriverPage::SameComponent`.
    same_component: bool,
}
/// `fixture(2)` whose Unit model's default instance has `count` 9, while
/// each slot's own authored instance keeps `count` 0.
pub fn authored_slot_model_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            default_count: Some(9.0),
            ..Options::default()
        },
    )
}
/// Where t1's flight tracks key their values on its timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightWindow {
    /// From frame 0 to frame 60.
    Whole,
    /// From frame 30 to frame 60: the flight waits for half the step.
    Delayed,
    /// One key per track, at frame 0, with the value the track ends at.
    ZeroLength,
}
/// `two_version_fixture` whose steps name their flight timelines on B, the
/// Screen that holds their flight slots. t1 names the entrance (B's first
/// animation): its leaving copy's flight (key 11) fades from 1 to 0 and its
/// arriving copy's (key 12) from 0 to 1, both progressing from 0 to 1 and
/// with a path x from 0 to 12, keyed where `window` says. The entrance also
/// keys B's own "header" x from 200 to 300. Back names B's second animation,
/// "back flight": its leaving copy's flight (key 14) fades from 1 to 0, and
/// its arriving copy's (key 13), the held one, is keyed at 1 throughout;
/// both progress from 0 to 1.
pub fn flight_animation_fixture(window: FlightWindow) -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            keyed: true,
            flight_animation: Some(window),
            ..Options::default()
        },
    )
}
/// `fixture(2)` whose step t1 names the entrance on B as its flight
/// timeline. t1 transfers its unit, so the entrance keys its flight's
/// progress from 0 to 1 and no fade, as the compiler keys a transfer.
pub fn transferred_flight_animation_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            keyed: true,
            flight_animation: Some(FlightWindow::Whole),
            ..Options::default()
        },
    )
}
/// `flight_animation_fixture(FlightWindow::Whole)` whose step t1 names
/// animation 7 on B, which has two.
pub fn missing_flight_animation_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            keyed: true,
            flight_animation: Some(FlightWindow::Whole),
            missing_animation: true,
            ..Options::default()
        },
    )
}
/// `two_version_fixture` with both ends on one unit key and one definition:
/// step t1 and back fly each Screen's own copy in its own flight slot, with
/// two flight keys and no `transfers`. B's entrance timeline keys t1's
/// crossfade: the leaving copy's fade from 1 to 0 (its Exit) and the
/// arriving copy's from 0 to 1 (its Entrance), each progress from 0 to 1.
pub fn same_key_copies_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            same_key_copies: true,
            keyed: true,
            ..Options::default()
        },
    )
}
/// Step units whose `transfers` the runtime refuses, or which leave it out.
/// 1: `fixture(2)`'s one-instance units without `transfers`. 2:
/// `two_version_fixture` with `transfers` set. 3: `two_version_fixture` with
/// `transfers` set and one flight key, its leaving copy's.
pub fn transfers_plan_fixture(kind: u8) -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: kind != 1,
            mark: Some(kind != 1),
            one_flight_key: kind == 3,
            ..Options::default()
        },
    )
}
/// What `in_place_fixture` carries (docs/live-moves.md, Flying in place).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InPlaceFixture {
    /// An in-place file: a box "card" on Screens A and B with a flight key,
    /// two `LiveFlight` records on B, and step t1 from A to B whose unit
    /// names both keys and both records, without `transfers`.
    Plain,
    /// `Plain` without its flight keys or flight records: the same Screens.
    Stripped,
    /// `Plain` with a second box on B, "badge", sharing card's key.
    DuplicateElementKey,
    /// `Plain` with B's two flight records sharing one key.
    DuplicateRecordKey,
    /// A file of the retired slot shape, as the compiler
    /// published it before flights flew in place; its header lists the slot
    /// record's property keys when `listed`, as a published file's does.
    SlotFile { listed: bool },
    /// `Plain` with its two flight records on A instead of B.
    FlightsOnA,
    /// `Plain` with a box "badge", 40 by 40, inside each Screen's card,
    /// keyed 3 on A and 4 on B, two more flight records on B, 13 and 14,
    /// and a second unit of t1 naming them: a flight inside another.
    Nested,
    /// `Plain` with each Screen's card a component placement of "unit x"
    /// (a CSS artboard, its origin at its center, the placement turned by
    /// 0.3), or a text, an image or a video hosting a layout participant;
    /// its record holds the card's size and key.
    Keyed(KeyedKind),
    /// `Plain` with each Screen's card holding a text field "edit a" (on A,
    /// "edit b" on B) with focus data, a painted shape "button", 40 by 40
    /// at (20, 20), and a video "clip a" ("clip b"), with semantics on the
    /// card (a group, "card"), the field ("field") and the button
    /// ("button"); B's card resting at (100, 60), padded in, so its copies
    /// move as they fly; and B holding a plain video "plain" at (300, 200),
    /// outside every card.
    Field,
}

/// What `InPlaceFixture::Keyed` keys in place of a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyedKind {
    Placement,
    Text,
    Image,
    Video,
    /// A shape: no layout box, so a key on it is refused.
    Shape,
}

/// The retired slot record's type, and its property keys with their field
/// types. The schema no longer names them, so `slot_record` writes them raw.
const SLOT_RECORD: u64 = 62000;
const SLOT_RECORD_KEYS: [(u16, u32); 19] = [
    (62000, 0), // unitKey
    (62001, 0), // role
    (62002, 0), // sizeMode
    (62003, 2), // progress
    (62004, 2), // pathX
    (62005, 2), // pathY
    (62013, 0), // flightKey
    (62014, 2), // fade
    (62015, 2), // the four corners
    (62016, 2),
    (62017, 2),
    (62018, 2),
    (62019, 2), // the seven shadow controls
    (62020, 2),
    (62021, 2),
    (62022, 2),
    (62023, 2),
    (62024, 2),
    (62025, 2),
];
/// A slot record on `host`: a home slot's, or with `flight` the flight slot
/// that flight key names.
fn slot_record(b: &mut Vec<u8>, host: u64, unit: u64, flight: Option<u64>) {
    var(b, SLOT_RECORD);
    let mut props = vec![
        (u64::from(key("Component", "parentId")), host),
        (62000, unit),
    ];
    if let Some(flight) = flight {
        props.extend([(62001, 1), (62002, 1), (62013, flight)]);
    }
    for (property, value) in props {
        var(b, property);
        var(b, value);
    }
    var(b, 0);
}
/// A CSS slot at `at` hosting "unit x" at `size`, its record at `at + 1`.
fn slot_host(b: &mut Vec<u8>, at: u64, name: &str, size: (f32, f32), absolute: bool) {
    use V::*;
    obj(
        b,
        "NestedArtboardLayout",
        &[("name", S(name)), ("parentId", U(0)), ("artboardId", U(2))],
    );
    let mut record = vec![
        ("parentId", U(at)),
        ("widthKind", U(1)),
        ("width", F(size.0)),
        ("heightKind", U(1)),
        ("height", F(size.1)),
    ];
    if absolute {
        record.extend([
            ("position", U(2)),
            ("insetLeftKind", U(1)),
            ("insetLeft", F(0.0)),
            ("insetTopKind", U(1)),
            ("insetTop", F(0.0)),
        ]);
    }
    obj(b, "LayoutCssStyle", &record);
}

/// A page of two CSS Screens, each with a box "card" (A's 120 by 80, B's
/// 200 by 140) beside a box "note", for the in-place format's import rules.
pub fn in_place_fixture(kind: InPlaceFixture) -> Vec<u8> {
    use InPlaceFixture::*;
    use V::*;
    let keyed = !matches!(kind, Stripped | SlotFile { .. });
    let slot = matches!(kind, SlotFile { .. });
    let records_on = if kind == FlightsOnA { "A" } else { "B" };
    let field = kind == Field;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0] {
        var(&mut b, n);
    }
    // The property table: each key, then its field type in two bits, four
    // keys to a word (0 a uint, 2 a double).
    if kind == (SlotFile { listed: true }) {
        for (key, _) in SLOT_RECORD_KEYS {
            var(&mut b, key.into());
        }
        var(&mut b, 0);
        for word in SLOT_RECORD_KEYS.chunks(4) {
            let bits = word
                .iter()
                .enumerate()
                .fold(0u32, |bits, (at, (_, field))| bits | field << (2 * at));
            b.extend(bits.to_le_bytes());
        }
    } else {
        var(&mut b, 0);
    }
    obj(&mut b, "Backboard", &[]);
    if kind == Keyed(KeyedKind::Video) || field {
        // A video names its asset, as a published file's does. The field
        // card's videos, not laid out, take the asset's size, so they have
        // an area to be seen in.
        let mut asset = vec![
            ("sourceKey", S("asset:card")),
            ("contentType", S("video/mp4")),
        ];
        if field {
            asset.extend([("width", F(40.0)), ("height", F(40.0))]);
        }
        obj(&mut b, "VideoAsset", &asset);
    }
    for name in ["A", "B"] {
        obj(&mut b, "ViewModel", &[("name", S(name))]);
    }
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(1))]);
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(2))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for model in [0, 1] {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(model)), ("viewModelInstanceId", U(0))],
        );
    }
    // A box at `id`: the component, its style, its record, a Fill and its
    // color (`id` to `id + 4`).
    let boxed_in = |b: &mut Vec<u8>,
                    parent: u64,
                    id: u64,
                    name: &str,
                    size: (f32, f32),
                    key: u64,
                    color: u32| {
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        let mut record = vec![
            ("parentId", U(id)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(size.0)),
            ("heightKind", U(1)),
            ("height", F(size.1)),
        ];
        if key != 0 {
            record.push(("flightKey", U(key)));
        }
        obj(b, "LayoutCssStyle", &record);
        obj(b, "Fill", &[("parentId", U(id))]);
        obj(
            b,
            "SolidColor",
            &[("parentId", U(id + 3)), ("colorValue", Color(color))],
        );
    };
    let boxed = |b: &mut Vec<u8>, id: u64, name: &str, size: (f32, f32), key: u64, color: u32| {
        boxed_in(b, 0, id, name, size, key, color)
    };
    for (screen, card, key) in [("A", (120.0, 80.0), 1), ("B", (200.0, 140.0), 2)] {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(screen)),
                ("viewModelId", U(u64::from(screen == "B"))),
                ("width", F(400.0)),
                ("height", F(300.0)),
                ("styleId", U(2)),
                ("clip", B(false)),
            ],
        ); // 0
        let mut root = vec![
            ("parentId", U(0)),
            ("display", U(1)),
            ("columnGap", F(10.0)),
        ];
        if field && screen == "B" {
            // B's card rests at (100, 60), so its copy moves as it flies.
            root.extend([("paddingLeft", F(100.0)), ("paddingTop", F(60.0))]);
        }
        obj(&mut b, "LayoutCssStyle", &root); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
        let note = if let Keyed(element_kind) = kind {
            let type_name = match element_kind {
                KeyedKind::Placement => "NestedArtboardLayout",
                KeyedKind::Text => "Text",
                KeyedKind::Image => "Image",
                KeyedKind::Video => "Video",
                KeyedKind::Shape => "Shape",
            };
            let mut element = vec![("name", S("card")), ("parentId", U(0))];
            match element_kind {
                KeyedKind::Video => element.push(("assetId", U(0))),
                // Turned, so its root's pivot shows.
                KeyedKind::Placement => {
                    element.extend([("artboardId", U(2)), ("rotation", F(0.3))]);
                }
                _ => {}
            }
            obj(&mut b, type_name, &element); // 3
            // A placement lays its unit out itself and a shape is not laid
            // out; the others host a participant.
            let participant = !matches!(element_kind, KeyedKind::Placement | KeyedKind::Shape);
            if participant {
                obj(&mut b, "LayoutParticipant", &[("parentId", U(3))]); // 4
            }
            obj(
                &mut b,
                "LayoutCssStyle",
                &[
                    ("parentId", U(3)),
                    ("flexShrink", F(0.0)),
                    ("widthKind", U(1)),
                    ("width", F(card.0)),
                    ("heightKind", U(1)),
                    ("height", F(card.1)),
                    ("flightKey", U(key)),
                ],
            ); // 4 or 5
            if participant { 6 } else { 5 }
        } else {
            boxed(
                &mut b,
                3,
                "card",
                card,
                if keyed { key } else { 0 },
                0xffcc3333,
            ); // 3 to 7
            8
        };
        boxed(&mut b, note, "note", (60.0, 40.0), 0, 0xff3333cc); // note to note + 4
        if field {
            field_card(&mut b, screen); // 13 to 23
        }
        if slot {
            // The Screen's home slot: 13 to 15.
            slot_host(&mut b, 13, "home", (40.0, 40.0), false);
            slot_record(&mut b, 13, if screen == "A" { 5 } else { 6 }, None);
        }
        if slot && screen == "B" {
            // The step's two flight slots, as that compiler wrote them: 0 by
            // 0, out of flow at the Screen's top left, last in the file.
            for (at, unit, flight) in [(16, 5, 11), (19, 6, 12)] {
                slot_host(&mut b, at, &format!("flight {flight}"), (0.0, 0.0), true);
                slot_record(&mut b, at, unit, Some(flight));
            }
            // The flight timeline keys the leaving copy's progress (62003).
            timeline(&mut b, "t1", 18, 62003, 0.0, 1.0);
        }
        if screen == "B" && kind == DuplicateElementKey {
            boxed(&mut b, 13, "badge", (40.0, 40.0), 2, 0xff33cc33); // 13 to 17
        }
        if kind == Nested {
            let badge = if screen == "A" { 3 } else { 4 };
            boxed_in(&mut b, 3, 13, "badge", (40.0, 40.0), badge, 0xff33cc33); // 13 to 17
        }
        if screen == records_on {
            if keyed {
                let second = if kind == DuplicateRecordKey { 11 } else { 12 };
                let nested: &[u64] = if kind == Nested { &[13, 14] } else { &[] };
                for &record_key in [11, second].iter().chain(nested) {
                    obj(
                        &mut b,
                        "LiveFlight",
                        &[
                            ("parentId", U(0)),
                            ("key", U(record_key)),
                            ("sizeMode", U(1)),
                        ],
                    );
                }
            }
        }
    }
    if slot {
        // The unit: an unclipped artboard holding a painted box.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("unit x")),
                ("width", F(40.0)),
                ("height", F(40.0)),
                ("styleId", U(2)),
                ("clip", B(false)),
            ],
        ); // 0
        obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
        boxed(&mut b, 3, "badge", (40.0, 40.0), 0, 0xff33cc33); // 3 to 7
    }
    if kind == Keyed(KeyedKind::Placement) {
        // A keyed placement places a CSS artboard, its origin at its center,
        // as only a CSS root flies in place.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("unit x")),
                ("width", F(40.0)),
                ("height", F(40.0)),
                ("originX", F(0.5)),
                ("originY", F(0.5)),
                ("styleId", U(2)),
            ],
        ); // 0
        obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("viewModelId", U(2)),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    // A published page holds its list in a plain node.
    let list_parent = u64::from(slot);
    if slot {
        obj(
            &mut b,
            "Node",
            &[("name", S("content")), ("parentId", U(0))],
        ); // 1
    }
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(list_parent))],
    ); // 1, or 2 in a node
    bind(&mut b, 800, &[2, 0]);
    if slot {
        obj(
            &mut b,
            "LiveStep",
            &[
                ("parentId", U(0)),
                ("name", S("t1")),
                ("fromArtboard", S("A")),
                ("toArtboard", S("B")),
                ("flightAnimationId", U(0)),
            ],
        ); // 3
        obj(
            &mut b,
            "LiveStepUnit",
            &[
                ("parentId", U(3)),
                ("outgoingUnitKey", U(5)),
                ("incomingUnitKey", U(6)),
                ("outgoingFlightKey", U(11)),
                ("incomingFlightKey", U(12)),
            ],
        ); // 4
    }
    if keyed {
        obj(
            &mut b,
            "LiveStep",
            &[
                ("parentId", U(0)),
                ("name", S("t1")),
                ("fromArtboard", S("A")),
                ("toArtboard", S("B")),
            ],
        ); // 2
        obj(
            &mut b,
            "LiveStepUnit",
            &[
                ("parentId", U(2)),
                ("outgoingUnitKey", U(1)),
                ("incomingUnitKey", U(2)),
                ("outgoingFlightKey", U(11)),
                ("incomingFlightKey", U(12)),
            ],
        ); // 3
        if kind == Nested {
            obj(
                &mut b,
                "LiveStepUnit",
                &[
                    ("parentId", U(2)),
                    ("outgoingUnitKey", U(3)),
                    ("incomingUnitKey", U(4)),
                    ("outgoingFlightKey", U(13)),
                    ("incomingFlightKey", U(14)),
                ],
            ); // 4
        }
    }
    machine(&mut b, false);
    b
}
/// What `in_place_carry_fixture` adds to its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InPlaceCarry {
    /// The page as described.
    Duo,
    /// A also holds a box "spare", with no flight key, holding a placement
    /// "spare unit" of the same component.
    Unkeyed,
    /// A's card holds a second placement, "second unit", beside "unit".
    TwoInCard,
    /// The unit transfers: step t1 (A to B) through flight record 11, step
    /// back (B to A) through record 12. A's card paints 0xff22aa22 and B's
    /// 0xff2222aa, and the component also holds a scripted drawable
    /// "script" with no script of its own. The file also holds "unit y",
    /// another component that no placement places.
    Transfer,
    /// `Transfer`, with B's placement of another component, "unit y".
    TransferElsewhere,
    /// `Transfer`, with the notes keyed (3 on A, 4 on B) and flying in t1 as
    /// two copies through records 13 and 14.
    TransferMixed,
    /// t1 transfers the notes, keyed 3 and 4 through record 13: boxes that
    /// hold no placement.
    TransferBox,
    /// `Transfer`, with t1's unit also zoomed (`zoom` 1).
    TransferZoom,
    /// t1's unit transfers through two flight records, 11 and 12.
    TransferTwoKeys,
    /// t1's unit flies two copies through one flight record, 11.
    CopiesOneKey,
    /// `Transfer`, with three more values on "Unit", `level` (a number),
    /// `tint` (a color) and `caption` (a string), written differently on the
    /// two placements: 0.3, red and "one" on A; 0.6, blue and "two" on B.
    /// Also an image, `picture`, written as none on A and as file asset 0 on
    /// B.
    TransferWritten,
    /// `TransferWritten`'s three values written the same on both placements
    /// (0, transparent, empty) and bound to their Screen's model, which holds
    /// A's and B's.
    TransferWrittenBound,
    /// `TransferWritten` on A, `TransferWrittenBound` on B: A writes the
    /// three values, B binds them.
    TransferWrittenBoundOnB,
    /// `Transfer`, with the values of the slot suites' values page. "Unit"
    /// gains `accent` (a color, property 3) and `text` (a string, property
    /// 4) after `label`. Each Screen's model gains `accent`, `label` and
    /// `text` after `offset`: A's 0x20406080, "outgoing" and "destination
    /// text", B's 0xe0c0a080, "incoming" and "destination text". Each
    /// placement binds `accent` and `label` to its Screen's; B's alone binds
    /// `text`, two-way where `two_way_text`. The field "edit" binds its text
    /// two-way to the unit's `text`. With `reference`, "Unit" and each
    /// Screen's model also hold `ref`, a reference to view model "Ref"
    /// (instances "first" and "second"), which each placement binds two-way.
    TransferValues { two_way_text: bool, reference: bool },
    /// `TransferValues` with neither option, t1 flying two copies through
    /// records 11 and 12.
    CopiesValues,
    /// `Transfer`, with a third Screen "R2" (model `offset` 390, card keyed
    /// 3, painted 0xffaa2222) and a step "third", B to R2, that transfers the
    /// unit through R2's flight record 13.
    TransferThree,
    /// `Transfer`, with B's own machine playing t1's flight timeline, as a
    /// Screen's machine plays it in a published file, once, not looping.
    /// With `overshoot`, the timeline keys record 11's progress past 1: 0 at
    /// its start, 1.25 half way, 1 at its end.
    TransferPlayed { overshoot: bool },
    /// `Transfer`, with an empty list "inner" in the component.
    TransferNestedList,
    /// `Transfer`, with a video "clip" in the component, of the file's one
    /// video asset, as the slot suites' unit has one.
    TransferVideo,
    /// `Transfer`, with semantics on each Screen's card (role 9, "card"),
    /// after its note, as the slot suites' semantic page has them on each
    /// slot.
    TransferSemantics,
    /// `Transfer`, with the component's size written on each placement.
    TransferSized(CarrySize),
    /// `TransferSized`'s page without painted cards or a script, its unit
    /// flying as two copies both ways: step t1 through records 11 (A's copy)
    /// and 12, step back through 12 (B's copy) and 11.
    CopiesSized(CarrySize),
    /// `CopiesSized(Fitted)`, with the steps pairing A's card with B's note, a
    /// box of 60 by 40 holding no placement.
    CopiesToBox,
}

/// How `InPlaceCarry::TransferSized`'s placements size the component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarrySize {
    /// As the compiler publishes one: the component has a CSS record, its
    /// placements none, and they size it by `instanceWidth` and
    /// `instanceHeight`: 60 by 40 on A, 100 by 80 on B.
    Instance,
    /// The placement's own record, 60 by 40 on A and 100 by 80 on B.
    Fixed,
    /// `Fixed`, centered in its card both ways.
    Centered,
    /// A record of 100% by 100% on both, so it fills its card.
    Fill,
    /// `Instance`, with a layout animation on the component's root.
    Animated,
    /// The component has no CSS record, as a Rive-made one has none: 60 by
    /// 40 and 100 by 80 through the instance size.
    Native,
    /// `Instance`, in cards padded 10 that fit it: 80 by 60 on A and 120 by
    /// 100 on B.
    Fitted,
    /// `Instance`, with B's card alone padded, by 20.
    PaddedOnB,
    /// `Instance`, with a box of 10 by 10 after the placement in each card.
    Beside,
}

impl CarrySize {
    /// Whether each placement has a CSS record of its own.
    fn has_record(self) -> bool {
        matches!(self, Self::Fixed | Self::Centered | Self::Fill)
    }
}

/// An in-place page shaped as the compiler publishes a matched component
/// placement (Duo's mascot and progress bar): on Screens A and B, a box
/// "card" whose CSS record carries the flight key (1 on A, 2 on B) holds one
/// `NestedArtboardLayout` "unit", of component "unit x" at a fixed instance
/// size of 100 by 80, with its nested state machine and an inline model of
/// view model "Unit": `count` written 0 and bound to nothing, `prop` bound to
/// its Screen's `offset` (A's 10, B's 200), `label` written "label". Beside
/// each card a painted box "note"; B's row is padded 150 on the left. The
/// component is a CSS artboard holding a node "keyed" its timeline "walk"
/// moves, a text field "edit" with focus data, a painted shape "button" whose
/// pointer down sets the machine's "hits" to 9, and semantics on itself
/// ("unit"), the field and the button. B holds flight records 11 and 12, and
/// step t1 flies the two cards as two copies; `InPlaceCarry`'s transferring
/// kinds fly the unit as one instance instead.
pub fn in_place_carry_fixture(kind: InPlaceCarry) -> Vec<u8> {
    use V::*;
    // Whether each Screen's placement binds the extra values, and whether
    // either does.
    let bound_on = |screen: &str| match kind {
        InPlaceCarry::TransferWrittenBound => true,
        InPlaceCarry::TransferWrittenBoundOnB => screen == "B",
        _ => false,
    };
    let bound = bound_on("A") || bound_on("B");
    let extra = bound || kind == InPlaceCarry::TransferWritten;
    let picture = kind == InPlaceCarry::TransferWritten;
    let (values, two_way_text, reference) = match kind {
        InPlaceCarry::TransferValues {
            two_way_text,
            reference,
        } => (true, two_way_text, reference),
        InPlaceCarry::CopiesValues => (true, false, false),
        _ => (false, false, false),
    };
    let three = kind == InPlaceCarry::TransferThree;
    // R2's model follows "Unit", and "Ref" follows R2's.
    let ref_model = 4 + u64::from(three);
    // What each Screen's placement shows of `level`, `tint` and `caption`.
    let shown = |screen: &str| -> [V<'static>; 3] {
        if screen == "A" {
            [F(0.3), Color(0xffff0000), S("one")]
        } else {
            [F(0.6), Color(0xff0000ff), S("two")]
        }
    };
    // The extra values: (type, property id on "Unit", value key, the value
    // written where it is bound).
    let extras: &[(&str, u64, u64, V)] = if extra {
        &[
            ("ViewModelInstanceNumber", 3, 575, F(0.0)),
            ("ViewModelInstanceColor", 4, 555, Color(0)),
            ("ViewModelInstanceString", 5, 561, S("")),
        ]
    } else {
        &[]
    };
    let video = kind == InPlaceCarry::TransferVideo;
    let sized = match kind {
        InPlaceCarry::TransferSized(sized) | InPlaceCarry::CopiesSized(sized) => Some(sized),
        InPlaceCarry::CopiesToBox => Some(CarrySize::Fitted),
        _ => None,
    };
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    if video {
        obj(
            &mut b,
            "VideoAsset",
            &[
                ("sourceKey", S("asset:mascot")),
                ("contentType", S("video/mp4")),
            ],
        );
    }
    // A Screen's view model and its one instance.
    let screen_model = |b: &mut Vec<u8>, name: &str, offset: f32, model: u64| {
        obj(b, "ViewModel", &[("name", S(name))]);
        obj(b, "ViewModelPropertyNumber", &[("name", S("offset"))]);
        if values {
            obj(b, "ViewModelPropertyColor", &[("name", S("accent"))]);
            obj(b, "ViewModelPropertyString", &[("name", S("label"))]);
            obj(b, "ViewModelPropertyString", &[("name", S("text"))]);
            if reference {
                obj(
                    b,
                    "ViewModelPropertyViewModel",
                    &[("name", S("ref")), ("viewModelReferenceId", U(ref_model))],
                );
            }
        }
        if bound {
            obj(b, "ViewModelPropertyNumber", &[("name", S("level"))]);
            obj(b, "ViewModelPropertyColor", &[("name", S("tint"))]);
            obj(b, "ViewModelPropertyString", &[("name", S("caption"))]);
        }
        obj(b, "ViewModelInstance", &[("viewModelId", U(model))]);
        obj(
            b,
            "ViewModelInstanceNumber",
            &[("viewModelPropertyId", U(0)), ("propertyValue", F(offset))],
        );
        if bound {
            for (id, (&(kind, ..), value)) in (1..).zip(extras.iter().zip(shown(name))) {
                obj(
                    b,
                    kind,
                    &[("viewModelPropertyId", U(id)), ("propertyValue", value)],
                );
            }
        }
        if values {
            let (accent, label) = match name {
                "A" => (0x20406080, "outgoing"),
                _ => (0xe0c0a080, "incoming"),
            };
            obj(
                b,
                "ViewModelInstanceColor",
                &[
                    ("viewModelPropertyId", U(1)),
                    ("propertyValue", Color(accent)),
                ],
            );
            for (id, text) in [(2, label), (3, "destination text")] {
                obj(
                    b,
                    "ViewModelInstanceString",
                    &[("viewModelPropertyId", U(id)), ("propertyValue", S(text))],
                );
            }
            if reference {
                obj(
                    b,
                    "ViewModelInstanceViewModel",
                    &[("viewModelPropertyId", U(4)), ("propertyValue", U(0))],
                );
            }
        }
    };
    screen_model(&mut b, "A", 10.0, 0);
    screen_model(&mut b, "B", 200.0, 1);
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(2))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for model in [0, 1].into_iter().chain(three.then_some(4)) {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(model)), ("viewModelInstanceId", U(0))],
        );
    }
    obj(&mut b, "ViewModel", &[("name", S("Unit"))]);
    for name in ["count", "prop"] {
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S(name))]);
    }
    obj(&mut b, "ViewModelPropertyString", &[("name", S("label"))]);
    if values {
        obj(&mut b, "ViewModelPropertyColor", &[("name", S("accent"))]);
        obj(&mut b, "ViewModelPropertyString", &[("name", S("text"))]);
        if reference {
            obj(
                &mut b,
                "ViewModelPropertyViewModel",
                &[("name", S("ref")), ("viewModelReferenceId", U(ref_model))],
            );
        }
    }
    if extra {
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S("level"))]);
        obj(&mut b, "ViewModelPropertyColor", &[("name", S("tint"))]);
        obj(&mut b, "ViewModelPropertyString", &[("name", S("caption"))]);
    }
    if picture {
        obj(
            &mut b,
            "ViewModelPropertyAssetImage",
            &[("name", S("picture"))],
        );
    }
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(3))]);
    for id in [0, 1] {
        obj(
            &mut b,
            "ViewModelInstanceNumber",
            &[("viewModelPropertyId", U(id)), ("propertyValue", F(0.0))],
        );
    }
    obj(
        &mut b,
        "ViewModelInstanceString",
        &[("viewModelPropertyId", U(2)), ("propertyValue", S(""))],
    );
    for &(kind, id, _, value) in extras {
        obj(
            &mut b,
            kind,
            &[("viewModelPropertyId", U(id)), ("propertyValue", value)],
        );
    }
    if picture {
        obj(
            &mut b,
            "ViewModelInstanceAssetImage",
            &[
                ("viewModelPropertyId", U(6)),
                ("propertyValue", U(u64::from(u32::MAX))),
            ],
        );
    }
    if values {
        obj(
            &mut b,
            "ViewModelInstanceColor",
            &[("viewModelPropertyId", U(3)), ("propertyValue", Color(0))],
        );
        obj(
            &mut b,
            "ViewModelInstanceString",
            &[("viewModelPropertyId", U(4)), ("propertyValue", S(""))],
        );
        if reference {
            obj(
                &mut b,
                "ViewModelInstanceViewModel",
                &[("viewModelPropertyId", U(5)), ("propertyValue", U(0))],
            );
        }
    }
    if three {
        screen_model(&mut b, "R2", 390.0, 4);
    }
    if reference {
        obj(&mut b, "ViewModel", &[("name", S("Ref"))]);
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S("n"))]);
        for (name, n) in [("first", 1.0), ("second", 2.0)] {
            obj(
                &mut b,
                "ViewModelInstance",
                &[("name", S(name)), ("viewModelId", U(ref_model))],
            );
            obj(
                &mut b,
                "ViewModelInstanceNumber",
                &[("viewModelPropertyId", U(0)), ("propertyValue", F(n))],
            );
        }
    }
    // A placement of "unit x" at `id`, under `parent`, as the compiler
    // writes one (`id` to `id + 5`, then one more per extra value): the
    // host, its machine, its inline model and the model's values, `prop`
    // bound to `screen`'s model, each extra as `shown` has it or bound.
    let placement =
        |b: &mut Vec<u8>, parent: u64, id: u64, name: &str, screen: u8, artboard: u64| {
            let size = match sized {
                Some(_) if screen == 0 => (60.0, 40.0),
                _ => (100.0, 80.0),
            };
            obj(
                b,
                "NestedArtboardLayout",
                &[
                    ("name", S(name)),
                    ("parentId", U(parent)),
                    ("artboardId", U(artboard)),
                    ("instanceWidth", F(size.0)),
                    ("instanceHeight", F(size.1)),
                    ("instanceWidthScaleType", U(0)),
                    ("instanceHeightScaleType", U(0)),
                    ("isStateful", B(true)),
                ],
            );
            obj(
                b,
                "NestedStateMachine",
                &[("parentId", U(id)), ("animationId", U(0))],
            );
            obj(
                b,
                "ViewModelInstance",
                &[("viewModelId", U(3)), ("parentId", U(id))],
            );
            for property in [0, 1] {
                obj(
                    b,
                    "ViewModelInstanceNumber",
                    &[
                        ("parentId", U(id + 2)),
                        ("viewModelPropertyId", U(property)),
                        ("propertyValue", F(0.0)),
                    ],
                );
            }
            bind(b, 575, &[screen, 0]);
            obj(
                b,
                "ViewModelInstanceString",
                &[
                    ("parentId", U(id + 2)),
                    ("viewModelPropertyId", U(2)),
                    ("propertyValue", S("label")),
                ],
            );
            if values {
                bind(b, 561, &[screen, 2]);
                obj(
                    b,
                    "ViewModelInstanceColor",
                    &[
                        ("parentId", U(id + 2)),
                        ("viewModelPropertyId", U(3)),
                        ("propertyValue", Color(0)),
                    ],
                );
                bind(b, 555, &[screen, 1]);
                obj(
                    b,
                    "ViewModelInstanceString",
                    &[
                        ("parentId", U(id + 2)),
                        ("viewModelPropertyId", U(4)),
                        ("propertyValue", S("")),
                    ],
                );
                // B's alone binds `text`.
                if screen == 1 {
                    obj(
                        b,
                        "DataBindContext",
                        &[
                            ("propertyKey", U(561)),
                            ("sourcePathIds", Bytes(&[screen, 3])),
                            ("flags", U(if two_way_text { 2 } else { 0 })),
                        ],
                    );
                }
                if reference {
                    // A model reference can't push, so this two-way binding
                    // is polled.
                    obj(
                        b,
                        "ViewModelInstanceViewModel",
                        &[
                            ("parentId", U(id + 2)),
                            ("viewModelPropertyId", U(5)),
                            ("propertyValue", U(0)),
                        ],
                    );
                    obj(
                        b,
                        "DataBindContext",
                        &[
                            ("propertyKey", U(577)),
                            ("sourcePathIds", Bytes(&[screen, 4])),
                            ("flags", U(2)),
                        ],
                    );
                }
            }
            let name = if screen == 0 { "A" } else { "B" };
            let (written, bound) = (shown(name), bound_on(name));
            for (index, (&(kind, property, key, unwritten), written)) in
                extras.iter().zip(written).enumerate()
            {
                obj(
                    b,
                    kind,
                    &[
                        ("parentId", U(id + 2)),
                        ("viewModelPropertyId", U(property)),
                        ("propertyValue", if bound { unwritten } else { written }),
                    ],
                );
                if bound {
                    bind(b, key, &[screen, index as u8 + 1]);
                }
            }
            if picture {
                let none = u64::from(u32::MAX);
                obj(
                    b,
                    "ViewModelInstanceAssetImage",
                    &[
                        ("parentId", U(id + 2)),
                        ("viewModelPropertyId", U(6)),
                        ("propertyValue", U(if screen == 0 { none } else { 0 })),
                    ],
                );
            }
            if let Some(sized) = sized.filter(|sized| sized.has_record()) {
                let length = |length, percent| {
                    if sized == CarrySize::Fill {
                        (percent, F(100.0))
                    } else {
                        (length, F(if length == "width" { size.0 } else { size.1 }))
                    }
                };
                obj(
                    b,
                    "LayoutCssStyle",
                    &[
                        ("parentId", U(id)),
                        ("flexShrink", F(0.0)),
                        ("widthKind", U(1)),
                        length("width", "widthPercent"),
                        ("heightKind", U(1)),
                        length("height", "heightPercent"),
                    ],
                );
            }
        };
    // A box at `id` under the Screen: the component, its style and its
    // record (`id` to `id + 2`), then a Fill and its color when painted.
    let boxed =
        |b: &mut Vec<u8>, id: u64, name: &str, size: (f32, f32), key: u64, paint: Option<u32>| {
            obj(
                b,
                "LayoutComponent",
                &[
                    ("name", S(name)),
                    ("parentId", U(0)),
                    ("styleId", U(id + 1)),
                ],
            );
            obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
            let mut record = vec![
                ("parentId", U(id)),
                ("flexShrink", F(0.0)),
                ("widthKind", U(1)),
                ("width", F(size.0)),
                ("heightKind", U(1)),
                ("height", F(size.1)),
            ];
            if key != 0 {
                record.push(("flightKey", U(key)));
            }
            if name == "card" && sized == Some(CarrySize::Centered) {
                record.extend([
                    ("display", U(1)),
                    ("alignItems", U(8)),
                    ("justifyContent", U(5)),
                ]);
            }
            let padding = match sized {
                Some(CarrySize::Fitted) if name == "card" => 10.0,
                // B's card.
                Some(CarrySize::PaddedOnB) if name == "card" && key == 2 => 20.0,
                _ => 0.0,
            };
            if padding != 0.0 {
                record.extend([
                    // Its size is its border box's.
                    ("boxSizing", U(1)),
                    ("paddingTop", F(padding)),
                    ("paddingRight", F(padding)),
                    ("paddingBottom", F(padding)),
                    ("paddingLeft", F(padding)),
                ]);
            }
            obj(b, "LayoutCssStyle", &record);
            if let Some(color) = paint {
                obj(b, "Fill", &[("parentId", U(id))]);
                obj(
                    b,
                    "SolidColor",
                    &[("parentId", U(id + 3)), ("colorValue", Color(color))],
                );
            }
        };
    use InPlaceCarry::*;
    let transfers = matches!(
        kind,
        Transfer
            | TransferElsewhere
            | TransferMixed
            | TransferBox
            | TransferZoom
            | TransferWritten
            | TransferWrittenBound
            | TransferWrittenBoundOnB
            | TransferValues { .. }
            | CopiesValues
            | TransferThree
            | TransferPlayed { .. }
            | TransferNestedList
            | TransferVideo
            | TransferSemantics
            | TransferSized(_)
    );
    let third = three.then_some(("R2", (160.0, 100.0), 3));
    let copies = matches!(kind, CopiesSized(_) | CopiesToBox);
    let (card_a, card_b) = match sized {
        Some(CarrySize::Fitted) => ((80.0, 60.0), (120.0, 100.0)),
        _ => ((120.0, 90.0), (200.0, 140.0)),
    };
    for (screen, card, key) in [("A", card_a, 1), ("B", card_b, 2)]
        .into_iter()
        .chain(third)
    {
        let model: u8 = match screen {
            "A" => 0,
            "B" => 1,
            _ => 4,
        };
        // Only B of `TransferPlayed` has a machine: it plays B's first
        // timeline, t1's.
        let played = screen == "B" && matches!(kind, TransferPlayed { .. });
        let mut board = vec![
            ("name", S(screen)),
            ("viewModelId", U(u64::from(model))),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
        ];
        if played {
            board.push(("defaultStateMachineId", U(0)));
        }
        obj(&mut b, "Artboard", &board); // 0
        // B's card rests at (150, 0), so no point is on both Screens' units.
        let mut root = vec![
            ("parentId", U(0)),
            ("display", U(1)),
            ("columnGap", F(10.0)),
        ];
        match screen {
            "B" => root.push(("paddingLeft", F(150.0))),
            "R2" => root.push(("paddingTop", F(150.0))),
            _ => {}
        }
        obj(&mut b, "LayoutCssStyle", &root); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
        let card_paint = transfers.then_some(match screen {
            "A" => 0xff22aa22,
            "B" => 0xff2222aa,
            _ => 0xffaa2222,
        });
        boxed(&mut b, 3, "card", card, key, card_paint); // 3 to 5, or 7
        let unit = if card_paint.is_some() { 8 } else { 6 };
        // "unit x" follows the Screens' artboards, and "unit y" the page's.
        let component = if kind == TransferElsewhere && screen == "B" {
            4
        } else {
            2
        } + u64::from(three);
        placement(&mut b, 3, unit, "unit", model, component); // to unit + 5
        let note = unit
            + 6
            + extras.len() as u64
            + u64::from(picture)
            + u64::from(sized.is_some_and(CarrySize::has_record))
            + if values { 2 + u64::from(reference) } else { 0 };
        let note_key = match (kind, screen) {
            (TransferMixed | TransferBox, "A") => 3,
            (TransferMixed | TransferBox, _) | (CopiesToBox, "B") => 4,
            _ => 0,
        };
        boxed(
            &mut b,
            note,
            "note",
            (60.0, 40.0),
            note_key,
            Some(0xff3333cc),
        ); // to note + 4
        if kind == TransferSemantics {
            obj(
                &mut b,
                "SemanticData",
                &[("parentId", U(3)), ("role", U(9)), ("label", S("card"))],
            );
        }
        // The first object after the note and the card's semantics.
        let mut after = note + 5 + u64::from(kind == TransferSemantics);
        if sized == Some(CarrySize::Beside) {
            obj(
                &mut b,
                "LayoutComponent",
                &[
                    ("name", S("beside")),
                    ("parentId", U(3)),
                    ("styleId", U(after + 1)),
                ],
            );
            obj(&mut b, "LayoutComponentStyle", &[("parentId", U(after))]);
            obj(
                &mut b,
                "LayoutCssStyle",
                &[
                    ("parentId", U(after)),
                    ("widthKind", U(1)),
                    ("width", F(10.0)),
                    ("heightKind", U(1)),
                    ("height", F(10.0)),
                ],
            );
            after += 3;
        }
        if screen == "B" {
            let records: &[u64] = match kind {
                TransferMixed => &[11, 12, 13, 14],
                TransferBox => &[11, 12, 13],
                _ => &[11, 12],
            };
            for &record in records {
                obj(
                    &mut b,
                    "LiveFlight",
                    &[("parentId", U(0)), ("key", U(record)), ("sizeMode", U(1))],
                );
            }
            // A transferring t1's flight timeline, its first: record 11's
            // progress from 0 to 1, and nothing keying its fade.
            if let TransferPlayed { overshoot } = kind {
                obj(
                    &mut b,
                    "LinearAnimation",
                    &[("name", S("fly")), ("fps", U(60)), ("duration", U(60))],
                );
                obj(&mut b, "KeyedObject", &[("objectId", U(after))]);
                obj(&mut b, "KeyedProperty", &[("propertyKey", U(62033))]);
                let keys: &[(u64, f32)] = if overshoot {
                    &[(0, 0.0), (30, 1.25), (60, 1.0)]
                } else {
                    &[(0, 0.0), (60, 1.0)]
                };
                for &(frame, value) in keys {
                    obj(
                        &mut b,
                        "KeyFrameDouble",
                        &[
                            ("frame", U(frame)),
                            ("value", F(value)),
                            ("interpolationType", U(1)),
                        ],
                    );
                }
            } else if transfers {
                timeline(&mut b, "fly", after, 62033, 0.0, 1.0);
            }
        }
        if screen == "R2" {
            obj(
                &mut b,
                "LiveFlight",
                &[("parentId", U(0)), ("key", U(13)), ("sizeMode", U(1))],
            );
        }
        if played {
            machine(&mut b, true);
        }
        if screen == "A" {
            let next = after;
            match kind {
                Unkeyed => {
                    boxed(&mut b, next, "spare", (100.0, 80.0), 0, None);
                    placement(&mut b, next, next + 3, "spare unit", model, 2);
                }
                TwoInCard => placement(&mut b, 3, next, "second unit", model, 2),
                _ => {}
            }
        }
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("unit x")),
            ("width", F(100.0)),
            ("height", F(80.0)),
            ("viewModelId", U(3)),
            ("styleId", U(2)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    // A component without its own record holds an empty node in its place.
    let record = if sized == Some(CarrySize::Native) {
        "Node"
    } else {
        "LayoutCssStyle"
    };
    obj(&mut b, record, &[("parentId", U(0))]); // 1
    let mut style = vec![("parentId", U(0))];
    if sized == Some(CarrySize::Animated) {
        style.extend([
            ("animationStyleType", U(2)),
            ("interpolationType", U(1)),
            ("interpolationTime", F(1.0)),
        ]);
    }
    obj(&mut b, "LayoutComponentStyle", &style); // 2
    obj(&mut b, "Node", &[("name", S("keyed")), ("parentId", U(0))]); // 3
    obj(
        &mut b,
        "TextInput",
        &[("name", S("edit")), ("parentId", U(0)), ("text", S(""))],
    ); // 4
    if values {
        obj(
            &mut b,
            "DataBindContext",
            &[
                ("propertyKey", U(817)),
                ("sourcePathIds", Bytes(&[3, 4])),
                ("flags", U(2)),
            ],
        );
    }
    obj(&mut b, "FocusData", &[("parentId", U(4))]); // 5
    obj(
        &mut b,
        "Shape",
        &[("name", S("button")), ("parentId", U(0))],
    ); // 6
    obj(
        &mut b,
        "Rectangle",
        &[
            ("parentId", U(6)),
            ("width", F(40.0)),
            ("height", F(40.0)),
            ("x", F(20.0)),
            ("y", F(20.0)),
        ],
    ); // 7
    obj(&mut b, "Fill", &[("parentId", U(6))]); // 8
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(8)), ("colorValue", Color(0xffff0000))],
    ); // 9
    for (parent, role, label) in [(0, 9, "unit"), (4, 6, "field"), (6, 1, "button")] {
        obj(
            &mut b,
            "SemanticData",
            &[
                ("parentId", U(parent)),
                ("role", U(role)),
                ("label", S(label)),
            ],
        ); // 10 to 12
    }
    if transfers {
        obj(
            &mut b,
            "ScriptedDrawable",
            &[("parentId", U(0)), ("name", S("script"))],
        ); // 13
    }
    if kind == TransferNestedList {
        obj(
            &mut b,
            "ArtboardComponentList",
            &[("name", S("inner")), ("parentId", U(0))],
        );
    }
    if video {
        obj(
            &mut b,
            "Video",
            &[("name", S("clip")), ("parentId", U(0)), ("assetId", U(0))],
        );
    }
    timeline(&mut b, "walk", 3, 13, 0.0, 100.0);
    machine(&mut b, true);
    obj(
        &mut b,
        "StateMachineNumber",
        &[("name", S("hits")), ("value", F(0.0))],
    );
    obj(
        &mut b,
        "StateMachineListenerSingle",
        &[("targetId", U(6)), ("listenerTypeValue", U(2))],
    );
    obj(
        &mut b,
        "ListenerNumberChange",
        &[("inputId", U(0)), ("value", F(9.0))],
    );
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("viewModelId", U(2)),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    ); // 1
    bind(&mut b, 800, &[2, 0]);
    // (outgoing, incoming, outgoing flight, incoming flight, transfers)
    let t1: &[(u64, u64, u64, u64, bool)] = match kind {
        Duo | Unkeyed | TwoInCard | CopiesSized(_) | CopiesValues => &[(1, 2, 11, 12, false)],
        CopiesToBox => &[(1, 4, 11, 12, false)],
        Transfer
        | TransferElsewhere
        | TransferZoom
        | TransferWritten
        | TransferWrittenBound
        | TransferWrittenBoundOnB
        | TransferValues { .. }
        | TransferThree
        | TransferPlayed { .. }
        | TransferNestedList
        | TransferVideo
        | TransferSemantics
        | TransferSized(_) => &[(1, 2, 11, 11, true)],
        TransferTwoKeys => &[(1, 2, 11, 12, true)],
        CopiesOneKey => &[(1, 2, 11, 11, false)],
        TransferMixed => &[(1, 2, 11, 11, true), (3, 4, 13, 14, false)],
        TransferBox => &[(3, 4, 13, 13, true)],
    };
    let back: &[(u64, u64, u64, u64, bool)] = if transfers && kind != TransferBox {
        &[(2, 1, 12, 12, true)]
    } else if copies {
        if kind == CopiesToBox {
            &[(4, 1, 12, 11, false)]
        } else {
            &[(2, 1, 12, 11, false)]
        }
    } else {
        &[]
    };
    let mut next = 2;
    let third: &[(u64, u64, u64, u64, bool)] = if three { &[(2, 3, 13, 13, true)] } else { &[] };
    for (name, from, to, units) in [
        ("t1", "A", "B", t1),
        ("back", "B", "A", back),
        ("third", "B", "R2", third),
    ] {
        if units.is_empty() {
            continue;
        }
        let mut step_props = vec![
            ("parentId", U(0)),
            ("name", S(name)),
            ("fromArtboard", S(from)),
            ("toArtboard", S(to)),
        ];
        if transfers && name == "t1" {
            step_props.push(("flightAnimationId", U(0)));
        }
        obj(&mut b, "LiveStep", &step_props);
        let step = next;
        next += 1;
        for &(outgoing, incoming, outgoing_flight, incoming_flight, transfer) in units {
            let mut props = vec![
                ("parentId", U(step)),
                ("outgoingUnitKey", U(outgoing)),
                ("incomingUnitKey", U(incoming)),
                ("outgoingFlightKey", U(outgoing_flight)),
                ("incomingFlightKey", U(incoming_flight)),
            ];
            if transfer {
                props.push(("transfers", B(true)));
            }
            if kind == TransferZoom && name == "t1" {
                props.push(("zoom", U(1)));
            }
            obj(&mut b, "LiveStepUnit", &props);
            next += 1;
        }
    }
    machine(&mut b, false);
    if matches!(kind, Transfer | TransferElsewhere) {
        // Another component, of the same model and size: a CSS root and a
        // machine, nothing more. `Transfer` holds it for a binding to swap
        // in; no placement places it.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("unit y")),
                ("width", F(100.0)),
                ("height", F(80.0)),
                ("viewModelId", U(3)),
                ("styleId", U(2)),
                ("clip", B(false)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]);
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]);
        machine(&mut b, false);
    }
    b
}

/// `InPlaceFixture::Field`'s contents of Screen `screen`'s card, object 3,
/// from object 13 on.
fn field_card(b: &mut Vec<u8>, screen: &str) {
    use V::*;
    let own = screen.to_lowercase();
    obj(
        b,
        "TextInput",
        &[
            ("name", S(&format!("edit {own}"))),
            ("parentId", U(3)),
            ("text", S("")),
        ],
    ); // 13
    obj(b, "FocusData", &[("parentId", U(13))]); // 14
    obj(b, "Shape", &[("name", S("button")), ("parentId", U(3))]); // 15
    obj(
        b,
        "Rectangle",
        &[
            ("parentId", U(15)),
            ("width", F(40.0)),
            ("height", F(40.0)),
            ("x", F(20.0)),
            ("y", F(20.0)),
        ],
    ); // 16
    obj(b, "Fill", &[("parentId", U(15))]); // 17
    obj(
        b,
        "SolidColor",
        &[("parentId", U(17)), ("colorValue", Color(0xff33cc33))],
    ); // 18
    obj(
        b,
        "Video",
        &[
            ("name", S(&format!("clip {own}"))),
            ("parentId", U(3)),
            ("assetId", U(0)),
        ],
    ); // 19
    for (parent, role, label) in [(3, 9, "card"), (13, 6, "field"), (15, 1, "button")] {
        obj(
            b,
            "SemanticData",
            &[
                ("parentId", U(parent)),
                ("role", U(role)),
                ("label", S(label)),
            ],
        ); // 20 to 22
    }
    if screen == "B" {
        obj(
            b,
            "Video",
            &[
                ("name", S("plain")),
                ("parentId", U(0)),
                ("assetId", U(0)),
                ("x", F(300.0)),
                ("y", F(200.0)),
            ],
        ); // 23
    }
}

/// How the Screens of `driver_carry_fixture` hold their component uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverCarry {
    /// As the Nux compiler writes a use on a page row: the keyed element is
    /// the `NestedArtboardLayout` itself, whose own `LayoutCssStyle` child
    /// carries the flight key and the use's size, with its nested machine and
    /// no `instanceWidth` or `instanceHeight`.
    Use,
    /// Each use inside a keyed box of its size, the box's record carrying
    /// the flight key, the use's own record the same size and no flight key:
    /// the shape the older compiler publishes for a component.
    Boxed,
    /// `Boxed` on A and `Use` on B: t1 carries from a box into a use, back
    /// from a use into a box.
    Mixed,
    /// `Boxed`, with each use's own record also keyed, 21 on A and 22 on B
    /// for "unit" and 23 and 24 for "badge", keys no step names: the box's
    /// key is still the one a step carries through.
    InnerKeyed,
    /// `Mixed`, with A's box 60 wider and 20 taller than the use it holds:
    /// t1 carries from a box into a use whose root's size is not its box's.
    WideBoxToUse,
    /// `Use` on A and on B a box 60 wider and 20 taller than the use it
    /// holds: t1 carries from a use into such a box, back from it.
    UseToWideBox,
    /// `Use`, with the component's root turned 0.6 about its middle, and
    /// on B a green box [`CARRY_COVER`] after the uses, 10 by 10 at (195,
    /// 88): inside the turned root's bounds on B, outside its layout box.
    TurnedUse,
    /// `TurnedUse` with `Boxed`'s boxes.
    TurnedBoxed,
}

/// The local id of the fill's color in "other", a component of
/// `driver_carry_fixture` that no use places, for a binding to swap in.
pub const CARRY_OTHER_COLOR: usize = 6;

/// The color of the box `DriverCarry::TurnedUse` and `TurnedBoxed` put on
/// B over the turned root's corner.
pub const CARRY_COVER: u32 = 0xff00ff00;

/// Where `driver_carry_fixture`'s objects are, for a driver naming them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverCarryIds {
    /// The file-global ids of the page's artboard, Screen A's, Screen B's
    /// and the component's, as a path names an artboard.
    pub page: u32,
    pub a: u32,
    pub b: u32,
    pub unit: u32,
    /// The local ids, on A and on B, of the use "unit" that t1 and back
    /// carry, and of the use "badge" that t1 flies as two copies.
    pub unit_host: [usize; 2],
    pub badge_host: [usize; 2],
}

/// The local ids inside the component of `driver_carry_fixture`: its node
/// "keyed" (whose x its timeline "walk" moves from 0 to 100 over a second,
/// looping), its text field "edit", its rectangle (40 by 40) and the solid
/// color of the shape's fill (red).
pub const CARRY_KEYED: usize = 3;
pub const CARRY_EDIT: usize = 4;
pub const CARRY_RECT: usize = 7;
pub const CARRY_COLOR: usize = 9;

/// A driver page whose rows are Screens A and B, each holding two uses of
/// one component "unit": "unit" (60 by 40 on A, 100 by 80 on B, keyed 1 on A
/// and 2 on B) and "badge" (30 by 20, keyed 3 on A and 4 on B). A is a flex
/// row; B is one padded 150 on the left, so no point is on both Screens'
/// uses. Step t1 (A to B) carries "unit" as one instance through B's flight
/// record 11 and flies "badge" as two copies through B's records 13 and 14;
/// step back (B to A) carries "unit" through A's record 12. No record is
/// keyed by a timeline: a test sets each record's progress. Nothing is bound
/// to a view model, as a driver writes everything. The page's list is the
/// driver page's "rows" at local id [`DRIVER_ROWS`], its rows made from A
/// ([`DRIVER_A`]) or B ([`DRIVER_B`]). The file also holds "other", a
/// component no use places, for a binding to swap in
/// ([`CARRY_OTHER_COLOR`]).
pub fn driver_carry_fixture(kind: DriverCarry) -> Vec<u8> {
    driver_carry(kind, false, false).0
}

/// `driver_carry_fixture(kind)` with every flight record in Scale mode: each
/// copy keeps its own size and draws stretched to the blend of its ends'.
pub fn driver_carry_scaled_fixture(kind: DriverCarry) -> Vec<u8> {
    driver_carry(kind, true, false).0
}

/// `driver_carry_fixture(kind)` whose component eases its rectangle's width
/// ([`CARRY_RECT`]) over a second, linear, when a driver writes it: a
/// `PropertyTransition` record, the component's last object (local 10), so
/// every other object keeps its place.
pub fn driver_carry_transition_fixture(kind: DriverCarry) -> Vec<u8> {
    driver_carry(kind, false, true).0
}

/// Where `driver_carry_fixture(kind)`'s objects are.
pub fn driver_carry_ids(kind: DriverCarry) -> DriverCarryIds {
    driver_carry(kind, false, false).1
}

fn driver_carry(kind: DriverCarry, scaled: bool, transition: bool) -> (Vec<u8>, DriverCarryIds) {
    use V::*;
    let mut file = Records(b"RIVE".to_vec(), 0);
    for n in [7, 0, 0, 0] {
        var(&mut file.0, n);
    }
    let b = &mut file;
    b.put("Backboard", &[]);
    let page = b.put(
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    b.put("Node", &[("name", S("overlap")), ("parentId", U(0))]); // 1
    b.put(
        "ArtboardComponentList",
        &[
            ("name", S("rows")),
            ("parentId", U(1)),
            ("rowArtboardId", U(u64::from(DRIVER_A))),
            ("isPageRows", B(true)),
        ],
    ); // 2
    b.put(
        "KeyedRowArtboard",
        &[
            ("parentId", U(DRIVER_ROWS as u64)),
            ("artboardId", U(u64::from(DRIVER_B))),
        ],
    ); // 3
    // (name, from, to, units: (outgoing, incoming, outgoing flight, incoming
    // flight, transfers))
    let steps: [(&str, &str, &str, &[(u64, u64, u64, u64, bool)]); 2] = [
        (
            "t1",
            "A",
            "B",
            &[(1, 2, 11, 11, true), (3, 4, 13, 14, false)],
        ),
        ("back", "B", "A", &[(2, 1, 12, 12, true)]),
    ];
    let mut next = 4;
    for (name, from, to, units) in steps {
        let step = next;
        b.put(
            "LiveStep",
            &[
                ("parentId", U(0)),
                ("name", S(name)),
                ("fromArtboard", S(from)),
                ("toArtboard", S(to)),
            ],
        );
        next += 1;
        for &(outgoing, incoming, outgoing_flight, incoming_flight, transfers) in units {
            let mut unit = vec![
                ("parentId", U(step)),
                ("outgoingUnitKey", U(outgoing)),
                ("incomingUnitKey", U(incoming)),
                ("outgoingFlightKey", U(outgoing_flight)),
                ("incomingFlightKey", U(incoming_flight)),
            ];
            if transfers {
                unit.push(("transfers", B(true)));
            }
            b.put("LiveStepUnit", &unit);
            next += 1;
        }
    }
    b.put("StateMachine", &[("name", S("run"))]);

    // A use of the component at `id` under `parent`, keyed `key` unless 0
    // (`id` to `id + 2`): the host, its own record and its machine.
    let uses = |b: &mut Records, parent: u64, id: u64, name: &str, size: (f32, f32), key| {
        b.put(
            "NestedArtboardLayout",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("artboardId", U(3)),
            ],
        );
        let mut record = vec![
            ("parentId", U(id)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(size.0)),
            ("heightKind", U(1)),
            ("height", F(size.1)),
        ];
        if key != 0 {
            record.push(("flightKey", U(key)));
        }
        b.put("LayoutCssStyle", &record);
        b.put(
            "NestedStateMachine",
            &[("parentId", U(id)), ("animationId", U(0))],
        );
    };
    let mut screens = [0; 2];
    let (mut unit_host, mut badge_host) = ([0; 2], [0; 2]);
    for (at, screen) in ["A", "B"].into_iter().enumerate() {
        screens[at] = b.put(
            "Artboard",
            &[
                ("name", S(screen)),
                ("width", F(400.0)),
                ("height", F(300.0)),
                ("styleId", U(2)),
                ("clip", B(false)),
            ],
        ); // 0
        let mut root = vec![
            ("parentId", U(0)),
            ("display", U(1)),
            ("columnGap", F(10.0)),
        ];
        if screen == "B" {
            root.push(("paddingLeft", F(150.0)));
        }
        b.put("LayoutCssStyle", &root); // 1
        b.put("LayoutComponentStyle", &[("parentId", U(0))]); // 2
        let unit_size = if screen == "A" {
            (60.0, 40.0)
        } else {
            (100.0, 80.0)
        };
        let (unit_key, badge_key) = if screen == "A" { (1, 3) } else { (2, 4) };
        let boxed = match kind {
            DriverCarry::Use | DriverCarry::TurnedUse => false,
            DriverCarry::Boxed | DriverCarry::InnerKeyed | DriverCarry::TurnedBoxed => true,
            DriverCarry::Mixed | DriverCarry::WideBoxToUse => screen == "A",
            DriverCarry::UseToWideBox => screen == "B",
        };
        let wide = matches!(kind, DriverCarry::WideBoxToUse | DriverCarry::UseToWideBox);
        let mut id = 3;
        for (name, size, key) in [
            ("unit", unit_size, unit_key),
            ("badge", (30.0, 20.0), badge_key),
        ] {
            let parent = match boxed {
                false => 0,
                true => {
                    b.put(
                        "LayoutComponent",
                        &[
                            ("name", S(&format!("{name} box"))),
                            ("parentId", U(0)),
                            ("styleId", U(id + 1)),
                        ],
                    );
                    b.put("LayoutComponentStyle", &[("parentId", U(id))]);
                    b.put(
                        "LayoutCssStyle",
                        &[
                            ("parentId", U(id)),
                            ("flexShrink", F(0.0)),
                            ("widthKind", U(1)),
                            ("width", F(size.0 + if wide { 60.0 } else { 0.0 })),
                            ("heightKind", U(1)),
                            ("height", F(size.1 + if wide { 20.0 } else { 0.0 })),
                            ("flightKey", U(key)),
                        ],
                    );
                    id += 3;
                    id - 3
                }
            };
            if name == "unit" {
                unit_host[at] = id as usize;
            } else {
                badge_host[at] = id as usize;
            }
            let own_key = match (boxed, kind) {
                (false, _) => key,
                (true, DriverCarry::InnerKeyed) => key + 20,
                (true, _) => 0,
            };
            uses(b, parent, id, name, size, own_key);
            id += 3;
        }
        if screen == "B" && matches!(kind, DriverCarry::TurnedUse | DriverCarry::TurnedBoxed) {
            // A box painted green, after the uses: `id` to `id + 4`.
            b.put(
                "LayoutComponent",
                &[
                    ("name", S("cover")),
                    ("parentId", U(0)),
                    ("styleId", U(id + 1)),
                ],
            );
            b.put("LayoutComponentStyle", &[("parentId", U(id))]);
            let mut css = vec![("parentId", U(id))];
            css.extend(css_at(195.0, 88.0, 10.0, 10.0));
            b.put("LayoutCssStyle", &css);
            b.put("Fill", &[("parentId", U(id))]);
            b.put(
                "SolidColor",
                &[("parentId", U(id + 3)), ("colorValue", Color(CARRY_COVER))],
            );
        }
        // The step's flight records, on the Screen it arrives at.
        let keys: &[u64] = if screen == "A" { &[12] } else { &[11, 13, 14] };
        for &key in keys {
            b.put(
                "LiveFlight",
                &[
                    ("parentId", U(0)),
                    ("key", U(key)),
                    ("sizeMode", U(if scaled { 0 } else { 1 })),
                ],
            );
        }
    }
    let mut unit = vec![
        ("name", S("unit")),
        ("width", F(100.0)),
        ("height", F(80.0)),
        ("styleId", U(2)),
        ("clip", B(false)),
        ("defaultStateMachineId", U(0)),
    ];
    if matches!(kind, DriverCarry::TurnedUse | DriverCarry::TurnedBoxed) {
        unit.extend([
            ("originX", F(0.5)),
            ("originY", F(0.5)),
            ("rotation", F(0.6)),
        ]);
    }
    let unit = b.put("Artboard", &unit); // 0
    b.put("LayoutCssStyle", &[("parentId", U(0))]); // 1
    b.put("LayoutComponentStyle", &[("parentId", U(0))]); // 2
    b.put("Node", &[("name", S("keyed")), ("parentId", U(0))]); // 3
    b.put(
        "TextInput",
        &[("name", S("edit")), ("parentId", U(0)), ("text", S(""))],
    ); // 4
    b.put("FocusData", &[("parentId", U(4))]); // 5
    b.put("Shape", &[("name", S("button")), ("parentId", U(0))]); // 6
    b.put(
        "Rectangle",
        &[
            ("parentId", U(6)),
            ("width", F(40.0)),
            ("height", F(40.0)),
            ("x", F(20.0)),
            ("y", F(20.0)),
        ],
    ); // 7
    b.put("Fill", &[("parentId", U(6))]); // 8
    b.put(
        "SolidColor",
        &[("parentId", U(8)), ("colorValue", Color(0xffff0000))],
    ); // 9
    if transition {
        b.put(
            "PropertyTransition",
            &[
                ("parentId", U(CARRY_RECT as u64)),
                ("propertyKey", U(20)),
                ("duration", F(1.0)),
            ],
        ); // 10
    }
    // The walk and the machine that plays it.
    timeline(&mut b.0, "walk", CARRY_KEYED as u64, 13, 0.0, 100.0);
    machine(&mut b.0, true);
    // "other", a component no use places, for a binding to swap in.
    b.put(
        "Artboard",
        &[
            ("name", S("other")),
            ("width", F(50.0)),
            ("height", F(30.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    b.put("LayoutCssStyle", &[("parentId", U(0))]); // 1
    b.put("LayoutComponentStyle", &[("parentId", U(0))]); // 2
    b.put("Shape", &[("name", S("mark")), ("parentId", U(0))]); // 3
    b.put(
        "Rectangle",
        &[("parentId", U(3)), ("width", F(20.0)), ("height", F(20.0))],
    ); // 4
    b.put("Fill", &[("parentId", U(3))]); // 5
    b.put(
        "SolidColor",
        &[("parentId", U(5)), ("colorValue", Color(0xff00ffff))],
    ); // 6
    machine(&mut b.0, false);
    (
        file.0,
        DriverCarryIds {
            page,
            a: screens[0],
            b: screens[1],
            unit,
            unit_host,
            badge_host,
        },
    )
}

/// A file's bytes and how many records they hold, each record's file-global
/// id being its place among them.
struct Records(Vec<u8>, u32);
impl Records {
    /// Writes one record; its file-global id.
    fn put(&mut self, kind: &str, props: &[(&str, V<'_>)]) -> u32 {
        obj(&mut self.0, kind, props);
        self.1 += 1;
        self.1 - 1
    }
}

/// A text field pair as the compiler publishes it: a key per Screen, each
/// copy's unit holding its own unbound text field ("edit"), two flight keys
/// and no `transfers`.
pub fn text_field_pair_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            ..Options::default()
        },
    )
}
/// `fixture(2)` whose unit holds a nested "button" component with its own
/// stateful Button model. The button's machine keys its knob's x to 30, and a
/// two-way binding writes x back into the model's `value`, which starts at 0.
/// So every copy of the unit writes its own model on its first advance. The model also has `isset:value`,
/// the marker the SDKs pair with `value`. With `empty_screens`, the page's
/// screens list starts empty.
pub fn unit_writes_fixture(empty_screens: bool) -> Vec<u8> {
    build(
        2,
        Options {
            unit_writes: true,
            empty_screens,
            ..Options::default()
        },
    )
}
/// `fixture(2)` whose Screen B fires an "entered" event on entering its first
/// state. A listener on that event sets `entered` in B's model from 0 to 1.
pub fn entry_event_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            entry_event: true,
            ..Options::default()
        },
    )
}
/// `fixture(2)` whose Screens each have a trigger `go` in their model, as a
/// published Screen's `state.go`. Each Screen's machine has, after its own
/// layers, a layer "pulse" that waits in an idle state and plays the Screen's
/// timeline "pulse" when `go` fires, as an authored `when="state.go"` does.
/// The Unit model has a trigger `go` too (each slot's instance its own), and
/// the unit's machine a second layer "pulse" that plays "bob" when it fires.
pub fn row_trigger_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            row_trigger: true,
            ..Options::default()
        },
    )
}
/// Number, color, switched string and locally bound text on the same unit.
pub fn values_fixture(text_two_way: bool) -> Vec<u8> {
    build(
        2,
        Options {
            value_props: true,
            text_two_way,
            ..Options::default()
        },
    )
}
/// `values_fixture` plus a model-reference prop. The unit and each Screen
/// have `ref`, a view-model property pointing at a `Ref` instance, and each
/// Screen's slot binds it two-way. `Ref` has a second instance, `second`.
pub fn values_reference_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            value_props: true,
            reference_prop: true,
            ..Options::default()
        },
    )
}
pub fn two_version_values_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            value_props: true,
            two_versions: true,
            ..Options::default()
        },
    )
}
pub fn scripted_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            scripted: true,
            ..Options::default()
        },
    )
}
pub fn keyed_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            controls: true,
            keyed: true,
            ..Options::default()
        },
    )
}
/// `keyed_fixture` with a key that runs past 1: the flight's progress is
/// keyed 0 at frame 0, 1.25 at frame 30 and 1 at frame 60.
pub fn keyed_overshoot_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            controls: true,
            keyed: true,
            overshoot: true,
            ..Options::default()
        },
    )
}
/// Deliberately malformed published plans for import/prepare validation.
/// 1: unknown flight, 2: mismatched unit artboard, 3: duplicate flight key.
pub fn invalid_plan_fixture(kind: u8) -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            invalid_plan: kind,
            ..Options::default()
        },
    )
}
/// Two distinct mappings share both unit definitions but use four instances.
/// Kinds 4 to 6 deliberately overlap an incoming unit, outgoing unit or flight.
pub fn overlapping_plan_fixture(kind: u8) -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            overlapping_units: true,
            invalid_plan: kind,
            ..Options::default()
        },
    )
}
/// An explicit Unit model stored by the root scene rather than a Screen row.
pub fn root_owned_vm_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            page_unit: true,
            ..Options::default()
        },
    )
}
pub fn two_version_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            ..Options::default()
        },
    )
}
pub fn two_version_mixed_size_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            two_versions: true,
            scale: true,
            ..Options::default()
        },
    )
}
/// Record-free page using the SDK root naming contract.
pub fn record_free_page_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            ordinary: true,
            page_shape: true,
            ..Options::default()
        },
    )
}
/// A Rive-made `screens` page of two Screens, with `isPageRows` on its
/// `screens` list and on a keyed list "rows" of its own when `flagged`:
/// `record_free_page_fixture` when `record_free`, otherwise `fixture(2)`.
pub fn page_rows_screens_fixture(record_free: bool, flagged: bool) -> Vec<u8> {
    build(
        2,
        Options {
            ordinary: record_free,
            page_shape: record_free,
            page_rows: flagged,
            ..Options::default()
        },
    )
}
/// What a driver page holds: Screens A and B, rows of the page's keyed
/// list "rows" (local id [`DRIVER_ROWS`]) that a driver mounts by key, from
/// A ([`DRIVER_A`]) or B ([`DRIVER_B`]), with no model bound. The page's
/// steps and the Screens' records are another fixture's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverPage {
    /// `two_version_fixture`'s: t1 from A to B and back, each flying A's
    /// copy and B's in two flights, the records on B (11 to 14).
    TwoVersions,
    /// `flight_animation_fixture(FlightWindow::Whole)`'s: B's machine plays
    /// its entrance, which keys t1's records 11 and 12.
    Keyed,
    /// `same_key_copies_fixture`'s: both copies on unit key 1, B's
    /// entrance keying t1's crossfade.
    SameKeyCopies,
    /// `TwoVersions` with steps between two rows of A. Step `same`, from A
    /// to A, flies unit key 1 with records 21 (the leaving copy's) and 22
    /// (the arriving copy's); `same.reverse` flies it with 24 (leaving) and
    /// 23 (arriving). A holds the four records, and its first animation,
    /// "same flight", is `same`'s flight timeline: 21 fades from 1 to 0, 22
    /// from 0 to 1, both progressing from 0 to 1 over a second. A's machine
    /// plays it while its bool input "fly" is set, and otherwise nothing.
    SameComponent,
    /// `fixture(2)`'s: t1 and back each carry one instance (`transfers`).
    Transfers,
    /// `TwoVersions` with `transfers` set on units that name two flights:
    /// an invalid unit.
    InvalidUnit,
    /// `TwoVersions` with two flight records keyed 2 on A.
    DuplicateFlightKey,
    /// `ordinary_fixture(2)`'s: no steps, no records and no flight keys.
    RecordFree,
}
/// The driver page's list, as its root's local id.
pub const DRIVER_ROWS: usize = 2;
/// The artboards a driver page's rows are made from, as the file's
/// artboard indices.
pub const DRIVER_A: u32 = 1;
pub const DRIVER_B: u32 = 2;
/// A driver page (`isPageRows`) holding `kind`'s steps and Screens.
pub fn driver_page_fixture(kind: DriverPage) -> Vec<u8> {
    use DriverPage::*;
    build(
        2,
        Options {
            driver_page: true,
            two_versions: !matches!(kind, Transfers | RecordFree),
            ordinary: kind == RecordFree,
            same_key_copies: kind == SameKeyCopies,
            keyed: matches!(kind, Keyed | SameKeyCopies),
            flight_animation: (kind == Keyed).then_some(FlightWindow::Whole),
            same_component: kind == SameComponent,
            mark: (kind == InvalidUnit).then_some(true),
            invalid_plan: if kind == DuplicateFlightKey { 3 } else { 0 },
            ..Options::default()
        },
    )
}
pub fn ordinary_fixture(rows: usize) -> Vec<u8> {
    build(
        rows,
        Options {
            ordinary: true,
            ..Options::default()
        },
    )
}
pub fn scale_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            scale: true,
            ..Options::default()
        },
    )
}
pub fn paint_list_fixture() -> Vec<u8> {
    build(
        2,
        Options {
            paint_list: true,
            nested_list: true,
            ..Options::default()
        },
    )
}
/// R4 carries misplaced slots; named screens must not depend on default rows.
pub fn endpoint_shape_fixture(empty_screens: bool) -> Vec<u8> {
    build(
        5,
        Options {
            unnamed_screen: true,
            empty_screens,
            ..Options::default()
        },
    )
}
pub fn command_fixture(payload: &[u8]) -> Vec<u8> {
    build_with_script(2, Options::default(), Some(payload))
}
pub fn command_parity_fixture(payload: &[u8]) -> Vec<u8> {
    build_with_script(
        2,
        Options {
            parity_counter: true,
            ..Options::default()
        },
        Some(payload),
    )
}
fn build(rows: usize, options: Options) -> Vec<u8> {
    build_with_script(rows, options, None)
}
fn build_with_script(rows: usize, options: Options, script: Option<&[u8]>) -> Vec<u8> {
    let controls = options.controls;
    let semantics = options.semantics;
    use V::*;
    assert!(rows >= 1);
    // These options use fixed object ids on the default shapes.
    if options.unit_writes {
        assert!(
            !semantics
                && !options.nested_list
                && !options.paint_list
                && !options.two_versions
                && !options.scripted
                && script.is_none()
        );
    }
    if options.entry_event {
        assert!(
            rows >= 2
                && !options.value_props
                && !options.two_versions
                && !options.ordinary
                && !options.overlapping_units
                && !semantics
        );
    }
    if options.row_trigger {
        // `go` is the Screen model's property 1, and B's "pulse" is its
        // second timeline, after its entrance.
        assert!(
            rows >= 2
                && !options.value_props
                && !options.entry_event
                && !options.reference_prop
                && !options.keyed
                && !options.two_versions
                && !options.parity_counter
                && options.flight_animation.is_none()
        );
    }
    assert!(!options.same_key_copies || options.two_versions);
    // A driver page names its list "rows", which `page_rows` adds too, and
    // binds it to nothing.
    assert!(!options.driver_page || (!options.page_rows && rows == 2 && !options.empty_screens));
    // The steps between rows of A take the page's local ids 7 to 10, and
    // A's first animation and its machine.
    if options.same_component {
        assert!(
            options.two_versions
                && !options.same_key_copies
                && !options.overlapping_units
                && !options.page_unit
                && !options.paint_list
                && !options.follow_path
                && !options.row_trigger
        );
    }
    // The unit key and definition offset of B's copy with two versions.
    let (second_key, second_board) = if options.same_key_copies {
        (1, 0)
    } else {
        (2, 1)
    };
    // One instance flies unless the fixture asks for two versions.
    let transfers = options.mark.unwrap_or(!options.two_versions);
    let (t1_arriving_flight, back_arriving_flight) = if options.one_flight_key {
        (11, 14)
    } else {
        (12, 13)
    };
    // Screen models' `entered` number, after `offset`.
    let entered = 1;
    let button_view_model = rows as u64 + 2;
    let mut b = b"RIVE".to_vec();
    // A box composes its x, rotation and scale from 7.3 on.
    for n in [7, 5, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    let mut video_asset = vec![
        ("sourceKey", S("asset:mascot")),
        ("contentType", S("video/mp4")),
    ];
    if options.playing_video {
        video_asset.extend([("width", F(40.0)), ("height", F(40.0))]);
    }
    if script.is_none() {
        obj(&mut b, "VideoAsset", &video_asset);
    }
    if let Some(payload) = script {
        obj(
            &mut b,
            "ScriptAsset",
            &[("assetId", U(0)), ("name", S("MovingUnit"))],
        );
        obj(&mut b, "FileAssetContents", &[("bytes", Bytes(payload))]);
    }
    let mut unit = vec![("name", S("Unit"))];
    if options.globals {
        unit.push(("viewModelType", U(2)));
    }
    obj(&mut b, "ViewModel", &unit);
    for name in ["count", "prop"] {
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S(name))]);
    }
    if options.value_props {
        for (kind, name) in [
            ("ViewModelPropertyColor", "accent"),
            ("ViewModelPropertyString", "label"),
            ("ViewModelPropertyString", "text"),
        ] {
            obj(&mut b, kind, &[("name", S(name))]);
        }
    }
    // The model reference follows the value props: unit property 5, Screen
    // property 4. `Ref` is the view model after the page's.
    assert!(!options.reference_prop || options.value_props);
    let reference = (
        "ViewModelPropertyViewModel",
        [
            ("name", S("ref")),
            ("viewModelReferenceId", U(rows as u64 + 2)),
        ],
    );
    if options.reference_prop {
        obj(&mut b, reference.0, &reference.1);
    }
    if options.row_trigger {
        // Unit property 2.
        obj(&mut b, "ViewModelPropertyTrigger", &[("name", S("go"))]);
    }
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    for i in 0..2 {
        let value = if i == 0 {
            options.default_count.unwrap_or(0.0)
        } else {
            0.0
        };
        obj(
            &mut b,
            "ViewModelInstanceNumber",
            &[("viewModelPropertyId", U(i)), ("propertyValue", F(value))],
        );
    }
    if options.value_props {
        for (kind, id, value) in [
            ("ViewModelInstanceColor", 2, Color(0)),
            ("ViewModelInstanceString", 3, S("")),
            ("ViewModelInstanceString", 4, S("")),
        ] {
            obj(
                &mut b,
                kind,
                &[("viewModelPropertyId", U(id)), ("propertyValue", value)],
            );
        }
    }
    if options.reference_prop {
        obj(
            &mut b,
            "ViewModelInstanceViewModel",
            &[("viewModelPropertyId", U(5)), ("propertyValue", U(0))],
        );
    }
    if options.row_trigger {
        obj(
            &mut b,
            "ViewModelInstanceTrigger",
            &[("viewModelPropertyId", U(2)), ("propertyValue", U(0))],
        );
    }
    for i in 0..rows {
        let name = format!("Screen{i}");
        obj(&mut b, "ViewModel", &[("name", S(&name))]);
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S("offset"))]);
        if options.value_props {
            for (kind, name) in [
                ("ViewModelPropertyColor", "accent"),
                ("ViewModelPropertyString", "label"),
                ("ViewModelPropertyString", "text"),
            ] {
                obj(&mut b, kind, &[("name", S(name))]);
            }
        }
        if options.entry_event {
            obj(&mut b, "ViewModelPropertyNumber", &[("name", S("entered"))]);
        }
        if options.row_trigger {
            obj(&mut b, "ViewModelPropertyTrigger", &[("name", S("go"))]);
        }
        if options.reference_prop {
            obj(&mut b, reference.0, &reference.1);
        }
        obj(
            &mut b,
            "ViewModelInstance",
            &[("viewModelId", U(i as u64 + 1))],
        );
        obj(
            &mut b,
            "ViewModelInstanceNumber",
            &[
                ("viewModelPropertyId", U(0)),
                ("propertyValue", F(10.0 + i as f32 * 190.0)),
            ],
        );
        if options.value_props {
            for (kind, id, value) in [
                (
                    "ViewModelInstanceColor",
                    1,
                    Color(if i == 0 { 0x20406080 } else { 0xe0c0a080 }),
                ),
                (
                    "ViewModelInstanceString",
                    2,
                    S(if i == 0 { "outgoing" } else { "incoming" }),
                ),
                ("ViewModelInstanceString", 3, S("destination text")),
            ] {
                obj(
                    &mut b,
                    kind,
                    &[("viewModelPropertyId", U(id)), ("propertyValue", value)],
                );
            }
        }
        if options.entry_event {
            obj(
                &mut b,
                "ViewModelInstanceNumber",
                &[
                    ("viewModelPropertyId", U(entered)),
                    ("propertyValue", F(0.0)),
                ],
            );
        }
        if options.row_trigger {
            obj(
                &mut b,
                "ViewModelInstanceTrigger",
                &[("viewModelPropertyId", U(1)), ("propertyValue", U(0))],
            );
        }
        if options.reference_prop {
            obj(
                &mut b,
                "ViewModelInstanceViewModel",
                &[("viewModelPropertyId", U(4)), ("propertyValue", U(0))],
            );
        }
    }
    let mut page = vec![("name", S("Page"))];
    if options.globals {
        page.push(("viewModelType", U(2)));
    }
    obj(&mut b, "ViewModel", &page);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    if options.parity_counter {
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S("counter"))]);
    }

    obj(
        &mut b,
        "ViewModelInstance",
        &[("viewModelId", U(rows as u64 + 1))],
    );
    if options.parity_counter {
        obj(
            &mut b,
            "ViewModelInstanceNumber",
            &[("viewModelPropertyId", U(1)), ("propertyValue", F(0.0))],
        );
    }
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for i in 0..if options.empty_screens { 0 } else { rows } {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[
                ("viewModelId", U(i as u64 + 1)),
                ("viewModelInstanceId", U(0)),
            ],
        );
    }
    if options.unit_writes {
        obj(&mut b, "ViewModel", &[("name", S("Button"))]);
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S("value"))]);
        obj(
            &mut b,
            "ViewModelPropertyBoolean",
            &[("name", S("isset:value"))],
        );
        obj(
            &mut b,
            "ViewModelInstance",
            &[("viewModelId", U(button_view_model))],
        );
        obj(
            &mut b,
            "ViewModelInstanceNumber",
            &[("viewModelPropertyId", U(0)), ("propertyValue", F(0.0))],
        );
        obj(
            &mut b,
            "ViewModelInstanceBoolean",
            &[("viewModelPropertyId", U(1)), ("propertyValue", B(false))],
        );
    }
    if options.reference_prop {
        obj(&mut b, "ViewModel", &[("name", S("Ref"))]);
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S("n"))]);
        for (name, n) in [("first", 1.0), ("second", 2.0)] {
            obj(
                &mut b,
                "ViewModelInstance",
                &[("name", S(name)), ("viewModelId", U(rows as u64 + 2))],
            );
            obj(
                &mut b,
                "ViewModelInstanceNumber",
                &[("viewModelPropertyId", U(0)), ("propertyValue", F(n))],
            );
        }
    }
    obj(
        &mut b,
        "Artboard",
        &[
            (
                "name",
                S(if options.page_shape {
                    "$nuxie.page"
                } else {
                    "Page"
                }),
            ),
            ("width", F(800.0)),
            ("height", F(600.0)),
            ("viewModelId", U(rows as u64 + 1)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "Node",
        &[("name", S("overlap")), ("parentId", U(0))],
    ); // 1
    if options.parity_counter {
        obj(
            &mut b,
            "DataBindContext",
            &[
                ("propertyKey", U(13)),
                ("sourcePathIds", Bytes(&[rows as u8 + 1, 1])),
                ("flags", U(1)),
            ],
        );
    }
    let mut screens = vec![("name", S("screens")), ("parentId", U(1))];
    if options.page_rows {
        screens.push(("isPageRows", B(true)));
    }
    if options.driver_page {
        screens = vec![
            ("name", S("rows")),
            ("parentId", U(1)),
            ("rowArtboardId", U(u64::from(DRIVER_A))),
            ("isPageRows", B(true)),
        ];
    }
    obj(&mut b, "ArtboardComponentList", &screens); // 2
    if !options.driver_page {
        bind(&mut b, 800, &[rows as u8 + 1, 0]);
    }
    if rows > 1 && !options.ordinary {
        let mut step = vec![
            ("parentId", U(0)),
            ("name", S("t1")),
            ("fromArtboard", S("A")),
            ("toArtboard", S("B")),
        ];
        if options.flight_animation.is_some() {
            // B's entrance, its first animation.
            step.push((
                "flightAnimationId",
                U(if options.missing_animation { 7 } else { 0 }),
            ));
        }
        obj(&mut b, "LiveStep", &step); // 3
        let mut unit = vec![
            ("parentId", U(3)),
            (
                "incomingUnitKey",
                U(if options.two_versions { second_key } else { 1 }),
            ),
            ("outgoingUnitKey", U(1)),
            (
                "incomingFlightKey",
                U(if options.invalid_plan == 1 {
                    999
                } else if options.two_versions {
                    t1_arriving_flight
                } else {
                    2
                }),
            ),
            (
                "outgoingFlightKey",
                U(if options.two_versions { 11 } else { 2 }),
            ),
        ];
        if transfers {
            unit.push(("transfers", B(true)));
        }
        obj(&mut b, "LiveStepUnit", &unit);
        let mut step = vec![
            ("parentId", U(0)),
            ("name", S("back")),
            ("fromArtboard", S("B")),
            ("toArtboard", S("A")),
        ];
        if options.flight_animation.is_some() && options.two_versions {
            // B's "back flight", its second animation.
            step.push(("flightAnimationId", U(1)));
        }
        obj(&mut b, "LiveStep", &step); // 5
        let mut unit = vec![
            ("parentId", U(5)),
            ("incomingUnitKey", U(1)),
            (
                "outgoingUnitKey",
                U(if options.two_versions { second_key } else { 1 }),
            ),
            (
                "incomingFlightKey",
                U(if options.two_versions {
                    back_arriving_flight
                } else {
                    2
                }),
            ),
            (
                "outgoingFlightKey",
                U(if options.two_versions { 14 } else { 2 }),
            ),
        ];
        if transfers {
            unit.push(("transfers", B(true)));
        }
        obj(&mut b, "LiveStepUnit", &unit);
    }
    if options.same_component {
        // Steps between two rows of A: `same` names A's first animation as
        // its flight timeline.
        for (id, name, leaving, arriving, timeline) in [
            (7, "same", 21, 22, true),
            (9, "same.reverse", 24, 23, false),
        ] {
            let mut step = vec![
                ("parentId", U(0)),
                ("name", S(name)),
                ("fromArtboard", S("A")),
                ("toArtboard", S("A")),
            ];
            if timeline {
                step.push(("flightAnimationId", U(0)));
            }
            obj(&mut b, "LiveStep", &step); // 7, 9
            obj(
                &mut b,
                "LiveStepUnit",
                &[
                    ("parentId", U(id)),
                    ("incomingUnitKey", U(1)),
                    ("outgoingUnitKey", U(1)),
                    ("incomingFlightKey", U(arriving)),
                    ("outgoingFlightKey", U(leaving)),
                ],
            ); // 8, 10
        }
    }
    if options.overlapping_units {
        // Kinds 4 and 5 overlap one instance on purpose, so the overlap is
        // the only rule that can refuse them.
        let one_instance = matches!(options.invalid_plan, 4 | 5);
        obj(
            &mut b,
            "LiveStepUnit",
            &[
                ("parentId", U(3)),
                ("transfers", B(one_instance)),
                (
                    "incomingUnitKey",
                    U(if options.invalid_plan == 4 { 2 } else { 1 }),
                ),
                (
                    "outgoingUnitKey",
                    U(if options.invalid_plan == 5 { 1 } else { 2 }),
                ),
                (
                    "incomingFlightKey",
                    U(match options.invalid_plan {
                        4 => 13,
                        5 | 6 => 11,
                        _ => 14,
                    }),
                ),
                (
                    "outgoingFlightKey",
                    U(if options.invalid_plan == 5 { 11 } else { 13 }),
                ),
            ],
        );
    }
    if rows > 2 && !options.ordinary {
        obj(
            &mut b,
            "LiveStep",
            &[
                ("parentId", U(0)),
                ("name", S("third")),
                ("fromArtboard", S("B")),
                ("toArtboard", S("R2")),
            ],
        );
        obj(
            &mut b,
            "LiveStepUnit",
            &[
                ("parentId", U(7)),
                // Step "third" flies one instance.
                ("transfers", B(true)),
                ("incomingUnitKey", U(1)),
                ("outgoingUnitKey", U(1)),
                ("incomingFlightKey", U(3)),
                ("outgoingFlightKey", U(3)),
            ],
        );
    }
    // Non-flying rows still have compiler-authored zero-unit steps. Keep
    // their declarations eligible without depending on the default list.
    if !options.ordinary {
        for i in 3..rows - usize::from(options.unnamed_screen) {
            obj(
                &mut b,
                "LiveStep",
                &[
                    ("parentId", U(0)),
                    ("name", S(&format!("cut{i}"))),
                    ("fromArtboard", S("A")),
                    ("toArtboard", S(&format!("R{i}"))),
                ],
            );
        }
    }
    if options.page_unit {
        slot_with_props(&mut b, 0, 7, "root unit", rows as u64 + 1, None);
    }
    if options.paint_list {
        obj(&mut b, "Shape", &[("parentId", U(0))]); // 7
        obj(
            &mut b,
            "Rectangle",
            &[("parentId", U(7)), ("width", F(100.0)), ("height", F(80.0))],
        ); // 8
        obj(&mut b, "Fill", &[("parentId", U(7))]); // 9
        obj(
            &mut b,
            "PaintImage",
            &[
                ("name", S("painted")),
                ("parentId", U(9)),
                ("artboardId", U(rows as u64 + 1)),
            ],
        ); // 10
    }
    if options.follow_path {
        obj(&mut b, "Shape", &[("name", S("route")), ("parentId", U(0))]); // 7
        obj(
            &mut b,
            "PointsPath",
            &[("parentId", U(7)), ("isClosed", B(false))],
        ); // 8
        for (x, y) in [(0.0, 0.0), (100.0, 0.0), (100.0, 200.0)] {
            obj(
                &mut b,
                "StraightVertex",
                &[("parentId", U(8)), ("x", F(x)), ("y", F(y))],
            );
        }
        obj(
            &mut b,
            "ListFollowPathConstraint",
            &[
                ("parentId", U(2)),
                ("targetId", U(7)),
                ("distance", F(0.15)),
                ("distanceEnd", F(0.85)),
                ("orient", B(true)),
            ],
        );
    }
    if options.page_rows {
        obj(
            &mut b,
            "ArtboardComponentList",
            &[
                ("name", S("rows")),
                ("parentId", U(1)),
                ("rowArtboardId", U(1)),
                ("isPageRows", B(true)),
            ],
        );
    }
    if options.driver_page {
        // The list also makes rows from B.
        obj(
            &mut b,
            "KeyedRowArtboard",
            &[
                ("parentId", U(DRIVER_ROWS as u64)),
                ("artboardId", U(u64::from(DRIVER_B))),
            ],
        );
    }
    if options.parity_counter {
        timeline(&mut b, "counter", 1, 13, 0.0, 100.0);
    }
    machine(&mut b, options.parity_counter);
    for i in 0..rows {
        let name = if i == 0 {
            "A".to_owned()
        } else if i == 1 {
            "B".to_owned()
        } else {
            format!("R{i}")
        };
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(&name)),
                ("width", F(800.0)),
                ("height", F(600.0)),
                ("viewModelId", U(i as u64 + 1)),
                ("styleId", U(2)),
                ("clip", B(false)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
        let parent = if i == 0 { "card" } else { "header" };
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S(parent)),
                ("parentId", U(0)),
                ("styleId", U(4)),
                ("x", F(if i == 0 { 10.0 } else { 200.0 })),
            ],
        ); // 3
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
        let mut css = vec![("parentId", U(3))];
        css.extend(css_at(0.0, 0.0, 300.0, 200.0));
        if i == 1 {
            // B clips the unit at rest.
            css.extend([("overflowX", U(2)), ("overflowY", U(2))]);
        }
        obj(&mut b, "LayoutCssStyle", &css); // 5
        let unit_key = if options.ordinary {
            0
        } else if options.two_versions && i == 1 {
            second_key
        } else {
            1
        };
        keyed_box(&mut b, 3, 6, "mascot box", 5.0, unit_key); // 6 to 8
        let host_id = 9;
        slot(
            &mut b,
            6,
            host_id,
            "mascot",
            rows as u64 + 1 + second_board * u64::from(options.two_versions && i == 1),
            i as u8 + 1,
            options.value_props,
            options.text_two_way,
            options.reference_prop,
            options.row_trigger,
        );
        let slot_width = (if options.value_props { 9 } else { 6 })
            + u64::from(options.reference_prop)
            + u64::from(options.row_trigger);
        let mut next = host_id + slot_width;
        // As the compiler writes them, in key order: each step's lower copy,
        // then its upper one, Screen B's own both ways. Step t1's flight
        // records: its leaving copy's (key 11), then its arriving copy's (key
        // 12).
        let mut flight_records = Vec::new();
        // Step back's: its arriving copy's (key 13), then its leaving
        // copy's (key 14).
        let mut back_records = Vec::new();
        // A's records of `same` and `same.reverse`: keys 21 to 24.
        let mut same_records = Vec::new();
        if options.two_versions {
            for (j, version) in [1, 2, 1, 2].into_iter().enumerate() {
                obj(
                    &mut b,
                    "LiveFlight",
                    &[
                        ("parentId", U(0)),
                        (
                            "key",
                            U(i as u64 * 10
                                + if options.invalid_plan == 3 && j == 0 {
                                    2
                                } else {
                                    [1, 2, 3, 4][j]
                                }),
                        ),
                        (
                            "sizeMode",
                            U(if options.scale && version == 2 { 0 } else { 1 }),
                        ),
                    ],
                );
                if j < 2 {
                    flight_records.push(next);
                } else {
                    back_records.push(next);
                }
                next += 1;
            }
            // Steps `same` and `same.reverse`'s records, on A.
            if options.same_component && i == 0 {
                for key in 21..=24 {
                    obj(
                        &mut b,
                        "LiveFlight",
                        &[("parentId", U(0)), ("key", U(key)), ("sizeMode", U(1))],
                    );
                    same_records.push(next);
                    next += 1;
                }
            }
        } else if !options.ordinary {
            obj(
                &mut b,
                "LiveFlight",
                &[
                    ("parentId", U(0)),
                    ("key", U(i as u64 + 1)),
                    ("sizeMode", U(if options.scale { 0 } else { 1 })),
                    ("progress", F(if controls { 0.25 } else { 0.0 })),
                    ("pathX", F(if controls { 7.0 } else { 0.0 })),
                    ("pathY", F(if controls { 11.0 } else { 0.0 })),
                ],
            );
            flight_records.push(next);
            next += 1;
        }
        if options.overlapping_units {
            let key = if i == 0 { 2 } else { 1 };
            keyed_box(&mut b, 3, next, "second box", 75.0, key);
            slot(
                &mut b,
                next,
                next + 3,
                "second unit",
                rows as u64 + key,
                i as u8 + 1,
                options.value_props,
                options.text_two_way,
                options.reference_prop,
                options.row_trigger,
            );
            next += 3 + slot_width;
        }
        if semantics {
            obj(
                &mut b,
                "SemanticData",
                &[
                    ("parentId", U(host_id)),
                    ("role", U(9)),
                    ("label", S("slot")),
                ],
            );
            next += 1;
        }
        // Screen B's "entered" event, the next object.
        let event_id = next;
        if options.entry_event && i == 1 {
            obj(
                &mut b,
                "Event",
                &[("name", S("entered")), ("parentId", U(0))],
            );
        }
        if i == 1 {
            timeline(&mut b, "entrance", 3, 13, 200.0, 300.0);
            if options.keyed && options.two_versions {
                // Step t1's crossfade: the leaving copy's flight (key 11)
                // fades out from 1 to 0 and the arriving copy's (key 12) in
                // from 0 to 1, both progressing from 0 to 1.
                for (record, fade) in flight_records.iter().zip([(1.0, 0.0), (0.0, 1.0)]) {
                    obj(&mut b, "KeyedObject", &[("objectId", U(*record))]);
                    match options.flight_animation {
                        // With a path x from 0 to 12, all in the window.
                        Some(window) => {
                            for (property, (from, to)) in
                                [(62033, (0.0, 1.0)), (62036, fade), (62034, (0.0, 12.0))]
                            {
                                window_track(&mut b, property, from, to, window);
                            }
                        }
                        None => {
                            linear_track(&mut b, 62033, 0.0, 1.0);
                            linear_track(&mut b, 62036, fade.0, fade.1);
                        }
                    }
                }
            }
            if options.keyed && !options.two_versions {
                obj(&mut b, "KeyedObject", &[("objectId", U(flight_records[0]))]);
                obj(&mut b, "KeyedProperty", &[("propertyKey", U(62033))]);
                obj(
                    &mut b,
                    "KeyFrameDouble",
                    &[
                        ("frame", U(0)),
                        ("value", F(0.0)),
                        ("interpolationType", U(1)),
                    ],
                );
                if options.overshoot {
                    obj(
                        &mut b,
                        "KeyFrameDouble",
                        &[
                            ("frame", U(30)),
                            ("value", F(1.25)),
                            ("interpolationType", U(1)),
                        ],
                    );
                }
                obj(
                    &mut b,
                    "KeyFrameDouble",
                    &[
                        ("frame", U(60)),
                        ("value", F(1.0)),
                        ("interpolationType", U(1)),
                    ],
                );
                // The compiler keys no fade on a unit that transfers.
                if options.flight_animation.is_none() {
                    obj(&mut b, "KeyedProperty", &[("propertyKey", U(62036))]);
                    for (frame, value) in [(0, 0.0), (60, 1.0)] {
                        obj(
                            &mut b,
                            "KeyFrameDouble",
                            &[
                                ("frame", U(frame)),
                                ("value", F(value)),
                                ("interpolationType", U(1)),
                            ],
                        );
                    }
                }
            }
            if options.flight_animation.is_some() && options.two_versions {
                // Step back's flight timeline, B's second animation: the
                // arriving copy's flight held at 1 and the leaving copy's
                // fading from 1 to 0, both progressing from 0 to 1.
                obj(
                    &mut b,
                    "LinearAnimation",
                    &[
                        ("name", S("back flight")),
                        ("fps", U(60)),
                        ("duration", U(60)),
                    ],
                );
                for (record, held) in back_records.iter().zip([true, false]) {
                    obj(&mut b, "KeyedObject", &[("objectId", U(*record))]);
                    linear_track(&mut b, 62033, 0.0, 1.0);
                    if held {
                        hold_track(&mut b, 62036, 1.0);
                    } else {
                        linear_track(&mut b, 62036, 1.0, 0.0);
                    }
                }
            }
        }
        if options.row_trigger {
            // The Screen's own node, moved 50 to the right.
            let x = if i == 0 { 10.0 } else { 200.0 };
            timeline(&mut b, "pulse", 3, 13, x, x + 50.0);
        }
        if !same_records.is_empty() {
            // Step `same`'s flight timeline, A's first animation: the
            // leaving copy's flight (key 21) fades from 1 to 0 and the
            // arriving copy's (key 22) from 0 to 1, both progressing from 0
            // to 1.
            obj(
                &mut b,
                "LinearAnimation",
                &[
                    ("name", S("same flight")),
                    ("fps", U(60)),
                    ("duration", U(60)),
                ],
            );
            for (record, fade) in same_records.iter().zip([(1.0, 0.0), (0.0, 1.0)]) {
                obj(&mut b, "KeyedObject", &[("objectId", U(*record))]);
                linear_track(&mut b, 62033, 0.0, 1.0);
                linear_track(&mut b, 62036, fade.0, fade.1);
            }
            // A's machine plays it while "fly" is set: a host sets it on the
            // row whose half carries the flight.
            obj(&mut b, "StateMachine", &[("name", S("run"))]);
            obj(&mut b, "StateMachineBool", &[("name", S("fly"))]);
            obj(&mut b, "StateMachineLayer", &[("name", S("fly"))]);
            obj(&mut b, "EntryState", &[]); // 0
            obj(&mut b, "StateTransition", &[("stateToId", U(1))]);
            obj(
                &mut b,
                "TransitionBoolCondition",
                &[("inputId", U(0)), ("opValue", U(0))],
            );
            obj(&mut b, "AnimationState", &[("animationId", U(0))]); // 1
        } else {
            machine(&mut b, i == 1);
        }
        if options.row_trigger {
            pulse_layer(&mut b, &[i as u8 + 1, 1], u64::from(i == 1));
        }
        if options.entry_event && i == 1 {
            // Fired as the machine enters "entrance", the state written just
            // before it. The listener's view-model change sets `entered` to 1.
            obj(
                &mut b,
                "StateMachineFireEvent",
                &[("eventId", U(event_id)), ("occursValue", U(0))],
            );
            obj(
                &mut b,
                "StateMachineListenerSingle",
                &[
                    ("targetId", U(0)),
                    ("listenerTypeValue", U(5)),
                    ("eventId", U(event_id)),
                ],
            );
            obj(
                &mut b,
                "BindablePropertyNumber",
                &[("propertyValue", F(1.0))],
            );
            obj(
                &mut b,
                "DataBindContext",
                &[
                    (
                        "propertyKey",
                        U(key("BindablePropertyNumber", "propertyValue").into()),
                    ),
                    ("sourcePathIds", Bytes(&[i as u8 + 1, entered as u8])),
                    ("flags", U(1)),
                ],
            );
            obj(&mut b, "ListenerViewModelChange", &[]);
        }
    }
    for version in 0..if options.two_versions || options.paint_list {
        2
    } else {
        1
    } {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(if version == 0 { "mascot" } else { "mascot B" })),
                ("styleId", U(9)),
                ("width", F(100.0)),
                ("height", F(80.0)),
                ("viewModelId", U(0)),
                ("clip", B(false)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(&mut b, "Node", &[("name", S("keyed")), ("parentId", U(0))]); // 1
        obj(
            &mut b,
            "TextInput",
            &[("name", S("edit")), ("parentId", U(0)), ("text", S(""))],
        ); // 2
        if options.value_props {
            obj(
                &mut b,
                "DataBindContext",
                &[
                    ("propertyKey", U(817)),
                    ("sourcePathIds", Bytes(&[0, 4])),
                    ("flags", U(2)),
                ],
            );
        }
        // One visible rectangle makes draw counts concrete, not host-loop counters.
        obj(
            &mut b,
            "Shape",
            &[("name", S("button")), ("parentId", U(0))],
        ); // 3
        obj(
            &mut b,
            "Rectangle",
            &[
                ("parentId", U(3)),
                ("width", F(40.0)),
                ("height", F(40.0)),
                ("x", F(20.0)),
                ("y", F(20.0)),
            ],
        ); // 4
        obj(&mut b, "Fill", &[("parentId", U(3))]); // 5
        obj(
            &mut b,
            "SolidColor",
            &[
                ("parentId", U(5)),
                (
                    "colorValue",
                    Color(if version == 0 { 0xffff0000 } else { 0xff0000ff }),
                ),
            ],
        ); // 6
        let mut video = vec![("name", S("clip")), ("parentId", U(0)), ("assetId", U(0))];
        if options.playing_video {
            video.extend([
                ("autoplay", U(1)),
                ("paused", B(false)),
                ("position", F(2.5)),
            ]);
        }
        if script.is_some() {
            obj(&mut b, "Node", &[("name", S("clip")), ("parentId", U(0))]);
        } else {
            obj(&mut b, "Video", &video);
        }
        obj(&mut b, "FocusData", &[("parentId", U(2))]);
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 9
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S("reflow")),
                ("parentId", U(0)),
                ("width", F(100.0)),
                ("height", F(10.0)),
                ("styleId", U(11)),
            ],
        ); // 10
        obj(
            &mut b,
            "LayoutComponentStyle",
            &[("parentId", U(10)), ("layoutWidthScaleType", U(1))],
        ); // 11
        if options.unit_writes {
            // A nested component with its own stateful Button model, which
            // lives and dies with this copy of the unit.
            obj(
                &mut b,
                "NestedArtboard",
                &[
                    ("name", S("button")),
                    ("parentId", U(0)),
                    ("artboardId", U(rows as u64 + 2)),
                    ("isStateful", B(true)),
                ],
            ); // 12
            obj(
                &mut b,
                "NestedStateMachine",
                &[("parentId", U(12)), ("animationId", U(0))],
            ); // 13
            obj(
                &mut b,
                "ViewModelInstance",
                &[("viewModelId", U(button_view_model)), ("parentId", U(12))],
            ); // 14
            obj(
                &mut b,
                "ViewModelInstanceNumber",
                &[
                    ("parentId", U(14)),
                    ("viewModelPropertyId", U(0)),
                    ("propertyValue", F(0.0)),
                ],
            ); // 15
            obj(
                &mut b,
                "ViewModelInstanceBoolean",
                &[
                    ("parentId", U(14)),
                    ("viewModelPropertyId", U(1)),
                    ("propertyValue", B(false)),
                ],
            ); // 16
        }

        if semantics {
            for (parent, role, label) in [
                (0, 9, "mascot unit"),
                (2, 6, "mascot field"),
                (3, 1, "mascot button"),
            ] {
                obj(
                    &mut b,
                    "SemanticData",
                    &[
                        ("parentId", U(parent)),
                        ("role", U(role)),
                        ("label", S(label)),
                    ],
                );
            }
        }
        if options.nested_list {
            obj(
                &mut b,
                "ArtboardComponentList",
                &[("name", S("inner")), ("parentId", U(0))],
            );
        }
        if options.paint_list {
            // Ordinary paint content has no Page.screens. Ignore even a
            // malformed plan there before validating supported Page plans.
            obj(
                &mut b,
                "LiveStep",
                &[
                    ("parentId", U(0)),
                    ("name", S("ignored")),
                    ("fromArtboard", S("A")),
                    ("toArtboard", S("B")),
                ],
            ); // 13, after inner
            for _ in 0..2 {
                obj(
                    &mut b,
                    "LiveStepUnit",
                    &[
                        ("parentId", U(13)),
                        ("transfers", B(true)),
                        ("incomingUnitKey", U(1)),
                        ("outgoingUnitKey", U(1)),
                        ("incomingFlightKey", U(1)),
                        ("outgoingFlightKey", U(1)),
                    ],
                );
            }
        }
        if script.is_some() {
            obj(
                &mut b,
                "ScriptedDrawable",
                &[
                    ("parentId", U(0)),
                    ("name", S("script")),
                    ("scriptAssetId", U(0)),
                ],
            ); // 12
            obj(
                &mut b,
                "ScriptInputNumber",
                &[
                    ("parentId", U(12)),
                    ("name", S("value")),
                    ("propertyValue", F(0.0)),
                ],
            );
            bind(
                &mut b,
                key("ScriptInputNumber", "propertyValue").into(),
                &[0, 1],
            );
        }
        if options.scripted {
            obj(
                &mut b,
                "ScriptedDrawable",
                &[("parentId", U(0)), ("name", S("script"))],
            );
        }
        timeline(&mut b, "walk", 1, 13, 0.0, 100.0);
        timeline(&mut b, "bob", 1, 14, 0.0, 100.0);
        machine(&mut b, true);
        obj(
            &mut b,
            "StateMachineNumber",
            &[("name", S("hits")), ("value", F(0.0))],
        );
        obj(
            &mut b,
            "StateMachineListenerSingle",
            &[("targetId", U(3)), ("listenerTypeValue", U(2))],
        );
        obj(
            &mut b,
            "ListenerNumberChange",
            &[("inputId", U(0)), ("value", F(9.0))],
        );
        if options.row_trigger {
            // The unit's own `go`, playing "bob".
            pulse_layer(&mut b, &[0, 2], 1);
        }
    }
    if options.unit_writes {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("button")),
                ("width", F(40.0)),
                ("height", F(40.0)),
                ("viewModelId", U(button_view_model)),
                ("clip", B(false)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(
            &mut b,
            "Node",
            &[("name", S("knob")), ("parentId", U(0)), ("x", F(0.0))],
        ); // 1
        // Two-way: the machine's key on x writes the model's `value`.
        obj(
            &mut b,
            "DataBindContext",
            &[
                ("propertyKey", U(13)),
                ("sourcePathIds", Bytes(&[button_view_model as u8, 0])),
                ("flags", U(2)),
            ],
        );
        // The first key, 30, differs from the model's 0.
        timeline(&mut b, "press", 1, 13, 30.0, 30.0);
        machine(&mut b, true);
    }
    b
}

/// A content-sized Screen, its CSS placement "item" above a spacer, followed
/// in the page's list by a fixed-size row.
pub fn shared_layout_fixture() -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    for (model, name) in ["ItemScreen", "Sibling", "SharedPage"]
        .into_iter()
        .enumerate()
    {
        obj(&mut b, "ViewModel", &[("name", S(name))]);
        if name == "SharedPage" {
            obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
        }
        obj(
            &mut b,
            "ViewModelInstance",
            &[("viewModelId", U(model as u64))],
        );
        if name == "SharedPage" {
            obj(
                &mut b,
                "ViewModelInstanceList",
                &[("viewModelPropertyId", U(0))],
            );
            for id in [0, 1] {
                obj(
                    &mut b,
                    "ViewModelInstanceListItem",
                    &[("viewModelId", U(id)), ("viewModelInstanceId", U(0))],
                );
            }
        }
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("ItemScreen")),
            ("viewModelId", U(0)),
            ("width", F(400.0)),
            ("height", F(80.0)),
            ("styleId", U(1)),
            ("clip", B(false)),
        ],
    );
    obj(
        &mut b,
        "LayoutComponentStyle",
        &[
            ("parentId", U(0)),
            ("layoutHeightScaleType", U(2)),
            ("flexDirectionValue", U(0)),
        ],
    ); // 1: Hug the Screen's rows
    obj(
        &mut b,
        "NestedArtboardLayout",
        &[
            ("name", S("item")),
            ("parentId", U(0)),
            ("artboardId", U(1)),
            ("instanceWidth", F(60.0)),
            ("instanceHeight", F(40.0)),
            ("isStateful", B(true)),
        ],
    ); // 2
    obj(
        &mut b,
        "NestedStateMachine",
        &[("parentId", U(2)), ("animationId", U(0))],
    ); // 3
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(2)),
            ("boxSizing", U(1)),
            ("widthKind", U(1)),
            ("width", F(60.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 4
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("spacer")),
            ("parentId", U(0)),
            ("width", F(20.0)),
            ("height", F(30.0)),
            ("styleId", U(6)),
        ],
    ); // 5: the next row in the Screen
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(5))]); // 6
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("unit")),
            ("width", F(100.0)),
            ("height", F(80.0)),
            ("styleId", U(2)),
            ("defaultStateMachineId", U(0)),
            ("clip", B(false)),
        ],
    );
    obj(&mut b, "Node", &[("name", S("clock")), ("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    // A CSS unit, so the placement's item record sizes and places it.
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 3
    timeline(&mut b, "clock", 1, 13, 0.0, 100.0);
    machine(&mut b, true);

    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Sibling")),
            ("viewModelId", U(1)),
            ("width", F(400.0)),
            ("height", F(40.0)),
            ("styleId", U(2)),
            ("defaultStateMachineId", U(0)),
            ("clip", B(false)),
        ],
    );
    obj(&mut b, "Node", &[("name", S("clock")), ("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(
        &mut b,
        "Shape",
        &[("name", S("target")), ("parentId", U(0))],
    ); // 3
    obj(
        &mut b,
        "Rectangle",
        &[
            ("parentId", U(3)),
            ("width", F(20.0)),
            ("height", F(20.0)),
            ("x", F(10.0)),
            ("y", F(10.0)),
        ],
    ); // 4
    obj(&mut b, "Fill", &[("parentId", U(3))]); // 5
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(5)), ("colorValue", Color(0xff123456))],
    ); // 6
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("widthKind", U(1)),
            ("width", F(400.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
            ("flexShrink", F(0.0)),
        ],
    );
    timeline(&mut b, "clock", 1, 13, 0.0, 100.0);
    machine(&mut b, true);
    obj(
        &mut b,
        "StateMachineNumber",
        &[("name", S("hits")), ("value", F(0.0))],
    );
    obj(
        &mut b,
        "StateMachineListenerSingle",
        &[("targetId", U(3)), ("listenerTypeValue", U(2))],
    );
    obj(
        &mut b,
        "ListenerNumberChange",
        &[("inputId", U(0)), ("value", F(9.0))],
    );

    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("SharedPage")),
            ("viewModelId", U(2)),
            ("width", F(400.0)),
            ("height", F(600.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    ); // 1
    bind(&mut b, 800, &[2, 0]);
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    );
    obj(
        &mut b,
        "LiveStep",
        &[
            ("parentId", U(0)),
            ("name", S("shared")),
            ("fromArtboard", S("ItemScreen")),
            ("toArtboard", S("Sibling")),
        ],
    );
    machine(&mut b, false);
    b
}
/// One Screen with two placements of a CSS unit, both with a CSS item record
/// that carries a flight key, and a box between them.
pub fn hosted_css_layout_fixture() -> Vec<u8> {
    build_layout_fixture(false)
}
/// `hosted_css_layout_fixture`, with the unit artboard turned 0.35 rad in
/// the file about its own center, and no placement `ComponentOrigin`.
pub fn css_turned_fixture() -> Vec<u8> {
    build_layout_fixture(true)
}
fn build_layout_fixture(turned: bool) -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(&mut b, "ViewModel", &[("name", S("LayoutScreen"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    obj(&mut b, "ViewModel", &[("name", S("LayoutPage"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(1))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    obj(
        &mut b,
        "ViewModelInstanceListItem",
        &[("viewModelId", U(0)), ("viewModelInstanceId", U(0))],
    );
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("LayoutScreen")),
            ("viewModelId", U(0)),
            ("width", F(800.0)),
            ("height", F(600.0)),
            ("styleId", U(1)),
            ("clip", B(false)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutComponentStyle",
        &[("parentId", U(0)), ("flexDirectionValue", U(2))],
    ); // 1
    obj(
        &mut b,
        "NestedArtboardLayout",
        &[
            ("name", S("source")),
            ("parentId", U(0)),
            ("artboardId", U(1)),
            ("instanceWidth", F(150.0)),
            ("instanceHeight", F(80.0)),
        ],
    ); // 2
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("sibling")),
            ("parentId", U(0)),
            ("width", F(20.0)),
            ("height", F(80.0)),
            ("styleId", U(4)),
        ],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "NestedArtboardLayout",
        &[
            ("name", S("destination")),
            ("parentId", U(0)),
            ("artboardId", U(1)),
        ],
    ); // 5
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    );
    for (key, (host, width, left)) in [(2, 260.0, 36.0), (5, 300.0, 56.0)].into_iter().enumerate() {
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(host)),
                ("widthKind", U(1)),
                ("width", F(width)),
                ("heightKind", U(1)),
                ("height", F(108.0)),
                ("marginLeft", F(left)),
                ("flightKey", U(key as u64 + 1)),
            ],
        );
    }
    if !turned {
        // Different native origins exercise borrowed-host dirt on every move.
        for (host, origin) in [(2, 0.5), (5, 0.25)] {
            obj(
                &mut b,
                "ComponentOrigin",
                &[
                    ("parentId", U(host)),
                    ("originX", F(origin)),
                    ("originY", F(origin)),
                ],
            );
        }
    }
    let mut unit = vec![
        ("name", S("unit")),
        ("width", F(100.0)),
        ("height", F(80.0)),
        ("styleId", U(2)),
        ("clip", B(false)),
    ];
    if turned {
        unit.extend([
            ("rotation", F(0.35)),
            ("originX", F(0.5)),
            ("originY", F(0.5)),
        ]);
    }
    obj(&mut b, "Artboard", &unit);
    obj(&mut b, "Node", &[("name", S("inside")), ("parentId", U(0))]);
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]);
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("LayoutPage")),
            ("viewModelId", U(1)),
            ("width", F(400.0)),
            ("height", F(100.0)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    );
    bind(&mut b, 800, &[1, 0]);
    obj(
        &mut b,
        "LiveStep",
        &[
            ("parentId", U(0)),
            ("name", S("layout")),
            ("fromArtboard", S("LayoutScreen")),
            ("toArtboard", S("LayoutScreen")),
        ],
    );
    machine(&mut b, false);
    b
}

/// Two CSS Screens, A and B. Each holds a keyed placement of one unit, 100 by 60
/// at (36, 20), then a later 200 by 100 flow box 30 points up into it. The
/// unit is turned at rest about its center, so wherever it is
/// placed, it is a CSS stacking context.
pub fn css_two_screen_stacking_fixture() -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    for name in ["A", "B"] {
        obj(&mut b, "ViewModel", &[("name", S(name))]);
    }
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(1))]);
    obj(&mut b, "ViewModel", &[("name", S("StackingPage"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(2))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for model in [0, 1] {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(model)), ("viewModelInstanceId", U(0))],
        );
    }
    for (model, name) in [(0, "A"), (1, "B")] {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(name)),
                ("viewModelId", U(model)),
                ("width", F(400.0)),
                ("height", F(300.0)),
                ("styleId", U(2)),
                ("clip", B(false)),
            ],
        ); // 0
        obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
        obj(
            &mut b,
            "NestedArtboardLayout",
            &[
                ("name", S("slot")),
                ("parentId", U(0)),
                ("artboardId", U(2)),
            ],
        ); // 3
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(3)),
                ("widthKind", U(1)),
                ("width", F(100.0)),
                ("heightKind", U(1)),
                ("height", F(60.0)),
                ("marginTop", F(20.0)),
                ("marginLeft", F(36.0)),
                ("flightKey", U(1)),
            ],
        ); // 4
        obj(
            &mut b,
            "LayoutComponent",
            &[("name", S("later")), ("parentId", U(0)), ("styleId", U(6))],
        ); // 5
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(5))]); // 6
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(5)),
                ("widthKind", U(1)),
                ("width", F(200.0)),
                ("heightKind", U(1)),
                ("height", F(100.0)),
                ("marginTop", F(-30.0)),
            ],
        ); // 7
        obj(&mut b, "Fill", &[("parentId", U(5))]); // 8
        obj(
            &mut b,
            "SolidColor",
            &[("parentId", U(8)), ("colorValue", Color(0xff3333cc))],
        ); // 9
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("unit")),
            ("width", F(100.0)),
            ("height", F(60.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
            ("rotation", F(0.35)),
            ("originX", F(0.5)),
            ("originY", F(0.5)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(&mut b, "Fill", &[("parentId", U(0))]); // 3
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(3)), ("colorValue", Color(0xffcc3333))],
    ); // 4
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("StackingPage")),
            ("viewModelId", U(2)),
            ("width", F(400.0)),
            ("height", F(600.0)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    );
    bind(&mut b, 800, &[2, 0]);
    obj(
        &mut b,
        "LiveStep",
        &[
            ("parentId", U(0)),
            ("name", S("go")),
            ("fromArtboard", S("A")),
            ("toArtboard", S("B")),
        ],
    );
    machine(&mut b, false);
    b
}

/// A flight record's four corner controls, in CSS order.
const CORNERS: [&str; 4] = [
    "cornerTopLeft",
    "cornerTopRight",
    "cornerBottomRight",
    "cornerBottomLeft",
];

/// Two versions of one element on two CSS Screens (docs/live-moves.md).
/// Unit a, 80 by 60 with 4 point corners, is at home on A; unit b, 160 by
/// 120 with 8 point corners, is at home on B. Step "t1" flies them from A
/// to B through two Layout-mode CSS flight slots on B. Step "t2" flies a
/// third unit, c, square, alone from its home on A to its home on B. When
/// `keyed`, B's timeline keys every flight slot's progress 0 to 1 and its
/// four corners 4 to 8, linear, over one second.
pub fn css_two_version_corner_fixture(keyed: bool) -> Vec<u8> {
    build_css_versions_fixture(if keyed { 4 } else { 0 }, None, UnitShadows::default())
}
/// As `css_two_version_corner_fixture(true)`, with only the top left, top
/// right and bottom right corners keyed: the bottom left stays -1.
pub fn css_three_corner_keys_fixture() -> Vec<u8> {
    build_css_versions_fixture(3, None, UnitShadows::default())
}
/// As `css_two_version_corner_fixture(false)`, with a NaN corner on unit a's
/// flight record.
pub fn css_bad_corner_record_fixture() -> Vec<u8> {
    build_css_versions_fixture(0, Some(CORNERS[0]), UnitShadows::default())
}

/// A CSS shadow, authored or drawn: its color, its blur (its Feather's
/// strength) and its offset, in points.
#[derive(Clone, Copy, Debug)]
pub struct Shadow {
    pub color: u32,
    pub blur: f32,
    pub offset: (f32, f32),
}
/// Unit a's shadow in `css_two_version_shadow_fixture`.
pub const UNIT_A_SHADOW: Shadow = Shadow {
    color: 0x6611_2233,
    blur: 10.0,
    offset: (1.0, 2.0),
};
/// Unit b's, which the fixture authors clear: this color with alpha 0.
pub const UNIT_B_SHADOW: Shadow = Shadow {
    color: 0x6644_5566,
    blur: 6.0,
    offset: (0.0, -3.0),
};
/// LiveFlight's seven shadow controls, in key order. Their tracks are written
/// by number: the keys are the published contract, and a runtime without them
/// prunes such a track at import.
pub const SHADOW_CONTROLS: [(&str, u64); 7] = [
    ("shadowAlpha", 62041),
    ("shadowRed", 62042),
    ("shadowGreen", 62043),
    ("shadowBlue", 62044),
    ("shadowBlur", 62045),
    ("shadowOffsetX", 62046),
    ("shadowOffsetY", 62047),
];
/// Each shadow control's keyed value at frames 0 and 60, in that order.
pub const SHADOW_KEYS: [(f32, f32); 7] = [
    (0.56, 0.16),
    (200.2, 8.6),
    (73.4, 0.6),
    (80.3, 19.7),
    (20.0, 6.0),
    (2.0, 6.0),
    (5.0, -3.0),
];

/// Two versions of one element with a shadow each, and a third unit with
/// none, on two CSS Screens: `css_two_version_corner_fixture`'s units and
/// steps. Unit a has one outer shadow, `UNIT_A_SHADOW`, and unit b a clear
/// one, `UNIT_B_SHADOW` with alpha 0. Unit a also holds a timeline nothing
/// plays, "pulse", keying its shadow's strength 10 to 30 over one second.
/// When `keyed`, B's timeline keys every flight slot's progress 0 to 1, a's
/// and c's seven shadow controls by `SHADOW_KEYS`, linear, over one second,
/// and b's alpha to 0 with one hold key.
pub fn css_two_version_shadow_fixture(keyed: bool) -> Vec<u8> {
    build_css_versions_fixture(
        0,
        None,
        UnitShadows {
            drawn: true,
            keyed,
            ..UnitShadows::default()
        },
    )
}
/// As `css_two_version_shadow_fixture(true)`, with every flight slot's alpha
/// held at -1: a's and c's other six stay keyed.
pub fn css_shadow_alpha_off_fixture() -> Vec<u8> {
    build_css_versions_fixture(
        0,
        None,
        UnitShadows {
            drawn: true,
            keyed: true,
            alpha_off: true,
            ..UnitShadows::default()
        },
    )
}
/// As `css_two_version_shadow_fixture(keyed)`, with unit a's shadow inset.
pub fn css_inset_shadow_fixture(keyed: bool) -> Vec<u8> {
    build_css_versions_fixture(
        0,
        None,
        UnitShadows {
            drawn: true,
            keyed,
            inset: true,
            ..UnitShadows::default()
        },
    )
}
/// `css_two_version_corner_fixture(false)` with its units in the compiler's
/// shape for a box root, so each unit clips by its record and not by its
/// frame. Each unit's child, `CSS_BOX_ROOT_CHILD`, sits over its background.
pub fn css_box_root_versions_fixture() -> Vec<u8> {
    build_css_versions_fixture(
        0,
        None,
        UnitShadows {
            box_root: true,
            ..UnitShadows::default()
        },
    )
}
/// The color of the child `css_box_root_versions_fixture` puts in each unit.
pub const CSS_BOX_ROOT_CHILD: u32 = 0xff22bb88;
/// `css_two_version_corner_fixture(false)` with unit c's home on A inside a
/// CSS box that clips both axes at `opacity`. The box sits at (0, 150) on A,
/// 400 by 150, clear of unit a, and paints nothing itself. Unit c is gray
/// `FADING_BOX_UNIT`. Step "t2" flies unit c alone, from that home. The page's
/// root clips by its frame, as the compiler writes a page.
pub fn css_flight_under_fading_box_fixture(opacity: f32) -> Vec<u8> {
    build_css_versions_fixture(
        0,
        None,
        UnitShadows {
            fading_home: Some(opacity),
            page_clips: true,
            ..UnitShadows::default()
        },
    )
}
/// Unit c's color in `css_flight_under_fading_box_fixture` and
/// `css_flight_over_backing_fixture`.
pub const FADING_BOX_UNIT: u32 = 0xffc8_c8c8;
/// `css_two_version_corner_fixture(false)` on a page whose root clips by its
/// frame, as the compiler writes a page. Screen B paints `SCREEN_B_BACKING`
/// under its slots, and unit c is gray `FADING_BOX_UNIT`. Step "t2" flies
/// unit c alone, from A to B, so its flight draws over B's backing.
pub fn css_flight_over_backing_fixture() -> Vec<u8> {
    build_css_versions_fixture(0, None, flight_over_backing())
}
/// Screen B's backing in `css_flight_over_backing_fixture`.
pub const SCREEN_B_BACKING: u32 = 0xff3c_3c3c;
/// `css_flight_over_backing_fixture` with an enabled `BitmapCache` on Screen B.
pub fn css_flight_over_cached_backing_fixture() -> Vec<u8> {
    build_css_versions_fixture(
        0,
        None,
        UnitShadows {
            b_cached: true,
            ..flight_over_backing()
        },
    )
}
/// `css_flight_over_backing_fixture` with videos: one named "clip" in A's
/// unit c, "landing clip" in B's, each box also carrying a button's
/// semantics, and a plain one named "plain" on Screen B, in front of its
/// boxes.
pub fn css_flight_video_fixture() -> Vec<u8> {
    build_css_versions_fixture(
        0,
        None,
        UnitShadows {
            videos: true,
            ..flight_over_backing()
        },
    )
}
fn flight_over_backing() -> UnitShadows {
    UnitShadows {
        page_clips: true,
        b_backing: Some(SCREEN_B_BACKING),
        unit_c: Some(FADING_BOX_UNIT),
        ..UnitShadows::default()
    }
}
/// As `css_two_version_shadow_fixture(false)`, with a NaN in shadow control
/// number `control` of unit a's flight record.
pub fn css_bad_shadow_record_fixture(control: usize) -> Vec<u8> {
    build_css_versions_fixture(
        0,
        Some(SHADOW_CONTROLS[control].0),
        UnitShadows {
            drawn: true,
            ..UnitShadows::default()
        },
    )
}
/// How `build_css_versions_fixture` shapes and shadows its units.
#[derive(Clone, Copy, Default)]
struct UnitShadows {
    /// Units a and b draw their shadows, a's as `inset` says.
    drawn: bool,
    inset: bool,
    /// B's timeline keys them, or keys alpha -1 when `alpha_off`.
    keyed: bool,
    alpha_off: bool,
    /// Units take the compiler's shape for a box root: `clip: false`, the
    /// record's overflow hidden on both axes, the background as an own paint
    /// and a child directly in the draw list.
    box_root: bool,
    /// A's home slot for unit c sits in a box that clips both axes at this
    /// opacity, and unit c is gray `FADING_BOX_UNIT`.
    fading_home: Option<f32>,
    /// The page's root clips by its frame, as the compiler writes a page.
    page_clips: bool,
    /// Screen B paints this backing under its slots.
    b_backing: Option<u32>,
    /// Unit c's color, over the one the other options give it.
    unit_c: Option<u32>,
    /// A video named "clip" and a button's semantics in unit c, and a plain
    /// video named "plain" on Screen B.
    videos: bool,
    /// Screen B carries an enabled `BitmapCache`.
    b_cached: bool,
}
/// A property keyed linearly from frame 0 to frame 60.
fn linear_track(b: &mut Vec<u8>, property: u64, from: f32, to: f32) {
    use V::*;
    obj(b, "KeyedProperty", &[("propertyKey", U(property))]);
    for (frame, value) in [(0, from), (60, to)] {
        obj(
            b,
            "KeyFrameDouble",
            &[
                ("frame", U(frame)),
                ("value", F(value)),
                ("interpolationType", U(1)),
            ],
        );
    }
}
/// A property keyed linearly from `from` to `to` where `window` says.
fn window_track(b: &mut Vec<u8>, property: u64, from: f32, to: f32, window: FlightWindow) {
    use V::*;
    let keys = match window {
        FlightWindow::Whole => vec![(0, from), (60, to)],
        FlightWindow::Delayed => vec![(30, from), (60, to)],
        FlightWindow::ZeroLength => vec![(0, to)],
    };
    obj(b, "KeyedProperty", &[("propertyKey", U(property))]);
    for (frame, value) in keys {
        obj(
            b,
            "KeyFrameDouble",
            &[
                ("frame", U(frame)),
                ("value", F(value)),
                ("interpolationType", U(1)),
            ],
        );
    }
}
/// A property held at `value` by one key at frame 0.
fn hold_track(b: &mut Vec<u8>, property: u64, value: f32) {
    use V::*;
    obj(b, "KeyedProperty", &[("propertyKey", U(property))]);
    obj(
        b,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("value", F(value)),
            ("interpolationType", U(0)),
        ],
    );
}
/// B's shadow tracks for one flight record: the seven controls, or alpha
/// alone where it `hides` the shadow.
fn flight_shadow_tracks(b: &mut Vec<u8>, hides: bool, shadows: UnitShadows) {
    let (alpha_key, (from, to)) = (SHADOW_CONTROLS[0].1, SHADOW_KEYS[0]);
    match (hides, shadows.alpha_off) {
        (true, false) => hold_track(b, alpha_key, 0.0),
        (_, true) => hold_track(b, alpha_key, -1.0),
        (false, false) => linear_track(b, alpha_key, from, to),
    }
    if !hides {
        for ((_, property), (from, to)) in SHADOW_CONTROLS.into_iter().zip(SHADOW_KEYS).skip(1) {
            linear_track(b, property, from, to);
        }
    }
}
/// A shadow paint on a unit's root, as the compiler writes one: a Fill with a
/// SolidColor named "shadow" and a local Feather holding a BoxShadow, objects
/// 3 to 6 of the unit's artboard.
fn unit_shadow_paint(b: &mut Vec<u8>, color: u32, shadow: Shadow, inner: bool) {
    use V::*;
    obj(b, "Fill", &[("parentId", U(0))]); // 3
    obj(
        b,
        "SolidColor",
        &[
            ("name", S("shadow")),
            ("parentId", U(3)),
            ("colorValue", Color(color)),
        ],
    ); // 4
    obj(
        b,
        "Feather",
        &[
            ("parentId", U(3)),
            ("spaceValue", U(1)),
            ("strength", F(shadow.blur)),
            ("offsetX", F(shadow.offset.0)),
            ("offsetY", F(shadow.offset.1)),
            ("inner", B(inner)),
        ],
    ); // 5
    obj(b, "BoxShadow", &[("parentId", U(5))]); // 6
}
/// One of `build_css_versions_fixture`'s elements: its name, flight key, size
/// and margin (top, left) in its parent's flow, corner radius and ink.
struct VersionBox {
    name: &'static str,
    key: u64,
    size: (f32, f32),
    margin: (f32, f32),
    corner: f32,
    ink: u32,
}
/// A keyed CSS box in `parent`, painting its own background, whose object ids
/// start at `at`. Returns the next free id, and the id of its shadow's Feather
/// where it draws a shadow.
fn version_box(
    b: &mut Vec<u8>,
    parent: u64,
    at: u64,
    unit: &VersionBox,
    shadows: UnitShadows,
) -> (u64, Option<u64>) {
    use V::*;
    obj(
        b,
        "LayoutComponent",
        &[
            ("name", S(unit.name)),
            ("parentId", U(parent)),
            ("styleId", U(at + 1)),
        ],
    );
    obj(
        b,
        "LayoutComponentStyle",
        &[("parentId", U(at)), ("cornerRadiusTL", F(unit.corner))],
    );
    let mut css = vec![
        ("parentId", U(at)),
        ("widthKind", U(1)),
        ("width", F(unit.size.0)),
        ("heightKind", U(1)),
        ("height", F(unit.size.1)),
        ("marginTop", F(unit.margin.0)),
        ("marginLeft", F(unit.margin.1)),
        ("flightKey", U(unit.key)),
    ];
    if shadows.box_root {
        css.extend([("overflowX", U(2)), ("overflowY", U(2))]);
    }
    obj(b, "LayoutCssStyle", &css);
    let mut next = at + 3;
    // A shadow's Fill comes first, so it draws below the background.
    let shadow = match unit.name {
        "a" if shadows.drawn => Some((UNIT_A_SHADOW.color, UNIT_A_SHADOW, shadows.inset)),
        "b" if shadows.drawn => Some((UNIT_B_SHADOW.color & 0x00ff_ffff, UNIT_B_SHADOW, false)),
        _ => None,
    };
    let mut feather = None;
    if let Some((color, shadow, inner)) = shadow {
        obj(b, "Fill", &[("parentId", U(at))]);
        obj(
            b,
            "SolidColor",
            &[
                ("name", S("shadow")),
                ("parentId", U(next)),
                ("colorValue", Color(color)),
            ],
        );
        obj(
            b,
            "Feather",
            &[
                ("parentId", U(next)),
                ("spaceValue", U(1)),
                ("strength", F(shadow.blur)),
                ("offsetX", F(shadow.offset.0)),
                ("offsetY", F(shadow.offset.1)),
                ("inner", B(inner)),
            ],
        );
        feather = Some(next + 2);
        obj(b, "BoxShadow", &[("parentId", U(next + 2))]);
        next += 4;
    }
    obj(b, "Fill", &[("parentId", U(at))]);
    obj(
        b,
        "SolidColor",
        &[
            ("name", S("ink")),
            ("parentId", U(next)),
            ("colorValue", Color(unit.ink)),
        ],
    );
    next += 2;
    if shadows.box_root {
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S("child")),
                ("parentId", U(at)),
                ("styleId", U(next + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(next))]);
        let mut record = vec![("parentId", U(next))];
        record.extend(css_at(10.0, 10.0, 30.0, 20.0));
        obj(b, "LayoutCssStyle", &record);
        obj(b, "Fill", &[("parentId", U(next))]);
        obj(
            b,
            "SolidColor",
            &[
                ("parentId", U(next + 3)),
                ("colorValue", Color(CSS_BOX_ROOT_CHILD)),
            ],
        );
        next += 5;
    }
    if shadows.videos && unit.name == "c" {
        // B's own copy is the larger, where the flight lands.
        let clip = if unit.size == (50.0, 40.0) {
            "clip"
        } else {
            "landing clip"
        };
        obj(
            b,
            "Video",
            &[("name", S(clip)), ("parentId", U(at)), ("assetId", U(0))],
        );
        obj(
            b,
            "SemanticData",
            &[
                ("parentId", U(at)),
                ("role", U(1)),
                ("label", S("c button")),
            ],
        );
        next += 2;
    }
    (next, feather)
}
fn build_css_versions_fixture(
    keyed_corners: usize,
    bad_record: Option<&str>,
    shadows: UnitShadows,
) -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    if shadows.videos {
        obj(
            &mut b,
            "VideoAsset",
            &[
                ("sourceKey", S("asset:mascot")),
                ("contentType", S("video/mp4")),
                ("width", F(40.0)),
                ("height", F(40.0)),
            ],
        );
    }
    for name in ["A", "B"] {
        obj(&mut b, "ViewModel", &[("name", S(name))]);
    }
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(1))]);
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(2))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for model in [0, 1] {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(model)), ("viewModelInstanceId", U(0))],
        );
    }
    let unit_a = VersionBox {
        name: "a",
        key: 1,
        size: (80.0, 60.0),
        margin: (20.0, 36.0),
        corner: 4.0,
        ink: 0xffcc3333,
    };
    let unit_b = VersionBox {
        name: "b",
        key: 2,
        size: (160.0, 120.0),
        margin: (40.0, 120.0),
        corner: 8.0,
        ink: 0xff3333cc,
    };
    let unit_c = VersionBox {
        name: "c",
        key: 3,
        size: (50.0, 40.0),
        margin: (20.0, 36.0),
        corner: 0.0,
        ink: shadows.unit_c.unwrap_or(if shadows.fading_home.is_some() {
            FADING_BOX_UNIT
        } else {
            0xff33cc33
        }),
    };
    // Screen A: unit a (from 3), then unit c.
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("A")),
            ("viewModelId", U(0)),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let (next, feather) = version_box(&mut b, 0, 3, &unit_a, shadows);
    match shadows.fading_home {
        None => {
            version_box(&mut b, 0, next, &unit_c, shadows);
        }
        // The box, then unit c inside it.
        Some(opacity) => {
            obj(
                &mut b,
                "LayoutComponent",
                &[
                    ("name", S("fading box")),
                    ("parentId", U(0)),
                    ("styleId", U(next + 1)),
                    ("opacity", F(opacity)),
                ],
            );
            obj(&mut b, "LayoutComponentStyle", &[("parentId", U(next))]);
            let mut record = vec![("parentId", U(next))];
            record.extend(css_at(0.0, 150.0, 400.0, 150.0));
            record.extend([("overflowX", U(2)), ("overflowY", U(2))]);
            obj(&mut b, "LayoutCssStyle", &record);
            version_box(&mut b, next, next + 3, &unit_c, shadows);
        }
    }
    if let Some(feather) = feather {
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S("pulse")),
                ("fps", U(60)),
                ("duration", U(60)),
                ("loopValue", U(0)),
            ],
        );
        obj(&mut b, "KeyedObject", &[("objectId", U(feather))]);
        linear_track(&mut b, key("Feather", "strength").into(), 10.0, 30.0);
    }
    // Screen B: unit b (from 3), unit c, then the flight records of unit a's
    // copy (key 11), unit b's (12), and unit c's two, the leaving (13) and the
    // arriving (14), which is held at fade 0: unit c flies alone, as A's copy.
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("B")),
            ("viewModelId", U(1)),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let (next, _) = version_box(&mut b, 0, 3, &unit_b, shadows);
    let landing = VersionBox {
        size: (100.0, 80.0),
        margin: (10.0, 20.0),
        ..unit_c
    };
    let (next, _) = version_box(&mut b, 0, next, &landing, shadows);
    let mut flight_records = Vec::new();
    for (at, flight_key) in (next..).zip(11..=14) {
        let mut record = vec![
            ("parentId", U(0)),
            ("key", U(flight_key)),
            ("sizeMode", U(1)),
        ];
        if flight_key == 14 {
            record.push(("fade", F(0.0)));
        }
        if let (Some(control), 11) = (bad_record, flight_key) {
            record.push((control, F(f32::NAN)));
        }
        obj(&mut b, "LiveFlight", &record);
        flight_records.push((flight_key, at));
    }
    let next = next + 4;
    // The root's own paint draws under its boxes, and the plain video draws
    // in front of them.
    if let Some(color) = shadows.b_backing {
        obj(&mut b, "Fill", &[("parentId", U(0))]);
        obj(
            &mut b,
            "SolidColor",
            &[("parentId", U(next)), ("colorValue", Color(color))],
        );
    }
    if shadows.videos {
        obj(
            &mut b,
            "Video",
            &[("name", S("plain")), ("parentId", U(0)), ("assetId", U(0))],
        );
    }
    if shadows.b_cached {
        obj(&mut b, "BitmapCache", &[("parentId", U(0))]);
    }
    let keyed = keyed_corners > 0 || shadows.keyed;
    if keyed {
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S("t1")),
                ("fps", U(60)),
                ("duration", U(60)),
                ("loopValue", U(0)),
            ],
        );
        for (flight_key, record) in flight_records {
            obj(&mut b, "KeyedObject", &[("objectId", U(record))]);
            for (property, from, to) in std::iter::once(("progress", 0.0, 1.0))
                .chain(CORNERS[..keyed_corners].iter().map(|c| (*c, 4.0, 8.0)))
            {
                linear_track(&mut b, key("LiveFlight", property).into(), from, to);
            }
            if shadows.keyed {
                flight_shadow_tracks(&mut b, flight_key == 12, shadows);
            }
        }
    }
    machine(&mut b, keyed);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("viewModelId", U(2)),
            ("width", F(400.0)),
            ("height", F(600.0)),
            ("clip", B(shadows.page_clips)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    ); // 1
    bind(&mut b, 800, &[2, 0]);
    // Each step flies two copies: t1 a and b, t2 the two of c.
    for (step, id, keys, flights) in [("t1", 2, (1, 2), (11, 12)), ("t2", 4, (3, 3), (13, 14))] {
        obj(
            &mut b,
            "LiveStep",
            &[
                ("parentId", U(0)),
                ("name", S(step)),
                ("fromArtboard", S("A")),
                ("toArtboard", S("B")),
            ],
        ); // 2, 4
        obj(
            &mut b,
            "LiveStepUnit",
            &[
                ("parentId", U(id)),
                ("incomingUnitKey", U(keys.1)),
                ("outgoingUnitKey", U(keys.0)),
                ("incomingFlightKey", U(flights.1)),
                ("outgoingFlightKey", U(flights.0)),
            ],
        ); // 3, 5
    }
    machine(&mut b, false);
    b
}

/// A malformed record under a Node, for import diagnostics and drop behavior.
/// Real playback writes a wide graph through authored to-source bindings.
/// Two instances share one schema, keeping import metadata within its bound.
/// Separate from every device fixture and compiled only with test-support.
pub fn checkpoint_overflow_fixture(properties: usize) -> Vec<u8> {
    use V::*;
    let width = properties.div_ceil(2);
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(&mut b, "ViewModel", &[("name", S("Values"))]);
    for p in 0..width {
        obj(
            &mut b,
            "ViewModelPropertyNumber",
            &[("name", S(&format!("p{p}")))],
        );
    }
    for _ in 0..2 {
        obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
        for p in 0..width {
            obj(
                &mut b,
                "ViewModelInstanceNumber",
                &[
                    ("viewModelPropertyId", U(p as u64)),
                    ("propertyValue", F(0.0)),
                ],
            );
        }
    }
    obj(&mut b, "ViewModel", &[("name", S("Screen"))]);
    obj(&mut b, "ViewModelPropertyNumber", &[("name", S("offset"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(1))]);
    obj(
        &mut b,
        "ViewModelInstanceNumber",
        &[("viewModelPropertyId", U(0)), ("propertyValue", F(0.0))],
    );
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    for name in ["left", "right"] {
        obj(
            &mut b,
            "ViewModelPropertyViewModel",
            &[("name", S(name)), ("viewModelReferenceId", U(0))],
        );
    }
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(2))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    obj(
        &mut b,
        "ViewModelInstanceListItem",
        &[("viewModelId", U(1)), ("viewModelInstanceId", U(0))],
    );
    for p in 0..2 {
        obj(
            &mut b,
            "ViewModelInstanceViewModel",
            &[("viewModelPropertyId", U(p + 1)), ("propertyValue", U(p))],
        );
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(400.0)),
            ("height", F(100.0)),
            ("viewModelId", U(2)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(&mut b, "Node", &[("name", S("keyed")), ("parentId", U(0))]);
    for p in 0..properties {
        let mut path = vec![];
        for id in [2, (p / width + 1) as u64, (p % width) as u64] {
            var(&mut path, id);
        }
        obj(
            &mut b,
            "DataBindContext",
            &[
                ("propertyKey", U(13)),
                ("sourcePathIds", Bytes(&path)),
                ("flags", U(1)),
            ],
        );
    }
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    );
    bind(&mut b, 800, &[2, 0]);
    // Declare a live page before its list mounts on the first player advance.
    obj(
        &mut b,
        "LiveStep",
        &[
            ("parentId", U(0)),
            ("name", S("stay")),
            ("fromArtboard", S("A")),
            ("toArtboard", S("A")),
        ],
    );
    timeline(&mut b, "walk", 1, 13, 0.0, 100.0);
    machine(&mut b, true);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("A")),
            ("width", F(400.0)),
            ("height", F(100.0)),
            ("viewModelId", U(1)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "NestedArtboard",
        &[("parentId", U(0)), ("artboardId", U(2))],
    );
    machine(&mut b, false);
    obj(
        &mut b,
        "Artboard",
        &[("name", S("unit")), ("width", F(20.0)), ("height", F(20.0))],
    );
    b
}

/// A large ordinary file with cheap realized rows and no live-move records.
pub fn ordinary_list_fixture(rows: usize) -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(&mut b, "ViewModel", &[("name", S("Row"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(1))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for _ in 0..rows {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(0)), ("viewModelInstanceId", U(0))],
        );
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("viewModelId", U(1)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    );
    bind(&mut b, 800, &[1, 0]);
    machine(&mut b, false);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Row")),
            ("width", F(10.0)),
            ("height", F(10.0)),
            ("viewModelId", U(0)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(&mut b, "Node", &[("parentId", U(0))]);
    machine(&mut b, false);
    b
}

/// A populated ordinary list inside a row inserted into an initially empty
/// outer list. No page records, map rules, fonts, scripts, or nested hosts.
pub fn focus_list_fixture() -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(&mut b, "ViewModel", &[("name", S("Button"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    for (id, name, property) in [(1, "Row", "children"), (2, "Page", "screens")] {
        obj(&mut b, "ViewModel", &[("name", S(name))]);
        obj(&mut b, "ViewModelPropertyList", &[("name", S(property))]);
        obj(&mut b, "ViewModelInstance", &[("viewModelId", U(id))]);
        obj(
            &mut b,
            "ViewModelInstanceList",
            &[("viewModelPropertyId", U(0))],
        );
        if id == 1 {
            obj(
                &mut b,
                "ViewModelInstanceListItem",
                &[("viewModelId", U(0)), ("viewModelInstanceId", U(0))],
            );
        }
    }
    for (id, name, property) in [(2, "Page", "screens"), (1, "Row", "children")] {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(name)),
                ("width", F(100.0)),
                ("height", F(100.0)),
                ("viewModelId", U(id)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(
            &mut b,
            "ArtboardComponentList",
            &[("name", S(property)), ("parentId", U(0))],
        );
        bind(&mut b, 800, &[id as u8, 0]);
        machine(&mut b, false);
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Button")),
            ("width", F(10.0)),
            ("height", F(10.0)),
            ("viewModelId", U(0)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("parentId", U(0)),
            ("name", S("button")),
            ("width", F(10.0)),
            ("height", F(10.0)),
            ("styleId", U(2)),
        ],
    );
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(1))]);
    obj(&mut b, "FocusData", &[("parentId", U(1))]);
    obj(
        &mut b,
        "SemanticData",
        &[("parentId", U(1)), ("role", U(1)), ("label", S("button"))],
    );
    machine(&mut b, false);
    b
}

/// Two full-height Screen rows with different intrinsic content and bound text.
pub fn fit_content_page_fixture() -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "FontAsset",
        &[("assetId", U(0)), ("name", S("Roboto"))],
    );
    obj(
        &mut b,
        "FileAssetContents",
        &[(
            "bytes",
            Bytes(include_bytes!("../../../fixtures/fonts/roboto-input.ttf")),
        )],
    );
    for (id, name) in [(0, "A"), (1, "B")] {
        obj(&mut b, "ViewModel", &[("name", S(name))]);
        obj(&mut b, "ViewModelPropertyString", &[("name", S("label"))]);
        obj(&mut b, "ViewModelInstance", &[("viewModelId", U(id))]);
        obj(
            &mut b,
            "ViewModelInstanceString",
            &[
                ("viewModelPropertyId", U(0)),
                ("propertyValue", S("Short label")),
            ],
        );
    }
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(2))]);
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for id in [0, 1] {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(id)), ("viewModelInstanceId", U(0))],
        );
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("$nuxie.page")),
            ("width", F(320.0)),
            ("height", F(600.0)),
            ("viewModelId", U(2)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    );
    bind(&mut b, 800, &[2, 0]);
    machine(&mut b, false);
    for (id, name, height) in [(0, "A", 80.0), (1, "B", 160.0)] {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(name)),
                ("width", F(320.0)),
                ("height", F(600.0)),
                ("viewModelId", U(id)),
                ("styleId", U(1)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(
            &mut b,
            "LayoutComponentStyle",
            &[("parentId", U(0)), ("flexDirectionValue", U(0))],
        ); // 1
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S("spacer")),
                ("parentId", U(0)),
                ("width", F(320.0)),
                ("height", F(height)),
                ("styleId", U(3)),
            ],
        ); // 2
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(2))]); // 3
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S("labelBox")),
                ("parentId", U(0)),
                ("width", F(320.0)),
                ("styleId", U(5)),
            ],
        ); // 4
        obj(
            &mut b,
            "LayoutComponentStyle",
            &[
                ("parentId", U(4)),
                ("layoutHeightScaleType", U(2)),
                ("intrinsicallySizedValue", B(true)),
                ("heightUnitsValue", U(3)),
            ],
        ); // 5
        obj(
            &mut b,
            "Text",
            &[
                ("parentId", U(4)),
                ("sizingValue", U(1)),
                ("width", F(320.0)),
                ("wrapValue", U(0)),
            ],
        ); // 6
        obj(
            &mut b,
            "TextStylePaint",
            &[
                ("parentId", U(6)),
                ("fontAssetId", U(0)),
                ("fontSize", F(20.0)),
                ("lineHeight", F(24.0)),
            ],
        ); // 7
        obj(&mut b, "Fill", &[("parentId", U(7))]); // 8
        obj(
            &mut b,
            "SolidColor",
            &[("parentId", U(8)), ("colorValue", Color(0xff000000))],
        ); // 9
        obj(
            &mut b,
            "TextValueRun",
            &[
                ("name", S("label")),
                ("parentId", U(6)),
                ("styleId", U(7)),
                ("text", S("Short label")),
            ],
        ); // 10
        bind(&mut b, key("TextValueRun", "text").into(), &[id as u8, 0]);
        machine(&mut b, false);
    }
    b
}

/// One Screen with repeated items sharing a VM and hosting event-firing units.
pub fn event_context_fixture(page: bool) -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(&mut b, "ViewModel", &[("name", S("Row"))]);
    obj(&mut b, "ViewModelPropertyNumber", &[("name", S("value"))]);
    obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
    obj(
        &mut b,
        "ViewModelInstanceNumber",
        &[("viewModelPropertyId", U(0)), ("propertyValue", F(0.0))],
    );
    for (model, name, list, count) in [(1, "Screen", "items", 2), (2, "Page", "screens", 1)] {
        obj(&mut b, "ViewModel", &[("name", S(name))]);
        obj(&mut b, "ViewModelPropertyList", &[("name", S(list))]);
        obj(&mut b, "ViewModelInstance", &[("viewModelId", U(model))]);
        obj(
            &mut b,
            "ViewModelInstanceList",
            &[("viewModelPropertyId", U(0))],
        );
        for _ in 0..count {
            obj(
                &mut b,
                "ViewModelInstanceListItem",
                &[("viewModelId", U(model - 1)), ("viewModelInstanceId", U(0))],
            );
        }
    }
    for (model, name, list) in [
        (2, if page { "$nuxie.page" } else { "ordinary" }, "screens"),
        (1, "Screen", "items"),
    ] {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(name)),
                ("width", F(200.0)),
                ("height", F(200.0)),
                ("viewModelId", U(model)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(
            &mut b,
            "ArtboardComponentList",
            &[("name", S(list)), ("parentId", U(0))],
        );
        bind(&mut b, 800, &[model as u8, 0]);
        machine(&mut b, false);
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Row")),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("viewModelId", U(0)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "NestedArtboard",
        &[
            ("name", S("unit")),
            ("parentId", U(0)),
            ("artboardId", U(3)),
            ("isStateful", B(true)),
        ],
    );
    obj(
        &mut b,
        "NestedStateMachine",
        &[("parentId", U(1)), ("animationId", U(0))],
    );
    machine(&mut b, false);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Unit")),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("viewModelId", U(0)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(
        &mut b,
        "Event",
        &[("parentId", U(0)), ("name", S("item-event"))],
    );
    machine(&mut b, false);
    b
}

/// A record-free page of `rows` Screens, each with a Form answer and a tap
/// target whose listener action runs `payload` (a form script). Each Screen's
/// Form has a one-pick answer `field` (options x and y, x picked) and a text
/// answer `title` ("before"); its `mode` number starts at 1.
pub fn form_script_page_fixture(payload: &[u8], rows: usize) -> Vec<u8> {
    use V::*;
    assert!((2..=64).contains(&rows));
    let rows = rows as u64;
    let page_model = rows + 3;
    let width = rows as f32 * 300.0 + 200.0;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "ScriptAsset",
        &[("assetId", U(0)), ("name", S("ResponseAction"))],
    );
    obj(&mut b, "FileAssetContents", &[("bytes", Bytes(payload))]);
    obj(&mut b, "ViewModel", &[("name", S("Choice"))]);
    obj(&mut b, "ViewModelPropertyString", &[("name", S("value"))]);
    obj(&mut b, "ViewModelPropertyBoolean", &[("name", S("picked"))]);
    for i in 0..rows * 2 {
        obj(&mut b, "ViewModelInstance", &[("viewModelId", U(0))]);
        obj(
            &mut b,
            "ViewModelInstanceString",
            &[
                ("viewModelPropertyId", U(0)),
                ("propertyValue", S(if i % 2 == 0 { "x" } else { "y" })),
            ],
        );
        obj(
            &mut b,
            "ViewModelInstanceBoolean",
            &[
                ("viewModelPropertyId", U(1)),
                ("propertyValue", B(i % 2 == 0)),
            ],
        );
    }
    obj(&mut b, "ViewModel", &[("name", S("Form"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("field"))]);
    for name in ["option:field:78", "option:field:79"] {
        obj(
            &mut b,
            "ViewModelPropertyViewModel",
            &[("name", S(&name)), ("viewModelReferenceId", U(0))],
        );
    }
    obj(&mut b, "ViewModelPropertyString", &[("name", S("title"))]);
    for row in 0..rows {
        obj(&mut b, "ViewModelInstance", &[("viewModelId", U(1))]);
        obj(
            &mut b,
            "ViewModelInstanceList",
            &[("viewModelPropertyId", U(0))],
        );
        for i in 0..2 {
            obj(
                &mut b,
                "ViewModelInstanceListItem",
                &[
                    ("viewModelId", U(0)),
                    ("viewModelInstanceId", U(row * 2 + i)),
                ],
            );
        }
        for i in 0..2 {
            obj(
                &mut b,
                "ViewModelInstanceViewModel",
                &[
                    ("viewModelPropertyId", U(i + 1)),
                    ("propertyValue", U(row * 2 + i)),
                ],
            );
        }
        obj(
            &mut b,
            "ViewModelInstanceString",
            &[
                ("viewModelPropertyId", U(3)),
                ("propertyValue", S("before")),
            ],
        );
    }
    obj(&mut b, "ViewModel", &[("name", S("Answers"))]);
    obj(
        &mut b,
        "ViewModelPropertyViewModel",
        &[
            ("name", S("responses:form")),
            ("viewModelReferenceId", U(1)),
        ],
    );
    for row in 0..rows {
        obj(&mut b, "ViewModelInstance", &[("viewModelId", U(2))]);
        obj(
            &mut b,
            "ViewModelInstanceViewModel",
            &[("viewModelPropertyId", U(0)), ("propertyValue", U(row))],
        );
    }
    for row in 0..rows {
        obj(&mut b, "ViewModel", &[("name", S(&format!("Screen{row}")))]);
        obj(
            &mut b,
            "ViewModelPropertyViewModel",
            &[("name", S("answers")), ("viewModelReferenceId", U(2))],
        );
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S("mode"))]);
        obj(
            &mut b,
            "ViewModelInstance",
            &[("viewModelId", U(row as u64 + 3))],
        );
        obj(
            &mut b,
            "ViewModelInstanceViewModel",
            &[
                ("viewModelPropertyId", U(0)),
                ("propertyValue", U(row as u64)),
            ],
        );
        obj(
            &mut b,
            "ViewModelInstanceNumber",
            &[("viewModelPropertyId", U(1)), ("propertyValue", F(1.0))],
        );
    }
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(
        &mut b,
        "ViewModelInstance",
        &[("viewModelId", U(page_model))],
    );
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for row in 0..rows {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(row + 3)), ("viewModelInstanceId", U(0))],
        );
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("$nuxie.page")),
            ("width", F(width)),
            ("height", F(200.0)),
            ("viewModelId", U(page_model)),
            ("defaultStateMachineId", U(0)),
        ],
    );
    obj(&mut b, "Node", &[("parentId", U(0))]);
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(1))],
    );
    bind(&mut b, 800, &[page_model as u8, 0]);
    machine(&mut b, false);
    for row in 0..rows {
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S(&format!("S{row}"))),
                ("width", F(width)),
                ("height", F(200.0)),
                ("viewModelId", U(row as u64 + 3)),
                ("defaultStateMachineId", U(0)),
            ],
        );
        obj(
            &mut b,
            "Shape",
            &[
                ("name", S("action")),
                ("parentId", U(0)),
                ("x", F(100.0 + row as f32 * 300.0)),
                ("y", F(50.0)),
            ],
        );
        obj(
            &mut b,
            "Rectangle",
            &[("parentId", U(1)), ("width", F(100.0)), ("height", F(80.0))],
        );
        machine(&mut b, false);
        obj(
            &mut b,
            "StateMachineListenerSingle",
            &[("targetId", U(1)), ("listenerTypeValue", U(2))],
        );
        obj(&mut b, "ScriptedListenerAction", &[("scriptAssetId", U(0))]);
    }
    b
}

/// The view models of `css_paint_fixture`, in file order.
const PAINT_UNIT_VM: u64 = 0;
const PAINT_A_VM: u64 = 1;
const PAINT_B_VM: u64 = 2;
const PAINT_PAGE_VM: u64 = 3;
/// `DrawableFlag::OPAQUE`: a hit on this drawable blocks what is behind it.
const PAINT_OPAQUE: u64 = 1 << 3;

/// What `PaintCase::Shadows` keys on "go"'s flights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShadowCase {
    /// Nothing: each version draws its own shadow in flight.
    Unkeyed,
    /// a's flight keys the seven controls by `SHADOW_KEYS`, b's holds alpha
    /// at 0.
    Keyed,
    /// `Keyed`, with a's own shadow inset.
    Inset,
    /// `Keyed`, with both flights' fade held at 0.5.
    Faded,
    /// Both flights hold alpha at -1, which leaves each version its own.
    AlphaOff,
}

/// The paint order cases (UNIV-5635). Each is a page of two CSS Screens,
/// A and B, 400 by 300, both rows at the page's origin, B drawn above A.
/// Every box and unit fills with `paint_color` of its own name. B, the
/// upper Screen, holds the flight slots; step "go" flies A to B, and "back"
/// flies B to A. B's "entrance" timeline plays from load over one second,
/// so a test that advances by each flight's progress sees B's keyed tracks
/// at that progress going forward, and at rest on the way back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PaintCase {
    AppStoreCard,
    /// A full-screen absolute dim, then E in the flow, 100 by 60 at (20, 20)
    /// on B and (20, 180) on A, holding an absolute child of this kind 10
    /// from its containing block's right and bottom: E's unit in the slot
    /// shape, the Screen in place, since E is static. The dim comes first in tree order and
    /// paints over E, as Catzy's plans dim does over its story cards. The
    /// child paints after the dim at rest in place, being positioned later
    /// in tree order, and inside E's unit in the slot shape.
    EscapingChild(ChildKind),
    /// `EscapingChild(ChildKind::Shape)` with E bare: it draws nothing of
    /// its own, only its child's shape, as Catzy's close button draws only
    /// its svg.
    BareEscapingShape,
    Match {
        red_above: bool,
    },
    Calmly,
    ListToGrid {
        grid_above: bool,
    },
    Catzy,
    ClippingHolder,
    BadgeInCard,
    OverlayInWrapper,
    DisplayWrite,
    ThreeAnchors,
    /// Test 11's cases, 1 to 11.
    Resting(u8),
    /// Test 12's keyed layout, by the box the test reads: 'C', 'D', 'F', 'G',
    /// 'H', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'T', 'U', 'V' or 'W'.
    KeyedLayout(char),
    BoundZIndex,
    Hinge {
        flex: bool,
    },
    Sizes,
    TwoVersions,
    /// `TwoVersions` with each version inside a box "W" over its whole
    /// Screen, at opacity 0.4 on A and 0.8 on B: the ends' opacity above
    /// each copy.
    EndOpacities,
    /// Two versions: a, 80 by 60 with corners of 4, at (20, 36) on A, and
    /// b, 160 by 120 with corners of 8, at (120, 40) on B. "go" keys the
    /// first `keys` of each of its flights' four corners 4 to 8 over the
    /// second, in CSS order; "back" keys none.
    Corners {
        keys: u8,
    },
    /// `Corners`' versions, unkeyed, with a shadow under each fill: a's
    /// `UNIT_A_SHADOW`, b's `UNIT_B_SHADOW` with alpha 0, as the compiler
    /// writes a clear one.
    Shadows(ShadowCase),
    /// `FadeWrite`'s E, its flight's path offsets keyed 0 to 40 and 0 to -30
    /// over the second.
    PathOffsets,
    /// `Corners`' versions, unkeyed, with "go" flying a's copy in Scale mode
    /// and b's in Layout mode.
    MixedModes,
    /// `MixedModes` with a's layout interpolating over a second.
    MixedModesInterpolated,
    /// `MixedModes` with a turned by 0.35 and b 160 by 60, so a's copy
    /// stretches unevenly along its own turned axes.
    MixedModesTurned,
    /// `Corners`' versions, unkeyed, each a content box with 10 points of
    /// padding a side, flown in Layout mode.
    Padded,
    /// A Screen pair the size of the largest paired reference Screen,
    /// ListToGrid's list and grid as published on nuxie-dev main: on each
    /// Screen 33 pictures, each matched with its twin on the other, 31
    /// texts and 70 boxes, 402 by 874. A lists the pictures a row each, 24
    /// by 24, with a text beside each of the first 31; B tiles them three a
    /// row, 128 by 48 (24 by 24 when `same_size`, so a flight changes no
    /// size), with a text under each. For the bench (4.5).
    Large {
        same_size: bool,
    },
    /// `Large { same_size: false }` with one unit more, "mascot", 60 by 40,
    /// in each Screen's header, that each step transfers through one flight
    /// slot, "mascot flight" (flight key 4000). For the bench's step with
    /// one transfer (B5).
    LargeTransfer,
    /// A box E holding a text that wraps, between N1 and N2 in a flex row
    /// on each Screen: `a` points wide on A, 300 on B, so the text refills
    /// its box as E flies.
    TextRefill {
        a: u16,
    },
    /// A box E hosting an unclipped CSS unit with a child box, on a clipping
    /// Page: E has an unknown `drawn_run` bound at rest and during flight.
    FlightUnclippedHost,
    /// E holding a flex row "row" of two boxes; E's own timeline switches
    /// the row to a column at half a second, mid-step.
    StyleSwitch,
    TurnedFrame,
    FadeWrite,
    FadeAtRest,
    MaskedGroup,
    Cancel,
    /// Match's red and panel with the design's colors, for a fading Screen's
    /// marks (UNIV-5629). The red, `MARK_FLIGHT`, rests at (0, 0, 400 by
    /// 200) on B and (100, 100, 200 by 120) on A, and "go" flies it alone.
    /// The panel, at (0, 150, 400 by 150), clips both axes, paints
    /// `MARK_PANEL` and holds "panel child", `MARK_CHILD`, at (100, -40, 200
    /// by 140) in it, so the child shows from 150 to 250 and the panel clips
    /// its top 40. Each is at the own opacity given, and its mark, when not
    /// 0, is held by B's entrance. With `red_above` the red's resting slot
    /// comes after the panel, and otherwise the panel covers the red's
    /// anchor, so the red's flight draws under it. B paints `MARK_BACKING`
    /// under all of it, and the page clips by its frame.
    MatchMarks {
        red_above: bool,
        panel: f32,
        panel_mark: f32,
        child: f32,
        child_mark: f32,
    },
    /// `MatchMarks` with the panel and its child at 1 and unmarked, and
    /// after the panel one more element that makes a canvas of its own: with
    /// `mask` a box at (20, 20, 80 by 80) masked by a box at its place,
    /// and without it a hosted artboard with an enabled `BitmapCache`,
    /// "cached", at (300, 20, 80 by 80).
    CanvasAfterFlight {
        mask: bool,
    },
    /// A CSS box masked by a Shape source after a flight, so the masked run
    /// sits in `ScreenLayer::Scope` and paints through `LayerMask`.
    MaskAfterFlight,
    /// A tab bar on the lower Screen, for an Above mark (UNIV-6210): the
    /// marks cases' page (`mark_spec`), with A holding "bar", `ABOVE_BAR`,
    /// at (0, 150, 400 by 40), after the red's resting slot, so the red's
    /// flight crosses it at take-off (100 to 300 across). B's backing covers
    /// all of it. With `badge`, B also holds "badge", `ABOVE_BADGE`, at (150,
    /// 130, 100 by 40) after the red, so it covers the bar's middle from 150
    /// to 170. Nothing is marked: a test writes the marks to the records.
    AboveBar {
        badge: bool,
    },
    /// Videos in boxes on B, each named for its box, around Match's red
    /// (`MatchMarks`'s red, on its own). Before the red's resting slot, so
    /// below its flight: "low two" marked 2, "low one" marked 1, a run
    /// masked by "source low" whose box "inner low" is marked 2, a box
    /// "holder" marked 2 that holds a run masked by "source under",
    /// "lifted" marked 3, and "clipper", a box at (360, 260, 40 by 40) that
    /// clips both axes and holds "lifted out", marked 3, wholly outside it
    /// at (360, 60). Then
    /// the red, then "cover", a filled box at (0, 100, 400 by 100) that
    /// covers the red's anchor, so the red's flight draws directly under it.
    /// Then, above the flight, "high one" marked 1 and a run masked by
    /// "source high" whose box "inner high" is marked 1. The videos are
    /// "low two", "low one", "masked low two", "run video", "lifted",
    /// "lifted out", "high one" and "masked high one".
    MarkedVideos,
    /// A box E, 100 by 60 at (100, 100), its scale keyed from 1 to 2 on
    /// `cubic-bezier(0.190, 0.257, 0.166, 1.096)`.
    EasedScale,
    /// B's flow: a box 300 wide holding a text bound to B's "subtitle", then
    /// E's home, 100 by 60, whose place follows the text's height. E flies
    /// alone from (36, 20) on A.
    BoundSubtitle,
    /// E flies alone from A to B, its frame at this opacity of its own, and
    /// B's timeline holds its flight slot's fade at 0.5.
    OwnOpacity(f32),
    /// Two levels with a bound scale of 1.5 and a turn keyed from 0.3 to 0
    /// over one second. A box "card" at (40, 30) holds unit "held"'s home; and
    /// unit "own", whose frame is itself such a level, rests at (280, 150).
    BoundBesideKey,
    /// Unit E, 100 by 60, with one transform kind away from identity. When
    /// `flies`, E flies alone from (36, 20) on A to its home on B; otherwise A
    /// is empty and E only rests on B.
    Reader {
        kind: ReaderKind,
        flies: bool,
    },
    /// Unit E, 100 by 60, turned 0.35 and scaled by a binding to 1.5 about its
    /// center, hosting a frame "inner", flies alone from (36, 20) on A. Its home
    /// on B lies in H, a 300 by 150 box that clips both axes.
    TurnedInClippingHolder,
    /// A zoomed pair, `ZoomCase`.
    Zoom(ZoomCase),
    /// Slots a step empties, after a flight's anchor. E, 100 by 60, rests
    /// at (100, 100) on both Screens and transfers. On B, after E's home,
    /// W's home (80, 80, 200 by 120) covers it, then "X" (300, 250, 50 by
    /// 30) covers neither, then "panel" (0, 90, 400 by 100) covers both.
    /// W rests at (180, 170) on A. Without `copies` W transfers too; with
    /// it, W flies as two copies, "Wa" on A and "Wb" on B. Every flight
    /// slot is on B, so each step empties W's or Wb's home on B: its unit
    /// takes off from it, or its never-shown instance is discarded.
    EmptiedCover {
        copies: bool,
    },
    /// A pair whose units are each one element of a kind other than a box,
    /// `ElementCase`.
    Element(ElementKind, ElementCase),
}

/// What a unit is when it is one element, not a box: a text, an image, a
/// video or a component placement. On a slot page the unit's root, which
/// paints nothing, holds the element filling it; on an in-place page the
/// element itself is the keyed element, its record where the compiler
/// writes it: on the element, and for a text, an image or a video beside the
/// layout participant it hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementKind {
    /// Words that wrap to its width, 20 points on 24, painted
    /// `paint_color("<unit> text")`.
    Text,
    /// A 100 by 30 picture, its origin at (0.25, 0.75), fitted to its box.
    Image,
    /// A 40 by 40 video.
    Video,
    /// A component placement of the artboard "<unit> inner", a CSS root that
    /// paints `paint_color("<unit> inner")` and holds a box "<unit> inner
    /// child", 30 by 20, 10 from its right and bottom.
    Placement,
}

/// What a unit's absolute child "child" (`PaintUnit::child`) is: a box
/// painting `paint_color("<unit> child")`; a paintless box holding a shape
/// that paints it, as the compiler writes an svg's shape; or one element,
/// its record on it, as `ElementKind` writes one (a text paints
/// `paint_color("<unit> text")`, a placement places "<unit> inner").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildKind {
    Box,
    Shape,
    Element(ElementKind),
    /// A paintless `position: viewport` box in E's flow, 30 by 20 at E's
    /// top-left (its insets ignored), clipping, holding an absolute box at
    /// its top-left that paints it, as the compiler writes an svg and its
    /// shape.
    Viewport,
}

/// An `ElementKind` pair (docs/live-moves.md, Flying in place, A2b): unit
/// "a", 80 by 60, at (36, 20) on A, and unit "b", 160 by 120, at (120, 40)
/// on B, each one element. Their flight slots sit on B as a zoomed pair's
/// do ("a go", "b go", "b back", "a back"), in size mode 1 unless a case
/// says otherwise, with no zoom unless a case says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementCase {
    /// Layout mode.
    Layout,
    /// Scale mode, b 160 by 60, so a's copy stretches unequally.
    Scale,
    /// "go" writes zoom 1 and "back" zoom 2.
    Zoom,
    /// Each home inside a paintless box over its whole Screen, at opacity
    /// 0.4 on A and 0.8 on B.
    Translucent,
    /// Each home inside a box, "card a" at (20, 10) 300 by 200 and "card b"
    /// at (60, 20) 320 by 240, whose scale is keyed 1, 0 at half way, 1.
    ParentAtZero,
    /// A box "C" after b's home on B: over b's resting box when `covers`, at
    /// (200, 100, 60 by 60), and clear of it otherwise, at (300, 250, 60
    /// by 40).
    Covered { covers: bool },
    /// A placement's placed root turned (0.3 on A, -0.2 on B) and scaled by
    /// 1.25 about its center, flown in Scale mode with b 160 by 60.
    TurnedRoot,
    /// A placement's placed root scaled by 2 about its center, zoomed as
    /// `Zoom`.
    ZoomScaledRoot,
    /// A placement's placed root a native layout artboard with its origin
    /// at its center, so its frame starts half its size before its
    /// placement's origin, in Scale mode with b 160 by 60. Not an
    /// equivalence case: its in-place page draws a's root at (0, 0), its
    /// slot page at (36, 20), before any step, so such a placement is
    /// refused at take-off.
    NativeRoot,
}

/// A zoomed pair: unit "a", 80 by 60 with corners of 4, at (36, 20) on A, and
/// unit "b", 160 by 120 with corners of 8, at (120, 40) on B. Each unit paints
/// its background and holds a box "`name` child", 30 by 20, 10 from its right
/// and bottom edges, so the child's place shows the size the unit is laid out
/// at. Their flight slots sit on B in the order "a go", "b go", "b back", "a
/// back", so the arriving version draws later both ways, and each is in size
/// mode 1 unless a case says otherwise. "go" writes zoom 1 and "back" zoom 2.
/// Every key runs over its Screen's one second entrance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomCase {
    /// Nothing away from identity.
    Plain,
    /// a's home is in a box "card a" at (20, 10), 300 by 200, and b's in a box
    /// "card b" at (60, 20), 320 by 240. Each card's scale is keyed from 0.8 to
    /// 1 about its center.
    CardsKeyed,
    /// Each home slot's own turn: 0.3 on a's and 0.4 on b's.
    SlotTurn,
    /// Each frame's own scale keyed from 0.5 to 1 about its center.
    FrameKeyedScale,
    /// Each frame's own scale keyed from 0.6 to 1 about its center.
    FrameRunningScale,
    /// Each frame's own scale bound: 1.5 on a and 1.25 on b.
    FrameBoundScale,
    /// Each frame's own turn: 0.35 on a and -0.2 on b.
    FrameTurn,
    /// Each frame turned and scaled by a binding about its center, as
    /// `FrameTurn` and `FrameBoundScale`, its y keyed from 12 to 0 on a and from
    /// 8 to 0 on b.
    FrameOffset,
    /// The units at these sizes (a, then b), at their usual places.
    Sizes { a: (f32, f32), b: (f32, f32) },
    /// Each frame's own scale of (1.5, 1) about its center, with corners of 12.
    UnequalScale,
    /// a's home in a box "page a" that fills A, its scale keyed from 0.914 to 1
    /// about its center, which is the screen's center.
    RootKeyed,
    /// a's home in a box "card a" at (0, 0), 200 by 150, its scale keyed from
    /// 0.8 to 1 about its center, (100, 75).
    OffCenterCard,
    /// a's home in a box "card a" at (20, 10), 200 by 150, inside a box that
    /// fills A, its scale keyed from 0.9 to 1 about its own center.
    InnerCard,
    /// a's home in a box "card a" at (0, 0), 200 by 150, its scale keyed from
    /// 0.8 to 0.5 about its center, (100, 75), and held there.
    CardHeld,
    /// B's timeline holds every flight slot's record's fade at 0.5.
    FadeHeld,
    /// a's home in a box "fade a" and b's in a box "fade b", each filling its
    /// Screen. One opacity is keyed from 1 to 0.5, and the other static at 0.5:
    /// "fade a" is the keyed one when `a_keyed`, and otherwise "fade b".
    AncestorFades { a_keyed: bool },
    /// Each frame at this static opacity of its own.
    OwnOpacity(f32),
    /// Each frame's own opacity keyed from 1 to 0.3.
    OwnOpacityKeyed,
    /// One unit "a" at both ends, on a step unit with zoom 1 both ways.
    OneUnit,
    /// One unit "a" at both ends on one key, each Screen's copy with its own
    /// flight slot (two flight keys, no `transfers`), zoom 1 going and 2 back.
    OneKeyCopies,
    /// `Plain` with zoom 3 both ways.
    ZoomOutOfRange,
    /// a's home in a box scaled by (1.5, 1), and a's frame turned 0.4, so a is
    /// skewed as drawn.
    Skewed,
    /// a's frame's own scale of (-1, 1) about its center.
    Mirrored,
    /// a's home is 80 by 0, and the flight slots are in this size mode.
    ZeroHeight { mode: u64 },
    /// a's home is 0 by 0, and the flight slots are in this size mode.
    ZeroBox { mode: u64 },
    /// `CardsKeyed`'s cards, each scale keyed from 1 to 0 at half a second and
    /// back to 1.
    CardsThroughZero,
    /// The flight slots in a box "layer" that fills B, its scale keyed from 0 to
    /// 1 about its center.
    LayerFromZero,
    /// `CardsKeyed`'s cards, with one scale keyed from 0 to 1: "card a"'s when
    /// `on_a`, and otherwise "card b"'s.
    CardFromZero { on_a: bool },
    /// b's home follows a box 300 wide holding a text bound to B's "subtitle".
    BoundSubtitle,
    /// B's own opacity held at 0.5, and a box "bar" after the flight slots at
    /// (0, 270), 400 by 30.
    FadingScreen,
    /// a is a 58 by 58 thumbnail with corners of 14 at (34, 200), and b a page
    /// that fills B, at this opacity of its own.
    Page { own_opacity: f32 },
}

/// What's away from identity above or on unit E's frame. Every key runs over B's
/// one second entrance. A box "card" sits at (40, 30), 200 by 100, with E's home
/// at (10, 10) in it; without one, E's home is at (120, 90) on B.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReaderKind {
    /// Layout's placement alone.
    Placement,
    /// The card's scale, keyed from 0.5 to 1 about its center.
    CardScale,
    /// The card's turn, keyed from 0.4 to 0 about its center.
    CardTurn,
    /// The card's x keyed from 30 to 0 and its y from -20 to 0.
    CardTranslate,
    /// The card's laid-out width, keyed from 200 to 300, with E's home 10 from
    /// its right edge, so the width moves E.
    CardWidth,
    /// The card's scale, keyed from 1 to 0.5 about its center and held.
    CardHeldScale,
    /// The slot's own turn of 0.4.
    SlotTurn,
    /// The frame's own scale, keyed from 0.5 to 1 about its center.
    FrameKeyedScale,
    /// The frame's own scale, bound to 2.
    FrameBoundScale,
    /// The frame's own turn of 0.35.
    FrameTurn,
    /// A CSS-slot frame's y keyed from 12 to 0, turned 0.35 and scaled by a
    /// binding to 1.5 about its center.
    SlotFrameOffset,
    /// A CSS-slot frame with origin (0.25, 0.75), its y keyed from 12 to 0, its
    /// turn keyed from 0.3 to 0 and its x bound to 8.
    SlotFrameKeys,
    /// A hosted frame "inner", 40 by 30, fitted by contain inside the unit.
    HostedFit,
}

/// `PaintCase::MatchMarks`'s colors: the red's flight, gray 40; the panel,
/// T1 240; its child, T2 200; and B's backing, 60.
pub const MARK_FLIGHT: u32 = 0xff28_2828;
pub const MARK_PANEL: u32 = 0xfff0_f0f0;
pub const MARK_CHILD: u32 = 0xffc8_c8c8;
pub const MARK_BACKING: u32 = 0xff3c_3c3c;
/// `PaintCase::AboveBar`'s tab bar on A, and B's badge.
pub const ABOVE_BAR: u32 = 0xff00_8cff;
pub const ABOVE_BADGE: u32 = 0xffff_a000;

/// The opaque fill color of a box or unit named `name` in
/// `css_paint_fixture`: its FNV-1a hash.
pub fn paint_color(name: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    0xff00_0000 | (hash & 0x00ff_ffff)
}

pub(crate) type Css = Vec<(&'static str, V<'static>)>;

pub(crate) fn css_size(width: f32, height: f32) -> Css {
    vec![
        ("widthKind", V::U(1)),
        ("width", V::F(width)),
        ("heightKind", V::U(1)),
        ("height", V::F(height)),
    ]
}
/// Absolute, at (`left`, `top`) in its containing block.
pub(crate) fn css_at(left: f32, top: f32, width: f32, height: f32) -> Css {
    let mut css = vec![
        ("position", V::U(2)),
        ("insetLeftKind", V::U(1)),
        ("insetLeft", V::F(left)),
        ("insetTopKind", V::U(1)),
        ("insetTop", V::F(top)),
    ];
    css.extend(css_size(width, height));
    css
}
/// In the flow, with a top and a left margin.
fn css_flow(width: f32, height: f32, top: f32, left: f32) -> Css {
    let mut css = css_size(width, height);
    if top != 0.0 {
        css.push(("marginTop", V::F(top)));
    }
    if left != 0.0 {
        css.push(("marginLeft", V::F(left)));
    }
    css
}
fn css_with(mut css: Css, more: &[(&'static str, V<'static>)]) -> Css {
    css.extend_from_slice(more);
    css
}
fn css_rel(css: Css) -> Css {
    css_with(css, &[("position", V::U(1))])
}
fn css_z(css: Css, z: f32) -> Css {
    css_with(css, &[("zIndexKind", V::U(1)), ("zIndex", V::F(z))])
}

#[derive(Clone)]
enum PaintKind {
    /// A CSS box.
    Box,
    /// A resting unit, keyed with this unit key unless 0.
    Slot { unit: &'static str, key: u64 },
    /// A flight's record on the Screen.
    Flight {
        unit: &'static str,
        key: u64,
        flight: u64,
        mode: u64,
    },
    /// A plain node, which layout sees through.
    Group,
    /// A paintless translated layout box, with no record, that hugs what it
    /// holds. Its `css` is more of its `LayoutComponentStyle`.
    Translated,
    /// An `ArtboardComponentList`, bound to B's list of rows.
    List,
    /// A `Video` of the file's one video asset, with no record.
    Video,
    /// A CSS box holding a text bound to B's "subtitle".
    Subtitle,
    /// A CSS box holding a text of these words, 14 points on 18, with the
    /// file's asset `font` as its font.
    Words { words: &'static str, font: u64 },
    /// A Node holding a filled Rectangle Shape (used as a LayerMask source).
    MaskRect { at: (f32, f32), size: (f32, f32) },
}

#[derive(Clone)]
struct PaintEl {
    name: String,
    kind: PaintKind,
    css: Css,
    props: Vec<(&'static str, V<'static>)>,
    fill: bool,
    kids: Vec<PaintEl>,
    /// (property key, B number) bindings on the element itself.
    binds: Vec<(u64, &'static str)>,
    /// (property key, B number) bindings on its record.
    css_binds: Vec<(u64, &'static str)>,
    origin: Option<f32>,
    /// Grid column tracks, in points.
    tracks: Vec<f32>,
    column: Option<i64>,
    /// The name of the box masking this one.
    mask: Option<&'static str>,
    /// A box's fill, in place of `paint_color` of its name.
    color: Option<u32>,
}
impl PaintEl {
    fn new(name: &str, kind: PaintKind, css: Css) -> Self {
        Self {
            name: name.to_owned(),
            kind,
            css,
            props: Vec::new(),
            fill: true,
            kids: Vec::new(),
            binds: Vec::new(),
            css_binds: Vec::new(),
            origin: None,
            tracks: Vec::new(),
            column: None,
            mask: None,
            color: None,
        }
    }
    fn paintless(mut self) -> Self {
        self.fill = false;
        self
    }
    fn kids(mut self, kids: Vec<PaintEl>) -> Self {
        self.kids = kids;
        self
    }
    fn props(mut self, props: &[(&'static str, V<'static>)]) -> Self {
        self.props.extend_from_slice(props);
        self
    }
    fn bind(mut self, key: u64, number: &'static str) -> Self {
        self.binds.push((key, number));
        self
    }
    fn css_bind(mut self, key: u64, number: &'static str) -> Self {
        self.css_binds.push((key, number));
        self
    }
    fn origin(mut self, origin: f32) -> Self {
        self.origin = Some(origin);
        self
    }
    fn tracks(mut self, tracks: &[f32]) -> Self {
        self.tracks = tracks.to_vec();
        self
    }
    fn column(mut self, column: i64) -> Self {
        self.column = Some(column);
        self
    }
    fn mask(mut self, source: &'static str) -> Self {
        self.mask = Some(source);
        self
    }
    fn color(mut self, color: u32) -> Self {
        self.color = Some(color);
        self
    }
}
fn bx(name: &str, css: Css) -> PaintEl {
    PaintEl::new(name, PaintKind::Box, css)
}
/// A resting slot named for its unit.
fn rest(unit: &'static str, key: u64, css: Css) -> PaintEl {
    PaintEl::new(unit, PaintKind::Slot { unit, key }, css)
}
/// A resting slot named `name` for `unit`.
fn rest_as(name: &str, unit: &'static str, key: u64, css: Css) -> PaintEl {
    PaintEl::new(name, PaintKind::Slot { unit, key }, css)
}
fn at_rest(unit: &'static str, key: u64, left: f32, top: f32, width: f32, height: f32) -> PaintEl {
    rest(unit, key, css_at(left, top, width, height))
}
fn flight_slot(name: &str, unit: &'static str, key: u64, flight: u64, mode: u64) -> PaintEl {
    PaintEl::new(
        name,
        PaintKind::Flight {
            unit,
            key,
            flight,
            mode,
        },
        Vec::new(),
    )
}
/// Unit `unit`'s Layout-mode CSS flight slot, "`unit` flight".
fn fly(unit: &'static str, key: u64, flight: u64) -> PaintEl {
    flight_slot(&format!("{unit} flight"), unit, key, flight, 1)
}
/// A unit: a CSS artboard filled with its own color. A turned or scaled
/// unit pivots about its center. A scaled unit binds its scale to the Unit
/// model's "scale", `scale` in every resting slot that holds it. A tappable unit
/// has an opaque, paintless target of its size and a machine whose "hits"
/// a pointer down on that target sets to 9, and each slot that holds it
/// has a `NestedStateMachine`. A keyed unit plays its own timeline, one
/// second from load, through such a machine.
#[derive(Clone, Copy)]
struct PaintUnit {
    name: &'static str,
    size: (f32, f32),
    turn: f32,
    scaled: bool,
    scale: f32,
    /// Its x bound to the Unit model's number, as `scale` is.
    bound_x: bool,
    /// Its origin, when it isn't its center or unset.
    origin: Option<(f32, f32)>,
    opacity: f32,
    tappable: bool,
    keyed: Option<UnitKey>,
    /// Its fill, in place of `paint_color` of its name.
    color: Option<u32>,
    /// It carries an enabled `BitmapCache`.
    cached: bool,
    /// A `NestedArtboardLeaf` inside it, fitted by contain, of this artboard.
    hosts: Option<u64>,
    /// Its corner radius, on all four corners.
    corner: f32,
    /// Its static own scale, when it has one.
    own_scale: Option<(f32, f32)>,
    /// It holds a child "child" (`child_kind`), 30 by 20, 10 from its
    /// containing block's right and bottom.
    child: bool,
    /// A box shadow under its fill, as the compiler writes one, and whether
    /// it is inset.
    shadow: Option<(Shadow, bool)>,
    /// A text of these words, 20 points on 24, in its flow, filling its
    /// width, so it wraps to the unit's width.
    text: Option<&'static str>,
    /// Padding on every side, with its box a content box: its CSS size is
    /// inside the padding, its border box that plus twice this.
    padding: f32,
    /// Its layout interpolates linearly over a second, as a Custom
    /// animation style.
    interpolated: bool,
    /// It is this one element, `ElementKind`, and nothing else.
    element: Option<ElementKind>,
    /// What its child is, when it has one.
    child_kind: ChildKind,
    /// It has no fill, so it draws nothing of its own.
    bare: bool,
    /// A placement's placed root's own turn and scale, about its center.
    root: Option<(f32, f32)>,
    /// A placement's placed root is a native layout artboard, not a CSS
    /// one, with its origin at its center: its frame starts half its size
    /// before its placement's origin.
    native_root: bool,
}
/// What a unit's own timeline keys, from 0 to this many points.
#[derive(Clone, Copy)]
enum UnitKey {
    /// The height of a box S, 300 wide, in flow inside it.
    Child(f32),
    /// The top padding on its own record.
    Padding(f32),
    /// As a list row: the height on its own record, which also gives it its
    /// width and size, and its default machine plays the timeline.
    RowHeight(f32),
    /// Its own turn, from this many radians to 0.
    Turn(f32),
    /// Its own transform properties, as (key, from, to).
    Own(&'static [(u64, f32, f32)]),
    /// It holds "row", a flex row filling its width, of two boxes 40 by 30,
    /// "one" and "two"; its timeline switches the row to a column at frame
    /// 30.
    Flow,
}
fn unit(name: &'static str, width: f32, height: f32) -> PaintUnit {
    PaintUnit {
        name,
        size: (width, height),
        turn: 0.0,
        scaled: false,
        scale: 2.0,
        bound_x: false,
        origin: None,
        opacity: 1.0,
        tappable: false,
        keyed: None,
        color: None,
        cached: false,
        hosts: None,
        corner: 0.0,
        own_scale: None,
        child: false,
        shadow: None,
        text: None,
        padding: 0.0,
        interpolated: false,
        element: None,
        child_kind: ChildKind::Box,
        bare: false,
        root: None,
        native_root: false,
    }
}
impl PaintUnit {
    fn element(mut self, kind: ElementKind) -> Self {
        self.element = Some(kind);
        self
    }
    fn root(mut self, turn: f32, scale: f32) -> Self {
        self.root = Some((turn, scale));
        self
    }
    fn native_root(mut self) -> Self {
        self.native_root = true;
        self
    }
    /// It places "`name` inner": it is a placement, or its child is one.
    fn places(&self) -> bool {
        self.element == Some(ElementKind::Placement)
            || (self.child && self.child_kind == ChildKind::Element(ElementKind::Placement))
    }
    /// It is, or its child is, an element of `kind`.
    fn has_element(&self, kind: ElementKind) -> bool {
        self.element == Some(kind) || (self.child && self.child_kind == ChildKind::Element(kind))
    }
    /// The objects of its child, from object `id`, under `parent`: the
    /// child's record holds it 30 by 20 out of the flow, 10 from its
    /// containing block's right and bottom. `inner` is the artboard a placement places.
    fn child_objects(
        &self,
        id: u64,
        parent: u64,
        inner: u64,
    ) -> Vec<(&'static str, Vec<(&'static str, V<'static>)>)> {
        use V::*;
        let mut css = vec![
            ("position", U(2)),
            ("insetRightKind", U(1)),
            ("insetRight", F(10.0)),
            ("insetBottomKind", U(1)),
            ("insetBottom", F(10.0)),
        ];
        css.extend(css_size(30.0, 20.0));
        let color = Color(paint_color(&format!("{} child", self.name)));
        let boxed = |fill: bool| {
            let mut record = vec![("parentId", U(id))];
            record.extend(css.iter().cloned());
            let mut objects = vec![
                (
                    "LayoutComponent",
                    vec![
                        ("name", S("child")),
                        ("parentId", U(parent)),
                        ("styleId", U(id + 1)),
                    ],
                ),
                ("LayoutComponentStyle", vec![("parentId", U(id))]),
                ("LayoutCssStyle", record),
            ];
            if fill {
                objects.push(("Fill", vec![("parentId", U(id))]));
                objects.push((
                    "SolidColor",
                    vec![("parentId", U(id + 3)), ("colorValue", color.clone())],
                ));
            }
            objects
        };
        match self.child_kind {
            ChildKind::Box => boxed(true),
            ChildKind::Shape => {
                let mut objects = boxed(false);
                objects.extend([
                    (
                        "Shape",
                        vec![("parentId", U(id)), ("x", F(15.0)), ("y", F(10.0))],
                    ), // id + 3
                    (
                        "Rectangle",
                        vec![
                            ("parentId", U(id + 3)),
                            ("width", F(30.0)),
                            ("height", F(20.0)),
                        ],
                    ),
                    ("Fill", vec![("parentId", U(id + 3))]), // id + 5
                    (
                        "SolidColor",
                        vec![("parentId", U(id + 5)), ("colorValue", color)],
                    ),
                ]);
                objects
            }
            ChildKind::Element(kind) => self.kind_objects(kind, id, parent, "child", &css, inner),
            ChildKind::Viewport => {
                let mut viewport = vec![
                    ("parentId", U(id)),
                    ("position", U(3)),
                    ("overflowX", U(2)),
                    ("overflowY", U(2)),
                ];
                viewport.extend(css.iter().skip(1).cloned());
                let mut shape = vec![
                    ("parentId", U(id + 3)),
                    ("position", U(2)),
                    ("insetLeftKind", U(1)),
                    ("insetTopKind", U(1)),
                ];
                shape.extend(css_size(30.0, 20.0));
                vec![
                    (
                        "LayoutComponent",
                        vec![
                            ("name", S("viewport")),
                            ("parentId", U(parent)),
                            ("styleId", U(id + 1)),
                        ],
                    ),
                    ("LayoutComponentStyle", vec![("parentId", U(id))]),
                    ("LayoutCssStyle", viewport),
                    (
                        "LayoutComponent",
                        vec![
                            ("name", S("child")),
                            ("parentId", U(id)),
                            ("styleId", U(id + 4)),
                        ],
                    ), // id + 3
                    ("LayoutComponentStyle", vec![("parentId", U(id + 3))]),
                    ("LayoutCssStyle", shape),
                    ("Fill", vec![("parentId", U(id + 3))]), // id + 6
                    (
                        "SolidColor",
                        vec![("parentId", U(id + 6)), ("colorValue", color)],
                    ),
                ]
            }
        }
    }
    /// The objects of its one element, from object `id`, under `parent`,
    /// named `name`: the element, the layout participant a text, an image or
    /// a video hosts, its CSS record `css` on the element, and what it
    /// paints. `inner` is the artboard a placement places.
    fn element_objects<'a>(
        &self,
        id: u64,
        parent: u64,
        name: &'a str,
        css: &[(&'static str, V<'static>)],
        inner: u64,
    ) -> Vec<(&'static str, Vec<(&'static str, V<'a>)>)> {
        let kind = self.element.expect("an element unit");
        self.kind_objects(kind, id, parent, name, css, inner)
    }
    /// `element_objects` for an element of `kind`.
    fn kind_objects<'a>(
        &self,
        kind: ElementKind,
        id: u64,
        parent: u64,
        name: &'a str,
        css: &[(&'static str, V<'static>)],
        inner: u64,
    ) -> Vec<(&'static str, Vec<(&'static str, V<'a>)>)> {
        use V::*;
        let mut objects = Vec::new();
        let mut record = vec![("parentId", U(id))];
        record.extend(css.iter().cloned());
        let hosted = |element: &'static str, mut props: Vec<(&'static str, V<'a>)>| {
            props.splice(0..0, [("name", S(name)), ("parentId", U(parent))]);
            vec![
                (element, props),
                ("LayoutParticipant", vec![("parentId", U(id))]),
                ("LayoutCssStyle", record.clone()),
            ]
        };
        match kind {
            ElementKind::Text => {
                objects.extend(hosted("Text", Vec::new())); // id to id + 2
                objects.extend([
                    (
                        "TextStylePaint",
                        vec![
                            ("parentId", U(id)),
                            ("fontAssetId", U(0)),
                            ("fontSize", F(20.0)),
                            ("lineHeight", F(24.0)),
                        ],
                    ), // id + 3
                    ("Fill", vec![("parentId", U(id + 3))]), // id + 4
                    (
                        "SolidColor",
                        vec![
                            ("parentId", U(id + 4)),
                            (
                                "colorValue",
                                Color(paint_color(&format!("{} text", self.name))),
                            ),
                        ],
                    ),
                    (
                        "TextValueRun",
                        vec![
                            ("parentId", U(id)),
                            ("styleId", U(id + 3)),
                            ("text", S(ELEMENT_WORDS)),
                        ],
                    ),
                ]);
            }
            ElementKind::Image => objects.extend(hosted(
                "Image",
                vec![
                    ("assetId", U(0)),
                    ("originX", F(0.25)),
                    ("originY", F(0.75)),
                ],
            )),
            // Its poster is the file's second asset (`paint_file_shaped`).
            ElementKind::Video => objects.extend(hosted(
                "Video",
                vec![("assetId", U(0)), ("posterAssetId", U(1))],
            )),
            ElementKind::Placement => objects.extend([
                (
                    "NestedArtboardLayout",
                    vec![
                        ("name", S(name)),
                        ("parentId", U(parent)),
                        ("artboardId", U(inner)),
                    ],
                ),
                ("LayoutCssStyle", record),
            ]),
        }
        objects
    }
}

/// The artboard placement unit `name` places, "`name` inner": after every
/// unit (Screens A and B are 0 and 1, then the units), in the units' order.
fn inner_artboard(units: &[PaintUnit], name: &str) -> u64 {
    let placements = units
        .iter()
        .take_while(|u| u.name != name)
        .filter(|u| u.places())
        .count();
    (2 + units.len() + placements) as u64
}

/// The words an `ElementKind::Text` unit shows.
const ELEMENT_WORDS: &str = "Breathe in slowly and let the day settle";

/// A placement unit's placed artboard, "`unit` inner": a CSS root of the
/// unit's size, its own turn and scale about its center, that paints
/// `paint_color("<unit> inner")` and holds a box "`unit` inner child", 30 by
/// 20, 10 from its right and bottom.
fn placed_root(b: &mut Vec<u8>, u: &PaintUnit) {
    use V::*;
    let name = format!("{} inner", u.name);
    if u.native_root {
        obj(
            b,
            "Artboard",
            &[
                ("name", S(&name)),
                ("width", F(u.size.0)),
                ("height", F(u.size.1)),
                ("originX", F(0.5)),
                ("originY", F(0.5)),
                ("styleId", U(1)),
                ("clip", B(false)),
            ],
        ); // 0
        obj(b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
        obj(b, "Fill", &[("parentId", U(0))]); // 2
        obj(
            b,
            "SolidColor",
            &[
                ("parentId", U(2)),
                ("colorValue", Color(paint_color(&name))),
            ],
        ); // 3
        return;
    }
    let mut props = vec![
        ("name", S(&name)),
        ("width", F(u.size.0)),
        ("height", F(u.size.1)),
        ("styleId", U(2)),
        ("clip", B(false)),
    ];
    if let Some((turn, scale)) = u.root {
        props.extend([
            ("originX", F(0.5)),
            ("originY", F(0.5)),
            ("rotation", F(turn)),
            ("scaleX", F(scale)),
            ("scaleY", F(scale)),
        ]);
    }
    obj(b, "Artboard", &props); // 0
    obj(b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(b, "Fill", &[("parentId", U(0))]); // 3
    obj(
        b,
        "SolidColor",
        &[
            ("parentId", U(3)),
            ("colorValue", Color(paint_color(&name))),
        ],
    ); // 4
    obj(
        b,
        "LayoutComponent",
        &[("name", S("child")), ("parentId", U(0)), ("styleId", U(6))],
    ); // 5
    obj(b, "LayoutComponentStyle", &[("parentId", U(5))]); // 6
    let mut record = vec![
        ("parentId", U(5)),
        ("position", U(2)),
        ("insetRightKind", U(1)),
        ("insetRight", F(10.0)),
        ("insetBottomKind", U(1)),
        ("insetBottom", F(10.0)),
    ];
    record.extend(css_size(30.0, 20.0));
    obj(b, "LayoutCssStyle", &record); // 7
    obj(b, "Fill", &[("parentId", U(5))]); // 8
    obj(
        b,
        "SolidColor",
        &[
            ("parentId", U(8)),
            ("colorValue", Color(paint_color(&format!("{name} child")))),
        ],
    ); // 9
}

/// A record that fills its parent.
fn filling_css() -> Css {
    vec![
        ("flexShrink", V::F(0.0)),
        ("widthKind", V::U(7)),
        ("widthPercent", V::F(100.0)),
        ("heightKind", V::U(7)),
        ("heightPercent", V::F(100.0)),
    ]
}

impl PaintUnit {
    fn interpolated(mut self) -> Self {
        self.interpolated = true;
        self
    }
    /// Its `LayoutComponentStyle`'s properties, under `parent`.
    fn style(&self, parent: u64) -> Vec<(&'static str, V)> {
        let mut style = vec![("parentId", V::U(parent))];
        if self.corner != 0.0 {
            style.push(("cornerRadiusTL", V::F(self.corner)));
        }
        if self.interpolated {
            style.extend([
                ("animationStyleType", V::U(2)),
                ("interpolationType", V::U(1)),
                ("interpolationTime", V::F(1.0)),
            ]);
        }
        style
    }
    fn padded(mut self, padding: f32) -> Self {
        self.padding = padding;
        self
    }
    /// A content box with `padding` on every side, as a record's properties.
    fn padding_css(&self) -> Css {
        if self.padding == 0.0 {
            return Vec::new();
        }
        let p = V::F(self.padding);
        vec![
            ("boxSizing", V::U(0)),
            ("paddingTop", p),
            ("paddingRight", p),
            ("paddingBottom", p),
            ("paddingLeft", p),
        ]
    }
    fn shadowed(mut self, shadow: Shadow, inset: bool) -> Self {
        self.shadow = Some((shadow, inset));
        self
    }
    fn texted(mut self, words: &'static str) -> Self {
        self.text = Some(words);
        self
    }
    /// Whether it holds anything but its fill, besides a shadow or a text.
    fn holds_more(&self) -> bool {
        self.child || self.cached || self.tappable || self.hosts.is_some() || self.keyed.is_some()
    }
    fn turned(mut self, turn: f32) -> Self {
        self.turn = turn;
        self
    }
    fn scaled(mut self) -> Self {
        self.scaled = true;
        self
    }
    fn scaled_by(mut self, scale: f32) -> Self {
        self.scaled = true;
        self.scale = scale;
        self
    }
    fn bound_x(mut self, x: f32) -> Self {
        self.bound_x = true;
        self.scale = x;
        self
    }
    fn origin(mut self, x: f32, y: f32) -> Self {
        self.origin = Some((x, y));
        self
    }
    fn hosts(mut self, artboard: u64) -> Self {
        self.hosts = Some(artboard);
        self
    }
    fn corner(mut self, corner: f32) -> Self {
        self.corner = corner;
        self
    }
    fn own_scale(mut self, x: f32, y: f32) -> Self {
        self.own_scale = Some((x, y));
        self.origin(0.5, 0.5)
    }
    fn with_child(mut self) -> Self {
        self.child = true;
        self
    }
    fn with_child_of(mut self, kind: ChildKind) -> Self {
        self.child = true;
        self.child_kind = kind;
        self
    }
    fn bare(mut self) -> Self {
        self.bare = true;
        self
    }
    fn modeled(&self) -> bool {
        self.scaled || self.bound_x
    }
    fn faded(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }
    fn tappable(mut self) -> Self {
        self.tappable = true;
        self
    }
    fn keyed(mut self, keyed: UnitKey) -> Self {
        self.keyed = Some(keyed);
        self
    }
    fn colored(mut self, color: u32) -> Self {
        self.color = Some(color);
        self
    }
    fn cached(mut self) -> Self {
        self.cached = true;
        self
    }
}
/// The machine's number at `input`, `name`, which a pointer down on object
/// `target` sets to 9.
fn hit_listener(b: &mut Vec<u8>, target: u64, name: &str, input: u64) {
    use V::*;
    obj(
        b,
        "StateMachineNumber",
        &[("name", S(name)), ("value", F(0.0))],
    );
    obj(
        b,
        "StateMachineListenerSingle",
        &[("targetId", U(target)), ("listenerTypeValue", U(2))],
    );
    obj(
        b,
        "ListenerNumberChange",
        &[("inputId", U(input)), ("value", F(9.0))],
    );
}
/// A text of `words` at object `id`, a child of `parent`: the Text, its
/// style (20 points on 24, the file's font 0), the style's fill and color,
/// and one run (`id` to `id + 4`).
fn unit_text(b: &mut Vec<u8>, id: u64, parent: u64, words: &str, color: u32) {
    use V::*;
    obj(b, "Text", &[("parentId", U(parent))]); // id
    obj(
        b,
        "TextStylePaint",
        &[
            ("parentId", U(id)),
            ("fontAssetId", U(0)),
            ("fontSize", F(20.0)),
            ("lineHeight", F(24.0)),
        ],
    ); // id + 1
    obj(b, "Fill", &[("parentId", U(id + 1))]); // id + 2
    obj(
        b,
        "SolidColor",
        &[("parentId", U(id + 2)), ("colorValue", Color(color))],
    ); // id + 3
    obj(
        b,
        "TextValueRun",
        &[
            ("parentId", U(id)),
            ("styleId", U(id + 1)),
            ("text", S(words)),
        ],
    ); // id + 4
}
/// An element unit's artboard: a CSS root of its size that paints nothing,
/// holding its one element filling it. `inner` is the artboard a placement
/// places.
fn element_unit(b: &mut Vec<u8>, u: &PaintUnit, inner: u64) {
    use V::*;
    assert!(
        u.turn == 0.0
            && !u.modeled()
            && u.opacity == 1.0
            && u.own_scale.is_none()
            && u.origin.is_none()
            && u.corner == 0.0
            && u.shadow.is_none()
            && u.text.is_none()
            && u.padding == 0.0
            && !u.interpolated
            && !u.holds_more(),
        "an element unit is its element and nothing else"
    );
    obj(
        b,
        "Artboard",
        &[
            ("name", S(u.name)),
            ("width", F(u.size.0)),
            ("height", F(u.size.1)),
            ("styleId", U(2)),
            ("clip", B(false)),
        ],
    ); // 0
    obj(b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let name = format!("{} element", u.name);
    for (kind, props) in u.element_objects(3, 0, &name, &filling_css(), inner) {
        obj(b, kind, &props);
    }
}

/// A box unit's artboard. `inner` is the artboard its child places, when
/// its child is a placement.
fn paint_unit(b: &mut Vec<u8>, u: &PaintUnit, inner: u64) {
    use V::*;
    let mut props = vec![
        ("name", S(u.name)),
        ("width", F(u.size.0)),
        ("height", F(u.size.1)),
        ("styleId", U(2)),
        ("clip", B(false)),
    ];
    let origin = u
        .origin
        .or((u.turn != 0.0 || u.scaled).then_some((0.5, 0.5)));
    if let Some((x, y)) = origin {
        props.extend([("originX", F(x)), ("originY", F(y))]);
    }
    if u.turn != 0.0 {
        props.push(("rotation", F(u.turn)));
    }
    if u.opacity != 1.0 {
        props.push(("opacity", F(u.opacity)));
    }
    if let Some((x, y)) = u.own_scale {
        props.extend([("scaleX", F(x)), ("scaleY", F(y))]);
    }
    if u.modeled() {
        props.push(("viewModelId", U(PAINT_UNIT_VM)));
    }
    let row = matches!(u.keyed, Some(UnitKey::RowHeight(_)));
    if row {
        props.extend([
            ("viewModelId", U(PAINT_UNIT_VM)),
            ("defaultStateMachineId", U(0)),
        ]);
    }
    obj(b, "Artboard", &props); // 0
    if u.scaled {
        bind(b, 16, &[PAINT_UNIT_VM as u8, 0]);
        bind(b, 17, &[PAINT_UNIT_VM as u8, 0]);
    }
    if u.bound_x {
        bind(b, 13, &[PAINT_UNIT_VM as u8, 0]);
    }
    let mut record = vec![("parentId", U(0))];
    if row {
        record.extend(css_size(u.size.0, u.size.1));
    }
    record.extend(u.padding_css());
    obj(b, "LayoutCssStyle", &record); // 1
    obj(b, "LayoutComponentStyle", &u.style(0)); // 2
    assert!(
        (u.shadow.is_none() && u.text.is_none()) || !u.holds_more(),
        "a unit with a shadow or a text holds nothing else"
    );
    // A shadow's Fill comes first, so it draws below the fill.
    if let Some((shadow, inset)) = u.shadow {
        unit_shadow_paint(b, shadow.color, shadow, inset); // 3 to 6
    }
    assert!(
        !u.bare || (u.shadow.is_none() && u.text.is_none()),
        "a bare unit has no shadow or text"
    );
    let fill = if u.shadow.is_some() { 7 } else { 3 };
    if !u.bare {
        obj(b, "Fill", &[("parentId", U(0))]); // 3, or 7 after a shadow
        obj(
            b,
            "SolidColor",
            &[
                ("parentId", U(fill)),
                (
                    "colorValue",
                    Color(u.color.unwrap_or_else(|| paint_color(u.name))),
                ),
            ],
        ); // 4, or 8
    }
    if let Some(words) = u.text {
        unit_text(
            b,
            fill + 2,
            0,
            words,
            paint_color(&format!("{} text", u.name)),
        );
    }
    if u.child {
        assert!(
            !u.cached && !u.tappable && u.hosts.is_none(),
            "a unit with a child holds nothing else"
        );
        assert!(
            u.child_kind == ChildKind::Box || u.keyed.is_none(),
            "a unit with a shape or an element child is not keyed"
        );
        let at = if u.bare { 3 } else { 5 };
        for (kind, props) in u.child_objects(at, 0, inner) {
            obj(b, kind, &props);
        } // 5 on, or 3 when bare
    }
    if u.cached {
        assert!(
            !u.tappable && u.keyed.is_none(),
            "a cached unit holds nothing else"
        );
        obj(b, "BitmapCache", &[("parentId", U(0))]); // 5
    }
    if let Some(artboard) = u.hosts {
        obj(
            b,
            "NestedArtboardLeaf",
            &[
                ("parentId", U(0)),
                ("artboardId", U(artboard)),
                ("fit", U(1)),
            ],
        );
    }
    if u.tappable {
        obj(
            b,
            "Shape",
            &[
                ("parentId", U(0)),
                ("x", F(u.size.0 / 2.0)),
                ("y", F(u.size.1 / 2.0)),
                ("drawableFlags", U(PAINT_OPAQUE)),
            ],
        ); // 5
        obj(
            b,
            "Rectangle",
            &[
                ("parentId", U(5)),
                ("width", F(u.size.0)),
                ("height", F(u.size.1)),
            ],
        );
        machine(b, false);
        hit_listener(b, 5, "hits", 0);
    }
    if let Some(keyed) = u.keyed {
        let mut art = PaintArt {
            b: &mut *b,
            units: &[],
            numbers: &[],
            next: 5,
            names: [("frame".to_owned(), 0), ("frame.css".to_owned(), 1)].into(),
            masks: Vec::new(),
            unit_tracks: Vec::new(),
            carried: Default::default(),
            unexpressible: None,
        };
        let tracks = match keyed {
            UnitKey::Child(to) => {
                art.emit(&bx("S", css_size(300.0, 0.0)).paintless(), 0);
                vec![track("S.css", 61025, &[(0, 0.0), (60, to)])]
            }
            UnitKey::Padding(to) => vec![track("frame.css", 61063, &[(0, 0.0), (60, to)])],
            UnitKey::RowHeight(to) => vec![track("frame.css", 61025, &[(0, 0.0), (60, to)])],
            UnitKey::Turn(from) => vec![track("frame", 15, &[(0, from), (60, 0.0)])],
            UnitKey::Own(keys) => keys
                .iter()
                .map(|&(key, from, to)| track("frame", key, &[(0, from), (60, to)]))
                .collect(),
            UnitKey::Flow => {
                art.emit(&flow_row(), 0);
                vec![flow_switch()]
            }
        };
        let names = art.names;
        paint_entrance(b, &tracks, &names);
        machine(b, true);
    }
}

/// `UnitKey::Flow`'s row: a flex row of two boxes 40 by 30.
fn flow_row() -> PaintEl {
    bx("row", vec![("display", V::U(1))]).paintless().kids(vec![
        bx("one", css_size(40.0, 30.0)),
        bx("two", css_size(40.0, 30.0)),
    ])
}
/// `UnitKey::Flow`'s key: the row's direction, a row to frame 30, then a
/// column.
fn flow_switch() -> PaintTrack {
    PaintTrack {
        whole: Whole::Uint,
        ..hold("row.css", 61006, &[(0, 0.0), (30, 2.0)])
    }
}
/// A track of B's entrance timeline, on a named object of B: an element,
/// "`name`.css" (its record), "`name`.track`n`" (its nth grid track) or
/// "`name`.place" (its grid placement).
#[derive(Clone)]
struct PaintTrack {
    target: String,
    key: u64,
    frames: Vec<(u64, f32)>,
    hold: bool,
    /// The keyframe type, which is the keyed field's: a number, an int or a
    /// uint (an enum such as `flexDirection`).
    whole: Whole,
    /// On the Screen's cubic curve, `PaintSpec::ease`.
    eased: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum Whole {
    No,
    Int,
    Uint,
}
fn track(target: &str, key: u64, frames: &[(u64, f32)]) -> PaintTrack {
    PaintTrack {
        target: target.to_owned(),
        key,
        frames: frames.to_vec(),
        hold: false,
        whole: Whole::No,
        eased: false,
    }
}
fn hold(target: &str, key: u64, frames: &[(u64, f32)]) -> PaintTrack {
    PaintTrack {
        hold: true,
        ..track(target, key, frames)
    }
}
fn eased(target: &str, key: u64, frames: &[(u64, f32)]) -> PaintTrack {
    PaintTrack {
        eased: true,
        ..track(target, key, frames)
    }
}

/// A step: name, from, to, and its units as [incoming unit key, outgoing
/// unit key, incoming flight key, outgoing flight key, transfers (1 when the
/// unit flies one instance)].
type PaintStep = (&'static str, &'static str, &'static str, Vec<[u64; 5]>);

struct PaintSpec {
    size: (f32, f32),
    units: Vec<PaintUnit>,
    a: Vec<PaintEl>,
    b: Vec<PaintEl>,
    tracks: Vec<PaintTrack>,
    /// A's own entrance timeline, which gives A a machine.
    a_tracks: Vec<PaintTrack>,
    /// What each step's units write for `zoom`, in `steps`' order. 0 writes
    /// nothing.
    zoom: [u64; 2],
    /// B's model numbers.
    numbers: Vec<(&'static str, f32)>,
    /// The objects on B whose pointer down sets the number of B's machine
    /// each names to 9.
    listeners: Vec<(&'static str, &'static str)>,
    steps: Vec<PaintStep>,
    /// B's root as a CSS grid with these column tracks, in points, named
    /// "root.track0" on.
    root_grid: Vec<f32>,
    /// B's model has a list of one row, an item of the Unit model, so the
    /// row is the unit whose artboard has that model.
    list: bool,
    /// B's root paints this under everything on it.
    backing: Option<u32>,
    /// The page clips by its frame, as the compiler writes a page.
    page_clips: bool,
    /// The curve of B's eased tracks, as cubic-bezier's four numbers.
    ease: Option<[f32; 4]>,
    /// B's model has a string "subtitle" of this value, after its numbers,
    /// and the file embeds the font its text draws with.
    subtitle: Option<&'static str>,
    /// In place, more unit keys whose resting slots are written as boxed
    /// placements, as the transferring ones are
    /// (`PaintShape::InPlaceBoxedCopies`).
    boxed: Vec<u64>,
}
impl PaintSpec {
    fn new(units: Vec<PaintUnit>, a: Vec<PaintEl>, b: Vec<PaintEl>) -> Self {
        Self {
            size: (400.0, 300.0),
            units,
            a,
            b,
            tracks: Vec::new(),
            a_tracks: Vec::new(),
            zoom: [0, 0],
            numbers: Vec::new(),
            listeners: Vec::new(),
            steps: Vec::new(),
            root_grid: Vec::new(),
            list: false,
            backing: None,
            page_clips: false,
            ease: None,
            subtitle: None,
            boxed: Vec::new(),
        }
    }
    /// The unit keys a step transfers.
    fn transferring(&self) -> Vec<u64> {
        self.steps
            .iter()
            .flat_map(|(_, _, _, units)| units)
            .filter(|unit| unit[4] == 1)
            .flat_map(|unit| [unit[0], unit[1]])
            .collect()
    }
    fn root_grid(mut self, tracks: &[f32]) -> Self {
        self.root_grid = tracks.to_vec();
        self
    }
    /// One-version units, (unit key, flight key): "go" A to B, "back" B to A.
    fn one_version(mut self, units: &[(u64, u64)]) -> Self {
        let units: Vec<_> = units.iter().map(|&(k, f)| [k, k, f, f, 1]).collect();
        self.steps.push(("go", "A", "B", units.clone()));
        self.steps.push(("back", "B", "A", units));
        self
    }
    fn tracks(mut self, tracks: Vec<PaintTrack>) -> Self {
        self.tracks = tracks;
        self
    }
    fn a_tracks(mut self, tracks: Vec<PaintTrack>) -> Self {
        self.a_tracks = tracks;
        self
    }
    fn numbers(mut self, numbers: &[(&'static str, f32)]) -> Self {
        self.numbers = numbers.to_vec();
        self
    }
    /// The same page with each unit that transfers flying as two copies, as
    /// an in-place page must (PR A refuses `transfers` in place): its flight
    /// slot carries the leaving copy and gains a twin just after it,
    /// "`name` arriving" with flight key `COPY_FLIGHT` more, for the arriving
    /// copy, with the slot's tracks. The leaving copy is held at fade 0, so
    /// one copy shows, as one instance did.
    fn two_copies(mut self) -> Self {
        let mut moved = std::collections::HashSet::new();
        for (_, _, _, units) in &mut self.steps {
            for unit in units.iter_mut().filter(|unit| unit[4] == 1) {
                let flight = unit[2];
                moved.insert(flight);
                *unit = [unit[0], unit[1], flight + COPY_FLIGHT, flight, 0];
            }
        }
        if moved.is_empty() {
            return self;
        }
        fn twin(
            els: &mut Vec<PaintEl>,
            moved: &std::collections::HashSet<u64>,
            names: &mut Vec<String>,
        ) {
            let mut out = Vec::new();
            for mut el in std::mem::take(els) {
                twin(&mut el.kids, moved, names);
                let arriving = match el.kind {
                    PaintKind::Flight {
                        unit,
                        key,
                        flight,
                        mode,
                    } if moved.contains(&flight) => Some(PaintKind::Flight {
                        unit,
                        key,
                        flight: flight + COPY_FLIGHT,
                        mode,
                    }),
                    _ => None,
                };
                let twin = arriving.map(|kind| {
                    names.push(el.name.clone());
                    PaintEl {
                        name: format!("{} arriving", el.name),
                        kind,
                        ..el.clone()
                    }
                });
                out.push(el);
                out.extend(twin);
            }
            *els = out;
        }
        let mut names = Vec::new();
        twin(&mut self.a, &moved, &mut names);
        twin(&mut self.b, &moved, &mut names);
        for tracks in [&mut self.tracks, &mut self.a_tracks] {
            let mut added = Vec::new();
            for name in &names {
                let live = format!("{name}.live");
                for t in tracks.iter().filter(|t| t.target == live) {
                    added.push(PaintTrack {
                        target: format!("{name} arriving.live"),
                        ..t.clone()
                    });
                }
            }
            tracks.extend(added);
        }
        for name in &names {
            let live = format!("{name}.live");
            if !self
                .tracks
                .iter()
                .any(|t| t.target == live && t.key == 62036)
            {
                self.tracks.push(hold(&live, 62036, &[(0, 0.0)]));
            }
        }
        self
    }
    /// The page without what a step needs: no steps, no flight slots and
    /// no unit keys, so in place no flight keys or records.
    fn stripped(mut self) -> Self {
        fn strip(els: &mut Vec<PaintEl>) {
            els.retain(|el| !matches!(el.kind, PaintKind::Flight { .. }));
            for el in els.iter_mut() {
                if let PaintKind::Slot { key, .. } = &mut el.kind {
                    *key = 0;
                }
                strip(&mut el.kids);
            }
        }
        assert!(
            self.tracks.is_empty() && self.a_tracks.is_empty(),
            "a stripped page keys nothing"
        );
        self.steps.clear();
        self.zoom = [0, 0];
        strip(&mut self.a);
        strip(&mut self.b);
        self
    }
}

/// How much a transferring unit's arriving flight key is above its own, in
/// `PaintSpec::two_copies`.
const COPY_FLIGHT: u64 = 50;

struct PaintArt<'a> {
    b: &'a mut Vec<u8>,
    units: &'a [PaintUnit],
    numbers: &'a [(&'static str, f32)],
    next: u64,
    names: std::collections::HashMap<String, u64>,
    masks: Vec<(u64, &'static str)>,
    /// The keyed units' own tracks, on their inline boxes, for the Screen's
    /// timeline (in place).
    unit_tracks: Vec<PaintTrack>,
    /// In place: the unit keys of units a step transfers, whose resting
    /// slots are written as boxed placements (`PaintShape::InPlaceCarry`).
    carried: std::collections::HashSet<u64>,
    /// Why this page has no in-place shape, when it has none.
    unexpressible: Option<&'static str>,
}
impl PaintArt<'_> {
    fn add(&mut self, kind: &str, props: &[(&str, V<'_>)]) -> u64 {
        obj(self.b, kind, props);
        self.next += 1;
        self.next - 1
    }
    /// The artboard a placement unit `name` places: after every unit, in
    /// the units' order.
    fn inner_artboard(&self, name: &str) -> u64 {
        inner_artboard(self.units, name)
    }
    fn unit(&self, name: &str) -> (u64, PaintUnit) {
        let at = self
            .units
            .iter()
            .position(|u| u.name == name)
            .unwrap_or_else(|| panic!("unit {name}"));
        (2 + at as u64, self.units[at])
    }
    fn number(&self, name: &str) -> u8 {
        self.numbers
            .iter()
            .position(|(n, _)| *n == name)
            .unwrap_or_else(|| panic!("number {name}")) as u8
    }
    fn binds(&mut self, binds: &[(u64, &'static str)]) {
        for &(key, number) in binds {
            let number = self.number(number);
            bind(self.b, key, &[PAINT_B_VM as u8, number]);
        }
    }
    fn record(&mut self, el: &PaintEl, parent: u64, css: &[(&'static str, V<'static>)]) {
        let mut props = vec![("parentId", V::U(parent))];
        props.extend_from_slice(css);
        let id = self.add("LayoutCssStyle", &props);
        self.names.insert(format!("{}.css", el.name), id);
        self.binds(&el.css_binds);
    }
    fn scale_model(&mut self, slot: u64, scale: f32) {
        let model = self.add(
            "ViewModelInstance",
            &[
                ("viewModelId", V::U(PAINT_UNIT_VM)),
                ("parentId", V::U(slot)),
            ],
        );
        self.add(
            "ViewModelInstanceNumber",
            &[
                ("parentId", V::U(model)),
                ("viewModelPropertyId", V::U(0)),
                ("propertyValue", V::F(scale)),
            ],
        );
    }
    /// The wrapper that holds a tappable or keyed unit's machine.
    fn unit_machine(&mut self, u: PaintUnit, slot: u64) {
        if u.tappable || u.keyed.is_some() {
            self.add(
                "NestedStateMachine",
                &[("parentId", V::U(slot)), ("animationId", V::U(0))],
            );
        }
    }
    fn origin(&mut self, el: &PaintEl, slot: u64) {
        if let Some(origin) = el.origin {
            self.add(
                "ComponentOrigin",
                &[
                    ("parentId", V::U(slot)),
                    ("originX", V::F(origin)),
                    ("originY", V::F(origin)),
                ],
            );
        }
    }
    /// A resting component, a unit that transfers or a cached one: a paintless
    /// box with the slot's name, record, own properties and origin, and `key`
    /// as its flight key unless 0, holding one placement of the unit that fills it, with the
    /// slot's model and machine (`PaintShape::InPlaceCarry`).
    fn boxed_unit(&mut self, el: &PaintEl, parent: u64, unit: &str, key: u64) {
        use V::*;
        let id = self.next;
        let (artboard, u) = self.unit(unit);
        if u.element.is_some() {
            self.unexpressible = Some("an element unit is not a component placement");
            return;
        }
        let mut props = vec![
            ("name", S(&el.name)),
            ("parentId", U(parent)),
            ("styleId", U(id + 1)),
            ("clip", B(false)),
        ];
        props.extend_from_slice(&el.props);
        self.add("LayoutComponent", &props);
        self.binds(&el.binds);
        self.add("LayoutComponentStyle", &[("parentId", U(id))]);
        let mut css = el.css.clone();
        if key != 0 {
            css.push(("flightKey", U(key)));
        }
        self.record(el, id, &css);
        self.origin(el, id);
        let name = format!("{} unit", el.name);
        let placement = self.add(
            "NestedArtboardLayout",
            &[
                ("name", S(&name)),
                ("parentId", U(id)),
                ("artboardId", U(artboard)),
            ],
        );
        self.names.insert(name, placement);
        let mut filling = vec![("parentId", U(placement))];
        filling.extend(filling_css());
        self.add("LayoutCssStyle", &filling);
        if u.modeled() {
            self.scale_model(placement, u.scale);
        }
        self.unit_machine(u, placement);
    }

    /// A resting slot in place: its unit's content inline as a box with the
    /// slot's name, record and own properties, the unit's own transform,
    /// opacity, corner, fill and children, and `key` as its flight key. A
    /// keyed unit's own tracks go to the Screen's timeline.
    fn inline_unit(&mut self, el: &PaintEl, parent: u64, unit: &str, key: u64) {
        use V::*;
        let id = self.next;
        let (_, u) = self.unit(unit);
        if u.element.is_some() {
            // The element itself, with the slot's name, record and own
            // properties and `key` as its flight key.
            assert!(
                el.props.is_empty() && el.binds.is_empty() && el.origin.is_none(),
                "an element unit's slot has only its record"
            );
            let mut css = el.css.clone();
            if key != 0 {
                css.push(("flightKey", U(key)));
            }
            let inner = self.inner_artboard(unit);
            let objects = u.element_objects(id, parent, &el.name, &css, inner);
            for (kind, props) in &objects {
                if *kind == "LayoutCssStyle" {
                    self.names.insert(format!("{}.css", el.name), self.next);
                }
                self.add(kind, props);
            }
            assert!(el.css_binds.is_empty(), "an element's record is not bound");
            return;
        }
        if matches!(u.keyed, Some(UnitKey::RowHeight(_))) {
            self.unexpressible = Some("a list row is a hosted artboard");
        }
        let unit_origin = u
            .origin
            .or((u.turn != 0.0 || u.scaled).then_some((0.5, 0.5)));
        let origin = match (el.origin, unit_origin) {
            (Some(slot), Some(own)) if (slot, slot) != own => {
                self.unexpressible = Some("a slot and its unit with two origins");
                None
            }
            (Some(slot), _) => Some((slot, slot)),
            (None, own) => own,
        };
        let mut props = vec![
            ("name", S(&el.name)),
            ("parentId", U(parent)),
            ("styleId", U(id + 1)),
            ("clip", B(false)),
        ];
        if u.turn != 0.0 {
            props.push(("rotation", F(u.turn)));
        }
        if u.opacity != 1.0 {
            props.push(("opacity", F(u.opacity)));
        }
        if let Some((x, y)) = u.own_scale {
            props.extend([("scaleX", F(x)), ("scaleY", F(y))]);
        }
        if u.scaled {
            props.extend([("scaleX", F(u.scale)), ("scaleY", F(u.scale))]);
        }
        if u.bound_x {
            props.push(("x", F(u.scale)));
        }
        props.extend_from_slice(&el.props);
        self.add("LayoutComponent", &props);
        self.binds(&el.binds);
        self.add("LayoutComponentStyle", &u.style(id));
        let mut css = el.css.clone();
        css.extend(u.padding_css());
        if key != 0 {
            css.push(("flightKey", U(key)));
        }
        self.record(el, id, &css);
        if let Some((x, y)) = origin {
            self.add(
                "ComponentOrigin",
                &[("parentId", U(id)), ("originX", F(x)), ("originY", F(y))],
            );
        }
        if let Some((shadow, inset)) = u.shadow {
            let fill = self.add("Fill", &[("parentId", U(id))]);
            self.add(
                "SolidColor",
                &[
                    ("name", S("shadow")),
                    ("parentId", U(fill)),
                    ("colorValue", Color(shadow.color)),
                ],
            );
            let feather = self.add(
                "Feather",
                &[
                    ("parentId", U(fill)),
                    ("spaceValue", U(1)),
                    ("strength", F(shadow.blur)),
                    ("offsetX", F(shadow.offset.0)),
                    ("offsetY", F(shadow.offset.1)),
                    ("inner", B(inset)),
                ],
            );
            self.add("BoxShadow", &[("parentId", U(feather))]);
        }
        if !u.bare {
            let fill = self.add("Fill", &[("parentId", U(id))]);
            self.add(
                "SolidColor",
                &[
                    ("parentId", U(fill)),
                    (
                        "colorValue",
                        Color(u.color.unwrap_or_else(|| paint_color(u.name))),
                    ),
                ],
            );
        }
        if let Some(words) = u.text {
            let text = self.next;
            unit_text(
                self.b,
                text,
                id,
                words,
                paint_color(&format!("{} text", u.name)),
            );
            self.next += 5;
        }
        if u.child && u.child_kind == ChildKind::Box {
            let mut css = vec![
                ("position", U(2)),
                ("insetRightKind", U(1)),
                ("insetRight", F(10.0)),
                ("insetBottomKind", U(1)),
                ("insetBottom", F(10.0)),
            ];
            css.extend(css_size(30.0, 20.0));
            self.emit(
                &bx("child", css).color(paint_color(&format!("{} child", u.name))),
                id,
            );
        } else if u.child {
            let inner = self.inner_artboard(u.name);
            for (kind, props) in u.child_objects(self.next, id, inner) {
                self.add(kind, &props);
            }
        }
        if let Some(artboard) = u.hosts {
            self.add(
                "NestedArtboardLeaf",
                &[
                    ("parentId", U(id)),
                    ("artboardId", U(artboard)),
                    ("fit", U(1)),
                ],
            );
        }
        if u.tappable {
            let shape = self.add(
                "Shape",
                &[
                    ("parentId", U(id)),
                    ("x", F(u.size.0 / 2.0)),
                    ("y", F(u.size.1 / 2.0)),
                    ("drawableFlags", U(PAINT_OPAQUE)),
                ],
            );
            self.names.insert(format!("{} target", el.name), shape);
            self.add(
                "Rectangle",
                &[
                    ("parentId", U(shape)),
                    ("width", F(u.size.0)),
                    ("height", F(u.size.1)),
                ],
            );
        }
        if let Some(keyed) = u.keyed {
            let own = el.name.clone();
            let record = format!("{own}.css");
            let tracks = match keyed {
                UnitKey::Child(to) => {
                    self.emit(&bx("S", css_size(300.0, 0.0)).paintless(), id);
                    vec![track("S.css", 61025, &[(0, 0.0), (60, to)])]
                }
                UnitKey::Padding(to) => vec![track(&record, 61063, &[(0, 0.0), (60, to)])],
                UnitKey::RowHeight(to) => vec![track(&record, 61025, &[(0, 0.0), (60, to)])],
                UnitKey::Turn(from) => vec![track(&own, 15, &[(0, from), (60, 0.0)])],
                UnitKey::Own(keys) => keys
                    .iter()
                    .map(|&(key, from, to)| track(&own, key, &[(0, from), (60, to)]))
                    .collect(),
                UnitKey::Flow => {
                    self.emit(&flow_row(), id);
                    vec![flow_switch()]
                }
            };
            self.unit_tracks.extend(tracks);
        }
    }
    fn emit(&mut self, el: &PaintEl, parent: u64) {
        use V::*;
        let id = self.next;
        self.names.insert(el.name.clone(), id);
        match el.kind.clone() {
            PaintKind::Box => {
                let mut props = vec![
                    ("name", S(&el.name)),
                    ("parentId", U(parent)),
                    ("styleId", U(id + 1)),
                ];
                props.extend_from_slice(&el.props);
                self.add("LayoutComponent", &props);
                self.binds(&el.binds);
                self.add("LayoutComponentStyle", &[("parentId", U(id))]);
                self.record(el, id, &el.css);
                self.origin(el, id);
                if el.fill {
                    let fill = self.add("Fill", &[("parentId", U(id))]);
                    let color = el.color.unwrap_or_else(|| paint_color(&el.name));
                    self.add(
                        "SolidColor",
                        &[("parentId", U(fill)), ("colorValue", Color(color))],
                    );
                }
                for (n, &size) in el.tracks.iter().enumerate() {
                    let track = self.add(
                        "GridTrack",
                        &[
                            ("parentId", U(id)),
                            ("collection", U(0)),
                            ("trackType", U(1)),
                            ("trackValue", F(size)),
                        ],
                    );
                    self.names.insert(format!("{}.track{n}", el.name), track);
                }
                if let Some(column) = el.column {
                    let place = self.add(
                        "GridItemPlacement",
                        &[("parentId", U(id)), ("gridColumn", I(column))],
                    );
                    self.names.insert(format!("{}.place", el.name), place);
                }
                if let Some(source) = el.mask {
                    self.masks.push((id, source));
                }
                for kid in &el.kids {
                    self.emit(kid, id);
                }
            }
            // A bitmap cache is an artboard's, so a cached unit stays one.
            PaintKind::Slot { unit, key }
                if self.carried.contains(&key) || self.unit(unit).1.cached =>
            {
                self.boxed_unit(el, parent, unit, key)
            }
            PaintKind::Slot { unit, key } => self.inline_unit(el, parent, unit, key),
            PaintKind::Flight { flight, mode, .. } => {
                self.add(
                    "LiveFlight",
                    &[
                        ("parentId", U(0)),
                        ("key", U(flight)),
                        ("sizeMode", U(mode)),
                    ],
                );
                self.names.insert(format!("{}.live", el.name), id);
            }
            PaintKind::Group => {
                self.add("Node", &[("name", S(&el.name)), ("parentId", U(parent))]);
                for kid in &el.kids {
                    self.emit(kid, id);
                }
            }
            PaintKind::MaskRect { at, size } => {
                self.add("Node", &[("name", S(&el.name)), ("parentId", U(parent))]);
                let shape = self.add(
                    "Shape",
                    &[
                        ("parentId", U(id)),
                        ("x", F(at.0 + size.0 / 2.0)),
                        ("y", F(at.1 + size.1 / 2.0)),
                    ],
                );
                self.add(
                    "Rectangle",
                    &[
                        ("parentId", U(shape)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                    ],
                );
                let fill = self.add("Fill", &[("parentId", U(shape))]);
                self.add(
                    "SolidColor",
                    &[
                        ("parentId", U(fill)),
                        ("colorValue", Color(el.color.unwrap_or(0xffff_ffff))),
                    ],
                );
            }
            PaintKind::Translated => {
                self.add(
                    "LayoutComponent",
                    &[
                        ("name", S(&el.name)),
                        ("parentId", U(parent)),
                        ("styleId", U(id + 1)),
                        ("clip", B(false)),
                    ],
                );
                let mut style = vec![
                    ("parentId", U(id)),
                    ("layoutWidthScaleType", U(2)),
                    ("layoutHeightScaleType", U(2)),
                ];
                style.extend_from_slice(&el.css);
                self.add("LayoutComponentStyle", &style);
                for kid in &el.kids {
                    self.emit(kid, id);
                }
            }
            PaintKind::List => {
                self.add(
                    "ArtboardComponentList",
                    &[("name", S(&el.name)), ("parentId", U(parent))],
                );
                bind(self.b, 800, &[PAINT_B_VM as u8, self.numbers.len() as u8]);
            }
            PaintKind::Video => {
                self.add(
                    "Video",
                    &[
                        ("name", S(&el.name)),
                        ("parentId", U(parent)),
                        ("assetId", U(0)),
                    ],
                );
            }
            PaintKind::Words { words, font } => {
                self.add(
                    "LayoutComponent",
                    &[
                        ("name", S(&el.name)),
                        ("parentId", U(parent)),
                        ("styleId", U(id + 1)),
                    ],
                );
                self.add("LayoutComponentStyle", &[("parentId", U(id))]);
                self.record(el, id, &el.css);
                let text = self.add("Text", &[("parentId", U(id))]);
                let style = self.add(
                    "TextStylePaint",
                    &[
                        ("parentId", U(text)),
                        ("fontAssetId", U(font)),
                        ("fontSize", F(14.0)),
                        ("lineHeight", F(18.0)),
                    ],
                );
                let fill = self.add("Fill", &[("parentId", U(style))]);
                self.add(
                    "SolidColor",
                    &[
                        ("parentId", U(fill)),
                        ("colorValue", Color(paint_color(&el.name))),
                    ],
                );
                self.add(
                    "TextValueRun",
                    &[
                        ("parentId", U(text)),
                        ("styleId", U(style)),
                        ("text", S(words)),
                    ],
                );
            }
            PaintKind::Subtitle => {
                self.add(
                    "LayoutComponent",
                    &[
                        ("name", S(&el.name)),
                        ("parentId", U(parent)),
                        ("styleId", U(id + 1)),
                    ],
                );
                self.add("LayoutComponentStyle", &[("parentId", U(id))]);
                self.record(el, id, &el.css);
                let text = self.add("Text", &[("parentId", U(id))]);
                let style = self.add(
                    "TextStylePaint",
                    &[
                        ("parentId", U(text)),
                        ("fontAssetId", U(0)),
                        ("fontSize", F(20.0)),
                        ("lineHeight", F(24.0)),
                    ],
                );
                let fill = self.add("Fill", &[("parentId", U(style))]);
                self.add(
                    "SolidColor",
                    &[
                        ("parentId", U(fill)),
                        ("colorValue", Color(paint_color(&el.name))),
                    ],
                );
                self.add(
                    "TextValueRun",
                    &[
                        ("parentId", U(text)),
                        ("styleId", U(style)),
                        ("text", S("")),
                    ],
                );
                bind(
                    self.b,
                    key("TextValueRun", "text").into(),
                    &[PAINT_B_VM as u8, self.numbers.len() as u8],
                );
            }
        }
    }
}

/// An artboard's "entrance" timeline, one second from load, once through:
/// `tracks`, on objects `names` knows. The machine after it plays it.
fn paint_entrance(
    b: &mut Vec<u8>,
    tracks: &[PaintTrack],
    names: &std::collections::HashMap<String, u64>,
) {
    use V::*;
    obj(
        b,
        "LinearAnimation",
        &[
            ("name", S("entrance")),
            ("fps", U(60)),
            ("duration", U(60)),
            ("loopValue", U(0)),
        ],
    );
    let mut targets: Vec<&str> = Vec::new();
    for t in tracks {
        if !targets.contains(&t.target.as_str()) {
            targets.push(&t.target);
        }
    }
    for target in targets {
        let id = *names
            .get(target)
            .unwrap_or_else(|| panic!("track target {target}"));
        obj(b, "KeyedObject", &[("objectId", U(id))]);
        for t in tracks.iter().filter(|t| t.target == target) {
            obj(b, "KeyedProperty", &[("propertyKey", U(t.key))]);
            for &(frame, value) in &t.frames {
                let interpolation = U(if t.hold {
                    0
                } else if t.eased {
                    2
                } else {
                    1
                });
                if t.eased {
                    obj(
                        b,
                        "KeyFrameDouble",
                        &[
                            ("frame", U(frame)),
                            ("value", F(value)),
                            ("interpolationType", interpolation),
                            ("interpolatorId", U(names["ease"])),
                        ],
                    );
                } else if t.whole == Whole::Int {
                    obj(
                        b,
                        "KeyFrameInt",
                        &[
                            ("frame", U(frame)),
                            ("value", I(value as i64)),
                            ("interpolationType", interpolation),
                        ],
                    );
                } else if t.whole == Whole::Uint {
                    obj(
                        b,
                        "KeyFrameUint",
                        &[
                            ("frame", U(frame)),
                            ("value", U(value as u64)),
                            ("interpolationType", interpolation),
                        ],
                    );
                } else {
                    obj(
                        b,
                        "KeyFrameDouble",
                        &[
                            ("frame", U(frame)),
                            ("value", F(value)),
                            ("interpolationType", interpolation),
                        ],
                    );
                }
            }
        }
    }
}

/// A Screen artboard: its root (0), root record (1) and style (2), then its
/// elements. The upper Screen also gets its timeline, machine and listener.
fn paint_screen(b: &mut Vec<u8>, spec: &PaintSpec, upper: bool) -> Result<(), &'static str> {
    use V::*;
    let (name, model, els) = if upper {
        ("B", PAINT_B_VM, &spec.b)
    } else {
        ("A", PAINT_A_VM, &spec.a)
    };
    let mut props = vec![
        ("name", S(name)),
        ("viewModelId", U(model)),
        ("width", F(spec.size.0)),
        ("height", F(spec.size.1)),
        ("styleId", U(2)),
        ("clip", B(false)),
    ];
    let tracks = if upper { &spec.tracks } else { &spec.a_tracks };
    // In place a keyed unit's own tracks play on its Screen's timeline.
    let keyed_inline = keys_a_unit(els, &spec.units);
    if upper || !tracks.is_empty() || keyed_inline {
        props.push(("defaultStateMachineId", U(0)));
    }
    obj(b, "Artboard", &props); // 0
    let root_grid: &[f32] = if upper { &spec.root_grid } else { &[] };
    let mut root_css = vec![("parentId", U(0))];
    if !root_grid.is_empty() {
        root_css.push(("display", U(2)));
    }
    // A backing paints the root's box, which only absolute boxes leave 0
    // high, so the root takes the Screen's size.
    if let (true, Some(_)) = (upper, spec.backing) {
        root_css.extend(css_size(spec.size.0, spec.size.1));
    }
    obj(b, "LayoutCssStyle", &root_css); // 1
    obj(b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let mut art = PaintArt {
        b: &mut *b,
        units: &spec.units,
        numbers: &spec.numbers,
        next: 3,
        names: [("root".to_owned(), 0)].into(),
        masks: Vec::new(),
        unit_tracks: Vec::new(),
        carried: spec
            .transferring()
            .into_iter()
            .chain(spec.boxed.iter().copied())
            .collect(),
        unexpressible: None,
    };
    if let (true, Some(color)) = (upper, spec.backing) {
        let fill = art.add("Fill", &[("parentId", U(0))]);
        art.add(
            "SolidColor",
            &[("parentId", U(fill)), ("colorValue", Color(color))],
        );
    }
    for (n, &size) in root_grid.iter().enumerate() {
        let track = art.add(
            "GridTrack",
            &[
                ("parentId", U(0)),
                ("collection", U(0)),
                ("trackType", U(1)),
                ("trackValue", F(size)),
            ],
        );
        art.names.insert(format!("root.track{n}"), track);
    }
    for el in els {
        art.emit(el, 0);
    }
    for (masked, source) in std::mem::take(&mut art.masks) {
        let source = art.names[source];
        art.add(
            "LayerMask",
            &[("parentId", U(masked)), ("sourceId", U(source))],
        );
    }
    if let (true, Some([x1, y1, x2, y2])) = (upper, spec.ease) {
        let ease = art.add(
            "CubicEaseInterpolator",
            &[("x1", F(x1)), ("y1", F(y1)), ("x2", F(x2)), ("y2", F(y2))],
        );
        art.names.insert("ease".to_owned(), ease);
    }
    if let Some(reason) = art.unexpressible {
        return Err(reason);
    }
    let names = art.names;
    let mut tracks = tracks.clone();
    tracks.extend(art.unit_tracks);
    if !upper && tracks.is_empty() {
        return Ok(());
    }
    let animated = !tracks.is_empty();
    if animated {
        paint_entrance(b, &tracks, &names);
    }
    machine(b, animated);
    if upper {
        for (input, &(target, number)) in spec.listeners.iter().enumerate() {
            // A boxed unit's target is its own artboard's, not the Screen's.
            if let Some(&target) = names.get(target) {
                hit_listener(b, target, number, input as u64);
            }
        }
    }
    Ok(())
}

/// Whether any resting slot among `els` holds a unit that plays its own
/// timeline.
fn keys_a_unit(els: &[PaintEl], units: &[PaintUnit]) -> bool {
    els.iter().any(|el| {
        let keyed = matches!(el.kind, PaintKind::Slot { unit, .. }
            if units.iter().any(|u| u.name == unit && u.keyed.is_some()));
        keyed || keys_a_unit(&el.kids, units)
    })
}

/// One transform kind on unit E, `PaintCase::Reader`.
fn reader_spec(kind: ReaderKind, flies: bool) -> PaintSpec {
    use ReaderKind::*;
    use V::*;
    let e = unit("E", 100.0, 60.0);
    let home = at_rest("E", 1, 120.0, 90.0, 100.0, 60.0);
    let card = |e_css: Css| {
        bx("card", css_at(40.0, 30.0, 200.0, 100.0))
            .origin(0.5)
            .kids(vec![rest("E", 1, e_css)])
    };
    let in_card = || card(css_at(10.0, 10.0, 100.0, 60.0));
    let scale = |from, to| {
        vec![
            track("card", 16, &[(0, from), (60, to)]),
            track("card", 17, &[(0, from), (60, to)]),
        ]
    };
    let mut units = Vec::new();
    let (e, home, tracks) = match kind {
        Placement => (e, home, Vec::new()),
        CardScale => (e, in_card(), scale(0.5, 1.0)),
        CardTurn => (
            e,
            in_card(),
            vec![track("card", 15, &[(0, 0.4), (60, 0.0)])],
        ),
        CardTranslate => (
            e,
            in_card(),
            vec![
                track("card", 13, &[(0, 30.0), (60, 0.0)]),
                track("card", 14, &[(0, -20.0), (60, 0.0)]),
            ],
        ),
        CardWidth => (
            e,
            card(css_with(
                css_size(100.0, 60.0),
                &[
                    ("position", U(2)),
                    ("insetRightKind", U(1)),
                    ("insetRight", F(10.0)),
                    ("insetTopKind", U(1)),
                    ("insetTop", F(10.0)),
                ],
            )),
            vec![track("card.css", 61022, &[(0, 200.0), (60, 300.0)])],
        ),
        CardHeldScale => (e, in_card(), scale(1.0, 0.5)),
        SlotTurn => (e, home.props(&[("rotation", F(0.4))]), Vec::new()),
        FrameKeyedScale => (
            e.origin(0.5, 0.5)
                .keyed(UnitKey::Own(&[(16, 0.5, 1.0), (17, 0.5, 1.0)])),
            home,
            Vec::new(),
        ),
        FrameBoundScale => (e.scaled(), home, Vec::new()),
        FrameTurn => (e.turned(0.35), home, Vec::new()),
        SlotFrameOffset => (
            e.turned(0.35)
                .scaled_by(1.5)
                .keyed(UnitKey::Own(&[(14, 12.0, 0.0)])),
            home,
            Vec::new(),
        ),
        SlotFrameKeys => (
            e.origin(0.25, 0.75)
                .bound_x(8.0)
                .keyed(UnitKey::Own(&[(14, 12.0, 0.0), (15, 0.3, 0.0)])),
            home,
            Vec::new(),
        ),
        HostedFit => {
            units.push(unit("inner", 40.0, 30.0));
            (e.hosts(3), home, Vec::new())
        }
    };
    units.insert(0, e);
    let (a, b, flying) = if flies {
        (
            vec![at_rest("E", 1, 36.0, 20.0, 100.0, 60.0)],
            vec![home, fly("E", 1, 11)],
            &[(1, 11)][..],
        )
    } else {
        (Vec::new(), vec![home], &[][..])
    };
    PaintSpec::new(units, a, b)
        .one_version(flying)
        .tracks(tracks)
}

/// The flight slots of a zoomed pair, the arriving version later both ways.
fn zoom_flights(mode: u64) -> Vec<PaintEl> {
    vec![
        flight_slot("a go", "a", 1, 11, mode),
        flight_slot("b go", "b", 2, 12, mode),
        flight_slot("b back", "b", 2, 13, mode),
        flight_slot("a back", "a", 1, 14, mode),
    ]
}

/// Units `a` and `b` as a zoomed pair: `on_a` on A, and `on_b` then
/// `flights` on B.
fn zoom_pair(
    a: PaintUnit,
    b: PaintUnit,
    on_a: Vec<PaintEl>,
    mut on_b: Vec<PaintEl>,
    flights: Vec<PaintEl>,
) -> PaintSpec {
    on_b.extend(flights);
    let mut spec = PaintSpec::new(vec![a, b], on_a, on_b);
    spec.steps = vec![
        ("go", "A", "B", vec![[2, 1, 12, 11, 0]]),
        ("back", "B", "A", vec![[1, 2, 14, 13, 0]]),
    ];
    spec.zoom = [1, 2];
    spec
}

/// `PaintCase::Large`'s page.
fn large_spec(same_size: bool, transfer: bool) -> PaintSpec {
    const PICTURES: u64 = 33;
    const TEXTS: u64 = 31;
    /// The extra boxes that make 70 on each Screen: 2 holders, 33 rows or
    /// tiles, 31 text boxes and these 4.
    const EXTRA: [&str; 4] = ["toolbar", "status", "footer", "scrim"];
    const WORDS: &str = "Roasted squash";
    // The font is the file's second asset, after the pictures' one.
    let words = |name: String, css: Css| {
        PaintEl::new(
            &name,
            PaintKind::Words {
                words: WORDS,
                font: 1,
            },
            css,
        )
    };
    let name = |text: String| -> &'static str { Box::leak(text.into_boxed_str()) };
    let tile = if same_size {
        (24.0, 24.0)
    } else {
        (128.0, 48.0)
    };
    let mut units = Vec::new();
    let (mut rows, mut tiles, mut flights) = (Vec::new(), Vec::new(), Vec::new());
    let (mut go, mut back) = (Vec::new(), Vec::new());
    for i in 0..PICTURES {
        let (a, b) = (name(format!("p{i} a")), name(format!("p{i} b")));
        units.push(unit(a, 24.0, 24.0).element(ElementKind::Image));
        units.push(unit(b, tile.0, tile.1).element(ElementKind::Image));
        let (a_key, b_key, flight) = (2 * i + 1, 2 * i + 2, 1000 + 4 * i);
        let mut row = vec![rest(a, a_key, css_at(4.0, 0.0, 24.0, 24.0))];
        let mut cell = vec![rest(b, b_key, css_at(2.0, 2.0, tile.0, tile.1))];
        if i < TEXTS {
            row.push(words(
                format!("row text {i}"),
                css_at(32.0, 3.0, 300.0, 18.0),
            ));
            cell.push(words(
                format!("tile text {i}"),
                css_at(2.0, 52.0, 128.0, 18.0),
            ));
        }
        let top = 25.0 * i as f32;
        rows.push(bx(&format!("row {i}"), css_at(0.0, top, 402.0, 24.0)).kids(row));
        let (column, line) = ((i % 3) as f32, (i / 3) as f32);
        tiles.push(
            bx(
                &format!("tile {i}"),
                css_at(134.0 * column, 76.0 * line, 132.0, 74.0),
            )
            .kids(cell),
        );
        flights.extend([
            flight_slot(&format!("{a} go"), a, a_key, flight, 1),
            flight_slot(&format!("{b} go"), b, b_key, flight + 1, 1),
            flight_slot(&format!("{b} back"), b, b_key, flight + 2, 1),
            flight_slot(&format!("{a} back"), a, a_key, flight + 3, 1),
        ]);
        go.push([b_key, a_key, flight + 1, flight, 0]);
        back.push([a_key, b_key, flight + 3, flight + 2, 0]);
    }
    let screen = |holder: &str, kids: Vec<PaintEl>| {
        let mut els = vec![
            bx(&format!("{holder} header"), css_at(0.0, 0.0, 402.0, 44.0)),
            bx(holder, css_at(0.0, 44.0, 402.0, 830.0)).kids(kids),
        ];
        els.extend(EXTRA.map(|extra| bx(extra, css_at(0.0, 830.0, 402.0, 10.0)).paintless()));
        els
    };
    let mut a = screen("list", rows);
    let mut b = screen("grid", tiles);
    if transfer {
        // Unit keys run to 66 and flight keys to 1131.
        const KEY: u64 = 4000;
        units.push(unit("mascot", 60.0, 40.0));
        a.push(at_rest("mascot", KEY, 330.0, 2.0, 60.0, 40.0));
        b.push(at_rest("mascot", KEY, 10.0, 2.0, 60.0, 40.0));
        flights.push(fly("mascot", KEY, KEY));
        go.push([KEY, KEY, KEY, KEY, 1]);
        back.push([KEY, KEY, KEY, KEY, 1]);
    }
    b.extend(flights);
    let mut spec = PaintSpec::new(units, a, b);
    spec.size = (402.0, 874.0);
    spec.steps = vec![("go", "A", "B", go), ("back", "B", "A", back)];
    spec
}

/// `PaintCase::Element`'s page.
fn element_spec(kind: ElementKind, case: ElementCase) -> PaintSpec {
    use ElementCase::*;
    use V::*;
    assert!(
        kind == ElementKind::Placement || !matches!(case, TurnedRoot | ZoomScaledRoot | NativeRoot),
        "only a placement has a placed root"
    );
    let b_size = if matches!(case, Scale | TurnedRoot | NativeRoot) {
        (160.0, 60.0)
    } else {
        (160.0, 120.0)
    };
    let mut a = unit("a", 80.0, 60.0).element(kind);
    let mut b = unit("b", b_size.0, b_size.1).element(kind);
    match case {
        TurnedRoot => (a, b) = (a.root(0.3, 1.25), b.root(-0.2, 1.25)),
        ZoomScaledRoot => (a, b) = (a.root(0.0, 2.0), b.root(0.0, 2.0)),
        NativeRoot => (a, b) = (a.native_root(), b.native_root()),
        _ => {}
    }
    let home_a = || at_rest("a", 1, 36.0, 20.0, 80.0, 60.0);
    let home_b = || at_rest("b", 2, 120.0, 40.0, b_size.0, b_size.1);
    let mode = if matches!(case, Scale | TurnedRoot | NativeRoot) {
        0
    } else {
        1
    };
    let (on_a, on_b) = match case {
        Translucent => {
            let faded = |name: &str, opacity: f32, home: PaintEl| {
                bx(name, css_at(0.0, 0.0, 400.0, 300.0))
                    .paintless()
                    .props(&[("opacity", F(opacity))])
                    .kids(vec![home])
            };
            (
                vec![faded("W a", 0.4, home_a())],
                vec![faded("W b", 0.8, home_b())],
            )
        }
        ParentAtZero => (
            vec![
                bx("card a", css_at(20.0, 10.0, 300.0, 200.0))
                    .origin(0.5)
                    .kids(vec![at_rest("a", 1, 16.0, 10.0, 80.0, 60.0)]),
            ],
            vec![
                bx("card b", css_at(60.0, 20.0, 320.0, 240.0))
                    .origin(0.5)
                    .kids(vec![at_rest("b", 2, 60.0, 20.0, b_size.0, b_size.1)]),
            ],
        ),
        Covered { covers } => {
            let c = if covers {
                css_at(200.0, 100.0, 60.0, 60.0)
            } else {
                css_at(300.0, 250.0, 60.0, 40.0)
            };
            (vec![home_a()], vec![home_b(), bx("C", c)])
        }
        _ => (vec![home_a()], vec![home_b()]),
    };
    let mut spec = zoom_pair(a, b, on_a, on_b, zoom_flights(mode));
    if !matches!(case, Zoom | ZoomScaledRoot) {
        spec.zoom = [0, 0];
    }
    if case == ParentAtZero {
        let scale = |target: &str| {
            let frames = [(0, 1.0), (30, 0.0), (60, 1.0)];
            vec![track(target, 16, &frames), track(target, 17, &frames)]
        };
        spec = spec.a_tracks(scale("card a")).tracks(scale("card b"));
    }
    spec
}

fn zoom_spec(case: ZoomCase) -> PaintSpec {
    use V::*;
    use ZoomCase::*;
    let unit_a = || unit("a", 80.0, 60.0).corner(4.0).with_child();
    let unit_b = || unit("b", 160.0, 120.0).corner(8.0).with_child();
    let home_a = || at_rest("a", 1, 36.0, 20.0, 80.0, 60.0);
    let home_b = || at_rest("b", 2, 120.0, 40.0, 160.0, 120.0);
    let filling = |name: &str| bx(name, css_at(0.0, 0.0, 400.0, 300.0));
    let card_a = || {
        bx("card a", css_at(20.0, 10.0, 300.0, 200.0))
            .origin(0.5)
            .kids(vec![at_rest("a", 1, 16.0, 10.0, 80.0, 60.0)])
    };
    let card_b = || {
        bx("card b", css_at(60.0, 20.0, 320.0, 240.0))
            .origin(0.5)
            .kids(vec![at_rest("b", 2, 60.0, 20.0, 160.0, 120.0)])
    };
    let scale = |target: &str, frames: &[(u64, f32)]| {
        vec![track(target, 16, frames), track(target, 17, frames)]
    };
    let plain = |a: PaintUnit, b: PaintUnit| {
        zoom_pair(a, b, vec![home_a()], vec![home_b()], zoom_flights(1))
    };
    match case {
        Plain => plain(unit_a(), unit_b()),
        CardsKeyed => zoom_pair(
            unit_a(),
            unit_b(),
            vec![card_a()],
            vec![card_b()],
            zoom_flights(1),
        )
        .a_tracks(scale("card a", &[(0, 0.8), (60, 1.0)]))
        .tracks(scale("card b", &[(0, 0.8), (60, 1.0)])),
        SlotTurn => zoom_pair(
            unit_a(),
            unit_b(),
            vec![home_a().props(&[("rotation", F(0.3))])],
            vec![home_b().props(&[("rotation", F(0.4))])],
            zoom_flights(1),
        ),
        FrameKeyedScale => {
            let keyed = UnitKey::Own(&[(16, 0.5, 1.0), (17, 0.5, 1.0)]);
            plain(
                unit_a().origin(0.5, 0.5).keyed(keyed),
                unit_b().origin(0.5, 0.5).keyed(keyed),
            )
        }
        FrameRunningScale => {
            let keyed = UnitKey::Own(&[(16, 0.6, 1.0), (17, 0.6, 1.0)]);
            plain(
                unit_a().origin(0.5, 0.5).keyed(keyed),
                unit_b().origin(0.5, 0.5).keyed(keyed),
            )
        }
        FrameBoundScale => plain(unit_a().scaled_by(1.5), unit_b().scaled_by(1.25)),
        FrameTurn => plain(unit_a().turned(0.35), unit_b().turned(-0.2)),
        FrameOffset => plain(
            unit_a()
                .turned(0.35)
                .scaled_by(1.5)
                .keyed(UnitKey::Own(&[(14, 12.0, 0.0)])),
            unit_b()
                .turned(-0.2)
                .scaled_by(1.25)
                .keyed(UnitKey::Own(&[(14, 8.0, 0.0)])),
        ),
        Sizes { a, b } => zoom_pair(
            unit("a", a.0, a.1).corner(4.0).with_child(),
            unit("b", b.0, b.1).corner(8.0).with_child(),
            vec![at_rest("a", 1, 36.0, 20.0, a.0, a.1)],
            vec![at_rest("b", 2, 120.0, 40.0, b.0, b.1)],
            zoom_flights(1),
        ),
        UnequalScale => plain(
            unit_a().corner(12.0).own_scale(1.5, 1.0),
            unit_b().corner(12.0).own_scale(1.5, 1.0),
        ),
        RootKeyed => zoom_pair(
            unit_a(),
            unit_b(),
            vec![filling("page a").origin(0.5).kids(vec![home_a()])],
            vec![home_b()],
            zoom_flights(1),
        )
        .a_tracks(scale("page a", &[(0, 0.914), (60, 1.0)])),
        OffCenterCard | CardHeld => {
            let end = if case == CardHeld { 0.5 } else { 1.0 };
            zoom_pair(
                unit_a(),
                unit_b(),
                vec![
                    bx("card a", css_at(0.0, 0.0, 200.0, 150.0))
                        .origin(0.5)
                        .kids(vec![home_a()]),
                ],
                vec![home_b()],
                zoom_flights(1),
            )
            .a_tracks(scale("card a", &[(0, 0.8), (60, end)]))
        }
        InnerCard => zoom_pair(
            unit_a(),
            unit_b(),
            vec![filling("page a").kids(vec![
                bx("card a", css_at(20.0, 10.0, 200.0, 150.0))
                    .origin(0.5)
                    .kids(vec![at_rest("a", 1, 16.0, 10.0, 80.0, 60.0)]),
            ])],
            vec![home_b()],
            zoom_flights(1),
        )
        .a_tracks(scale("card a", &[(0, 0.9), (60, 1.0)])),
        FadeHeld => {
            let fades = ["a go.live", "b go.live", "b back.live", "a back.live"]
                .map(|target| hold(target, 62036, &[(0, 0.5)]));
            plain(unit_a(), unit_b()).tracks(fades.into())
        }
        AncestorFades { a_keyed } => {
            let box_of = |name: &str, keyed: bool, home: PaintEl| {
                let faded = filling(name).paintless().kids(vec![home]);
                if keyed {
                    faded
                } else {
                    faded.props(&[("opacity", F(0.5))])
                }
            };
            let spec = zoom_pair(
                unit_a(),
                unit_b(),
                vec![box_of("fade a", a_keyed, home_a())],
                vec![box_of("fade b", !a_keyed, home_b())],
                zoom_flights(1),
            );
            let fade = |target: &str| vec![track(target, 18, &[(0, 1.0), (60, 0.5)])];
            if a_keyed {
                spec.a_tracks(fade("fade a"))
            } else {
                spec.tracks(fade("fade b"))
            }
        }
        OwnOpacity(opacity) => plain(unit_a().faded(opacity), unit_b().faded(opacity)),
        OwnOpacityKeyed => {
            let keyed = UnitKey::Own(&[(18, 1.0, 0.3)]);
            plain(unit_a().keyed(keyed), unit_b().keyed(keyed))
        }
        OneUnit => {
            let mut spec = PaintSpec::new(
                vec![unit_a()],
                vec![home_a()],
                vec![at_rest("a", 1, 120.0, 40.0, 80.0, 60.0), fly("a", 1, 11)],
            )
            .one_version(&[(1, 11)]);
            spec.zoom = [1, 1];
            spec
        }
        OneKeyCopies => {
            let mut spec = PaintSpec::new(
                vec![unit_a()],
                vec![home_a()],
                vec![
                    at_rest("a", 1, 120.0, 40.0, 80.0, 60.0),
                    flight_slot("a go", "a", 1, 11, 1),
                    flight_slot("a go arriving", "a", 1, 12, 1),
                    flight_slot("a back", "a", 1, 13, 1),
                    flight_slot("a back arriving", "a", 1, 14, 1),
                ],
            );
            spec.steps = vec![
                ("go", "A", "B", vec![[1, 1, 12, 11, 0]]),
                ("back", "B", "A", vec![[1, 1, 14, 13, 0]]),
            ];
            spec.zoom = [1, 2];
            spec
        }
        ZoomOutOfRange => {
            let mut spec = plain(unit_a(), unit_b());
            spec.zoom = [3, 3];
            spec
        }
        Skewed => zoom_pair(
            unit_a().turned(0.4),
            unit_b(),
            vec![
                filling("stretch")
                    .paintless()
                    .props(&[("scaleX", F(1.5))])
                    .kids(vec![home_a()]),
            ],
            vec![home_b()],
            zoom_flights(1),
        ),
        Mirrored => plain(unit_a().own_scale(-1.0, 1.0), unit_b()),
        ZeroHeight { mode } => zoom_pair(
            unit_a(),
            unit_b(),
            vec![at_rest("a", 1, 36.0, 20.0, 80.0, 0.0)],
            vec![home_b()],
            zoom_flights(mode),
        ),
        ZeroBox { mode } => zoom_pair(
            unit_a(),
            unit_b(),
            vec![at_rest("a", 1, 36.0, 20.0, 0.0, 0.0)],
            vec![home_b()],
            zoom_flights(mode),
        ),
        CardsThroughZero => zoom_pair(
            unit_a(),
            unit_b(),
            vec![card_a()],
            vec![card_b()],
            zoom_flights(1),
        )
        .a_tracks(scale("card a", &[(0, 1.0), (30, 0.0), (60, 1.0)]))
        .tracks(scale("card b", &[(0, 1.0), (30, 0.0), (60, 1.0)])),
        LayerFromZero => zoom_pair(
            unit_a(),
            unit_b(),
            vec![home_a()],
            vec![
                home_b(),
                filling("layer")
                    .paintless()
                    .origin(0.5)
                    .kids(zoom_flights(1)),
            ],
            Vec::new(),
        )
        .tracks(scale("layer", &[(0, 0.0), (60, 1.0)])),
        CardFromZero { on_a } => {
            let spec = zoom_pair(
                unit_a(),
                unit_b(),
                vec![card_a()],
                vec![card_b()],
                zoom_flights(1),
            );
            let keys: &[(u64, f32)] = &[(0, 0.0), (60, 1.0)];
            if on_a {
                spec.a_tracks(scale("card a", keys))
            } else {
                spec.tracks(scale("card b", keys))
            }
        }
        BoundSubtitle => {
            let mut spec = zoom_pair(
                unit_a(),
                unit_b(),
                vec![home_a()],
                vec![
                    PaintEl::new(
                        "subtitle",
                        PaintKind::Subtitle,
                        vec![("widthKind", U(1)), ("width", F(300.0))],
                    ),
                    rest("b", 2, css_size(160.0, 120.0)),
                ],
                zoom_flights(1),
            );
            spec.subtitle = Some("One line");
            spec
        }
        FadingScreen => {
            let mut flights = zoom_flights(1);
            flights.push(bx("bar", css_at(0.0, 270.0, 400.0, 30.0)));
            zoom_pair(unit_a(), unit_b(), vec![home_a()], vec![home_b()], flights)
                .tracks(vec![hold("root", 18, &[(0, 0.5)])])
        }
        Page { own_opacity } => zoom_pair(
            unit("a", 58.0, 58.0).corner(14.0).with_child(),
            unit("b", 400.0, 300.0).with_child().faded(own_opacity),
            vec![at_rest("a", 1, 34.0, 200.0, 58.0, 58.0)],
            vec![at_rest("b", 2, 0.0, 0.0, 400.0, 300.0)],
            zoom_flights(1),
        ),
    }
}

/// A file at the format version the compiler writes, 7.5: from 7.3 a CSS
/// box draws its own x, y, turn and scale (MP `layout_component.rs:1039`).
pub(crate) fn paint_header() -> Vec<u8> {
    let mut b = b"RIVE".to_vec();
    for n in [7, 5, 0, 0] {
        var(&mut b, n);
    }
    b
}

/// The page of `spec`.
fn paint_file(spec: &PaintSpec) -> Result<Vec<u8>, &'static str> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    fn has_video(els: &[PaintEl]) -> bool {
        els.iter()
            .any(|el| matches!(el.kind, PaintKind::Video) || has_video(&el.kids))
    }
    fn has_words(els: &[PaintEl]) -> bool {
        els.iter()
            .any(|el| matches!(el.kind, PaintKind::Words { .. }) || has_words(&el.kids))
    }
    let elements = |kind: ElementKind| spec.units.iter().any(|u| u.has_element(kind));
    // An element pair names one asset, the file's first: a text's font, an
    // image's picture or a video's. Nothing else on its page names one.
    let kinds = [ElementKind::Text, ElementKind::Image, ElementKind::Video];
    assert!(
        kinds.iter().filter(|kind| elements(**kind)).count() <= 1
            && (!kinds.iter().any(|kind| elements(*kind))
                || (spec.subtitle.is_none()
                    && spec.units.iter().all(|u| u.text.is_none())
                    && !has_video(&spec.a)
                    && !has_video(&spec.b))),
        "an element pair's page has one asset"
    );
    // A 100 by 30 picture: a PNG signature and header, all a recording
    // factory decodes. An image page's picture, and a video page's poster,
    // which its video draws until a frame is presented.
    let picture = |b: &mut Vec<u8>| {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&100u32.to_be_bytes());
        png.extend_from_slice(&30u32.to_be_bytes());
        obj(
            b,
            "ImageAsset",
            &[("assetId", U(0)), ("width", F(100.0)), ("height", F(30.0))],
        );
        obj(b, "FileAssetContents", &[("bytes", Bytes(&png))]);
    };
    if elements(ElementKind::Image) {
        picture(&mut b);
    }
    if has_video(&spec.a) || has_video(&spec.b) || elements(ElementKind::Video) {
        // A video page's video is its poster's size, as a poster made from
        // its video is.
        let (width, height) = if elements(ElementKind::Video) {
            (100.0, 30.0)
        } else {
            (40.0, 40.0)
        };
        obj(
            &mut b,
            "VideoAsset",
            &[
                ("sourceKey", S("asset:mascot")),
                ("contentType", S("video/mp4")),
                ("width", F(width)),
                ("height", F(height)),
            ],
        );
    }
    if elements(ElementKind::Video) {
        picture(&mut b);
    }
    if spec.subtitle.is_some()
        || spec.units.iter().any(|u| u.text.is_some())
        || elements(ElementKind::Text)
        || has_words(&spec.a)
        || has_words(&spec.b)
    {
        obj(
            &mut b,
            "FontAsset",
            &[("assetId", U(0)), ("name", S("Roboto"))],
        );
        obj(
            &mut b,
            "FileAssetContents",
            &[(
                "bytes",
                Bytes(include_bytes!("../../../fixtures/fonts/roboto-input.ttf")),
            )],
        );
    }
    obj(&mut b, "ViewModel", &[("name", S("Unit"))]);
    obj(&mut b, "ViewModelPropertyNumber", &[("name", S("scale"))]);
    obj(
        &mut b,
        "ViewModelInstance",
        &[("viewModelId", U(PAINT_UNIT_VM))],
    );
    obj(
        &mut b,
        "ViewModelInstanceNumber",
        &[("viewModelPropertyId", U(0)), ("propertyValue", F(2.0))],
    );
    obj(&mut b, "ViewModel", &[("name", S("A"))]);
    obj(
        &mut b,
        "ViewModelInstance",
        &[("viewModelId", U(PAINT_A_VM))],
    );
    obj(&mut b, "ViewModel", &[("name", S("B"))]);
    for (name, _) in &spec.numbers {
        obj(&mut b, "ViewModelPropertyNumber", &[("name", S(name))]);
    }
    if spec.list {
        obj(&mut b, "ViewModelPropertyList", &[("name", S("rows"))]);
    }
    if spec.subtitle.is_some() {
        obj(
            &mut b,
            "ViewModelPropertyString",
            &[("name", S("subtitle"))],
        );
    }
    obj(
        &mut b,
        "ViewModelInstance",
        &[("viewModelId", U(PAINT_B_VM))],
    );
    for (i, (_, value)) in spec.numbers.iter().enumerate() {
        obj(
            &mut b,
            "ViewModelInstanceNumber",
            &[
                ("viewModelPropertyId", U(i as u64)),
                ("propertyValue", F(*value)),
            ],
        );
    }
    if spec.list {
        obj(
            &mut b,
            "ViewModelInstanceList",
            &[("viewModelPropertyId", U(spec.numbers.len() as u64))],
        );
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[
                ("viewModelId", U(PAINT_UNIT_VM)),
                ("viewModelInstanceId", U(0)),
            ],
        );
    }
    if let Some(subtitle) = spec.subtitle {
        obj(
            &mut b,
            "ViewModelInstanceString",
            &[
                ("viewModelPropertyId", U(spec.numbers.len() as u64)),
                ("propertyValue", S(subtitle)),
            ],
        );
    }
    obj(&mut b, "ViewModel", &[("name", S("Page"))]);
    obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
    obj(
        &mut b,
        "ViewModelInstance",
        &[("viewModelId", U(PAINT_PAGE_VM))],
    );
    obj(
        &mut b,
        "ViewModelInstanceList",
        &[("viewModelPropertyId", U(0))],
    );
    for model in [PAINT_A_VM, PAINT_B_VM] {
        obj(
            &mut b,
            "ViewModelInstanceListItem",
            &[("viewModelId", U(model)), ("viewModelInstanceId", U(0))],
        );
    }
    paint_screen(&mut b, spec, false)?;
    paint_screen(&mut b, spec, true)?;
    for u in &spec.units {
        if u.element.is_some() {
            element_unit(&mut b, u, inner_artboard(&spec.units, u.name));
        } else {
            paint_unit(&mut b, u, inner_artboard(&spec.units, u.name));
        }
    }
    for u in &spec.units {
        if u.places() {
            placed_root(&mut b, u);
        }
    }
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("viewModelId", U(PAINT_PAGE_VM)),
            ("width", F(spec.size.0)),
            ("height", F(spec.size.1)),
            ("clip", B(spec.page_clips)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    obj(
        &mut b,
        "ArtboardComponentList",
        &[("name", S("screens")), ("parentId", U(0))],
    ); // 1
    bind(&mut b, 800, &[PAINT_PAGE_VM as u8, 0]);
    let mut next = 2;
    for (index, (name, from, to, units)) in spec.steps.iter().enumerate() {
        obj(
            &mut b,
            "LiveStep",
            &[
                ("parentId", U(0)),
                ("name", S(name)),
                ("fromArtboard", S(from)),
                ("toArtboard", S(to)),
            ],
        );
        let step = next;
        next += 1;
        for [
            incoming,
            outgoing,
            incoming_flight,
            outgoing_flight,
            transfers,
        ] in units
        {
            let mut props = vec![
                ("parentId", U(step)),
                ("incomingUnitKey", U(*incoming)),
                ("outgoingUnitKey", U(*outgoing)),
                ("incomingFlightKey", U(*incoming_flight)),
                ("outgoingFlightKey", U(*outgoing_flight)),
            ];
            if *transfers == 1 {
                props.push(("transfers", B(true)));
            }
            if let Some(&zoom) = spec.zoom.get(index).filter(|zoom| **zoom != 0) {
                props.push(("zoom", U(zoom)));
            }
            obj(&mut b, "LiveStepUnit", &props);
            next += 1;
        }
    }
    machine(&mut b, false);
    Ok(b)
}

/// The shapes a paint case's page is written in (docs/live-moves.md,
/// Flying in place).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintShape {
    /// Each unit that transfers flies as two copies instead
    /// (`PaintSpec::two_copies`). Each resting unit is written inline as a
    /// box keyed with its unit key, with a `LiveFlight` record on the Screen
    /// for each flight, in the flights' order.
    InPlace,
    /// `InPlace`'s page without flight keys, flight records or steps: the
    /// same Screens, which the records must cost nothing beside.
    Stripped,
    /// Each unit that transfers flies as one instance: each of its resting slots written as
    /// a paintless box with the slot's name, record and own properties and
    /// the slot's unit key as its flight key, holding one placement of the
    /// unit, "`name` unit", that fills it, as the compiler places a
    /// component. Every other unit is as `InPlace` writes it.
    InPlaceCarry,
    /// `InPlace`, two copies of each unit that transfers, with that unit's
    /// resting slots written as `InPlaceCarry` writes them: a box holding
    /// one placement. What a box holding a placement does when it flies as
    /// two copies.
    InPlaceBoxedCopies,
}

/// The page for one paint case in `shape`, or why the case has no such
/// page: a list row is a hosted artboard, which has no in-place shape.
pub fn css_paint_fixture_shaped(
    case: PaintCase,
    shape: PaintShape,
) -> Result<Vec<u8>, &'static str> {
    let spec = paint_spec(case);
    match shape {
        PaintShape::InPlace => paint_file(&spec.two_copies()),
        PaintShape::Stripped => paint_file(&spec.two_copies().stripped()),
        PaintShape::InPlaceCarry => paint_file(&spec),
        PaintShape::InPlaceBoxedCopies => {
            let boxed = spec.transferring();
            let mut spec = spec.two_copies();
            spec.boxed = boxed;
            paint_file(&spec)
        }
    }
}

/// Whether one paint case's steps move one instance between Screens.
pub fn css_paint_transfers(case: PaintCase) -> bool {
    !paint_spec(case).transferring().is_empty()
}

/// The page for one paint case in place, `PaintShape::InPlace`.
pub fn css_paint_fixture_in_place(case: PaintCase) -> Result<Vec<u8>, &'static str> {
    css_paint_fixture_shaped(case, PaintShape::InPlace)
}

fn paint_spec(case: PaintCase) -> PaintSpec {
    use V::*;
    use std::f32::consts::FRAC_PI_4;
    match case {
        // Back in flow, then `#blur` (absolute, full screen, keyed opacity),
        // then `#page` (absolute, keyed layout) holding `#card0`, then a
        // paintless `.catch`.
        PaintCase::AppStoreCard => PaintSpec::new(
            vec![unit("back", 40.0, 40.0), unit("card0", 160.0, 100.0)],
            vec![
                at_rest("back", 1, 10.0, 10.0, 40.0, 40.0),
                at_rest("card0", 2, 30.0, 70.0, 160.0, 100.0),
            ],
            vec![
                rest("back", 1, css_flow(40.0, 40.0, 10.0, 10.0)),
                bx("blur", css_at(0.0, 0.0, 400.0, 300.0)).props(&[("opacity", F(0.1))]),
                bx("page", css_at(20.0, 60.0, 360.0, 220.0)).kids(vec![rest(
                    "card0",
                    2,
                    css_flow(160.0, 100.0, 10.0, 10.0),
                )]),
                bx("catch", css_at(0.0, 0.0, 400.0, 300.0)).paintless(),
                fly("back", 1, 11),
                fly("card0", 2, 12),
            ],
        )
        .one_version(&[(1, 11), (2, 12)])
        .tracks(vec![
            track("blur", 18, &[(0, 0.1), (60, 1.0)]),
            track("page.css", 61061, &[(0, 40.0), (60, 20.0)]),
            track("page.css", 61052, &[(0, 80.0), (60, 60.0)]),
            track("page.css", 61022, &[(0, 320.0), (60, 360.0)]),
            track("page.css", 61025, &[(0, 180.0), (60, 220.0)]),
        ]),
        // `.catch`, the red picture, Back, the bar, and `#panel`, opaque to
        // the pointer, which slides up from 150 below its place. With
        // `red_above`, the red comes after the panel.
        PaintCase::Match { red_above } => {
            let red = at_rest("red", 1, 0.0, 0.0, 400.0, 200.0);
            let mut b = vec![bx("catch", css_at(0.0, 0.0, 400.0, 300.0)).paintless()];
            if !red_above {
                b.push(red.clone());
            }
            b.extend([
                at_rest("back", 2, 10.0, 10.0, 40.0, 40.0),
                at_rest("bar", 3, 0.0, 0.0, 400.0, 50.0),
                bx("panel", css_at(0.0, 150.0, 400.0, 150.0))
                    .props(&[("y", F(150.0)), ("drawableFlags", U(PAINT_OPAQUE))]),
            ]);
            if red_above {
                b.push(red);
            }
            b.extend([fly("red", 1, 11), fly("back", 2, 12), fly("bar", 3, 13)]);
            let mut spec = PaintSpec::new(
                vec![
                    unit("red", 400.0, 200.0).tappable(),
                    unit("back", 40.0, 40.0),
                    unit("bar", 400.0, 50.0),
                ],
                vec![
                    at_rest("red", 1, 100.0, 100.0, 200.0, 120.0),
                    at_rest("back", 2, 10.0, 250.0, 40.0, 40.0),
                    at_rest("bar", 3, 0.0, 250.0, 400.0, 50.0),
                ],
                b,
            )
            .one_version(&[(1, 11), (2, 12), (3, 13)])
            .tracks(vec![track("panel", 14, &[(0, 150.0), (60, 0.0)])]);
            spec.listeners = vec![("panel", "hits"), ("red target", "red hits")];
            spec
        }
        // `#lake` and `#scrim` absolute, a relative flex header holding the
        // chevron and the title, then the orb and the card.
        PaintCase::Calmly => PaintSpec::new(
            vec![
                unit("lake", 400.0, 300.0),
                unit("title", 200.0, 30.0),
                unit("orb", 80.0, 80.0),
                unit("card", 300.0, 80.0),
            ],
            vec![
                at_rest("lake", 1, 0.0, 0.0, 400.0, 300.0),
                at_rest("title", 2, 50.0, 10.0, 200.0, 30.0),
                at_rest("orb", 3, 160.0, 100.0, 80.0, 80.0),
                at_rest("card", 4, 50.0, 200.0, 300.0, 80.0),
            ],
            vec![
                at_rest("lake", 1, 0.0, 0.0, 400.0, 300.0),
                bx("scrim", css_at(0.0, 0.0, 400.0, 300.0)).props(&[("opacity", F(0.2))]),
                bx(
                    "header",
                    css_rel(css_with(
                        css_flow(400.0, 50.0, 0.0, 0.0),
                        &[("display", U(1))],
                    )),
                )
                .paintless()
                .kids(vec![
                    bx("chevron", css_flow(30.0, 30.0, 10.0, 10.0)),
                    rest("title", 2, css_flow(200.0, 30.0, 10.0, 10.0)),
                ]),
                at_rest("orb", 3, 160.0, 100.0, 80.0, 80.0),
                at_rest("card", 4, 50.0, 200.0, 300.0, 80.0),
                fly("lake", 1, 11),
                fly("title", 2, 12),
                fly("orb", 3, 13),
                fly("card", 4, 14),
            ],
        )
        .one_version(&[(1, 11), (2, 12), (3, 13), (4, 14)])
        .tracks(vec![track("scrim", 18, &[(0, 0.2), (60, 0.6)])]),
        // A list of three flex rows (picture, title, detail) and a grid of
        // three cells (picture over title). The pictures touch the next row
        // or cell and never overlap it. The upper Screen's rows or cells
        // slide in from 100 to the left and fade in, both held until the
        // half.
        PaintCase::ListToGrid { grid_above } => {
            const PICS: [&str; 3] = ["pic1", "pic2", "pic3"];
            let list: Vec<PaintEl> = (1..=3)
                .map(|n| {
                    bx(
                        &format!("row{n}"),
                        css_with(css_size(400.0, 100.0), &[("display", U(1))]),
                    )
                    .kids(vec![
                        rest(PICS[n - 1], n as u64, css_size(80.0, 100.0)),
                        bx(&format!("title{n}"), css_size(200.0, 40.0)),
                        bx(&format!("detail{n}"), css_size(100.0, 40.0)),
                    ])
                })
                .collect();
            let grid = bx(
                "grid",
                css_with(css_size(300.0, 120.0), &[("display", U(1))]),
            )
            .paintless()
            .kids(
                (1..=3)
                    .map(|n| {
                        bx(&format!("cell{n}"), css_size(100.0, 120.0)).kids(vec![
                            rest(PICS[n - 1], n as u64, css_size(100.0, 80.0)),
                            bx(&format!("ctitle{n}"), css_size(100.0, 40.0)),
                        ])
                    })
                    .collect(),
            );
            let (a, mut b) = if grid_above {
                (list, vec![grid])
            } else {
                (vec![grid], list)
            };
            for n in 1..=3 {
                b.push(fly(PICS[n - 1], n as u64, 10 + n as u64));
            }
            let mut tracks = Vec::new();
            for n in 1..=3 {
                let target = if grid_above {
                    format!("cell{n}")
                } else {
                    format!("row{n}")
                };
                tracks.push(hold(&target, 13, &[(0, -100.0), (30, 0.0)]));
                tracks.push(hold(&target, 18, &[(0, 0.5), (30, 1.0)]));
            }
            PaintSpec::new(
                PICS.iter().map(|&name| unit(name, 80.0, 100.0)).collect(),
                a,
                b,
            )
            .one_version(&[(1, 11), (2, 12), (3, 13)])
            .tracks(tracks)
        }
        // An absolute dim first, the in-flow title and cards, a relative
        // `.plan-slot` holding Yearly and the absolute ribbon (keyed opacity
        // and scale), Continue in the flow, then the absolute deal.
        PaintCase::Catzy => {
            let ribbon = css_with(
                css_size(80.0, 24.0),
                &[
                    ("position", U(2)),
                    ("insetTopKind", U(1)),
                    ("insetTop", F(-10.0)),
                    ("insetRightKind", U(1)),
                    ("insetRight", F(10.0)),
                ],
            );
            PaintSpec::new(
                vec![
                    unit("dim", 400.0, 300.0),
                    unit("title", 200.0, 30.0),
                    unit("card1", 360.0, 60.0),
                    unit("card2", 360.0, 60.0),
                    unit("yearly", 360.0, 60.0),
                    unit("cont", 360.0, 50.0),
                    unit("deal", 360.0, 30.0),
                ],
                vec![
                    at_rest("dim", 1, 0.0, 0.0, 400.0, 300.0),
                    at_rest("title", 2, 20.0, 0.0, 200.0, 30.0),
                    at_rest("card1", 3, 0.0, 30.0, 360.0, 60.0),
                    at_rest("card2", 4, 0.0, 90.0, 360.0, 60.0),
                    at_rest("yearly", 5, 0.0, 150.0, 360.0, 60.0),
                    at_rest("cont", 6, 0.0, 210.0, 360.0, 50.0),
                    at_rest("deal", 7, 20.0, 260.0, 360.0, 30.0),
                ],
                vec![
                    at_rest("dim", 1, 0.0, 0.0, 400.0, 300.0),
                    rest("title", 2, css_flow(200.0, 30.0, 0.0, 20.0)),
                    rest("card1", 3, css_size(360.0, 60.0)),
                    rest("card2", 4, css_size(360.0, 60.0)),
                    bx("plan", css_rel(css_size(360.0, 60.0)))
                        .paintless()
                        .kids(vec![
                            rest("yearly", 5, css_size(360.0, 60.0)),
                            bx("ribbon", ribbon).props(&[
                                ("opacity", F(0.3)),
                                ("scaleX", F(0.5)),
                                ("scaleY", F(0.5)),
                            ]),
                        ]),
                    rest("cont", 6, css_size(360.0, 50.0)),
                    at_rest("deal", 7, 20.0, 260.0, 360.0, 30.0),
                    fly("dim", 1, 11),
                    fly("title", 2, 12),
                    fly("card1", 3, 13),
                    fly("card2", 4, 14),
                    fly("yearly", 5, 15),
                    fly("cont", 6, 16),
                    fly("deal", 7, 17),
                ],
            )
            .one_version(&[
                (1, 11),
                (2, 12),
                (3, 13),
                (4, 14),
                (5, 15),
                (6, 16),
                (7, 17),
            ])
            .tracks(vec![
                track("ribbon", 18, &[(0, 0.3), (60, 1.0)]),
                track("ribbon", 16, &[(0, 0.5), (60, 1.0)]),
                track("ribbon", 17, &[(0, 0.5), (60, 1.0)]),
            ])
        }
        PaintCase::EscapingChild(_) | PaintCase::BareEscapingShape => PaintSpec::new(
            vec![match case {
                PaintCase::EscapingChild(kind) => unit("E", 100.0, 60.0).with_child_of(kind),
                _ => unit("E", 100.0, 60.0)
                    .with_child_of(ChildKind::Shape)
                    .bare(),
            }],
            vec![at_rest("E", 1, 20.0, 180.0, 100.0, 60.0)],
            vec![
                bx("dim", css_at(0.0, 0.0, 400.0, 300.0)),
                rest("E", 1, css_flow(100.0, 60.0, 20.0, 20.0)),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // E in an `overflow: hidden` holder H, a badge after E in H covering
        // it, and a box C after H covering E.
        PaintCase::ClippingHolder => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 20.0, 20.0, 100.0, 60.0)],
            vec![
                bx(
                    "H",
                    css_with(
                        css_size(300.0, 150.0),
                        &[("overflowX", U(2)), ("overflowY", U(2))],
                    ),
                )
                .kids(vec![
                    rest("E", 1, css_flow(100.0, 60.0, 20.0, 20.0)),
                    bx("badge", css_flow(40.0, 40.0, -40.0, 60.0)),
                ]),
                bx("C", css_flow(200.0, 100.0, -100.0, 0.0)),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // An absolute badge in a static, non-clipping card covers E there.
        PaintCase::BadgeInCard => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 20.0, 20.0, 100.0, 60.0)],
            vec![
                bx("card", css_size(300.0, 150.0)).kids(vec![
                    rest("E", 1, css_flow(100.0, 60.0, 20.0, 20.0)),
                    bx("badge", css_at(90.0, 30.0, 40.0, 40.0)),
                ]),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // A z-index 2 overlay O in an auto-z absolute wrapper W before E,
        // which is relative with z-index 1.
        PaintCase::OverlayInWrapper => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 20.0, 20.0, 100.0, 60.0)],
            vec![
                bx("W", css_at(0.0, 0.0, 400.0, 300.0))
                    .paintless()
                    .kids(vec![bx("O", css_z(css_at(60.0, 30.0, 100.0, 60.0), 2.0))]),
                rest(
                    "E",
                    1,
                    css_z(css_rel(css_flow(100.0, 60.0, 20.0, 20.0)), 1.0),
                ),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // A relative E, then a static block wrapper W holding a static
        // z-index 2 child K that reaches 40 up into E. The test writes W's
        // display to flex mid-flight.
        PaintCase::DisplayWrite => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 36.0, 20.0, 100.0, 60.0)],
            vec![
                rest("E", 1, css_rel(css_flow(100.0, 60.0, 20.0, 36.0))),
                bx("W", css_size(300.0, 150.0)).paintless().kids(vec![bx(
                    "K",
                    css_z(css_flow(200.0, 100.0, -40.0, 0.0), 2.0),
                )]),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // E1 in flow, E2 relative and E3 relative with z-index 2, each 40
        // up into the one before; their flight slots in reverse order.
        PaintCase::ThreeAnchors => PaintSpec::new(
            vec![
                unit("E1", 100.0, 60.0),
                unit("E2", 100.0, 60.0),
                unit("E3", 100.0, 60.0),
            ],
            vec![
                at_rest("E1", 1, 20.0, 20.0, 100.0, 60.0),
                at_rest("E2", 2, 60.0, 40.0, 100.0, 60.0),
                at_rest("E3", 3, 100.0, 60.0, 100.0, 60.0),
            ],
            vec![
                rest("E1", 1, css_flow(100.0, 60.0, 20.0, 20.0)),
                rest("E2", 2, css_rel(css_flow(100.0, 60.0, -40.0, 60.0))),
                rest(
                    "E3",
                    3,
                    css_z(css_rel(css_flow(100.0, 60.0, -40.0, 100.0)), 2.0),
                ),
                fly("E3", 3, 13),
                fly("E2", 2, 12),
                fly("E1", 1, 11),
            ],
        )
        .one_version(&[(1, 11), (2, 12), (3, 13)]),
        PaintCase::Resting(n) => {
            let square = unit("E", 100.0, 100.0);
            let (e, mut a_e, mut b_e, mut flight) = match n {
                6 => (
                    square.scaled(),
                    at_rest("E", 1, 100.0, 100.0, 100.0, 100.0),
                    at_rest("E", 1, 100.0, 100.0, 100.0, 100.0),
                    fly("E", 1, 11),
                ),
                7 => (
                    unit("E", 100.0, 60.0).turned(0.35),
                    at_rest("E", 1, 100.0, 100.0, 100.0, 60.0),
                    at_rest("E", 1, 100.0, 100.0, 100.0, 60.0),
                    fly("E", 1, 11),
                ),
                9..=11 => (
                    unit("E", 100.0, 60.0).scaled(),
                    at_rest(
                        "E",
                        1,
                        0.0,
                        100.0,
                        if n == 11 { 100.0 } else { 200.0 },
                        60.0,
                    ),
                    at_rest("E", 1, 0.0, 100.0, 100.0, 60.0),
                    flight_slot("E flight", "E", 1, 11, if n == 10 { 1 } else { 0 }),
                ),
                _ => (
                    square,
                    at_rest("E", 1, 100.0, 100.0, 100.0, 100.0),
                    at_rest("E", 1, 100.0, 100.0, 100.0, 100.0),
                    fly("E", 1, 11),
                ),
            };
            if n == 11 {
                a_e = a_e.origin(0.25);
                b_e = b_e.origin(0.5);
                flight = flight.origin(1.0);
            }
            let mut units = vec![e];
            let mut numbers = Vec::new();
            let mut tracks = Vec::new();
            let cover = match n {
                1 => bx("C", css_at(150.0, 150.0, 100.0, 100.0)),
                2 => bx("C", css_at(150.0, 260.0, 100.0, 100.0)).props(&[("y", F(-110.0))]),
                3 => {
                    tracks.push(track("C", 13, &[(0, 250.0), (60, 0.0)]));
                    bx("C", css_at(150.0, 150.0, 100.0, 100.0))
                }
                4 => {
                    numbers.push(("turn", FRAC_PI_4));
                    bx("C", css_at(200.0, 100.0, 100.0, 100.0)).bind(15, "turn")
                }
                5 => {
                    tracks.push(track("C", 15, &[(0, 0.0), (30, FRAC_PI_4), (60, 0.0)]));
                    bx("C", css_at(200.0, 100.0, 100.0, 100.0))
                }
                6 => bx("C", css_at(220.0, 140.0, 10.0, 20.0)),
                7 => bx("C", css_at(202.0, 116.0, 4.0, 6.0)),
                8 => {
                    units.push(unit("D", 100.0, 100.0).scaled());
                    rest("D", 0, css_at(220.0, 100.0, 100.0, 100.0))
                }
                _ => bx("C", css_at(120.0, 110.0, 10.0, 20.0)),
            };
            PaintSpec::new(units, vec![a_e], vec![b_e, cover, flight])
                .one_version(&[(1, 11)])
                .tracks(tracks)
                .numbers(&numbers)
        }
        // Keyed layout inside a hosted frame or a list row, on a timeline of
        // its own. H and N are relative, each after an auto-high slot whose
        // frame holds the keyed S or pads itself; L is relative, after a list
        // whose row's own height is keyed. U is what follows an in-flow E
        // whose own frame keys S.
        PaintCase::KeyedLayout(which @ ('H' | 'L' | 'N' | 'U')) => {
            let name = which.to_string();
            let e = at_rest("E", 1, 100.0, 100.0, 100.0, 60.0);
            let after = bx(&name, css_rel(css_size(300.0, 60.0)));
            let host = rest_as(
                "host",
                "hosted",
                0,
                vec![("widthKind", U(1)), ("width", F(300.0))],
            );
            let hosted = |keyed| unit("hosted", 300.0, 0.0).keyed(keyed);
            let (first, e, boxes) = match which {
                'H' => (hosted(UnitKey::Child(100.0)), e, vec![host, after]),
                'N' => (hosted(UnitKey::Padding(100.0)), e, vec![host, after]),
                'L' => (
                    unit("row", 300.0, 0.0).keyed(UnitKey::RowHeight(100.0)),
                    e,
                    vec![PaintEl::new("rows", PaintKind::List, Vec::new()), after],
                ),
                // E is in flow at the top, and U is clear of it, under it.
                _ => (
                    unit("E", 100.0, 60.0).keyed(UnitKey::Child(100.0)),
                    rest("E", 1, css_flow(100.0, 60.0, 0.0, 100.0)),
                    vec![bx(&name, css_rel(css_flow(300.0, 60.0, 40.0, 0.0)))],
                ),
            };
            let mut units = vec![first];
            if which != 'U' {
                units.push(unit("E", 100.0, 60.0));
            }
            let mut b = vec![e.clone()];
            b.extend(boxes);
            b.push(fly("E", 1, 11));
            let mut spec = PaintSpec::new(units, vec![e], b).one_version(&[(1, 11)]);
            spec.list = which == 'L';
            spec
        }
        PaintCase::KeyedLayout(which) => {
            let e = at_rest("E", 1, 100.0, 100.0, 100.0, 60.0);
            let grid = |tracks: &[f32]| {
                bx(
                    "grid",
                    css_rel(css_with(
                        css_flow(400.0, 60.0, 100.0, 0.0),
                        &[("display", U(2))],
                    )),
                )
                .paintless()
                .tracks(tracks)
            };
            // S grows from 0 to `to` high, inside a box or beside one.
            let grower = || bx("S", css_size(300.0, 0.0)).paintless();
            let grows = |to: f32| track("S.css", 61025, &[(0, 0.0), (60, to)]);
            // A translated box, with no record, that hugs S.
            let translated = |style: Css| {
                PaintEl::new("wrapper", PaintKind::Translated, style).kids(vec![grower()])
            };
            // A box 300 wide whose height comes from what it holds.
            let auto_high = |name: &str, more: &[(&'static str, V<'static>)]| {
                bx(
                    name,
                    css_with(vec![("widthKind", U(1)), ("width", F(300.0))], more),
                )
            };
            // An absolute box 300 by 60, at the left, with no top.
            let at_left = |name: &str, more: &[(&'static str, V<'static>)]| {
                bx(
                    name,
                    css_with(
                        css_with(
                            css_size(300.0, 60.0),
                            &[
                                ("position", U(2)),
                                ("insetLeftKind", U(1)),
                                ("insetLeft", F(0.0)),
                            ],
                        ),
                        more,
                    ),
                )
            };
            let (boxes, keyed) = match which {
                // C grows from 0 to 200 wide, reaching E (100 to 200) past
                // half way.
                'C' => (
                    vec![bx("C", css_at(0.0, 100.0, 0.0, 60.0))],
                    track("C.css", 61022, &[(0, 0.0), (60, 200.0)]),
                ),
                // S grows from 0 to 100 high and pushes the relative D down
                // onto E (100 to 160) from 40.
                'D' => (
                    vec![
                        bx("S", css_size(300.0, 0.0)).paintless(),
                        bx("D", css_rel(css_size(300.0, 60.0))),
                    ],
                    track("S.css", 61025, &[(0, 0.0), (60, 100.0)]),
                ),
                // S, in an auto-high wrapper, pushes the relative W down onto
                // E (100 to 160) from 40.
                'W' => (
                    vec![
                        auto_high("wrapper", &[]).paintless().kids(vec![grower()]),
                        bx("W", css_rel(css_size(300.0, 60.0))),
                    ],
                    grows(100.0),
                ),
                // S, inside a plain node, pushes the relative O down onto E
                // (100 to 160) from 40.
                'O' => (
                    vec![
                        PaintEl::new("group", PaintKind::Group, Vec::new()).kids(vec![grower()]),
                        bx("O", css_rel(css_size(300.0, 60.0))),
                    ],
                    grows(100.0),
                ),
                // S, inside a translated wrapper that hugs it, pushes the
                // relative X down onto E (100 to 160) from 40.
                'X' => (
                    vec![
                        translated(Vec::new()),
                        bx("X", css_rel(css_size(300.0, 60.0))),
                    ],
                    grows(100.0),
                ),
                // Y, relative, stays clear of E. The translated wrapper that
                // holds the keyed S is absolute, so it pushes nothing.
                'Y' => (
                    vec![
                        translated(vec![("positionTypeValue", U(2))]),
                        bx("Y", css_rel(css_size(300.0, 60.0))),
                    ],
                    grows(100.0),
                ),
                // F, relative and painted, grows with the S inside it, past
                // E's top (100) after half way.
                'F' => (
                    vec![auto_high("F", &[("position", U(1))]).kids(vec![grower()])],
                    grows(200.0),
                ),
                // K, 60 high, sits on the bottom edge of a relative wrapper
                // that grows with the S inside it, past E's top (100) after
                // half way.
                'K' => (
                    vec![
                        auto_high("wrapper", &[("position", U(1))])
                            .paintless()
                            .kids(vec![
                                grower(),
                                at_left("K", &[("insetBottomKind", U(1)), ("insetBottom", F(0.0))]),
                            ]),
                    ],
                    grows(200.0),
                ),
                // J moves from the second column to the first at the half,
                // under I, so the auto-high grid goes from one row of 30 to
                // two and pushes the relative V onto E (100 to 160).
                'V' => (
                    vec![
                        auto_high("grid", &[("display", U(2))])
                            .paintless()
                            .tracks(&[100.0, 100.0])
                            .kids(vec![
                                bx("I", css_size(100.0, 30.0)).paintless().column(1),
                                bx("J", css_size(100.0, 30.0)).paintless().column(2),
                            ]),
                        bx("V", css_rel(css_size(300.0, 60.0))),
                    ],
                    PaintTrack {
                        whole: Whole::Int,
                        ..hold("J.place", 1047, &[(0, 2.0), (30, 1.0)])
                    },
                ),
                // T is absolute with no top or bottom, so its static position
                // follows the auto-high wrapper before it onto E from 40.
                'T' => (
                    vec![
                        auto_high("wrapper", &[]).paintless().kids(vec![grower()]),
                        at_left("T", &[]),
                    ],
                    grows(100.0),
                ),
                // M, absolute with insets on both axes, stays clear of E
                // beside the keyed S.
                'M' => (
                    vec![grower(), bx("M", css_at(0.0, 0.0, 60.0, 60.0))],
                    grows(100.0),
                ),
                // Q, relative, stays clear of E. Only its paintless absolute
                // child is keyed.
                'Q' => (
                    vec![
                        bx("Q", css_rel(css_size(300.0, 60.0)))
                            .kids(vec![bx("keyed", css_at(0.0, 0.0, 0.0, 60.0)).paintless()]),
                    ],
                    track("keyed.css", 61022, &[(0, 0.0), (60, 100.0)]),
                ),
                // G fills a grid column whose track grows from 0 to 200.
                'G' => (
                    vec![grid(&[0.0]).kids(vec![bx(
                        "G",
                        vec![
                            ("widthKind", U(7)),
                            ("widthPercent", F(100.0)),
                            ("heightKind", U(1)),
                            ("height", F(60.0)),
                        ],
                    )])],
                    track("grid.track0", 1063, &[(0, 0.0), (60, 200.0)]),
                ),
                // R, relative and 100 down, fills a column of B's root grid
                // whose track grows from 0 to 200.
                'R' => (
                    vec![bx(
                        "R",
                        css_rel(vec![
                            ("widthKind", U(7)),
                            ("widthPercent", F(100.0)),
                            ("heightKind", U(1)),
                            ("height", F(60.0)),
                            ("marginTop", F(100.0)),
                        ]),
                    )],
                    track("root.track0", 1063, &[(0, 0.0), (60, 200.0)]),
                ),
                // P moves from the first 100 point column to the second, E's
                // place, at the half.
                _ => (
                    vec![
                        grid(&[100.0, 100.0]).kids(vec![bx("P", css_size(100.0, 60.0)).column(1)]),
                    ],
                    PaintTrack {
                        whole: Whole::Int,
                        ..hold("P.place", 1047, &[(0, 1.0), (30, 2.0)])
                    },
                ),
            };
            let mut b = vec![e.clone()];
            b.extend(boxes);
            b.push(fly("E", 1, 11));
            PaintSpec::new(vec![unit("E", 100.0, 60.0)], vec![e], b)
                .one_version(&[(1, 11)])
                .tracks(vec![keyed])
                .root_grid(if which == 'R' { &[0.0] } else { &[] })
        }
        // E in flow, then a relative C 40 up into it, its z-index 2 bound
        // to B's "z".
        PaintCase::BoundZIndex => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 20.0, 20.0, 100.0, 60.0)],
            vec![
                rest("E", 1, css_flow(100.0, 60.0, 20.0, 20.0)),
                bx("C", css_z(css_rel(css_flow(200.0, 100.0, -40.0, 0.0)), 2.0))
                    .css_bind(61100, "z"),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)])
        .numbers(&[("z", 2.0)]),
        // Container R, block or a flex column, holding E and a static
        // z-index 2 child K 40 up into E.
        PaintCase::Hinge { flex } => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 20.0, 20.0, 100.0, 60.0)],
            vec![
                bx(
                    "R",
                    css_with(
                        css_size(400.0, 200.0),
                        &[
                            ("display", U(if flex { 1 } else { 0 })),
                            ("flexDirection", U(2)),
                        ],
                    ),
                )
                .paintless()
                .kids(vec![
                    rest("E", 1, css_flow(100.0, 60.0, 20.0, 20.0)),
                    bx("K", css_z(css_flow(200.0, 100.0, -40.0, 0.0), 2.0)),
                ]),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // E, whose place the test writes per size, and C, 80 by 60 at the
        // bottom right corner.
        PaintCase::Sizes => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 150.0, 120.0, 100.0, 60.0)],
            vec![
                at_rest("E", 1, 150.0, 120.0, 100.0, 60.0),
                bx(
                    "C",
                    css_with(
                        css_size(80.0, 60.0),
                        &[
                            ("position", U(2)),
                            ("insetRightKind", U(1)),
                            ("insetRight", F(0.0)),
                            ("insetBottomKind", U(1)),
                            ("insetBottom", F(0.0)),
                        ],
                    ),
                ),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // Two versions of E, Ea on A and Eb on B, and C over E. Each step
        // has its own flight slot per version. As the compiler writes a
        // Screen's flight layer, B's own version, Eb, comes later both ways.
        PaintCase::TwoVersions => {
            let mut spec = PaintSpec::new(
                vec![unit("Ea", 100.0, 60.0), unit("Eb", 100.0, 60.0)],
                vec![rest_as("E", "Ea", 1, css_at(100.0, 100.0, 100.0, 60.0))],
                vec![
                    rest_as("E", "Eb", 2, css_at(100.0, 100.0, 100.0, 60.0)),
                    bx("C", css_at(150.0, 120.0, 100.0, 60.0)),
                    flight_slot("Ea go", "Ea", 1, 11, 1),
                    flight_slot("Eb go", "Eb", 2, 12, 1),
                    flight_slot("Ea back", "Ea", 1, 14, 1),
                    flight_slot("Eb back", "Eb", 2, 13, 1),
                ],
            );
            spec.steps = vec![
                ("go", "A", "B", vec![[2, 1, 12, 11, 0]]),
                ("back", "B", "A", vec![[1, 2, 14, 13, 0]]),
            ];
            spec
        }
        PaintCase::EndOpacities => {
            let mut spec = paint_spec(PaintCase::TwoVersions);
            let wrap = |els: Vec<PaintEl>, opacity: f32| {
                let (inside, outside): (Vec<_>, Vec<_>) = els
                    .into_iter()
                    .partition(|el| matches!(el.kind, PaintKind::Slot { .. }));
                let mut wrapped = vec![
                    bx("W", css_at(0.0, 0.0, 400.0, 300.0))
                        .paintless()
                        .props(&[("opacity", F(opacity))])
                        .kids(inside),
                ];
                wrapped.extend(outside);
                wrapped
            };
            spec.a = wrap(std::mem::take(&mut spec.a), 0.4);
            spec.b = wrap(std::mem::take(&mut spec.b), 0.8);
            spec
        }
        PaintCase::Corners { .. }
        | PaintCase::Shadows(_)
        | PaintCase::MixedModes
        | PaintCase::MixedModesInterpolated
        | PaintCase::MixedModesTurned
        | PaintCase::Padded => {
            let shadows = match case {
                PaintCase::Shadows(shadows) => Some(shadows),
                _ => None,
            };
            let turned = case == PaintCase::MixedModesTurned;
            let b_height = if turned { 60.0 } else { 120.0 };
            let mut a = unit("a", 80.0, 60.0).corner(4.0);
            let mut b = unit("b", 160.0, b_height).corner(8.0);
            if turned {
                a = a.turned(0.35);
            }
            if case == PaintCase::Padded {
                (a, b) = (a.padded(10.0), b.padded(10.0));
            }
            if case == PaintCase::MixedModesInterpolated {
                a = a.interpolated();
            }
            if let Some(shadows) = shadows {
                a = a.shadowed(UNIT_A_SHADOW, shadows == ShadowCase::Inset);
                b = b.shadowed(
                    Shadow {
                        color: UNIT_B_SHADOW.color & 0x00ff_ffff,
                        ..UNIT_B_SHADOW
                    },
                    false,
                );
            }
            let a_mode = match case {
                PaintCase::MixedModes
                | PaintCase::MixedModesInterpolated
                | PaintCase::MixedModesTurned => 0,
                _ => 1,
            };
            let mut spec = PaintSpec::new(
                vec![a, b],
                vec![rest_as("v", "a", 1, css_at(20.0, 36.0, 80.0, 60.0))],
                vec![
                    rest_as("v", "b", 2, css_at(120.0, 40.0, 160.0, b_height)),
                    bx("C", css_at(300.0, 200.0, 60.0, 60.0)),
                    flight_slot("a go", "a", 1, 11, a_mode),
                    flight_slot("b go", "b", 2, 12, 1),
                    flight_slot("a back", "a", 1, 14, 1),
                    flight_slot("b back", "b", 2, 13, 1),
                ],
            );
            spec.steps = vec![
                ("go", "A", "B", vec![[2, 1, 12, 11, 0]]),
                ("back", "B", "A", vec![[1, 2, 14, 13, 0]]),
            ];
            let mut tracks = Vec::new();
            if let PaintCase::Corners { keys } = case {
                for flight in ["a go.live", "b go.live"] {
                    for corner in 0..u64::from(keys) {
                        tracks.push(track(flight, 62037 + corner, &[(0, 4.0), (60, 8.0)]));
                    }
                }
            }
            match shadows {
                Some(ShadowCase::Unkeyed) | None => {}
                Some(ShadowCase::AlphaOff) => {
                    for flight in ["a go.live", "b go.live"] {
                        tracks.push(hold(flight, SHADOW_CONTROLS[0].1, &[(0, -1.0)]));
                    }
                }
                Some(keyed) => {
                    for ((_, property), (from, to)) in SHADOW_CONTROLS.into_iter().zip(SHADOW_KEYS)
                    {
                        tracks.push(track("a go.live", property, &[(0, from), (60, to)]));
                    }
                    tracks.push(hold("b go.live", SHADOW_CONTROLS[0].1, &[(0, 0.0)]));
                    if keyed == ShadowCase::Faded {
                        for flight in ["a go.live", "b go.live"] {
                            tracks.push(hold(flight, 62036, &[(0, 0.5)]));
                        }
                    }
                }
            }
            spec.tracks(tracks)
        }
        PaintCase::PathOffsets => paint_spec(PaintCase::FadeWrite).tracks(vec![
            track("E flight.live", 62034, &[(0, 0.0), (60, 40.0)]),
            track("E flight.live", 62035, &[(0, 0.0), (60, -30.0)]),
        ]),
        // N1 and N2 are 40 wide; E is `a` by 100 on A and 300 by 100 on
        // B, in its Screen's 400 wide flex row, so B's row fits with 20 to
        // spare and nothing shrinks.
        PaintCase::TextRefill { a } => {
            let a = f32::from(a);
            const WORDS: &str =
                "Breathe in slowly, let the day settle, and watch the evening light fade";
            let row = |el: PaintEl| {
                bx("R", css_with(css_size(400.0, 100.0), &[("display", U(1))]))
                    .paintless()
                    .kids(vec![
                        bx("N1", css_size(40.0, 100.0)),
                        el,
                        bx("N2", css_size(40.0, 100.0)),
                    ])
            };
            let mut spec = PaintSpec::new(
                vec![
                    unit("Ea", a, 100.0).texted(WORDS),
                    unit("Eb", 300.0, 100.0).texted(WORDS),
                ],
                vec![row(rest_as("E", "Ea", 1, css_size(a, 100.0)))],
                vec![
                    row(rest_as("E", "Eb", 2, css_size(300.0, 100.0))),
                    flight_slot("Ea go", "Ea", 1, 11, 1),
                    flight_slot("Eb go", "Eb", 2, 12, 1),
                    flight_slot("Ea back", "Ea", 1, 14, 1),
                    flight_slot("Eb back", "Eb", 2, 13, 1),
                ],
            );
            spec.steps = vec![
                ("go", "A", "B", vec![[2, 1, 12, 11, 0]]),
                ("back", "B", "A", vec![[1, 2, 14, 13, 0]]),
            ];
            spec
        }
        PaintCase::FlightUnclippedHost => {
            let mut spec = PaintSpec::new(
                vec![
                    unit("E", 160.0, 100.0).hosts(3),
                    unit("inner", 40.0, 30.0).with_child_of(ChildKind::Shape),
                ],
                vec![at_rest("E", 1, 36.0, 20.0, 160.0, 100.0)],
                vec![at_rest("E", 1, 120.0, 60.0, 160.0, 100.0), fly("E", 1, 11)],
            )
            .one_version(&[(1, 11)]);
            spec.page_clips = true;
            spec
        }
        PaintCase::StyleSwitch => PaintSpec::new(
            vec![unit("E", 160.0, 100.0).keyed(UnitKey::Flow)],
            vec![at_rest("E", 1, 36.0, 20.0, 160.0, 100.0)],
            vec![at_rest("E", 1, 120.0, 60.0, 160.0, 100.0), fly("E", 1, 11)],
        )
        .one_version(&[(1, 11)]),
        // E in flow at (36, 20), then C 30 up into it, as in
        // `css_two_screen_stacking_fixture`. E's frame is turned at rest,
        // plain, or at opacity 0.5.
        PaintCase::TurnedFrame | PaintCase::FadeWrite | PaintCase::FadeAtRest => {
            let e = match case {
                PaintCase::TurnedFrame => unit("E", 100.0, 60.0).turned(0.35),
                PaintCase::FadeWrite => unit("E", 100.0, 60.0),
                _ => unit("E", 100.0, 60.0).faded(0.5),
            };
            PaintSpec::new(
                vec![e],
                vec![at_rest("E", 1, 36.0, 20.0, 100.0, 60.0)],
                vec![
                    rest("E", 1, css_flow(100.0, 60.0, 20.0, 36.0)),
                    bx("C", css_flow(200.0, 100.0, -30.0, 0.0)),
                    fly("E", 1, 11),
                ],
            )
            .one_version(&[(1, 11)])
        }
        PaintCase::EasedScale => {
            let mut spec = PaintSpec::new(
                Vec::new(),
                Vec::new(),
                vec![bx("E", css_at(100.0, 100.0, 100.0, 60.0))],
            )
            .one_version(&[])
            .tracks(vec![
                eased("E", 16, &[(0, 1.0), (60, 2.0)]),
                eased("E", 17, &[(0, 1.0), (60, 2.0)]),
            ]);
            spec.ease = Some([0.190, 0.257, 0.166, 1.096]);
            spec
        }
        PaintCase::BoundSubtitle => {
            let mut spec = PaintSpec::new(
                vec![unit("E", 100.0, 60.0)],
                vec![at_rest("E", 1, 36.0, 20.0, 100.0, 60.0)],
                vec![
                    PaintEl::new(
                        "subtitle",
                        PaintKind::Subtitle,
                        vec![("widthKind", V::U(1)), ("width", V::F(300.0))],
                    ),
                    rest("E", 1, css_size(100.0, 60.0)),
                    fly("E", 1, 11),
                ],
            )
            .one_version(&[(1, 11)]);
            spec.subtitle = Some("One line");
            spec
        }
        PaintCase::OwnOpacity(opacity) => PaintSpec::new(
            vec![unit("E", 100.0, 60.0).faded(opacity)],
            vec![at_rest("E", 1, 36.0, 20.0, 100.0, 60.0)],
            vec![
                rest("E", 1, css_flow(100.0, 60.0, 20.0, 36.0)),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)])
        .tracks(vec![hold("E flight.live", 62036, &[(0, 0.5)])]),
        PaintCase::BoundBesideKey => PaintSpec::new(
            vec![
                unit("held", 50.0, 30.0),
                unit("own", 60.0, 40.0)
                    .scaled_by(1.5)
                    .keyed(UnitKey::Turn(0.3)),
            ],
            Vec::new(),
            vec![
                bx("card", css_at(40.0, 30.0, 200.0, 100.0))
                    .bind(16, "big")
                    .bind(17, "big")
                    .kids(vec![at_rest("held", 1, 10.0, 10.0, 50.0, 30.0)]),
                at_rest("own", 2, 280.0, 150.0, 60.0, 40.0),
            ],
        )
        .numbers(&[("big", 1.5)])
        .one_version(&[])
        .tracks(vec![track("card", 15, &[(0, 0.3), (60, 0.0)])]),
        PaintCase::Reader { kind, flies } => reader_spec(kind, flies),
        PaintCase::Zoom(case) => zoom_spec(case),
        PaintCase::Element(kind, case) => element_spec(kind, case),
        PaintCase::Large { same_size } => large_spec(same_size, false),
        PaintCase::LargeTransfer => large_spec(false, true),
        PaintCase::EmptiedCover { copies } => {
            let e = || rest("E", 1, css_at(100.0, 100.0, 100.0, 60.0));
            let w_on_a = css_at(180.0, 170.0, 200.0, 120.0);
            let w_on_b = css_at(80.0, 80.0, 200.0, 120.0);
            let mut b = vec![
                e(),
                if copies {
                    rest_as("W", "Wb", 3, w_on_b)
                } else {
                    rest("W", 2, w_on_b)
                },
                bx("X", css_at(300.0, 250.0, 50.0, 30.0)),
                bx("panel", css_at(0.0, 90.0, 400.0, 100.0)),
                fly("E", 1, 11),
            ];
            let w = if copies {
                b.extend([
                    flight_slot("Wa go", "Wa", 2, 12, 1),
                    flight_slot("Wb go", "Wb", 3, 13, 1),
                    flight_slot("Wa back", "Wa", 2, 15, 1),
                    flight_slot("Wb back", "Wb", 3, 14, 1),
                ]);
                vec![unit("Wa", 200.0, 120.0), unit("Wb", 200.0, 120.0)]
            } else {
                b.push(fly("W", 2, 12));
                vec![unit("W", 200.0, 120.0)]
            };
            let a = vec![
                e(),
                if copies {
                    rest_as("W", "Wa", 2, w_on_a)
                } else {
                    rest("W", 2, w_on_a)
                },
            ];
            let mut units = vec![unit("E", 100.0, 60.0)];
            units.extend(w);
            let spec = PaintSpec::new(units, a, b);
            if copies {
                let mut spec = spec;
                spec.steps = vec![
                    ("go", "A", "B", vec![[1, 1, 11, 11, 1], [3, 2, 13, 12, 0]]),
                    ("back", "B", "A", vec![[1, 1, 11, 11, 1], [2, 3, 15, 14, 0]]),
                ];
                spec
            } else {
                spec.one_version(&[(1, 11), (2, 12)])
            }
        }
        PaintCase::TurnedInClippingHolder => PaintSpec::new(
            vec![
                unit("E", 100.0, 60.0).turned(0.35).scaled_by(1.5).hosts(3),
                unit("inner", 40.0, 30.0),
            ],
            vec![at_rest("E", 1, 36.0, 20.0, 100.0, 60.0)],
            vec![
                bx(
                    "H",
                    css_with(
                        css_size(300.0, 150.0),
                        &[("overflowX", U(2)), ("overflowY", U(2))],
                    ),
                )
                .kids(vec![rest("E", 1, css_flow(100.0, 60.0, 20.0, 20.0))]),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // E and C in a group M masked by S.
        PaintCase::MaskedGroup => PaintSpec::new(
            vec![unit("E", 100.0, 60.0)],
            vec![at_rest("E", 1, 20.0, 20.0, 100.0, 60.0)],
            vec![
                bx("M", css_size(300.0, 150.0)).mask("S").kids(vec![
                    rest("E", 1, css_flow(100.0, 60.0, 20.0, 20.0)),
                    bx("C", css_flow(200.0, 100.0, -40.0, 0.0)),
                ]),
                bx("S", css_at(0.0, 0.0, 300.0, 150.0)),
                fly("E", 1, 11),
            ],
        )
        .one_version(&[(1, 11)]),
        // Two versions of E, turned at rest, with C over B's; E2, which C
        // does not cover, earlier on B. "go" flies E; "back2" flies only E2
        // from B to A.
        PaintCase::Cancel => {
            let mut spec = PaintSpec::new(
                vec![
                    unit("Ea", 100.0, 60.0).turned(0.35),
                    unit("Eb", 100.0, 60.0).turned(0.35),
                    unit("E2", 60.0, 40.0),
                ],
                vec![
                    rest_as("E", "Ea", 1, css_at(150.0, 120.0, 100.0, 60.0)),
                    at_rest("E2", 3, 220.0, 160.0, 60.0, 40.0),
                ],
                vec![
                    at_rest("E2", 3, 20.0, 20.0, 60.0, 40.0),
                    rest_as("E", "Eb", 2, css_at(150.0, 120.0, 100.0, 60.0)),
                    bx("C", css_at(180.0, 140.0, 120.0, 80.0)),
                    flight_slot("Ea go", "Ea", 1, 11, 1),
                    flight_slot("Eb go", "Eb", 2, 12, 1),
                    flight_slot("E2 flight", "E2", 3, 13, 1),
                ],
            );
            spec.steps = vec![
                ("go", "A", "B", vec![[2, 1, 12, 11, 0]]),
                ("back2", "B", "A", vec![[3, 3, 13, 13, 1]]),
            ];
            spec
        }
        PaintCase::MatchMarks {
            red_above,
            panel,
            panel_mark,
            child,
            child_mark,
        } => {
            let mut b = vec![bx("catch", css_at(0.0, 0.0, 400.0, 300.0)).paintless()];
            let red = at_rest("red", 1, 0.0, 0.0, 400.0, 200.0);
            if !red_above {
                b.push(red.clone());
            }
            b.push(mark_panel(panel, child));
            if red_above {
                b.push(red);
            }
            b.push(fly("red", 1, 11));
            let mut marks = Vec::new();
            for (target, mark) in [("panel.css", panel_mark), ("panel child.css", child_mark)] {
                if mark != 0.0 {
                    marks.push(hold(target, u64::from(FADE_OUTSIDE), &[(0, mark)]));
                }
            }
            mark_spec(b).tracks(marks)
        }
        PaintCase::CanvasAfterFlight { mask } => {
            let mut b = vec![
                bx("catch", css_at(0.0, 0.0, 400.0, 300.0)).paintless(),
                at_rest("red", 1, 0.0, 0.0, 400.0, 200.0),
                mark_panel(1.0, 1.0),
            ];
            if mask {
                b.push(
                    bx("masked", css_at(20.0, 20.0, 80.0, 80.0))
                        .color(MARK_CHILD)
                        .mask("mask source"),
                );
                b.push(bx("mask source", css_at(20.0, 20.0, 80.0, 80.0)));
            } else {
                b.push(rest_as(
                    "cached",
                    "cached",
                    0,
                    css_at(300.0, 20.0, 80.0, 80.0),
                ));
            }
            b.push(fly("red", 1, 11));
            let mut spec = mark_spec(b);
            spec.units
                .push(unit("cached", 80.0, 80.0).colored(MARK_CHILD).cached());
            spec
        }
        PaintCase::MaskAfterFlight => {
            let b = vec![
                bx("catch", css_at(0.0, 0.0, 400.0, 300.0)).paintless(),
                at_rest("red", 1, 0.0, 0.0, 400.0, 200.0),
                mark_panel(1.0, 1.0),
                bx("masked", css_at(20.0, 20.0, 80.0, 80.0))
                    .color(MARK_CHILD)
                    .mask("mask source"),
                PaintEl::new(
                    "mask source",
                    PaintKind::MaskRect {
                        at: (20.0, 20.0),
                        size: (80.0, 80.0),
                    },
                    Vec::new(),
                ),
                fly("red", 1, 11),
            ];
            mark_spec(b)
        }
        PaintCase::AboveBar { badge } => {
            let mut b = vec![
                bx("catch", css_at(0.0, 0.0, 400.0, 300.0)).paintless(),
                at_rest("red", 1, 0.0, 0.0, 400.0, 200.0),
            ];
            if badge {
                b.push(bx("badge", css_at(150.0, 130.0, 100.0, 40.0)).color(ABOVE_BADGE));
            }
            b.push(fly("red", 1, 11));
            let mut spec = mark_spec(b);
            spec.a
                .push(bx("bar", css_at(0.0, 150.0, 400.0, 40.0)).color(ABOVE_BAR));
            spec
        }
        PaintCase::MarkedVideos => {
            let video = |name: &'static str| PaintEl::new(name, PaintKind::Video, Vec::new());
            // A paintless box holding one video named for it.
            let holds = |name: &'static str, at: (f32, f32)| {
                bx(name, css_at(at.0, at.1, 40.0, 40.0))
                    .paintless()
                    .kids(vec![video(name)])
            };
            // A paintless box masked by `source`, which sits at its place.
            let run = |name: &'static str, source: &'static str, at: (f32, f32), kids| {
                [
                    bx(name, css_at(at.0, at.1, 40.0, 40.0))
                        .paintless()
                        .mask(source)
                        .kids(kids),
                    bx(source, css_at(at.0, at.1, 40.0, 40.0)),
                ]
            };
            let mut b = vec![
                holds("low two", (340.0, 220.0)),
                holds("low one", (290.0, 220.0)),
            ];
            b.extend(run(
                "run low",
                "source low",
                (240.0, 220.0),
                vec![
                    bx("inner low", css_at(0.0, 0.0, 40.0, 40.0))
                        .paintless()
                        .kids(vec![video("masked low two")]),
                ],
            ));
            b.push(
                bx("holder", css_at(190.0, 220.0, 40.0, 40.0))
                    .paintless()
                    .kids(
                        run(
                            "run under",
                            "source under",
                            (0.0, 0.0),
                            vec![video("run video")],
                        )
                        .to_vec(),
                    ),
            );
            b.push(holds("lifted", (130.0, 220.0)));
            b.push(
                bx(
                    "clipper",
                    css_with(
                        css_at(360.0, 260.0, 40.0, 40.0),
                        &[("overflowX", V::U(2)), ("overflowY", V::U(2))],
                    ),
                )
                .paintless()
                .kids(vec![holds("lifted out", (0.0, -200.0))]),
            );
            b.push(at_rest("red", 1, 0.0, 0.0, 400.0, 200.0));
            b.push(bx("cover", css_at(0.0, 100.0, 400.0, 100.0)).color(MARK_PANEL));
            b.push(holds("high one", (20.0, 220.0)));
            b.extend(run(
                "run high",
                "source high",
                (70.0, 220.0),
                vec![
                    bx("inner high", css_at(0.0, 0.0, 40.0, 40.0))
                        .paintless()
                        .kids(vec![video("masked high one")]),
                ],
            ));
            b.push(fly("red", 1, 11));
            let marks = [
                ("low two", 2.0),
                ("low one", 1.0),
                ("inner low", 2.0),
                ("holder", 2.0),
                ("lifted", 3.0),
                ("lifted out", 3.0),
                ("high one", 1.0),
                ("inner high", 1.0),
            ]
            .map(|(name, mark)| {
                hold(
                    &format!("{name}.css"),
                    u64::from(FADE_OUTSIDE),
                    &[(0, mark)],
                )
            });
            mark_spec(b).tracks(marks.into())
        }
    }
}

/// `PaintCase::MatchMarks`'s panel at own opacity `panel`, holding its
/// child at `child`.
fn mark_panel(panel: f32, child: f32) -> PaintEl {
    let clips = |css| css_with(css, &[("overflowX", V::U(2)), ("overflowY", V::U(2))]);
    let opacity = |el: PaintEl, value: f32| {
        if value == 1.0 {
            el
        } else {
            el.props(&[("opacity", V::F(value))])
        }
    };
    opacity(
        bx("panel", clips(css_at(0.0, 150.0, 400.0, 150.0))).color(MARK_PANEL),
        panel,
    )
    .kids(vec![opacity(
        bx("panel child", css_at(100.0, -40.0, 200.0, 140.0)).color(MARK_CHILD),
        child,
    )])
}

/// The marks cases' page: the red, `MARK_FLIGHT`, on A as Match has it,
/// and `b` on B over `MARK_BACKING`, on a page that clips by its frame.
fn mark_spec(b: Vec<PaintEl>) -> PaintSpec {
    let mut spec = PaintSpec::new(
        vec![unit("red", 400.0, 200.0).colored(MARK_FLIGHT)],
        vec![at_rest("red", 1, 100.0, 100.0, 200.0, 120.0)],
        b,
    )
    .one_version(&[(1, 11)]);
    spec.backing = Some(MARK_BACKING);
    spec.page_clips = true;
    spec
}

/// A CSS artboard "Plain" with no live-move records: a static plain
/// `NestedArtboard` "host" at (50, 40) with an empty record, holding unit
/// E's CSS frame turned 0.35 about its center, then an in-flow box C, 200
/// by 100, over it.
pub fn css_paint_plain_host_fixture() -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Plain")),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
            ("defaultStateMachineId", U(0)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(
        &mut b,
        "NestedArtboard",
        &[
            ("name", S("host")),
            ("parentId", U(0)),
            ("artboardId", U(1)),
            ("x", F(50.0)),
            ("y", F(40.0)),
        ],
    ); // 3
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("C")), ("parentId", U(0)), ("styleId", U(6))],
    ); // 5
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(5))]); // 6
    let mut record = vec![("parentId", U(5))];
    record.extend(css_size(200.0, 100.0));
    obj(&mut b, "LayoutCssStyle", &record); // 7
    obj(&mut b, "Fill", &[("parentId", U(5))]); // 8
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(8)), ("colorValue", Color(paint_color("C")))],
    ); // 9
    machine(&mut b, false);
    paint_unit(&mut b, &unit("E", 100.0, 60.0).turned(0.35), 0);
    b
}
