//! Stage 2 (UNIV-7709): a state machine instance bound to an instance
//! follows the batches of commands that edit its tree. After each batch that
//! needs it, every bound machine derives its tree part again, keeping its
//! groups by source (`StateMachineInstance::follow_batch`).
//!
//! The oracle: a machine bound before a batch equals a machine bound right
//! after it, on the same tree. The two are compared by their hits as tree
//! places in order; by what a grid of points hits, listens to, is covered by
//! and scrolls; by what each listener group learned of the tree (its mark of
//! CSS content); and by what a script of pointers does: the events it
//! reports, the presses a scroll took, the scroll offsets and the focus;
//! and by what a tap at each point of a grid has its pressable elements
//! report (UNIV-7709, presses without listeners).
use super::*;
use crate::live_move_fixture::{V, obj};
use crate::mechanical_port::source::{
    animation::{
        state_machine::StateMachine,
        state_machine_instance::{RuntimeStateMachineInstanceHandle, StateMachineInstance},
    },
    constraints::scrolling::scroll_constraint::ScrollConstraint,
    drawable::RuntimeDrawableOccurrence,
    drawable_flag::DrawableFlag,
    generated::{core_registry::CoreRegistry, layout_component_base::LayoutComponentBase},
    listener_type::ListenerType,
    math::vec2d::Vec2D,
    pointer_button::PointerButton,
    scroll_event::{ScrollEvent, ScrollPhase},
    text::text_input::TextInput,
};
use std::collections::BTreeMap;

const FRAME: f32 = 1.0 / 60.0;

// ---- A bound machine and what is compared ----

/// A machine bound to `live`: the file's first state machine, or a machine
/// with no listeners and no layers where the file has none.
pub(super) fn bind(live: &Live) -> RuntimeStateMachineInstanceHandle {
    live.instance.state_machine_at(0).unwrap_or_else(|| {
        let definition = live
            .root
            .insert_sibling(StateMachine::default())
            .expect("the artboard's arena");
        StateMachineInstance::new(definition, live.instance.downgrade())
    })
}

/// Two frames, each advancing the machine and then the artboard.
pub(super) fn run_frames(live: &Live, machine: &RuntimeStateMachineInstanceHandle) {
    for _ in 0..2 {
        step(live, machine);
    }
}

/// One frame: the machine advances, then the artboard.
fn step(live: &Live, machine: &RuntimeStateMachineInstanceHandle) {
    machine.with_instance_mut(|machine| machine.advance_seconds(0.0));
    live.frame(0.0);
}

/// Each object's tree place, as `tree_paths` gives it.
fn places(live: &Live) -> HashMap<CoreHandle, String> {
    tree_paths(&live.root).1.into_iter().collect()
}

fn place(places: &HashMap<CoreHandle, String>, occurrence: &RuntimeDrawableOccurrence) -> String {
    let of = |handle: &CoreHandle| {
        places
            .get(handle)
            .cloned()
            .unwrap_or_else(|| format!("outside the tree ({})", kind_name(handle)))
    };
    match occurrence {
        RuntimeDrawableOccurrence::Authored(handle) => of(handle),
        RuntimeDrawableOccurrence::RuntimeProxy(proxy) => match proxy.borrow().hittable_component()
        {
            Some(owner) => format!("proxy of {}", of(&owner)),
            None => "proxy of nothing".to_owned(),
        },
    }
}

/// The machine's hits in order, each as its kind and its tree place.
fn hits(live: &Live, machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    let places = places(live);
    machine.with_instance(|machine| {
        (0..machine.hit_components_count())
            .map(|index| {
                let hit = machine.hit_component(index).expect("a hit");
                let kind = if hit.as_hit_drawable().is_some() {
                    "drawable"
                } else {
                    "other"
                };
                format!("{kind} {}", place(&places, &hit.component()))
            })
            .collect()
    })
}

/// `across` by `across` points spread over the artboard.
fn points(live: &Live, across: usize) -> Vec<Vec2D> {
    let (width, height) = live
        .root
        .with_downcast::<Artboard, _>(|artboard| (artboard.width(), artboard.height()))
        .expect("a live artboard");
    let step = |extent: f32, at: usize| (at as f32 + 0.5) * extent / across as f32;
    (0..across)
        .flat_map(|row| (0..across).map(move |column| (row, column)))
        .map(|(row, column)| Vec2D::new(step(width, column), step(height, row)))
        .collect()
}

fn scroll_by(y: f32) -> ScrollEvent {
    ScrollEvent {
        delta: Vec2D::new(0.0, y),
        phase: ScrollPhase::Update,
        precise: true,
    }
}

/// At each point of a grid: whether it hits, listens to the primary button,
/// is covered and takes a scroll.
fn grid(live: &Live, machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    points(live, 9)
        .into_iter()
        .map(|point| {
            machine.with_instance_mut(|machine| {
                format!(
                    "{:.1},{:.1}: hit {} listens {} covered {} scrolls {}",
                    point.x,
                    point.y,
                    machine.hit_test(point),
                    machine.listens_to_button_at(point, PointerButton::Primary),
                    machine.pointer_occluded_at(point),
                    machine.wants_scroll(point, &scroll_by(-10.0)),
                )
            })
        })
        .collect()
}

fn reported(machine: &RuntimeStateMachineInstanceHandle) -> usize {
    machine.with_instance(|machine| machine.reported_event_count())
}

/// The names of the events `machine` reported since it had reported
/// `before`.
fn fired_since(machine: &RuntimeStateMachineInstanceHandle, before: usize) -> Vec<String> {
    machine.with_instance(|machine| {
        (before..machine.reported_event_count())
            .filter_map(|index| machine.reported_event_at(index).event)
            .map(|event| {
                event
                    .with(|event| {
                        event
                            .as_component()
                            .map(|event| event.base.name().to_owned())
                    })
                    .flatten()
                    .unwrap_or_default()
            })
            .collect()
    })
}

/// Every scroll constraint's offsets, by tree place.
fn offsets(live: &Live) -> Vec<String> {
    let places = places(live);
    live.table()
        .into_iter()
        .flatten()
        .filter_map(|object| {
            let (x, y) = object.with_downcast::<ScrollConstraint, _>(|scroll| {
                (scroll.offset_x(), scroll.offset_y())
            })?;
            Some(format!(
                "{} {x:.2},{y:.2}",
                places.get(&object).cloned().unwrap_or_default()
            ))
        })
        .collect()
}

/// The text inputs that have focus, by tree place.
fn focused(live: &Live) -> Vec<String> {
    let places = places(live);
    live.table()
        .into_iter()
        .flatten()
        .filter(|object| {
            object
                .with_downcast::<TextInput, _>(TextInput::is_focused)
                .unwrap_or(false)
        })
        .map(|object| places.get(&object).cloned().unwrap_or_default())
        .collect()
}

/// A press at a point, a drag up past any scroll's threshold and a lift,
/// then a scroll at the point, at each point of a two by two grid, each
/// with its own pointer.
fn script(live: &Live, machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, point) in points(live, 2).into_iter().enumerate() {
        let id = index as i32 + 1;
        let before = reported(machine);
        let lifted = Vec2D::new(point.x, point.y - 40.0);
        machine.with_instance_mut(|machine| {
            machine.pointer_down(point, id, PointerButton::Primary);
            machine.pointer_move(Vec2D::new(point.x, point.y - 15.0), 0.0, id);
            machine.pointer_move(lifted, 0.0, id);
            machine.pointer_up(lifted, id, PointerButton::Primary);
        });
        step(live, machine);
        let taken = machine.with_instance_mut(|machine| machine.take_scroll_taken());
        lines.push(format!(
            "press {index}: events {:?} taken {taken:?} offsets {:?}",
            fired_since(machine, before),
            offsets(live)
        ));
        machine.with_instance_mut(|machine| {
            machine.pointer_scroll(point, &scroll_by(-20.0), 0.0, id);
        });
        step(live, machine);
        lines.push(format!("scroll {index}: offsets {:?}", offsets(live)));
    }
    lines.push(format!("focused {:?}", focused(live)));
    lines
}

/// What the pressable elements took since the last read, each as its name,
/// its kind and its text.
pub(super) fn presses(machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    machine
        .with_instance_mut(|machine| machine.take_presses())
        .into_iter()
        .map(|press| {
            let text = press
                .text
                .map(|text| String::from_utf8_lossy(text.as_bytes()).into_owned());
            format!("{:?} {:?} {text:?}", press.object, press.kind)
        })
        .collect()
}

/// What the pressable elements took before the taps (in the script), then
/// a tap at each point of a three by three grid, each with its own pointer,
/// and what the pressable elements took at each.
fn taps(live: &Live, machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    let mut lines = vec![format!("before the taps: {:?}", presses(machine))];
    for (index, point) in points(live, 3).into_iter().enumerate() {
        let id = 20 + index as i32;
        machine.with_instance_mut(|machine| {
            machine.pointer_down(point, id, PointerButton::Primary);
            machine.pointer_up(point, id, PointerButton::Primary);
        });
        step(live, machine);
        lines.push(format!("tap {index}: {:?}", presses(machine)));
    }
    lines
}

/// Each listener group's mark of CSS content, in order: what a group
/// learned of the tree it is on.
fn groups(machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    machine.with_instance(|machine| {
        machine
            .listener_groups_in_css()
            .into_iter()
            .map(|in_css| format!("in css {in_css}"))
            .collect()
    })
}

#[derive(Debug, PartialEq)]
pub(super) struct View {
    hits: Vec<String>,
    groups: Vec<String>,
    grid: Vec<String>,
    script: Vec<String>,
    taps: Vec<String>,
}

impl View {
    pub(super) fn of(live: &Live, machine: &RuntimeStateMachineInstanceHandle) -> Self {
        Self {
            hits: hits(live, machine),
            groups: groups(machine),
            grid: grid(live, machine),
            script: script(live, machine),
            taps: taps(live, machine),
        }
    }

    /// The first line where `self` differs from `expected`.
    fn difference(&self, expected: &Self) -> Option<String> {
        let first = |what: &str, actual: &[String], expected: &[String]| {
            (actual != expected).then(|| {
                let at = actual
                    .iter()
                    .zip(expected)
                    .position(|(a, b)| a != b)
                    .unwrap_or(actual.len().min(expected.len()));
                format!(
                    "{what} [{at}]: expected {:?}, got {:?}",
                    expected.get(at),
                    actual.get(at)
                )
            })
        };
        first("hits", &self.hits, &expected.hits)
            .or_else(|| first("groups", &self.groups, &expected.groups))
            .or_else(|| first("grid", &self.grid, &expected.grid))
            .or_else(|| first("script", &self.script, &expected.script))
            .or_else(|| first("taps", &self.taps, &expected.taps))
    }
}

/// What one batch did to the oracle.
enum Outcome {
    Same,
    Differs(String),
    /// The engine refused the batch, which is not the oracle's to judge.
    Refused(String),
}

/// A machine bound before `batch` against one bound right after it. `build`
/// makes the instance the batch applies to; it is called twice.
fn bound_before_equals_bound_after(
    build: &dyn Fn() -> Result<Live, Unwritable>,
    batch: &[Command],
) -> Result<Outcome, Unwritable> {
    let early = build()?;
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    if let Err(error) = early.apply(batch) {
        return Ok(Outcome::Refused(format!("{:?}", error.problem)));
    }
    let late = build()?;
    for _ in 0..3 {
        late.frame(0.0);
    }
    late.apply(batch)
        .map_err(|error| Unwritable::Other(format!("refused on one side only: {error}")))?;
    let fresh = bind(&late);
    run_frames(&early, &bound);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    let actual = View::of(&early, &bound);
    Ok(match actual.difference(&expected) {
        None => Outcome::Same,
        Some(difference) => Outcome::Differs(difference),
    })
}

/// A move of `element` to the root's end, after its last other box; or to
/// the root's start when it is that box already.
fn to_the_root(element: ObjectRef, root_boxes: &[ObjectRef], root: ObjectRef) -> Option<Command> {
    let others: Vec<ObjectRef> = root_boxes
        .iter()
        .copied()
        .filter(|other| *other != element)
        .collect();
    let after = match root_boxes.last() {
        Some(last) if *last == element => None,
        _ => Some(*others.last()?),
    };
    Some(move_to(element, root, after))
}

/// A set of the opaque drawable flag, which changes what a hit blocks.
fn made_opaque(element: ObjectRef) -> Command {
    Command::Set {
        object: element,
        property: key("LayoutComponent", "drawableFlags"),
        value: CommandValue::Unsigned(u32::from(DrawableFlag::OPAQUE.0)),
    }
}

/// Tallies one batch's outcome; whether it matched.
fn tally_outcome(
    outcome: std::thread::Result<Result<Outcome, Unwritable>>,
    label: &str,
    tally: &mut Tally,
    refused: &mut BTreeMap<String, usize>,
    crossed: &mut usize,
) -> bool {
    match outcome {
        Ok(Ok(Outcome::Same)) => true,
        Ok(Ok(Outcome::Refused(problem))) => {
            let kind = problem.split(['(', ' ', '{']).next().unwrap_or_default();
            *refused.entry(kind.to_owned()).or_default() += 1;
            true
        }
        Ok(Ok(Outcome::Differs(difference))) => {
            tally.mismatches.push(format!("{label}: {difference}"));
            false
        }
        Ok(Err(Unwritable::Crossed)) => {
            *crossed += 1;
            true
        }
        Ok(Err(Unwritable::Other(error))) => {
            tally.mismatches.push(format!("{label}: {error}"));
            false
        }
        Err(_) => {
            tally.mismatches.push(format!("{label}: panics"));
            false
        }
    }
}

/// Elements per source the machine oracle edits.
const MACHINE_ELEMENTS_PER_SOURCE: usize = 2;

/// Whether the machine oracle edits the source `name`: every source but a
/// CSS test's later scenes. A CSS test can import many scenes, one for each
/// case it checks (`name #index`); its first keeps every test in this
/// oracle and the oracle within the oracle target's time. The 1b and 1c
/// oracles still take every scene.
fn first_scene_of_its_test(name: &str) -> bool {
    name.rsplit_once(" #").is_none_or(|(_, index)| index == "0")
}

/// What a machine oracle found, by family.
#[derive(Default)]
struct MachineOracle {
    tallies: BTreeMap<String, Tally>,
    refused: BTreeMap<String, usize>,
    crossed: usize,
}

impl MachineOracle {
    /// Reports what it found under `title` and fails on any mismatch.
    fn finish(self, title: &str) {
        let Self {
            tallies,
            refused,
            crossed,
        } = self;
        eprintln!("[machine] {title}: batches the engine refused, by problem: {refused:?}");
        eprintln!("[machine] {title}: elements named across their bounds, not tried: {crossed}");
        let mismatches = report(
            &format!(
                "{title} (first {MACHINE_ELEMENTS_PER_SOURCE} elements of each source, first \
                 scene of each CSS test; matched counts those)"
            ),
            &tallies,
        );
        assert!(mismatches.is_empty(), "{} mismatches", mismatches.len());
    }
}

/// Bind then edit equals edit then bind, for a `Create`, a `Drop`, a `Move`
/// and a `Set` of the first elements of every source the 1b and 1c oracles
/// qualify (of a CSS test, its first scene), each bound to a machine with no
/// listeners, since a translated source holds no machine: what follows is
/// the hits the tree provides, a scroll's drag among them.
#[test]
#[ignore = "oracle: a machine bound before a batch against one bound after it, over the qualifying sources"]
fn a_machine_bound_before_a_batch_equals_one_bound_after_it() {
    let mut oracle = MachineOracle::default();
    let MachineOracle {
        tallies,
        refused,
        crossed,
    } = &mut oracle;
    let sources = qualifying(tallies);
    for (family, name, translation, _) in sources {
        if !first_scene_of_its_test(&name) {
            continue;
        }
        let tally = tallies.get_mut(&family).expect("tallied");
        let root_boxes: Vec<ObjectRef> = translation
            .children(0)
            .into_iter()
            .filter(|index| translation.is_box(*index))
            .map(|index| translation.reference(index))
            .collect();
        let mut all_matched = true;
        for &element in translation
            .elements
            .iter()
            .take(MACHINE_ELEMENTS_PER_SOURCE)
        {
            let reference = translation.reference(element);
            let whole = || build_whole(&translation).map_err(Unwritable::Other);
            let without = || build_without(&translation, element);
            let within = translation.within(element);
            let made: Vec<bool> = translation
                .all()
                .iter()
                .zip(&within)
                .map(|(all, within)| *all && !within)
                .collect();
            let create = translation.commands(&within, &made);
            let mut batches: Vec<(&str, &dyn Fn() -> Result<Live, Unwritable>, Vec<Command>)> = vec![
                (
                    "drop",
                    &whole,
                    vec![Command::Drop {
                        element: reference,
                        exit: None,
                    }],
                ),
                ("set", &whole, vec![made_opaque(reference)]),
            ];
            match create {
                Ok(commands) => batches.push(("create", &without, commands)),
                Err(Unwritable::Crossed) => *crossed += 1,
                Err(Unwritable::Other(error)) => {
                    all_matched = false;
                    tally
                        .mismatches
                        .push(format!("{name} element {element} create: {error}"));
                }
            }
            if let Some(command) = to_the_root(reference, &root_boxes, ObjectRef::Loaded(0)) {
                batches.push(("move", &whole, vec![command]));
            }
            for (label, build, batch) in batches {
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    bound_before_equals_bound_after(build, &batch)
                }));
                all_matched &= tally_outcome(
                    outcome,
                    &format!("{name} element {element} {label}"),
                    tally,
                    refused,
                    crossed,
                );
            }
        }
        if all_matched {
            tally.matched += 1;
        }
    }
    oracle.finish("a machine bound before a batch");
}

/// Bind then edit equals edit then bind, for a `Create` of a box, and a
/// `Drop`, a `Move` and a `Set` of the first boxes, of every CSS scene that
/// holds a state machine (of a CSS test, its first scene), bound to that
/// machine. The batches name loaded boxes by their table slots.
#[test]
#[ignore = "oracle: a machine bound before a batch against one bound after it, over the CSS scenes with a machine"]
fn a_scene_machine_bound_before_a_batch_equals_one_bound_after_it() {
    let mut oracle = MachineOracle::default();
    let MachineOracle {
        tallies,
        refused,
        crossed,
    } = &mut oracle;
    let family = "css scenes with a state machine".to_owned();
    for (name, bytes) in css_scenes() {
        if !first_scene_of_its_test(&name) {
            continue;
        }
        let Some(live) = Live::load(&bytes) else {
            continue;
        };
        if live.instance.state_machine_at(0).is_none() {
            continue;
        }
        let tally = tallies.entry(family.clone()).or_default();
        tally.tried += 1;
        tally.qualified += 1;
        let table = live.table();
        let boxes: Vec<usize> = (1..table.len())
            .filter(|slot| {
                table[*slot]
                    .as_ref()
                    .is_some_and(|object| object.is_type_of(LayoutComponentBase::TYPE_KEY))
            })
            .collect();
        let root_boxes: Vec<ObjectRef> = children_of_handle(&live.root)
            .iter()
            .filter(|child| child.is_type_of(LayoutComponentBase::TYPE_KEY))
            .filter_map(|child| {
                table
                    .iter()
                    .position(|object| object.as_ref() == Some(child))
            })
            .map(|slot| ObjectRef::Loaded(slot as u32))
            .collect();
        drop(live);
        let load = || Live::load(&bytes).ok_or_else(|| Unwritable::Other("does not load".into()));
        let mut batches: Vec<(String, Vec<Command>)> = vec![(
            "create".into(),
            box_commands(9000, ObjectRef::Loaded(0), None, fixtures::YELLOW),
        )];
        for slot in boxes.into_iter().take(MACHINE_ELEMENTS_PER_SOURCE) {
            let element = ObjectRef::Loaded(slot as u32);
            batches.push((
                format!("drop {slot}"),
                vec![Command::Drop {
                    element,
                    exit: None,
                }],
            ));
            batches.push((format!("set {slot}"), vec![made_opaque(element)]));
            if let Some(command) = to_the_root(element, &root_boxes, ObjectRef::Loaded(0)) {
                batches.push((format!("move {slot}"), vec![command]));
            }
        }
        let mut all_matched = true;
        for (label, batch) in batches {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                bound_before_equals_bound_after(&load, &batch)
            }));
            all_matched &=
                tally_outcome(outcome, &format!("{name} {label}"), tally, refused, crossed);
        }
        if all_matched {
            tally.matched += 1;
        }
    }
    oracle.finish("a scene's machine bound before a batch");
}

// ---- A batch in the middle of a gesture ----

/// `fixtures::flex_row` with a click listener on each of its three boxes,
/// "a" (id 6), "b" (11) and "c" (16), each firing an event of its box's
/// name (events 21, 22 and 23). The boxes sit at x 0, 40 and 80, 40 wide.
pub(super) fn tapped_row() -> Vec<u8> {
    use V::*;
    let mut b = fixtures::flex_row();
    for name in ["a", "b", "c"] {
        obj(&mut b, "Event", &[("name", S(name)), ("parentId", U(0))]);
    }
    obj(&mut b, "StateMachine", &[("name", S("taps"))]);
    for (target, event) in [(6, 21), (11, 22), (16, 23)] {
        obj(&mut b, "StateMachineListener", &[("targetId", U(target))]);
        obj(
            &mut b,
            "ListenerInputType",
            &[("listenerTypeValue", U(ListenerType::Click as u64))],
        );
        obj(&mut b, "ListenerFireEvent", &[("eventId", U(event))]);
    }
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    b
}

fn press(machine: &RuntimeStateMachineInstanceHandle, x: f32, y: f32, id: i32) {
    machine.with_instance_mut(|machine| {
        machine.pointer_down(Vec2D::new(x, y), id, PointerButton::Primary);
    });
}

/// Lifts pointer `id` at a point: the events the lift reported.
fn lift(machine: &RuntimeStateMachineInstanceHandle, x: f32, y: f32, id: i32) -> Vec<String> {
    let before = reported(machine);
    machine.with_instance_mut(|machine| {
        machine.pointer_up(Vec2D::new(x, y), id, PointerButton::Primary);
    });
    fired_since(machine, before)
}

pub(super) fn tap(machine: &RuntimeStateMachineInstanceHandle, x: f32, y: f32) -> Vec<String> {
    press(machine, x, y, 9);
    lift(machine, x, y, 9)
}

fn tapped_row_bound() -> (Live, RuntimeStateMachineInstanceHandle) {
    let live = Live::load(&tapped_row()).expect("the tapped row");
    let machine = bind(&live);
    run_frames(&live, &machine);
    assert_eq!(tap(&machine, 60.0, 20.0), ["b"], "a tap on b");
    (live, machine)
}

/// A press whose target a batch drops is cancelled: its lift reports
/// nothing, there or where the target was. The machine goes on: the box that
/// took the dropped one's place hears the next tap.
#[test]
fn a_press_whose_target_is_dropped_is_cancelled() {
    let (live, machine) = tapped_row_bound();
    press(&machine, 60.0, 20.0, 1);
    live.apply(&[Command::Drop {
        element: ObjectRef::Loaded(11),
        exit: None,
    }])
    .expect("a drop applies while a machine is bound");
    run_frames(&live, &machine);
    assert_eq!(lift(&machine, 60.0, 20.0, 1), Vec::<String>::new());
    assert_eq!(tap(&machine, 60.0, 20.0), ["c"], "c sits where b was");
    assert_eq!(tap(&machine, 100.0, 20.0), Vec::<String>::new());
}

/// A press whose target a batch moves keeps its gesture and is judged in
/// the target's new place: a lift there is the target's tap, and a lift
/// where it was is not.
#[test]
fn a_press_whose_target_moves_lands_in_its_new_place() {
    let (live, machine) = tapped_row_bound();
    let b_after_c = [move_to(
        ObjectRef::Loaded(11),
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
    )];
    press(&machine, 60.0, 20.0, 1);
    live.apply(&b_after_c)
        .expect("a move applies while a machine is bound");
    run_frames(&live, &machine);
    assert_eq!(lift(&machine, 100.0, 20.0, 1), ["b"], "lifted on b");

    let (live, machine) = tapped_row_bound();
    press(&machine, 60.0, 20.0, 1);
    live.apply(&b_after_c).expect("the move applies");
    run_frames(&live, &machine);
    assert_eq!(
        lift(&machine, 60.0, 20.0, 1),
        Vec::<String>::new(),
        "lifted on c, where b was"
    );
}

/// A batch that leaves a pressed target where it is (a new box after the
/// last, a color set) leaves the press: its lift is the target's tap.
#[test]
fn a_press_goes_on_across_an_unrelated_batch() {
    let (live, machine) = tapped_row_bound();
    press(&machine, 60.0, 20.0, 1);
    let mut batch = box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        fixtures::YELLOW,
    );
    batch.push(Command::Set {
        object: ObjectRef::Loaded(10),
        property: key("SolidColor", "colorValue"),
        value: CommandValue::Color(fixtures::BLUE),
    });
    let receipt = live.apply(&batch).expect("the batch applies");
    assert!(receipt.rebuilt);
    run_frames(&live, &machine);
    assert_eq!(lift(&machine, 60.0, 20.0, 1), ["b"]);
}

/// A scroll drag goes on across a batch that changes nothing it drags (a
/// color set inside the scroll, and a box created outside it after the
/// view): each step's offset equals the same drag with no batch.
#[test]
fn a_scroll_drag_goes_on_across_an_unrelated_batch() {
    let drag = |with_batch: bool| -> Vec<String> {
        let live = Live::load(&fixtures::scroller()).expect("the scroller");
        let machine = bind(&live);
        run_frames(&live, &machine);
        let mut steps = Vec::new();
        press(&machine, 50.0, 90.0, 1);
        for (index, y) in [80.0, 60.0, 40.0, 20.0, 10.0].into_iter().enumerate() {
            if with_batch && index == 2 {
                let mut batch = vec![Command::Set {
                    object: ObjectRef::Loaded(14),
                    property: key("SolidColor", "colorValue"),
                    value: CommandValue::Color(fixtures::BLUE),
                }];
                batch.extend(box_commands(
                    100,
                    ObjectRef::Loaded(0),
                    Some(ObjectRef::Loaded(3)),
                    fixtures::YELLOW,
                ));
                live.apply(&batch).expect("the batch applies");
            }
            machine.with_instance_mut(|machine| {
                machine.pointer_move(Vec2D::new(50.0, y), index as f32 * FRAME, 1);
            });
            run_frames(&live, &machine);
            steps.push(format!("{y}: {:?}", offsets(&live)));
        }
        machine.with_instance_mut(|machine| {
            machine.pointer_up(Vec2D::new(50.0, 10.0), 1, PointerButton::Primary);
        });
        run_frames(&live, &machine);
        steps.push(format!("lifted: {:?}", offsets(&live)));
        steps
    };
    let expected = drag(false);
    assert_ne!(
        expected.first(),
        expected.last(),
        "the drag scrolls: {expected:?}"
    );
    assert_eq!(drag(true), expected);
}

// ---- A keyed target dropped under a transition and a blend state ----

/// How the machine of `keyed_row` plays its two animations.
#[derive(Clone, Copy, Debug)]
enum Motion {
    /// From the first animation to the second over half a second.
    Transition,
    /// Both at once by a number at 50 between 0 and 100, the blend state
    /// resetting what they key first.
    Blend,
}

/// `fixtures::flex_row` with two animations keying the opacity of box "a"
/// (id 6) and, when `key_b`, of box "b" (id 11), and a machine playing them
/// by `motion`.
fn keyed_row(key_b: bool, motion: Motion) -> Vec<u8> {
    use V::*;
    let mut b = fixtures::flex_row();
    let opacity = u64::from(key("LayoutComponent", "opacity"));
    let animations: [[(u64, f32, f32); 2]; 2] = [
        [(6, 1.0, 0.2), (11, 0.8, 0.1)],
        [(6, 0.3, 0.9), (11, 0.5, 1.0)],
    ];
    for (index, keyed) in animations.iter().enumerate() {
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S(if index == 0 { "one" } else { "two" })),
                ("fps", U(60)),
                ("duration", U(60)),
            ],
        );
        for &(object, from, to) in keyed {
            if object == 11 && !key_b {
                continue;
            }
            obj(&mut b, "KeyedObject", &[("objectId", U(object))]);
            obj(&mut b, "KeyedProperty", &[("propertyKey", U(opacity))]);
            for (frame, value) in [(0, from), (60, to)] {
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
    obj(&mut b, "StateMachine", &[("name", S("motion"))]);
    if let Motion::Blend = motion {
        obj(
            &mut b,
            "StateMachineNumber",
            &[("name", S("mix")), ("value", F(50.0))],
        );
    }
    // States: 0 entry, 1 any, 2 exit, then the motion's.
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "StateTransition", &[("stateToId", U(3))]);
    obj(&mut b, "AnyState", &[]);
    obj(&mut b, "ExitState", &[]);
    match motion {
        Motion::Transition => {
            obj(&mut b, "AnimationState", &[("animationId", U(0))]);
            obj(
                &mut b,
                "StateTransition",
                &[("stateToId", U(4)), ("duration", U(500))],
            );
            obj(&mut b, "AnimationState", &[("animationId", U(1))]);
        }
        Motion::Blend => {
            const RESET: u64 = 1 << 1;
            obj(
                &mut b,
                "BlendState1DInput",
                &[("inputId", U(0)), ("flags", U(RESET))],
            );
            for (animation, value) in [(0, 0.0), (1, 100.0)] {
                obj(
                    &mut b,
                    "BlendAnimation1D",
                    &[("animationId", U(animation)), ("value", F(value))],
                );
            }
        }
    }
    b
}

/// Box "a"'s opacity over 30 frames of `keyed_row(key_b, motion)`, box "b"
/// dropped by a batch at frame 5.
fn opacity_of_a(key_b: bool, motion: Motion) -> Vec<String> {
    let live = Live::load(&keyed_row(key_b, motion)).expect("the keyed row");
    let machine = live
        .instance
        .state_machine_at(0)
        .expect("a state machine instance");
    let a = live.loaded(6);
    let opacity = i32::from(key("LayoutComponent", "opacity"));
    (0..30)
        .map(|frame| {
            if frame == 5 {
                live.apply(&[Command::Drop {
                    element: ObjectRef::Loaded(11),
                    exit: None,
                }])
                .expect("a drop applies while a machine is bound");
            }
            machine.with_instance_mut(|machine| machine.advance_seconds(FRAME));
            live.frame(FRAME);
            let value = CoreRegistry::get_double_handle(&a, opacity).expect("a's opacity");
            format!("{value:.4}")
        })
        .collect()
}

/// A keyed target dropped while a transition's reset names it applies
/// nothing: no panic, and box "a" animates as in a file that never keyed
/// "b".
#[test]
fn a_keyed_target_dropped_mid_transition_applies_nothing() {
    let expected = opacity_of_a(false, Motion::Transition);
    assert_ne!(expected[5], expected[20], "the transition is under way");
    assert_eq!(opacity_of_a(true, Motion::Transition), expected);
}

/// A keyed target dropped under a blend state whose reset and accumulator
/// hold it applies nothing: no panic, and box "a" blends as in a file that
/// never keyed "b".
#[test]
fn a_keyed_target_dropped_under_a_blend_state_applies_nothing() {
    let expected = opacity_of_a(false, Motion::Blend);
    assert_eq!(opacity_of_a(true, Motion::Blend), expected);
}

// ---- A seeded sweep ----

/// A small seeded generator (a 64-bit linear congruential step).
struct Seeded(u64);

impl Seeded {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % bound.max(1)
    }
}

/// Seeded batches on the tapped row with a machine bound throughout, a tap
/// between batches: after each batch the bound machine equals a machine
/// bound fresh on the same tree, by its hits, its grid and the tap.
#[test]
fn a_bound_machine_follows_a_seeded_sweep_of_batches() {
    for seed in 1..=8u64 {
        let mut random = Seeded(seed);
        let live = Live::load(&tapped_row()).expect("the tapped row");
        let machine = bind(&live);
        run_frames(&live, &machine);
        let mut boxes: Vec<ObjectRef> = [6, 11, 16].map(ObjectRef::Loaded).to_vec();
        let mut next_id = 500;
        for step in 0..16 {
            let batch = match random.below(3) {
                0 => {
                    let after = (!boxes.is_empty()).then(|| boxes[random.below(boxes.len())]);
                    let id = next_id;
                    next_id += 5;
                    boxes.push(ObjectRef::Id(id));
                    box_commands(id, ObjectRef::Loaded(3), after, fixtures::GREEN)
                }
                1 if !boxes.is_empty() => {
                    let element = boxes.remove(random.below(boxes.len()));
                    vec![Command::Drop {
                        element,
                        exit: None,
                    }]
                }
                _ if boxes.len() >= 2 => {
                    let element = boxes[random.below(boxes.len())];
                    let others: Vec<ObjectRef> =
                        boxes.iter().copied().filter(|b| *b != element).collect();
                    let after = others[random.below(others.len())];
                    vec![move_to(element, ObjectRef::Loaded(3), Some(after))]
                }
                _ => continue,
            };
            live.apply(&batch)
                .unwrap_or_else(|error| panic!("seed {seed} step {step}: {error}"));
            run_frames(&live, &machine);
            let fresh = bind(&live);
            run_frames(&live, &machine);
            run_frames(&live, &fresh);
            let label = format!("seed {seed} step {step}");
            assert_eq!(hits(&live, &machine), hits(&live, &fresh), "{label}");
            assert_eq!(grid(&live, &machine), grid(&live, &fresh), "{label}");
            let x = (random.below(14) * 10 + 5) as f32;
            assert_eq!(
                tap(&machine, x, 20.0),
                tap(&fresh, x, 20.0),
                "{label} x {x}"
            );
        }
    }
}

// ---- What the scene oracle found ----

/// The first scene of the CSS test `name`.
fn scene_of(name: &str) -> Vec<u8> {
    let name = format!("{name} #0");
    css_scenes()
        .into_iter()
        .find(|(scene, _)| *scene == name)
        .map(|(_, bytes)| bytes)
        .expect("the test imports a scene")
}

/// A machine bound after a frame to a scene whose text holds a link: the
/// link's hit marks its text dirty without borrowing the text, whose dirt
/// comes back to it through its styles. A batch derives the hit again.
#[test]
fn a_machine_bound_after_a_frame_takes_a_link_in_its_text() {
    let bytes = scene_of("css_link_on_an_opaque_box_takes_the_click");
    let load = || Live::load(&bytes).ok_or_else(|| Unwritable::Other("does not load".into()));
    let batch = box_commands(9000, ObjectRef::Loaded(0), None, fixtures::YELLOW);
    assert!(matches!(
        bound_before_equals_bound_after(&load, &batch),
        Ok(Outcome::Same)
    ));
}

/// A move of a scroll's content box to the root makes the root the
/// viewport the scroll drags: the bound machine's drag group follows it,
/// as one bound after the move has it.
#[test]
fn a_scroll_dragged_from_a_new_viewport_after_a_move() {
    let bytes =
        scene_of("host_driver_tests::reset_returns_a_scroll_offset_and_keeps_a_host_written_color");
    let early = Live::load(&bytes).expect("loads");
    let list = early.table()[5].clone().expect("a box at slot 5");
    assert_eq!(
        list.with(|list| list.as_component().map(|list| list.base.name().to_owned()))
            .flatten()
            .as_deref(),
        Some("List")
    );
    let batch = [move_to(
        ObjectRef::Loaded(5),
        ObjectRef::Loaded(0),
        Some(ObjectRef::Loaded(1)),
    )];
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    assert_eq!(hits(&early, &bound), ["drawable proxy of /1"]);
    early.apply(&batch).expect("applies");
    run_frames(&early, &bound);
    let late = Live::load(&bytes).expect("loads");
    late.frame(0.0);
    late.apply(&batch).expect("applies");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    assert_eq!(
        hits(&early, &bound),
        ["drawable proxy of /1", "drawable proxy of "]
    );
    assert_eq!(View::of(&early, &bound), View::of(&late, &fresh));
}

// ---- What a kept group learned of the tree ----

/// The scene of `translated_boxes_in_a_css_box` with its box `name` moved
/// first into the translated root, out of CSS: the instance with a machine
/// bound before the move, then one with a machine bound after it.
fn moved_out_of_css(
    name: &str,
) -> (
    Live,
    RuntimeStateMachineInstanceHandle,
    Live,
    RuntimeStateMachineInstanceHandle,
) {
    use crate::mechanical_port::source::layout_component::layout_css_mode_tests as css;
    let bytes = css::translated_boxes_in_a_css_box();
    let early = Live::load(&bytes).expect("the scene loads");
    let named = |object: &Option<CoreHandle>| {
        object.as_ref().is_some_and(|object| {
            object
                .with(|object| {
                    object
                        .as_component()
                        .is_some_and(|component| component.base.name() == name)
                })
                .unwrap_or(false)
        })
    };
    let slot = early.table().iter().position(named).expect("the box") as u32;
    let batch = [move_to(ObjectRef::Loaded(slot), ObjectRef::Loaded(0), None)];
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    let before = groups(&bound);
    assert!(
        !before.is_empty() && before.iter().all(|group| group == "in css true"),
        "every group is on CSS content before the move: {before:?}"
    );
    early.apply(&batch).expect("the move applies");
    let late = Live::load(&bytes).expect("the scene loads");
    late.frame(0.0);
    late.apply(&batch).expect("the move applies");
    let fresh = bind(&late);
    run_frames(&early, &bound);
    run_frames(&late, &fresh);
    (early, bound, late, fresh)
}

/// The bound machine equals the one bound after the move, and the moved
/// box's group is off CSS content in it.
fn assert_follows(
    early: &Live,
    bound: &RuntimeStateMachineInstanceHandle,
    late: &Live,
    fresh: &RuntimeStateMachineInstanceHandle,
) {
    assert!(
        groups(fresh).iter().any(|group| group == "in css false"),
        "the moved box's group is translated content"
    );
    let expected = View::of(late, fresh);
    assert_eq!(View::of(early, bound).difference(&expected), None);
}

/// A field moved out of its last CSS box is translated content: a press on
/// it while it is unfocused focuses it at once, where in CSS the release
/// would. The bound machine's kept group forgets that it was in CSS.
#[test]
fn a_field_moved_out_of_css_focuses_on_press() {
    let (early, bound, late, fresh) = moved_out_of_css("Input box");
    let focused_at_press = |live: &Live, machine: &RuntimeStateMachineInstanceHandle| {
        press(machine, 90.0, 20.0, 1);
        let at_press = focused(live);
        lift(machine, 90.0, 20.0, 1);
        machine.with_instance_mut(|machine| machine.clear_focus());
        at_press
    };
    let expected = focused_at_press(&late, &fresh);
    assert_eq!(expected.len(), 1, "the press focuses the field");
    assert_eq!(focused_at_press(&early, &bound), expected);
    assert_follows(&early, &bound, &late, &fresh);
}

/// A box with a click listener moved out of its last CSS box: its pointer
/// group, made once and kept, no longer marks CSS content.
#[test]
fn a_listener_moved_out_of_css_is_translated_content() {
    let (early, bound, late, fresh) = moved_out_of_css("Button");
    assert_follows(&early, &bound, &late, &fresh);
}

/// A scroll whose viewport moved out of its last CSS box: its kept drag
/// group no longer marks CSS content, so its drag claims no CSS drag and
/// takes no press from a tap.
#[test]
fn a_scroll_moved_out_of_css_drags_as_translated_content() {
    let (early, bound, late, fresh) = moved_out_of_css("Viewport");
    assert_follows(&early, &bound, &late, &fresh);
}

// ---- What a derive leaves owed ----

/// The artboard's draw order counter.
fn draw_order_counter(live: &Live) -> u8 {
    live.root
        .artboard_dirty_handle()
        .expect("an artboard's row")
        .draw_order_change_counter()
}

/// Sorts the draw order again, a frame each time, until its counter is `at`.
fn draw_order_counter_to(live: &Live, at: u8) {
    for _ in 0..=usize::from(u8::MAX) + 1 {
        if draw_order_counter(live) == at {
            return;
        }
        live.root
            .artboard_dirty_handle()
            .expect("an artboard's row")
            .mark_css_draw_order_dirty();
        live.frame(0.0);
    }
    panic!("the draw order counter reaches {at}");
}

/// A move of box "b" after "c" while the artboard's draw order counter is
/// at its last value. The batch leaves the draw order to sort at the next
/// update, which wraps the counter to 0, the value the counter of hits
/// derived before then would hold. The bound machine's hits sort against
/// the sorted draw order all the same, as a machine bound after the batch
/// has them: a derive leaves its hits owed a sort, whatever the counter.
#[test]
fn hits_derived_at_the_last_draw_order_count_sort_at_the_next_update() {
    let batch = [move_to(
        ObjectRef::Loaded(11),
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
    )];
    let early = Live::load(&tapped_row()).expect("the tapped row");
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    draw_order_counter_to(&early, u8::MAX);
    run_frames(&early, &bound);
    early.apply(&batch).expect("the move applies");
    early.frame(0.0);
    assert_eq!(
        draw_order_counter(&early),
        0,
        "the update sorted the draw order and wrapped the counter"
    );
    run_frames(&early, &bound);

    let late = Live::load(&tapped_row()).expect("the tapped row");
    late.frame(0.0);
    late.apply(&batch).expect("the move applies");
    late.frame(0.0);
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// `fixtures::box_in_a_box_over_another` with a machine: a capture Down
/// listener on "s" (id 11), which claims the press, a click listener on
/// "b" (id 14) firing "b", and a drag listener on "d" (id 6) firing "d".
fn claimed_box_over_a_drag() -> Vec<u8> {
    use V::*;
    let mut b = fixtures::box_in_a_box_over_another();
    for name in ["b", "d", "s"] {
        obj(&mut b, "Event", &[("name", S(name)), ("parentId", U(0))]);
    }
    obj(&mut b, "StateMachine", &[("name", S("claims"))]);
    for (target, kind, event, phase) in [
        (11, ListenerType::Down, 21, 1),
        (14, ListenerType::Click, 19, 0),
        (6, ListenerType::Drag, 20, 0),
    ] {
        obj(
            &mut b,
            "StateMachineListener",
            &[("targetId", U(target)), ("phaseValue", U(phase))],
        );
        obj(
            &mut b,
            "ListenerInputType",
            &[("listenerTypeValue", U(kind as u64))],
        );
        obj(&mut b, "ListenerFireEvent", &[("eventId", U(event))]);
    }
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    b
}

/// A press on "b" that "s" claims, which also starts a drag on "d" under
/// it. One batch drops "d", ending its drag, and moves "b" out of "s" to
/// the row. The claim is of the old tree until it is fitted to the new
/// one, so ending the drag does not turn the pointer off in "b" again:
/// after the lift, the same pointer taps "b", as on a machine bound after
/// the batch.
#[test]
fn a_box_moved_out_of_a_claim_hears_the_pointer_after_its_lift() {
    let bytes = claimed_box_over_a_drag();
    let batch = [
        Command::Drop {
            element: ObjectRef::Loaded(6),
            exit: None,
        },
        move_to(
            ObjectRef::Loaded(14),
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(11)),
        ),
    ];
    let early = Live::load(&bytes).expect("the scene loads");
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    let before = reported(&bound);
    press(&bound, 20.0, 20.0, 1);
    bound.with_instance_mut(|machine| {
        machine.pointer_move(Vec2D::new(25.0, 20.0), 0.0, 1);
        machine.pointer_move(Vec2D::new(30.0, 20.0), 0.0, 1);
    });
    assert!(
        fired_since(&bound, before).contains(&"d".to_owned()),
        "d drags"
    );
    early.apply(&batch).expect("the batch applies");
    run_frames(&early, &bound);
    lift(&bound, 30.0, 20.0, 1);
    run_frames(&early, &bound);
    let tapped = |machine: &RuntimeStateMachineInstanceHandle| {
        press(machine, 60.0, 20.0, 1);
        lift(machine, 60.0, 20.0, 1)
    };
    let after = tapped(&bound);

    let late = Live::load(&bytes).expect("the scene loads");
    late.frame(0.0);
    late.apply(&batch).expect("the batch applies");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = tapped(&fresh);
    assert_eq!(expected, ["b"], "b, out of s, hears the tap");
    assert_eq!(after, expected);
}

// ---- A hidden box ----

/// The visibility page with its box "B" (id 9) at `visibility: hidden`: a
/// shape "Dot" in it inherits hidden, a box "C" (id 19, with a FocusData)
/// in it says visible, a group "G" says hidden, and B, C and Dot have click
/// listeners. Each batch moves, drops, creates or shows and hides boxes
/// around and in B; after each, a machine bound before it equals one bound
/// after it, by its hits, groups, grid and script.
#[test]
fn a_machine_follows_a_batch_on_a_page_with_a_hidden_box() {
    use crate::css_layout::{
        keys::VISIBILITY,
        visibility_tests::{Hide, page},
    };
    const A: u32 = 3;
    const A_RECORD: u32 = 5;
    const B: u32 = 9;
    const B_RECORD: u32 = 11;
    const C: u32 = 19;
    const E: u32 = 25;
    let bytes = page(Hide::Written);
    let load = || Live::load(&bytes).ok_or_else(|| Unwritable::Other("does not load".into()));
    let visibility = |record: u32, hidden: bool| Command::Set {
        object: ObjectRef::Loaded(record),
        property: VISIBILITY,
        value: CommandValue::Unsigned(u32::from(hidden)),
    };
    let batches: Vec<(&str, Vec<Command>)> = vec![
        (
            "B moved after E",
            vec![move_to(
                ObjectRef::Loaded(B),
                ObjectRef::Loaded(0),
                Some(ObjectRef::Loaded(E)),
            )],
        ),
        (
            "C moved out of B",
            vec![move_to(
                ObjectRef::Loaded(C),
                ObjectRef::Loaded(0),
                Some(ObjectRef::Loaded(A)),
            )],
        ),
        (
            "A dropped",
            vec![Command::Drop {
                element: ObjectRef::Loaded(A),
                exit: None,
            }],
        ),
        (
            "a box created in B",
            box_commands(9000, ObjectRef::Loaded(B), None, fixtures::YELLOW),
        ),
        ("B shown", vec![visibility(B_RECORD, false)]),
        ("A hidden", vec![visibility(A_RECORD, true)]),
    ];
    for (label, batch) in batches {
        match bound_before_equals_bound_after(&load, &batch) {
            Ok(Outcome::Same) => {}
            Ok(Outcome::Differs(difference)) => panic!("{label}: {difference}"),
            Ok(Outcome::Refused(problem)) => panic!("{label}: refused, {problem}"),
            Err(error) => panic!("{label}: {error:?}"),
        }
    }
}

/// `fixtures::flex_row_with_a_scripted_drawable` with a FocusData in the
/// scripted drawable (id 21).
fn scripted_drawable_with_focus_data() -> Vec<u8> {
    let mut b = fixtures::flex_row_with_a_scripted_drawable();
    obj(&mut b, "FocusData", &[("parentId", V::U(21))]);
    b
}

/// The scripted drawable's script also implements `methods`, as when it is
/// initialized again with them.
fn script_wants(live: &Live, methods: u32) {
    live.loaded(21)
        .with_mut(|object| {
            let scripted = object.as_scripted_object_mut().expect("a scripted object");
            let methods = scripted.implemented_methods() | methods;
            scripted.set_implemented_methods(methods);
        })
        .expect("a live drawable");
}

/// How many keyboard groups the one FocusData holds for keys, for keys in
/// the capture phase, and for text.
fn keyboard_registrations(live: &Live) -> (usize, usize, usize) {
    use crate::mechanical_port::source::focus_data::FocusData;
    live.table()
        .into_iter()
        .flatten()
        .find_map(|object| object.with_downcast(FocusData::keyboard_registrations))
        .expect("a FocusData")
}

/// A scripted drawable whose script came to want text input as well as keys
/// before a batch: the bound machine's keyboard group registers for its
/// text, as one bound after the batch does. A kept keyboard group's
/// registration is the one a group made for the edited tree would have.
#[test]
fn a_scripted_drawable_that_came_to_want_text_takes_it_at_a_batch() {
    use crate::mechanical_port::source::scripted::scripted_object::{
        WANTS_KEYBOARD_INPUT_BIT, WANTS_TEXT_INPUT_BIT,
    };
    let bytes = scripted_drawable_with_focus_data();
    let batch = box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        fixtures::YELLOW,
    );
    let early = Live::load(&bytes).expect("the row loads");
    script_wants(&early, WANTS_KEYBOARD_INPUT_BIT);
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    assert_eq!(
        keyboard_registrations(&early),
        (1, 0, 0),
        "the bound machine takes keys on the drawable's FocusData"
    );
    script_wants(&early, WANTS_TEXT_INPUT_BIT);
    assert!(early.apply(&batch).expect("the batch applies").rebuilt);
    run_frames(&early, &bound);

    let late = Live::load(&bytes).expect("the row loads");
    script_wants(&late, WANTS_KEYBOARD_INPUT_BIT | WANTS_TEXT_INPUT_BIT);
    late.frame(0.0);
    late.apply(&batch).expect("the batch applies");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = keyboard_registrations(&late);
    assert_eq!(expected, (1, 0, 1), "a fresh machine takes keys and text");
    assert_eq!(keyboard_registrations(&early), expected);
}

#[path = "artboard_commands_press_tests.rs"]
mod press_tests;
