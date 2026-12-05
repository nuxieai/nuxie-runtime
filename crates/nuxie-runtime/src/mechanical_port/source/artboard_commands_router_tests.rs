//! Our layer (UNIV-7709): one owner for which machine takes a page's inputs
//! (`PagePlayer::input_machine`) and when a static page's router is bound or
//! dropped (`PagePlayer::fit_router`).
use super::*;
use crate::page_player::{
    DriverFault, DriverRound, HostDriver, PagePlayer, Playback, Pointer, PointerKind, SceneObject,
    SceneWriter, Step,
};
use std::cell::RefCell;
use std::rc::Rc;

fn bound_count(live: &Live) -> usize {
    live.root
        .artboard_dirty_handle()
        .map_or(0, |row| row.live_bound_machine_anchors().len())
}

fn board_of(live: &Live) -> crate::ArtboardInstance {
    crate::ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone())
}

fn played_machine(live: &Live) -> Playback {
    Playback::StateMachine(Box::new(crate::StateMachineInstance::from_native_handle(
        live._file.clone(),
        live.instance.clone(),
        usize::MAX,
        bind(live),
    )))
}

struct ObserveMachine {
    saw_machine: Rc<RefCell<Vec<bool>>>,
}

impl HostDriver for ObserveMachine {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0 {
            self.saw_machine.borrow_mut().push(scene.has_machine());
        }
        Ok(())
    }
}

/// Live operations (`set_row_collapsed`, `step_begin`) pass a placeholder
/// `Playback::StaticArtboard` into `PagePlayer::operation`. They must never
/// bind a phantom router on a page whose real playback is a state machine or
/// a linear animation (or before any ordinary step).
#[test]
fn live_operations_never_bind_a_phantom_router() {
    let live = Live::load(&fixtures::pressable_row(false)).expect("scene loads");
    live.frame(0.0);
    let mut board = board_of(&live);
    let mut playback = played_machine(&live);
    let player = PagePlayer::default();

    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("initial step");
    assert_eq!(bound_count(&live), 1, "only the played machine is bound");

    let _ = player.set_row_collapsed(&mut board, "no-such-list", 0, true, &[], None);
    let _ = player.step_begin(&mut board, "no-such-screen", None, &[], None);
    assert_eq!(
        bound_count(&live),
        1,
        "live operations on a machine page must not bind a router"
    );

    // A page with no played machine (such as a linear animation page): live
    // operations must leave zero bound machines so exit drops stay allowed.
    let linear_live = Live::load(&fixtures::pressable_row(false)).expect("scene loads");
    linear_live.frame(0.0);
    let mut linear_board = board_of(&linear_live);
    let linear_player = PagePlayer::default();
    assert_eq!(bound_count(&linear_live), 0);
    let _ = linear_player.set_row_collapsed(&mut linear_board, "no-such-list", 0, true, &[], None);
    let _ = linear_player.step_begin(&mut linear_board, "no-such-screen", None, &[], None);
    assert_eq!(
        bound_count(&linear_live),
        0,
        "live operations must not bind a router on a non-static page"
    );
}

/// A router bound for a static playback is dropped (and unbound from the
/// artboard) if the page player is stepped with a non-static playback.
#[test]
fn changing_playback_from_static_to_machine_drops_the_router() {
    let live = Live::load(&fixtures::pressable_row(false)).expect("scene loads");
    live.frame(0.0);
    let mut board = board_of(&live);
    let player = PagePlayer::default();

    player
        .step(
            &mut board,
            &mut Playback::StaticArtboard,
            Step::default(),
            &[],
            None,
        )
        .expect("static step binds router");
    assert_eq!(bound_count(&live), 1, "router bound");

    let mut playback = played_machine(&live);
    assert_eq!(bound_count(&live), 2, "router and played machine both live");

    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("machine step drops router");
    assert_eq!(
        bound_count(&live),
        1,
        "router must be dropped when playback is no longer static"
    );
}

/// On a routed static page, `PagePlayer::drive` hands the router to
/// `SceneWriter`, so resets and instance replacements reach the router's
/// held pointers.
#[test]
fn a_driver_on_a_routed_static_page_receives_the_router() {
    let live = Live::load(&fixtures::pressable_row(false)).expect("scene loads");
    live.frame(0.0);
    let mut board = board_of(&live);
    let player = PagePlayer::default();
    let saw_machine = Rc::new(RefCell::new(Vec::new()));
    player
        .set_driver(Some(Box::new(ObserveMachine {
            saw_machine: saw_machine.clone(),
        })))
        .expect("set driver");

    player
        .step(
            &mut board,
            &mut Playback::StaticArtboard,
            Step::default(),
            &[],
            None,
        )
        .expect("static step");
    assert_eq!(
        *saw_machine.borrow(),
        vec![true],
        "SceneWriter on a routed static page must receive the router"
    );
}

struct QueuedReset {
    target: Rc<RefCell<Option<SceneObject>>>,
}

impl HostDriver for QueuedReset {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0
            && let Some(target) = self.target.borrow_mut().take()
        {
            scene
                .reset(&target)
                .map_err(|error| DriverFault(format!("reset failed: {error:?}")))?;
        }
        Ok(())
    }
}

/// Resetting a pressable box or an ancestor while a press is held drops the
/// held press so the following lift reports no tap, on both a state-machine
/// page and a routed static page.
#[test]
fn a_reset_drops_a_held_press_on_both_a_played_and_a_static_page() {
    let pointer = |kind| Pointer {
        kind,
        x: 60.0,
        y: 20.0,
        pointer_id: 7,
        timestamp_seconds: 0.0,
    };
    for is_static in [false, true] {
        for reset_target in [B, ROW] {
            let live = Live::load(&fixtures::pressable_row(false)).expect("scene loads");
            live.frame(0.0);
            let mut board = board_of(&live);
            let mut playback = if is_static {
                Playback::StaticArtboard
            } else {
                played_machine(&live)
            };
            let player = PagePlayer::default();
            let pending_reset = Rc::new(RefCell::new(None));
            player
                .set_driver(Some(Box::new(QueuedReset {
                    target: pending_reset.clone(),
                })))
                .expect("set driver");

            player
                .step(
                    &mut board,
                    &mut playback,
                    Step {
                        pointers: vec![pointer(PointerKind::Down)],
                        ..Step::default()
                    },
                    &[],
                    None,
                )
                .expect("down step");

            *pending_reset.borrow_mut() = Some(SceneObject::root(reset_target as usize));
            player
                .step(&mut board, &mut playback, Step::default(), &[], None)
                .expect("reset step");

            let up = player
                .step(
                    &mut board,
                    &mut playback,
                    Step {
                        pointers: vec![pointer(PointerKind::Up)],
                        ..Step::default()
                    },
                    &[],
                    None,
                )
                .expect("up step");
            assert!(
                up.presses.is_empty(),
                "reset of {reset_target} (static={is_static}) must drop the held press, got {:?}",
                up.presses
            );
        }
    }
}
