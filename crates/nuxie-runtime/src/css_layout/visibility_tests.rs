//! `visibility: hidden` (docs/CSS_LAYOUT.md, 4.7): an element keeps its
//! place but is not drawn, not tapped and not read; it inherits, and a child
//! whose record says visible shows under a hidden parent; a key on it holds.
//!
//! Each page is played by a state-machine page player with the semantic
//! tree built, as the SDKs play it. Oracles: the colors the draw records,
//! the events a click fires, the host's geometry hit, the labels the
//! semantic capture reads, and where the box after the hidden one sits.
use super::keys;
use crate::live_move_fixture::{V, obj};
use crate::page_player::{OwnedPlayerEvent, PagePlayer, Playback, Pointer, PointerKind, Step};
use crate::source::{
    drawable_flag::DrawableFlag,
    generated::transform_component_base::TransformComponentBase,
    listener_type::ListenerType,
    semantic::semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
};
use crate::{ArtboardInstance, File, RuntimeFactoryHandle, RuntimeFileHandle};
use nuxie_render_api::{PersistentFactory, RecordingFactory, Vec2D};

/// Local ids of the page.
const A: u64 = 3;
const BOX_B: u64 = 9;
const B_RECORD: u64 = 11;
const DOT: u64 = 15;
const C: u64 = 19;
const E: u64 = 25;
const LABEL: u64 = 31;
const TAPPED: u64 = 32;
const C_TAPPED: u64 = 33;
const C_FOCUS: u64 = 34;
const GROUP: u64 = 35;
const GROUP_FOCUS: u64 = 37;
const DOT_TAPPED: u64 = 38;
const LABEL_RUN: u64 = 39;

const A_COLOR: u32 = 0xffaa_0000;
const B_COLOR: u32 = 0xff00_aa00;
const DOT_COLOR: u32 = 0xff00_00aa;
const C_COLOR: u32 = 0xffaa_aa00;
const E_COLOR: u32 = 0xff00_aaaa;

/// What the page's "B" record says.
#[derive(Clone, Copy)]
pub(crate) enum Hide {
    /// Nothing: B is visible.
    Never,
    /// `visibility: hidden` written on the record.
    Written,
    /// Keyed by the machine's one animation: 0 at frame 0, 1 at frame 20, 0
    /// at frame 40, at 60 frames a second.
    Keyed,
    /// As `Keyed`, with B's rotation keyed ahead of it by the same
    /// animation, so B has a world transform to update when the key on its
    /// visibility lands, as a box that moves while it hides has.
    KeyedTurning,
}

/// A CSS box at `id` under `parent`, sized, painted `color`, and read as
/// `label` when it has one: the box, its style, its record (with `extra`
/// values), a fill and its color, and its semantics (`id` to `id + 5`).
fn css_box(
    b: &mut Vec<u8>,
    id: u64,
    parent: u64,
    name: &str,
    size: (f32, f32),
    color: u32,
    extra: &[(&str, V<'_>)],
) {
    use V::*;
    obj(
        b,
        "LayoutComponent",
        &[
            ("name", S(name)),
            ("parentId", U(parent)),
            ("styleId", U(id + 1)),
            ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
        ],
    ); // id
    obj(b, "LayoutComponentStyle", &[("parentId", U(id))]); // id + 1
    let mut record = vec![
        ("parentId", U(id)),
        ("flexShrink", F(0.0)),
        ("widthKind", U(1)),
        ("width", F(size.0)),
        ("heightKind", U(1)),
        ("height", F(size.1)),
    ];
    record.extend(extra.iter().copied());
    obj(b, "LayoutCssStyle", &record); // id + 2
    obj(b, "Fill", &[("parentId", U(id))]); // id + 3
    obj(
        b,
        "SolidColor",
        &[("parentId", U(id + 3)), ("colorValue", Color(color))],
    ); // id + 4
    obj(
        b,
        "SemanticData",
        &[("parentId", U(id)), ("role", U(1)), ("label", S(name))],
    ); // id + 5
}

fn var(b: &mut Vec<u8>, mut n: u64) {
    while n >= 128 {
        b.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    b.push(n as u8);
}

/// A 300 by 300 CSS page, a flex column: "A" (100 by 40), then "B" (100 by
/// 80) holding a Rive shape "Dot" with no record, which inherits B's value,
/// and a box "C" (40 by 20) whose record says visible; then "E" (100 by
/// 40). Each box is painted its own color and read by its name. A click on
/// B reports "B tapped". The page is also a source of the oracle of a
/// state machine that follows a batch (UNIV-7709).
pub(crate) fn page(hide: Hide) -> Vec<u8> {
    use V::*;
    let mut b = b"RIVE".to_vec();
    for n in [7, 0, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(300.0)),
            ("height", F(300.0)),
            ("styleId", U(1)),
        ],
    ); // 0
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    ); // 2
    css_box(&mut b, A, 0, "A", (100.0, 40.0), A_COLOR, &[]); // 3 to 8
    let hidden = match hide {
        Hide::Written => vec![("visibility", U(1))],
        Hide::Never | Hide::Keyed | Hide::KeyedTurning => vec![],
    };
    css_box(&mut b, BOX_B, 0, "B", (100.0, 80.0), B_COLOR, &hidden); // 9 to 14
    obj(
        &mut b,
        "Shape",
        &[
            ("name", S("Dot")),
            ("parentId", U(BOX_B)),
            ("x", F(80.0)),
            ("y", F(60.0)),
        ],
    ); // 15
    obj(
        &mut b,
        "Rectangle",
        &[
            ("parentId", U(DOT)),
            ("width", F(10.0)),
            ("height", F(10.0)),
        ],
    ); // 16
    obj(&mut b, "Fill", &[("parentId", U(DOT))]); // 17
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(17)), ("colorValue", Color(DOT_COLOR))],
    ); // 18
    css_box(
        &mut b,
        C,
        BOX_B,
        "C",
        (40.0, 20.0),
        C_COLOR,
        &[("visibility", U(0))],
    ); // 19 to 24
    css_box(&mut b, E, 0, "E", (100.0, 40.0), E_COLOR, &[]); // 25 to 30
    // A text in B that is not a layout participant: B sizes it.
    obj(
        &mut b,
        "Text",
        &[("parentId", U(BOX_B)), ("width", F(300.0))],
    ); // 31
    obj(
        &mut b,
        "Event",
        &[("name", S("B tapped")), ("parentId", U(0))],
    ); // 32
    obj(
        &mut b,
        "Event",
        &[("name", S("C tapped")), ("parentId", U(0))],
    ); // 33
    obj(&mut b, "FocusData", &[("parentId", U(C))]); // 34
    // A plain group whose record says hidden, focusable: it keeps no bit.
    obj(&mut b, "Node", &[("name", S("G")), ("parentId", U(0))]); // 35
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(GROUP)), ("visibility", U(1))],
    ); // 36
    obj(&mut b, "FocusData", &[("parentId", U(GROUP))]); // 37
    obj(
        &mut b,
        "Event",
        &[("name", S("Dot tapped")), ("parentId", U(0))],
    ); // 38
    obj(
        &mut b,
        "TextValueRun",
        &[("parentId", U(LABEL)), ("text", S("label"))],
    ); // 39
    if let Hide::Keyed | Hide::KeyedTurning = hide {
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S("hide")),
                ("fps", U(60)),
                ("duration", U(60)),
                ("loopValue", U(0)),
            ],
        );
        if let Hide::KeyedTurning = hide {
            obj(&mut b, "KeyedObject", &[("objectId", U(BOX_B))]);
            obj(
                &mut b,
                "KeyedProperty",
                &[(
                    "propertyKey",
                    U(u64::from(TransformComponentBase::ROTATION_PROPERTY_KEY)),
                )],
            );
            for (frame, value) in [(0, 0.0), (60, 0.01)] {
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
        obj(&mut b, "KeyedObject", &[("objectId", U(B_RECORD))]);
        obj(
            &mut b,
            "KeyedProperty",
            &[("propertyKey", U(u64::from(keys::VISIBILITY)))],
        );
        for (frame, value) in [(0, 0), (20, 1), (40, 0)] {
            obj(
                &mut b,
                "KeyFrameUint",
                &[("frame", U(frame)), ("value", U(value))],
            );
        }
    }
    obj(&mut b, "StateMachine", &[("name", S("page"))]);
    obj(
        &mut b,
        "StateMachineListenerSingle",
        &[
            ("targetId", U(BOX_B)),
            ("listenerTypeValue", U(ListenerType::Click as u64)),
        ],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(TAPPED))]);
    obj(
        &mut b,
        "StateMachineListenerSingle",
        &[
            ("targetId", U(C)),
            ("listenerTypeValue", U(ListenerType::Click as u64)),
        ],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(C_TAPPED))]);
    obj(
        &mut b,
        "StateMachineListenerSingle",
        &[
            ("targetId", U(DOT)),
            ("listenerTypeValue", U(ListenerType::Click as u64)),
        ],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(DOT_TAPPED))]);
    let plays = matches!(hide, Hide::Keyed | Hide::KeyedTurning);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    if plays {
        obj(&mut b, "StateTransition", &[("stateToId", U(3))]);
    }
    obj(&mut b, "AnyState", &[]);
    obj(&mut b, "ExitState", &[]);
    if plays {
        obj(&mut b, "AnimationState", &[("animationId", U(0))]);
    }
    b
}

/// A page played by a state-machine page player, with its semantic tree.
struct Played {
    _file: RuntimeFileHandle,
    factory: PersistentFactory<RecordingFactory>,
    board: ArtboardInstance,
    playback: Playback,
    manager: RuntimeSemanticManagerHandle,
    player: PagePlayer,
}

impl Played {
    fn new(bytes: &[u8]) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .expect("the page imports");
        let mut board = ArtboardInstance::from_native(file.clone(), 0).unwrap();
        let playback = Playback::StateMachine(Box::new(
            board
                .state_machine_instance(0)
                .expect("the page's state machine"),
        ));
        let manager = RuntimeSemanticManagerHandle::new(SemanticManager::new());
        board
            .native_handle()
            .build_semantic_tree(Some(manager.clone()), None);
        let mut played = Self {
            _file: file,
            factory,
            board,
            playback,
            manager,
            player: PagePlayer::default(),
        };
        played.step(Vec::new(), 0.0);
        played
    }

    /// One step of `elapsed` seconds with `pointers`: the events it fires.
    fn step(&mut self, pointers: Vec<Pointer>, elapsed: f32) -> Vec<OwnedPlayerEvent> {
        self.player
            .step(
                &mut self.board,
                &mut self.playback,
                Step {
                    pointers,
                    elapsed_seconds: elapsed,
                    ..Default::default()
                },
                &[],
                None,
            )
            .unwrap_or_else(|error| panic!("a step: {:?}: {}", error.kind, error.message))
            .events
    }

    /// Plays `frames` frames at 60 a second.
    fn play(&mut self, frames: usize) {
        for _ in 0..frames {
            self.step(Vec::new(), 1.0 / 60.0);
        }
    }

    /// The colors one draw of the page paints, in draw order.
    fn painted(&self) -> Vec<u32> {
        let before = self.factory.borrow().stream().lines().count();
        let mut renderer = self.factory.borrow().make_renderer();
        self.board.native_handle().draw(&mut renderer);
        let stream = self.factory.borrow().stream();
        stream
            .lines()
            .skip(before)
            .filter(|line| line.starts_with("drawPath"))
            .filter_map(|line| {
                let at = line.find("color=0x")? + "color=0x".len();
                u32::from_str_radix(&line[at..at + 8], 16).ok()
            })
            .collect()
    }

    /// Whether a click at (`x`, `y`) reports "B tapped".
    fn clicks_b(&mut self, x: f32, y: f32) -> bool {
        self.click(x, y).iter().any(|name| name == "B tapped")
    }

    /// The events a click at (`x`, `y`) reports, by name.
    fn click(&mut self, x: f32, y: f32) -> Vec<String> {
        let pointer = |kind| Pointer {
            kind,
            x,
            y,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        };
        let mut events = self.step(vec![pointer(PointerKind::Down)], 0.0);
        events.extend(self.step(vec![pointer(PointerKind::Up)], 0.0));
        events.extend(self.step(Vec::new(), 0.0));
        events
            .iter()
            .filter_map(|event| event.name.as_deref())
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect()
    }

    /// Whether the focus at local id `id` may be traversed to.
    fn focusable(&self, id: u64) -> bool {
        use crate::source::focus_data::FocusData;
        self.object(id)
            .with_downcast::<FocusData, _>(|focus| focus.is_eligible_for_focus_traversal())
            .expect("a focus")
    }

    /// The width B gives the text in it, which is not a layout participant.
    fn label_width(&self) -> f32 {
        self.object(LABEL)
            .with(|object| object.as_text().expect("a text").effective_width())
            .expect("a live text")
    }

    /// The local ids the host's geometry hit finds at (`x`, `y`).
    fn hit(&mut self, x: f32, y: f32) -> Vec<usize> {
        self.board
            .hit_test_segments_with_bounds(Vec2D::new(x, y))
            .iter()
            .filter_map(|hit| hit.path.last().map(|segment| segment.local_id))
            .collect()
    }

    /// Each label in reading order: depth first, each among its siblings
    /// by its sibling index.
    fn read(&self) -> Vec<String> {
        use crate::source::semantic::semantic_snapshot::SemanticsDiffNode;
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
        let nodes = self
            .manager
            .with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
        let mut read = Vec::new();
        visit(&nodes, -1, &mut read);
        read
    }

    /// The top edge of the box at local id `id`, in the page.
    fn object(&self, id: u64) -> crate::CoreHandle {
        self.board
            .native_handle()
            .with_artboard(|artboard| artboard.objects()[id as usize].clone())
            .expect("a live object")
    }

    fn top(&self, id: u64) -> f32 {
        let handle = self.object(id);
        handle
            .with(|object| {
                object
                    .as_world_transform_component()
                    .expect("a box")
                    .world_transform()
                    .ty()
            })
            .expect("a live box")
    }
}

/// What a visible B gives: every box painted, a click on B tapped, B hit,
/// and every box read.
#[test]
fn a_visible_box_is_drawn_tapped_and_read() {
    let mut played = Played::new(&page(Hide::Never));
    played.play(3);
    let painted = played.painted();
    for color in [A_COLOR, B_COLOR, DOT_COLOR, C_COLOR, E_COLOR] {
        assert!(painted.contains(&color), "{color:08x} in {painted:08x?}");
    }
    assert!(played.clicks_b(70.0, 80.0));
    assert!(played.hit(70.0, 80.0).contains(&(BOX_B as usize)));
    assert_eq!(played.read(), ["A", "B", "C", "E"]);
    assert_eq!(played.top(E), 120.0);
}

/// B written hidden keeps its place, so E still sits at 120, but B and the
/// Dot, which has no record and inherits B's value, are not drawn; a click
/// on B taps nothing and the host's hit passes it; B is not read. C, whose
/// record says visible, is drawn and read in B's place.
#[test]
fn a_hidden_box_keeps_its_place_but_is_not_drawn_tapped_or_read() {
    let mut played = Played::new(&page(Hide::Written));
    played.play(3);
    assert_eq!(played.top(E), 120.0, "B keeps its place");
    let painted = played.painted();
    for color in [A_COLOR, C_COLOR, E_COLOR] {
        assert!(painted.contains(&color), "{color:08x} in {painted:08x?}");
    }
    for color in [B_COLOR, DOT_COLOR] {
        assert!(!painted.contains(&color), "{color:08x} in {painted:08x?}");
    }
    assert!(!played.clicks_b(70.0, 80.0));
    assert!(!played.hit(70.0, 80.0).contains(&(BOX_B as usize)));
    assert_eq!(played.read(), ["A", "C", "E"]);
}

/// What lies under a hidden B is not hidden with it: C, whose record says
/// visible, is tapped through B (and the tap reaches B's listener, as a
/// click bubbles in a browser) and can take focus; the text B sizes is
/// sized as when B shows, so it is right when B shows again. A plain group
/// whose record says hidden cannot take focus, though it keeps no bit.
#[test]
fn under_a_hidden_box_a_visible_child_is_tapped_and_focused_and_content_is_sized() {
    let mut shown = Played::new(&page(Hide::Never));
    shown.play(3);
    let shown_width = shown.label_width();
    assert_ne!(shown_width, 300.0, "B sizes its text");
    let tapped = shown.click(20.0, 50.0);
    assert!(tapped.contains(&"C tapped".to_owned()), "{tapped:?}");
    assert!(shown.focusable(C_FOCUS));
    assert!(!shown.focusable(GROUP_FOCUS));

    let mut hidden = Played::new(&page(Hide::Written));
    hidden.play(3);
    assert_eq!(hidden.label_width(), shown_width, "B sizes its text hidden");
    let tapped = hidden.click(20.0, 50.0);
    // B's listener hears it too, as a browser's click on a visible child
    // bubbles to its hidden parent's handler.
    assert_eq!(tapped, shown.click(20.0, 50.0));
    assert!(tapped.contains(&"C tapped".to_owned()), "{tapped:?}");
    assert!(hidden.focusable(C_FOCUS));
    assert!(!hidden.focusable(GROUP_FOCUS));
}

/// A listener on a shape that inherits B's hidden value hears no tap, and a
/// text run resolves to its text's value, which inherits B's.
#[test]
fn a_shape_or_text_run_under_a_hidden_box_is_not_hit() {
    use super::visibility::is_hidden_in_place;
    let mut shown = Played::new(&page(Hide::Never));
    shown.play(3);
    let tapped = shown.click(80.0, 100.0);
    assert!(tapped.contains(&"Dot tapped".to_owned()), "{tapped:?}");
    assert!(!is_hidden_in_place(&shown.object(LABEL_RUN)));

    let mut hidden = Played::new(&page(Hide::Written));
    hidden.play(3);
    let tapped = hidden.click(80.0, 100.0);
    assert!(!tapped.contains(&"Dot tapped".to_owned()), "{tapped:?}");
    assert!(is_hidden_in_place(&hidden.object(LABEL_RUN)));
}

/// B keyed 0, 1, 0 at frames 0, 20 and 40 holds each value until the next
/// key: shown before frame 20, hidden from 20 to 40, shown again after,
/// read, painted and tapped accordingly, while E never moves.
#[test]
fn a_key_on_visibility_holds_until_the_next() {
    let mut played = Played::new(&page(Hide::Keyed));
    let shown = |played: &mut Played| {
        let painted = played.painted();
        let drawn = painted.contains(&B_COLOR);
        assert_eq!(drawn, painted.contains(&DOT_COLOR), "the Dot follows B");
        assert!(painted.contains(&C_COLOR), "C is visible throughout");
        let read = played.read();
        assert_eq!(read.contains(&"B".to_owned()), drawn, "{read:?}");
        assert!(read.contains(&"C".to_owned()), "{read:?}");
        let tapped = played.clicks_b(70.0, 80.0);
        assert_eq!(tapped, drawn, "tapped as drawn");
        assert_eq!(played.hit(70.0, 80.0).contains(&(BOX_B as usize)), drawn);
        assert_eq!(played.top(E), 120.0, "B keeps its place");
        drawn
    };
    // Frames 1 to 10: between the keys at 0 and 20.
    played.play(10);
    assert!(shown(&mut played), "frame 10 holds the key at 0");
    // Frame 19: the key at 0 still holds, not a value on its way to 1.
    played.play(9);
    assert!(shown(&mut played), "frame 19 holds the key at 0");
    played.play(11);
    assert!(!shown(&mut played), "frame 30 holds the key at 20");
    played.play(9);
    assert!(!shown(&mut played), "frame 39 holds the key at 20");
    played.play(11);
    assert!(shown(&mut played), "frame 50 holds the key at 40");
}

/// A key on B's visibility that lands while B has a world transform to
/// update, its rotation keyed ahead of it, hides and shows B as the plain
/// key does. The change used to reach B's clip, which reads the record the
/// key was still writing, and panicked in debug builds (UNIV-7882).
#[test]
fn a_key_on_visibility_lands_while_its_box_turns() {
    let mut played = Played::new(&page(Hide::KeyedTurning));
    let drawn = |played: &Played| {
        let painted = played.painted();
        assert_eq!(
            painted.contains(&B_COLOR),
            painted.contains(&DOT_COLOR),
            "the Dot follows B"
        );
        assert!(painted.contains(&C_COLOR), "C is visible throughout");
        painted.contains(&B_COLOR)
    };
    played.play(10);
    assert!(drawn(&played), "frame 10 holds the key at 0");
    played.play(20);
    assert!(!drawn(&played), "frame 30 holds the key at 20");
    played.play(20);
    assert!(drawn(&played), "frame 50 holds the key at 40");
}

/// Writing B's value at run time, as a binding or a setter does, hides and
/// shows it again, and an element under it with no record follows.
#[test]
fn a_written_value_hides_and_shows_again() {
    use crate::source::generated::core_registry::CoreRegistry;
    let mut played = Played::new(&page(Hide::Never));
    played.play(2);
    let record = played.object(B_RECORD);
    assert!(CoreRegistry::set_uint_handle(
        &record,
        i32::from(keys::VISIBILITY),
        1
    ));
    played.play(1);
    let painted = played.painted();
    assert!(!painted.contains(&B_COLOR) && !painted.contains(&DOT_COLOR));
    assert_eq!(played.read(), ["A", "C", "E"]);
    assert!(CoreRegistry::set_uint_handle(
        &record,
        i32::from(keys::VISIBILITY),
        0
    ));
    played.play(1);
    let painted = played.painted();
    assert!(painted.contains(&B_COLOR) && painted.contains(&DOT_COLOR));
    assert_eq!(played.read(), ["A", "B", "C", "E"]);
}
