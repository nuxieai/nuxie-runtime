//! Our layer (UNIV-7604, UNIV-7661): a batch applied by a page player's
//! scene writer inside a driver round (`SceneWriter::apply_commands`), the
//! one route a batch takes into a live instance from outside the crate.
use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::ArtboardInstance;
use crate::page_player::{
    CommandRefusal, DriverFault, DriverRound, HostDriver, Output, PagePlayer, Playback,
    SceneObject, SceneWriter, Step,
};
use crate::source::generated::animation::{
    any_state_base::AnyStateBase, entry_state_base::EntryStateBase,
    exit_state_base::ExitStateBase, state_machine_base::StateMachineBase,
    state_machine_layer_base::StateMachineLayerBase,
};

const FRAME: f32 = 1.0 / 60.0;

/// What a driver round answered for a batch.
type Answer = Rc<RefCell<Vec<Result<BatchApplied, CommandRefusal>>>>;

/// A batch as a driver hands it to its round: Rust values, or a buffer.
pub(super) enum Batch {
    Values(Vec<Command>),
    Bytes(Vec<u8>),
}

/// A driver that applies each batch it is handed in round 0 of the next
/// step, to `target`, and keeps the answer.
struct Batches {
    target: SceneObject,
    pending: Rc<RefCell<Vec<Batch>>>,
    answers: Answer,
}

impl HostDriver for Batches {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0 {
            let batches: Vec<_> = self.pending.borrow_mut().drain(..).collect();
            for batch in batches {
                let answer = match batch {
                    Batch::Values(commands) => scene.apply_commands(&self.target, &commands),
                    Batch::Bytes(bytes) => scene.apply_command_buffer(&self.target, &bytes),
                };
                self.answers.borrow_mut().push(answer);
            }
        }
        Ok(())
    }
}

/// An instance played by a page player, on a state machine bound to it
/// when `machine`, as every page with a machine binds its root.
pub(super) struct Page {
    pub(super) live: Live,
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
    pending: Rc<RefCell<Vec<Batch>>>,
    answers: Answer,
}

impl Page {
    pub(super) fn new(live: Live, machine: bool) -> Self {
        let mut board =
            ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
        let playback = if machine {
            Playback::StateMachine(Box::new(
                board.state_machine_instance(0).expect("the state machine"),
            ))
        } else {
            Playback::StaticArtboard
        };
        let pending = Rc::new(RefCell::new(Vec::new()));
        let answers = Rc::new(RefCell::new(Vec::new()));
        let player = PagePlayer::default();
        player
            .set_driver(Some(Box::new(Batches {
                target: SceneObject::root(0),
                pending: pending.clone(),
                answers: answers.clone(),
            })))
            .expect("no step is running");
        let mut page = Self {
            live,
            board,
            playback,
            player,
            pending,
            answers,
        };
        page.step(0.0);
        page
    }

    pub(super) fn step(&mut self, elapsed_seconds: f32) -> Output {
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

    /// Hand `batch` to the driver and take one step: the driver applies it
    /// in that step's first round.
    pub(super) fn step_with(
        &mut self,
        batch: Vec<Command>,
    ) -> (Output, Result<BatchApplied, CommandRefusal>) {
        self.step_with_batch(Batch::Values(batch))
    }

    /// `step_with`, the batch handed as a buffer.
    pub(super) fn step_with_bytes(
        &mut self,
        bytes: Vec<u8>,
    ) -> (Output, Result<BatchApplied, CommandRefusal>) {
        self.step_with_batch(Batch::Bytes(bytes))
    }

    fn step_with_batch(&mut self, batch: Batch) -> (Output, Result<BatchApplied, CommandRefusal>) {
        self.pending.borrow_mut().push(batch);
        let output = self.step(FRAME);
        let answer = self.answers.borrow_mut().pop().expect("the driver answered");
        (output, answer)
    }
}

/// `bytes` translated, with a state machine (one layer, its three states)
/// written after its one artboard, so a page player can bind a machine to
/// the prelude's instance.
fn with_machine(bytes: &[u8]) -> Translation {
    let riv = read_riv(bytes).expect("the scene reads");
    let artboards = riv
        .records
        .iter()
        .filter(|record| record.kind == ArtboardBase::TYPE_KEY)
        .count();
    assert_eq!(artboards, 1, "the machine goes after the one artboard");
    let mut translation = translate(bytes).expect("the scene translates");
    for kind in [
        StateMachineBase::TYPE_KEY,
        StateMachineLayerBase::TYPE_KEY,
        EntryStateBase::TYPE_KEY,
        AnyStateBase::TYPE_KEY,
        ExitStateBase::TYPE_KEY,
    ] {
        Record {
            kind,
            props: Vec::new(),
        }
        .write(&mut translation.prelude, |_, value| value);
    }
    translation
}

/// The scene whose box (element 3) measures a shape drawn twice as wide as
/// its path (`a_box_measures_a_new_shape_one_advance_late`), with a machine.
pub(super) fn measuring_scene() -> (Translation, usize) {
    let name = "css_shape_content_is_measured_with_its_path_transform #0";
    let (_, _, bytes) = sources()
        .iter()
        .find(|(_, source, _)| source == name)
        .expect("the CSS shape scene is a source");
    let translation = with_machine(bytes);
    let element = 3;
    assert!(translation.elements.contains(&element));
    (translation, element)
}

/// The commands that create `element` late, on a build without it.
fn late_commands(translation: &Translation, element: usize) -> Vec<Command> {
    let within = translation.within(element);
    let made: Vec<bool> = translation
        .all()
        .iter()
        .zip(&within)
        .map(|(all, within)| *all && !within)
        .collect();
    translation
        .commands(&within, &made)
        .expect("the element is commands")
}

/// The page the measuring scene's prelude makes, every element but
/// `element` built by an earlier batch, played on its machine.
fn page_without(translation: &Translation, element: usize, machine: bool) -> Page {
    let live = build_without(translation, element).expect("the scene without the box builds");
    Page::new(live, machine)
}

/// The width of the box with the command id `id`.
fn width(page: &Page, id: u32) -> f32 {
    frame_of(&page.live.object(id)).2
}

/// UNIV-7661: a box created inside a driver round, holding a shape whose
/// path transform doubles its width, has its measured size in the frame of
/// the step that created it, on a page played on a machine bound to its
/// root. The round counts the batch as a change, so the round's settle lays
/// the box out again once the shape's transforms are known. A page that
/// had the box from the start shows the same size after its first step.
#[test]
fn a_box_created_in_a_driver_round_takes_its_measured_size_in_that_step() {
    let (translation, element) = measuring_scene();
    let mut page = page_without(&translation, element, true);
    let (output, answer) = page.step_with(late_commands(&translation, element));
    let receipt = answer.expect("a create applies under a bound machine");
    assert!(receipt.created.contains(&(element as u32)));
    assert_eq!(output.driver_rounds, 2, "the batch is a change: a second round");
    assert_eq!(width(&page, element as u32), 160.0, "measured in its step");

    let whole = build_whole(&translation).expect("the whole build");
    let whole_page = Page::new(whole, true);
    assert_eq!(
        frame_of(&whole_page.live.object(element as u32)),
        frame_of(&page.live.object(element as u32)),
        "as a page that had it from the start"
    );
}

/// UNIV-7661: a box created inside a driver round with a layout transition
/// on its style appears at its measured size and does not glide there from
/// the size measured before its shape's transforms were known. A transition
/// glides a box that layout moves or resizes; appearing is neither. Without
/// the created box's mark its widths were 80, 80, 88, 96: the round's
/// second settle pass started a glide from the first pass's 80.
#[test]
fn a_box_created_in_a_driver_round_with_a_transition_does_not_glide_from_a_stale_size() {
    let (translation, element) = measuring_scene();
    let mut page = page_without(&translation, element, true);
    page.step_with(with_transition(&translation, element))
        .1
        .expect("a create applies");
    let mut widths = vec![width(&page, element as u32)];
    for _ in 0..3 {
        page.step(0.1);
        widths.push(width(&page, element as u32));
    }
    assert_eq!(widths, [160.0; 4], "no glide from the stale size");
}

/// After the step that created it, a created box with a transition glides
/// as any box does: the mark ends with the step's drive. Its width written
/// by a later batch eases from 160 to 200 over its one second.
#[test]
fn a_box_created_in_a_driver_round_glides_once_its_step_has_settled() {
    let (translation, element) = measuring_scene();
    let mut page = page_without(&translation, element, true);
    page.step_with(with_transition(&translation, element))
        .1
        .expect("a create applies");
    let record = css_record(&translation, element);
    page.step_with(vec![
        Command::Set {
            object: record,
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: record,
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(200.0),
        },
    ])
    .1
    .expect("the set applies");
    let mut widths = vec![width(&page, element as u32)];
    for _ in 0..6 {
        page.step(0.1);
        widths.push(width(&page, element as u32));
    }
    assert_eq!(widths.first(), Some(&160.0), "{widths:?}");
    assert!(
        widths.windows(2).all(|pair| pair[0] <= pair[1]) && widths[6] > 160.0 && widths[6] < 200.0,
        "glides: {widths:?}"
    );
}

/// The CSS record of the box at `element`.
fn css_record(translation: &Translation, element: usize) -> ObjectRef {
    let record = (1..translation.table.len())
        .find(|index| {
            translation.parents[*index] == element
                && translation.table[*index].is_a("LayoutCssStyle")
        })
        .expect("the box has a CSS record");
    translation.reference(record)
}

/// The batch that creates the measuring scene's box late, with a linear
/// transition of one second on the box's style.
fn with_transition(translation: &Translation, element: usize) -> Vec<Command> {
    let style = translation.table[element]
        .uint(LayoutComponentBase::STYLE_ID_PROPERTY_KEY)
        .expect("the box has a style") as usize;
    assert!(translation.table[style].is_a("LayoutComponentStyle"));
    let mut batch = late_commands(translation, element);
    let style = translation.reference(style);
    for (property, value) in [
        ("animationStyleType", CommandValue::Unsigned(2)),
        ("interpolationType", CommandValue::Unsigned(1)),
        ("interpolationTime", CommandValue::Number(1.0)),
    ] {
        batch.push(Command::Set {
            object: style,
            property: key("LayoutComponentStyle", property),
            value,
        });
    }
    batch
}

/// A batch on the driver route answers the engine's refusals as values: a
/// drop and a move are refused while the page's machine is bound to its
/// root (until stage 2), a target that leads nowhere is refused before any
/// command is read, and a target naming an object other than an artboard is
/// not an instance. Nothing changes and no round is added.
#[test]
fn a_page_on_a_machine_refuses_drops_and_moves_and_a_target_that_is_no_instance() {
    let (translation, element) = measuring_scene();
    let whole = build_whole(&translation).expect("the whole build");
    let mut page = Page::new(whole, true);
    let box_ref = translation.reference(element);
    let (output, drop) = page.step_with(vec![Command::Drop { element: box_ref }]);
    assert_eq!(
        drop,
        Err(CommandRefusal::Batch(BatchError {
            command: 0,
            problem: BatchProblem::DropWhileStateMachineBound,
        }))
    );
    assert_eq!(output.driver_rounds, 1, "a refused batch is no change");
    let (_, moved) = page.step_with(vec![Command::Move {
        id: box_ref,
        parent: ObjectRef::Loaded(0),
        after: None,
    }]);
    assert_eq!(
        moved,
        Err(CommandRefusal::Batch(BatchError {
            command: 0,
            problem: BatchProblem::MoveWhileStateMachineBound,
        }))
    );
    page.player
        .set_driver(Some(Box::new(Batches {
            target: SceneObject::nested(
                vec![crate::RuntimeGeometryHitPathSegment {
                    artboard_global_id: 0,
                    local_id: 999,
                }],
                0,
            ),
            pending: page.pending.clone(),
            answers: page.answers.clone(),
        })))
        .expect("no step is running");
    let (_, lost) = page.step_with(Vec::new());
    assert!(matches!(lost, Err(CommandRefusal::Target(_))), "{lost:?}");
    page.player
        .set_driver(Some(Box::new(Batches {
            target: SceneObject::root(1),
            pending: page.pending.clone(),
            answers: page.answers.clone(),
        })))
        .expect("no step is running");
    let (_, not_an_instance) = page.step_with(Vec::new());
    assert_eq!(
        not_an_instance,
        Err(CommandRefusal::Batch(BatchError {
            command: 0,
            problem: BatchProblem::NotAnInstance,
        }))
    );
}

/// On a page with no machine bound (a static page), the driver route takes
/// every command: a box dropped and another moved in one batch, applied in
/// the round and laid out by its settle, in the frame of that step.
#[test]
fn a_static_page_takes_drops_and_moves_in_a_driver_round() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut page = Page::new(live, false);
    let (output, answer) = page.step_with(vec![
        Command::Drop {
            element: ObjectRef::Loaded(6),
        },
        Command::Move {
            id: ObjectRef::Loaded(16),
            parent: ObjectRef::Loaded(3),
            after: None,
        },
    ]);
    let receipt = answer.expect("applies with no machine bound");
    assert_eq!(receipt.moved, [ObjectRef::Loaded(16)]);
    assert!(receipt.dropped.contains(&ObjectRef::Loaded(6)));
    assert_eq!(output.driver_rounds, 2);
    assert!(page.live.table()[6].is_none(), "a is gone");
    assert_eq!(frame_of(&page.live.loaded(16)).0, 0.0, "c leads the row");
    assert_eq!(frame_of(&page.live.loaded(11)).0, 40.0, "b follows it");
}
