//! Our layer (UNIV-7709): presses without listeners. A box whose CSS record
//! says `pressable` takes presses with no listener object: a bound machine
//! reports a tap on it by its name when a press ends as a tap there, a
//! screen reader's tap on its semantic data as the same tap, and for a
//! pressable field a change with its whole text and a submit on Return
//! (animation/press_group.rs). None of the scenes here holds a listener.
//!
//! The oracle is the machine oracle's (`bound_before_equals_bound_after`):
//! a machine bound before a batch that sets, clears, creates, drops or
//! moves a pressable box equals one bound after it, by its hits, grid,
//! script and taps, and by what a tap at each point of a row of points has
//! the pressable boxes report.
use super::*;
use crate::css_layout::keys::{PRESSABLE, VISIBILITY};
use crate::mechanical_port::source::{
    input::focusable::{Key, KeyModifiers},
    layout_component::layout_css_mode_tests::pressable_field_in_a_scroll_view,
    semantic::semantic_data::SemanticData,
};

const ROW: u32 = 3;
const A: u32 = 6;
const A_RECORD: u32 = 8;
const B: u32 = 11;
const B_RECORD: u32 = 13;
const C: u32 = 16;
const SEMANTIC_DATA: usize = 21;
const INNER: u32 = 22;

/// A set of `record`'s `pressable`.
fn pressable(record: ObjectRef, on: bool) -> Command {
    Command::Set {
        object: record,
        property: PRESSABLE,
        value: CommandValue::Unsigned(u32::from(on)),
    }
}

/// `bytes`, a file with no state machine, loaded, framed once and bound
/// to a machine with no listeners (`bind`).
fn bound(bytes: &[u8]) -> (Live, RuntimeStateMachineInstanceHandle) {
    let live = Live::load(bytes).expect("the scene loads");
    live.frame(0.0);
    let machine = bind(&live);
    run_frames(&live, &machine);
    (live, machine)
}

/// A tap at (`x`, `y`): what the pressable elements took. A tap reports no
/// event, as there is no listener.
fn tapped(machine: &RuntimeStateMachineInstanceHandle, x: f32, y: f32) -> Vec<String> {
    assert_eq!(tap(machine, x, y), Vec::<String>::new(), "no event");
    presses(machine)
}

fn tap_of(object: ObjectRef) -> String {
    format!("{object:?} Tap None")
}

/// Points along the row's top and middle, 20 apart: every box of
/// `pressable_row` and the boxes a batch adds to it.
fn row_points() -> Vec<(f32, f32)> {
    [10.0, 30.0]
        .into_iter()
        .flat_map(|y| (0..9).map(move |column| (10.0 + 20.0 * column as f32, y)))
        .collect()
}

/// What a tap at each of `row_points` reported.
fn row_taps(live: &Live, machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    row_points()
        .into_iter()
        .map(|(x, y)| {
            let taken = tapped(machine, x, y);
            run_frames(live, machine);
            format!("{x},{y}: {taken:?}")
        })
        .collect()
}

/// A tap on a pressable box, in an artboard with no listener and no state
/// machine of its own, reports that box by its table slot, once; a tap
/// elsewhere, a press lifted off the box, and a secondary button's tap
/// report nothing.
#[test]
fn a_tap_on_a_pressable_with_no_listener_anywhere_reports_it() {
    let (_live, machine) = bound(&fixtures::pressable_row(false));
    assert_eq!(tapped(&machine, 60.0, 20.0), [tap_of(ObjectRef::Loaded(B))]);
    assert_eq!(tapped(&machine, 20.0, 20.0), Vec::<String>::new(), "a");
    assert_eq!(tapped(&machine, 100.0, 20.0), Vec::<String>::new(), "c");
    press(&machine, 60.0, 20.0, 1);
    assert_eq!(lift(&machine, 100.0, 20.0, 1), Vec::<String>::new());
    assert_eq!(presses(&machine), Vec::<String>::new(), "lifted off b");
    machine.with_instance_mut(|machine| {
        assert!(machine.listens_to_button_at(Vec2D::new(60.0, 20.0), PointerButton::Primary));
        assert!(!machine.listens_to_button_at(Vec2D::new(60.0, 20.0), PointerButton::Secondary));
        assert!(!machine.listens_to_button_at(Vec2D::new(20.0, 20.0), PointerButton::Primary));
        let at = Vec2D::new(60.0, 20.0);
        machine.pointer_down(at, 2, PointerButton::Secondary);
        machine.pointer_up(at, 2, PointerButton::Secondary);
    });
    assert_eq!(presses(&machine), Vec::<String>::new(), "a secondary tap");
}

/// A pressable box nested in another bubbles as a listener's press does
/// (docs/CSS_LAYOUT.md, 4.5): a tap on the inner box reports it and then
/// the box it is in, deepest first; a tap on the outer box beside it
/// reports the outer box alone.
#[test]
fn nested_pressables_bubble_deepest_first() {
    let (_live, machine) = bound(&fixtures::pressable_row(true));
    assert_eq!(
        tapped(&machine, 50.0, 10.0),
        [
            tap_of(ObjectRef::Loaded(INNER)),
            tap_of(ObjectRef::Loaded(B))
        ]
    );
    assert_eq!(tapped(&machine, 70.0, 30.0), [tap_of(ObjectRef::Loaded(B))]);
}

/// A screen reader's tap on a pressable box's semantic data is the box's
/// tap: it reports what a finger's tap there reports.
#[test]
fn a_semantic_tap_on_a_pressable_equals_a_pointer_tap() {
    let (live, machine) = bound(&fixtures::pressable_row(false));
    let pointer = tapped(&machine, 60.0, 20.0);
    assert_eq!(pointer, [tap_of(ObjectRef::Loaded(B))]);
    live.loaded(SEMANTIC_DATA)
        .with_downcast::<SemanticData, _>(SemanticData::fire_semantic_tap)
        .expect("the semantic data");
    assert_eq!(presses(&machine), pointer);
}

/// A pressable box at `visibility: hidden` takes no press, as it is not hit
/// (css_layout/visibility.rs); shown again, it does.
#[test]
fn a_hidden_pressable_takes_no_press() {
    let (live, machine) = bound(&fixtures::pressable_row(false));
    let visibility = |hidden: bool| Command::Set {
        object: ObjectRef::Loaded(B_RECORD),
        property: VISIBILITY,
        value: CommandValue::Unsigned(u32::from(hidden)),
    };
    live.apply(&[visibility(true)]).expect("b hidden");
    run_frames(&live, &machine);
    assert_eq!(tapped(&machine, 60.0, 20.0), Vec::<String>::new());
    live.apply(&[visibility(false)]).expect("b shown");
    run_frames(&live, &machine);
    assert_eq!(tapped(&machine, 60.0, 20.0), [tap_of(ObjectRef::Loaded(B))]);
}

/// Bind then edit equals edit then bind for batches that make a box
/// pressable, clear it, create a pressable box, and drop and move pressable
/// boxes, nested and not: by the machine oracle's view, and by what a tap at
/// each of `row_points` reports.
#[test]
fn a_machine_bound_before_a_batch_on_pressables_equals_one_bound_after_it() {
    let bytes = fixtures::pressable_row(true);
    let load = || Live::load(&bytes).ok_or_else(|| Unwritable::Other("does not load".into()));
    let mut created = box_commands(9000, ObjectRef::Loaded(ROW), None, fixtures::YELLOW);
    created.push(pressable(ObjectRef::Id(9002), true));
    let batches: Vec<(&str, Vec<Command>)> = vec![
        (
            "a made pressable",
            vec![pressable(ObjectRef::Loaded(A_RECORD), true)],
        ),
        (
            "b cleared",
            vec![pressable(ObjectRef::Loaded(B_RECORD), false)],
        ),
        ("a pressable box created", created),
        (
            "b dropped",
            vec![Command::Drop {
                element: ObjectRef::Loaded(B),
                exit: None,
            }],
        ),
        (
            "inner dropped",
            vec![Command::Drop {
                element: ObjectRef::Loaded(INNER),
                exit: None,
            }],
        ),
        (
            "b moved after c",
            vec![move_to(
                ObjectRef::Loaded(B),
                ObjectRef::Loaded(ROW),
                Some(ObjectRef::Loaded(C)),
            )],
        ),
        (
            "inner moved out of b",
            vec![move_to(
                ObjectRef::Loaded(INNER),
                ObjectRef::Loaded(ROW),
                None,
            )],
        ),
        (
            "a moved into b",
            vec![move_to(ObjectRef::Loaded(A), ObjectRef::Loaded(B), None)],
        ),
    ];
    for (label, batch) in batches {
        let early = load().expect("loads");
        early.frame(0.0);
        let bound = bind(&early);
        run_frames(&early, &bound);
        early
            .apply(&batch)
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        let late = load().expect("loads");
        for _ in 0..3 {
            late.frame(0.0);
        }
        late.apply(&batch)
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        let fresh = bind(&late);
        run_frames(&early, &bound);
        run_frames(&late, &fresh);
        let expected = row_taps(&late, &fresh);
        assert_eq!(row_taps(&early, &bound), expected, "{label}");
        let expected = View::of(&late, &fresh);
        assert_eq!(
            View::of(&early, &bound).difference(&expected),
            None,
            "{label}"
        );
    }
}

/// The text input named "Field" in `live`, by its table slot.
fn field_of(live: &Live) -> ObjectRef {
    let slot = live
        .table()
        .iter()
        .position(|object| {
            object.as_ref().is_some_and(|object| {
                object
                    .with(|object| {
                        object.as_text_input().is_some()
                            && object
                                .as_component()
                                .is_some_and(|component| component.base.name() == "Field")
                    })
                    .unwrap_or(false)
            })
        })
        .expect("the field");
    ObjectRef::Loaded(slot as u32)
}

fn key(machine: &RuntimeStateMachineInstanceHandle, key: Key) {
    machine.key_input(key, KeyModifiers::NONE, true, false);
    machine.key_input(key, KeyModifiers::NONE, false, false);
}

/// A pressable single-line field: a tap on it is its tap and focuses it;
/// each edit reports a change with its whole text, a key that edits
/// nothing reports nothing, and Return reports a submit with the text.
#[test]
fn a_pressable_field_reports_its_change_and_submit() {
    let (live, machine) = bound(&pressable_field_in_a_scroll_view());
    let field = field_of(&live);
    assert_eq!(tapped(&machine, 90.0, 20.0), [tap_of(field)]);
    let with_text = |kind: &str, text: &str| format!("{field:?} {kind} Some({text:?})");
    machine.text_input("!");
    assert_eq!(presses(&machine), [with_text("Change", "hi!")]);
    key(&machine, Key::LEFT);
    assert_eq!(presses(&machine), Vec::<String>::new(), "a caret move");
    key(&machine, Key::BACKSPACE);
    assert_eq!(presses(&machine), [with_text("Change", "h!")]);
    key(&machine, Key::ENTER);
    assert_eq!(presses(&machine), [with_text("Submit", "h!")]);
}

/// A programmatic write of a pressable field's text reports no change, and
/// later user input compares against what the write left: typing the
/// pre-clear text again reports a change, a non-editing key or key-up reports
/// nothing, and an edit that keeps the same length reports a change.
#[test]
fn a_programmatic_write_of_a_pressable_field_reports_no_change_and_resets_the_baseline() {
    use crate::mechanical_port::source::generated::text::text_input_base::TextInputBase;
    let (live, machine) = bound(&pressable_field_in_a_scroll_view());
    let field = field_of(&live);
    let with_text = |kind: &str, text: &str| format!("{field:?} {kind} Some({text:?})");
    let clear = || {
        live.apply(&[Command::Set {
            object: field,
            property: TextInputBase::TEXT_PROPERTY_KEY,
            value: CommandValue::Text(String::new()),
        }])
        .expect("clearing field text applies");
        run_frames(&live, &machine);
    };

    assert_eq!(tapped(&machine, 90.0, 20.0), [tap_of(field)]);
    key(&machine, Key::BACKSPACE);
    key(&machine, Key::BACKSPACE);
    let _ = presses(&machine);

    machine.text_input("1");
    assert_eq!(presses(&machine), [with_text("Change", "1")]);
    key(&machine, Key::ENTER);
    assert_eq!(presses(&machine), [with_text("Submit", "1")]);

    // Cycle 1: clear programmatically, then type "1" again.
    clear();
    assert_eq!(
        presses(&machine),
        Vec::<String>::new(),
        "programmatic clear"
    );
    machine.text_input("1");
    assert_eq!(
        presses(&machine),
        [with_text("Change", "1")],
        "typing the pre-clear text again must report Change"
    );
    key(&machine, Key::ENTER);
    assert_eq!(presses(&machine), [with_text("Submit", "1")]);

    // Cycle 2: clear programmatically, then press a non-editing key (down + up).
    clear();
    assert_eq!(presses(&machine), Vec::<String>::new(), "second clear");
    key(&machine, Key::LEFT);
    assert_eq!(
        presses(&machine),
        Vec::<String>::new(),
        "non-editing key after clear must report nothing"
    );

    // Cycle 3: same-length user edit ("1" -> "2" by selecting all on focus_next).
    machine.text_input("1");
    assert_eq!(presses(&machine), [with_text("Change", "1")]);
    machine.with_instance_mut(|machine| {
        machine.clear_focus();
        assert!(machine.focus_next());
    });
    machine.text_input("2");
    assert_eq!(
        presses(&machine),
        [with_text("Change", "2")],
        "same-length user edit must report Change"
    );
}

/// A press on a pressable field that moves less than the scroll around it
/// needs is still a tap. One that the scroll takes is no tap: the scroll
/// lists its pointer, and its release reports nothing.
#[test]
fn a_press_a_scroll_takes_reports_no_tap() {
    let (live, machine) = bound(&pressable_field_in_a_scroll_view());
    let field = field_of(&live);
    let drag = |path: &[f32]| {
        machine.with_instance_mut(|machine| {
            machine.pointer_down(Vec2D::new(90.0, 35.0), 4, PointerButton::Primary);
            for (step, y) in path.iter().enumerate() {
                machine.pointer_move(Vec2D::new(90.0, *y), (step + 1) as f32 / 60.0, 4);
            }
            let end = path.last().copied().unwrap_or(35.0);
            machine.pointer_up(Vec2D::new(90.0, end), 4, PointerButton::Primary);
        });
        let taken = machine.with_instance_mut(|machine| machine.take_scroll_taken());
        (taken, presses(&machine))
    };
    assert_eq!(
        drag(&[32.0]),
        (Vec::new(), vec![tap_of(field)]),
        "a tap that moves 3 points"
    );
    machine.with_instance_mut(|machine| machine.clear_focus());
    run_frames(&live, &machine);
    assert_eq!(drag(&[25.0, 15.0, 5.0]), (vec![4], Vec::new()), "a drag");
}

/// The timing row of the press groups' change (report only, no bound): a
/// page of 20,000 objects (4,000 boxes of five objects each), with no
/// pressable box and with 2,000. For each: binding a machine and its first
/// advance (the derive), a batch that sets one record (the artboard's
/// rebuild and the machine following it), and a tap on the first box.
#[test]
#[cfg_attr(not(nuxie_oracle_tests), ignore = "timing: report only")]
fn timing_of_a_page_of_twenty_thousand_objects() {
    use std::time::{Duration, Instant};
    const BOXES: usize = 4_000;
    let best = |run: &mut dyn FnMut() -> Duration| (0..5).map(|_| run()).min().unwrap_or_default();
    for every in [None, Some(2)] {
        let bytes = fixtures::box_grid(BOXES, every);
        let derive = best(&mut || {
            let live = Live::load(&bytes).expect("the grid loads");
            live.frame(0.0);
            let start = Instant::now();
            let machine = bind(&live);
            machine.with_instance_mut(|machine| machine.advance_seconds(0.0));
            start.elapsed()
        });
        let live = Live::load(&bytes).expect("the grid loads");
        live.frame(0.0);
        let machine = bind(&live);
        run_frames(&live, &machine);
        let mut on = false;
        let follow = best(&mut || {
            on = !on;
            let start = Instant::now();
            live.apply(&[pressable(ObjectRef::Loaded(8), on)])
                .expect("the set applies");
            start.elapsed()
        });
        run_frames(&live, &machine);
        let tap_time = best(&mut || {
            let start = Instant::now();
            tap(&machine, 5.0, 5.0);
            let elapsed = start.elapsed();
            presses(&machine);
            elapsed
        });
        let objects = live.table().len();
        eprintln!(
            "[presses timing] objects {objects}, pressable boxes {}: bind and first advance {derive:?}, \
             a set batch followed {follow:?}, a tap {tap_time:?}",
            every.map_or(0, |every| BOXES.div_ceil(every))
        );
    }
}

// ---- Pressable text runs (UNIV-8235) ----
//
// A text run whose own `pressable` is set takes presses as a pressable box
// does, and its press report and tap name the run, not the box its text is
// in. A run without it is hit through as before.

/// The box `fixtures::text_run` holds, and its record.
const WORDS: u32 = 6;
const WORDS_RECORD: u32 = 8;
/// The run `fixtures::text_run` holds.
const FILE_RUN: u32 = 15;
/// On the "H" of the run's "Hi", in a box at the row's start.
const ON_GLYPH: (f32, f32) = (8.0, 10.0);
/// In the box the text is in, below its line.
const BELOW_TEXT: (f32, f32) = (30.0, 35.0);

/// A set of `run`'s `pressable`.
fn run_pressable(run: ObjectRef, on: bool) -> Command {
    Command::Set {
        object: run,
        property: super::super::key("TextValueRun", "pressable"),
        value: CommandValue::Bool(on),
    }
}

/// The commands for a 40 by 40 box (`id`, as `box_commands` makes it, its
/// record `id + 2`) at the start of the row of `fixtures::named_assets`,
/// holding a text (`id + 5`) that reads "Hi" in the font "face" (style
/// `id + 6`, fill `id + 7`, color `id + 8`) by one run (`id + 9`), whose
/// `pressable` is set to `run` when given.
fn text_box_commands(id: CommandId, run: Option<bool>) -> Vec<Command> {
    let create = |child: CommandId, kind_name: &str, parent: CommandId, after| Command::Create {
        id: child,
        kind: kind(kind_name),
        parent: Some(ObjectRef::Id(parent)),
        after,
    };
    let set = |object: CommandId, owner: &str, name: &str, value| Command::Set {
        object: ObjectRef::Id(object),
        property: super::super::key(owner, name),
        value,
    };
    let mut commands = box_commands(id, ObjectRef::Loaded(3), None, fixtures::BLUE);
    commands.extend([
        create(id + 5, "Text", id, Some(ObjectRef::Id(id + 3))),
        create(id + 6, "TextStylePaint", id + 5, None),
        set(
            id + 6,
            "TextStylePaint",
            "fontAssetId",
            CommandValue::Asset("face".to_owned()),
        ),
        set(
            id + 6,
            "TextStylePaint",
            "fontSize",
            CommandValue::Number(16.0),
        ),
        create(id + 7, "Fill", id + 6, None),
        create(id + 8, "SolidColor", id + 7, None),
        set(
            id + 8,
            "SolidColor",
            "colorValue",
            CommandValue::Color(0xff33_6699),
        ),
        create(id + 9, "TextValueRun", id + 5, Some(ObjectRef::Id(id + 6))),
        set(
            id + 9,
            "TextValueRun",
            "styleId",
            CommandValue::Id(ObjectRef::Id(id + 6)),
        ),
        set(
            id + 9,
            "TextValueRun",
            "text",
            CommandValue::Text("Hi".into()),
        ),
    ]);
    if let Some(on) = run {
        commands.push(run_pressable(ObjectRef::Id(id + 9), on));
    }
    commands
}

/// `fixtures::named_assets(false)` with `commands` applied, framed and
/// bound to a machine with no listeners (`bind`).
fn built(commands: &[Command]) -> (Live, RuntimeStateMachineInstanceHandle) {
    let live = Live::load(&fixtures::named_assets(false)).expect("the scene loads");
    live.apply(commands).expect("the batch applies");
    live.frame(0.0);
    let machine = bind(&live);
    run_frames(&live, &machine);
    (live, machine)
}

/// Whether `element`'s pressed look is held.
fn look_held(element: &CoreHandle) -> bool {
    element
        .with(|object| {
            object
                .as_layout_component()
                .expect("a box")
                .layout_data
                .press_look
                .held
        })
        .expect("a live box")
}

/// (1) A run made by command with `pressable` set takes a press with no
/// listener anywhere: the tap and the press report name the run, not the
/// box its text is in, which is not pressable and so reports nothing for a
/// tap beside the text. The machine listens on the glyphs only.
#[test]
fn a_run_made_pressable_by_command_reports_its_own_tap() {
    let (_live, machine) = built(&text_box_commands(100, Some(true)));
    let (x, y) = ON_GLYPH;
    assert_eq!(tapped(&machine, x, y), [tap_of(ObjectRef::Id(109))]);
    let (x, y) = BELOW_TEXT;
    assert_eq!(tapped(&machine, x, y), Vec::<String>::new(), "beside it");
    machine.with_instance_mut(|machine| {
        let (x, y) = ON_GLYPH;
        assert!(machine.listens_to_button_at(Vec2D::new(x, y), PointerButton::Primary));
        let (x, y) = BELOW_TEXT;
        assert!(!machine.listens_to_button_at(Vec2D::new(x, y), PointerButton::Primary));
    });
}

/// A run a file marks `pressable` is pressable in the instance made from
/// the file, as one a batch marks is.
#[test]
fn a_run_a_file_marks_pressable_reports_its_own_tap() {
    let (_live, machine) = bound(&fixtures::text_run(true));
    let (x, y) = ON_GLYPH;
    assert_eq!(
        tapped(&machine, x, y),
        [tap_of(ObjectRef::Loaded(FILE_RUN))]
    );
}

/// (2) A run without `pressable` is not pressable: in a box that is not
/// pressable a tap on its glyphs reports nothing, and in a pressable box
/// the box takes the tap, on the glyphs and beside them, as before.
#[test]
fn a_run_without_pressable_leaves_the_press_to_its_box() {
    let (_live, machine) = built(&text_box_commands(100, None));
    let (x, y) = ON_GLYPH;
    assert_eq!(tapped(&machine, x, y), Vec::<String>::new());

    let mut commands = text_box_commands(100, Some(false));
    commands.push(pressable(ObjectRef::Id(102), true));
    let (_live, machine) = built(&commands);
    for (x, y) in [ON_GLYPH, BELOW_TEXT] {
        assert_eq!(tapped(&machine, x, y), [tap_of(ObjectRef::Id(100))]);
    }
}

/// (3) A pressable run in a pressable box: the run is the innermost
/// pressable, so it takes the press and the pressed look, and its tap is
/// reported first, then the box's, as a pressable box nested in another
/// bubbles (`nested_pressables_bubble_deepest_first`). Beside the text the
/// box takes the press and the look alone.
#[test]
fn a_pressable_run_in_a_pressable_box_takes_the_press_first() {
    let mut commands = text_box_commands(100, Some(true));
    commands.push(pressable(ObjectRef::Id(102), true));
    let (live, machine) = built(&commands);
    let words = live.object(100);
    let (x, y) = ON_GLYPH;
    press(&machine, x, y, 1);
    assert!(!look_held(&words), "the run took the look");
    assert_eq!(lift(&machine, x, y, 1), Vec::<String>::new());
    assert_eq!(
        presses(&machine),
        [tap_of(ObjectRef::Id(109)), tap_of(ObjectRef::Id(100))]
    );
    run_frames(&live, &machine);
    let (x, y) = BELOW_TEXT;
    press(&machine, x, y, 1);
    assert!(look_held(&words), "the box took the look");
    lift(&machine, x, y, 1);
    assert_eq!(presses(&machine), [tap_of(ObjectRef::Id(100))]);
}

/// (4) A `Set` of `pressable` on a run that exists turns it on and off. It
/// is of the `Tree` class (`SET_CLASSES`): only a bound machine's derived
/// press groups read it, so the batch rebuilds and every bound machine
/// derives its tree part again. A machine bound before the set equals one
/// bound after it.
#[test]
fn a_set_of_pressable_on_an_existing_run_turns_it_on_and_off() {
    let (live, machine) = bound(&fixtures::text_run(false));
    let (x, y) = ON_GLYPH;
    assert_eq!(tapped(&machine, x, y), Vec::<String>::new(), "not yet");
    let receipt = live
        .apply(&[run_pressable(ObjectRef::Loaded(FILE_RUN), true)])
        .expect("the set applies");
    assert!(receipt.rebuilt, "a Tree set rebuilds");
    run_frames(&live, &machine);
    assert_eq!(
        tapped(&machine, x, y),
        [tap_of(ObjectRef::Loaded(FILE_RUN))]
    );

    let late = Live::load(&fixtures::text_run(false)).expect("the scene loads");
    late.frame(0.0);
    late.apply(&[run_pressable(ObjectRef::Loaded(FILE_RUN), true)])
        .expect("the set applies");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    run_frames(&live, &machine);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&live, &machine).difference(&expected), None);

    live.apply(&[run_pressable(ObjectRef::Loaded(FILE_RUN), false)])
        .expect("the set applies");
    run_frames(&live, &machine);
    assert_eq!(tapped(&machine, x, y), Vec::<String>::new(), "off again");
}

/// (5) The same run from a file, heard by a listener (the file route), is
/// as before: the listener's event fires on a tap on the glyphs, and no
/// press is reported, as nothing is pressable; with the box's record
/// pressable, the box's tap is reported beside the event.
#[test]
fn a_file_run_with_a_listener_is_as_before() {
    use V::*;
    let mut b = fixtures::text_run(false);
    obj(&mut b, "Event", &[("name", S("run")), ("parentId", U(0))]); // 16
    obj(&mut b, "StateMachine", &[("name", S("text_sm"))]);
    obj(
        &mut b,
        "StateMachineListener",
        &[("targetId", U(u64::from(FILE_RUN)))],
    );
    obj(
        &mut b,
        "ListenerInputType",
        &[("listenerTypeValue", U(ListenerType::Click as u64))],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(16))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    let (live, machine) = bound(&b);
    let (x, y) = ON_GLYPH;
    assert_eq!(tap(&machine, x, y), ["run"]);
    assert_eq!(presses(&machine), Vec::<String>::new());
    let (bx, by) = BELOW_TEXT;
    assert_eq!(tap(&machine, bx, by), Vec::<String>::new());

    live.apply(&[pressable(ObjectRef::Loaded(WORDS_RECORD), true)])
        .expect("the box made pressable");
    run_frames(&live, &machine);
    assert_eq!(tap(&machine, x, y), ["run"]);
    assert_eq!(presses(&machine), [tap_of(ObjectRef::Loaded(WORDS))]);
}

/// A pressable text run outside any CSS box still listens to the primary
/// button (UNIV-8260), while ignoring secondary clicks and leaving
/// non-pressable runs unresponsive.
#[test]
fn a_pressable_run_outside_css_listens_to_primary_button() {
    use crate::live_move_fixture::paint_header;
    use V::*;
    let font: &[u8] = include_bytes!("../../../../../fixtures/fonts/roboto-input.ttf");
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "FontAsset",
        &[("name", S("face")), ("assetId", U(0))],
    );
    obj(&mut b, "FileAssetContents", &[("bytes", Bytes(font))]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("non_css")),
            ("width", F(300.0)),
            ("height", F(100.0)),
        ],
    ); // 0
    obj(&mut b, "Text", &[("parentId", U(0))]); // 1
    obj(
        &mut b,
        "TextStylePaint",
        &[
            ("parentId", U(1)),
            ("fontAssetId", U(0)),
            ("fontSize", F(16.0)),
        ],
    ); // 2
    obj(&mut b, "Fill", &[("parentId", U(2))]); // 3
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(3)), ("colorValue", Color(0xff33_6699))],
    ); // 4
    obj(
        &mut b,
        "TextValueRun",
        &[
            ("parentId", U(1)),
            ("styleId", U(2)),
            ("text", S("Hi ")),
            ("pressable", B(true)),
        ],
    ); // 5
    obj(
        &mut b,
        "TextValueRun",
        &[("parentId", U(1)), ("styleId", U(2)), ("text", S("there"))],
    ); // 6

    let (_live, machine) = bound(&b);
    let on_pressable = Vec2D::new(8.0, 10.0);
    let on_plain = Vec2D::new(35.0, 10.0);
    assert_eq!(
        tapped(&machine, on_pressable.x, on_pressable.y),
        [tap_of(ObjectRef::Loaded(5))]
    );
    assert_eq!(
        tapped(&machine, on_plain.x, on_plain.y),
        Vec::<String>::new(),
        "non-pressable run reports nothing"
    );
    machine.with_instance_mut(|machine| {
        assert!(
            machine.listens_to_button_at(on_pressable, PointerButton::Primary),
            "non-CSS pressable run must listen to primary button"
        );
        assert!(
            !machine.listens_to_button_at(on_pressable, PointerButton::Secondary),
            "pressable run ignores secondary button"
        );
        assert!(
            !machine.listens_to_button_at(on_plain, PointerButton::Primary),
            "non-pressable run must not listen to primary button"
        );
    });
}

/// A pressable run inside a pressable `Text` (whose `LayoutCssStyle` precedes
/// the run in object-table order) claims the press and reports its tap before
/// the enclosing `Text` (UNIV-8260), matching nested pressable CSS boxes.
#[test]
fn a_pressable_run_inside_a_pressable_text_takes_the_press_first() {
    use V::*;
    let mut b = fixtures::named_assets(false);
    // Objects 0..=5 are Artboard, its styles, and the flex row (3..=5).
    let words = 6u32;
    let words_record = 8u32;
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("words")),
            ("parentId", U(3)),
            ("styleId", U(7)),
            ("width", F(120.0)),
            ("height", F(40.0)),
        ],
    ); // 6
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(6))]); // 7
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(6)),
            ("widthKind", U(1)),
            ("width", F(120.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 8
    obj(&mut b, "Fill", &[("parentId", U(6))]); // 9
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(9)), ("colorValue", Color(fixtures::BLUE))],
    ); // 10
    let text = 11u32;
    obj(&mut b, "Text", &[("parentId", U(u64::from(words)))]); // 11
    // Text's pressable CSS record appears before its child runs in table order.
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(u64::from(text))), ("pressable", U(1))],
    ); // 12
    obj(
        &mut b,
        "TextStylePaint",
        &[
            ("parentId", U(u64::from(text))),
            ("fontAssetId", U(2)),
            ("fontSize", F(16.0)),
        ],
    ); // 13
    obj(&mut b, "Fill", &[("parentId", U(13))]); // 14
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(14)), ("colorValue", Color(0xff33_6699))],
    ); // 15
    let pressable_run = 16u32;
    obj(
        &mut b,
        "TextValueRun",
        &[
            ("parentId", U(u64::from(text))),
            ("styleId", U(13)),
            ("text", S("Hi ")),
            ("pressable", B(true)),
        ],
    ); // 16
    obj(
        &mut b,
        "TextValueRun",
        &[
            ("parentId", U(u64::from(text))),
            ("styleId", U(13)),
            ("text", S("there")),
        ],
    ); // 17

    let (live, machine) = bound(&b);
    let (rx, ry) = ON_GLYPH;
    let (px, py) = (35.0, 10.0);
    assert_eq!(
        tapped(&machine, rx, ry),
        [
            tap_of(ObjectRef::Loaded(pressable_run)),
            tap_of(ObjectRef::Loaded(text)),
        ],
        "child run must report before parent Text"
    );
    assert_eq!(
        tapped(&machine, px, py),
        [tap_of(ObjectRef::Loaded(text))],
        "non-pressable sibling run reports only parent Text"
    );

    // With the enclosing box pressable too, bubbling goes run -> Text -> box.
    live.apply(&[pressable(ObjectRef::Loaded(words_record), true)])
        .expect("words made pressable");
    run_frames(&live, &machine);
    let words_handle = live.loaded(words as usize);
    press(&machine, rx, ry, 1);
    assert!(!look_held(&words_handle), "run claimed the press look");
    assert_eq!(lift(&machine, rx, ry, 1), Vec::<String>::new());
    assert_eq!(
        presses(&machine),
        [
            tap_of(ObjectRef::Loaded(pressable_run)),
            tap_of(ObjectRef::Loaded(text)),
            tap_of(ObjectRef::Loaded(words)),
        ]
    );
    run_frames(&live, &machine);
    let (bx, by) = BELOW_TEXT;
    press(&machine, bx, by, 1);
    assert!(look_held(&words_handle), "box takes the look beside text");
    lift(&machine, bx, by, 1);
    assert_eq!(presses(&machine), [tap_of(ObjectRef::Loaded(words))]);

    // Dragging from the pressable run to the sibling run of the same Text
    // drops the run's tap while keeping Text and box's taps.
    run_frames(&live, &machine);
    press(&machine, rx, ry, 2);
    lift(&machine, px, py, 2);
    assert_eq!(
        presses(&machine),
        [
            tap_of(ObjectRef::Loaded(text)),
            tap_of(ObjectRef::Loaded(words)),
        ]
    );

    // Making the second run pressable too covers the opposite hit_components
    // order: tapping the second run still reports it before parent Text.
    let second_run = 17u32;
    live.apply(&[run_pressable(ObjectRef::Loaded(second_run), true)])
        .expect("second run made pressable");
    run_frames(&live, &machine);
    assert_eq!(
        tapped(&machine, px, py),
        [
            tap_of(ObjectRef::Loaded(second_run)),
            tap_of(ObjectRef::Loaded(text)),
            tap_of(ObjectRef::Loaded(words)),
        ]
    );
}

#[path = "artboard_commands_router_tests.rs"]
mod router_tests;
