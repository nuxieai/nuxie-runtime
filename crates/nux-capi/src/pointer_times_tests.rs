//! A host that says its pointer times are real
//! (`nux_player_trust_pointer_times`), through the C edge, on a page whose
//! "Box" is a CSS scroll viewport 100 tall over 300 points of content with
//! upstream's elastic physics (`scroll_reveal_fixture`, `Page::Buttons`).
//!
//! Oracle: a drag's own times. The same drag, the same positions and the
//! same stamps, comes to rest at the same offset however the host groups
//! its events into steps, and a drag whose stamps are all moved by the same
//! amount is the same drag.
use super::*;
#[path = "scroll_reveal_fixture.rs"]
mod fixture;
use fixture::{Page, Physics, scroll_reveal_fixture};
use std::ffi::c_void;

/// A driver that resets everything under the page's artboard once, in the
/// first round of the next step after it is armed.
struct ResetOnce {
    armed: bool,
    changed: bool,
}

unsafe extern "C" fn reset_when_armed(
    context: *mut c_void,
    round: *const NuxPlayerDriverRound,
    writer: *mut NuxSceneWriter,
) -> NuxStatus {
    let reset = unsafe { &mut *context.cast::<ResetOnce>() };
    if !reset.armed || unsafe { (*round).index } != 0 {
        return NuxStatus::Ok;
    }
    reset.armed = false;
    let page = NuxSceneObject {
        struct_size: std::mem::size_of::<NuxSceneObject>() as u32,
        local_id: 0,
        path: ptr::null(),
        path_len: 0,
        row_keys: ptr::null(),
        row_key_count: 0,
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        created_id: 0,
    };
    unsafe { nux_scene_writer_reset(writer, &page, &mut reset.changed) }
}

/// The page played by its state machine, semantics on, presented.
struct Host {
    file: *mut NuxFile,
    instance: *mut NuxArtboardInstance,
    player: *mut NuxPlayer,
    reset: Box<ResetOnce>,
}

/// A press in the viewport's gap below its top button, clear of every button.
const PRESS: (f32, f32) = (150.0, 80.0);

impl Host {
    fn new(trusted: bool) -> Self {
        let bytes = scroll_reveal_fixture(Page::Buttons, Physics::Elastic);
        let mut file = ptr::null_mut();
        let mut instance = ptr::null_mut();
        let mut player = ptr::null_mut();
        let mut reset = Box::new(ResetOnce {
            armed: false,
            changed: false,
        });
        unsafe {
            assert_eq!(
                nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
            assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
            if trusted {
                assert_eq!(nux_player_trust_pointer_times(player), NuxStatus::Ok);
            }
            let driver = NuxPlayerDriver {
                struct_size: std::mem::size_of::<NuxPlayerDriver>() as u32,
                context: (&raw mut *reset).cast(),
                drive: Some(reset_when_armed),
                release: None,
            };
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
        }
        let host = Self {
            file,
            instance,
            player,
            reset,
        };
        for _ in 0..10 {
            host.present(&[]);
        }
        host
    }

    /// One step of a sixtieth of a second with these pointer events,
    /// presented. Whether the player reports itself settled.
    fn present(&self, pointers: &[NuxPlayerPointerEvent]) -> bool {
        let step = NuxPlayerStep {
            pointers: pointers.as_ptr(),
            pointer_count: pointers.len(),
            elapsed_seconds: 1.0 / 60.0,
            ..NuxPlayerStep::default()
        };
        let mut result = ptr::null_mut();
        let mut scheduling = NuxPlayerSchedulingInfo {
            struct_size: std::mem::size_of::<NuxPlayerSchedulingInfo>() as u32,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_player_step(self.player, &step, &mut result),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_step_result_scheduling(result, &mut scheduling),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_acknowledge_presented(self.player, scheduling.render_revision),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
        }
        scheduling.settled
    }

    /// Steps until the player reports itself settled, ten seconds at most.
    fn settle(&self) {
        assert!(
            (0..600).any(|_| self.present(&[])),
            "the flick settles within ten seconds"
        );
    }

    /// The viewport's region from a fresh capture: `[scroll_y, range_y]`.
    fn scroll(&self) -> [f32; 2] {
        let mut snapshot = ptr::null_mut();
        let mut region = NuxScrollRegionView {
            struct_size: std::mem::size_of::<NuxScrollRegionView>() as u32,
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_player_semantic_snapshot(self.player, &mut snapshot),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_semantic_snapshot_scroll_region(snapshot, 0, &mut region),
                NuxStatus::Ok
            );
            assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
        }
        [region.scroll_y, region.range_y]
    }

    /// Whether the player's machine times drags by the host's stamps.
    fn pointer_clock(&self) -> bool {
        let player = unsafe { &*self.player };
        let instance = player.instance.borrow();
        let Playback::StateMachine(machine) = &*instance else {
            panic!("a state-machine player");
        };
        machine.pointer_scroll_clock()
    }

    /// Play `drag`, bunched into one step or one event a step, and let it
    /// settle. Where the content was at the lift and where it rests.
    fn play(&self, drag: &[NuxPlayerPointerEvent], bunched: bool) -> (f32, f32) {
        let (moves, lift) = drag.split_at(drag.len() - 1);
        if bunched {
            self.present(moves);
        } else {
            for event in moves {
                self.present(std::slice::from_ref(event));
            }
        }
        let lifted = self.scroll()[0];
        self.present(lift);
        self.settle();
        (lifted, self.scroll()[0])
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            assert_eq!(nux_player_free(self.player), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(self.instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(self.file), NuxStatus::Ok);
        }
    }
}

/// A slow drag 24 points up: a press, two moves of 12 points a
/// thirty-second of a second apart (the first past the scroll's 10 point
/// threshold), and a lift with the last move. Every stamp is `start` plus a
/// multiple of a thirty-second, exact in binary for the starts used here.
fn drag(start: f32) -> Vec<NuxPlayerPointerEvent> {
    let (x, y) = PRESS;
    let event = |kind, dy: f32, step: u8| NuxPlayerPointerEvent {
        kind,
        x,
        y: y + dy,
        pointer_id: 3,
        timestamp_seconds: start + f32::from(step) / 32.0,
    };
    vec![
        event(NUX_PLAYER_POINTER_KIND_DOWN, 0.0, 0),
        event(NUX_PLAYER_POINTER_KIND_MOVE, -12.0, 1),
        event(NUX_PLAYER_POINTER_KIND_MOVE, -24.0, 2),
        event(NUX_PLAYER_POINTER_KIND_UP, -24.0, 2),
    ]
}

/// Where the trusted drag comes to rest when the host steps each event on
/// its own: past where the finger left the content, short of its end.
fn spread_rest() -> f32 {
    let host = Host::new(true);
    let (lifted, rest) = host.play(&drag(0.0), false);
    let range = host.scroll()[1];
    assert_eq!(lifted, 24.0, "the content followed the finger");
    assert!(
        rest > lifted && rest < range,
        "the flick carries past the lift and rests short of the end: {lifted} {rest} {range}"
    );
    rest
}

/// A host that steps a frame's touches together sends the press and both
/// moves in one step, microseconds apart on the engine's clock. Timed by
/// the host's stamps, the drag comes to rest where the same drag stepped
/// one event a frame does.
#[test]
fn a_trusted_drag_bunched_in_one_step_rests_where_one_event_a_step_does() {
    let spread = spread_rest();
    let host = Host::new(true);
    let (lifted, rest) = host.play(&drag(0.0), true);
    assert_eq!(lifted, 24.0);
    assert_eq!(rest, spread);
}

/// Only the differences between a drag's stamps time it, the press's
/// included: the same drag on a clock that reads 512 seconds at the press
/// (a phone's seconds since it started, say) rests where it does from zero.
/// A press sent without its time would time the first move from zero.
#[test]
fn a_trusted_drag_is_timed_from_its_press() {
    let spread = spread_rest();
    for bunched in [false, true] {
        let host = Host::new(true);
        assert_eq!(host.play(&drag(512.0), bunched).1, spread, "{bunched}");
    }
}

/// The setting is the player's for its life. A reset of everything under
/// the page, which rebuilds the scroll's physics, returns its offset to the
/// file's and drops the presses the machine holds, leaves it on: the next
/// drag, bunched, rests where a fresh trusted player's spread drag does.
#[test]
fn trusted_times_hold_across_a_reset() {
    let spread = spread_rest();
    let mut host = Host::new(true);
    host.play(&drag(0.0), true);
    assert_ne!(host.scroll()[0], 0.0, "the first drag scrolled");
    host.reset.armed = true;
    host.present(&[]);
    assert!(host.reset.changed, "the reset ran");
    host.settle();
    assert_eq!(host.scroll()[0], 0.0, "the reset returned the scroll");
    assert!(host.pointer_clock());
    assert_eq!(host.play(&drag(64.0), true).1, spread);
}

/// Off unless the host says so; one-way; refused where no machine plays.
#[test]
fn off_by_default_and_refusals() {
    let host = Host::new(false);
    assert!(
        !host.pointer_clock(),
        "a player that is not told keeps the engine's clock"
    );
    assert_eq!(
        unsafe { nux_player_trust_pointer_times(host.player) },
        NuxStatus::Ok
    );
    assert!(host.pointer_clock());
    assert_eq!(
        unsafe { nux_player_trust_pointer_times(host.player) },
        NuxStatus::Ok,
        "saying it again changes nothing"
    );
    assert!(host.pointer_clock());
    assert_eq!(
        unsafe { nux_player_trust_pointer_times(ptr::null_mut()) },
        NuxStatus::NullArgument
    );
    let mut still = ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_player_new_static(host.instance, &mut still),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_trust_pointer_times(still), NuxStatus::NotFound);
        assert_eq!(nux_player_free(still), NuxStatus::Ok);
    }
}
