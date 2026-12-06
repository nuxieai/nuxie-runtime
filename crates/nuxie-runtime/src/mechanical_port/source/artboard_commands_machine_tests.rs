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
    hit_result::HitResult,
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

/// Each hit's `can_early_out` flag in hit order (`HitDrawable`s carry `bool`;
/// other hit kinds carry `none`).
fn early_outs(machine: &RuntimeStateMachineInstanceHandle) -> Vec<String> {
    machine.with_instance(|machine| {
        machine
            .hit_components_can_early_out()
            .into_iter()
            .map(|flag| match flag {
                Some(flag) => format!("early_out {flag}"),
                None => "other".to_owned(),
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
    let mut lines: Vec<String> = live
        .table()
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
        .collect();
    lines.sort();
    lines
}

/// The text inputs that have focus, by tree place.
fn focused(live: &Live) -> Vec<String> {
    let places = places(live);
    let mut lines: Vec<String> = live
        .table()
        .into_iter()
        .flatten()
        .filter(|object| {
            object
                .with_downcast::<TextInput, _>(TextInput::is_focused)
                .unwrap_or(false)
        })
        .map(|object| places.get(&object).cloned().unwrap_or_default())
        .collect();
    lines.sort();
    lines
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
        let hover = machine.with_instance_mut(|machine| machine.pointer_move(point, 0.0, id));
        machine.with_instance_mut(|machine| {
            machine.pointer_down(point, id, PointerButton::Primary);
            machine.pointer_move(Vec2D::new(point.x, point.y - 15.0), 0.0, id);
            machine.pointer_move(lifted, 0.0, id);
            machine.pointer_up(lifted, id, PointerButton::Primary);
        });
        step(live, machine);
        let taken = machine.with_instance_mut(|machine| machine.take_scroll_taken());
        lines.push(format!(
            "press {index}: hover {hover:?} events {:?} taken {taken:?} offsets {:?}",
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
    early_outs: Vec<String>,
    groups: Vec<String>,
    grid: Vec<String>,
    script: Vec<String>,
    taps: Vec<String>,
}

impl View {
    pub(super) fn of(live: &Live, machine: &RuntimeStateMachineInstanceHandle) -> Self {
        Self {
            hits: hits(live, machine),
            early_outs: early_outs(machine),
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
            .or_else(|| first("early_outs", &self.early_outs, &expected.early_outs))
            .or_else(|| first("groups", &self.groups, &expected.groups))
            .or_else(|| first("grid", &self.grid, &expected.grid))
            .or_else(|| first("script", &self.script, &expected.script))
            .or_else(|| first("taps", &self.taps, &expected.taps))
    }
}

/// What one batch did to the oracle.
#[derive(Debug)]
pub(super) enum Outcome {
    Same,
    Differs(String),
    /// The engine refused the batch, which is not the oracle's to judge.
    Refused(String),
}

/// A machine bound before `batch` against one bound right after it. `build`
/// makes the instance the batch applies to; it is called twice.
pub(super) fn bound_before_equals_bound_after(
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

/// A clear of the drawable flags, which lets a hit stop blocking.
fn cleared_opaque(element: ObjectRef) -> Command {
    Command::Set {
        object: element,
        property: key("LayoutComponent", "drawableFlags"),
        value: CommandValue::Unsigned(0),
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
        // The ids the whole build gives, which every batch but the create
        // goes to.
        let whole_ids = translation.ids_after(&translation.all());
        let root_boxes: Vec<ObjectRef> = translation
            .children(0)
            .into_iter()
            .filter(|index| translation.is_box(*index))
            .map(|index| translation.reference(&whole_ids, index))
            .collect();
        let mut all_matched = true;
        for &element in translation
            .elements
            .iter()
            .take(MACHINE_ELEMENTS_PER_SOURCE)
        {
            let reference = translation.reference(&whole_ids, element);
            let whole = || build_whole(&translation).map_err(Unwritable::Other);
            let without = || build_without(&translation, element);
            let within = translation.within(element);
            let made: Vec<bool> = translation
                .all()
                .iter()
                .zip(&within)
                .map(|(all, within)| *all && !within)
                .collect();
            let create = translation.commands(&mut translation.ids_after(&made), &within, &made);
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
                ("clear opaque", &whole, vec![cleared_opaque(reference)]),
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
            batches.push((
                format!("clear opaque {slot}"),
                vec![cleared_opaque(element)],
            ));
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

pub(super) fn press(machine: &RuntimeStateMachineInstanceHandle, x: f32, y: f32, id: i32) {
    machine.with_instance_mut(|machine| {
        machine.pointer_down(Vec2D::new(x, y), id, PointerButton::Primary);
    });
}

/// Lifts pointer `id` at a point: the events the lift reported.
pub(super) fn lift(
    machine: &RuntimeStateMachineInstanceHandle,
    x: f32,
    y: f32,
    id: i32,
) -> Vec<String> {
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

// ---- Round 2: a batch drops what a held gesture touches ----

/// A CSS artboard 300 by 100 holding a flex row (id 3): a 40 by 40 box "s"
/// (id 6, capture Down listener claiming the press) holding a 40 by 40 box
/// "b" (id 9) with a NestedArtboard (or ArtboardComponentList when `list`)
/// showing a 40 by 40 artboard "inner" with its own state machine, then a
/// red 40 by 40 box "plain".
fn claimed_hosted_box(list: bool) -> Vec<u8> {
    use crate::live_move_fixture::paint_header;
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("claims")),
            ("width", F(300.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let mut next = 3u64;
    let box_of = |b: &mut Vec<u8>,
                  next: &mut u64,
                  parent: u64,
                  name: &str,
                  w: f32,
                  h: f32,
                  extra: &[(&str, V<'_>)],
                  color: Option<u32>| {
        let id = *next;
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
            ("widthKind", U(1)),
            ("width", F(w)),
            ("heightKind", U(1)),
            ("height", F(h)),
        ];
        css.extend_from_slice(extra);
        obj(b, "LayoutCssStyle", &css);
        *next += 3;
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };
    let row = box_of(
        &mut b,
        &mut next,
        0,
        "row",
        300.0,
        100.0,
        &[("display", U(1))],
        None,
    );
    let s = box_of(&mut b, &mut next, row, "s", 40.0, 40.0, &[], None);
    let inner_box = box_of(&mut b, &mut next, s, "b", 40.0, 40.0, &[], None);
    assert_eq!((row, s, inner_box, next), (3, 6, 9, 12));
    if list {
        obj(
            &mut b,
            "ArtboardComponentList",
            &[
                ("name", S("rows")),
                ("parentId", U(inner_box)),
                ("rowArtboardId", U(1)),
            ],
        );
        next += 1;
    } else {
        let host = next;
        obj(
            &mut b,
            "NestedArtboard",
            &[
                ("name", S("host")),
                ("parentId", U(inner_box)),
                ("artboardId", U(1)),
            ],
        );
        next += 1;
        obj(
            &mut b,
            "NestedStateMachine",
            &[("parentId", U(host)), ("animationId", U(0))],
        );
        next += 1;
    }
    let _plain = box_of(
        &mut b,
        &mut next,
        row,
        "plain",
        40.0,
        40.0,
        &[],
        Some(fixtures::RED),
    );
    let event = next;
    obj(&mut b, "Event", &[("name", S("s")), ("parentId", U(0))]);
    obj(&mut b, "StateMachine", &[("name", S("claims"))]);
    obj(
        &mut b,
        "StateMachineListener",
        &[("targetId", U(s)), ("phaseValue", U(1))],
    );
    obj(
        &mut b,
        "ListenerInputType",
        &[("listenerTypeValue", U(ListenerType::Down as u64))],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(event))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    // Artboard 1: inner artboard with its own state machine.
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("inner")),
            ("width", F(40.0)),
            ("height", F(40.0)),
        ],
    );
    obj(
        &mut b,
        "Shape",
        &[("parentId", U(0)), ("x", F(20.0)), ("y", F(20.0))],
    );
    obj(
        &mut b,
        "Rectangle",
        &[("parentId", U(1)), ("width", F(30.0)), ("height", F(30.0))],
    );
    obj(&mut b, "Fill", &[("parentId", U(1))]);
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(3)), ("colorValue", Color(fixtures::GREEN))],
    );
    obj(&mut b, "StateMachine", &[("name", S("inner_sm"))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    b
}

/// A 200 by 100 CSS artboard with ElasticScrollPhysics (0): a flex row
/// (id 3) holding a 100 by 100 scroll viewport "view" (id 6) with content
/// "content" (id 9) and ScrollConstraint (id 12, vertical, physics 0) and
/// four 100 by 40 items, beside a 20 by 100 track "track" (id 33) holding
/// a 20 by 40 thumb "thumb" (id 36) with ScrollBarConstraint (id 41)
/// naming ScrollConstraint 12.
pub(super) fn scroller_with_thumb() -> Vec<u8> {
    use crate::live_move_fixture::paint_header;
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(&mut b, "ElasticScrollPhysics", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("scroll_bar")),
            ("width", F(200.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let mut next = 3u64;
    let box_of = |b: &mut Vec<u8>,
                  next: &mut u64,
                  parent: u64,
                  name: &str,
                  css: &[(&str, V<'_>)],
                  color: Option<u32>| {
        let id = *next;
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
        let mut record = vec![("parentId", U(id))];
        record.extend_from_slice(css);
        obj(b, "LayoutCssStyle", &record);
        *next += 3;
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };
    let row = box_of(
        &mut b,
        &mut next,
        0,
        "row",
        &[
            ("display", U(1)),
            ("widthKind", U(1)),
            ("width", F(200.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
        None,
    );
    let view = box_of(
        &mut b,
        &mut next,
        row,
        "view",
        &[
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
            ("overflowY", U(2)),
        ],
        None,
    );
    let content = box_of(
        &mut b,
        &mut next,
        view,
        "content",
        &[
            ("display", U(1)),
            ("flexDirection", U(2)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
        ],
        None,
    );
    let scroll = next;
    obj(
        &mut b,
        "ScrollConstraint",
        &[
            ("parentId", U(content)),
            ("directionValue", U(1)),
            ("physicsId", U(0)),
        ],
    );
    next += 1;
    assert_eq!((row, view, content, scroll), (3, 6, 9, 12));
    for color in [
        fixtures::RED,
        fixtures::GREEN,
        fixtures::BLUE,
        fixtures::YELLOW,
    ] {
        box_of(
            &mut b,
            &mut next,
            content,
            "item",
            &[
                ("widthKind", U(1)),
                ("width", F(100.0)),
                ("heightKind", U(1)),
                ("height", F(40.0)),
            ],
            Some(color),
        );
    }
    let track = box_of(
        &mut b,
        &mut next,
        row,
        "track",
        &[
            ("widthKind", U(1)),
            ("width", F(20.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
        None,
    );
    let thumb = box_of(
        &mut b,
        &mut next,
        track,
        "thumb",
        &[
            ("widthKind", U(1)),
            ("width", F(20.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
        Some(fixtures::BLUE),
    );
    let bar = next;
    obj(
        &mut b,
        "ScrollBarConstraint",
        &[
            ("parentId", U(thumb)),
            ("directionValue", U(1)),
            ("scrollConstraintId", U(scroll)),
            ("autoSize", B(false)),
        ],
    );
    assert_eq!((track, thumb, bar), (33, 36, 41));
    b
}

/// Finding 1 (nested artboard): a box with a capture Down listener claims
/// the press over a child box holding a NestedArtboard; while held, a batch
/// drops the child box (and in a second run, the claiming box itself). No
/// panic, and from the next frame on the bound machine equals one bound
/// after the drop.
#[test]
fn dropping_a_nested_artboard_under_a_held_claim_does_not_panic() {
    let bytes = claimed_hosted_box(false);
    for dropped in [9u32, 6u32] {
        let batch = [Command::Drop {
            element: ObjectRef::Loaded(dropped),
            exit: None,
        }];
        let early = Live::load(&bytes).expect("the scene loads");
        early.frame(0.0);
        let bound = bind(&early);
        run_frames(&early, &bound);
        press(&bound, 20.0, 20.0, 1);
        early.apply(&batch).expect("the drop applies");
        lift(&bound, 20.0, 20.0, 1);
        run_frames(&early, &bound);

        let late = Live::load(&bytes).expect("the scene loads");
        late.frame(0.0);
        late.apply(&batch).expect("the drop applies");
        let fresh = bind(&late);
        run_frames(&late, &fresh);
        let expected = View::of(&late, &fresh);
        assert_eq!(
            View::of(&early, &bound).difference(&expected),
            None,
            "dropped {dropped}"
        );
    }
}

/// Finding 1 (component list and its rows): an ArtboardComponentList with a
/// live row inside a dropped child box under an active capture claim, and a
/// box dropped inside a row's own artboard instance mid-press. No panic,
/// and from the next frame on the bound machine equals one bound after the
/// drop.
#[test]
fn dropping_a_component_list_under_a_held_claim_does_not_panic() {
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    let bytes = claimed_hosted_box(true);
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(9),
        exit: None,
    }];
    let early = Live::load(&bytes).expect("the scene loads");
    let list = early.loaded(12);
    ArtboardComponentList::mount_keyed_row_occurrence(&list, b"row", 1).expect("a row");
    ArtboardComponentList::commit_keyed_rows_occurrence(&list);
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    press(&bound, 20.0, 20.0, 1);
    early.apply(&batch).expect("the drop applies");
    lift(&bound, 20.0, 20.0, 1);
    run_frames(&early, &bound);

    let late = Live::load(&bytes).expect("the scene loads");
    let late_list = late.loaded(12);
    ArtboardComponentList::mount_keyed_row_occurrence(&late_list, b"row", 1).expect("a row");
    ArtboardComponentList::commit_keyed_rows_occurrence(&late_list);
    late.frame(0.0);
    late.apply(&batch).expect("the drop applies");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// Component list row: dropping a pressed box inside a mounted row's own
/// artboard instance cancels the press cleanly before the drop; no panic,
/// and the row's bound machine equals one bound after the drop.
#[test]
fn dropping_a_box_inside_a_component_list_row_mid_gesture() {
    use crate::live_move_fixture::paint_header;
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("outer")),
            ("width", F(120.0)),
            ("height", F(40.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("holder")), ("parentId", U(0)), ("styleId", U(4))],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("widthKind", U(1)),
            ("width", F(120.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 5
    obj(
        &mut b,
        "ArtboardComponentList",
        &[
            ("name", S("rows")),
            ("parentId", U(3)),
            ("rowArtboardId", U(1)),
        ],
    ); // 6
    obj(&mut b, "StateMachine", &[("name", S("outer_sm"))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    // Artboard 1: row artboard with two clickable boxes "a" (id 6) and "b" (id 11).
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("row_board")),
            ("width", F(120.0)),
            ("height", F(40.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let mut next = 3u64;
    let box_of = |b: &mut Vec<u8>,
                  next: &mut u64,
                  parent: u64,
                  name: &str,
                  w: f32,
                  h: f32,
                  extra: &[(&str, V<'_>)],
                  color: Option<u32>| {
        let id = *next;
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
            ("widthKind", U(1)),
            ("width", F(w)),
            ("heightKind", U(1)),
            ("height", F(h)),
        ];
        css.extend_from_slice(extra);
        obj(b, "LayoutCssStyle", &css);
        *next += 3;
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };
    let row = box_of(
        &mut b,
        &mut next,
        0,
        "row",
        120.0,
        40.0,
        &[("display", U(1))],
        None,
    );
    let a = box_of(
        &mut b,
        &mut next,
        row,
        "a",
        40.0,
        40.0,
        &[],
        Some(fixtures::RED),
    );
    let b_box = box_of(
        &mut b,
        &mut next,
        row,
        "b",
        40.0,
        40.0,
        &[],
        Some(fixtures::GREEN),
    );
    assert_eq!((row, a, b_box, next), (3, 6, 11, 16));
    obj(&mut b, "Event", &[("name", S("a")), ("parentId", U(0))]); // 16
    obj(&mut b, "Event", &[("name", S("b")), ("parentId", U(0))]); // 17
    obj(&mut b, "StateMachine", &[("name", S("row_sm"))]);
    for (target, event) in [(a, 16u64), (b_box, 17u64)] {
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

    let load_with_row = || {
        let live = Live::load(&b).expect("outer loads");
        let list = live.loaded(6);
        ArtboardComponentList::mount_keyed_row_occurrence(&list, b"r0", 1).expect("row");
        ArtboardComponentList::commit_keyed_rows_occurrence(&list);
        live.frame(0.0);
        let row_instance = list
            .with_downcast::<ArtboardComponentList, _>(|list| list.artboard_instance(0))
            .flatten()
            .expect("row instance");
        let row_machine = list
            .with_downcast::<ArtboardComponentList, _>(|list| list.state_machine_instance(0))
            .flatten()
            .expect("row machine");
        (live, row_instance, row_machine)
    };
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    }];
    let (early, early_row, early_row_sm) = load_with_row();
    let outer_sm = bind(&early);
    run_frames(&early, &outer_sm);
    press(&outer_sm, 20.0, 20.0, 1);
    early_row.apply_commands(&batch).expect("row box drops");
    lift(&outer_sm, 20.0, 20.0, 1);
    run_frames(&early, &outer_sm);
    assert_eq!(tap(&early_row_sm, 20.0, 20.0), ["b"], "b took a's place");

    let (late, late_row, _) = load_with_row();
    late_row.apply_commands(&batch).expect("row box drops");
    late.frame(0.0);
    let fresh_outer_sm = bind(&late);
    let fresh_row_sm = late_row.state_machine_at(0).expect("fresh row sm");
    fresh_row_sm.with_instance_mut(|sm| sm.advance_seconds(0.0));
    run_frames(&late, &fresh_outer_sm);
    assert_eq!(tap(&fresh_row_sm, 20.0, 20.0), ["b"]);
    assert_eq!(
        early_row_sm.with_instance(|sm| sm.hit_components_count()),
        fresh_row_sm.with_instance(|sm| sm.hit_components_count())
    );
    let expected = View::of(&late, &fresh_outer_sm);
    assert_eq!(View::of(&early, &outer_sm).difference(&expected), None);
}

/// Finding 2: a scroll bar thumb (and in a second run, its track) is
/// dropped while held; its ScrollBarConstraint ends the thumb drag before
/// it leaves the arena, clearing `is_scroll_bar_dragging` on the surviving
/// ScrollConstraint so the scroll settles and from the next frame on the
/// bound machine equals one bound after the drop.
#[test]
fn dropping_a_scroll_bar_thumb_mid_drag_settles_its_scroll() {
    use crate::mechanical_port::source::advance_flags::AdvanceFlags;
    let bytes = scroller_with_thumb();
    for dropped in [36u32, 33u32] {
        let batch = [Command::Drop {
            element: ObjectRef::Loaded(dropped),
            exit: None,
        }];
        let early = Live::load(&bytes).expect("the scene loads");
        early.frame(0.0);
        let bound = bind(&early);
        run_frames(&early, &bound);
        // Press on the thumb (x 100..120, y 0..40) to start a thumb drag.
        press(&bound, 110.0, 20.0, 1);
        let scroll = early.loaded(12);
        assert!(
            scroll
                .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
                .expect("live scroll"),
            "the thumb press starts a scroll bar drag on S"
        );
        early.apply(&batch).expect("the drop applies");
        lift(&bound, 110.0, 20.0, 1);
        run_frames(&early, &bound);
        assert!(
            !scroll
                .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
                .expect("live scroll"),
            "S is no longer scroll-bar dragging after {dropped} drops"
        );
        let active_after = scroll
            .with_downcast_mut::<ScrollConstraint, _>(|s| {
                s.advance_component(
                    FRAME,
                    AdvanceFlags::ANIMATE | AdvanceFlags::ADVANCE_NESTED | AdvanceFlags::NEW_FRAME,
                )
            })
            .expect("live scroll");
        assert!(
            !active_after,
            "S settles and stops asking for frames after {dropped} drops"
        );

        let late = Live::load(&bytes).expect("the scene loads");
        late.frame(0.0);
        late.apply(&batch).expect("the drop applies");
        let fresh = bind(&late);
        run_frames(&late, &fresh);
        let expected = View::of(&late, &fresh);
        assert_eq!(
            View::of(&early, &bound).difference(&expected),
            None,
            "dropped {dropped}"
        );
    }
}

/// A batch refused at check (`check_commands`) or failing during attach
/// (`apply_creates`, the last step in `apply_batch` that can fail) must
/// have ended no held gesture: a held scroll bar thumb drag stays active
/// and continues scrolling, and a capture claim stays active.
#[test]
fn a_refused_or_failed_batch_ends_no_held_gesture() {
    // 1. Refused at check (DropRoot alongside dropping the held thumb, and
    //    DropCutsReference trying to drop the scroll while its bar survives).
    let bytes = scroller_with_thumb();
    let live = Live::load(&bytes).expect("the scene loads");
    live.frame(0.0);
    let machine = bind(&live);
    run_frames(&live, &machine);
    press(&machine, 110.0, 20.0, 1);
    let scroll = live.loaded(12);
    assert!(
        scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "thumb drag active"
    );
    let err = live
        .apply(&[
            Command::Drop {
                element: ObjectRef::Loaded(36),
                exit: None,
            },
            Command::Drop {
                element: ObjectRef::Loaded(0),
                exit: None,
            },
        ])
        .expect_err("refused at check");
    assert!(matches!(err.problem, BatchProblem::DropRoot), "{err}");
    assert!(
        scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "check refusal ended no thumb drag"
    );
    let cut = live
        .apply(&[Command::Drop {
            element: ObjectRef::Loaded(6),
            exit: None,
        }])
        .expect_err("dropping scroll while bar survives is refused");
    assert!(
        matches!(cut.problem, BatchProblem::DropCutsReference { .. }),
        "{cut}"
    );
    assert!(
        scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "DropCutsReference ended no thumb drag"
    );

    // 2. Fails during `apply_creates` (`BatchProblem::Lifecycle`), the last
    //    step that can fail before `before_batch_changes` runs.
    let mut failing = box_commands(200, ObjectRef::Loaded(3), None, fixtures::RED);
    failing.extend([
        Command::Create {
            id: 205,
            kind: LAYOUT_COMPONENT,
            parent: Some(ObjectRef::Loaded(3)),
            after: Some(ObjectRef::Id(200)),
        },
        Command::Set {
            object: ObjectRef::Id(205),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(203)),
        },
        Command::Drop {
            element: ObjectRef::Loaded(36),
            exit: None,
        },
    ]);
    let lifecycle = live.apply(&failing).expect_err("attach fails");
    assert!(
        matches!(lifecycle.problem, BatchProblem::Lifecycle { .. }),
        "{lifecycle}"
    );
    assert!(
        scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "attach failure ended no thumb drag"
    );
    // The held thumb drag still moves the scroll.
    machine.with_instance_mut(|machine| {
        machine.pointer_move(Vec2D::new(110.0, 50.0), 0.1, 1);
    });
    run_frames(&live, &machine);
    let offset_y = scroll
        .with_downcast::<ScrollConstraint, _>(ScrollConstraint::offset_y)
        .expect("live scroll");
    assert!(
        offset_y < 0.0,
        "held thumb drag still scrolls after refused and failed batches: {offset_y}"
    );
    lift(&machine, 110.0, 50.0, 1);

    // 3. Same for a held capture claim over a NestedArtboard.
    let host_bytes = claimed_hosted_box(false);
    let host_live = Live::load(&host_bytes).expect("the scene loads");
    host_live.frame(0.0);
    let host_machine = bind(&host_live);
    run_frames(&host_live, &host_machine);
    press(&host_machine, 20.0, 20.0, 1);
    host_live
        .apply(&[
            Command::Drop {
                element: ObjectRef::Loaded(9),
                exit: None,
            },
            Command::Drop {
                element: ObjectRef::Loaded(0),
                exit: None,
            },
        ])
        .expect_err("refused at check");
    let mut host_failing = box_commands(300, ObjectRef::Loaded(3), None, fixtures::RED);
    host_failing.extend([
        Command::Create {
            id: 305,
            kind: LAYOUT_COMPONENT,
            parent: Some(ObjectRef::Loaded(3)),
            after: Some(ObjectRef::Id(300)),
        },
        Command::Set {
            object: ObjectRef::Id(305),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(303)),
        },
        Command::Drop {
            element: ObjectRef::Loaded(9),
            exit: None,
        },
    ]);
    let host_err = host_live.apply(&host_failing).expect_err("attach fails");
    assert!(
        matches!(host_err.problem, BatchProblem::Lifecycle { .. }),
        "{host_err}"
    );
    lift(&host_machine, 20.0, 20.0, 1);
    run_frames(&host_live, &host_machine);
}

// ---- Sweep: one test per hit kind and group kind ----

/// Scroll constraint (ViewportDraggableProxy): dropping the scroll's
/// content box while its viewport survives (both mid-drag and mid-wheel
/// scroll with an active scroll latch), and dropping the whole viewport
/// mid-drag. No panic, pointers re-enabled, and before equals after.
#[test]
fn dropping_a_scroll_constraint_mid_drag_and_scroll() {
    // 1. Drop content box (id 6, holding ScrollConstraint 9) mid-drag while
    //    viewport (id 3) survives.
    let bytes = fixtures::scroller();
    for (label, dropped, wheel) in [
        ("content mid-drag", 6u32, false),
        ("content mid-wheel-scroll", 6u32, true),
        ("viewport mid-drag", 3u32, false),
    ] {
        let batch = [Command::Drop {
            element: ObjectRef::Loaded(dropped),
            exit: None,
        }];
        let early = Live::load(&bytes).expect("the scroller loads");
        early.frame(0.0);
        let bound = bind(&early);
        run_frames(&early, &bound);
        if wheel {
            bound.with_instance_mut(|machine| {
                machine.pointer_scroll(
                    Vec2D::new(50.0, 50.0),
                    &ScrollEvent {
                        delta: Vec2D::new(0.0, -20.0),
                        phase: ScrollPhase::Begin,
                        precise: true,
                    },
                    0.0,
                    1,
                );
            });
            assert!(
                bound.with_instance_mut(StateMachineInstance::has_scroll_latch),
                "{label}: scroll latch active"
            );
        } else {
            press(&bound, 50.0, 80.0, 1);
            bound.with_instance_mut(|machine| {
                machine.pointer_move(Vec2D::new(50.0, 40.0), 0.1, 1);
            });
        }
        early.apply(&batch).expect("the drop applies");
        if wheel {
            assert!(
                !bound.with_instance_mut(StateMachineInstance::has_scroll_latch),
                "{label}: scroll latch cleared"
            );
        } else {
            assert!(
                !bound.with_instance(|machine| machine.is_pointer_disabled(1)),
                "{label}: pointer re-enabled after dropped scroll drag"
            );
            lift(&bound, 50.0, 40.0, 1);
        }
        run_frames(&early, &bound);

        let late = Live::load(&bytes).expect("the scroller loads");
        late.frame(0.0);
        late.apply(&batch).expect("the drop applies");
        let fresh = bind(&late);
        run_frames(&late, &fresh);
        let expected = View::of(&late, &fresh);
        assert_eq!(
            View::of(&early, &bound).difference(&expected),
            None,
            "{label}"
        );
    }
}

/// Draggable (authored `ListenerType::Drag` ListenerGroup): dropping a box
/// mid-drag in CSS content clears its drag ownership even though its
/// ListenerGroup stays in the once part; no panic, and before equals after.
#[test]
fn dropping_a_draggable_box_mid_drag() {
    let bytes = claimed_box_over_a_drag();
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    }];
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
        "d is dragging"
    );
    early.apply(&batch).expect("d drops");
    lift(&bound, 30.0, 20.0, 1);
    run_frames(&early, &bound);

    let late = Live::load(&bytes).expect("the scene loads");
    late.frame(0.0);
    late.apply(&batch).expect("d drops");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// Text input mid-selection (`TextInputListenerGroup`): a focused field
/// being dragged to select text is dropped mid-drag. `end_drag` runs while
/// the TextInput is alive, focus clears, no panic, and before equals after.
#[test]
fn dropping_a_text_input_mid_selection() {
    use crate::mechanical_port::source::layout_component::layout_css_mode_tests as css;
    let bytes = css::translated_boxes_in_a_css_box();
    let early = Live::load(&bytes).expect("the scene loads");
    let input_box_slot = early
        .table()
        .iter()
        .position(|object| {
            object.as_ref().is_some_and(|object| {
                object
                    .with(|object| {
                        object
                            .as_component()
                            .is_some_and(|component| component.base.name() == "Input box")
                    })
                    .unwrap_or(false)
            })
        })
        .expect("Input box") as u32;
    let text_input = early
        .table()
        .iter()
        .flatten()
        .find(|object| {
            object
                .with(|o| o.as_text_input().is_some())
                .unwrap_or(false)
        })
        .cloned()
        .expect("TextInput");
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(input_box_slot),
        exit: None,
    }];
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    // Tap once to focus the CSS field, then press and drag to select text.
    press(&bound, 40.0, 20.0, 1);
    lift(&bound, 40.0, 20.0, 1);
    run_frames(&early, &bound);
    assert_eq!(focused(&early).len(), 1, "field is focused");
    press(&bound, 30.0, 20.0, 2);
    bound.with_instance_mut(|machine| {
        machine.pointer_move(Vec2D::new(80.0, 20.0), 0.1, 2);
    });
    assert!(
        text_input
            .with_downcast::<TextInput, _>(TextInput::is_dragging)
            .expect("live text input"),
        "field is mid-selection drag"
    );
    early.apply(&batch).expect("Input box drops");
    lift(&bound, 80.0, 20.0, 2);
    run_frames(&early, &bound);
    assert!(
        focused(&early).is_empty(),
        "focus cleared when field dropped"
    );

    let late = Live::load(&bytes).expect("the scene loads");
    late.frame(0.0);
    late.apply(&batch).expect("Input box drops");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// Focus holder (`FocusData`, `FocusListenerGroup`, `KeyboardListenerGroup`,
/// `SemanticListenerGroup`, `GamepadListenerGroup`): a focused box carrying
/// focus, blur, keyboard, semantic and gamepad listeners is dropped while
/// holding focus. Groups unregister while their records are alive, focus
/// clears cleanly, surviving siblings remain focusable, and before equals
/// after.
#[test]
fn dropping_a_focus_holder_clears_focus_and_unregisters_groups() {
    use crate::mechanical_port::source::{
        focus_data::FocusData,
        semantic::semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
    };
    use V::*;
    let mut b = fixtures::focus_nest([true, true, false], [true, true, false]);
    // focus_nest([true, true, false], [true, true, false]):
    // row=3, a=6 (FocusData=11, SemanticData=12), b=13 (FocusData=18, SemanticData=19),
    // c=20, d=25 (FocusData=30, SemanticData=31).
    let event = 32u64;
    obj(&mut b, "Event", &[("name", S("ev")), ("parentId", U(0))]);
    obj(&mut b, "StateMachine", &[("name", S("focus_sm"))]);
    for target in [6u64, 13u64, 25u64] {
        for kind in [
            ListenerType::Focus,
            ListenerType::Blur,
            ListenerType::Keyboard,
            ListenerType::SemanticAction,
            ListenerType::Gamepad,
        ] {
            obj(&mut b, "StateMachineListener", &[("targetId", U(target))]);
            obj(
                &mut b,
                "ListenerInputType",
                &[("listenerTypeValue", U(kind as u64))],
            );
            obj(&mut b, "ListenerFireEvent", &[("eventId", U(event))]);
        }
    }
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    let setup = || {
        let live = Live::load(&b).expect("focus nest loads");
        let manager = live
            .root
            .with_downcast_mut::<Artboard, _>(Artboard::ensure_focus_manager)
            .expect("live artboard");
        Artboard::build_focus_tree_handle(&live.root, Some(manager.clone()), None);
        let semantics = RuntimeSemanticManagerHandle::new(SemanticManager::new());
        live.instance.build_semantic_tree(Some(semantics), None);
        live.frame(0.0);
        (live, manager)
    };
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(13),
        exit: None,
    }];
    let (early, manager) = setup();
    let bound = bind(&early);
    run_frames(&early, &bound);
    let focus_b = early
        .loaded(18)
        .with_downcast_mut::<FocusData, _>(FocusData::focus_node)
        .expect("b's focus node");
    manager.with_focus_manager_mut(|m| m.set_focus(focus_b));
    assert!(
        manager.with_focus_manager(|m| m.primary_focus().is_some()),
        "b holds focus"
    );
    early.apply(&batch).expect("b drops");
    run_frames(&early, &bound);
    assert!(
        manager.with_focus_manager(|m| m.primary_focus().is_none()),
        "focus cleared when b dropped"
    );
    assert!(
        bound.with_instance_mut(StateMachineInstance::focus_next),
        "surviving focus nodes remain traversable"
    );
    bound.with_instance_mut(StateMachineInstance::clear_focus);
    run_frames(&early, &bound);

    let (late, _) = setup();
    late.apply(&batch).expect("b drops");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// Scripted drawable (`HitScriptedDrawable` + keyboard/gamepad groups):
/// dropping a box holding a scripted drawable with an active scroll latch,
/// capture claim and keyboard/gamepad registrations clears everything while
/// alive, does not panic, and before equals after.
#[test]
fn dropping_a_scripted_drawable_mid_gesture() {
    use crate::mechanical_port::source::scripted::scripted_object::{
        WANTS_GAMEPAD_EVENT_BIT, WANTS_KEYBOARD_INPUT_BIT, WANTS_POINTER_DOWN_BIT,
        WANTS_POINTER_SCROLL_BIT,
    };
    use V::*;
    let mut b = scripted_drawable_with_focus_data();
    // row=3, a=6, b=11, c=16, ScriptedDrawable=21 (in b), FocusData=22 (in 21).
    let event = 23u64;
    obj(&mut b, "Event", &[("name", S("cap")), ("parentId", U(0))]);
    obj(&mut b, "StateMachine", &[("name", S("scripted_sm"))]);
    obj(
        &mut b,
        "StateMachineListener",
        &[("targetId", U(3)), ("phaseValue", U(1))],
    );
    obj(
        &mut b,
        "ListenerInputType",
        &[("listenerTypeValue", U(ListenerType::Down as u64))],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(event))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    let methods = WANTS_POINTER_DOWN_BIT
        | WANTS_POINTER_SCROLL_BIT
        | WANTS_KEYBOARD_INPUT_BIT
        | WANTS_GAMEPAD_EVENT_BIT;
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(11),
        exit: None,
    }];
    let early = Live::load(&b).expect("scene loads");
    script_wants(&early, methods);
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    // Mark scroll_latched and hold a capture claim over row (covering the scripted drawable).
    early
        .loaded(21)
        .with_mut(|object| {
            object
                .as_scripted_drawable_mut()
                .expect("ScriptedDrawable")
                .set_scroll_latched(true);
        })
        .expect("live drawable");
    press(&bound, 60.0, 20.0, 1);
    early.apply(&batch).expect("b with scripted drawable drops");
    lift(&bound, 60.0, 20.0, 1);
    run_frames(&early, &bound);

    let late = Live::load(&b).expect("scene loads");
    script_wants(&late, methods);
    late.frame(0.0);
    late.apply(&batch).expect("b drops");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// A listener whose target was dropped while its own box (and outer
/// container) survives: box "s" (with its own click listener) holds box
/// "b" (with a capture Down listener and a bubble Click listener targeting
/// "b"), plus a Node group whose child box is dropped while the group and
/// outer box survive. Dropping "b" mid-press cancels its listeners and
/// undoes its claim without touching dead objects; surviving "s" hears the
/// next tap, and before equals after.
#[test]
fn dropping_a_listener_target_while_its_host_box_survives() {
    use V::*;
    // box_in_a_box_over_another: row=3, d=6, s=11, b=14 (inside s).
    let mut b = fixtures::box_in_a_box_over_another();
    for name in ["s_click", "b_click", "b_cap"] {
        obj(&mut b, "Event", &[("name", S(name)), ("parentId", U(0))]);
    }
    obj(&mut b, "StateMachine", &[("name", S("targets"))]);
    for (target, kind, event, phase) in [
        (11, ListenerType::Click, 19, 0),
        (14, ListenerType::Click, 20, 0),
        (14, ListenerType::Down, 21, 1),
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
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(14),
        exit: None,
    }];
    let early = Live::load(&b).expect("scene loads");
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    press(&bound, 20.0, 20.0, 1);
    early.apply(&batch).expect("b drops while s survives");
    assert_eq!(
        lift(&bound, 20.0, 20.0, 1),
        ["s_click"],
        "dropped target b reports nothing; surviving box s's press lands"
    );
    run_frames(&early, &bound);
    assert_eq!(
        tap(&bound, 20.0, 20.0),
        ["s_click"],
        "surviving box s hears the next tap"
    );

    let late = Live::load(&b).expect("scene loads");
    late.frame(0.0);
    late.apply(&batch).expect("b drops");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// Text run hit (`HitDrawable` on a `TextValueRun` under a `Text`) and
/// `HitTextStyleRuns`: dropping the box holding the text mid-press cancels
/// the run's listener group while the text and run are alive, with no
/// panic, and before equals after.
#[test]
fn dropping_a_text_run_box_mid_press() {
    use V::*;
    // named_assets(true): picture=6, words=12, Text=17, TextStylePaint=18,
    // Fill=19, SolidColor=20, TextValueRun=21.
    let mut b = fixtures::named_assets(true);
    obj(&mut b, "Event", &[("name", S("run")), ("parentId", U(0))]); // 22
    obj(&mut b, "StateMachine", &[("name", S("text_sm"))]);
    obj(&mut b, "StateMachineListener", &[("targetId", U(21))]);
    obj(
        &mut b,
        "ListenerInputType",
        &[("listenerTypeValue", U(ListenerType::Click as u64))],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(22))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(12),
        exit: None,
    }];
    let early = Live::load(&b).expect("named_assets loads");
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    press(&bound, 48.0, 10.0, 1);
    early.apply(&batch).expect("words box drops");
    assert_eq!(
        lift(&bound, 48.0, 10.0, 1),
        Vec::<String>::new(),
        "dropped text run reports nothing"
    );
    run_frames(&early, &bound);

    let late = Live::load(&b).expect("named_assets loads");
    late.frame(0.0);
    late.apply(&batch).expect("words box drops");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

// ---- Round 3: Value sets on Drawable.drawableFlags (OPAQUE) ----

/// Two overlapping 40 by 40 boxes at (0, 0) in a 100 by 100 artboard: back
/// box A (id 3, optional `Enter` listener firing "a_enter") and front box B
/// (id 6, `Click` listener firing "b_click", starting with `front_flags`).
fn overlapping_click_over_hover(front_flags: u64, with_back: bool) -> Vec<u8> {
    use crate::live_move_fixture::paint_header;
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("opaque_early_out")),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let mut box_at = |b: &mut Vec<u8>, id: u64, name: &str, flags: u64| {
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(0)),
                ("styleId", U(id + 1)),
                ("width", F(40.0)),
                ("height", F(40.0)),
                ("drawableFlags", U(flags)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        obj(
            b,
            "LayoutCssStyle",
            &[
                ("parentId", U(id)),
                ("position", U(2)),
                ("insetLeft", F(0.0)),
                ("insetLeftKind", U(1)),
                ("insetTop", F(0.0)),
                ("insetTopKind", U(1)),
                ("width", F(40.0)),
                ("widthKind", U(1)),
                ("height", F(40.0)),
                ("heightKind", U(1)),
            ],
        );
    };
    box_at(&mut b, 3, "a", 0); // 3, 4, 5
    box_at(&mut b, 6, "b", front_flags); // 6, 7, 8
    obj(
        &mut b,
        "Event",
        &[("name", S("a_enter")), ("parentId", U(0))],
    ); // 9
    obj(
        &mut b,
        "Event",
        &[("name", S("b_click")), ("parentId", U(0))],
    ); // 10
    obj(&mut b, "StateMachine", &[("name", S("sm"))]);
    if with_back {
        obj(&mut b, "StateMachineListener", &[("targetId", U(3))]);
        obj(
            &mut b,
            "ListenerInputType",
            &[("listenerTypeValue", U(ListenerType::Enter as u64))],
        );
        obj(&mut b, "ListenerFireEvent", &[("eventId", U(9))]);
    }
    obj(&mut b, "StateMachineListener", &[("targetId", U(6))]);
    obj(
        &mut b,
        "ListenerInputType",
        &[("listenerTypeValue", U(ListenerType::Click as u64))],
    );
    obj(&mut b, "ListenerFireEvent", &[("eventId", U(10))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    b
}

/// Finding 2 (set OPAQUE): setting `DrawableFlag::OPAQUE` on a front box
/// whose only listener is `Click` (a `SetClass::Value` batch that rebuilds
/// nothing) stops it from early-outing on `pointer_move`, so it returns
/// `HitOpaque` and blocks hover on a back box behind it, matching a machine
/// bound after the batch.
#[test]
fn setting_opaque_on_a_click_box_blocks_hover_behind_it() {
    let bytes = overlapping_click_over_hover(0, true);
    let batch = [made_opaque(ObjectRef::Loaded(6))];

    let early = Live::load(&bytes).expect("scene loads");
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);

    // Before the batch, non-opaque B early-outs on moves and A hears Enter.
    let before = reported(&bound);
    let initial = bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(20.0, 20.0), 0.0, 1));
    assert_eq!(initial, HitResult::Hit);
    assert_eq!(fired_since(&bound, before), ["a_enter"]);
    bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(90.0, 90.0), 0.0, 1));

    let receipt = early.apply(&batch).expect("Value set applies");
    assert!(!receipt.rebuilt, "drawableFlags is SetClass::Value");
    run_frames(&early, &bound);

    let before = reported(&bound);
    let after = bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(20.0, 20.0), 0.0, 1));
    assert_eq!(
        after,
        HitResult::HitOpaque,
        "opaque B must not early-out on move"
    );
    assert_eq!(
        fired_since(&bound, before),
        Vec::<String>::new(),
        "opaque B must block A's Enter listener"
    );
    bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(90.0, 90.0), 0.0, 1));

    let late = Live::load(&bytes).expect("scene loads");
    late.frame(0.0);
    late.apply(&batch).expect("Value set applies");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// Finding 2 (clear OPAQUE): clearing `DrawableFlag::OPAQUE` on a box whose
/// only listener is `Click` (a `SetClass::Value` batch that rebuilds nothing)
/// lets it early-out on `pointer_move` again, returning `HitResult::None`
/// alone and letting hover reach a back box behind it, matching a machine
/// bound after the batch.
#[test]
fn clearing_opaque_on_a_click_box_lets_moves_early_out_and_reach_behind_it() {
    let opaque = u64::from(DrawableFlag::OPAQUE.0);
    let batch = [cleared_opaque(ObjectRef::Loaded(6))];

    // Case 1: B alone returns HitResult::None after OPAQUE is cleared.
    let alone_bytes = overlapping_click_over_hover(opaque, false);
    let early_alone = Live::load(&alone_bytes).expect("scene loads");
    early_alone.frame(0.0);
    let bound_alone = bind(&early_alone);
    run_frames(&early_alone, &bound_alone);
    assert_eq!(
        bound_alone.with_instance_mut(|m| m.pointer_move(Vec2D::new(20.0, 20.0), 0.0, 1)),
        HitResult::HitOpaque
    );
    let receipt = early_alone.apply(&batch).expect("Value set applies");
    assert!(!receipt.rebuilt, "drawableFlags is SetClass::Value");
    run_frames(&early_alone, &bound_alone);
    assert_eq!(
        bound_alone.with_instance_mut(|m| m.pointer_move(Vec2D::new(20.0, 20.0), 0.0, 1)),
        HitResult::None,
        "non-opaque Click-only B must early-out on move"
    );

    let late_alone = Live::load(&alone_bytes).expect("scene loads");
    late_alone.frame(0.0);
    late_alone.apply(&batch).expect("Value set applies");
    let fresh_alone = bind(&late_alone);
    run_frames(&late_alone, &fresh_alone);
    let expected_alone = View::of(&late_alone, &fresh_alone);
    assert_eq!(
        View::of(&early_alone, &bound_alone).difference(&expected_alone),
        None
    );

    // Case 2: B over A lets A's Enter listener fire after OPAQUE is cleared.
    let pair_bytes = overlapping_click_over_hover(opaque, true);
    let early = Live::load(&pair_bytes).expect("scene loads");
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);
    let before = reported(&bound);
    assert_eq!(
        bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(20.0, 20.0), 0.0, 1)),
        HitResult::HitOpaque
    );
    assert_eq!(fired_since(&bound, before), Vec::<String>::new());
    bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(90.0, 90.0), 0.0, 1));

    let receipt = early.apply(&batch).expect("Value set applies");
    assert!(!receipt.rebuilt, "drawableFlags is SetClass::Value");
    run_frames(&early, &bound);
    let before = reported(&bound);
    assert_eq!(
        bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(20.0, 20.0), 0.0, 1)),
        HitResult::Hit
    );
    assert_eq!(fired_since(&bound, before), ["a_enter"]);
    bound.with_instance_mut(|m| m.pointer_move(Vec2D::new(90.0, 90.0), 0.0, 1));

    let late = Live::load(&pair_bytes).expect("scene loads");
    late.frame(0.0);
    late.apply(&batch).expect("Value set applies");
    let fresh = bind(&late);
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);
    assert_eq!(View::of(&early, &bound).difference(&expected), None);
}

/// An ordinary `SetClass::Value` batch (such as `WorldTransformComponent.opacity`,
/// not in `DERIVE_KEPT_VALUE_KEYS`) must not re-derive a bound machine, while
/// setting `Drawable.drawableFlags` (which is in `DERIVE_KEPT_VALUE_KEYS`) does.
#[test]
fn a_value_set_not_kept_by_derive_does_not_rederive_the_machine() {
    let bytes = overlapping_click_over_hover(0, true);
    let opacity_batch = [Command::Set {
        object: ObjectRef::Loaded(6),
        property: key("WorldTransformComponent", "opacity"),
        value: CommandValue::Number(0.5),
    }];

    let live = Live::load(&bytes).expect("scene loads");
    live.frame(0.0);
    let bound = bind(&live);
    run_frames(&live, &bound);

    let derives_before = StateMachineInstance::rederive_count();
    let hit_ptr_before = bound.with_instance(|machine| {
        machine
            .hit_component(0)
            .map(|hit| hit as *const _ as *const ())
            .expect("a hit")
    });

    let receipt = live.apply(&opacity_batch).expect("opacity set applies");
    assert!(!receipt.rebuilt, "opacity is SetClass::Value");
    assert_eq!(
        StateMachineInstance::rederive_count(),
        derives_before,
        "an ordinary Value set must not re-derive the bound machine"
    );
    let hit_ptr_after = bound.with_instance(|machine| {
        machine
            .hit_component(0)
            .map(|hit| hit as *const _ as *const ())
            .expect("a hit")
    });
    assert_eq!(
        hit_ptr_after, hit_ptr_before,
        "hit components stay intact across an ordinary Value set"
    );

    // Setting a Value key the derive keeps (`Drawable.drawableFlags`) does re-derive.
    let opaque_receipt = live
        .apply(&[made_opaque(ObjectRef::Loaded(6))])
        .expect("drawableFlags set applies");
    assert!(!opaque_receipt.rebuilt, "drawableFlags is SetClass::Value");
    assert_eq!(
        StateMachineInstance::rederive_count(),
        derives_before + 1,
        "a Value set in DERIVE_KEPT_VALUE_KEYS re-derives the bound machine once"
    );
}

/// UNIV-8082 finding 2: a text style served before the first batch while every
/// pointer listener's target resolves makes no hit then, yet must still derive
/// its served hit once a later batch drops one of those listeners' targets.
#[test]
fn a_text_style_served_before_a_batch_derives_its_hit_when_the_batch_drops_the_listeners_target() {
    use crate::mechanical_port::source::text::text_style_reference::TextStyleReferenceWeak;

    let bytes = tapped_row();
    let host = Live::load(&bytes).expect("host scene loads");
    let served_text = host.loaded(6);
    let served_style = TextStyleReferenceWeak::Authored(host.loaded(11));

    let served_hit_count = |machine: &RuntimeStateMachineInstanceHandle| -> usize {
        machine.with_instance(|machine| {
            (0..machine.hit_components_count())
                .filter(|&index| {
                    machine
                        .hit_component(index)
                        .and_then(|hit| hit.component().authored_handle())
                        .is_some_and(|handle| handle == served_text)
                })
                .count()
        })
    };

    let early = Live::load(&bytes).expect("early scene loads");
    early.frame(0.0);
    let bound = bind(&early);
    run_frames(&early, &bound);

    // Every pointer listener target (6, 11, 16) currently resolves, so serving
    // a text style before the first batch creates no hit yet.
    bound.with_instance_mut(|machine| machine.serve_text_style_weak(&served_text, &served_style));
    assert_eq!(
        served_hit_count(&bound),
        0,
        "no served hit exists while every listener target resolves"
    );

    let drop_a = [Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    }];
    early.apply(&drop_a).expect("dropping box a applies");

    let late = Live::load(&bytes).expect("late scene loads");
    late.frame(0.0);
    late.apply(&drop_a).expect("dropping box a applies on late");
    let fresh = bind(&late);
    fresh.with_instance_mut(|machine| machine.serve_text_style_weak(&served_text, &served_style));

    assert_eq!(
        served_hit_count(&fresh),
        1,
        "fresh machine derives the served hit for the unresolved listener"
    );
    assert_eq!(
        served_hit_count(&bound),
        served_hit_count(&fresh),
        "a text style served before the first batch must derive its hit once a batch drops a listener's target"
    );

    // On a non-CSS Rive-made file with no command batch, serving a text style
    // must not allocate CommandTree or TreeSources.
    let upstream = std::path::PathBuf::from(
        std::env::var("RIVE_RUNTIME_DIR")
            .unwrap_or_else(|_| "/Users/levi/dev/oss/rive-runtime".to_owned()),
    )
    .join("tests/unit_tests/assets/click_event.riv");
    let rive_bytes = std::fs::read(&upstream).expect("read click_event.riv");
    let rive_live = Live::load(&rive_bytes).expect("click_event.riv loads");
    let rive_sm = rive_live
        .instance
        .default_state_machine()
        .or_else(|| rive_live.instance.state_machine_at(0))
        .expect("click_event.riv state machine");
    rive_sm.with_instance_mut(|machine| machine.serve_text_style_weak(&served_text, &served_style));
    assert!(
        !rive_live.instance.has_command_tree(),
        "serving a text style on a non-CSS Rive-made file must not allocate CommandTree"
    );
    assert!(
        !rive_sm.with_instance(|machine| machine.has_tree_sources()),
        "serving a text style on a non-CSS Rive-made file must not allocate TreeSources"
    );
}

/// UNIV-8096 item 1 (capi-smoke scenario): a standalone state machine and a
/// page player's state machine are both bound to the same artboard instance.
/// When the player's driver applies a command batch, the batch applies and
/// both machines follow it (each equals a machine bound after the batch).
#[test]
fn a_batch_follows_both_a_standalone_machine_and_a_page_players_machine() {
    use crate::ArtboardInstance;
    use crate::page_player::{
        CommandRefusal, DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject,
        SceneWriter, Step,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    struct ApplyOnce {
        batch: Option<Vec<Command>>,
        answer: Rc<RefCell<Option<Result<BatchApplied, CommandRefusal>>>>,
    }
    impl HostDriver for ApplyOnce {
        fn drive(
            &mut self,
            round: DriverRound<'_>,
            scene: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            if round.index == 0
                && let Some(batch) = self.batch.take()
            {
                let res = scene.apply_commands(&SceneObject::root(0), &batch);
                *self.answer.borrow_mut() = Some(res);
            }
            Ok(())
        }
    }

    let bytes = tapped_row();
    let batch = vec![Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    }];

    let early = Live::load(&bytes).expect("early scene loads");
    early.frame(0.0);
    // Standalone machine bound directly to the artboard instance (as in capi_smoke.c).
    let standalone = early
        .instance
        .state_machine_at(0)
        .expect("standalone state machine");
    run_frames(&early, &standalone);

    // PagePlayer bound with its own state machine on the same artboard instance.
    let mut board =
        ArtboardInstance::from_native_handle(early._file.clone(), 0, early.instance.clone());
    let player_sm_wrapper = board
        .state_machine_instance(0)
        .expect("player state machine");
    let player_sm = player_sm_wrapper.native_handle();
    let mut playback = Playback::StateMachine(Box::new(player_sm_wrapper));
    let player = PagePlayer::default();
    let answer = Rc::new(RefCell::new(None));
    player
        .set_driver(Some(Box::new(ApplyOnce {
            batch: Some(batch.clone()),
            answer: answer.clone(),
        })))
        .expect("driver sets");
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
        .expect("player step runs");
    answer
        .borrow_mut()
        .take()
        .expect("driver ran")
        .expect("batch applies with both standalone and player machines bound");
    run_frames(&early, &standalone);
    run_frames(&early, &player_sm);

    let late = Live::load(&bytes).expect("late scene loads");
    late.frame(0.0);
    late.instance
        .apply_commands(&batch)
        .expect("batch applies on late");
    let fresh = late
        .instance
        .state_machine_at(0)
        .expect("fresh state machine");
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);

    assert_eq!(
        View::of(&early, &standalone).difference(&expected),
        None,
        "standalone machine must equal a machine bound after the batch"
    );
    assert_eq!(
        View::of(&early, &player_sm).difference(&expected),
        None,
        "page player's machine must equal a machine bound after the batch"
    );
}

/// UNIV-8096: a state machine bound after the first command batch follows the
/// next command batch on the same instance.
#[test]
fn a_machine_bound_after_the_first_batch_follows_the_next_batch() {
    let bytes = tapped_row();
    let batch1 = [Command::Drop {
        element: ObjectRef::Loaded(16),
        exit: None,
    }];
    let batch2 = [Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    }];

    let early = Live::load(&bytes).expect("early scene loads");
    early.frame(0.0);
    early
        .instance
        .apply_commands(&batch1)
        .expect("first batch applies");
    let bound = early
        .instance
        .state_machine_at(0)
        .expect("machine bound after first batch");
    run_frames(&early, &bound);
    early
        .instance
        .apply_commands(&batch2)
        .expect("second batch applies");
    run_frames(&early, &bound);

    let late = Live::load(&bytes).expect("late scene loads");
    late.frame(0.0);
    late.instance
        .apply_commands(&batch1)
        .expect("first batch applies on late");
    late.instance
        .apply_commands(&batch2)
        .expect("second batch applies on late");
    let fresh = late
        .instance
        .state_machine_at(0)
        .expect("fresh state machine");
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);

    assert_eq!(
        View::of(&early, &bound).difference(&expected),
        None,
        "machine bound after the first batch must follow the next batch"
    );
}

/// UNIV-8096: a state machine dropped before a command batch is not followed
/// and leaves no dangling entry, while a remaining live machine follows it.
#[test]
fn a_machine_dropped_before_a_batch_is_not_followed_and_leaves_no_dangling_entry() {
    let bytes = tapped_row();
    let batch = [Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    }];

    let early = Live::load(&bytes).expect("early scene loads");
    early.frame(0.0);
    let dropped = early
        .instance
        .state_machine_at(0)
        .expect("first state machine");
    let kept = early
        .instance
        .state_machine_at(0)
        .expect("second state machine");
    run_frames(&early, &dropped);
    run_frames(&early, &kept);

    let weak_dropped = dropped.weak_instance();
    drop(dropped);
    assert!(
        weak_dropped.upgrade().is_none(),
        "dropped machine must not upgrade before the batch"
    );

    let rederives_before = StateMachineInstance::rederive_count();
    early
        .instance
        .apply_commands(&batch)
        .expect("batch applies with one dropped and one live machine");
    assert_eq!(
        StateMachineInstance::rederive_count(),
        rederives_before + 1,
        "only the remaining live machine must rederive"
    );
    assert!(
        weak_dropped.upgrade().is_none(),
        "dropped machine must remain dead after the batch"
    );
    run_frames(&early, &kept);

    let late = Live::load(&bytes).expect("late scene loads");
    late.frame(0.0);
    late.instance
        .apply_commands(&batch)
        .expect("batch applies on late");
    let fresh = late
        .instance
        .state_machine_at(0)
        .expect("fresh state machine");
    run_frames(&late, &fresh);
    let expected = View::of(&late, &fresh);

    assert_eq!(
        View::of(&early, &kept).difference(&expected),
        None,
        "remaining live machine must equal a machine bound after the batch"
    );
}

/// UNIV-8096 items 1 and 2: a batch applied to a keyed component-list row
/// follows that row's machine (and any standalone machine bound to that row)
/// through the row artboard's own bound-machine list.
#[test]
fn a_batch_into_a_list_row_follows_the_rows_machine() {
    use crate::live_move_fixture::paint_header;
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    use V::*;

    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("outer")),
            ("width", F(120.0)),
            ("height", F(120.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("holder")), ("parentId", U(0)), ("styleId", U(4))],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("widthKind", U(1)),
            ("width", F(120.0)),
            ("heightKind", U(1)),
            ("height", F(120.0)),
        ],
    ); // 5
    obj(
        &mut b,
        "ArtboardComponentList",
        &[
            ("name", S("rows")),
            ("parentId", U(3)),
            ("rowArtboardId", U(1)),
        ],
    ); // 6
    obj(&mut b, "StateMachine", &[("name", S("outer_sm"))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }

    // Artboard 1: row artboard with two clickable boxes "a" (id 6) and "b" (id 11).
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("row_board")),
            ("width", F(120.0)),
            ("height", F(40.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let mut next = 3u64;
    let box_of = |b: &mut Vec<u8>,
                  next: &mut u64,
                  parent: u64,
                  name: &str,
                  w: f32,
                  h: f32,
                  extra: &[(&str, V<'_>)],
                  color: Option<u32>| {
        let id = *next;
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
            ("widthKind", U(1)),
            ("width", F(w)),
            ("heightKind", U(1)),
            ("height", F(h)),
        ];
        css.extend_from_slice(extra);
        obj(b, "LayoutCssStyle", &css);
        *next += 3;
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };
    let row = box_of(
        &mut b,
        &mut next,
        0,
        "row",
        120.0,
        40.0,
        &[("display", U(1))],
        None,
    );
    let a = box_of(
        &mut b,
        &mut next,
        row,
        "a",
        40.0,
        40.0,
        &[],
        Some(fixtures::RED),
    );
    let b_box = box_of(
        &mut b,
        &mut next,
        row,
        "b",
        40.0,
        40.0,
        &[],
        Some(fixtures::GREEN),
    );
    assert_eq!((row, a, b_box, next), (3, 6, 11, 16));
    obj(&mut b, "Event", &[("name", S("a")), ("parentId", U(0))]); // 16
    obj(&mut b, "Event", &[("name", S("b")), ("parentId", U(0))]); // 17
    obj(&mut b, "StateMachine", &[("name", S("row_sm"))]);
    for (target, event) in [(a, 16u64), (b_box, 17u64)] {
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

    let load_three_rows = || {
        let live = Live::load(&b).expect("outer loads");
        let list = live.loaded(6);
        for key in [b"r0".as_slice(), b"r1", b"r2"] {
            ArtboardComponentList::mount_keyed_row_occurrence(&list, key, 1).expect("row");
        }
        ArtboardComponentList::commit_keyed_rows_occurrence(&list);
        live.frame(0.0);
        let row_instance = list
            .with_downcast::<ArtboardComponentList, _>(|list| list.artboard_instance(1))
            .flatten()
            .expect("row 1 instance");
        let row_machine = list
            .with_downcast::<ArtboardComponentList, _>(|list| list.state_machine_instance(1))
            .flatten()
            .expect("row 1 machine");
        let row_live = live.for_instance(row_instance.clone());
        (live, row_live, row_instance, row_machine)
    };

    let batch = [Command::Drop {
        element: ObjectRef::Loaded(6),
        exit: None,
    }];

    let (_early_outer, early_row_live, early_row, early_row_sm) = load_three_rows();
    let early_row_standalone = early_row
        .state_machine_at(0)
        .expect("standalone machine on row 1");
    run_frames(&early_row_live, &early_row_sm);
    run_frames(&early_row_live, &early_row_standalone);
    early_row
        .apply_commands(&batch)
        .expect("row batch applies to both row machine and standalone machine");
    run_frames(&early_row_live, &early_row_sm);
    run_frames(&early_row_live, &early_row_standalone);

    let (_late_outer, late_row_live, late_row, _) = load_three_rows();
    late_row
        .apply_commands(&batch)
        .expect("row batch applies on late");
    let fresh_row_sm = late_row.state_machine_at(0).expect("fresh row sm");
    run_frames(&late_row_live, &fresh_row_sm);
    let expected = View::of(&late_row_live, &fresh_row_sm);

    assert_eq!(
        View::of(&early_row_live, &early_row_sm).difference(&expected),
        None,
        "list row machine must follow a batch into its row"
    );
    assert_eq!(
        View::of(&early_row_live, &early_row_standalone).difference(&expected),
        None,
        "standalone machine on a list row must follow a batch into that row"
    );
}

#[path = "artboard_commands_press_tests.rs"]
mod press_tests;
