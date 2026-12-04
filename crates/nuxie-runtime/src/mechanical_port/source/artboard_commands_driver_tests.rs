//! Our layer (UNIV-7604, UNIV-7661): a batch applied by a page player's
//! scene writer inside a driver round (`SceneWriter::apply_commands`), the
//! one route a batch takes into a live instance from outside the crate.
use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::ArtboardInstance;
use crate::page_player::{
    CommandRefusal, DriverFault, DriverRound, HostDriver, Output, PagePlayer, Playback,
    SceneObject, SceneWriteError, SceneWriter, Step,
};
use crate::source::generated::animation::{
    any_state_base::AnyStateBase, entry_state_base::EntryStateBase, exit_state_base::ExitStateBase,
    state_machine_base::StateMachineBase, state_machine_layer_base::StateMachineLayerBase,
};

const FRAME: f32 = 1.0 / 60.0;

/// What a driver round answered for a batch.
type Answer = Rc<RefCell<Vec<Result<BatchApplied, CommandRefusal>>>>;

/// What a driver round answered for a reset or a write.
type ResetAnswer = Rc<RefCell<Vec<Result<bool, SceneWriteError>>>>;

/// A batch as a driver hands it to its round: Rust values, or a buffer; or
/// a reset of the object named, or a write of a number to one of its
/// properties.
pub(super) enum Batch {
    Values(Vec<Command>),
    Bytes(Vec<u8>),
    Reset(SceneObject),
    Number(SceneObject, u16, f32),
}

/// A driver that applies each batch it is handed in round 0 of the next
/// step, to `target`, and keeps the answer.
struct Batches {
    target: SceneObject,
    pending: Rc<RefCell<Vec<Batch>>>,
    answers: Answer,
    resets: ResetAnswer,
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
                    Batch::Reset(object) => {
                        self.resets.borrow_mut().push(scene.reset(&object));
                        continue;
                    }
                    Batch::Number(object, property, value) => {
                        let written = scene.set_number(&object, property, value);
                        self.resets.borrow_mut().push(written);
                        continue;
                    }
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
    resets: ResetAnswer,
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
        let resets = Rc::new(RefCell::new(Vec::new()));
        let player = PagePlayer::default();
        let mut page = Self {
            live,
            board,
            playback,
            player,
            pending,
            answers,
            resets,
        };
        page.drive_target(SceneObject::root(0));
        page.step(0.0);
        page
    }

    /// Give the page a driver that applies its batches to `target`.
    fn drive_target(&self, target: SceneObject) {
        self.player
            .set_driver(Some(Box::new(Batches {
                target,
                pending: self.pending.clone(),
                answers: self.answers.clone(),
                resets: self.resets.clone(),
            })))
            .expect("no step is running");
    }

    /// Reset `object` in one step's first round: whether anything was
    /// reset, or why the reset was refused.
    pub(super) fn step_with_reset(
        &mut self,
        object: SceneObject,
    ) -> (Output, Result<bool, SceneWriteError>) {
        self.step_with_write(Batch::Reset(object))
    }

    /// A reset or a write in one step's first round, and its answer.
    fn step_with_write(&mut self, write: Batch) -> (Output, Result<bool, SceneWriteError>) {
        self.pending.borrow_mut().push(write);
        let output = self.step(FRAME);
        let answer = self.resets.borrow_mut().pop().expect("the driver wrote");
        (output, answer)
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
        let answer = self
            .answers
            .borrow_mut()
            .pop()
            .expect("the driver answered");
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
    let (_, bytes) = css_scenes()
        .into_iter()
        .find(|(scene, _)| scene == name)
        .expect("the CSS shape scene is a CSS scene");
    let translation = with_machine(&bytes);
    let element = 3;
    assert!(translation.elements.contains(&element));
    (translation, element)
}

/// The commands that create `element` late, on `live`, a build without it.
fn late_commands(translation: &Translation, live: &Live, element: usize) -> Vec<Command> {
    let within = translation.within(element);
    let made: Vec<bool> = translation
        .all()
        .iter()
        .zip(&within)
        .map(|(all, within)| *all && !within)
        .collect();
    translation
        .commands(&mut live.ids(), &within, &made)
        .expect("the element is commands")
}

/// The page the measuring scene's prelude makes, every element but
/// `element` built by an earlier batch, played on its machine.
fn page_without(translation: &Translation, element: usize, machine: bool) -> Page {
    let live = build_without(translation, element).expect("the scene without the box builds");
    Page::new(live, machine)
}

/// The width of the box made for record `element`.
fn width(page: &Page, element: usize) -> f32 {
    frame_of(&made(page, element)).2
}

/// The object made by command for record `element` on the page.
fn made(page: &Page, element: usize) -> CoreHandle {
    let id = page.live.ids().of(element);
    page.live.object(id)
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
    let late = late_commands(&translation, &page.live, element);
    let (output, answer) = page.step_with(late);
    let receipt = answer.expect("a create applies under a bound machine");
    assert!(receipt.created.contains(&page.live.ids().of(element)));
    assert_eq!(
        output.driver_rounds, 2,
        "the batch is a change: a second round"
    );
    assert_eq!(width(&page, element), 160.0, "measured in its step");

    let whole = build_whole(&translation).expect("the whole build");
    let whole_page = Page::new(whole, true);
    assert_eq!(
        frame_of(&made(&whole_page, element)),
        frame_of(&made(&page, element)),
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
    let batch = with_transition(&translation, &page.live, element);
    page.step_with(batch).1.expect("a create applies");
    let mut widths = vec![width(&page, element)];
    for _ in 0..3 {
        page.step(0.1);
        widths.push(width(&page, element));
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
    let batch = with_transition(&translation, &page.live, element);
    page.step_with(batch).1.expect("a create applies");
    let record = css_record(&translation, &page.live, element);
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
    let mut widths = vec![width(&page, element)];
    for _ in 0..6 {
        page.step(0.1);
        widths.push(width(&page, element));
    }
    assert_eq!(widths.first(), Some(&160.0), "{widths:?}");
    assert!(
        widths.windows(2).all(|pair| pair[0] <= pair[1]) && widths[6] > 160.0 && widths[6] < 200.0,
        "glides: {widths:?}"
    );
}

/// The CSS record of the box at `element`, as made on `live`.
fn css_record(translation: &Translation, live: &Live, element: usize) -> ObjectRef {
    let record = (1..translation.table.len())
        .find(|index| {
            translation.parents[*index] == element
                && translation.table[*index].is_a("LayoutCssStyle")
        })
        .expect("the box has a CSS record");
    translation.reference(&live.ids(), record)
}

/// The batch that creates the measuring scene's box late on `live`, with a
/// linear transition of one second on the box's style.
fn with_transition(translation: &Translation, live: &Live, element: usize) -> Vec<Command> {
    let style = translation.table[element]
        .uint(LayoutComponentBase::STYLE_ID_PROPERTY_KEY)
        .expect("the box has a style") as usize;
    assert!(translation.table[style].is_a("LayoutComponentStyle"));
    let mut batch = late_commands(translation, live, element);
    let style = translation.reference(&live.ids(), style);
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
    let box_ref = translation.reference(&page.live.ids(), element);
    let (output, drop) = page.step_with(vec![Command::Drop {
        element: box_ref,
        exit: None,
    }]);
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
    page.drive_target(SceneObject::nested(
        vec![crate::RuntimeGeometryHitPathSegment {
            artboard_global_id: 0,
            local_id: 999,
        }],
        0,
    ));
    let (_, lost) = page.step_with(Vec::new());
    assert!(matches!(lost, Err(CommandRefusal::Target(_))), "{lost:?}");
    page.drive_target(SceneObject::root(1));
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
            exit: None,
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

/// Ruling 5 (stage 1d): a page reset of the root of an instance that
/// batches created, set, dropped and moved objects in, kept as it is
/// (docs/PORTING.md "Page resets"). Nothing panics. Each object reads its
/// start from the file's object at its table slot: the loaded scroll goes
/// back to the file's offset; the created one, whose slot is past the
/// file's table, reads no source and goes back to (0, 0). Property values
/// are left alone, whoever wrote them: the set opacity stays, the moved box
/// stays where the move put it, the dropped box stays gone and the created
/// box stays.
#[test]
fn a_reset_of_an_edited_instance_reads_the_file_by_slot_and_keeps_the_edits() {
    use crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint;
    let live = Live::load(&fixtures::scroller()).expect("scroller");
    let mut page = Page::new(live, false);
    let opacity = key("LayoutComponent", "opacity");
    let mut batch = box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(6)),
        fixtures::YELLOW,
    );
    batch.extend([
        Command::Create {
            id: 105,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(100)),
            after: Some(ObjectRef::Id(103)),
        },
        Command::Set {
            object: ObjectRef::Loaded(10),
            property: opacity,
            value: CommandValue::Number(0.5),
        },
        Command::Drop {
            element: ObjectRef::Loaded(15),
            exit: None,
        },
        Command::Move {
            id: ObjectRef::Loaded(25),
            parent: ObjectRef::Loaded(6),
            after: None,
        },
    ]);
    page.step_with(batch).1.expect("the batch applies");

    // Scrolling writes the offsets, which a batch cannot.
    let offset = key("ScrollConstraint", "scrollOffsetY");
    let loaded = page.live.loaded(9);
    let created = page.live.object(105);
    for (constraint, y) in [(&loaded, -30.0), (&created, -10.0)] {
        assert!(CoreRegistry::set_double_handle(
            constraint,
            offset.into(),
            y
        ));
    }
    let offset_of = |constraint: &CoreHandle| {
        constraint
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::offset_y)
            .expect("a scroll constraint")
    };
    assert_eq!((offset_of(&loaded), offset_of(&created)), (-30.0, -10.0));

    let (_, changed) = page.step_with_reset(SceneObject::root(0));
    assert_eq!(changed, Ok(true), "the scrolls were reset");
    assert_eq!(offset_of(&loaded), 0.0, "the file's offset");
    assert_eq!(offset_of(&created), 0.0, "no source: (0, 0)");
    let red = page.live.loaded(10);
    assert_eq!(
        CoreRegistry::get_double_handle(&red, opacity.into()),
        Some(0.5),
        "the set opacity stays"
    );
    assert!(
        page.live.table()[15].is_none(),
        "the dropped box stays gone"
    );
    let content = page.live.loaded(6);
    let children = content
        .with(|object| {
            object
                .as_container_component()
                .map(|container| container.children().to_vec())
        })
        .flatten()
        .expect("the content's children");
    let place = |object: &CoreHandle| children.iter().position(|child| child == object);
    assert!(
        place(&page.live.loaded(25)) < place(&red),
        "the moved box stays first"
    );
    assert_eq!(frame_of(&page.live.loaded(25)).1, 0.0, "laid out first");
    assert!(page.live.object(100).is_alive(), "the created box stays");
}

/// UNIV-7695: a batch of value sets on the driver route rebuilds nothing
/// and still counts as a change, so the round's settle lays the new width
/// out in the frame of that step; the same batch again changes nothing and
/// adds no round.
#[test]
fn a_batch_of_value_sets_settles_in_its_driver_round() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut page = Page::new(live, false);
    let width_set = || {
        vec![Command::Set {
            object: ObjectRef::Loaded(8),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(60.0),
        }]
    };
    let rebuilds = Artboard::rebuilds();
    let (output, answer) = page.step_with(width_set());
    let receipt = answer.expect("a set applies");
    assert_eq!((receipt.written, receipt.rebuilt), (1, false));
    assert_eq!(
        Artboard::rebuilds(),
        rebuilds,
        "a value set runs no rebuild"
    );
    assert_eq!(
        output.driver_rounds, 2,
        "the set is a change: a second round"
    );
    assert_eq!(
        frame_of(&page.live.loaded(6)).2,
        60.0,
        "laid out in its step"
    );
    assert_eq!(frame_of(&page.live.loaded(11)).0, 60.0);

    let (output, answer) = page.step_with(width_set());
    assert_eq!(answer.expect("applies").written, 0, "the value is held");
    assert_eq!(output.driver_rounds, 1, "an equal set is no change");
}

// ---- A blend the scene writer writes ----

/// What a driver round answered for each unsigned write.
type WriteAnswers = Rc<RefCell<Vec<Result<bool, SceneWriteError>>>>;

/// A driver that writes each pending (local id, key, value) by the scene
/// writer's `set_unsigned` in round 0 of the next step, and keeps the
/// answers.
struct UnsignedWrites {
    pending: Rc<RefCell<Vec<(usize, u16, u32)>>>,
    answers: WriteAnswers,
}

impl HostDriver for UnsignedWrites {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0 {
            let writes: Vec<_> = self.pending.borrow_mut().drain(..).collect();
            for (object, key, value) in writes {
                let answer = scene.set_unsigned(&SceneObject::root(object), key, value);
                self.answers.borrow_mut().push(answer);
            }
        }
        Ok(())
    }
}

/// Hand `writes` to a driver on `page` and take one step: the driver
/// writes them in that step's first round. What it answered for each.
fn write_unsigned(
    page: &mut Page,
    writes: Vec<(usize, u16, u32)>,
) -> Vec<Result<bool, SceneWriteError>> {
    let answers: WriteAnswers = Rc::new(RefCell::new(Vec::new()));
    page.player
        .set_driver(Some(Box::new(UnsignedWrites {
            pending: Rc::new(RefCell::new(writes)),
            answers: answers.clone(),
        })))
        .expect("no step is running");
    page.step(FRAME);
    answers.take()
}

/// A blend the scene writer writes to an object draws as the same object
/// loaded with that blend: the drawable's blend reaches its paints and a
/// paint's own blend reaches its render paint (UNIV-7695).
#[test]
fn a_blend_the_scene_writer_writes_draws_as_one_created_with_it() {
    let mut different = Vec::new();
    for write in blend_writes() {
        let live = Live::load(&fixtures::blended(&write.before, &[])).expect("blended");
        let mut page = Page::new(live, false);
        page.live.frame(0.0);
        let answers = write_unsigned(
            &mut page,
            vec![(write.object as usize, write.key, write.value)],
        );
        assert_eq!(answers, [Ok(true)], "{}", write.name);
        if let Some(difference) =
            first_difference(&blended_snapshots(&write.after), &page.live.snapshots())
        {
            different.push(format!("{}: {difference}", write.name));
        }
    }
    assert!(different.is_empty(), "{different:#?}");
}

/// The scene writer refuses a blend value no blend reader takes, on a
/// drawable and on a paint, as a batch does (`ValueOutOfRange`): the
/// readers panic on any other value. Inherit is a paint's value only.
#[test]
fn the_scene_writer_refuses_a_blend_no_reader_takes() {
    use crate::mechanical_port::source::generated::{
        drawable_base::DrawableBase, shapes::paint::shape_paint_base::ShapePaintBase,
    };
    let live = Live::load(&fixtures::blended(&[], &[])).expect("blended");
    let mut page = Page::new(live, false);
    let drawable = DrawableBase::BLEND_MODE_VALUE_PROPERTY_KEY;
    let paint = ShapePaintBase::BLEND_MODE_VALUE_PROPERTY_KEY;
    let answers = write_unsigned(
        &mut page,
        vec![
            (8, drawable, 99),
            (8, drawable, INHERIT),
            (11, paint, 99),
            (11, paint, 4),
        ],
    );
    assert_eq!(answers, [Err(SceneWriteError::InvalidValue); 4]);
}

/// A reset rebuilds a scroll's physics as the scroll first took it. A scroll
/// constraint a batch created reads no source, so it copies the file's
/// physics at its own `physicsId` again, as its create copied it
/// (`physics_named`): after a reset it drags, flings, overscrolls and
/// springs back as it did before, on a fresh copy.
#[test]
fn a_reset_gives_a_created_scroll_the_file_s_physics_again() {
    use crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint;
    let live = Live::load(&fixtures::scroller_with_physics(false)).expect("the view");
    let mut page = Page::new(live, false);
    page.step_with(created_scroll(Some(0)))
        .1
        .expect("the scroll is created");
    let scroll = page.live.object(103);
    let physics_of = || {
        scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
            .flatten()
    };
    let first = scroll_script(&page.live, &scroll);
    let ran = physics_of().expect("the created scroll runs the file's physics");

    let (_, reset) = page.step_with_reset(SceneObject::created(Vec::new(), Vec::new(), 103));
    assert_eq!(reset, Ok(true), "the scroll had moved");
    let rebuilt = physics_of().expect("a reset keeps the created scroll's physics");
    assert!(rebuilt != ran, "a fresh copy");
    assert_eq!(scroll_script(&page.live, &scroll), first);
}

/// A driver names an object a batch created by the id the batch gave it
/// (`SceneObject::created`), an id above `u32::MAX` included: a write
/// reaches that object, as a write by local id reaches a loaded one. Once a
/// batch drops it, the id names nothing, as an id never given names
/// nothing, and the instance's mark still holds it.
#[test]
fn a_created_object_is_named_by_its_id_until_it_is_dropped() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut page = Page::new(live, false);
    let id: CommandId = (1 << 32) + 7;
    page.step_with(box_commands(
        id,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        fixtures::YELLOW,
    ))
    .1
    .expect("the box is created");
    let opacity = key("LayoutComponent", "opacity");
    let opacity_of = |object: &CoreHandle| CoreRegistry::get_double_handle(object, opacity.into());
    let created = SceneObject::created(Vec::new(), Vec::new(), id);
    let write = |object: &SceneObject| Batch::Number(object.clone(), opacity, 0.25);

    assert_eq!(page.step_with_write(write(&created)).1, Ok(true));
    assert_eq!(opacity_of(&page.live.object(id)), Some(0.25));
    assert_eq!(
        page.step_with_write(write(&SceneObject::root(6))).1,
        Ok(true)
    );
    assert_eq!(opacity_of(&page.live.loaded(6)), Some(0.25));
    let never = SceneObject::created(Vec::new(), Vec::new(), id + 100);
    assert_eq!(
        page.step_with_write(write(&never)).1,
        Err(SceneWriteError::NotFound)
    );

    page.step_with(vec![Command::Drop {
        element: ObjectRef::Id(id),
        exit: None,
    }])
    .1
    .expect("the box is dropped");
    assert_eq!(
        page.step_with_write(write(&created)).1,
        Err(SceneWriteError::NotFound)
    );
    assert_eq!(
        page.live
            .instance
            .with_artboard(|artboard| artboard.command_id_mark()),
        Some(id + 4),
        "the mark holds the box's last id"
    );
}
