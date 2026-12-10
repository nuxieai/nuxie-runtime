use nux_capi::*;
use std::{ffi::c_void, ptr};
#[path = "support/video_properties.rs"]
mod fixture;

type Actions = Vec<(u32, f64, u64)>;
fn ok(status: NuxStatus) {
    assert_eq!(status, NuxStatus::Ok);
}
fn import(bytes: &[u8]) -> *mut NuxFile {
    let mut file = ptr::null_mut();
    let mut result = ptr::null_mut();
    let capabilities = NuxVideoPlaybackCapabilities {
        playback_available: 1,
        ..Default::default()
    };
    unsafe {
        ok(nux_file_import_with_video_capabilities(
            bytes.as_ptr(),
            bytes.len(),
            &NuxRenderCallbacks::default(),
            &capabilities,
            &mut file,
            &mut result,
        ));
        nux_capi_result_free(result);
    }
    file
}
fn step(player: *mut NuxPlayer, seconds: f32) {
    unsafe {
        let mut result = ptr::null_mut();
        let step = NuxPlayerStep {
            elapsed_seconds: seconds,
            ..Default::default()
        };
        ok(nux_player_step(player, &step, &mut result));
        nux_player_step_result_free(result);
    }
}
fn observe(player: *mut NuxPlayer, id: usize, kind: u32, generation: u64, value: f64) -> Actions {
    unsafe extern "C" fn action(data: *mut c_void, action: *const NuxVideoAction) {
        let a = unsafe { &*action };
        unsafe { &mut *data.cast::<Actions>() }.push((a.kind, a.value, a.generation));
    }
    let mut actions = Vec::new();
    unsafe {
        ok(nux_player_video_step(
            player,
            id,
            kind,
            generation,
            value,
            Some(action),
            ptr::from_mut(&mut actions).cast(),
        ));
    }
    actions
}
struct Harness {
    file: *mut NuxFile,
    artboard: *mut NuxArtboardInstance,
    values: *mut NuxViewModelInstance,
    player: *mut NuxPlayer,
}
impl Harness {
    fn new(timeline: bool) -> Self {
        Self::from_fixture(&fixture::fixture(0, timeline), timeline)
    }
    fn from_fixture(bytes: &[u8], timeline: bool) -> Self {
        let scene = Self::unsettled(bytes, timeline);
        scene.step(0.0);
        scene.observe(0, 0, 0.0);
        scene
    }
    fn unsettled(bytes: &[u8], timeline: bool) -> Self {
        let mut scene = Self {
            file: import(bytes),
            artboard: ptr::null_mut(),
            values: ptr::null_mut(),
            player: ptr::null_mut(),
        };
        unsafe {
            ok(nux_artboard_instance_new(
                scene.file,
                0,
                &mut scene.artboard,
            ));
            ok(nux_view_model_instance_new_default(
                scene.artboard,
                &mut scene.values,
            ));
            ok(nux_artboard_instance_bind_view_model(
                scene.artboard,
                scene.values,
            ));
            if timeline {
                ok(nux_player_new_linear_animation_named(
                    scene.artboard,
                    NuxStringView {
                        data: c"Volume".as_ptr(),
                        len: 6,
                    },
                    &mut scene.player,
                ));
            } else {
                ok(nux_player_new_default(scene.artboard, &mut scene.player));
            }
        }
        scene
    }
    fn step(&self, seconds: f32) {
        step(self.player, seconds);
    }
    fn boolean(&self, name: &std::ffi::CStr, value: bool) {
        ok(unsafe { nux_view_model_instance_set_bool(self.values, name.as_ptr(), value) });
        self.step(0.0);
    }
    fn number(&self, name: &std::ffi::CStr, value: f32) {
        ok(unsafe { nux_view_model_instance_set_number(self.values, name.as_ptr(), value) });
        self.step(0.0);
    }
    fn value(&self, index: usize) -> (f32, u32) {
        unsafe {
            let mut snapshot = ptr::null_mut();
            ok(nux_view_model_instance_snapshot(self.values, &mut snapshot));
            let mut row = NuxViewModelSnapshotValueView::default();
            ok(nux_view_model_snapshot_value(snapshot, index, &mut row));
            let result = (row.number_value, row.bool_value);
            nux_view_model_snapshot_free(snapshot);
            result
        }
    }
    fn observe(&self, kind: u32, generation: u64, value: f64) -> Actions {
        observe(self.player, 1, kind, generation, value)
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        unsafe {
            nux_player_free(self.player);
            nux_view_model_instance_free(self.values);
            nux_artboard_instance_free(self.artboard);
            nux_file_free(self.file);
        }
    }
}

#[test]
fn an_initial_bound_play_write_reaches_the_decoder() {
    let s = Harness::unsettled(&fixture::fixture(0, false), false);
    // A control write made before the first player step must use the fixture's
    // source-first binding, just like later writes from this control.
    s.boolean(c"paused", false);
    assert_eq!(s.value(2).1, 0);
    assert!(s.observe(1, 0, 12.5).contains(&(0, 0.0, 0)));
}

#[test]
fn two_way_paused_load_uses_the_authored_binding_order() {
    for autoplay in [false, true] {
        for source_first in [false, true] {
            // The source and the video deliberately disagree at load.
            let source_paused = autoplay;
            let expected_paused = if source_first {
                source_paused
            } else {
                !autoplay
            };
            let s = Harness::from_fixture(
                &fixture::load_fixture(autoplay, source_paused, source_first),
                false,
            );
            assert_eq!(s.value(2).1, u32::from(expected_paused));
            assert_eq!(s.value(6).1, u32::from(expected_paused));
            let actions = s.observe(1, 0, 12.5);
            assert_eq!(actions.contains(&(0, 0.0, 0)), !expected_paused);
            if !expected_paused {
                s.observe(2, 0, 0.0);
                s.step(0.0);
                assert_eq!(s.value(2).1, 0);
                assert_eq!(s.value(6).1, 0);
            }
            // The initial winner does not prevent later control writes.
            s.boolean(c"paused", !expected_paused);
            assert!(
                s.observe(0, 0, 0.0)
                    .contains(&(if expected_paused { 0 } else { 1 }, 0.0, 0,))
            );
        }
    }
}

#[test]
fn bindings_control_video_and_decoder_observations_flow_back_in_one_step() {
    let s = Harness::new(false);
    s.observe(1, 0, 12.5);
    s.step(0.0);
    assert_eq!(s.value(5).0, 12.5);
    assert_eq!(s.value(8).0, 1.0);
    for (muted, volume) in [(true, 0.0), (false, 1.0)] {
        s.boolean(c"muted", muted);
        assert_eq!(s.observe(0, 0, 0.0), [(4, volume, 0)]);
    }
    s.number(c"volume", 0.4);
    assert_eq!(s.observe(0, 0, 0.0), [(4, f64::from(0.4_f32), 0)]);
    // Out-of-range finite runtime values clamp to [0.0, 1.0].
    s.number(c"volume", 2.0);
    assert_eq!(s.observe(0, 0, 0.0), [(4, 1.0, 0)]);
    s.number(c"volume", 0.4);
    assert_eq!(s.observe(0, 0, 0.0), [(4, f64::from(0.4_f32), 0)]);
    s.boolean(c"muted", true);
    s.observe(0, 0, 0.0);
    s.boolean(c"muted", false);
    assert_eq!(s.observe(0, 0, 0.0), [(4, f64::from(0.4_f32), 0)]);
    s.boolean(c"paused", false);
    assert!(s.observe(0, 0, 0.0).contains(&(0, 0.0, 0)));
    s.boolean(c"paused", true);
    assert!(s.observe(0, 0, 0.0).contains(&(1, 0.0, 0)));
    s.boolean(c"paused", false);
    s.observe(0, 0, 0.0);
    s.number(c"seek", 3.0);
    assert!(s.observe(0, 0, 0.0).contains(&(2, 3.0, 1)));
    for (now, seconds) in [(1.0, 3.2), (1.016, 3.216), (1.032, 3.232)] {
        let clock = NuxVideoClockSample {
            generation: 1,
            seconds,
            rate: 1.0,
            playing: 1,
            available: 1,
        };
        ok(unsafe { nux_player_video_report_clock(s.player, 1, now, &clock) });
        s.step(0.0);
        assert_eq!(s.value(4).0, seconds as f32);
    }
    ok(unsafe { nux_player_video_command(s.player, 1, 1, 0.0, 0) });
    s.step(0.0);
    assert_eq!(s.value(6).1, 1);
    s.observe(3, 1, 0.0);
    s.step(0.0);
    assert_eq!(s.value(7).1, 1);
    assert_eq!(s.value(8).0, 6.0);
}

#[test]
fn linear_volume_key_reaches_decoder_at_half_a_second() {
    let s = Harness::new(true);
    s.observe(1, 0, 12.5);
    s.step(0.5);
    assert!(s.observe(0, 0, 0.0).contains(&(4, 0.5, 0)));
    assert_eq!(s.value(9).0, 0.5);
}

#[test]
fn only_host_command_kinds_are_accepted_for_players_and_groups() {
    let a = Harness::new(false);
    let b = Harness::new(false);
    unsafe {
        let members = [
            NuxVideoSyncMember {
                player: a.player,
                component_id: 1,
            },
            NuxVideoSyncMember {
                player: b.player,
                component_id: 1,
            },
        ];
        let mut group = ptr::null_mut();
        ok(nux_video_sync_group_new(
            members.as_ptr(),
            2,
            0.06,
            0.25,
            &mut group,
        ));
        for kind in [0, 2, 3, 4, 5, 9] {
            assert_eq!(
                nux_player_video_command(a.player, 1, kind, 1.0, 0),
                NuxStatus::InvalidArgument
            );
            assert_eq!(
                nux_video_sync_group_command(group, kind, 1.0, 0),
                NuxStatus::InvalidArgument
            );
        }
        for kind in [1, 6, 7, 8] {
            ok(nux_player_video_command(a.player, 1, kind, 1.0, 2));
            ok(nux_video_sync_group_command(group, kind, 1.0, 2));
        }
        ok(nux_video_sync_group_free(group));
    }
}

#[test]
fn muted_binding_reaches_root_copy_and_list_row_decoder_queues() {
    unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
        unsafe { &mut *data.cast::<Vec<usize>>() }.push(unsafe { (*info).component_id });
    }
    unsafe {
        let file = import(&fixture::copies_and_rows());
        let (mut artboard, mut player, mut values) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        ok(nux_artboard_instance_new(file, 1, &mut artboard));
        ok(nux_player_new_default(artboard, &mut player));
        ok(nux_view_model_instance_new(file, 0, &mut values));
        let name = NuxStringView {
            data: c"Flags".as_ptr(),
            len: 5,
        };
        ok(nux_player_set_global_view_model(player, name, values));
        step(player, 0.0);
        let mut ids: Vec<usize> = Vec::new();
        ok(nux_player_visit_videos(
            player,
            Some(collect),
            ptr::from_mut(&mut ids).cast(),
        ));
        assert_eq!(ids.len(), 3);
        assert_eq!(
            ids.iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            3
        );
        for id in &ids {
            observe(player, *id, 1, 0, 12.5);
        }
        for (muted, volume) in [(true, 0.0), (false, 1.0)] {
            ok(nux_view_model_instance_set_bool(
                values,
                c"muted".as_ptr(),
                muted,
            ));
            step(player, 0.0);
            for id in &ids {
                assert_eq!(
                    observe(player, *id, 0, 0, 0.0),
                    [(4, volume, 0)],
                    "occurrence {id}"
                );
            }
        }
        nux_player_free(player);
        nux_view_model_instance_free(values);
        nux_artboard_instance_free(artboard);
        nux_file_free(file);
    }
}

#[test]
fn reclaiming_a_decoder_publishes_opening_before_another_decoder_step() {
    let s = Harness::new(false);
    s.observe(1, 0, 12.5);
    s.step(0.0);
    assert_eq!(s.value(8).0, 1.0);
    let clock = NuxVideoClockSample {
        generation: 0,
        seconds: 1.2,
        rate: 1.0,
        playing: 1,
        available: 1,
    };
    ok(unsafe { nux_player_video_report_clock(s.player, 1, 1.0, &clock) });
    s.step(0.0);
    assert_eq!(s.value(4).0, 1.2);
    let mut generation = 0;
    ok(unsafe { nux_player_video_reclaim_decoder(s.player, 1, 1, &mut generation) });
    assert_eq!(generation, 1);
    s.step(0.0);
    assert_eq!(s.value(8).0, 0.0);
    assert_eq!(s.value(4).0, 0.0);
}

#[test]
fn blocked_play_publishes_paused_and_a_bound_false_retries() {
    let s = Harness::new(false);
    s.observe(1, 0, 12.5);
    s.boolean(c"paused", false);
    assert!(s.observe(0, 0, 0.0).contains(&(0, 0.0, 0)));
    s.observe(5, 0, 0.0);
    s.step(0.0);
    assert_eq!(s.value(6).1, 1, "blocked play must notify outbound paused");
    assert_eq!(s.value(2).1, 1, "two-way control must read paused true");
    s.boolean(c"paused", false);
    assert!(
        s.observe(0, 0, 0.0).contains(&(0, 0.0, 0)),
        "bound false retries play"
    );
}

#[test]
fn removed_selected_seek_observation_is_refused() {
    unsafe extern "C" fn discard(_: *mut c_void, _: *const NuxVideoAction) {}
    let s = Harness::new(false);
    assert_eq!(
        unsafe { nux_player_video_step(s.player, 1, 7, 0, 0.0, Some(discard), ptr::null_mut()) },
        NuxStatus::InvalidArgument
    );
}

#[test]
fn keyed_muted_boolean_changes_the_decoder_volume() {
    let s = Harness::from_fixture(&fixture::bool_timeline(), true);
    s.observe(1, 0, 12.5);
    s.step(0.5);
    s.observe(0, 0, 0.0);
    s.step(0.5);
    assert_eq!(s.observe(0, 0, 0.0), [(4, 0.0, 0)]);
}

#[test]
fn capi_video_state_and_media_events_cover_unpause_poster_and_throttled_timeupdate() {
    let s = Harness::new(false);
    unsafe {
        // Invalid event mask bits are rejected.
        assert_eq!(
            nux_player_video_set_event_mask(s.player, 1, 1 << 10),
            NuxStatus::InvalidArgument
        );
        // Invalid struct_size is rejected.
        let mut bad_state = NuxVideoState {
            struct_size: 4,
            ..Default::default()
        };
        assert_eq!(
            nux_player_video_state(s.player, 1, &mut bad_state),
            NuxStatus::InvalidStructSize
        );
        let mut bad_event = NuxVideoMediaEvent {
            struct_size: 4,
            ..Default::default()
        };
        assert_eq!(
            nux_player_video_next_media_event(s.player, 1, &mut bad_event),
            NuxStatus::InvalidStructSize
        );

        // Omitted poster: wants_paused_first_frame=1, holds_explicit_poster=0, ambient policy=0.
        let mut state = NuxVideoState::default();
        ok(nux_player_video_state(s.player, 1, &mut state));
        assert_eq!(state.has_source, 1);
        assert_eq!(state.has_explicit_poster, 0);
        assert_eq!(state.holds_explicit_poster, 0);
        assert_eq!(state.wants_paused_first_frame, 1);
        assert_eq!(state.effective_audio_policy, 0);
        assert_eq!(state.has_duration, 0);

        // Arm all 5 opt-in media events (ended|pause|playing|timeupdate|durationchange = 0x1f).
        ok(nux_player_video_set_event_mask(s.player, 1, 0x1f));

        // Opening reports durationchange(12.5) without changing nux_player_video_next_event.
        s.observe(1, 0, 12.5);
        ok(nux_player_video_state(s.player, 1, &mut state));
        assert_eq!(state.has_duration, 1);
        assert_eq!(state.duration_seconds, 12.5);

        let mut legacy = NuxVideoEvent {
            kind: 99,
            state: 99,
        };
        ok(nux_player_video_next_event(s.player, 1, &mut legacy));
        assert_eq!((legacy.kind, legacy.state), (0, 1));
        assert_eq!(
            nux_player_video_next_event(s.player, 1, &mut legacy),
            NuxStatus::NotFound
        );

        let mut media = NuxVideoMediaEvent::default();
        ok(nux_player_video_next_media_event(s.player, 1, &mut media));
        assert_eq!((media.kind, media.value), (4, 12.5));
        assert_eq!(
            nux_player_video_next_media_event(s.player, 1, &mut media),
            NuxStatus::NotFound
        );

        // Play, report clock at 60 Hz, verify timeupdate throttles to >= 250 ms (~4 Hz).
        s.boolean(c"paused", false);
        assert!(s.observe(0, 0, 0.0).contains(&(0, 0.0, 0)));
        s.observe(2, 0, 0.0);
        ok(nux_player_video_next_media_event(s.player, 1, &mut media));
        assert_eq!(media.kind, 2); // playing

        for (now, secs) in [(1.00, 0.1), (1.10, 0.2), (1.20, 0.3), (1.26, 0.36)] {
            let clock = NuxVideoClockSample {
                generation: 0,
                seconds: secs,
                rate: 1.0,
                playing: 1,
                available: 1,
            };
            ok(nux_player_video_report_clock(s.player, 1, now, &clock));
        }
        ok(nux_player_video_next_media_event(s.player, 1, &mut media));
        assert_eq!((media.kind, media.value), (3, 0.1));
        ok(nux_player_video_next_media_event(s.player, 1, &mut media));
        assert_eq!((media.kind, media.value), (3, 0.36));
        assert_eq!(
            nux_player_video_next_media_event(s.player, 1, &mut media),
            NuxStatus::NotFound
        );

        // End playback -> snaps timeupdate(12.5) + ended, then unpausing rewinds to 0 and plays.
        s.observe(3, 0, 0.0);
        s.step(0.0);
        ok(nux_player_video_next_media_event(s.player, 1, &mut media));
        assert_eq!((media.kind, media.value), (3, 12.5));
        ok(nux_player_video_next_media_event(s.player, 1, &mut media));
        assert_eq!(media.kind, 0); // ended

        s.boolean(c"paused", false);
        let replay_actions = s.observe(0, 0, 0.0);
        assert_eq!(replay_actions, vec![(2, 0.0, 1), (0, 0.0, 1)]);
    }
}
