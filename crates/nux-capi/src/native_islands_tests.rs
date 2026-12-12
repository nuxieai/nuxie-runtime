//! C-ABI regression tests for Workstream R1:
//! - UNIV-7223: lifted surface flight pose, opacity, and clips in `nux_player_island_frames`
//! - UNIV-7520: host intrinsic natural size via `nux_player_island_natural_size_set`
//! - UNIV-7142: engine-drawn slider pointer capture (`NUX_PLAYER_PRESS_SLIDE`, `value`, `taken_pointers`)
//! - UNIV-7170: engine-drawn text field editing (`NuxPlayerTextEdit`, step-named reads, focus keys)

use super::*;
use nuxie::engine::ObjectRef;
use nuxie::engine::flight::{
    PROP_LIVE_FLIGHT_FADE, PROP_LIVE_FLIGHT_KEY, PROP_LIVE_FLIGHT_PATH_X,
    PROP_LIVE_FLIGHT_PROGRESS, PROP_LIVE_FLIGHT_SIZE_MODE, TYPE_LIVE_FLIGHT,
};
use nuxie::engine::input::{
    PROP_TEXT_INPUT_MAX_CHARS, PROP_TEXT_INPUT_MULTILINE, PROP_TEXT_INPUT_TEXT, TYPE_TEXT_INPUT,
};
use nuxie::engine::nxcb::{NxcbBuilder, SurfaceFlightRef};
use nuxie::engine::scene::TYPE_LAYOUT_COMPONENT;
use nuxie::engine::scroll::{PROP_DRAG_DIRECTION, PROP_SCROLL_INTERACTIVE, TYPE_SCROLL_CONSTRAINT};
use nuxie::engine::text::{PROP_TEXT_STYLE_FONT_SIZE, TYPE_TEXT_STYLE};
use nuxie_runtime::css_layout::keys as css_keys;
use std::cell::RefCell;
use std::ffi::c_void;

struct EngineFixture {
    file: *mut NuxFile,
    artboard: *mut NuxArtboardInstance,
    player: *mut NuxPlayer,
}

impl EngineFixture {
    fn new(width: f32, height: f32) -> Self {
        unsafe {
            let mut file = ptr::null_mut();
            assert_eq!(
                nux_file_new_empty(width, height, &NuxRenderCallbacks::default(), &mut file),
                NuxStatus::Ok
            );
            let font_bytes = include_bytes!("../../../fixtures/fonts/roboto-input.ttf");
            assert_eq!(
                nux_file_register_font(
                    file,
                    NuxStringView::from_static("roboto"),
                    font_bytes.as_ptr(),
                    font_bytes.len(),
                ),
                NuxStatus::Ok
            );
            let mut artboard = ptr::null_mut();
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            let mut player = ptr::null_mut();
            assert_eq!(nux_player_new_default(artboard, &mut player), NuxStatus::Ok);
            Self {
                file,
                artboard,
                player,
            }
        }
    }

    fn apply_nxcb(&self, bytes: Vec<u8>) -> *mut NuxPlayerStepResult {
        let cell = Box::new(RefCell::new(Some(bytes)));
        let ctx = Box::into_raw(cell).cast::<c_void>();
        unsafe extern "C" fn drive(
            context: *mut c_void,
            _round: *const NuxPlayerDriverRound,
            writer: *mut NuxSceneWriter,
        ) -> NuxStatus {
            let cell = unsafe { &*context.cast::<RefCell<Option<Vec<u8>>>>() };
            let Some(payload) = cell.borrow_mut().take() else {
                return NuxStatus::Ok;
            };
            let target = NuxSceneObject {
                struct_size: std::mem::size_of::<NuxSceneObject>() as u32,
                local_id: 0,
                path: ptr::null(),
                path_len: 0,
                row_keys: ptr::null(),
                row_key_count: 0,
                created_id: 0,
                object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            };
            let mut outcome: NuxSceneCommandOutcome = unsafe { std::mem::zeroed() };
            outcome.struct_size = std::mem::size_of::<NuxSceneCommandOutcome>() as u32;
            let status = unsafe {
                nux_scene_writer_apply_commands(
                    writer,
                    &target,
                    payload.as_ptr(),
                    payload.len(),
                    &mut outcome,
                )
            };
            if status != NuxStatus::Ok || outcome.refusal != 0 {
                return NuxStatus::InvalidArgument;
            }
            NuxStatus::Ok
        }
        unsafe extern "C" fn release(context: *mut c_void) {
            unsafe {
                drop(Box::from_raw(context.cast::<RefCell<Option<Vec<u8>>>>()));
            }
        }
        unsafe {
            let driver = NuxPlayerDriver {
                struct_size: std::mem::size_of::<NuxPlayerDriver>() as u32,
                context: ctx,
                drive: Some(drive),
                release: Some(release),
            };
            assert_eq!(nux_player_driver_set(self.player, &driver), NuxStatus::Ok);
            let step = NuxPlayerStep::default();
            let mut res = ptr::null_mut();
            assert_eq!(nux_player_step(self.player, &step, &mut res), NuxStatus::Ok);
            assert_eq!(nux_player_driver_clear(self.player), NuxStatus::Ok);
            res
        }
    }

    fn step_with(&self, step: &NuxPlayerStep) -> *mut NuxPlayerStepResult {
        unsafe {
            let mut res = ptr::null_mut();
            assert_eq!(nux_player_step(self.player, step, &mut res), NuxStatus::Ok);
            res
        }
    }
}

impl Drop for EngineFixture {
    fn drop(&mut self) {
        unsafe {
            let _ = nux_player_free(self.player);
            let _ = nux_artboard_instance_free(self.artboard);
            let _ = nux_file_free(self.file);
        }
    }
}

fn created_obj(id: u64) -> NuxSceneObject {
    NuxSceneObject {
        struct_size: std::mem::size_of::<NuxSceneObject>() as u32,
        local_id: 0,
        path: ptr::null(),
        path_len: 0,
        row_keys: ptr::null(),
        row_key_count: 0,
        created_id: id,
        object_kind: NUX_SCENE_COMMAND_OBJECT_ID,
    }
}

fn read_text(
    player: *const NuxPlayer,
    step: *const NuxPlayerStepResult,
    obj: &NuxSceneObject,
) -> String {
    unsafe {
        let mut len = 0usize;
        assert_eq!(
            nux_player_scene_text_copy(player, step, obj, ptr::null_mut(), 0, &mut len),
            NuxStatus::Ok
        );
        let mut buf = vec![0u8; len];
        let mut copied = 0usize;
        assert_eq!(
            nux_player_scene_text_copy(player, step, obj, buf.as_mut_ptr(), buf.len(), &mut copied),
            NuxStatus::Ok
        );
        assert_eq!(copied, len);
        String::from_utf8(buf).expect("utf8")
    }
}

#[test]
fn capi_univ_7223_island_frame_under_lifted_flight_and_unsolvable_flight() {
    let fx = EngineFixture::new(400.0, 300.0);
    let inset_top_kind = css_keys::INSET_TOP_KIND;
    let inset_left_kind = css_keys::INSET_TOP_KIND + 9;
    let mut b = NxcbBuilder::new();
    // Clipped + hidden ancestor (1) -> lifted root (3) -> island (5); destination (10) at (200, 100).
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Loaded(0)), None)
        .create(2, css_keys::LAYOUT_CSS_STYLE, Some(ObjectRef::Id(1)), None)
        .set_unsigned(ObjectRef::Id(2), css_keys::POSITION, 2)
        .set_unsigned(ObjectRef::Id(2), inset_left_kind, 1)
        .set_number(ObjectRef::Id(2), inset_left_kind + 1, 0.0)
        .set_unsigned(ObjectRef::Id(2), inset_top_kind, 1)
        .set_number(ObjectRef::Id(2), inset_top_kind + 1, 0.0)
        .set_unsigned(ObjectRef::Id(2), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(2), css_keys::WIDTH_KIND + 1, 60.0)
        .set_unsigned(ObjectRef::Id(2), css_keys::HEIGHT_KIND, 1)
        .set_number(ObjectRef::Id(2), css_keys::HEIGHT_KIND + 1, 40.0)
        .set_unsigned(ObjectRef::Id(2), css_keys::OVERFLOW_X, 2)
        .set_unsigned(ObjectRef::Id(2), css_keys::OVERFLOW_Y, 2)
        .set_unsigned(ObjectRef::Id(2), css_keys::VISIBILITY, 1)
        .create(3, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Id(1)), None)
        .create(4, css_keys::LAYOUT_CSS_STYLE, Some(ObjectRef::Id(3)), None)
        .set_unsigned(ObjectRef::Id(4), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(4), css_keys::WIDTH_KIND + 1, 100.0)
        .set_unsigned(ObjectRef::Id(4), css_keys::HEIGHT_KIND, 1)
        .set_number(ObjectRef::Id(4), css_keys::HEIGHT_KIND + 1, 50.0)
        .create(5, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Id(3)), None)
        .create(6, css_keys::LAYOUT_CSS_STYLE, Some(ObjectRef::Id(5)), None)
        .set_unsigned(ObjectRef::Id(6), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(6), css_keys::WIDTH_KIND + 1, 80.0)
        .set_unsigned(ObjectRef::Id(6), css_keys::HEIGHT_KIND, 1)
        .set_number(ObjectRef::Id(6), css_keys::HEIGHT_KIND + 1, 40.0)
        .create(
            10,
            TYPE_LAYOUT_COMPONENT,
            Some(ObjectRef::Loaded(0)),
            Some(ObjectRef::Id(1)),
        )
        .create(
            11,
            css_keys::LAYOUT_CSS_STYLE,
            Some(ObjectRef::Id(10)),
            None,
        )
        .set_unsigned(ObjectRef::Id(11), css_keys::POSITION, 2)
        .set_unsigned(ObjectRef::Id(11), inset_left_kind, 1)
        .set_number(ObjectRef::Id(11), inset_left_kind + 1, 200.0)
        .set_unsigned(ObjectRef::Id(11), inset_top_kind, 1)
        .set_number(ObjectRef::Id(11), inset_top_kind + 1, 100.0)
        .set_unsigned(ObjectRef::Id(11), css_keys::BOX_SIZING, 1)
        .set_unsigned(ObjectRef::Id(11), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(11), css_keys::WIDTH_KIND + 1, 100.0)
        .set_unsigned(ObjectRef::Id(11), css_keys::HEIGHT_KIND, 1)
        .set_number(ObjectRef::Id(11), css_keys::HEIGHT_KIND + 1, 50.0)
        .create(20, TYPE_LIVE_FLIGHT, Some(ObjectRef::Loaded(0)), None)
        .set_unsigned(ObjectRef::Id(20), PROP_LIVE_FLIGHT_KEY, 1)
        .set_unsigned(ObjectRef::Id(20), PROP_LIVE_FLIGHT_SIZE_MODE, 0)
        .set_number(ObjectRef::Id(20), PROP_LIVE_FLIGHT_PROGRESS, 0.5)
        .set_number(ObjectRef::Id(20), PROP_LIVE_FLIGHT_PATH_X, 20.0)
        .set_number(ObjectRef::Id(20), PROP_LIVE_FLIGHT_FADE, 0.75);
    let r0 = fx.apply_nxcb(b.finish());
    unsafe { assert_eq!(nux_player_step_result_free(r0), NuxStatus::Ok) };

    let mut fb = NxcbBuilder::new();
    fb.begin_flights(&[SurfaceFlightRef {
        record: ObjectRef::Id(20),
        element: ObjectRef::Id(3),
        from: ObjectRef::Id(3),
        to: ObjectRef::Id(10),
        anchor: ObjectRef::Loaded(0),
        from_row_root: None,
        to_row_root: None,
    }]);
    let r1 = fx.apply_nxcb(fb.finish());

    let island_obj = created_obj(5);
    let mut frame = NuxIslandFrame {
        struct_size: std::mem::size_of::<NuxIslandFrame>() as u32,
        ..Default::default()
    };
    let mut clip_total = 99usize;
    unsafe {
        assert_eq!(
            nux_player_island_frames(
                fx.player,
                r1,
                &island_obj,
                1,
                &mut frame,
                ptr::null_mut(),
                0,
                &mut clip_total,
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(r1), NuxStatus::Ok);
    }
    assert_eq!(frame.visible, 1);
    assert!((frame.world_transform[4] - 120.0).abs() < 0.5);
    assert!((frame.world_transform[5] - 50.0).abs() < 0.5);
    assert!((frame.opacity - 0.75).abs() < 1e-3);
    assert_eq!(frame.clip_count, 0);
    assert_eq!(clip_total, 0);

    // Unsolvable flight: Layout-mode flight to a newly created asleep 0x0 target (25)
    // cannot capture `to`, so flight cannot lift -> visible == 0.
    let mut ub = NxcbBuilder::new();
    ub.end_flights()
        .create(
            25,
            TYPE_LAYOUT_COMPONENT,
            Some(ObjectRef::Loaded(0)),
            Some(ObjectRef::Id(10)),
        )
        .sleep(true, &[ObjectRef::Id(25)])
        .create(26, TYPE_LIVE_FLIGHT, Some(ObjectRef::Loaded(0)), None)
        .set_unsigned(ObjectRef::Id(26), PROP_LIVE_FLIGHT_KEY, 2)
        .set_unsigned(ObjectRef::Id(26), PROP_LIVE_FLIGHT_SIZE_MODE, 1)
        .set_number(ObjectRef::Id(26), PROP_LIVE_FLIGHT_PROGRESS, 0.5)
        .begin_flights(&[SurfaceFlightRef {
            record: ObjectRef::Id(26),
            element: ObjectRef::Id(3),
            from: ObjectRef::Id(3),
            to: ObjectRef::Id(25),
            anchor: ObjectRef::Loaded(0),
            from_row_root: None,
            to_row_root: None,
        }]);
    let r2 = fx.apply_nxcb(ub.finish());
    let mut frame2 = NuxIslandFrame {
        struct_size: std::mem::size_of::<NuxIslandFrame>() as u32,
        ..Default::default()
    };
    unsafe {
        assert_eq!(
            nux_player_island_frames(
                fx.player,
                r2,
                &island_obj,
                1,
                &mut frame2,
                ptr::null_mut(),
                0,
                &mut clip_total,
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(r2), NuxStatus::Ok);
    }
    assert_eq!(frame2.visible, 0);
}

#[test]
fn capi_univ_7520_island_natural_size_set_and_css_composition() {
    let fx = EngineFixture::new(400.0, 300.0);
    let pad_right = css_keys::PADDING_TOP + 2;
    let pad_left = css_keys::PADDING_TOP + 6;
    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Loaded(0)), None)
        .create(2, css_keys::LAYOUT_CSS_STYLE, Some(ObjectRef::Id(1)), None)
        .set_unsigned(ObjectRef::Id(2), css_keys::DISPLAY, 1)
        .set_unsigned(ObjectRef::Id(2), css_keys::FLEX_DIRECTION, 2)
        .set_unsigned(ObjectRef::Id(2), css_keys::ALIGN_ITEMS, 4)
        .set_unsigned(ObjectRef::Id(2), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(2), css_keys::WIDTH_KIND + 1, 400.0)
        // Auto-sized island box (10) with horizontal padding 8px each side.
        .create(10, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Id(1)), None)
        .create(
            11,
            css_keys::LAYOUT_CSS_STYLE,
            Some(ObjectRef::Id(10)),
            None,
        )
        .set_number(ObjectRef::Id(11), pad_left, 8.0)
        .set_number(ObjectRef::Id(11), pad_right, 8.0)
        // Non-box node (20) for InvalidArgument check.
        .create(20, TYPE_TEXT_INPUT, Some(ObjectRef::Id(1)), None);
    let r0 = fx.apply_nxcb(b.finish());
    unsafe { assert_eq!(nux_player_step_result_free(r0), NuxStatus::Ok) };

    let box_obj = created_obj(10);
    let non_box_obj = created_obj(20);
    let missing_obj = created_obj(999);

    unsafe {
        // Validation errors.
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &box_obj, 2, 10.0, 10.0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &box_obj, 1, -1.0, 10.0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &box_obj, 1, f32::NAN, 10.0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &non_box_obj, 1, 50.0, 20.0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &missing_obj, 1, 50.0, 20.0),
            NuxStatus::NotFound
        );

        // Set natural size (100, 36) -> border-box 116x36, content 100x36.
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &box_obj, 1, 100.0, 36.0),
            NuxStatus::Ok
        );
    }
    let r1 = fx.step_with(&NuxPlayerStep::default());
    let mut frame = NuxIslandFrame {
        struct_size: std::mem::size_of::<NuxIslandFrame>() as u32,
        ..Default::default()
    };
    let mut clips = 0usize;
    unsafe {
        assert_eq!(
            nux_player_island_frames(
                fx.player,
                r1,
                &box_obj,
                1,
                &mut frame,
                ptr::null_mut(),
                0,
                &mut clips,
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(r1), NuxStatus::Ok);
    }
    assert!((frame.frame_max_x - 116.0).abs() < 1e-3);
    assert!((frame.frame_max_y - 36.0).abs() < 1e-3);
    assert!((frame.content_max_x - frame.content_min_x - 100.0).abs() < 1e-3);
    assert!((frame.content_max_y - frame.content_min_y - 36.0).abs() < 1e-3);

    // Update natural size on an already-settled box -> verify step-4 rect writeback updates frame.
    unsafe {
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &box_obj, 1, 180.0, 48.0),
            NuxStatus::Ok
        );
    }
    let r1b = fx.step_with(&NuxPlayerStep::default());
    let mut frame1b = NuxIslandFrame {
        struct_size: std::mem::size_of::<NuxIslandFrame>() as u32,
        ..Default::default()
    };
    unsafe {
        assert_eq!(
            nux_player_island_frames(
                fx.player,
                r1b,
                &box_obj,
                1,
                &mut frame1b,
                ptr::null_mut(),
                0,
                &mut clips,
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(r1b), NuxStatus::Ok);
    }
    assert!((frame1b.frame_max_x - 196.0).abs() < 1e-3);
    assert!((frame1b.frame_max_y - 48.0).abs() < 1e-3);
    assert!((frame1b.content_max_x - frame1b.content_min_x - 180.0).abs() < 1e-3);
    assert!((frame1b.content_max_y - frame1b.content_min_y - 48.0).abs() < 1e-3);

    // Clear natural size -> reverts to padding-only width 16, height 0.
    unsafe {
        assert_eq!(
            nux_player_island_natural_size_set(fx.player, &box_obj, 0, f32::NAN, -5.0),
            NuxStatus::Ok
        );
    }
    let r2 = fx.step_with(&NuxPlayerStep::default());
    let mut frame2 = NuxIslandFrame {
        struct_size: std::mem::size_of::<NuxIslandFrame>() as u32,
        ..Default::default()
    };
    unsafe {
        assert_eq!(
            nux_player_island_frames(
                fx.player,
                r2,
                &box_obj,
                1,
                &mut frame2,
                ptr::null_mut(),
                0,
                &mut clips,
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(r2), NuxStatus::Ok);
    }
    assert!((frame2.frame_max_x - 16.0).abs() < 1e-3);
    assert!((frame2.frame_max_y - 0.0).abs() < 1e-3);
}

#[test]
fn capi_univ_7142_slider_pointer_drag_taken_pointers_and_backcompat_struct_size() {
    let fx = EngineFixture::new(300.0, 120.0);
    let pad_right = css_keys::PADDING_TOP + 2;
    let pad_left = css_keys::PADDING_TOP + 6;
    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Loaded(0)), None)
        .create(2, css_keys::LAYOUT_CSS_STYLE, Some(ObjectRef::Id(1)), None)
        .set_unsigned(ObjectRef::Id(2), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(2), css_keys::WIDTH_KIND + 1, 300.0)
        .set_unsigned(ObjectRef::Id(2), css_keys::HEIGHT_KIND, 1)
        .set_number(ObjectRef::Id(2), css_keys::HEIGHT_KIND + 1, 120.0)
        .set_unsigned(ObjectRef::Id(2), css_keys::OVERFLOW_X, 3)
        .create(3, TYPE_SCROLL_CONSTRAINT, Some(ObjectRef::Id(1)), None)
        .set_unsigned(ObjectRef::Id(3), PROP_DRAG_DIRECTION, 0)
        .set_bool(ObjectRef::Id(3), PROP_SCROLL_INTERACTIVE, true)
        // Slider track (10): width 220 with 10px left/right padding -> content 200.
        .create(10, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Id(1)), None)
        .create(
            11,
            css_keys::LAYOUT_CSS_STYLE,
            Some(ObjectRef::Id(10)),
            None,
        )
        .set_unsigned(ObjectRef::Id(11), css_keys::BOX_SIZING, 1)
        .set_unsigned(ObjectRef::Id(11), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(11), css_keys::WIDTH_KIND + 1, 220.0)
        .set_unsigned(ObjectRef::Id(11), css_keys::HEIGHT_KIND, 1)
        .set_number(ObjectRef::Id(11), css_keys::HEIGHT_KIND + 1, 44.0)
        .set_number(ObjectRef::Id(11), pad_left, 10.0)
        .set_number(ObjectRef::Id(11), pad_right, 10.0)
        .set_unsigned(ObjectRef::Id(11), css_keys::PRESSABLE, 2);
    let r0 = fx.apply_nxcb(b.finish());
    unsafe { assert_eq!(nux_player_step_result_free(r0), NuxStatus::Ok) };

    let pointers = [
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_DOWN,
            x: 60.0, // (60-10)/200 = 0.25
            y: 20.0,
            pointer_id: 42,
            timestamp_seconds: 0.0,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_MOVE,
            x: 160.0, // (160-10)/200 = 0.75
            y: 80.0,  // outside vertically, still captured!
            pointer_id: 42,
            timestamp_seconds: 0.016,
        },
        NuxPlayerPointerEvent {
            kind: NUX_PLAYER_POINTER_KIND_UP,
            x: 110.0, // (110-10)/200 = 0.50
            y: 20.0,
            pointer_id: 42,
            timestamp_seconds: 0.032,
        },
    ];
    let step = NuxPlayerStep {
        pointers: pointers.as_ptr(),
        pointer_count: pointers.len(),
        elapsed_seconds: 0.016,
        ..NuxPlayerStep::default()
    };
    let res = fx.step_with(&step);

    unsafe {
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(nux_player_step_result_info(res, &mut info), NuxStatus::Ok);
        assert_eq!(info.taken_pointer_count, 1);
        let mut taken_id = -1i32;
        assert_eq!(
            nux_player_step_result_taken_pointer(res, 0, &mut taken_id),
            NuxStatus::Ok
        );
        assert_eq!(taken_id, 42);

        assert_eq!(info.press_count, 3);
        let expected = [0.25f32, 0.75, 0.50];
        for (i, exp) in expected.iter().enumerate() {
            let mut press = NuxPlayerPress {
                struct_size: std::mem::size_of::<NuxPlayerPress>() as u32,
                kind: 0,
                object: NuxSceneCommandObject::default(),
                has_text: false,
                text: NuxStringView::default(),
                path: ptr::null(),
                path_len: 0,
                row_keys: ptr::null(),
                row_key_count: 0,
                value: -1.0,
            };
            assert_eq!(
                nux_player_step_result_press(res, i, &mut press),
                NuxStatus::Ok
            );
            assert_eq!(press.kind, NUX_PLAYER_PRESS_SLIDE);
            assert_eq!(press.object.kind, NUX_SCENE_COMMAND_OBJECT_ID);
            assert_eq!(press.object.value, 10);
            assert!((press.value - *exp).abs() < 1e-3);
        }

        // Backwards-compatible caller whose NuxPlayerPress ends before `value`:
        let pre_value_size =
            std::mem::offset_of!(NuxPlayerPress, row_key_count) + std::mem::size_of::<usize>();
        let mut older = NuxPlayerPress {
            struct_size: pre_value_size as u32,
            kind: 0,
            object: NuxSceneCommandObject::default(),
            has_text: false,
            text: NuxStringView::default(),
            path: ptr::null(),
            path_len: 0,
            row_keys: ptr::null(),
            row_key_count: 0,
            value: 99.0,
        };
        assert_eq!(
            nux_player_step_result_press(res, 0, &mut older),
            NuxStatus::Ok
        );
        assert_eq!(older.kind, NUX_PLAYER_PRESS_SLIDE);
        assert_eq!(older.value, 99.0, "must not write past caller struct_size");

        assert_eq!(nux_player_step_result_free(res), NuxStatus::Ok);
    }
}

#[test]
fn capi_univ_7170_text_edits_step_named_reads_emoji_and_focus_keys() {
    let fx = EngineFixture::new(320.0, 120.0);
    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ObjectRef::Loaded(0)), None)
        .create(2, css_keys::LAYOUT_CSS_STYLE, Some(ObjectRef::Id(1)), None)
        .set_unsigned(ObjectRef::Id(2), css_keys::WIDTH_KIND, 1)
        .set_number(ObjectRef::Id(2), css_keys::WIDTH_KIND + 1, 240.0)
        .set_unsigned(ObjectRef::Id(2), css_keys::HEIGHT_KIND, 1)
        .set_number(ObjectRef::Id(2), css_keys::HEIGHT_KIND + 1, 44.0)
        .create(3, TYPE_TEXT_INPUT, Some(ObjectRef::Id(1)), None)
        .set_text(ObjectRef::Id(3), PROP_TEXT_INPUT_TEXT, "hi")
        .set_bool(ObjectRef::Id(3), PROP_TEXT_INPUT_MULTILINE, false)
        .set_unsigned(ObjectRef::Id(3), PROP_TEXT_INPUT_MAX_CHARS, 6)
        .create(4, TYPE_TEXT_STYLE, Some(ObjectRef::Id(3)), None)
        .set_number(ObjectRef::Id(4), PROP_TEXT_STYLE_FONT_SIZE, 16.0);
    let r0 = fx.apply_nxcb(b.finish());
    let ti_obj = created_obj(3);

    // 1. Focus, Replace with emoji ("a😀b", utf16 len 4), Select(1, 3) around emoji.
    let emoji = "a😀b";
    let edits = [
        NuxPlayerTextEdit {
            target: ti_obj,
            kind: NUX_PLAYER_TEXT_EDIT_FOCUS,
            ..NuxPlayerTextEdit::default()
        },
        NuxPlayerTextEdit {
            target: ti_obj,
            kind: NUX_PLAYER_TEXT_EDIT_REPLACE,
            range_start: 0,
            range_end: 2,
            text: NuxStringView {
                data: emoji.as_ptr().cast(),
                len: emoji.len(),
            },
            ..NuxPlayerTextEdit::default()
        },
        NuxPlayerTextEdit {
            target: ti_obj,
            kind: NUX_PLAYER_TEXT_EDIT_SELECT,
            sel_start: 1,
            sel_end: 3,
            ..NuxPlayerTextEdit::default()
        },
    ];
    let step1 = NuxPlayerStep {
        text_edits: edits.as_ptr(),
        text_edit_count: edits.len(),
        ..NuxPlayerStep::default()
    };
    let r1 = fx.step_with(&step1);

    // Stale step r0 must be rejected with HandleMismatch.
    let mut state = NuxTextInputState {
        struct_size: std::mem::size_of::<NuxTextInputState>() as u32,
        ..Default::default()
    };
    unsafe {
        assert_eq!(
            nux_player_text_input_state(fx.player, r0, &ti_obj, &mut state),
            NuxStatus::HandleMismatch
        );
        assert_eq!(nux_player_step_result_free(r0), NuxStatus::Ok);

        assert_eq!(
            nux_player_text_input_state(fx.player, r1, &ti_obj, &mut state),
            NuxStatus::Ok
        );
    }
    assert_eq!(state.focused, 1);
    assert_eq!(state.obscured, 0);
    assert_eq!(state.utf16_length, 4);
    assert_eq!(state.selection_start, 1);
    assert_eq!(state.selection_end, 3);
    assert_eq!(state.has_marked, 0);
    assert_eq!(read_text(fx.player, r1, &ti_obj), "a😀b");

    // Caret rect / offset_at round-trip for every UTF-16 scalar boundary (0, 1, 3, 4).
    for offset in [0u32, 1, 3, 4] {
        let mut rect = NuxTextInputRect {
            struct_size: std::mem::size_of::<NuxTextInputRect>() as u32,
            ..Default::default()
        };
        let mut hit = u32::MAX;
        unsafe {
            assert_eq!(
                nux_player_text_input_caret_rect(fx.player, r1, &ti_obj, offset, &mut rect),
                NuxStatus::Ok
            );
            assert_eq!(rect.contains_start, 1);
            assert_eq!(rect.contains_end, 1);
            assert!(rect.max_y > rect.min_y);
            assert_eq!(
                nux_player_text_input_offset_at(
                    fx.player,
                    r1,
                    &ti_obj,
                    rect.min_x,
                    (rect.min_y + rect.max_y) * 0.5,
                    &mut hit,
                ),
                NuxStatus::Ok
            );
        }
        assert_eq!(hit, offset);
    }

    // Two-call selection rects sizing & read for emoji range [1, 3).
    unsafe {
        let mut total = 0usize;
        assert_eq!(
            nux_player_text_input_selection_rects(
                fx.player,
                r1,
                &ti_obj,
                1,
                3,
                ptr::null_mut(),
                0,
                &mut total,
            ),
            NuxStatus::Ok
        );
        assert_eq!(total, 1);
        let mut sel_rect = NuxTextInputRect {
            struct_size: std::mem::size_of::<NuxTextInputRect>() as u32,
            ..Default::default()
        };
        assert_eq!(
            nux_player_text_input_selection_rects(
                fx.player,
                r1,
                &ti_obj,
                1,
                3,
                &mut sel_rect,
                1,
                &mut total,
            ),
            NuxStatus::Ok
        );
        assert_eq!(total, 1);
        assert!(sel_rect.max_x > sel_rect.min_x);
        assert!(sel_rect.max_y > sel_rect.min_y);
        assert_eq!(nux_player_step_result_free(r1), NuxStatus::Ok);
    }

    // 2. Mark text exceeding max_characters=6 (replacing selection [1, 3) with "1234567"), then Commit.
    // "a" + "1234567" + "b" = 9 while composing; on Commit room = 6 - 2 = 4 -> "a1234b"!
    let comp = "1234567";
    let mark_edit = [NuxPlayerTextEdit {
        target: ti_obj,
        kind: NUX_PLAYER_TEXT_EDIT_MARK,
        sel_start: 1,
        sel_end: 3,
        text: NuxStringView {
            data: comp.as_ptr().cast(),
            len: comp.len(),
        },
        ..NuxPlayerTextEdit::default()
    }];
    let r2 = fx.step_with(&NuxPlayerStep {
        text_edits: mark_edit.as_ptr(),
        text_edit_count: mark_edit.len(),
        ..NuxPlayerStep::default()
    });
    assert_eq!(read_text(fx.player, r2, &ti_obj), "a1234567b");
    unsafe {
        assert_eq!(
            nux_player_text_input_state(fx.player, r2, &ti_obj, &mut state),
            NuxStatus::Ok
        );
        assert_eq!(state.has_marked, 1);
        assert_eq!(state.marked_start, 1);
        assert_eq!(state.marked_end, 8);
        assert_eq!(state.selection_start, 2);
        assert_eq!(state.selection_end, 4);
        assert_eq!(nux_player_step_result_free(r2), NuxStatus::Ok);
    }

    let commit_edit = [NuxPlayerTextEdit {
        target: ti_obj,
        kind: NUX_PLAYER_TEXT_EDIT_COMMIT,
        ..NuxPlayerTextEdit::default()
    }];
    let r3 = fx.step_with(&NuxPlayerStep {
        text_edits: commit_edit.as_ptr(),
        text_edit_count: commit_edit.len(),
        ..NuxPlayerStep::default()
    });
    assert_eq!(read_text(fx.player, r3, &ti_obj), "a1234b");
    unsafe { assert_eq!(nux_player_step_result_free(r3), NuxStatus::Ok) };

    // 3. Focus keys: Backspace, Left, Delete, Return -> Submit, Clear!
    let focus_inputs = [
        // Cursor is after '4' (offset 5 of "a1234b"): Backspace deletes '4' -> "a123b"
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_KEY,
            key_code: 259, // Backspace
            pressed: 1,
            ..NuxPlayerFocusInput::default()
        },
        // Delete forward deletes 'b' -> "a123"
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_KEY,
            key_code: 261, // Delete
            pressed: 1,
            ..NuxPlayerFocusInput::default()
        },
        // Return -> Submit
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_KEY,
            key_code: 257, // Enter
            pressed: 1,
            ..NuxPlayerFocusInput::default()
        },
        // Key release passes through (handled == 0)
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_KEY,
            key_code: 257,
            pressed: 0,
            ..NuxPlayerFocusInput::default()
        },
    ];
    let r4 = fx.step_with(&NuxPlayerStep {
        focus_inputs: focus_inputs.as_ptr(),
        focus_input_count: focus_inputs.len(),
        ..NuxPlayerStep::default()
    });
    assert_eq!(read_text(fx.player, r4, &ti_obj), "a123");
    unsafe {
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(nux_player_step_result_info(r4, &mut info), NuxStatus::Ok);
        assert_eq!(info.focus_input_result_count, 4);
        let mut handled = [99u32; 4];
        for (i, slot) in handled.iter_mut().enumerate() {
            assert_eq!(
                nux_player_step_result_focus_input(r4, i, slot),
                NuxStatus::Ok
            );
        }
        assert_eq!(handled, [1, 1, 1, 0]);
        assert_eq!(info.press_count, 2); // Change + Submit
        let mut p0 = NuxPlayerPress {
            struct_size: std::mem::size_of::<NuxPlayerPress>() as u32,
            kind: 0,
            object: NuxSceneCommandObject::default(),
            has_text: false,
            text: NuxStringView::default(),
            path: ptr::null(),
            path_len: 0,
            row_keys: ptr::null(),
            row_key_count: 0,
            value: 0.0,
        };
        let mut p1 = p0;
        assert_eq!(nux_player_step_result_press(r4, 0, &mut p0), NuxStatus::Ok);
        assert_eq!(nux_player_step_result_press(r4, 1, &mut p1), NuxStatus::Ok);
        assert_eq!(p0.kind, NUX_PLAYER_PRESS_CHANGE);
        assert_eq!(p1.kind, NUX_PLAYER_PRESS_SUBMIT);
        assert!(p1.has_text);
        let sub_bytes = std::slice::from_raw_parts(p1.text.data.cast::<u8>(), p1.text.len);
        assert_eq!(std::str::from_utf8(sub_bytes).unwrap(), "a123");
        assert_eq!(nux_player_step_result_free(r4), NuxStatus::Ok);
    }

    // Clear focus via NUX_PLAYER_FOCUS_KIND_CLEAR.
    let clear = [NuxPlayerFocusInput {
        kind: NUX_PLAYER_FOCUS_KIND_CLEAR,
        ..NuxPlayerFocusInput::default()
    }];
    let r5 = fx.step_with(&NuxPlayerStep {
        focus_inputs: clear.as_ptr(),
        focus_input_count: clear.len(),
        ..NuxPlayerStep::default()
    });
    unsafe {
        assert_eq!(
            nux_player_text_input_state(fx.player, r5, &ti_obj, &mut state),
            NuxStatus::Ok
        );
        assert_eq!(state.focused, 0);
        assert_eq!(nux_player_step_result_free(r5), NuxStatus::Ok);
    }
}
