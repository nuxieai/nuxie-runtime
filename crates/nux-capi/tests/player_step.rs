#![allow(
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    reason = "C-ABI conformance tests use bounded fixture counters and explicit teardown"
)]

use nux_capi::*;
use std::path::PathBuf;
use std::process::Command;

fn fixture_bytes(name: &str) -> Vec<u8> {
    let fixture = PathBuf::from(
        std::env::var_os("NUX_RUNTIME_DIR")
            .or_else(|| std::env::var_os("RIVE_RUNTIME_DIR"))
            .unwrap_or_else(|| "/Users/levi/dev/oss/rive-runtime".into()),
    )
    .join("tests/unit_tests/assets")
    .join(name);
    std::fs::read(fixture).expect("read fixture")
}

fn view(value: &str) -> NuxStringView {
    NuxStringView {
        data: value.as_ptr().cast(),
        len: value.len(),
    }
}

fn owned(value: NuxStringView) -> String {
    if value.len == 0 {
        return String::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(value.data.cast::<u8>(), value.len) };
    std::str::from_utf8(bytes).unwrap().to_owned()
}

fn import(name: &str) -> *mut NuxFile {
    let bytes = fixture_bytes(name);
    let callbacks = NuxRenderCallbacks::default();
    let mut file = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_file_import(bytes.as_ptr(), bytes.len(), &callbacks, &mut file) },
        NuxStatus::Ok
    );
    file
}

fn rust_artboard(bytes: &[u8], index: usize) -> nuxie::ArtboardInstance {
    let mut factory = nuxie::PersistentFactory::new(nuxie::render_api::RecordingFactory::new());
    let file = nuxie::import_native(
        bytes,
        &mut factory,
        None,
        nuxie::FileImportLimits::default(),
    )
    .expect("exact native import");
    nuxie::ArtboardInstance::from_native(file, index).expect("fixture artboard")
}

fn artboard(file: *mut NuxFile, index: usize) -> *mut NuxArtboardInstance {
    let mut instance = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_artboard_instance_new(file, index, &mut instance) },
        NuxStatus::Ok
    );
    instance
}

fn state_player(instance: *mut NuxArtboardInstance, name: &str) -> *mut NuxPlayer {
    let mut player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_state_machine_named(instance, view(name), &mut player) },
        NuxStatus::Ok
    );
    player
}

fn step(
    player: *mut NuxPlayer,
    inputs: &[NuxPlayerInputChange],
    pointers: &[NuxPlayerPointerEvent],
    elapsed_seconds: f32,
) -> (NuxStatus, *mut NuxPlayerStepResult) {
    let operation = NuxPlayerStep {
        struct_size: std::mem::size_of::<NuxPlayerStep>() as u32,
        correlation_id: 0,
        inputs: inputs.as_ptr(),
        input_count: inputs.len(),
        pointers: pointers.as_ptr(),
        pointer_count: pointers.len(),
        elapsed_seconds,
        focus_inputs: std::ptr::null(),
        focus_input_count: 0,
        text_edits: std::ptr::null(),
        text_edit_count: 0,
    };
    let mut result = std::ptr::null_mut();
    let status = unsafe { nux_player_step(player, &operation, &mut result) };
    (status, result)
}

fn info(result: *mut NuxPlayerStepResult) -> NuxPlayerStepInfo {
    let mut info = NuxPlayerStepInfo::default();
    assert_eq!(
        unsafe { nux_player_step_result_info(result, &mut info) },
        NuxStatus::Ok
    );
    info
}

#[test]
fn view_model_trigger_is_reported_once_per_player_advance() {
    // Mirrors upstream state_machine_event_test.cpp's
    // "event fired by a view model listener is visible to the host".
    for bind_before_player in [true, false] {
        unsafe {
            let file = import("vm_listener_fire_event.riv");
            let instance = artboard(file, 0);
            let mut model = std::ptr::null_mut();
            assert_eq!(
                nux_view_model_instance_new_default(instance, &mut model),
                NuxStatus::Ok
            );
            if bind_before_player {
                assert_eq!(
                    nux_artboard_instance_bind_view_model(instance, model),
                    NuxStatus::Ok
                );
            }
            let mut player = std::ptr::null_mut();
            assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
            if !bind_before_player {
                assert_eq!(
                    nux_artboard_instance_bind_view_model(instance, model),
                    NuxStatus::Ok
                );
            }
            let (status, result) = step(player, &[], &[], 0.0);
            assert_eq!(status, NuxStatus::Ok);
            assert_eq!(info(result).event_count, 0);
            assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);

            for replacement in [false, true] {
                if replacement {
                    let old = model;
                    assert_eq!(
                        nux_view_model_instance_new_default(instance, &mut model),
                        NuxStatus::Ok
                    );
                    assert_eq!(
                        nux_artboard_instance_bind_view_model(instance, model),
                        NuxStatus::Ok
                    );
                    assert_eq!(nux_view_model_instance_free(old), NuxStatus::Ok);
                }
                for _ in 0..2 {
                    let mutation = NuxViewModelMutation {
                        kind: NUX_VIEW_MODEL_MUTATION_KIND_FIRE_TRIGGER,
                        instance: model,
                        path: view("go"),
                        ..NuxViewModelMutation::default()
                    };
                    let batch = NuxViewModelMutationBatch {
                        mutations: &mutation,
                        mutation_count: 1,
                        ..NuxViewModelMutationBatch::default()
                    };
                    let mut mutation_result = std::ptr::null_mut();
                    assert_eq!(
                        nux_view_model_mutate(&batch, &mut mutation_result),
                        NuxStatus::Ok
                    );
                    assert_eq!(
                        nux_view_model_mutation_result_free(mutation_result),
                        NuxStatus::Ok
                    );
                    let (status, result) = step(player, &[], &[], 0.016);
                    assert_eq!(status, NuxStatus::Ok);
                    assert_eq!(
                        info(result).event_count,
                        1,
                        "bind_before_player={bind_before_player}, replacement={replacement}"
                    );
                    let mut event = NuxPlayerEventView::default();
                    assert_eq!(
                        nux_player_step_result_event(result, 0, &mut event),
                        NuxStatus::Ok
                    );
                    assert_eq!(owned(event.name), "ding");
                    assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
                    let (status, result) = step(player, &[], &[], 0.016);
                    assert_eq!(status, NuxStatus::Ok);
                    assert_eq!(
                        info(result).event_count,
                        0,
                        "settlement must not replay the trigger"
                    );
                    assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
                }
            }
            assert_eq!(nux_player_free(player), NuxStatus::Ok);
            assert_eq!(nux_view_model_instance_free(model), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(file), NuxStatus::Ok);
        }
    }
}

fn scheduling(result: *mut NuxPlayerStepResult) -> NuxPlayerSchedulingInfo {
    let mut scheduling = NuxPlayerSchedulingInfo::default();
    assert_eq!(
        unsafe { nux_player_step_result_scheduling(result, &mut scheduling) },
        NuxStatus::Ok
    );
    scheduling
}

fn animation_name(file: *const NuxFile, artboard_index: usize, index: usize) -> String {
    let mut name = NuxStringView::default();
    assert_eq!(
        unsafe { nux_file_artboard_animation_name(file, artboard_index, index, &mut name) },
        NuxStatus::Ok
    );
    owned(name)
}

#[test]
fn static_player_scheduling_is_independent_from_cpp_keep_going() {
    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let mut player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_static(instance, &mut player) },
        NuxStatus::Ok
    );

    let (status, result) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    assert!(info(result).keep_going, "pinned C++ StaticScene stays true");
    let initial_scheduling = scheduling(result);
    assert!(
        initial_scheduling.dirty,
        "the first zero-time settlement commits the initial runtime snapshot"
    );
    assert!(initial_scheduling.settled);
    assert!(initial_scheduling.render_required);
    assert!(!initial_scheduling.has_wake_deadline);
    assert_eq!(
        initial_scheduling.wake_deadline_clock,
        NuxMonotonicClockDomain::Unspecified
    );
    assert_eq!(initial_scheduling.wake_deadline_monotonic_ns, 0);
    assert_ne!(initial_scheduling.render_revision, 0);

    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, initial_scheduling.render_revision) },
        NuxStatus::Ok
    );
    let (status, settled_result) = step(player, &[], &[], 1.0);
    assert_eq!(status, NuxStatus::Ok);
    let settled = scheduling(settled_result);
    assert!(!settled.dirty);
    assert!(settled.settled);
    assert!(!settled.render_required);
    assert_eq!(settled.render_revision, initial_scheduling.render_revision);

    unsafe {
        nux_player_step_result_free(settled_result);
        nux_player_step_result_free(result);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn linear_step_invalidates_the_presented_revision_and_rejects_stale_acknowledgement() {
    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let timeline = animation_name(file, 1, 0);
    let mut player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_linear_animation_named(instance, view(&timeline), &mut player) },
        NuxStatus::Ok
    );

    let (status, initial) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let initial_scheduling = scheduling(initial);
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, initial_scheduling.render_revision) },
        NuxStatus::Ok
    );

    let (status, advanced) = step(player, &[], &[], 0.25);
    assert_eq!(status, NuxStatus::Ok);
    let advanced_scheduling = scheduling(advanced);
    assert!(advanced_scheduling.dirty);
    assert!(!advanced_scheduling.settled);
    assert!(advanced_scheduling.render_required);
    assert!(advanced_scheduling.render_revision > initial_scheduling.render_revision);
    assert!(!advanced_scheduling.has_wake_deadline);
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, initial_scheduling.render_revision) },
        NuxStatus::HandleMismatch
    );
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, advanced_scheduling.render_revision) },
        NuxStatus::Ok
    );

    unsafe {
        nux_player_step_result_free(advanced);
        nux_player_step_result_free(initial);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn full_loop_period_is_dirty_even_when_linear_time_returns_to_its_start() {
    let bytes = fixture_bytes("looping_timeline_events.riv");
    let rust_artboard = rust_artboard(&bytes, 0);
    let definition = rust_artboard
        .linear_animation_instance(0)
        .expect("fixture animation");
    assert_eq!(
        definition.loop_value(),
        1,
        "oracle requires a looping timeline"
    );
    let period = definition.duration() as f32 / definition.fps() as f32;

    let file = import("looping_timeline_events.riv");
    let instance = artboard(file, 0);
    let timeline = animation_name(file, 0, 0);
    let mut player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_linear_animation_named(instance, view(&timeline), &mut player) },
        NuxStatus::Ok
    );

    let (status, result) = step(player, &[], &[], period);
    assert_eq!(status, NuxStatus::Ok);
    let scheduling = scheduling(result);
    assert!(
        scheduling.dirty,
        "a full loop traverses authored runtime work"
    );
    assert!(!scheduling.settled);

    unsafe {
        nux_player_step_result_free(result);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn legacy_state_machine_mutation_invalidates_a_player_ack_on_the_shared_occurrence() {
    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let mut player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_static(instance, &mut player) },
        NuxStatus::Ok
    );
    let (status, initial) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let revision = scheduling(initial).render_revision;
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, revision) },
        NuxStatus::Ok
    );

    let mut machine = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_state_machine_instance_new(instance, 0, &mut machine) },
        NuxStatus::Ok
    );
    let bool_name = std::ffi::CString::new("bool").unwrap();
    assert_eq!(
        unsafe { nux_state_machine_instance_set_bool(machine, bool_name.as_ptr(), true) },
        NuxStatus::Ok
    );
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, revision) },
        NuxStatus::HandleMismatch
    );
    let (status, after_input) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let after_input_revision = scheduling(after_input).render_revision;
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, after_input_revision) },
        NuxStatus::Ok
    );
    let mut changed = false;
    assert_eq!(
        unsafe { nux_state_machine_instance_advance(instance, machine, 0.016, &mut changed) },
        NuxStatus::Ok
    );
    assert!(changed);
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, after_input_revision) },
        NuxStatus::HandleMismatch
    );

    unsafe {
        nux_state_machine_instance_free(machine);
        nux_player_step_result_free(after_input);
        nux_player_step_result_free(initial);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn legacy_pointer_dispatch_invalidates_a_player_ack_on_the_shared_occurrence() {
    let file = import("click_event.riv");
    let mut instance = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_artboard_instance_new_named(file, view("art-1"), &mut instance) },
        NuxStatus::Ok
    );
    let player = state_player(instance, "sm-1");
    let (status, initial) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let revision = scheduling(initial).render_revision;
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, revision) },
        NuxStatus::Ok
    );

    let mut machine = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_state_machine_instance_new(instance, 0, &mut machine) },
        NuxStatus::Ok
    );
    let mut hit = false;
    assert_eq!(
        unsafe { nux_state_machine_instance_pointer_down(instance, machine, 75.0, 75.0, &mut hit) },
        NuxStatus::Ok
    );
    assert!(hit);
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, revision) },
        NuxStatus::HandleMismatch
    );
    let (status, after_inside) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let inside_revision = scheduling(after_inside).render_revision;
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, inside_revision) },
        NuxStatus::Ok
    );
    assert_eq!(
        unsafe {
            nux_state_machine_instance_pointer_up(instance, machine, 10_000.0, 10_000.0, &mut hit)
        },
        NuxStatus::Ok
    );
    assert!(!hit, "outside dispatch is spatially unconsumed");
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, inside_revision) },
        NuxStatus::HandleMismatch,
        "an outside/exit dispatch can mutate focus and listener phases"
    );

    unsafe {
        nux_state_machine_instance_free(machine);
        nux_player_step_result_free(after_inside);
        nux_player_step_result_free(initial);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn scheduling_snapshot_is_prefix_safe_and_requires_a_successful_step() {
    #[repr(C)]
    struct ExtendedScheduling {
        prefix: NuxPlayerSchedulingInfo,
        suffix_canary: u64,
    }

    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let mut player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_static(instance, &mut player) },
        NuxStatus::Ok
    );
    let (status, result) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);

    let mut undersized = NuxPlayerSchedulingInfo::default();
    undersized.struct_size = (NUX_PLAYER_SCHEDULING_INFO_V3_MIN_SIZE - 1) as u32;
    assert_eq!(
        unsafe { nux_player_step_result_scheduling(result, &mut undersized) },
        NuxStatus::InvalidStructSize
    );

    let mut extended = ExtendedScheduling {
        prefix: NuxPlayerSchedulingInfo::default(),
        suffix_canary: 0x5a5a_a5a5_1122_3344,
    };
    extended.prefix.struct_size = std::mem::size_of::<ExtendedScheduling>() as u32;
    assert_eq!(
        unsafe { nux_player_step_result_scheduling(result, &mut extended.prefix) },
        NuxStatus::Ok
    );
    assert_eq!(
        extended.prefix.struct_size as usize,
        std::mem::size_of::<NuxPlayerSchedulingInfo>()
    );
    assert_eq!(extended.suffix_canary, 0x5a5a_a5a5_1122_3344);
    assert_eq!(
        unsafe { nux_player_acknowledge_presented(player, extended.prefix.render_revision) },
        NuxStatus::Ok
    );

    let invalid_step = NuxPlayerStep {
        struct_size: (NUX_PLAYER_STEP_V3_MIN_SIZE - 1) as u32,
        ..NuxPlayerStep::default()
    };
    let mut failure = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_step(player, &invalid_step, &mut failure) },
        NuxStatus::InvalidStructSize
    );
    let mut failure_scheduling = NuxPlayerSchedulingInfo::default();
    assert_eq!(
        unsafe { nux_player_step_result_scheduling(failure, &mut failure_scheduling) },
        NuxStatus::InvalidStructSize
    );
    let (status, after_failure) = step(player, &[], &[], 1.0);
    assert_eq!(status, NuxStatus::Ok);
    let after_failure_scheduling = scheduling(after_failure);
    assert!(!after_failure_scheduling.dirty);
    assert!(!after_failure_scheduling.render_required);
    assert_eq!(
        after_failure_scheduling.render_revision,
        extended.prefix.render_revision
    );

    unsafe {
        nux_player_step_result_free(after_failure);
        nux_player_step_result_free(failure);
        nux_player_step_result_free(result);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn invalid_input_batch_is_rejected_before_any_value_is_committed() {
    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let player = state_player(instance, "State Machine 1");

    let rejected = [
        NuxPlayerInputChange {
            kind: NuxPlayerInputKind::Bool as u32,
            name: view("bool"),
            bool_value: 1,
            number_value: 0.0,
        },
        NuxPlayerInputChange {
            kind: NuxPlayerInputKind::Number as u32,
            name: view("missing"),
            bool_value: 0,
            number_value: 42.0,
        },
    ];
    let (status, result) = step(player, &rejected, &[], 0.0);
    assert_eq!(status, NuxStatus::NotFound);
    assert!(!result.is_null());
    let mut result_status = NuxStatus::Ok;
    assert_eq!(
        unsafe { nux_player_step_result_status(result, &mut result_status) },
        NuxStatus::Ok
    );
    assert_eq!(result_status, NuxStatus::NotFound);
    unsafe { nux_player_step_result_free(result) };

    // Compare the next operation with an untouched player over a second
    // occurrence. If the first bool leaked from the rejected batch, resetting
    // it would produce a different advance/state-change result.
    let control_instance = artboard(file, 1);
    let control_player = state_player(control_instance, "State Machine 1");
    let reset = [NuxPlayerInputChange {
        kind: NuxPlayerInputKind::Bool as u32,
        name: view("bool"),
        bool_value: 0,
        number_value: 0.0,
    }];
    let (status, result) = step(player, &reset, &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let mut info = NuxPlayerStepInfo::default();
    assert_eq!(
        unsafe { nux_player_step_result_info(result, &mut info) },
        NuxStatus::Ok
    );
    assert_eq!(info.state_change_count, 1);
    for index in 0..info.state_change_count {
        let mut change = NuxPlayerStateChangeView::default();
        assert_eq!(
            unsafe { nux_player_step_result_state_change(result, index, &mut change) },
            NuxStatus::Ok
        );
        assert_eq!(change.layer_index, index);
        assert_eq!(
            change.state_core_type,
            u32::from(
                nuxie_schema::definition_by_name("AnimationState")
                    .unwrap()
                    .type_key
                    .int
            )
        );
    }
    let (control_status, control_result) = step(control_player, &reset, &[], 0.0);
    assert_eq!(control_status, NuxStatus::Ok);
    let mut control_info = NuxPlayerStepInfo::default();
    assert_eq!(
        unsafe { nux_player_step_result_info(control_result, &mut control_info) },
        NuxStatus::Ok
    );
    assert_eq!(info.keep_going, control_info.keep_going);
    assert_eq!(info.state_change_count, control_info.state_change_count);
    assert_eq!(info.event_count, control_info.event_count);

    unsafe {
        nux_player_step_result_free(result);
        nux_player_step_result_free(control_result);
        nux_player_free(control_player);
        nux_artboard_instance_free(control_instance);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn pointer_step_returns_cpp_ordered_reported_events_through_owned_views() {
    let file = import("click_event.riv");
    let mut instance = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_artboard_instance_new_named(file, view("art-1"), &mut instance) },
        NuxStatus::Ok
    );
    let player = state_player(instance, "sm-1");
    let (status, initialization) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    unsafe { nux_player_step_result_free(initialization) };
    let pointers = [
        NuxPlayerPointerEvent {
            kind: NuxPlayerPointerKind::Down as u32,
            x: 75.0,
            y: 75.0,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        },
        NuxPlayerPointerEvent {
            kind: NuxPlayerPointerKind::Up as u32,
            x: 75.0,
            y: 75.0,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        },
    ];
    let (status, result) = step(player, &[], &pointers, 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let mut info = NuxPlayerStepInfo::default();
    assert_eq!(
        unsafe { nux_player_step_result_info(result, &mut info) },
        NuxStatus::Ok
    );
    assert!(info.keep_going);
    assert_eq!(info.pointer_result_count, 2);
    assert_eq!(info.event_count, 1);
    let mut first_hit = NUX_PLAYER_POINTER_HIT_NONE;
    let mut second_hit = NUX_PLAYER_POINTER_HIT_NONE;
    assert_eq!(
        unsafe { nux_player_step_result_pointer(result, 0, &mut first_hit) },
        NuxStatus::Ok
    );
    assert_eq!(
        unsafe { nux_player_step_result_pointer(result, 1, &mut second_hit) },
        NuxStatus::Ok
    );
    assert_ne!(first_hit, NUX_PLAYER_POINTER_HIT_NONE);
    assert_ne!(second_hit, NUX_PLAYER_POINTER_HIT_NONE);

    let mut event = NuxPlayerEventView::default();
    assert_eq!(
        unsafe { nux_player_step_result_event(result, 0, &mut event) },
        NuxStatus::Ok
    );
    assert!(!owned(event.name).is_empty());
    assert_eq!(event.property_count, 0);
    assert_eq!(
        unsafe { nux_player_step_result_event(result, 1, &mut event) },
        NuxStatus::NotFound
    );

    // Pinned C++ `hittest_test.cpp:284-310` reports exactly one cumulative
    // click event for this down/up sequence. The facade-level Rust oracle has
    // the same fixture assertion in nuxie-runtime's cpp_probe suite.
    unsafe {
        nux_player_step_result_free(result);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn step_validates_bounds_and_player_kind_without_mutating() {
    let file = import("circle_clips.riv");
    let instance = artboard(file, 0);
    let mut player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_default(instance, &mut player) },
        NuxStatus::Ok
    );
    let input = [NuxPlayerInputChange {
        kind: NuxPlayerInputKind::Trigger as u32,
        name: view("anything"),
        bool_value: 0,
        number_value: 0.0,
    }];
    let (status, result) = step(player, &input, &[], 0.0);
    assert_eq!(status, NuxStatus::NotFound);
    assert!(!result.is_null());
    unsafe { nux_player_step_result_free(result) };

    let (status, result) = step(player, &[], &[], f32::NAN);
    assert_eq!(status, NuxStatus::InvalidArgument);
    assert!(!result.is_null());
    unsafe {
        nux_player_step_result_free(result);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn step_rejects_invalid_wire_values_and_bounds_before_dispatch() {
    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let player = state_player(instance, "State Machine 1");

    for input in [
        NuxPlayerInputChange {
            kind: u32::MAX,
            name: view("bool"),
            bool_value: 0,
            number_value: 0.0,
        },
        NuxPlayerInputChange {
            kind: NUX_PLAYER_INPUT_KIND_BOOL,
            name: view("bool"),
            bool_value: 2,
            number_value: 0.0,
        },
    ] {
        let (status, result) = step(player, &[input], &[], 0.0);
        assert_eq!(status, NuxStatus::InvalidArgument);
        assert_eq!(
            unsafe { nux_player_step_result_free(result) },
            NuxStatus::Ok
        );
    }

    let oversized_name = vec![b'x'; NUX_PLAYER_STEP_MAX_INPUT_NAME_BYTES + 1];
    let input = NuxPlayerInputChange {
        kind: NUX_PLAYER_INPUT_KIND_BOOL,
        name: NuxStringView {
            data: oversized_name.as_ptr().cast(),
            len: oversized_name.len(),
        },
        bool_value: 1,
        number_value: 0.0,
    };
    let (status, result) = step(player, &[input], &[], 0.0);
    assert_eq!(status, NuxStatus::LimitExceeded);
    assert_eq!(
        unsafe { nux_player_step_result_free(result) },
        NuxStatus::Ok
    );

    for pointer in [
        NuxPlayerPointerEvent {
            kind: u32::MAX,
            x: 0.0,
            y: 0.0,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_DOWN,
            x: 0.0,
            y: 0.0,
            pointer_id: 0,
            timestamp_seconds: f32::NAN,
        },
    ] {
        let (status, result) = step(player, &[], &[pointer], 0.0);
        assert_eq!(status, NuxStatus::InvalidArgument);
        assert_eq!(
            unsafe { nux_player_step_result_free(result) },
            NuxStatus::Ok
        );
    }

    let oversized = NuxPlayerStep {
        pointer_count: NUX_PLAYER_STEP_MAX_POINTERS + 1,
        ..NuxPlayerStep::default()
    };
    let mut result = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_step(player, &oversized, &mut result) },
        NuxStatus::LimitExceeded
    );
    assert_eq!(
        unsafe { nux_player_step_result_free(result) },
        NuxStatus::Ok
    );

    let undersized = NuxPlayerStep {
        struct_size: (NUX_PLAYER_STEP_V3_MIN_SIZE - 1) as u32,
        ..NuxPlayerStep::default()
    };
    assert_eq!(
        unsafe { nux_player_step(player, &undersized, &mut result) },
        NuxStatus::InvalidStructSize
    );
    assert_eq!(
        unsafe { nux_player_step_result_free(result) },
        NuxStatus::Ok
    );

    unsafe {
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn step_accepts_nonzero_timestamps_for_every_pointer_kind() {
    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let player = state_player(instance, "State Machine 1");

    for (kind, timestamp_seconds) in [
        (NUX_PLAYER_POINTER_KIND_DOWN, 1.0),
        (NUX_PLAYER_POINTER_KIND_MOVE, 2.0),
        (NUX_PLAYER_POINTER_KIND_UP, 3.0),
        (NUX_PLAYER_POINTER_KIND_EXIT, 4.0),
    ] {
        let pointer = NuxPlayerPointerEvent {
            kind,
            x: 5.0,
            y: 6.0,
            pointer_id: 7,
            timestamp_seconds,
        };
        let (status, result) = step(player, &[], &[pointer], 0.0);
        assert_eq!(status, NuxStatus::Ok, "pointer kind {kind}");
        assert_eq!(
            unsafe { nux_player_step_result_free(result) },
            NuxStatus::Ok
        );
    }

    assert_eq!(unsafe { nux_player_free(player) }, NuxStatus::Ok);
    assert_eq!(
        unsafe { nux_artboard_instance_free(instance) },
        NuxStatus::Ok
    );
    assert_eq!(unsafe { nux_file_free(file) }, NuxStatus::Ok);
}

#[test]
fn portable_player_step_does_not_implicitly_execute_product_data_programs() {
    let bytes = std::fs::read(
        PathBuf::from(
            option_env!("BAZEL_CARGO_MANIFEST_DIR").unwrap_or(env!("CARGO_MANIFEST_DIR")),
        )
        .join("../../fixtures/univ-1995/seeded_button_pointer_vm.riv"),
    )
    .expect("read exact generated seeded Button regression fixture");
    for timestamp_seconds in [0.0, 123_456.0] {
        let callbacks = NuxRenderCallbacks::default();
        let mut file = std::ptr::null_mut();
        assert_eq!(
            unsafe { nux_file_import(bytes.as_ptr(), bytes.len(), &callbacks, &mut file) },
            NuxStatus::Ok
        );
        let mut instance = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                nux_artboard_instance_new_named(file, view("Seeded Button host"), &mut instance)
            },
            NuxStatus::Ok
        );
        let mut view_model = std::ptr::null_mut();
        assert_eq!(
            unsafe { nux_view_model_instance_new_default(instance, &mut view_model) },
            NuxStatus::Ok
        );
        assert_eq!(
            unsafe { nux_artboard_instance_bind_view_model(instance, view_model) },
            NuxStatus::Ok
        );
        let player = state_player(instance, "Generated Nuxie Nested Dispatch");
        for _ in 0..3 {
            let (status, result) = step(player, &[], &[], 0.016);
            assert_eq!(status, NuxStatus::Ok);
            assert_eq!(
                unsafe { nux_player_step_result_free(result) },
                NuxStatus::Ok
            );
        }
        let pointer = [NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_DOWN,
            x: 160.0,
            y: 52.0,
            pointer_id: 1,
            timestamp_seconds,
        }];
        let (status, result) = step(player, &[], &pointer, 0.016);
        assert_eq!(status, NuxStatus::Ok);
        let mut hit = NUX_PLAYER_POINTER_HIT_NONE;
        assert_eq!(
            unsafe { nux_player_step_result_pointer(result, 0, &mut hit) },
            NuxStatus::Ok
        );
        let step_info = info(result);
        let scheduling = scheduling(result);
        assert_ne!(hit, NUX_PLAYER_POINTER_HIT_NONE);
        // This fixture embeds NUXPCV1 converter programs. The portable C API
        // has no authority to install Nuxie's product adapter, so the pointer
        // hit remains exact while product-authored VM effects stay absent.
        // The trusted product-import suites cover the same programs through
        // their explicit upper-leaf adapter entrypoints.
        assert_eq!(step_info.view_model_change_count, 0);
        // A hit without a supported effect does not change this settled scene.
        // Previously an implicit rebind falsely dirtied it on every advance.
        assert!(!scheduling.dirty);
        // The initial render is still owed: this test never acknowledges it.
        assert!(scheduling.render_required);
        unsafe {
            nux_player_step_result_free(result);
            nux_player_free(player);
            nux_view_model_instance_free(view_model);
            nux_artboard_instance_free(instance);
            nux_file_free(file);
        }
    }
}

#[test]
fn linear_static_and_nested_steps_match_runtime_oracles() {
    let bytes = fixture_bytes("smi_test.riv");
    let file = import("smi_test.riv");

    let linear_instance = artboard(file, 1);
    let timeline = animation_name(file, 1, 0);
    let mut linear_player = std::ptr::null_mut();
    assert_eq!(
        unsafe {
            nux_player_new_linear_animation_named(
                linear_instance,
                view(&timeline),
                &mut linear_player,
            )
        },
        NuxStatus::Ok
    );
    let (status, linear_result) = step(linear_player, &[], &[], 0.25);
    assert_eq!(status, NuxStatus::Ok);

    let mut rust_linear = rust_artboard(&bytes, 1);
    let mut rust_animation = rust_linear
        .linear_animation_instance_named(&timeline)
        .unwrap();
    let rust_advance = rust_linear
        .advance_linear_animation_instance(&mut rust_animation, 0.25)
        .unwrap();
    assert_eq!(info(linear_result).keep_going, rust_advance.keep_going);

    let static_instance = artboard(file, 1);
    let mut static_player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_static(static_instance, &mut static_player) },
        NuxStatus::Ok
    );
    let static_pointer = [NuxPlayerPointerEvent {
        kind: NUX_PLAYER_POINTER_KIND_DOWN,
        x: 5.0,
        y: 6.0,
        pointer_id: 7,
        timestamp_seconds: 0.0,
    }];
    let (status, static_result) = step(static_player, &[], &static_pointer, 123.0);
    assert_eq!(status, NuxStatus::Ok);
    let static_info = info(static_result);
    assert!(
        static_info.keep_going,
        "C++ StaticScene always returns true"
    );
    assert_eq!(static_info.pointer_result_count, 1);
    let mut static_hit = u32::MAX;
    assert_eq!(
        unsafe { nux_player_step_result_pointer(static_result, 0, &mut static_hit) },
        NuxStatus::Ok
    );
    assert_eq!(static_hit, NUX_PLAYER_POINTER_HIT_NONE);

    let nested_instance = artboard(file, 0);
    let mut nested_player = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_new_default(nested_instance, &mut nested_player) },
        NuxStatus::Ok
    );
    let (status, nested_result) = step(nested_player, &[], &[], 0.016);
    assert_eq!(status, NuxStatus::Ok);
    let mut rust_nested = rust_artboard(&bytes, 0);
    let mut rust_machine = rust_nested.default_state_machine_instance().unwrap();
    let expected_nested = rust_nested
        .advance_state_machine_instance(&mut rust_machine, 0.016)
        .unwrap();
    assert_eq!(info(nested_result).keep_going, expected_nested);
    let nested_scheduling = scheduling(nested_result);
    assert_eq!(
        nested_scheduling.settled,
        !rust_machine.needs_advance()
            && rust_machine.reported_event_count() == 0
            && !rust_machine.has_pending_listener_view_model_reports()
    );
    assert!(!nested_scheduling.has_wake_deadline);

    unsafe {
        nux_player_step_result_free(nested_result);
        nux_player_free(nested_player);
        nux_artboard_instance_free(nested_instance);
        nux_player_step_result_free(static_result);
        nux_player_free(static_player);
        nux_artboard_instance_free(static_instance);
        nux_player_step_result_free(linear_result);
        nux_player_free(linear_player);
        nux_artboard_instance_free(linear_instance);
        nux_file_free(file);
    }
}

#[test]
fn live_pinned_cpp_player_step_oracle_matches_c_and_rust() {
    let Some(probe) = std::env::var_os("RIVE_CPP_PROBE").map(PathBuf::from) else {
        eprintln!("skipping live C++ player-step oracle; run `make capi-player-step-oracle`");
        return;
    };
    // The repository's pin, the Makefile's RIVE_RUNTIME_REF, which make
    // passes beside the probe: a copy here would go stale at each pin bump.
    let pinned_revision = std::env::var("RIVE_RUNTIME_REF").expect(
        "RIVE_RUNTIME_REF names the repository's upstream pin; run `make capi-player-step-oracle`",
    );
    let runtime_dir = PathBuf::from(
        std::env::var_os("RIVE_RUNTIME_DIR")
            .unwrap_or_else(|| "/Users/levi/dev/oss/rive-runtime".into()),
    );
    let revision = Command::new("git")
        .args(["-C", runtime_dir.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .expect("read pinned rive-runtime revision");
    assert!(
        revision.status.success(),
        "read pinned rive-runtime revision"
    );
    assert_eq!(
        String::from_utf8(revision.stdout).unwrap().trim(),
        pinned_revision,
        "the C++ oracle must come from the repository's provenance pin"
    );
    let fixture = runtime_dir.join("tests/unit_tests/assets/click_event.riv");
    let output = Command::new(&probe)
        .args([
            "--no-advance",
            "--instance-artboards",
            "--runtime-update",
            "--runtime-advance-and-apply-state-machine",
            "0",
            "0",
            "--runtime-pointer-down-state-machine",
            "0",
            "75",
            "75",
            "--runtime-pointer-up-state-machine",
            "0",
            "75",
            "75",
            "--runtime-advance-and-apply-state-machine",
            "0",
            "0",
            "--file",
        ])
        .arg(&fixture)
        .output()
        .expect("run provenance-checked C++ probe");
    assert!(
        output.status.success(),
        "C++ probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cpp: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let reports = cpp["artboards"][0]["runtimeStateMachineAdvances"]
        .as_array()
        .expect("C++ art-1 state-machine reports");
    let cpp_down_hit = reports[1]["pointerHitResult"].as_u64().unwrap() as u32;
    let cpp_event_count = reports[2]["reportedEventCount"].as_u64().unwrap() as usize;
    let cpp_event_name = reports[2]["reportedEvents"][0]["eventName"]
        .as_str()
        .unwrap();
    let cpp_final_keep_going = reports[3]["advanced"].as_bool().unwrap();
    let cpp_final_state_types = reports[3]["changedStateCoreTypes"].as_array().unwrap();

    let file = import("click_event.riv");
    let mut instance = std::ptr::null_mut();
    assert_eq!(
        unsafe { nux_artboard_instance_new_named(file, view("art-1"), &mut instance) },
        NuxStatus::Ok
    );
    let player = state_player(instance, "sm-1");
    let (status, initialization) = step(player, &[], &[], 0.0);
    assert_eq!(status, NuxStatus::Ok);
    unsafe { nux_player_step_result_free(initialization) };
    let pointers = [
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_DOWN,
            x: 75.0,
            y: 75.0,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_UP,
            x: 75.0,
            y: 75.0,
            pointer_id: 0,
            timestamp_seconds: 0.0,
        },
    ];
    let (status, result) = step(player, &[], &pointers, 0.0);
    assert_eq!(status, NuxStatus::Ok);
    let c_info = info(result);
    let c_scheduling = scheduling(result);
    let mut c_down_hit = NUX_PLAYER_POINTER_HIT_NONE;
    assert_eq!(
        unsafe { nux_player_step_result_pointer(result, 0, &mut c_down_hit) },
        NuxStatus::Ok
    );
    let mut c_event = NuxPlayerEventView::default();
    assert_eq!(
        unsafe { nux_player_step_result_event(result, 0, &mut c_event) },
        NuxStatus::Ok
    );
    assert_eq!(c_down_hit, cpp_down_hit);
    assert_eq!(c_info.event_count, cpp_event_count);
    assert_eq!(owned(c_event.name), cpp_event_name);
    assert_eq!(c_info.keep_going, cpp_final_keep_going);
    assert_eq!(c_info.state_change_count, cpp_final_state_types.len());

    let bytes = fixture_bytes("click_event.riv");
    let mut rust_instance = rust_artboard(&bytes, 0);
    let mut rust_machine = rust_instance.state_machine_instance_named("sm-1").unwrap();
    let _ = rust_instance
        .advance_state_machine_instance(&mut rust_machine, 0.0)
        .unwrap();
    let rust_down_hit = rust_machine.pointer_down(75.0, 75.0, 0);
    let _ = rust_machine.pointer_up(75.0, 75.0, 0);
    let rust_immediate_event_count = rust_machine.reported_event_count();
    let _ = rust_machine.take_reported_events();
    let rust_advance = rust_instance
        .advance_state_machine_instances(std::slice::from_mut(&mut rust_machine), 0.0, true)
        .unwrap();
    let rust_down_hit = match rust_down_hit {
        nuxie::RuntimeHitResult::None => NUX_PLAYER_POINTER_HIT_NONE,
        nuxie::RuntimeHitResult::Hit => NUX_PLAYER_POINTER_HIT_HIT,
        nuxie::RuntimeHitResult::HitOpaque => NUX_PLAYER_POINTER_HIT_HIT_OPAQUE,
    };
    assert_eq!(rust_down_hit, cpp_down_hit);
    assert_eq!(rust_immediate_event_count, cpp_event_count);
    assert_eq!(rust_advance.keep_going, cpp_final_keep_going);
    assert_eq!(c_scheduling.dirty, rust_advance.changed);
    assert!(!c_scheduling.has_wake_deadline);
    assert_eq!(
        rust_machine.changed_state_count(),
        cpp_final_state_types.len()
    );

    unsafe {
        nux_player_step_result_free(result);
        nux_player_free(player);
        nux_artboard_instance_free(instance);
        nux_file_free(file);
    }
}

#[test]
fn semantic_snapshot_requires_presented_occurrence_and_survives_player_release() {
    let file = import("smi_test.riv");
    let instance = artboard(file, 1);
    let other_instance = artboard(file, 1);
    let mut player = std::ptr::null_mut();
    let mut other = std::ptr::null_mut();
    unsafe {
        assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);
        assert_eq!(
            nux_player_new_static(other_instance, &mut other),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
        let mut snapshot = std::ptr::null_mut();
        assert_eq!(
            nux_player_semantic_snapshot(player, &mut snapshot),
            NuxStatus::HandleMismatch
        );
        assert!(snapshot.is_null());
        let (status, result) = step(player, &[], &[], 0.0);
        assert_eq!(status, NuxStatus::Ok);
        let revision = scheduling(result).render_revision;
        assert_eq!(
            nux_player_acknowledge_presented(player, revision),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_semantic_snapshot(player, &mut snapshot),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_validate_semantic_snapshot(player, snapshot),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_validate_semantic_snapshot(other, snapshot),
            NuxStatus::HandleMismatch
        );
        assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(other), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(other_instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
        let mut info = NuxSemanticSnapshotInfo {
            struct_size: std::mem::size_of::<NuxSemanticSnapshotInfo>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_semantic_snapshot_info(snapshot, &mut info),
            NuxStatus::Ok
        );
        assert_eq!(info.render_revision, revision);
        assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
    }
}

#[test]
fn semantic_snapshot_captures_authored_dropdown_tree() {
    let file = import("semantic/data_binding_lists.riv");
    let instance = artboard(file, 0);
    let mut model = std::ptr::null_mut();
    let mut player = std::ptr::null_mut();
    let mut static_player = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_view_model_instance_new_default(instance, &mut model),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_bind_view_model(instance, model),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_default(instance, &mut player), NuxStatus::Ok);
        assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
        let mut revision = 0;
        for _ in 0..10 {
            let (status, result) = step(player, &[], &[], 0.1);
            assert_eq!(status, NuxStatus::Ok);
            revision = scheduling(result).render_revision;
            assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
        }
        assert_eq!(
            nux_player_acknowledge_presented(player, revision),
            NuxStatus::Ok
        );
        let mut snapshot = std::ptr::null_mut();
        assert_eq!(
            nux_player_semantic_snapshot(player, &mut snapshot),
            NuxStatus::Ok
        );
        let mut info = NuxSemanticSnapshotInfo {
            struct_size: std::mem::size_of::<NuxSemanticSnapshotInfo>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_semantic_snapshot_info(snapshot, &mut info),
            NuxStatus::Ok
        );
        assert!(info.node_count > 1);
        let mut found = false;
        let mut button_id = 0;
        for index in 0..info.node_count {
            let mut node = NuxSemanticNodeView {
                struct_size: std::mem::size_of::<NuxSemanticNodeView>() as u32,
                ..Default::default()
            };
            assert_eq!(
                nux_semantic_snapshot_node(snapshot, index, &mut node),
                NuxStatus::Ok
            );
            if owned(node.label) == "Select a fandom" {
                assert_eq!(node.actions, 1, "dropdown exposes authored tap only");
                assert_ne!(
                    node.state_flags & 1,
                    0,
                    "authored dropdown initially expanded"
                );
                found = true;
                button_id = node.id;
            }
        }
        assert!(found, "authored dropdown label is exposed through C");
        assert_eq!(
            nux_player_new_static(instance, &mut static_player),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_enable_semantics(static_player), NuxStatus::Ok);
        assert_eq!(
            nux_player_validate_semantic_snapshot(static_player, snapshot),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_queue_semantic_action(player, snapshot, button_id, 99),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_player_queue_semantic_action(player, snapshot, button_id, 1),
            NuxStatus::NotFound
        );
        assert_eq!(
            nux_player_queue_semantic_action(player, snapshot, u32::MAX, 0),
            NuxStatus::NotFound
        );
        assert_eq!(
            nux_player_queue_semantic_action(static_player, snapshot, button_id, 0),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_queue_semantic_action(player, snapshot, button_id, 0),
            NuxStatus::HandleMismatch
        );
        for _ in 0..10 {
            let (status, result) = step(player, &[], &[], 0.1);
            assert_eq!(status, NuxStatus::Ok);
            revision = scheduling(result).render_revision;
            assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
        }
        assert_eq!(
            nux_player_acknowledge_presented(player, revision),
            NuxStatus::Ok
        );
        let mut changed = std::ptr::null_mut();
        assert_eq!(
            nux_player_semantic_snapshot(player, &mut changed),
            NuxStatus::Ok
        );
        let mut changed_info = NuxSemanticSnapshotInfo {
            struct_size: std::mem::size_of::<NuxSemanticSnapshotInfo>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_semantic_snapshot_info(changed, &mut changed_info),
            NuxStatus::Ok
        );
        let mut closed = false;
        for index in 0..changed_info.node_count {
            let mut node = NuxSemanticNodeView {
                struct_size: std::mem::size_of::<NuxSemanticNodeView>() as u32,
                ..Default::default()
            };
            assert_eq!(
                nux_semantic_snapshot_node(changed, index, &mut node),
                NuxStatus::Ok
            );
            if node.id == button_id {
                assert_eq!(node.state_flags & 1, 0, "authored tap closes dropdown");
                closed = true;
            }
        }
        assert!(closed);
        assert_eq!(nux_semantic_snapshot_free(changed), NuxStatus::Ok);
        assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
        assert_eq!(nux_player_free(static_player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_view_model_instance_free(model), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}
