//! Named steps between two rows of a driver page (docs/live-moves.md, Steps
//! on a driver page). The page's keyed list "rows" is marked `isPageRows`,
//! a driver mounts its rows by key from Screen A or Screen B, and a step
//! names its two rows by key: `step_begin_between` and `step_end_between`.
//! The step's from and to artboards name its kind, so the same component
//! twice is two rows, and the step reads its flight records from the upper
//! row alone, the one later in the list's order.
//!
//! Oracle: the same flights on a `screens` page (tests/live_moves.rs), whose
//! records the compiler writes on the upper Screen; each row's own instance,
//! which holds its own copy of every element and record; and the list's
//! order, in which a later row draws above an earlier one.
use std::cell::RefCell;
use std::rc::Rc;

use nuxie_render_api::{PersistentFactory, RecordingFactory};
use nuxie_runtime::live_move::{LiveMoves, records::LiveFlight, screens};
use nuxie_runtime::live_move_fixture::{
    self as fixture, CARRY_COLOR, CARRY_EDIT, CARRY_KEYED, CARRY_OTHER_COLOR, CARRY_RECT,
    DRIVER_A as A, DRIVER_B as B, DRIVER_ROWS, DriverCarry, DriverCarryIds, DriverPage,
};
use nuxie_runtime::page_player::{
    self, DriverFault, DriverRound, ErrorKind, HostDriver, PagePlayer, Playback, SceneObject,
    SceneWriter, Step,
};
use nuxie_runtime::source::{
    artboard_component_list::ArtboardComponentList, generated::core_registry::CoreRegistry,
    nested_artboard::NestedArtboard,
};
use nuxie_runtime::{
    Artboard, ArtboardInstance, CoreHandle, File, RuntimeArtboardInstanceHandle,
    RuntimeFactoryHandle, RuntimeFileHandle, RuntimeGeometryHitPathSegment, RuntimeListRowKey,
    RuntimeOwnedViewModelHandle, hosted_scene, source,
};
use page_player::SceneWriteError;

/// The fills of the units: A's version, and B's.
const RED: u32 = 0xff0000;
const BLUE: u32 = 0x0000ff;
/// A flight record's progress and fade.
const PROGRESS: i32 = 62033;
const FADE: i32 = 62036;
/// A layout component's opacity.
const OPACITY: i32 = 18;

/// Writes a driver makes in round 0 of the next step.
type Write = Box<dyn FnOnce(&mut SceneWriter<'_>)>;

/// A driver that makes the queued writes in round 0 of each step.
struct Writes(Rc<RefCell<Vec<Write>>>);

impl HostDriver for Writes {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0 {
            for write in self.0.take() {
                write(scene);
            }
        }
        Ok(())
    }
}

/// The page's list as a driver names it.
fn rows_list() -> SceneObject {
    SceneObject::root(DRIVER_ROWS)
}

fn val(h: &CoreHandle, key: i32) -> f32 {
    CoreRegistry::get_double_handle(h, key).unwrap()
}

fn set(h: &CoreHandle, key: i32, v: f32) {
    assert!(CoreRegistry::set_double_handle(h, key, v));
}

fn close(a: f32, b: f32) {
    assert!((a - b).abs() < 0.002, "expected {b}, got {a}");
}

/// The instance a placement holds.
fn holds(slot: &CoreHandle) -> CoreHandle {
    slot.with(|o| o.as_nested_artboard().unwrap().artboard_instance_default())
        .flatten()
        .expect("the placement holds an instance")
        .core_handle()
}

/// The keyed box a placement is in: the element that flies.
fn box_of(slot: &CoreHandle) -> CoreHandle {
    slot.with(|o| o.component_parent_handle())
        .flatten()
        .unwrap()
}

/// A row's flight records.
fn records_of(row: &RuntimeArtboardInstanceHandle) -> Vec<CoreHandle> {
    row.with_artboard(|b| b.find_all_handles::<LiveFlight>())
}

fn key_of(record: &CoreHandle) -> u32 {
    record
        .with_downcast::<LiveFlight, _>(|r| r.values.key)
        .unwrap()
}

fn refused<T: std::fmt::Debug>(result: Result<T, page_player::Error>) -> ErrorKind {
    result.expect_err("refused").kind
}

/// Left, top, width and height.
fn bounds_of(points: &[source::math::vec2d::Vec2D]) -> [f32; 4] {
    let low = |of: fn(&source::math::vec2d::Vec2D) -> f32| {
        points.iter().map(of).fold(f32::INFINITY, f32::min)
    };
    let high = |of: fn(&source::math::vec2d::Vec2D) -> f32| {
        points.iter().map(of).fold(f32::NEG_INFINITY, f32::max)
    };
    let (left, top) = (low(|p| p.x), low(|p| p.y));
    [left, top, high(|p| p.x) - left, high(|p| p.y) - top]
}

fn import(bytes: &[u8]) -> (RuntimeFileHandle, PersistentFactory<RecordingFactory>) {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .expect("the fixture imports");
    (file, factory)
}

fn imports(bytes: &[u8]) -> bool {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    File::import(
        bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .is_some()
}

/// A driver page played by a page player, with a driver that mounts,
/// removes, moves and writes rows between steps.
struct DriverScene {
    _file: RuntimeFileHandle,
    factory: PersistentFactory<RecordingFactory>,
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
    writes: Rc<RefCell<Vec<Write>>>,
    moves: LiveMoves,
}

impl DriverScene {
    /// `kind`'s driver page with a row mounted from the artboard beside
    /// each key, in order, in its first step.
    fn new(kind: DriverPage, rows: &[(&'static str, u32)]) -> Self {
        Self::of(&fixture::driver_page_fixture(kind), rows)
    }

    /// The driver page `bytes` holds, with a row mounted from the artboard
    /// beside each key, in order, in its first step.
    fn of(bytes: &[u8], rows: &[(&'static str, u32)]) -> Self {
        let (file, factory) = import(bytes);
        let mut board = ArtboardInstance::from_native(file.clone(), 0).unwrap();
        let machine = board
            .default_state_machine_instance()
            .expect("the page's machine");
        let writes = Rc::<RefCell<Vec<Write>>>::default();
        let player = PagePlayer::default();
        player
            .set_driver(Some(Box::new(Writes(writes.clone()))))
            .expect("no step is running");
        let mut scene = Self {
            _file: file,
            factory,
            board,
            playback: Playback::StateMachine(Box::new(machine)),
            player,
            writes,
            moves: LiveMoves::default(),
        };
        scene.mount(rows);
        assert!(hosted_scene::enabled(&scene.root()), "a driver page");
        scene
    }

    fn root(&self) -> RuntimeArtboardInstanceHandle {
        self.board.native_handle()
    }

    fn write(&self, write: impl FnOnce(&mut SceneWriter<'_>) + 'static) {
        self.writes.borrow_mut().push(Box::new(write));
    }

    fn step(&mut self, elapsed_seconds: f32) {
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
            .expect("the step");
    }

    /// Mount a row for each key, from the artboard beside it, in one step.
    fn mount(&mut self, rows: &[(&'static str, u32)]) {
        let rows = rows.to_vec();
        self.write(move |scene| {
            for (key, artboard) in rows {
                assert_eq!(
                    scene.mount_row_from(&rows_list(), key.as_bytes(), artboard),
                    Ok(true)
                );
            }
        });
        self.step(0.0);
    }

    /// Remove the row mounted by `key`, in the next step.
    fn remove(&mut self, key: &'static str) {
        self.write(move |scene| {
            assert_eq!(scene.remove_row(&rows_list(), key.as_bytes()), Ok(true));
        });
        self.step(0.0);
    }

    fn list(&self) -> CoreHandle {
        self.root()
            .with_artboard(|b| b.find_handle::<ArtboardComponentList>("rows"))
            .expect("the page's list")
    }

    /// The keys of the list's rows, in order.
    fn keys(&self) -> Vec<String> {
        self.list()
            .with_downcast::<ArtboardComponentList, _>(|list| {
                list.row_keys()
                    .into_iter()
                    .map(|key| String::from_utf8_lossy(key).into_owned())
                    .collect()
            })
            .unwrap()
    }

    /// The row mounted by `key`.
    fn row(&self, key: &str) -> RuntimeArtboardInstanceHandle {
        self.list()
            .with_downcast::<ArtboardComponentList, _>(|list| {
                let place = list
                    .row_keys()
                    .iter()
                    .position(|row| *row == key.as_bytes())?;
                list.artboard_instance(place as i32)
            })
            .flatten()
            .unwrap_or_else(|| panic!("no row {key}"))
    }

    /// The unit's placement on the row mounted by `key`.
    fn slot(&self, key: &str) -> CoreHandle {
        self.row(key)
            .with_artboard(|b| b.find_all_handles::<NestedArtboard>())[0]
            .clone()
    }

    fn begin(
        &mut self,
        outgoing: &str,
        incoming: &str,
        name: &str,
    ) -> Result<(), page_player::Error> {
        self.player.step_begin_between(
            &mut self.board,
            outgoing.as_bytes(),
            incoming.as_bytes(),
            name,
            &[],
            None,
        )
    }

    fn end(
        &mut self,
        outgoing: &str,
        incoming: &str,
        name: &str,
    ) -> Result<(), page_player::Error> {
        self.player.step_end_between(
            &mut self.board,
            outgoing.as_bytes(),
            incoming.as_bytes(),
            name,
            &[],
            None,
        )
    }

    fn sleep(&mut self, key: &str, collapsed: bool) {
        self.player
            .set_keyed_row_collapsed(
                &mut self.board,
                "rows",
                key.as_bytes(),
                collapsed,
                &[],
                None,
            )
            .expect("the row sleeps or wakes");
    }

    /// Each flying copy: its element, its row and its flight record.
    fn lifted(&self) -> Vec<(CoreHandle, CoreHandle, CoreHandle)> {
        self.moves.lifted_records(&self.root())
    }

    fn poisoned(&self) -> bool {
        page_player::is_poisoned(&self.root())
    }

    /// What the page draws of the unit filled with `rgb`, in draw order:
    /// its fill's box on the page, and its opacity.
    fn drawn(&self, rgb: u32) -> Vec<([f32; 4], f32)> {
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.root().draw(&mut renderer);
        let stream = self.factory.borrow().stream();
        nuxie_render_stream::frame_draws(&nuxie_render_stream::stream_ops(&stream).unwrap(), &[])
            .iter()
            .filter(|draw| draw.rgb() == Some(rgb))
            .map(|draw| {
                let points = draw
                    .points
                    .iter()
                    .map(|p| source::math::vec2d::Vec2D::new(p.x, p.y))
                    .collect::<Vec<_>>();
                (bounds_of(&points), draw.opacity())
            })
            .collect()
    }

    fn drawn_once(&self, rgb: u32) -> ([f32; 4], f32) {
        let draws = self.drawn(rgb);
        assert_eq!(draws.len(), 1, "one draw of {rgb:06x}");
        draws[0]
    }

    /// The draw lines of the page, in order.
    fn draw_lines(&self) -> Vec<String> {
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.root().draw(&mut renderer);
        let stream = self.factory.borrow().stream();
        stream
            .lines()
            .filter(|line| line.starts_with("drawPath "))
            .map(str::to_owned)
            .collect()
    }
}

/// Proof 1, from `two_artboard_versions_keep_identity_and_draw_bs_copy_on_top`.
/// Forward t1 from row "a" to row "b", then back with "b" still the upper
/// row: each copy's record is the one its step names, on the upper row, each
/// placement keeps its instance, and B's copy draws on top both ways.
#[test]
fn two_artboard_versions_keep_identity_and_draw_bs_copy_on_top() {
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("a", A), ("b", B)]);
    let (sa, sb) = (s.slot("a"), s.slot("b"));
    let (a, b) = (holds(&sa), holds(&sb));
    for (outgoing, incoming, step, keys) in
        [("a", "b", "t1", [11, 12]), ("b", "a", "back", [13, 14])]
    {
        s.begin(outgoing, incoming, step).expect("the step begins");
        let flights = s.lifted();
        assert_eq!(flights.len(), 2);
        let upper = records_of(&s.row("b"));
        // A's copy is the leaving one of t1, and the arriving one of back.
        for (element, key) in [(box_of(&sa), keys[0]), (box_of(&sb), keys[1])] {
            let record = &flights.iter().find(|f| f.0 == element).unwrap().2;
            assert_eq!(key_of(record), key);
            assert!(upper.contains(record), "read from the upper row");
            set(record, PROGRESS, 0.5);
        }
        assert_eq!(holds(&sa), a);
        assert_eq!(holds(&sb), b);
        s.step(0.0);
        let draws = s.draw_lines();
        assert_eq!(draws.len(), 2, "exactly the two versions draw");
        for (draw, color) in draws.iter().zip(["color=0xffff0000", "color=0xff0000ff"]) {
            assert!(draw.contains(color), "{draw}");
        }
        s.end(outgoing, incoming, step).expect("the step lands");
        assert!(s.lifted().is_empty());
        assert_eq!(holds(&sa), a);
        assert_eq!(holds(&sb), b);
    }
    assert!(!s.poisoned());
}

/// Proof 1, from `two_copies_of_one_key_each_play_their_own_half`: B's
/// entrance, played by the upper row's machine, keys t1's crossfade, the
/// leaving copy its Exit and the arriving copy its Entrance.
#[test]
fn two_copies_of_one_key_each_play_their_own_half() {
    let mut s = DriverScene::new(DriverPage::SameKeyCopies, &[("a", A), ("b", B)]);
    let (sa, sb) = (s.slot("a"), s.slot("b"));
    let (a, b) = (holds(&sa), holds(&sb));
    s.begin("a", "b", "t1").expect("the step begins");
    s.step(0.25);
    let flights = s.lifted();
    assert_eq!(flights.len(), 2);
    for (element, _, record) in &flights {
        let leaving = element == &box_of(&sa);
        assert!(leaving || element == &box_of(&sb));
        close(val(record, FADE), if leaving { 0.75 } else { 0.25 });
        close(val(record, PROGRESS), 0.25);
    }
    s.step(0.75);
    s.end("a", "b", "t1").expect("the step lands");
    assert_eq!(holds(&sa), a);
    assert_eq!(holds(&sb), b);
}

/// Proof 1, from `two_version_fade_multiplies_blended_opacity_at_each_progress`,
/// at one progress: an opacity each element has itself is its copy's own,
/// times the copy's fade, and both copies are where the flight has them.
#[test]
fn two_version_fade_multiplies_own_opacity_at_one_progress() {
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("a", A), ("b", B)]);
    let (rest_a, _) = s.drawn_once(RED);
    let (rest_b, _) = s.drawn_once(BLUE);
    let (sa, sb) = (s.slot("a"), s.slot("b"));
    set(&box_of(&sa), OPACITY, 0.4);
    set(&box_of(&sb), OPACITY, 0.8);
    s.step(0.0);
    s.begin("a", "b", "t1").expect("the step begins");
    let t = 0.25;
    let fades = [((1.0 - t) * 2.0_f32).min(1.0), (t * 2.0_f32).min(1.0)];
    for (element, _, record) in s.lifted() {
        let arriving = element == box_of(&sb);
        set(&record, PROGRESS, t);
        set(&record, FADE, fades[usize::from(arriving)]);
    }
    s.step(0.0);
    for (rgb, own, fade) in [(RED, 0.4, fades[0]), (BLUE, 0.8, fades[1])] {
        let (drawn, opacity) = s.drawn_once(rgb);
        close(opacity, own * fade);
        close(drawn[0], rest_a[0] + (rest_b[0] - rest_a[0]) * t);
    }
    s.end("a", "b", "t1").expect("the step lands");
}

/// Proof 1, from `native_keyframes_drive_a_flight_records_progress`: B's
/// entrance, which the upper row's machine plays, drives the step's
/// records on that row, from the first frame begin applies.
#[test]
fn native_keyframes_drive_the_upper_rows_flight_records() {
    let mut s = DriverScene::new(DriverPage::Keyed, &[("a", A), ("b", B)]);
    s.begin("a", "b", "t1").expect("the step begins");
    let upper = records_of(&s.row("b"));
    let flights = s.lifted();
    assert_eq!(flights.len(), 2);
    for (_, _, record) in &flights {
        assert!(upper.contains(record));
        close(val(record, PROGRESS), 0.0);
    }
    s.step(0.5);
    for (_, _, record) in &flights {
        close(val(record, PROGRESS), 0.5);
    }
    s.end("a", "b", "t1").expect("the step lands");
}

/// Proof 2 and 4. Two rows of one component, "a1" and "a2", with a third
/// row "b" asleep between them. Step `same` flies both copies, each in its
/// own row: every record is the upper row's, a2's, the host plays the
/// flight on a2 alone, so a1's records are untouched, and a2's copy draws
/// on top. "b" is not drawn and not read. Landing leaves every placement's
/// instance and every row in place. The host sleeps a1, then wakes it and
/// moves it just below a2, and `same.reverse` from a2 back to a1 reads its
/// records from a2, the outgoing row and now the upper one; a1's copy is
/// the one it was left with.
#[test]
fn two_rows_of_one_component_fly_each_copy_in_its_own_row() {
    let mut s = DriverScene::new(DriverPage::SameComponent, &[("a1", A), ("b", B), ("a2", A)]);
    s.sleep("b", true);
    s.step(0.0);
    let (r1, r2) = (s.row("a1"), s.row("a2"));
    let (s1, s2) = (s.slot("a1"), s.slot("a2"));
    let (h1, h2) = (holds(&s1), holds(&s2));
    let lower = records_of(&r1);
    let before = lower
        .iter()
        .map(|record| (val(record, PROGRESS), val(record, FADE)))
        .collect::<Vec<_>>();
    let b_records = records_of(&s.row("b"))
        .iter()
        .map(|record| val(record, PROGRESS))
        .collect::<Vec<_>>();

    s.begin("a1", "a2", "same").expect("the step begins");
    let flights = s.lifted();
    assert_eq!(flights.len(), 2, "both copies fly");
    let upper = records_of(&r2);
    for (element, row, record) in &flights {
        let (own_row, key) = if *element == box_of(&s1) {
            (&r1, 21)
        } else {
            assert_eq!(*element, box_of(&s2));
            (&r2, 22)
        };
        assert_eq!(
            *row,
            own_row.core_handle(),
            "each copy flies in its own row"
        );
        assert!(upper.contains(record), "every record is the upper row's");
        assert_eq!(key_of(record), key);
    }
    // The host plays the flight on the upper row's half.
    s.write(|scene| {
        assert_eq!(
            scene.set_row_input_bool(&rows_list(), b"a2", "fly", true),
            Ok(true)
        );
    });
    s.step(0.0);
    s.step(0.25);
    for (element, _, record) in &flights {
        let leaving = *element == box_of(&s1);
        close(val(record, PROGRESS), 0.25);
        close(val(record, FADE), if leaving { 0.75 } else { 0.25 });
    }
    let after = lower
        .iter()
        .map(|record| (val(record, PROGRESS), val(record, FADE)))
        .collect::<Vec<_>>();
    assert_eq!(after, before, "the lower row's records are untouched");
    // Both copies draw where the flight has them, a2's on top; "b" draws
    // nothing.
    let draws = s.drawn(RED);
    assert_eq!(draws.len(), 2);
    close(draws[0].1, 0.75);
    close(draws[1].1, 0.25);
    assert!(s.drawn(BLUE).is_empty(), "the sleeping row is not drawn");
    s.step(0.75);
    s.end("a1", "a2", "same").expect("the step lands");
    assert!(s.lifted().is_empty());
    assert_eq!(holds(&s1), h1);
    assert_eq!(holds(&s2), h2);
    assert_eq!(s.row("a1").core_handle(), r1.core_handle());
    assert_eq!(s.row("a2").core_handle(), r2.core_handle());
    let b_after = records_of(&s.row("b"))
        .iter()
        .map(|record| val(record, PROGRESS))
        .collect::<Vec<_>>();
    assert_eq!(b_after, b_records, "the sleeping row is not read");

    // Back: a1, slept after landing, wakes just below a2.
    s.sleep("a1", true);
    s.step(0.0);
    s.sleep("a1", false);
    s.write(|scene| {
        assert_eq!(scene.move_row(&rows_list(), b"a1", 1), Ok(true));
    });
    s.step(0.0);
    assert_eq!(s.keys(), ["b", "a1", "a2"]);
    assert_eq!(holds(&s1), h1, "a1 wakes as it was left");
    s.begin("a2", "a1", "same.reverse")
        .expect("the reverse begins");
    let flights = s.lifted();
    assert_eq!(flights.len(), 2);
    for (element, row, record) in &flights {
        let (own_row, key) = if *element == box_of(&s2) {
            (&r2, 24)
        } else {
            assert_eq!(*element, box_of(&s1));
            (&r1, 23)
        };
        assert_eq!(*row, own_row.core_handle());
        assert!(upper.contains(record), "read from a2, the upper row");
        assert_eq!(key_of(record), key);
    }
    s.end("a2", "a1", "same.reverse")
        .expect("the reverse lands");
    assert_eq!(holds(&s1), h1);
    assert_eq!(holds(&s2), h2);
    assert!(!s.poisoned());
}

/// Proof 3. Removing a step's row mid-step, the incoming one and then the
/// outgoing one, cancels the step before the next frame: nothing flies,
/// the row left draws its unit at rest, the end is refused, and a nameless
/// step can follow. Removing an asleep third row does nothing to the step.
#[test]
fn removing_either_row_mid_step_cancels_before_the_next_frame() {
    for (gone, left, rgb) in [("b", "a", RED), ("a", "b", BLUE)] {
        let mut s = DriverScene::new(DriverPage::TwoVersions, &[("a", A), ("b", B), ("c", A)]);
        s.sleep("c", true);
        s.step(0.0);
        let (rest, _) = s.drawn_once(rgb);
        s.begin("a", "b", "t1").expect("the step begins");
        for (_, _, record) in s.lifted() {
            set(&record, PROGRESS, 0.5);
        }
        s.step(0.0);
        s.remove("c");
        assert_eq!(s.lifted().len(), 2, "an asleep row left; the step runs on");
        s.remove(gone);
        assert!(s.lifted().is_empty(), "the step cancels in that step");
        let (drawn, opacity) = s.drawn_once(rgb);
        assert_eq!(drawn, rest, "{left} settles at rest");
        close(opacity, 1.0);
        assert_eq!(refused(s.end("a", "b", "t1")), ErrorKind::InvalidArgument);
        assert!(!s.poisoned());
        s.player
            .step_begin_row(&mut s.board, left.as_bytes(), &[], None)
            .expect("a nameless step follows");
        s.player
            .step_end_row(&mut s.board, left.as_bytes(), &[], None)
            .expect("and lands");
    }
}

/// Proof 3. A key removed and mounted again in one round is a new row, so a
/// step holding the old one cancels, its end is refused, and the step can
/// begin again with the new row.
#[test]
fn a_key_removed_and_mounted_again_in_one_round_cancels_the_step() {
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("a", A), ("b", B)]);
    let old = s.row("b").core_handle();
    s.begin("a", "b", "t1").expect("the step begins");
    s.write(|scene| {
        assert_eq!(scene.remove_row(&rows_list(), b"b"), Ok(true));
        assert_eq!(scene.mount_row_from(&rows_list(), b"b", B), Ok(true));
    });
    s.step(0.0);
    assert_ne!(s.row("b").core_handle(), old, "a new row");
    assert!(s.lifted().is_empty(), "the step cancels");
    assert_eq!(refused(s.end("a", "b", "t1")), ErrorKind::InvalidArgument);
    assert!(!s.poisoned());
    s.begin("a", "b", "t1").expect("the new row can arrive");
    assert_eq!(s.lifted().len(), 2);
    s.end("a", "b", "t1").expect("and land");
}

/// Proof 5. Each refusal changes nothing and marks nothing: nothing flies,
/// the occurrence stays usable, and the step can still begin after them.
#[test]
fn refusals_mark_nothing() {
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("a", A), ("b", B), ("c", A)]);
    s.sleep("c", true);
    s.step(0.0);
    let (sa, sb) = (s.slot("a"), s.slot("b"));
    let (a, b) = (holds(&sa), holds(&sb));
    let check = |s: &DriverScene, why: &str| {
        assert!(s.lifted().is_empty(), "{why}");
        assert!(!s.poisoned(), "{why}");
        assert_eq!(holds(&sa), a, "{why}");
        assert_eq!(holds(&sb), b, "{why}");
    };
    for (outgoing, incoming, name, why) in [
        ("a", "b", "nope", "an unknown name"),
        ("b", "a", "t1", "a kind mismatch"),
        ("a", "a", "t1", "the same key twice"),
        ("a", "gone", "t1", "an unknown key"),
        ("gone", "b", "t1", "an unknown outgoing key"),
        ("c", "b", "t1", "an asleep row"),
    ] {
        assert_eq!(
            refused(s.begin(outgoing, incoming, name)),
            ErrorKind::InvalidArgument,
            "{why}"
        );
        check(&s, why);
    }
    // The name form of a step is refused on a driver page.
    let by_name = s
        .player
        .step_begin(&mut s.board, "B", Some("t1"), &[], None);
    assert_eq!(refused(by_name), ErrorKind::InvalidArgument);
    check(&s, "a step named by Screen");

    s.begin("a", "b", "t1").expect("the step begins");
    assert_eq!(
        refused(s.begin("b", "a", "back")),
        ErrorKind::InvalidArgument,
        "a step is running"
    );
    for (outgoing, incoming, name) in [("a", "b", "back"), ("b", "a", "t1"), ("a", "c", "t1")] {
        assert_eq!(
            refused(s.end(outgoing, incoming, name)),
            ErrorKind::InvalidArgument,
            "an end that names another step"
        );
    }
    assert_eq!(s.lifted().len(), 2, "the step runs on");
    s.end("a", "b", "t1").expect("the step lands");
    assert_eq!(
        refused(s.end("a", "b", "t1")),
        ErrorKind::InvalidArgument,
        "no step is running"
    );
    check(&s, "after the step");

    // Records only on the lower row: with "b" first, "a" is the upper row,
    // and A holds none of t1's records.
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("b", B), ("a", A)]);
    assert_eq!(refused(s.begin("a", "b", "t1")), ErrorKind::InvalidArgument);
    assert!(s.lifted().is_empty());
    assert!(!s.poisoned());

    // A `screens` page has no rows by key.
    let (file, _factory) = import(&fixture::two_version_fixture());
    let mut board = ArtboardInstance::from_native(file, 0).unwrap();
    let player = PagePlayer::default();
    let begin = player.step_begin_between(&mut board, b"a", b"b", "t1", &[], None);
    assert_eq!(refused(begin), ErrorKind::InvalidArgument);
}

/// Proof 5, with a layout change pending. With "b" first, "a" is the upper
/// row and holds none of t1's records. The root is resized, so a flush
/// would lay the page out again: the step is refused before it, the page
/// is not laid out by the refusal and stays usable. Moved below "a", "b"
/// is the upper row, and the same step begins and lands.
#[test]
fn a_step_refused_with_layout_pending_leaves_the_page_usable() {
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("b", B), ("a", A)]);
    let root = s.root();
    root.set_size(321.0, 654.0);
    let serial = root.with_artboard(|b| b.change_serial());
    assert_eq!(refused(s.begin("a", "b", "t1")), ErrorKind::InvalidArgument);
    assert_eq!(
        root.with_artboard(|b| b.change_serial()),
        serial,
        "the refusal flushes nothing"
    );
    assert!(s.lifted().is_empty());
    assert!(!s.poisoned());

    s.write(|scene| {
        assert_eq!(scene.move_row(&rows_list(), b"b", 1), Ok(true));
    });
    s.step(0.0);
    assert_eq!(s.keys(), ["a", "b"]);
    s.begin("a", "b", "t1").expect("the step begins");
    let upper = records_of(&s.row("b"));
    let flights = s.lifted();
    assert_eq!(flights.len(), 2);
    assert!(flights.iter().all(|(_, _, record)| upper.contains(record)));
    s.step(0.0);
    s.end("a", "b", "t1").expect("the step lands");
    assert!(s.lifted().is_empty());
    assert!(!s.poisoned());
}

/// Proof 5, with a layout change pending and a control that is not finite:
/// record 11, on "b", the upper row, fades by NaN. The root is resized, so a
/// flush would lay the page out again: the step is refused before it, the
/// page is not laid out by the refusal and stays usable. With the fade
/// restored the same step begins and lands.
#[test]
fn a_step_with_a_nan_control_refused_with_layout_pending_leaves_the_page_usable() {
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("a", A), ("b", B)]);
    let record = records_of(&s.row("b"))
        .into_iter()
        .find(|record| key_of(record) == 11)
        .expect("record 11 on the upper row");
    let fade = val(&record, FADE);
    set(&record, FADE, f32::NAN);
    let root = s.root();
    root.set_size(321.0, 654.0);
    let serial = root.with_artboard(|b| b.change_serial());
    assert_eq!(refused(s.begin("a", "b", "t1")), ErrorKind::InvalidArgument);
    assert_eq!(
        root.with_artboard(|b| b.change_serial()),
        serial,
        "the refusal flushes nothing"
    );
    assert!(s.lifted().is_empty());
    assert!(!s.poisoned());

    set(&record, FADE, fade);
    s.begin("a", "b", "t1").expect("the step begins");
    assert_eq!(s.lifted().len(), 2);
    s.step(0.0);
    s.end("a", "b", "t1").expect("the step lands");
    assert!(s.lifted().is_empty());
    assert!(!s.poisoned());
}

/// A driver page with no step running does not walk its rows when its
/// membership changes: sleeping a row and waking it reads no row, as
/// nothing can cancel. With a step running, the same sleep of a third row
/// walks them, to find whether an end left, and the step runs on.
#[test]
fn a_driver_page_with_no_step_running_walks_no_rows_on_a_sleep() {
    let mut s = DriverScene::new(DriverPage::TwoVersions, &[("a", A), ("b", B), ("c", A)]);
    let walks = |s: &mut DriverScene, collapsed: bool| {
        hosted_scene::measure_walks(true);
        s.sleep("c", collapsed);
        hosted_scene::measure_walks(false).page_rows
    };
    assert_eq!(walks(&mut s, true), 0, "a sleep with no step running");
    assert_eq!(walks(&mut s, false), 0, "a wake with no step running");

    s.begin("a", "b", "t1").expect("the step begins");
    assert!(walks(&mut s, true) > 0, "a sleep with a step running");
    assert_eq!(s.lifted().len(), 2, "the step runs on");
    s.end("a", "b", "t1").expect("the step lands");
}

/// Proof 6. A component artboard of a driver page is checked as a Screen
/// at import: a duplicate flight key refuses the file, and so does an
/// invalid unit. A driver page with steps and no step running frames as a
/// record-free one does: its frames walk the same.
#[test]
fn a_driver_pages_steps_and_screens_are_checked_at_import() {
    assert!(imports(&fixture::driver_page_fixture(
        DriverPage::TwoVersions
    )));
    assert!(!imports(&fixture::driver_page_fixture(
        DriverPage::DuplicateFlightKey
    )));
    assert!(!imports(&fixture::driver_page_fixture(
        DriverPage::InvalidUnit
    )));

    let walks = |kind| {
        let mut s = DriverScene::new(kind, &[("a", A), ("b", B)]);
        s.step(0.0);
        hosted_scene::measure_walks(true);
        for _ in 0..8 {
            s.step(1.0 / 60.0);
        }
        hosted_scene::measure_walks(false)
    };
    assert_eq!(
        walks(DriverPage::TwoVersions),
        walks(DriverPage::RecordFree)
    );
}

/// Proof 8. A `screens` page still refuses a Screen held twice: its rows
/// are named by artboard.
#[test]
fn a_screens_page_still_refuses_a_screen_held_twice() {
    let (file, _factory) = import(&fixture::two_version_fixture());
    let root = file.with_file(|f| f.artboard_named("Page")).unwrap();
    let model = file
        .with_file(|f| f.create_default_view_model_instance_for_artboard(root.core_handle()))
        .unwrap();
    let vm = RuntimeOwnedViewModelHandle::from_native(file.clone(), model.clone()).unwrap();
    let machine = root.default_state_machine_handle().unwrap();
    machine.with_instance_mut(|m| m.bind_view_model_instance(model));
    machine.advance_and_apply(0.0);
    assert_eq!(screens(&root).unwrap().len(), 2);
    let a = vm.list_item_by_property_name_path("screens", 0).unwrap();
    assert!(vm.insert_list_item_by_property_name_path("screens", 2, &a));
    machine.advance_and_apply(0.0);
    let Err(error) = screens(&root) else {
        panic!("a Screen held twice is refused");
    };
    assert!(error.to_string().contains("appears twice"), "{error}");
    assert!(
        LiveMoves::default()
            .step_begin(&root, "B", Some("t1"))
            .is_err()
    );
}

/// A component's rectangle width, its fill's color, a text field's text and
/// a node's x, as a driver names them.
const WIDTH: u16 = 20;
const COLOR: u16 = 37;
const TEXT: u16 = 817;
const X: u16 = 13;

/// A driver page whose use "unit" one instance flies between rows "a" (of
/// A) and "b" (of B) (`fixture::driver_carry_fixture`).
///
/// Oracle: the carry of the `screens` path (tests/live_moves.rs, `mod
/// in_place_carry`, and docs/live-moves.md, A transferring unit), which the
/// driver page must match: one instance flies and is the arriving
/// placement's, the placement it left is empty for the step and holds a
/// fresh instance at its entry state after landing, and a cancel puts it
/// back only where the arriving row went.
struct Carry {
    scene: DriverScene,
    ids: DriverCarryIds,
}

impl Carry {
    fn new(kind: DriverCarry) -> Self {
        Self {
            scene: DriverScene::of(&fixture::driver_carry_fixture(kind), &[("a", A), ("b", B)]),
            ids: fixture::driver_carry_ids(kind),
        }
    }

    /// The use `host` on the row mounted by `key`.
    fn host(&self, key: &str, host: usize) -> CoreHandle {
        self.scene
            .row(key)
            .with_artboard(|b| b.objects()[host].clone())
            .expect("the use")
    }

    /// The placement of "unit" on the row mounted by `key`.
    fn unit(&self, key: &str) -> CoreHandle {
        self.host(key, self.ids.unit_host[at(key)])
    }

    /// The instance the placement of "unit" on row `key` holds, if any.
    fn held(&self, key: &str) -> Option<CoreHandle> {
        self.unit(key)
            .with(|o| o.as_nested_artboard().unwrap().artboard_instance_default())
            .flatten()
            .map(|instance| instance.core_handle())
    }

    /// `local` inside the use "unit" on row `key`, as a driver names it.
    fn object(&self, key: &str, local: usize) -> SceneObject {
        let row = if key == "a" { self.ids.a } else { self.ids.b };
        SceneObject::in_rows(
            vec![
                RuntimeGeometryHitPathSegment {
                    artboard_global_id: self.ids.page,
                    local_id: DRIVER_ROWS,
                },
                RuntimeGeometryHitPathSegment {
                    artboard_global_id: row,
                    local_id: self.ids.unit_host[at(key)],
                },
            ],
            vec![RuntimeListRowKey {
                artboard_global_id: self.ids.page,
                host_local_id: DRIVER_ROWS,
                key: key.as_bytes().into(),
            }],
            local,
        )
    }

    /// The use "unit" or "badge" on row `key` as a driver names it.
    fn use_object(&self, key: &str, host: usize) -> SceneObject {
        SceneObject::in_rows(
            vec![RuntimeGeometryHitPathSegment {
                artboard_global_id: self.ids.page,
                local_id: DRIVER_ROWS,
            }],
            vec![RuntimeListRowKey {
                artboard_global_id: self.ids.page,
                host_local_id: DRIVER_ROWS,
                key: key.as_bytes().into(),
            }],
            host,
        )
    }

    /// The flight record `key` on the row mounted by `row`.
    fn record(&self, row: &str, key: u32) -> CoreHandle {
        records_of(&self.scene.row(row))
            .into_iter()
            .find(|record| key_of(record) == key)
            .expect("the flight record")
    }

    /// Writes `value` through `write` in round 0 of the next step, which
    /// advances `seconds`, and hands back what the write answered.
    fn written<T: 'static>(
        &mut self,
        seconds: f32,
        write: impl FnOnce(&mut SceneWriter<'_>) -> T + 'static,
    ) -> T {
        let answer = Rc::new(RefCell::new(None));
        let into = answer.clone();
        self.scene.write(move |scene| {
            *into.borrow_mut() = Some(write(scene));
        });
        self.scene.step(seconds);
        answer.take().expect("the driver ran")
    }
}

/// Every shape `Carry` is built in: a use, a box, a box on A and a use on B,
/// a box whose use is keyed too, and a box wider than its use on one end
/// and a use on the other, each way.
const KINDS: [DriverCarry; 6] = [
    DriverCarry::Use,
    DriverCarry::Boxed,
    DriverCarry::Mixed,
    DriverCarry::InnerKeyed,
    DriverCarry::WideBoxToUse,
    DriverCarry::UseToWideBox,
];

/// The Screen row `key` is mounted from in a `Carry`: "a" from A, "b" from B.
fn at(key: &str) -> usize {
    usize::from(key != "a")
}

/// `local`'s object inside `instance`, a component instance.
fn inside(instance: &CoreHandle, local: usize) -> CoreHandle {
    instance
        .with_downcast::<Artboard, _>(|b| b.objects()[local].clone())
        .flatten()
        .expect("the object")
}

fn color_of(instance: &CoreHandle) -> u32 {
    CoreRegistry::get_color_handle(&inside(instance, CARRY_COLOR), i32::from(COLOR)).unwrap() as u32
}

fn text_of(instance: &CoreHandle) -> String {
    CoreRegistry::get_string_handle(&inside(instance, CARRY_EDIT), i32::from(TEXT)).unwrap()
}

fn root_size(instance: &CoreHandle) -> (f32, f32) {
    instance
        .with_downcast::<Artboard, _>(|b| (b.layout_width(), b.layout_height()))
        .unwrap()
}

/// 4.5: one instance of a use flies between two rows of a driver page, in
/// the shape the Nux compiler writes a use (a keyed placement with its own
/// record and no instance size), in a box holding one, from a box into a
/// use, and in a box whose use is keyed too. It keeps what it
/// holds (its typed text, its timeline's time), the placement it left is
/// empty for the step and one occurrence draws, its root flies at the blend
/// of its two sizes, and at landing it is the arriving placement's while
/// the placement it left holds a fresh instance at its entry state. The
/// badges, which do not transfer, fly as two copies and keep their own.
#[test]
fn one_instance_of_a_use_flies_between_rows() {
    for kind in KINDS {
        let mut c = Carry::new(kind);
        let typed = c.object("a", CARRY_EDIT);
        assert_eq!(
            c.written(0.25, move |scene| scene.set_text(&typed, TEXT, "typed")),
            Ok(true)
        );
        let (carried, own_b) = (c.held("a").unwrap(), c.held("b").unwrap());
        let badges = (
            holds(&c.host("a", c.ids.badge_host[0])),
            holds(&c.host("b", c.ids.badge_host[1])),
        );
        let walked = val(&inside(&carried, CARRY_KEYED), i32::from(X));
        assert!(walked > 0.0, "{kind:?}: the walk has played");
        assert_eq!(
            c.scene.drawn(RED).len(),
            4,
            "{kind:?}: two units, two badges"
        );

        c.scene.begin("a", "b", "t1").expect("the step begins");
        assert_eq!(c.scene.lifted().len(), 3, "{kind:?}: one unit, two badges");
        assert_eq!(c.held("b"), Some(carried.clone()), "{kind:?}: carried");
        assert_eq!(c.held("a"), None, "{kind:?}: the placement left is empty");
        assert_eq!(
            refused(c.scene.begin("b", "a", "back")),
            ErrorKind::InvalidArgument,
            "{kind:?}: a second step while one runs"
        );
        assert_eq!(c.scene.lifted().len(), 3, "{kind:?}: the carry runs on");
        // At take-off the root is at its own resting size on A, whatever
        // box held it there.
        set(&c.record("b", 11), PROGRESS, 0.0);
        c.scene.step(0.0);
        assert_eq!(root_size(&carried), (60.0, 40.0), "{kind:?}: take-off");
        set(&c.record("b", 11), PROGRESS, 0.5);
        c.scene.step(0.25);
        assert_eq!(
            c.scene.drawn(RED).len(),
            3,
            "{kind:?}: one occurrence of the unit draws"
        );
        let (w, h) = root_size(&carried);
        close(w, 80.0);
        close(h, 60.0);
        assert!(
            val(&inside(&carried, CARRY_KEYED), i32::from(X)) > walked,
            "{kind:?}: its walk goes on"
        );
        assert_eq!(text_of(&carried), "typed");

        c.scene.end("a", "b", "t1").expect("the step lands");
        assert!(c.scene.lifted().is_empty());
        assert_eq!(c.held("b"), Some(carried.clone()), "{kind:?}: landed");
        assert_eq!(root_size(&carried), (100.0, 80.0), "{kind:?}");
        assert_eq!(text_of(&carried), "typed");
        let fresh = c.held("a").expect("the placement left is refilled");
        assert!(
            fresh != carried && fresh != own_b,
            "{kind:?}: a fresh instance"
        );
        assert_eq!(text_of(&fresh), "", "{kind:?}: at its entry state");
        assert_eq!(val(&inside(&fresh, CARRY_KEYED), i32::from(X)), 0.0);
        assert_eq!(root_size(&fresh), (60.0, 40.0), "{kind:?}");
        assert_eq!(
            (
                holds(&c.host("a", c.ids.badge_host[0])),
                holds(&c.host("b", c.ids.badge_host[1])),
            ),
            badges,
            "{kind:?}: the badges keep their own"
        );
        c.scene.step(0.0);
        assert_eq!(c.scene.drawn(RED).len(), 4);
        assert!(!c.scene.poisoned());
    }

    // The older fixture's transfer, a box holding one placement on each
    // Screen, carries between rows too.
    let mut s = DriverScene::new(DriverPage::Transfers, &[("a", A), ("b", B)]);
    let (sa, sb) = (s.slot("a"), s.slot("b"));
    let carried = holds(&sa);
    s.begin("a", "b", "t1").expect("the step begins");
    assert_eq!(holds(&sb), carried);
    s.step(0.0);
    s.end("a", "b", "t1").expect("the step lands");
    assert_eq!(holds(&sb), carried);
    assert_ne!(holds(&sa), carried, "the placement left is refilled");
    assert!(!s.poisoned());
}

/// 4.5: while the instance flies, a number and a color the driver writes
/// into it, through the placement it arrives at, ease from their values at
/// take-off to the written values by the flight's progress, through the
/// blend a bound value takes; a later write moves where they ease to.
/// A text switches at once. At landing each is the value written, and a
/// write after landing applies at once.
#[test]
fn a_driver_write_into_a_carried_instance_eases_over_the_flight() {
    for kind in KINDS {
        a_driver_write_into_a_carried_instance_eases_over_the_flight_in(kind);
    }
}

fn a_driver_write_into_a_carried_instance_eases_over_the_flight_in(kind: DriverCarry) {
    eprintln!("{kind:?}");
    let mut c = Carry::new(kind);
    let carried = c.held("a").unwrap();
    let (width, color, text) = (
        c.object("b", CARRY_RECT),
        c.object("b", CARRY_COLOR),
        c.object("b", CARRY_EDIT),
    );
    let width_of = |instance: &CoreHandle| val(&inside(instance, CARRY_RECT), i32::from(WIDTH));
    c.scene.begin("a", "b", "t1").expect("the step begins");
    let record = c.record("b", 11);
    set(&record, PROGRESS, 0.0);
    let (w, k, t) = (width.clone(), color.clone(), text.clone());
    let answers = c.written(0.0, move |scene| {
        [
            scene.set_number(&w, WIDTH, 80.0),
            scene.set_color(&k, COLOR, 0xff0000ff),
            scene.set_text(&t, TEXT, "two"),
            // The same values again: where they ease to does not move.
            scene.set_number(&w, WIDTH, 80.0),
            scene.set_color(&k, COLOR, 0xff0000ff),
        ]
    });
    assert_eq!(
        answers,
        [Ok(true), Ok(true), Ok(true), Ok(false), Ok(false)]
    );
    close(width_of(&carried), 40.0);
    assert_eq!(color_of(&carried), 0xffff0000, "at take-off's value");
    assert_eq!(text_of(&carried), "two", "a text switches at once");

    set(&record, PROGRESS, 0.5);
    c.scene.step(0.0);
    close(width_of(&carried), 60.0);
    let half = color_of(&carried);
    assert_eq!(half >> 24, 0xff);
    for channel in [(half >> 16) & 0xff, half & 0xff] {
        assert!((127..=128).contains(&channel), "{half:08x}");
    }
    assert_eq!((half >> 8) & 0xff, 0);

    // A later write moves where it eases to, from the same start.
    let w = width.clone();
    assert_eq!(
        c.written(0.0, move |scene| scene.set_number(&w, WIDTH, 120.0)),
        Ok(true)
    );
    close(width_of(&carried), 80.0);
    set(&record, PROGRESS, 0.75);
    c.scene.step(0.0);
    close(width_of(&carried), 100.0);

    c.scene.end("a", "b", "t1").expect("the step lands");
    close(width_of(&carried), 120.0);
    assert_eq!(color_of(&carried), 0xff0000ff);
    assert_eq!(text_of(&carried), "two");
    let w = width.clone();
    assert_eq!(
        c.written(0.0, move |scene| scene.set_number(&w, WIDTH, 50.0)),
        Ok(true)
    );
    close(width_of(&carried), 50.0);
    // The placement it left holds its own fresh instance, written nothing.
    let fresh = c.held("a").unwrap();
    close(width_of(&fresh), 40.0);
    assert_eq!(color_of(&fresh), 0xffff0000);
    assert!(!c.scene.poisoned());
}

/// A CSS transition (`PropertyTransition`, docs/page-player.md) running on
/// the carried instance's rectangle width when a step's flight takes off
/// lands at its end then: the flight carries the instance, and what the
/// driver writes during it eases by the flight's progress instead. Nothing
/// eases the width on after take-off.
#[test]
fn a_flight_taking_off_lands_a_running_transition() {
    let kind = DriverCarry::Use;
    let mut c = Carry {
        scene: DriverScene::of(
            &fixture::driver_carry_transition_fixture(kind),
            &[("a", A), ("b", B)],
        ),
        ids: fixture::driver_carry_ids(kind),
    };
    let carried = c.held("a").unwrap();
    let width_of = |instance: &CoreHandle| val(&inside(instance, CARRY_RECT), i32::from(WIDTH));
    // A presented frame after the mount, so the record has been drawn.
    c.scene.step(1.0 / 60.0);
    let width = c.object("a", CARRY_RECT);
    assert_eq!(
        c.written(1.0 / 60.0, move |scene| scene
            .set_number(&width, WIDTH, 80.0)),
        Ok(true)
    );
    close(width_of(&carried), 40.0);
    c.scene.step(0.25);
    close(width_of(&carried), 50.0);

    c.scene.begin("a", "b", "t1").expect("the step begins");
    close(width_of(&carried), 80.0);
    set(&c.record("b", 11), PROGRESS, 0.0);
    c.scene.step(0.25);
    close(width_of(&carried), 80.0);
    c.scene.end("a", "b", "t1").expect("the step lands");
    close(width_of(&carried), 80.0);
    assert!(!c.scene.poisoned());
}

/// 4.5: while the instance flies, the placement it left is empty, so a
/// write through it leads nowhere: it is refused with `PathNotFound` and
/// writes nothing, and the page is not hurt. After landing the same path
/// reaches the placement's fresh instance.
#[test]
fn a_write_through_the_placement_a_carry_left_is_refused() {
    for kind in KINDS {
        a_write_through_the_placement_a_carry_left_is_refused_in(kind);
    }
}

fn a_write_through_the_placement_a_carry_left_is_refused_in(kind: DriverCarry) {
    eprintln!("{kind:?}");
    let mut c = Carry::new(kind);
    let carried = c.held("a").unwrap();
    c.scene.begin("a", "b", "t1").expect("the step begins");
    let (width, color, text) = (
        c.object("a", CARRY_RECT),
        c.object("a", CARRY_COLOR),
        c.object("a", CARRY_EDIT),
    );
    let (w, k, t) = (width.clone(), color.clone(), text.clone());
    let answers = c.written(0.0, move |scene| {
        [
            scene.set_number(&w, WIDTH, 80.0),
            scene.set_color(&k, COLOR, 0xff0000ff),
            scene.set_text(&t, TEXT, "lost"),
            scene.reset(&w),
        ]
    });
    assert_eq!(answers, [Err(SceneWriteError::PathNotFound); 4]);
    assert_eq!(color_of(&carried), 0xffff0000);
    assert_eq!(text_of(&carried), "");
    assert_eq!(c.scene.lifted().len(), 3, "the step runs on");
    assert!(!c.scene.poisoned());
    c.scene.end("a", "b", "t1").expect("the step lands");
    let k = color.clone();
    assert_eq!(
        c.written(0.0, move |scene| scene.set_color(&k, COLOR, 0xff0000ff)),
        Ok(true)
    );
    assert_eq!(color_of(&c.held("a").unwrap()), 0xff0000ff);
    assert_eq!(color_of(&carried), 0xffff0000);
}

/// 4.5: a cancel half way, both ways. Removing the arriving row puts the
/// instance back in the placement it left, which keeps what it held and the
/// value a driver wrote into it in flight; removing the leaving row leaves
/// it in the arriving placement, at rest. Nothing flies after, and the page
/// is not hurt.
#[test]
fn a_cancel_half_way_puts_the_instance_where_the_rows_left_allow() {
    for (kind, (gone, kept)) in KINDS
        .into_iter()
        .flat_map(|kind| [(kind, ("b", "a")), (kind, ("a", "b"))])
    {
        eprintln!("{kind:?} removing {gone}");
        let mut c = Carry::new(kind);
        let typed = c.object("a", CARRY_EDIT);
        assert_eq!(
            c.written(0.0, move |scene| scene.set_text(&typed, TEXT, "typed")),
            Ok(true)
        );
        let carried = c.held("a").unwrap();
        c.scene.begin("a", "b", "t1").expect("the step begins");
        set(&c.record("b", 11), PROGRESS, 0.5);
        let k = c.object("b", CARRY_COLOR);
        assert_eq!(
            c.written(0.0, move |scene| scene.set_color(&k, COLOR, 0xff0000ff)),
            Ok(true)
        );
        c.scene.remove(gone);
        assert!(c.scene.lifted().is_empty(), "removing {gone} cancels");
        assert_eq!(
            c.held(kept),
            Some(carried.clone()),
            "the instance is on {kept}"
        );
        assert_eq!(text_of(&carried), "typed");
        assert_eq!(color_of(&carried), 0xff0000ff, "the value written");
        assert_eq!(
            root_size(&carried),
            if kept == "a" {
                (60.0, 40.0)
            } else {
                (100.0, 80.0)
            }
        );
        assert_eq!(
            refused(c.scene.end("a", "b", "t1")),
            ErrorKind::InvalidArgument
        );
        assert!(!c.scene.poisoned());
        c.scene.step(0.0);
        // The unit draws in the color written into it, the badge red.
        assert_eq!(
            c.scene.draw_lines().len(),
            2,
            "removing {gone}: one unit, one badge"
        );
        assert_eq!(c.scene.drawn(RED).len(), 1, "removing {gone}: the badge");
    }
}

/// 4.5 under Reduce Motion: a step that takes off and lands with no frame
/// between still carries the instance, so the arriving row shows what it
/// held, and the row it left a fresh one.
#[test]
fn a_step_that_lands_at_once_still_carries() {
    for kind in KINDS {
        a_step_that_lands_at_once_still_carries_in(kind);
    }
}

fn a_step_that_lands_at_once_still_carries_in(kind: DriverCarry) {
    eprintln!("{kind:?}");
    let mut c = Carry::new(kind);
    let typed = c.object("a", CARRY_EDIT);
    assert_eq!(
        c.written(0.5, move |scene| scene.set_text(&typed, TEXT, "typed")),
        Ok(true)
    );
    let carried = c.held("a").unwrap();
    let walked = val(&inside(&carried, CARRY_KEYED), i32::from(X));
    c.scene.begin("a", "b", "t1").expect("the step begins");
    c.scene.end("a", "b", "t1").expect("and lands at once");
    assert_eq!(c.held("b"), Some(carried.clone()));
    assert_eq!(text_of(&carried), "typed");
    assert_eq!(val(&inside(&carried, CARRY_KEYED), i32::from(X)), walked);
    let fresh = c.held("a").unwrap();
    assert_eq!(text_of(&fresh), "");
    c.scene.step(0.0);
    assert!(!c.scene.poisoned());

    // And back the same way, with "a" moved above "b" so it holds back's
    // record.
    c.scene.write(|scene| {
        assert_eq!(scene.move_row(&rows_list(), b"a", 1), Ok(true));
    });
    c.scene.step(0.0);
    c.scene.begin("b", "a", "back").expect("back begins");
    c.scene.end("b", "a", "back").expect("and lands at once");
    assert_eq!(c.held("a"), Some(carried.clone()));
    assert_ne!(c.held("b"), Some(carried));
    assert!(!c.scene.poisoned());
}

/// 4.5: `replace_instance` keeps refusing a host a carry moves through, now
/// that a driver row holds one, with a step running or not. A keyed use
/// that only ever flies as two copies is not one, and is replaced.
#[test]
fn replace_instance_refuses_a_carry_host_on_a_driver_row() {
    for kind in KINDS {
        replace_instance_refuses_a_carry_host_on_a_driver_row_in(kind);
    }
}

fn replace_instance_refuses_a_carry_host_on_a_driver_row_in(kind: DriverCarry) {
    eprintln!("{kind:?}");
    let mut c = Carry::new(kind);
    let (unit, badge) = (
        c.use_object("a", c.ids.unit_host[0]),
        c.use_object("a", c.ids.badge_host[0]),
    );
    let carried = c.held("a").unwrap();
    let (u, b) = (unit.clone(), badge.clone());
    assert_eq!(
        c.written(0.0, move |scene| [
            scene.replace_instance(&u),
            scene.replace_instance(&b)
        ]),
        [Err(SceneWriteError::NotReplaceable), Ok(true)]
    );
    assert_eq!(c.held("a"), Some(carried));
    c.scene.begin("a", "b", "t1").expect("the step begins");
    let arriving = c.use_object("b", c.ids.unit_host[1]);
    let u = unit.clone();
    assert_eq!(
        c.written(0.0, move |scene| [
            scene.replace_instance(&u),
            scene.replace_instance(&arriving)
        ]),
        [
            Err(SceneWriteError::NotReplaceable),
            Err(SceneWriteError::NotReplaceable)
        ]
    );
    c.scene.end("a", "b", "t1").expect("the step lands");
    assert!(!c.scene.poisoned());
}

/// 4.5: a step carries back half way from a use into a box, as t1 carries
/// forward from a box into a use (`DriverCarry::Mixed`), and in each shape:
/// the instance is the box's placement's in flight, flies at the blend of its
/// two sizes, keeps what it holds, and lands there, the use getting a fresh
/// instance of its own. The step is not cancelled when its ends are read
/// again after the carry.
#[test]
fn a_step_back_half_way_carries_into_the_other_shape() {
    for kind in KINDS {
        eprintln!("{kind:?}");
        let mut c = Carry::new(kind);
        c.scene.begin("a", "b", "t1").expect("t1 begins");
        c.scene.step(0.0);
        assert_eq!(c.scene.lifted().len(), 3, "{kind:?}: t1 still flies");
        c.scene.end("a", "b", "t1").expect("t1 lands");
        let carried = c.held("b").unwrap();
        let typed = c.object("b", CARRY_EDIT);
        assert_eq!(
            c.written(0.0, move |scene| scene.set_text(&typed, TEXT, "typed")),
            Ok(true)
        );
        c.scene.write(|scene| {
            assert_eq!(scene.move_row(&rows_list(), b"a", 1), Ok(true));
        });
        c.scene.step(0.0);
        c.scene.begin("b", "a", "back").expect("back begins");
        assert_eq!(c.held("a"), Some(carried.clone()), "{kind:?}: carried");
        assert_eq!(c.held("b"), None, "{kind:?}: the use left is empty");
        set(&c.record("a", 12), PROGRESS, 0.0);
        c.scene.step(0.0);
        assert_eq!(root_size(&carried), (100.0, 80.0), "{kind:?}: take-off");
        set(&c.record("a", 12), PROGRESS, 0.5);
        c.scene.step(0.0);
        assert_eq!(c.scene.lifted().len(), 1, "{kind:?}: back still flies");
        let (w, h) = root_size(&carried);
        close(w, 80.0);
        close(h, 60.0);
        c.scene.end("b", "a", "back").expect("back lands");
        assert_eq!(c.held("a"), Some(carried.clone()), "{kind:?}: landed");
        assert_eq!(root_size(&carried), (60.0, 40.0), "{kind:?}");
        assert_eq!(text_of(&carried), "typed");
        let fresh = c.held("b").expect("the use left is refilled");
        assert_ne!(fresh, carried);
        assert_eq!(text_of(&fresh), "");
        assert_eq!(root_size(&fresh), (100.0, 80.0), "{kind:?}");
        assert!(!c.scene.poisoned());
    }
}

/// 4.5: the use a carry left, emptied for the step, filled again while the
/// instance flies (as a data-bound swap of its component, or
/// `refill_slot`, fills it) no longer lays out the placeholder the flight
/// reads its leaving end from. The step cancels at once rather than read a
/// retired root: the instance stays at rest in the use it flew into, the
/// use it left keeps what filled it, nothing flies, and the page steps on.
#[test]
fn a_use_left_filled_mid_flight_cancels_the_step() {
    for kind in [DriverCarry::Use, DriverCarry::UseToWideBox] {
        eprintln!("{kind:?}");
        let mut c = Carry::new(kind);
        let carried = c.held("a").unwrap();
        c.scene.begin("a", "b", "t1").expect("the step begins");
        set(&c.record("b", 11), PROGRESS, 0.5);
        c.scene.step(0.0);
        assert_eq!(c.scene.lifted().len(), 3, "{kind:?}: in flight");
        nuxie_runtime::live_move::refill_slot(&c.unit("a")).expect("the use is filled");
        let filled = c.held("a").expect("filled");
        assert_ne!(filled, carried);
        c.scene.step(0.0);
        assert!(c.scene.lifted().is_empty(), "{kind:?}: the step cancels");
        assert!(!c.scene.poisoned(), "{kind:?}");
        assert_eq!(c.held("b"), Some(carried.clone()), "{kind:?}: at rest in b");
        assert_eq!(root_size(&carried), (100.0, 80.0), "{kind:?}");
        assert_eq!(c.held("a"), Some(filled), "{kind:?}: what filled it");
        assert_eq!(
            refused(c.scene.end("a", "b", "t1")),
            ErrorKind::InvalidArgument,
            "{kind:?}: nothing to land"
        );
        c.scene.step(0.25);
        assert_eq!(
            c.scene.draw_lines().len(),
            4,
            "{kind:?}: two units, two badges"
        );
        // The page carries again from where things are.
        c.scene.write(|scene| {
            assert_eq!(scene.move_row(&rows_list(), b"a", 1), Ok(true));
        });
        c.scene.step(0.0);
        c.scene.begin("b", "a", "back").expect("back begins");
        assert_eq!(c.held("a"), Some(carried.clone()), "{kind:?}: carried back");
        c.scene.end("b", "a", "back").expect("back lands");
        assert!(!c.scene.poisoned(), "{kind:?}");
    }
}

/// The layout box of the use "unit" on row `key`: its place and size.
fn unit_box(c: &Carry, key: &str) -> [f32; 4] {
    c.unit(key)
        .with_downcast::<source::nested_artboard_layout::NestedArtboardLayout, _>(|p| {
            let b = p.layout_bounds();
            [b.left(), b.top(), b.width(), b.height()]
        })
        .unwrap()
}

/// 4.5, the carry's ends in every shape: what each end lays out, at rest
/// and in flight. The use a carry left keeps its box for the step through
/// its frozen placeholder, so its row does not move. One frame into the
/// flight the instance draws where it rested; at landing every row draws as
/// at rest, the carried instance in the use it arrived at, a fresh one in
/// the use it left.
#[test]
fn a_carrys_ends_keep_their_places_in_every_shape() {
    for kind in KINDS {
        eprintln!("{kind:?}");
        let mut c = Carry::new(kind);
        c.scene.step(0.0);
        let rest = sorted(c.scene.drawn(RED));
        let left = unit_box(&c, "a");
        c.scene.begin("a", "b", "t1").expect("the step begins");
        set(&c.record("b", 11), PROGRESS, 0.0);
        c.scene.step(0.0);
        let take_off = sorted(c.scene.drawn(RED));
        assert!(
            take_off.iter().any(|draw| same_box(draw.0, rest[0].0)),
            "{kind:?}: the unit takes off where it rested: {take_off:?} / {rest:?}"
        );
        for p in [0.5, 1.0] {
            set(&c.record("b", 11), PROGRESS, p);
            c.scene.step(0.0);
            assert_eq!(
                unit_box(&c, "a"),
                left,
                "{kind:?} at {p}: the use left keeps its box"
            );
        }
        c.scene.end("a", "b", "t1").expect("the step lands");
        c.scene.step(0.0);
        let landed = sorted(c.scene.drawn(RED));
        assert_eq!(landed.len(), rest.len(), "{kind:?}");
        for (at, (was, is)) in rest.iter().zip(&landed).enumerate() {
            assert!(
                same_box(was.0, is.0),
                "{kind:?} draw {at}: {is:?} / {was:?}"
            );
        }
    }
}

/// Draws sorted by place, left to right, then top to bottom.
fn sorted(mut draws: Vec<([f32; 4], f32)>) -> Vec<([f32; 4], f32)> {
    draws.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    draws
}

fn same_box(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 0.01)
}

/// 4.5, what happens outside the flight while an instance is carried
/// between two rows, in every shape:
/// - either row slept half way and woken: the step goes on and lands;
/// - the rows moved in the list half way: the step goes on, its records
///   still read from the row that was upper at begin, and lands;
/// - the page resized half way: the step goes on and lands.
/// Nothing is poisoned and the instance lands in the use it flew into.
#[test]
fn a_carry_flies_on_through_sleep_moves_and_a_resize() {
    enum Change {
        Sleep(&'static str),
        Move,
        Resize,
    }
    for kind in KINDS {
        for change in [
            Change::Sleep("a"),
            Change::Sleep("b"),
            Change::Move,
            Change::Resize,
        ] {
            let what = match change {
                Change::Sleep(row) => format!("{kind:?} sleeping {row}"),
                Change::Move => format!("{kind:?} moving rows"),
                Change::Resize => format!("{kind:?} resizing the page"),
            };
            eprintln!("{what}");
            let mut c = Carry::new(kind);
            let carried = c.held("a").unwrap();
            c.scene.begin("a", "b", "t1").expect("the step begins");
            let record = c.record("b", 11);
            set(&record, PROGRESS, 0.5);
            c.scene.step(0.0);
            match change {
                Change::Sleep(row) => {
                    c.scene.sleep(row, true);
                    c.scene.step(0.0);
                    assert_eq!(c.scene.lifted().len(), 3, "{what}: asleep, it still flies");
                    c.scene.sleep(row, false);
                }
                Change::Move => c.scene.write(|scene| {
                    assert_eq!(scene.move_row(&rows_list(), b"a", 1), Ok(true));
                }),
                Change::Resize => {
                    let root = c.scene.root().core_handle();
                    CoreRegistry::set_double_handle(&root, 7, 320.0);
                }
            }
            c.scene.step(0.0);
            assert_eq!(c.scene.lifted().len(), 3, "{what}: it still flies");
            assert!(!c.scene.poisoned(), "{what}");
            let (w, h) = root_size(&carried);
            close(w, 80.0);
            close(h, 60.0);
            set(&record, PROGRESS, 1.0);
            c.scene.step(0.0);
            c.scene.end("a", "b", "t1").expect("the step lands");
            assert_eq!(c.held("b"), Some(carried.clone()), "{what}: landed");
            assert_eq!(root_size(&carried), (100.0, 80.0), "{what}");
            assert!(c.held("a").is_some_and(|fresh| fresh != carried), "{what}");
            c.scene.step(0.0);
            assert!(!c.scene.poisoned(), "{what}");
        }
    }
}

/// 4.5, the carried lift's cover when the component's root is turned: the
/// green box on B (`fixture::CARRY_COVER`) lies inside the turned root's
/// bounds but outside its layout box, and paints after it. The lift reads
/// where the carried root draws at rest, turn included, so the box covers
/// it in flight, in a use as in a box (UNIV-6476's rule for a box).
#[test]
fn a_turned_roots_lift_is_covered_where_the_turn_reaches() {
    for kind in [DriverCarry::TurnedBoxed, DriverCarry::TurnedUse] {
        let mut c = Carry::new(kind);
        let k = c.object("a", CARRY_COLOR);
        assert_eq!(
            c.written(0.0, move |scene| scene.set_color(&k, COLOR, 0xff0000ff)),
            Ok(true)
        );
        c.scene.begin("a", "b", "t1").expect("the step begins");
        for p in [0.5, 1.0] {
            set(&c.record("b", 11), PROGRESS, p);
            c.scene.step(0.0);
            let lines = c.scene.draw_lines();
            let at = |color: &str| {
                lines
                    .iter()
                    .position(|line| line.contains(color))
                    .unwrap_or_else(|| panic!("{kind:?} at {p}: no {color} in {lines:#?}"))
            };
            assert!(
                at("color=0xff0000ff") < at("color=0xff00ff00"),
                "{kind:?} at {p}: the box covers the carried unit"
            );
        }
        c.scene.end("a", "b", "t1").expect("the step lands");
        assert!(!c.scene.poisoned());
    }
}

/// 4.5, a carry in Scale mode, in every shape. Oracle: Scale mode's rule
/// (docs/live-moves.md, A transferring unit, Its root), the same whether an
/// end is a box or the use itself: the instance keeps its arriving size,
/// 100 by 80, and
/// draws stretched from the arriving end's box to the blend of its two
/// ends' boxes, where an end that is the use is its own box. So the unit's
/// 40 by 40 rect draws at 40 times the blend over the arriving box, at the
/// blend's left: A's ends rest at 0, B's at 150. It lands as at rest.
#[test]
fn a_scaled_carry_stretches_from_its_arriving_end_in_every_shape() {
    for kind in KINDS {
        // Each end's box: the leaving one, then the arriving one.
        let (from, to) = match kind {
            DriverCarry::WideBoxToUse => ((120.0, 60.0), (100.0, 80.0)),
            DriverCarry::UseToWideBox => ((60.0, 40.0), (160.0, 100.0)),
            _ => ((60.0, 40.0), (100.0, 80.0)),
        };
        let mut c = Carry {
            scene: DriverScene::of(
                &fixture::driver_carry_scaled_fixture(kind),
                &[("a", A), ("b", B)],
            ),
            ids: fixture::driver_carry_ids(kind),
        };
        c.scene.step(0.0);
        let rest = sorted(c.scene.drawn(RED));
        let carried = c.held("a").unwrap();
        c.scene.begin("a", "b", "t1").expect("the step begins");
        for p in [0.0f32, 0.5, 1.0] {
            set(&c.record("b", 11), PROGRESS, p);
            c.scene.step(0.0);
            assert!(!c.scene.poisoned(), "{kind:?} at {p}");
            assert_eq!(root_size(&carried), (100.0, 80.0), "{kind:?} at {p}");
            let blend = |a: f32, b: f32| a + (b - a) * p;
            let unit = [
                blend(0.0, 150.0),
                0.0,
                40.0 * blend(from.0, to.0) / to.0,
                40.0 * blend(from.1, to.1) / to.1,
            ];
            let drawn = c.scene.drawn(RED);
            assert!(
                drawn.iter().any(|draw| same_box(draw.0, unit)),
                "{kind:?} at {p}: {unit:?} in {drawn:?}"
            );
        }
        c.scene.end("a", "b", "t1").expect("the step lands");
        c.scene.step(0.0);
        assert_eq!(c.held("b"), Some(carried), "{kind:?}");
        let landed = sorted(c.scene.drawn(RED));
        assert_eq!(landed.len(), rest.len(), "{kind:?}");
        for (was, is) in rest.iter().zip(&landed) {
            assert!(same_box(was.0, is.0), "{kind:?}: {is:?} / {was:?}");
        }
    }
}

/// Swaps the component `slot` places, as a binding of its artboard to the
/// view model does when the bound value changes to `name`.
fn bound_swap(c: &Carry, slot: &CoreHandle, name: &str) {
    use nuxie_runtime::source::viewmodel::viewmodel_instance_artboard::ViewModelInstanceArtboard;
    let value = slot
        .insert_sibling(ViewModelInstanceArtboard::default())
        .unwrap();
    let asset = c
        .scene
        ._file
        .with_file(|f| f.bindable_artboard_named(name))
        .unwrap();
    value.with_downcast_mut::<ViewModelInstanceArtboard, _>(|v| v.set_asset(Some(asset)));
    // As the binding does: by the kind of placement.
    assert!(
        nuxie_runtime::source::generated::core_registry::artboard_referencer_update_artboard_handle(
            slot,
            Some(value)
        )
    );
}

/// What became of a carry whose arriving use's component a binding swapped
/// half way: nothing failed, the arriving use keeps what the binding put
/// there, the use left holds a fresh instance of its own, the carried
/// instance is in neither, and a driver reaches each use's own instance by
/// path.
fn swap_kept(c: &mut Carry, what: &str, carried: &CoreHandle, swapped: &CoreHandle, name: &str) {
    assert!(!c.scene.poisoned(), "{what}");
    assert!(c.scene.lifted().is_empty(), "{what}: the step is over");
    assert_eq!(
        c.held("b").as_ref(),
        Some(swapped),
        "{what}: B keeps the swap"
    );
    let fresh = c.held("a").expect("A is refilled");
    assert!(
        fresh != *carried && fresh != *swapped,
        "{what}: A holds a fresh instance"
    );
    let typed = c.object("a", CARRY_EDIT);
    assert_eq!(
        c.written(0.0, move |scene| scene.set_text(&typed, TEXT, "after")),
        Ok(true),
        "{what}: A's path"
    );
    assert_eq!(text_of(&fresh), "after", "{what}");
    let (local, color) = if name == "other" {
        (CARRY_OTHER_COLOR, 0xff123456)
    } else {
        (CARRY_COLOR, 0xff654321)
    };
    let at = c.object("b", local);
    assert_eq!(
        c.written(0.0, move |scene| scene.set_color(&at, COLOR, color)),
        Ok(true),
        "{what}: B's path"
    );
    assert_eq!(
        CoreRegistry::get_color_handle(&inside(swapped, local), i32::from(COLOR)).unwrap() as u32,
        color,
        "{what}"
    );
    assert!(!c.scene.draw_lines().is_empty(), "{what}: the page draws");
    assert!(!c.scene.poisoned(), "{what}");
}

/// 4.5, a binding swaps the arriving use's component half way through a
/// carry, to another component or to a new instance of the same one.
/// Oracle: the carry's rules for a placement filled while the instance is
/// away (docs/live-moves.md, A transferring unit, The emptied placement,
/// and Cancel): what fills a placement stays there and is never carried,
/// and a placement left empty gets a fresh instance. Where the arriving end
/// is the use itself, its box is the root it took off with, so the step
/// cancels; where it is a box, the flight flies on and lands. Either way
/// the use left is refilled, and the carried instance, held by no
/// placement, is released. Then, with the box shapes still flying, the
/// arriving row is removed: the list's unmount hook takes home only the
/// instance that took off, never what filled its placement.
#[test]
fn a_swap_of_the_arriving_use_mid_flight_keeps_the_swap() {
    for kind in KINDS {
        for name in ["other", "unit"] {
            let what = format!("{kind:?} swapped to {name}");
            eprintln!("{what}");
            let mut c = Carry::new(kind);
            let carried = c.held("a").unwrap();
            c.scene.begin("a", "b", "t1").expect("the step begins");
            set(&c.record("b", 11), PROGRESS, 0.5);
            c.scene.step(0.0);
            bound_swap(&c, &c.unit("b"), name);
            let swapped = c.held("b").unwrap();
            assert_ne!(swapped, carried, "{what}: the binding swapped it");
            c.scene.step(0.0);
            assert!(!c.scene.poisoned(), "{what}");
            if !c.scene.lifted().is_empty() {
                // The box flies on, but what fills it is not the carried
                // instance: a driver write into it applies at once, with
                // nothing easing it over the flight.
                let local = if name == "other" {
                    CARRY_OTHER_COLOR
                } else {
                    CARRY_COLOR
                };
                let at = c.object("b", local);
                assert_eq!(
                    c.written(0.0, move |scene| scene.set_color(&at, COLOR, 0xff0a0b0c)),
                    Ok(true),
                    "{what}"
                );
                assert_eq!(
                    CoreRegistry::get_color_handle(&inside(&swapped, local), i32::from(COLOR))
                        .unwrap() as u32,
                    0xff0a0b0c,
                    "{what}: written at once"
                );
                set(&c.record("b", 11), PROGRESS, 1.0);
                c.scene.step(0.0);
                c.scene.end("a", "b", "t1").expect("the step lands");
                c.scene.step(0.0);
            }
            swap_kept(&mut c, &what, &carried, &swapped, name);
        }
    }
}

/// 4.5, the same swap, and the arriving row removed in the next round,
/// before the plan reads the swap: the unmount hook leaves what the binding
/// put in the arriving use to go with its row, and the use left is refilled
/// with a fresh instance. A box's flight would fly on through the swap, so
/// this is how a box shape's cancel meets it.
#[test]
fn a_swapped_arriving_use_leaves_with_its_row() {
    for kind in [
        DriverCarry::Boxed,
        DriverCarry::InnerKeyed,
        DriverCarry::UseToWideBox,
    ] {
        for name in ["other", "unit"] {
            let what = format!("{kind:?} swapped to {name}");
            eprintln!("{what}");
            let mut c = Carry::new(kind);
            let carried = c.held("a").unwrap();
            c.scene.begin("a", "b", "t1").expect("the step begins");
            set(&c.record("b", 11), PROGRESS, 0.5);
            c.scene.step(0.0);
            bound_swap(&c, &c.unit("b"), name);
            let swapped = c.held("b").unwrap();
            c.scene.remove("b");
            c.scene.step(0.0);
            assert!(!c.scene.poisoned(), "{what}");
            assert!(c.scene.lifted().is_empty(), "{what}: the step is over");
            let fresh = c.held("a").expect("A is refilled");
            assert!(
                fresh != carried && fresh != swapped,
                "{what}: A holds a fresh instance"
            );
            let typed = c.object("a", CARRY_EDIT);
            assert_eq!(
                c.written(0.0, move |scene| scene.set_text(&typed, TEXT, "after")),
                Ok(true),
                "{what}"
            );
            assert_eq!(text_of(&fresh), "after", "{what}");
            assert!(!c.scene.poisoned(), "{what}");
        }
    }
}
