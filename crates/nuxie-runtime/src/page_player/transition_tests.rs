//! CSS transitions on a host driver's writes (transition.rs), played by a
//! page player on a file with `PropertyTransition` records.
//!
//! Oracle: CSS Transitions 1, section 3 ("Starting of transitions"), worked
//! by hand: the values a linear and a `cubic-bezier(0.42, 0, 0.58, 1)`
//! timing function give at fixed progress (the bezier solved here by
//! bisection, not through the engine's interpolator), the reversing
//! shortening factor of rule 4.3, the delay showing the start value, and a
//! premultiplied blend of two colors worked channel by channel.
use std::cell::RefCell;
use std::rc::Rc;

use super::{
    DriverFault, DriverRound, HostDriver, Output, PagePlayer, Playback, SceneObject,
    SceneWriteError, SceneWriter, Step,
};
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::artboard::{Command, CommandValue, ObjectRef};
use crate::source::generated::core_registry::CoreRegistry;
use crate::{ArtboardInstance, CoreHandle, File, RuntimeFactoryHandle, RuntimeFileHandle};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

/// The card's opacity, a layout component's (eased along the curve).
const OPACITY: u16 = 18;
/// The card's CSS width (linear, reducible) and height (a delay of 0.5).
const WIDTH: u16 = 61022;
const HEIGHT: u16 = 61025;
/// The card's fill color (linear).
const COLOR: u16 = 37;

/// Local ids: the card, its CSS record and its fill's color.
const CARD: usize = 3;
const CSS: usize = 5;
const PAINT: usize = 7;

/// What plays on the card's opacity besides the driver.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Anim {
    None,
    /// A one-shot animation keying the opacity at 0.25 for half a second,
    /// whose state then leaves for the exit.
    Exits,
    /// The same animation with no way out: its state stays when it ends.
    Holds,
}

/// A 400 by 300 CSS page holding one 40 by 40 box "card" with a red fill.
/// `PropertyTransition` records ease its width (1s linear, reducible), its
/// opacity (1s, ease-in-out), its fill's color (1s linear) and its height
/// (1s linear after a 0.5s delay).
fn page(anim: Anim) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(400.0)),
            ("height", F(300.0)),
            ("styleId", U(2)),
            ("clip", B(false)),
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
        &[("name", S("card")), ("parentId", U(0)), ("styleId", U(4))],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(40.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 5
    obj(&mut b, "Fill", &[("parentId", U(3))]); // 6
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(6)), ("colorValue", Color(0xffff0000))],
    ); // 7
    obj(
        &mut b,
        "PropertyTransition",
        &[
            ("parentId", U(5)),
            ("propertyKey", U(WIDTH.into())),
            ("duration", F(1.0)),
            ("reducible", B(true)),
        ],
    ); // 8
    obj(
        &mut b,
        "PropertyTransition",
        &[
            ("parentId", U(3)),
            ("propertyKey", U(OPACITY.into())),
            ("duration", F(1.0)),
            ("interpolatorId", U(12)),
        ],
    ); // 9
    obj(
        &mut b,
        "PropertyTransition",
        &[
            ("parentId", U(7)),
            ("propertyKey", U(COLOR.into())),
            ("duration", F(1.0)),
        ],
    ); // 10
    obj(
        &mut b,
        "PropertyTransition",
        &[
            ("parentId", U(5)),
            ("propertyKey", U(HEIGHT.into())),
            ("duration", F(1.0)),
            ("delay", F(0.5)),
        ],
    ); // 11
    obj(
        &mut b,
        "CubicEaseInterpolator",
        &[
            ("x1", F(0.42)),
            ("y1", F(0.0)),
            ("x2", F(0.58)),
            ("y2", F(1.0)),
        ],
    ); // 12
    // A box with no CSS record, hidden by its LayoutComponentStyle's
    // display, whose opacity a record eases.
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("plain")), ("parentId", U(0)), ("styleId", U(14))],
    ); // 13
    obj(
        &mut b,
        "LayoutComponentStyle",
        &[("parentId", U(13)), ("displayValue", U(1))],
    ); // 14
    obj(
        &mut b,
        "PropertyTransition",
        &[
            ("parentId", U(13)),
            ("propertyKey", U(OPACITY.into())),
            ("duration", F(1.0)),
        ],
    ); // 15
    if anim != Anim::None {
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S("dim")),
                ("fps", U(60)),
                ("duration", U(30)),
                ("loopValue", U(0)),
            ],
        );
        obj(&mut b, "KeyedObject", &[("objectId", U(CARD as u64))]);
        obj(
            &mut b,
            "KeyedProperty",
            &[("propertyKey", U(OPACITY.into()))],
        );
        for frame in [0, 30] {
            obj(
                &mut b,
                "KeyFrameDouble",
                &[
                    ("frame", U(frame)),
                    ("value", F(0.25)),
                    ("interpolationType", U(1)),
                ],
            );
        }
    }
    obj(&mut b, "StateMachine", &[("name", S("run"))]);
    if anim != Anim::None {
        obj(&mut b, "StateMachineLayer", &[("name", S("dim"))]);
        obj(&mut b, "EntryState", &[]); // 0
        obj(&mut b, "StateTransition", &[("stateToId", U(3))]);
        obj(&mut b, "AnyState", &[]); // 1
        obj(&mut b, "ExitState", &[]); // 2
        obj(&mut b, "AnimationState", &[("animationId", U(0))]); // 3
        if anim == Anim::Exits {
            // At the end of the animation (exit time 100%), to the exit.
            obj(
                &mut b,
                "StateTransition",
                &[
                    ("stateToId", U(2)),
                    ("flags", U(4 | 8)),
                    ("exitTime", U(100)),
                ],
            );
        }
    }
    b
}

/// What a driver write answered.
type Answer = Result<bool, SceneWriteError>;
type Write = Box<dyn FnOnce(&mut SceneWriter<'_>) -> Answer>;

/// A driver that makes the queued writes in round 0 of each step and keeps
/// their answers.
struct Writes {
    queued: Rc<RefCell<Vec<Write>>>,
    answers: Rc<RefCell<Vec<Answer>>>,
}

impl HostDriver for Writes {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0 {
            for write in self.queued.take() {
                let answer = write(scene);
                self.answers.borrow_mut().push(answer);
            }
        }
        Ok(())
    }
}

/// The page played on its state machine with a driver, one presented
/// frame already stepped, so the records have been drawn.
struct Played {
    _file: RuntimeFileHandle,
    _factory: PersistentFactory<RecordingFactory>,
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
    queued: Rc<RefCell<Vec<Write>>>,
    answers: Rc<RefCell<Vec<Answer>>>,
}

const FRAME: f32 = 1.0 / 60.0;

impl Played {
    fn new(anim: Anim) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &page(anim),
            RuntimeFactoryHandle::from_factory(&mut factory).expect("a factory"),
            None,
            None,
            None,
        )
        .expect("the page imports");
        let artboard = file
            .with_file(File::artboard_default)
            .expect("the page's artboard");
        let mut board = ArtboardInstance::from_native_handle(file.clone(), 0, artboard);
        let machine = board.state_machine_instance(0).expect("the machine");
        let queued = Rc::<RefCell<Vec<Write>>>::default();
        let answers = Rc::<RefCell<Vec<Answer>>>::default();
        let player = PagePlayer::default();
        player
            .set_driver(Some(Box::new(Writes {
                queued: queued.clone(),
                answers: answers.clone(),
            })))
            .expect("no step is running");
        let mut played = Self {
            _file: file,
            _factory: factory,
            board,
            playback: Playback::StateMachine(Box::new(machine)),
            player,
            queued,
            answers,
        };
        played.step(0.0);
        played.step(FRAME);
        played
    }

    fn step(&mut self, elapsed_seconds: f32) -> Output {
        self.player
            .step(
                &mut self.board,
                &mut self.playback,
                Step {
                    elapsed_seconds,
                    ..Step::default()
                },
                &[],
                None,
            )
            .expect("the step")
    }

    /// Queue writes for round 0 of the next step, step it by `seconds`
    /// (the writes come after its advance) and hand back their answers.
    fn written(&mut self, seconds: f32, writes: Vec<Write>) -> Vec<Answer> {
        self.queued.borrow_mut().extend(writes);
        self.step(seconds);
        self.answers.take()
    }

    fn handle(&self, local: usize) -> CoreHandle {
        self.board.object_handle(local).expect("the object")
    }

    fn number(&self, local: usize, key: u16) -> f32 {
        CoreRegistry::get_double_handle(&self.handle(local), i32::from(key)).expect("a number")
    }

    fn color(&self) -> u32 {
        CoreRegistry::get_color_handle(&self.handle(PAINT), i32::from(COLOR)).expect("a color")
            as u32
    }
}

fn number(local: usize, key: u16, value: f32) -> Write {
    Box::new(move |scene| scene.set_number(&SceneObject::root(local), key, value))
}

fn color(value: u32) -> Write {
    Box::new(move |scene| scene.set_color(&SceneObject::root(PAINT), COLOR, value))
}

fn close(got: f32, expected: f32, what: &str) {
    assert!(
        (got - expected).abs() < 1e-3,
        "{what}: expected {expected}, got {got}"
    );
}

/// `cubic-bezier(x1, y1, x2, y2)` at input progress `f`, as CSS Easing 1
/// defines it: the curve's x solved for `f` by bisection, its y there.
fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, f: f64) -> f64 {
    let at = |p1: f64, p2: f64, t: f64| {
        3.0 * (1.0 - t) * (1.0 - t) * t * p1 + 3.0 * (1.0 - t) * t * t * p2 + t * t * t
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..60 {
        let mid = (low + high) / 2.0;
        if at(x1, x2, mid) < f {
            low = mid;
        } else {
            high = mid;
        }
    }
    at(y1, y2, (low + high) / 2.0)
}

fn ease_in_out(f: f32) -> f32 {
    bezier(0.42, 0.0, 0.58, 1.0, f64::from(f)) as f32
}

/// The type key of a kind, from the schema.
fn kind_key(kind: &str) -> u16 {
    nuxie_schema::definition_by_name(kind)
        .unwrap_or_else(|| panic!("type {kind}"))
        .type_key
        .int
}

/// The key of a kind's property, its own or an ancestor's.
fn property(kind: &str, name: &str) -> u16 {
    let definition = nuxie_schema::definition_by_name(kind).unwrap_or_else(|| panic!("{kind}"));
    std::iter::once(definition.name)
        .chain(definition.ancestors.iter().copied())
        .filter_map(nuxie_schema::definition_by_name)
        .flat_map(|d| d.properties)
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("{kind}.{name}"))
        .key
        .int
}

/// An opacity written from 1 to 0 eases along its record's curve: sampled
/// a quarter, half and three quarters in, it is 1 less the CSS curve there,
/// and it lands on 0 at one second, after which the player settles.
#[test]
fn an_eased_number_follows_its_curve_at_progress_points() {
    let mut p = Played::new(Anim::None);
    assert_eq!(
        p.written(FRAME, vec![number(CARD, OPACITY, 0.0)]),
        [Ok(true)]
    );
    close(
        p.number(CARD, OPACITY),
        1.0,
        "the write starts from the value shown",
    );
    for f in [0.25, 0.5, 0.75] {
        let out = p.step(0.25);
        assert!(
            out.dirty && !out.settled,
            "a running transition draws and asks for frames"
        );
        close(
            p.number(CARD, OPACITY),
            1.0 - ease_in_out(f),
            &format!("at {f}"),
        );
    }
    assert!(
        (p.number(CARD, OPACITY) - (1.0 - 0.75)).abs() > 0.05,
        "the curve is not linear"
    );
    p.step(0.25);
    assert_eq!(p.number(CARD, OPACITY), 0.0, "lands on the value written");
    let out = p.step(FRAME);
    assert!(out.settled, "nothing runs once it landed");
}

/// Rule 4 only for a new end, then rule 4.3: a width going from 40 to 140 over a second,
/// written 140 again, is left alone. Written back to 40 at 0.4s (80 shown),
/// it reverses from 80 over 0.4s, the old run's output progress times its
/// length: 60 after 0.2s and 40 at 0.4s.
#[test]
fn a_write_back_mid_flight_reverses_in_the_shortened_time() {
    let mut p = Played::new(Anim::None);
    assert_eq!(
        p.written(FRAME, vec![number(CSS, WIDTH, 140.0)]),
        [Ok(true)]
    );
    assert_eq!(
        p.written(0.4, vec![number(CSS, WIDTH, 140.0)]),
        [Ok(false)],
        "the same end leaves it running"
    );
    close(p.number(CSS, WIDTH), 80.0, "0.4s into the first run");
    assert_eq!(p.written(0.0, vec![number(CSS, WIDTH, 40.0)]), [Ok(true)]);
    close(p.number(CSS, WIDTH), 80.0, "the reverse starts where it is");
    p.step(0.2);
    close(p.number(CSS, WIDTH), 60.0, "half of the shortened 0.4s");
    let out = p.step(0.2);
    assert_eq!(p.number(CSS, WIDTH), 40.0, "back in 0.4s, not 1s");
    assert!(out.dirty, "the step that lands it draws");
    assert!(p.step(FRAME).settled);
}

/// Rule 4.4: written somewhere new mid-flight, a linear width starts again
/// from where it is, at rest: its first moment moves at the new run's own
/// speed, not the old run's.
#[test]
fn a_new_end_mid_flight_starts_from_the_value_shown_at_rest() {
    let mut p = Played::new(Anim::None);
    p.written(FRAME, vec![number(CSS, WIDTH, 140.0)]);
    p.step(0.5);
    close(p.number(CSS, WIDTH), 90.0, "half way");
    assert_eq!(p.written(0.0, vec![number(CSS, WIDTH, 10.0)]), [Ok(true)]);
    close(p.number(CSS, WIDTH), 90.0, "from the value shown");
    p.step(0.5);
    close(
        p.number(CSS, WIDTH),
        50.0,
        "half way from 90 to 10, a full second",
    );
    p.step(0.5);
    assert_eq!(p.number(CSS, WIDTH), 10.0);
}

/// The height's record waits 0.5s: the start shows through the delay, then
/// it eases over its second.
#[test]
fn a_delay_shows_the_start_value() {
    let mut p = Played::new(Anim::None);
    assert_eq!(
        p.written(FRAME, vec![number(CSS, HEIGHT, 100.0)]),
        [Ok(true)]
    );
    p.step(0.25);
    close(p.number(CSS, HEIGHT), 40.0, "in the delay");
    p.step(0.25);
    close(p.number(CSS, HEIGHT), 40.0, "at the delay's end");
    p.step(0.5);
    close(p.number(CSS, HEIGHT), 70.0, "half of its second");
    p.step(0.5);
    assert_eq!(p.number(CSS, HEIGHT), 100.0);
}

/// From opaque red to transparent blue, half way: premultiplied, the blue
/// brings no color, so the fill is red at half alpha. A straight blend of
/// the channels would be a half-alpha purple.
#[test]
fn a_color_eases_premultiplied() {
    let mut p = Played::new(Anim::None);
    assert_eq!(p.written(FRAME, vec![color(0x000000ff)]), [Ok(true)]);
    assert_eq!(
        p.color(),
        0xffff0000,
        "the write starts from the color shown"
    );
    p.step(0.5);
    let half = p.color();
    assert!(
        (127..=128).contains(&(half >> 24)),
        "{half:08x}: half alpha"
    );
    assert_eq!((half >> 16) & 0xff, 0xff, "{half:08x}: still all red");
    assert_eq!(half & 0xffff, 0, "{half:08x}: no green or blue");
    p.step(0.5);
    assert_eq!(p.color(), 0x000000ff);
}

/// An animation keying the opacity applies after the tick, so it shows
/// while the transition runs under it. When its state leaves for the exit,
/// the transition's own value shows again.
#[test]
fn an_animation_on_the_same_property_wins() {
    let mut p = Played::new(Anim::Exits);
    close(p.number(CARD, OPACITY), 0.25, "the animation keys it");
    // The before-change value is the one shown, the animation's 0.25, as
    // CSS's before-change style has animations updated to the current time.
    assert_eq!(
        p.written(FRAME, vec![number(CARD, OPACITY, 0.0)]),
        [Ok(true)]
    );
    p.step(0.25);
    close(p.number(CARD, OPACITY), 0.25, "the animation wins");
    // The animation ends and its state leaves.
    p.step(0.25);
    p.step(0.25);
    close(
        p.number(CARD, OPACITY),
        0.25 * (1.0 - ease_in_out(0.75)),
        "the transition shows again",
    );
}

/// Section 9's claim 2, checked: a one-shot animation whose state has no
/// way out keeps applying its last frame after it ends, so it wins over a
/// transition on the same property for as long as its state is current.
#[test]
fn an_ended_one_shot_state_keeps_applying() {
    let mut p = Played::new(Anim::Holds);
    p.written(FRAME, vec![number(CARD, OPACITY, 0.0)]);
    for _ in 0..3 {
        p.step(0.25);
    }
    close(
        p.number(CARD, OPACITY),
        0.25,
        "the ended animation still applies",
    );
    p.step(0.5);
    close(
        p.number(CARD, OPACITY),
        0.25,
        "after the transition landed too",
    );
}

/// Under reduced motion the width (reducible) lands at once and the
/// opacity still eases. A width running when the host asks for reduced
/// motion lands at the next step.
#[test]
fn reduce_motion_lands_a_resize_and_eases_an_opacity() {
    let mut p = Played::new(Anim::None);
    p.player
        .set_reduce_motion(true)
        .expect("no step is running");
    let answers = p.written(
        FRAME,
        vec![number(CSS, WIDTH, 140.0), number(CARD, OPACITY, 0.0)],
    );
    assert_eq!(answers, [Ok(true), Ok(true)]);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "landed at once");
    close(p.number(CARD, OPACITY), 1.0, "starts easing");
    p.step(0.5);
    close(p.number(CARD, OPACITY), 1.0 - ease_in_out(0.5), "eases");

    let mut p = Played::new(Anim::None);
    p.written(FRAME, vec![number(CSS, WIDTH, 140.0)]);
    p.step(0.25);
    close(p.number(CSS, WIDTH), 65.0, "running");
    p.player
        .set_reduce_motion(true)
        .expect("no step is running");
    p.step(FRAME);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "lands at the next step");
    assert!(p.step(FRAME).settled);
}

/// A reset of the card lands its running transitions at their ends, and a
/// reset leaves property values alone (docs/page-player.md, Host driver),
/// so the values written show and nothing eases after it.
#[test]
fn a_reset_lands_a_running_transition() {
    let mut p = Played::new(Anim::None);
    p.written(
        FRAME,
        vec![number(CSS, WIDTH, 140.0), number(CARD, OPACITY, 0.0)],
    );
    p.step(0.25);
    close(p.number(CSS, WIDTH), 65.0, "running");
    let reset: Write = Box::new(|scene| scene.reset(&SceneObject::root(CARD)));
    p.written(0.0, vec![reset]);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "landed at its end");
    assert_eq!(p.number(CARD, OPACITY), 0.0, "landed at its end");
    assert!(
        !p.player.transitions.borrow().is_running(),
        "nothing runs after the reset"
    );
    // The reset's own changes are laid out in the steps that follow; the
    // values stay where they landed and the page settles.
    let mut settled = false;
    for _ in 0..3 {
        settled = p.step(0.25).settled;
        assert_eq!(p.number(CSS, WIDTH), 140.0);
        assert_eq!(p.number(CARD, OPACITY), 0.0);
    }
    assert!(settled, "the page settles after the reset");
}

/// A write in the first frame lands at once: the object has no
/// before-change style, as it was not drawn before.
#[test]
fn a_first_frame_write_lands_at_once() {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &page(Anim::None),
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .unwrap();
    let artboard = file.with_file(File::artboard_default).unwrap();
    let mut board = ArtboardInstance::from_native_handle(file.clone(), 0, artboard);
    let mut playback = Playback::StateMachine(Box::new(board.state_machine_instance(0).unwrap()));
    let player = PagePlayer::default();
    let queued = Rc::<RefCell<Vec<Write>>>::new(RefCell::new(vec![number(CSS, WIDTH, 140.0)]));
    let answers = Rc::<RefCell<Vec<Answer>>>::default();
    player
        .set_driver(Some(Box::new(Writes {
            queued,
            answers: answers.clone(),
        })))
        .unwrap();
    player
        .step(
            &mut board,
            &mut playback,
            Step {
                elapsed_seconds: FRAME,
                ..Step::default()
            },
            &[],
            None,
        )
        .expect("the first step");
    assert_eq!(answers.take(), [Ok(true)]);
    let width = board.object_handle(CSS).unwrap();
    assert_eq!(
        CoreRegistry::get_double_handle(&width, i32::from(WIDTH)),
        Some(140.0)
    );
}

/// Nothing is allocated or advanced while no transition runs: a file with
/// records that no write eases keeps an empty running list, and its steps
/// settle as a file without records does.
#[test]
fn nothing_runs_when_idle() {
    let mut p = Played::new(Anim::None);
    for _ in 0..3 {
        let out = p.step(FRAME);
        assert!(out.settled && !out.dirty, "an idle page settles");
    }
    let transitions = p.player.transitions.borrow();
    assert!(!transitions.is_running());
    assert_eq!(transitions.allocated(), 0, "nothing was allocated");
}

/// A record a batch of commands adds after load, under a box the same
/// batch creates, is found by the artboard's derived list once the batch
/// rebuilt it; a write to its property in the frame it was added lands at
/// once (no before-change style), and a write after a presented frame
/// eases.
#[test]
fn a_record_a_batch_adds_is_found_and_its_first_write_lands() {
    let mut p = Played::new(Anim::None);
    let root = p.board.native_handle();
    let commands = vec![
        Command::Create {
            id: 1,
            kind: kind_key("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 2,
            kind: kind_key("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(1)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1),
            property: property("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(2)),
        },
        Command::Create {
            id: 3,
            kind: kind_key("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(1)),
            after: Some(ObjectRef::Id(2)),
        },
        Command::Set {
            object: ObjectRef::Id(3),
            property: property("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(3),
            property: property("LayoutCssStyle", "width"),
            value: CommandValue::Number(40.0),
        },
        Command::Create {
            id: 4,
            kind: kind_key("PropertyTransition"),
            parent: Some(ObjectRef::Id(3)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: property("PropertyTransition", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(WIDTH)),
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: property("PropertyTransition", "duration"),
            value: CommandValue::Number(1.0),
        },
    ];
    let machines: Vec<_> = match &p.playback {
        Playback::StateMachine(m) => vec![m.native_handle()],
        _ => Vec::new(),
    };
    root.apply_commands_with_machines(&machines, &commands)
        .expect("the batch applies");
    let css = root.command_object(3).expect("the new CSS record");
    let mut transitions = p.player.transitions.borrow_mut();
    assert_eq!(
        transitions.write(&css, WIDTH, crate::live_move::Driven::Number(140.0)),
        None,
        "added since the last presented frame: lands at once"
    );
    drop(transitions);
    CoreRegistry::set_double_handle(&css, i32::from(WIDTH), 140.0);
    p.step(FRAME);
    let mut transitions = p.player.transitions.borrow_mut();
    assert_eq!(
        transitions.write(&css, WIDTH, crate::live_move::Driven::Number(40.0)),
        Some(true),
        "drawn since: the record is found and the write eases"
    );
}

/// Rule 4.4 on a curve that starts slow: an ease-in-out opacity given a
/// new end half way, where it moves fastest, starts again from the value it
/// shows at rest: its first hundredth of a second follows the new run's own
/// curve from 0.5 to 0.8, not the old run's speed.
#[test]
fn a_cubic_given_a_new_end_mid_run_starts_at_rest() {
    let mut p = Played::new(Anim::None);
    p.written(FRAME, vec![number(CARD, OPACITY, 0.0)]);
    p.step(0.5);
    close(p.number(CARD, OPACITY), 0.5, "half way");
    assert_eq!(p.written(0.0, vec![number(CARD, OPACITY, 0.8)]), [Ok(true)]);
    close(p.number(CARD, OPACITY), 0.5, "from the value shown");
    p.step(0.01);
    close(
        p.number(CARD, OPACITY),
        0.5 + 0.3 * ease_in_out(0.01),
        "the new run's own start",
    );
}

/// A reset that only lands a transition is a change: the round lays out the
/// end it wrote. A width started and its CSS record reset in one round
/// answers that the reset changed something, shows the end, and leaves the
/// step dirty, so it is drawn.
#[test]
fn a_reset_that_lands_a_transition_is_a_change() {
    let mut p = Played::new(Anim::None);
    let reset: Write = Box::new(|scene| scene.reset(&SceneObject::root(CSS)));
    p.queued
        .borrow_mut()
        .extend(vec![number(CSS, WIDTH, 140.0), reset]);
    let out = p.step(FRAME);
    assert_eq!(p.answers.take(), [Ok(true), Ok(true)]);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "landed");
    assert!(out.dirty, "the landed end is drawn");
    assert!(!p.player.transitions.borrow().is_running());
}

/// A negative delay starts the easing that far in, and the write's own
/// round shows it (CSS Transitions 1, 3: the transition starts at the
/// write, part of the way along): the height from 40 to 100 over a second
/// with a delay of -0.5 shows 70 at once, and 85 a quarter second later.
#[test]
fn a_negative_delay_shows_its_first_value_at_once() {
    let mut p = Played::new(Anim::None);
    CoreRegistry::set_double_handle(
        &p.handle(11),
        i32::from(property("PropertyTransition", "delay")),
        -0.5,
    );
    p.queued.borrow_mut().push(number(CSS, HEIGHT, 100.0));
    let out = p.step(FRAME);
    assert_eq!(p.answers.take(), [Ok(true)]);
    close(p.number(CSS, HEIGHT), 70.0, "half way at once");
    assert!(out.dirty && !out.settled, "drawn, and still running");
    p.step(0.25);
    close(p.number(CSS, HEIGHT), 85.0, "three quarters");
}

/// Rule 4 applies only to a new end: a running width written its own end
/// again keeps running on the timing it started with, even after its
/// record's duration became 0, which would land a new write at once.
#[test]
fn a_write_of_the_running_end_keeps_its_timing() {
    let mut p = Played::new(Anim::None);
    p.written(FRAME, vec![number(CSS, WIDTH, 140.0)]);
    p.step(0.25);
    close(p.number(CSS, WIDTH), 65.0, "running");
    CoreRegistry::set_double_handle(
        &p.handle(8),
        i32::from(property("PropertyTransition", "duration")),
        0.0,
    );
    assert_eq!(p.written(0.0, vec![number(CSS, WIDTH, 140.0)]), [Ok(false)]);
    close(p.number(CSS, WIDTH), 65.0, "still running");
    p.step(0.25);
    close(p.number(CSS, WIDTH), 90.0, "on the timing it started with");
}

/// CSS Transitions 1, 3, rules 1 and 2: a transition that ran to its end
/// is remembered, so a write of that end again starts no transition, even
/// though an animation holding the property shows another value there.
/// The opacity eased to 0 under an ended animation that holds 0.25 lands;
/// written 0 again, nothing runs, and the animation's value still shows.
#[test]
fn a_completed_transition_is_not_started_again_under_a_holding_animation() {
    let mut p = Played::new(Anim::Holds);
    p.written(FRAME, vec![number(CARD, OPACITY, 0.0)]);
    p.step(0.5);
    p.step(0.6);
    assert!(!p.player.transitions.borrow().is_running(), "it landed");
    close(p.number(CARD, OPACITY), 0.25, "the animation holds it");
    for _ in 0..2 {
        p.written(FRAME, vec![number(CARD, OPACITY, 0.0)]);
        assert!(
            !p.player.transitions.borrow().is_running(),
            "the end it reached starts nothing"
        );
        p.step(FRAME);
        close(p.number(CARD, OPACITY), 0.25, "the animation still shows");
    }
}

/// A write of a running transition's own end keeps it running only while
/// the object still has a before-change style: once its box is hidden
/// (`display: none`), the write lands at once, as any write there does.
#[test]
fn a_write_of_the_running_end_on_a_hidden_box_lands() {
    let mut p = Played::new(Anim::None);
    p.written(FRAME, vec![number(CSS, WIDTH, 140.0)]);
    p.step(0.25);
    close(p.number(CSS, WIDTH), 65.0, "running");
    let display = property("LayoutCssStyle", "display");
    let hide: Write =
        Box::new(move |scene| scene.set_unsigned(&SceneObject::root(CSS), display, 3));
    assert_eq!(p.written(0.0, vec![hide]), [Ok(true)]);
    p.written(0.0, vec![number(CSS, WIDTH, 140.0)]);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "landed");
    assert!(!p.player.transitions.borrow().is_running());
}

/// CSS's cancel without a write: a running width whose box is hidden
/// (`display: none`) lands at its end at the next step, so it asks for no
/// more frames and does not resume easing when the box shows again.
#[test]
fn a_transition_on_a_box_hidden_while_it_runs_lands() {
    let mut p = Played::new(Anim::None);
    p.written(FRAME, vec![number(CSS, WIDTH, 140.0)]);
    p.step(0.25);
    close(p.number(CSS, WIDTH), 65.0, "running");
    let display = property("LayoutCssStyle", "display");
    let shown = CoreRegistry::get_uint_handle(&p.handle(CSS), i32::from(display)).unwrap();
    let hide: Write =
        Box::new(move |scene| scene.set_unsigned(&SceneObject::root(CSS), display, 3));
    p.written(0.0, vec![hide]);
    p.step(FRAME);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "landed");
    assert!(!p.player.transitions.borrow().is_running());
    let show: Write =
        Box::new(move |scene| scene.set_unsigned(&SceneObject::root(CSS), display, shown));
    p.written(0.0, vec![show]);
    p.step(0.25);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "shown at its end");
}

/// A box with no CSS record shown by its `LayoutComponentStyle`'s display
/// has no before-change style in that step: an opacity written in the same
/// round lands at once, as for a CSS record's `display`.
#[test]
fn a_box_its_layout_style_shows_lands_a_write_in_that_round() {
    let mut p = Played::new(Anim::None);
    let style = p.handle(14);
    let display = property("LayoutComponentStyle", "displayValue");
    let show: Write = Box::new(move |_| {
        CoreRegistry::set_uint_handle(&style, i32::from(display), 0);
        Ok(true)
    });
    p.written(FRAME, vec![show, number(13, OPACITY, 0.0)]);
    assert_eq!(p.number(13, OPACITY), 0.0, "landed");
    assert!(!p.player.transitions.borrow().is_running());
    // Shown and drawn, the box's next write eases.
    p.step(FRAME);
    assert_eq!(p.written(FRAME, vec![number(13, OPACITY, 1.0)]), [Ok(true)]);
    assert!(p.player.transitions.borrow().is_running(), "it eases now");
}

/// Rule 3: a running width whose record stops naming the property (its
/// `propertyKey` set to another key) lands at its end at the next step.
#[test]
fn a_transition_no_record_names_any_more_lands() {
    let mut p = Played::new(Anim::None);
    p.written(FRAME, vec![number(CSS, WIDTH, 140.0)]);
    p.step(0.25);
    close(p.number(CSS, WIDTH), 65.0, "running");
    CoreRegistry::set_uint_handle(
        &p.handle(8),
        i32::from(property("PropertyTransition", "propertyKey")),
        0,
    );
    p.step(FRAME);
    assert_eq!(p.number(CSS, WIDTH), 140.0, "landed");
    assert!(!p.player.transitions.borrow().is_running());
}

/// The rule: a plain driver call is its own style change, judged when it
/// is made under the record as it stands then. (A batch is one style
/// change that applies its record Sets before judging any value Set;
/// that half is UNIV-7695's.) So within one round, a record edit made
/// before a write governs it, and one made after does not: the width's
/// record set to a duration of 0 and then the width written lands at
/// once; the width written and then its record set to 0 eases over the
/// second it started with.
#[test]
fn a_driver_call_is_judged_when_made_in_either_order() {
    let duration = property("PropertyTransition", "duration");
    let zero = move || -> Write {
        Box::new(move |scene| scene.set_number(&SceneObject::root(8), duration, 0.0))
    };

    let mut record_first = Played::new(Anim::None);
    record_first.written(FRAME, vec![zero(), number(CSS, WIDTH, 140.0)]);
    assert_eq!(record_first.number(CSS, WIDTH), 140.0, "landed at once");
    assert!(!record_first.player.transitions.borrow().is_running());

    let mut value_first = Played::new(Anim::None);
    value_first.written(FRAME, vec![number(CSS, WIDTH, 140.0), zero()]);
    assert_eq!(value_first.number(CSS, WIDTH), 40.0, "starts where it was");
    assert!(value_first.player.transitions.borrow().is_running());
    value_first.step(0.5);
    close(
        value_first.number(CSS, WIDTH),
        90.0,
        "half way over the second it started with",
    );
}

/// Our layer (UNIV-7709): a driver's direct write of `pressable` is refused
/// as a property the record does not take, and leaves it as it was, since
/// a bound machine derives its press groups after a batch `Set` only
/// (docs/CSS_LAYOUT.md, 4.8). The record's `visibility`, a choice of the
/// same kind, is still written.
#[test]
fn a_driver_write_of_pressable_is_refused() {
    use crate::css_layout::keys::{PRESSABLE, VISIBILITY};
    let unsigned = |key: u16| -> Write {
        Box::new(move |scene| scene.set_unsigned(&SceneObject::root(CSS), key, 1))
    };
    let mut p = Played::new(Anim::None);
    let answers = p.written(FRAME, vec![unsigned(PRESSABLE), unsigned(VISIBILITY)]);
    assert_eq!(
        answers,
        [Err(SceneWriteError::UnknownProperty), Ok(true)],
        "pressable refused, visibility written"
    );
    assert_eq!(
        CoreRegistry::get_uint_handle(&p.handle(CSS), i32::from(PRESSABLE)),
        Some(0),
        "left as it was"
    );
}
