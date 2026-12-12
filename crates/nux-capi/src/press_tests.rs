//! Our layer (UNIV-7709): presses without listeners through the C edge. A
//! static page with no state machine takes its pointers through an engine
//! router once its tree holds a pressable box, and each step result lists
//! what the pressable boxes took (`nux_player_step_result_press`).
use super::*;

/// A page whose 200 by 44 box "Button" at (16, 100) is pressable, beside a
/// plain box "Plain" at (16, 200).
fn pressable_page() -> Played {
    let mut button = at(16.0, 100.0, 200.0, 44.0);
    button.push(("pressable", V::U(1)));
    Played::new(&[page(vec![
        boxed("Button", button, Vec::new()),
        boxed("Plain", at(16.0, 200.0, 200.0, 44.0), Vec::new()),
    ])])
}

/// One step of a press and a release at (`x`, `y`): each press its result
/// lists, read through the C edge, and its info as a caller whose struct
/// ends before `press_count` reads it.
fn tap_step(played: &Played, x: f32, y: f32) -> (Vec<NuxPlayerPress>, NuxPlayerStepInfo) {
    let pointer = |kind| NuxPlayerPointerEvent {
        kind,
        x,
        y,
        pointer_id: 3,
        timestamp_seconds: 0.0,
    };
    let pointers = [
        pointer(NUX_PLAYER_POINTER_KIND_DOWN),
        pointer(NUX_PLAYER_POINTER_KIND_UP),
    ];
    let step = NuxPlayerStep {
        pointers: pointers.as_ptr(),
        pointer_count: pointers.len(),
        elapsed_seconds: 1.0 / 60.0,
        ..NuxPlayerStep::default()
    };
    let mut result = ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_step(played.player, &step, &mut result) },
        NuxStatus::Ok
    );
    let result = Step(result);
    let blank = NuxPlayerPress {
        struct_size: sized::<NuxPlayerPress>(),
        kind: u32::MAX,
        object: NuxSceneCommandObject::default(),
        has_text: true,
        text: NuxStringView::default(),
        path: ptr::null(),
        path_len: usize::MAX,
        row_keys: ptr::null(),
        row_key_count: usize::MAX,
        value: f32::NAN,
    };
    unsafe {
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(
            nux_player_step_result_info(result.0, &mut info),
            NuxStatus::Ok
        );
        let presses = (0..info.press_count)
            .map(|index| {
                let mut press = blank;
                assert_eq!(
                    nux_player_step_result_press(result.0, index, &mut press),
                    NuxStatus::Ok
                );
                press
            })
            .collect::<Vec<_>>();
        let mut past_end = blank;
        assert_eq!(
            nux_player_step_result_press(result.0, info.press_count, &mut past_end),
            NuxStatus::NotFound
        );
        assert_eq!(past_end.kind, u32::MAX, "nothing written past the end");
        assert_eq!(
            nux_player_step_result_press(result.0, 0, ptr::null_mut()),
            NuxStatus::NullArgument
        );
        if info.press_count > 0 {
            let mut small = NuxPlayerPress {
                struct_size: (NUX_PLAYER_PRESS_MIN_SIZE - 1) as u32,
                ..blank
            };
            assert_eq!(
                nux_player_step_result_press(result.0, 0, &mut small),
                NuxStatus::InvalidStructSize
            );
            assert_eq!(small.kind, u32::MAX);

            // Older caller whose NuxPlayerPress ends at `text` (48 bytes) still works
            // and leaves nothing written past its size.
            let mut older_press = NuxPlayerPress {
                struct_size: NUX_PLAYER_PRESS_MIN_SIZE as u32,
                path_len: 99,
                row_key_count: 88,
                ..blank
            };
            assert_eq!(
                nux_player_step_result_press(result.0, 0, &mut older_press),
                NuxStatus::Ok
            );
            assert_eq!(older_press.struct_size, NUX_PLAYER_PRESS_MIN_SIZE as u32);
            assert_eq!(older_press.path_len, 99, "past caller's struct_size");
            assert_eq!(older_press.row_key_count, 88, "past caller's struct_size");
        }
        let mut older = NuxPlayerStepInfo {
            struct_size: std::mem::offset_of!(NuxPlayerStepInfo, press_count) as u32,
            press_count: 77,
            ..NuxPlayerStepInfo::default()
        };
        assert_eq!(
            nux_player_step_result_info(result.0, &mut older),
            NuxStatus::Ok
        );
        result.present(played.player);
        (presses, older)
    }
}

/// A tap on the pressable box of a page with no state machine reports it,
/// through the C edge, as a command names it: by its table index, the
/// local id its file gave it. A tap on the plain box reports nothing. A
/// caller whose `NuxPlayerStepInfo` ends before `press_count` gets the
/// other counts and nothing written past its size.
#[test]
fn a_tap_on_a_pressable_box_round_trips_through_the_step_result() {
    let played = pressable_page();
    played.settle().present(played.player);
    let (presses, older) = tap_step(&played, 100.0, 120.0);
    assert_eq!(presses.len(), 1, "one tap");
    let press = presses[0];
    assert_eq!(press.struct_size, sized::<NuxPlayerPress>());
    assert_eq!(press.kind, NUX_PLAYER_PRESS_TAP);
    assert_eq!(
        press.object,
        NuxSceneCommandObject {
            kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            reserved: 0,
            value: played.id(0, "Button") as u64,
        }
    );
    assert!(!press.has_text);
    assert_eq!(press.text.len, 0);
    assert!(press.path.is_null());
    assert_eq!(press.path_len, 0);
    assert!(press.row_keys.is_null());
    assert_eq!(press.row_key_count, 0);
    assert_eq!(older.pointer_result_count, 2);
    assert_eq!(older.press_count, 77, "past the caller's size");
    let (presses, _) = tap_step(&played, 100.0, 220.0);
    assert!(presses.is_empty(), "the plain box");
}

/// A page with no pressable box makes no router: its pointers hit nothing,
/// as they always have, and its step results list no press.
#[test]
fn a_page_with_no_pressable_box_lists_no_press() {
    let played = Played::new(&[page(vec![boxed(
        "Plain",
        at(16.0, 100.0, 200.0, 44.0),
        Vec::new(),
    )])]);
    played.settle().present(played.player);
    let (presses, older) = tap_step(&played, 100.0, 120.0);
    assert!(presses.is_empty());
    assert_eq!(older.pointer_result_count, 2);
}

/// A static page with a pressable field takes focus inputs through its
/// router and reports change and submit through the C edge. A static page
/// with no pressable element still refuses focus inputs with NotFound.
#[test]
fn a_pressable_field_on_a_static_page_takes_focus_inputs_and_reports_change_and_submit() {
    let field = item(
        "FieldInput",
        Kind::Input("hi"),
        vec![("pressable", V::U(1))],
        Vec::new(),
    );
    let played = Played::new(&[page(vec![field_box(
        at(16.0, 100.0, 200.0, 44.0),
        vec![field],
    )])]);
    played.settle().present(played.player);

    let bang = "!";
    let enter = nuxie::runtime::input::focusable::Key::ENTER.raw();
    let focus_inputs = [
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_NEXT,
            ..NuxPlayerFocusInput::default()
        },
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_TEXT,
            text: NuxStringView {
                data: bang.as_ptr().cast(),
                len: bang.len(),
            },
            ..NuxPlayerFocusInput::default()
        },
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_KEY,
            key_code: enter,
            pressed: 1,
            ..NuxPlayerFocusInput::default()
        },
        NuxPlayerFocusInput {
            kind: NUX_PLAYER_FOCUS_KIND_KEY,
            key_code: enter,
            pressed: 0,
            ..NuxPlayerFocusInput::default()
        },
    ];
    let step = NuxPlayerStep {
        focus_inputs: focus_inputs.as_ptr(),
        focus_input_count: focus_inputs.len(),
        elapsed_seconds: 1.0 / 60.0,
        ..NuxPlayerStep::default()
    };
    let mut result = ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_step(played.player, &step, &mut result) },
        NuxStatus::Ok
    );
    let result = Step(result);
    let presses = unsafe {
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(
            nux_player_step_result_info(result.0, &mut info),
            NuxStatus::Ok
        );
        let mut owned = Vec::new();
        for index in 0..info.press_count {
            let mut press = NuxPlayerPress {
                struct_size: sized::<NuxPlayerPress>(),
                kind: u32::MAX,
                object: NuxSceneCommandObject::default(),
                has_text: false,
                text: NuxStringView::default(),
                path: ptr::null(),
                path_len: 0,
                row_keys: ptr::null(),
                row_key_count: 0,
                value: 0.0,
            };
            assert_eq!(
                nux_player_step_result_press(result.0, index, &mut press),
                NuxStatus::Ok
            );
            let text = press.has_text.then(|| {
                let bytes =
                    std::slice::from_raw_parts(press.text.data.cast::<u8>(), press.text.len);
                std::str::from_utf8(bytes)
                    .expect("utf-8 press text")
                    .to_owned()
            });
            owned.push((press.kind, press.object, text));
        }
        owned
    };
    result.present(played.player);

    let field_object = NuxSceneCommandObject {
        kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        reserved: 0,
        value: played.id(0, "FieldInput") as u64,
    };
    assert_eq!(
        presses,
        vec![
            (NUX_PLAYER_PRESS_CHANGE, field_object, Some("!".to_owned())),
            (NUX_PLAYER_PRESS_SUBMIT, field_object, Some("!".to_owned())),
        ]
    );

    // An unrouted static page still refuses focus inputs with NotFound.
    let plain = Played::new(&[page(vec![boxed(
        "Plain",
        at(16.0, 100.0, 200.0, 44.0),
        Vec::new(),
    )])]);
    plain.settle().present(plain.player);
    let next = [NuxPlayerFocusInput {
        kind: NUX_PLAYER_FOCUS_KIND_NEXT,
        ..NuxPlayerFocusInput::default()
    }];
    let plain_step = NuxPlayerStep {
        focus_inputs: next.as_ptr(),
        focus_input_count: next.len(),
        elapsed_seconds: 1.0 / 60.0,
        ..NuxPlayerStep::default()
    };
    let mut refused = ptr::null_mut();
    assert_eq!(
        unsafe { nux_player_step(plain.player, &plain_step, &mut refused) },
        NuxStatus::NotFound
    );
    if !refused.is_null() {
        let _ = Step(refused);
    }
}

/// A press inside a keyed list row reports its `path` and `row_keys` through
/// `NuxPlayerPress`, borrowing the step result cleanly until it is freed.
#[test]
fn a_keyed_list_row_press_reports_path_and_row_keys_through_capi() {
    use crate::player_driver::{
        NuxPlayerDriver, NuxPlayerDriverRound, NuxSceneCommandOutcome, nux_player_driver_clear,
        nux_player_driver_set, nux_scene_writer_apply_commands, nux_scene_writer_mount_row,
    };
    use nuxie_runtime::css_layout::keys::PRESSABLE;
    use nuxie_runtime::keyed_rows_fixture::{
        Cards, card as keyed_card, keyed_plans_fixture, page as keyed_page,
    };
    use nuxie_runtime::page_player::command_buffer::encode_commands;
    use nuxie_runtime::source::artboard::{Command, CommandValue, ObjectRef};
    use nuxie_runtime::source::artboard_component_list::ArtboardComponentList;
    use nuxie_runtime::source::math::vec2d::Vec2D;
    use std::ffi::c_void;

    struct SetupDriver {
        done: bool,
        page_global_id: u32,
        cmd_bytes: Vec<u8>,
    }

    unsafe extern "C" fn drive(
        context: *mut c_void,
        round: *const NuxPlayerDriverRound,
        writer: *mut NuxSceneWriter,
    ) -> NuxStatus {
        let state = unsafe { &mut *context.cast::<SetupDriver>() };
        if state.done || unsafe { (*round).index } != 0 {
            return NuxStatus::Ok;
        }
        state.done = true;
        let cards = NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: keyed_page::CARDS,
            path: ptr::null(),
            path_len: 0,
            row_keys: ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        let key = b"beta";
        let key_view = NuxByteView {
            data: key.as_ptr(),
            len: key.len(),
        };
        let mut mounted = false;
        let status = unsafe { nux_scene_writer_mount_row(writer, &cards, key_view, &mut mounted) };
        if status != NuxStatus::Ok {
            return status;
        }
        let seg = NuxScenePathSegment {
            artboard_global_id: state.page_global_id,
            local_id: keyed_page::CARDS,
        };
        let row = NuxSceneRowKey {
            artboard_global_id: state.page_global_id,
            host_local_id: keyed_page::CARDS,
            key: key_view,
        };
        let row_root = NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: 0,
            path: &seg,
            path_len: 1,
            row_keys: &row,
            row_key_count: 1,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        let mut outcome: NuxSceneCommandOutcome = unsafe { std::mem::zeroed() };
        outcome.struct_size = sized::<NuxSceneCommandOutcome>();
        unsafe {
            nux_scene_writer_apply_commands(
                writer,
                &row_root,
                state.cmd_bytes.as_ptr(),
                state.cmd_bytes.len(),
                &mut outcome,
            )
        }
    }

    let bytes = keyed_plans_fixture(Cards::Keyed);
    let mut file = ptr::null_mut();
    let mut instance = ptr::null_mut();
    let mut player = ptr::null_mut();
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

        // In keyed_plans_fixture: 0=Backboard, 1=FontAsset, 2=FileAssetContents, 3=Plans Artboard.
        let page_global_id: u32 = 3;
        let cmd_bytes = encode_commands(&[Command::Set {
            object: ObjectRef::Loaded(11),
            property: PRESSABLE,
            value: CommandValue::Unsigned(1),
        }])
        .expect("encode pressable command");
        let mut state = Box::new(SetupDriver {
            done: false,
            page_global_id,
            cmd_bytes,
        });
        let driver = NuxPlayerDriver {
            struct_size: sized::<NuxPlayerDriver>(),
            context: (&raw mut *state).cast::<c_void>(),
            drive: Some(drive),
            release: None,
        };
        assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);

        // Two settle steps: mount row and mark button pressable, then lay out.
        for _ in 0..2 {
            let step = NuxPlayerStep {
                elapsed_seconds: 1.0 / 60.0,
                ..NuxPlayerStep::default()
            };
            let mut res = ptr::null_mut();
            assert_eq!(nux_player_step(player, &step, &mut res), NuxStatus::Ok);
            Step(res).present(player);
        }

        // Compute page center of beta's Button (local id 10).
        let center = {
            let inst = &*instance;
            let board = inst.occurrence.instance.borrow();
            let ab = board.native_handle();
            let list = ab
                .with_artboard(|ab| ab.base.objects()[keyed_page::CARDS].clone())
                .expect("Cards list");
            list.with_downcast::<ArtboardComponentList, _>(|l| {
                let row_ab = l.artboard_instance(0).expect("beta row artboard");
                let btn = row_ab
                    .with_artboard(|ab| ab.base.objects()[keyed_card::BUTTON].clone())
                    .expect("beta button");
                let bounds = btn
                    .with(|o| o.as_layout_component().expect("layout").layout_bounds())
                    .expect("bounds");
                let local = Vec2D::new(
                    (bounds.left() + bounds.right()) * 0.5,
                    (bounds.top() + bounds.bottom()) * 0.5,
                );
                l.world_transform_for_artboard(&row_ab) * local
            })
            .expect("list center")
        };

        let pointers = [
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_DOWN,
                x: center.x,
                y: center.y,
                pointer_id: 7,
                timestamp_seconds: 0.0,
            },
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_UP,
                x: center.x,
                y: center.y,
                pointer_id: 7,
                timestamp_seconds: 0.01,
            },
        ];
        let step = NuxPlayerStep {
            pointers: pointers.as_ptr(),
            pointer_count: pointers.len(),
            elapsed_seconds: 1.0 / 60.0,
            ..NuxPlayerStep::default()
        };
        let mut res = ptr::null_mut();
        assert_eq!(nux_player_step(player, &step, &mut res), NuxStatus::Ok);
        let res = Step(res);
        let mut info = NuxPlayerStepInfo::default();
        assert_eq!(nux_player_step_result_info(res.0, &mut info), NuxStatus::Ok);
        assert_eq!(
            info.press_count, 1,
            "keyed row press reported through C API"
        );

        let mut press = NuxPlayerPress {
            struct_size: sized::<NuxPlayerPress>(),
            kind: u32::MAX,
            object: NuxSceneCommandObject::default(),
            has_text: true,
            text: NuxStringView::default(),
            path: ptr::null(),
            path_len: 0,
            row_keys: ptr::null(),
            row_key_count: 0,
            value: 0.0,
        };
        assert_eq!(
            nux_player_step_result_press(res.0, 0, &mut press),
            NuxStatus::Ok
        );
        assert_eq!(press.kind, NUX_PLAYER_PRESS_TAP);
        assert_eq!(press.object.kind, NUX_SCENE_COMMAND_OBJECT_LOADED);
        assert_eq!(press.object.value, keyed_card::BUTTON as u64);
        assert!(!press.has_text);
        assert_eq!(press.path_len, 1);
        let segs = std::slice::from_raw_parts(press.path, press.path_len);
        assert_eq!(segs[0].artboard_global_id, page_global_id);
        assert_eq!(segs[0].local_id, keyed_page::CARDS);
        assert_eq!(press.row_key_count, 1);
        let rows = std::slice::from_raw_parts(press.row_keys, press.row_key_count);
        assert_eq!(rows[0].artboard_global_id, page_global_id);
        assert_eq!(rows[0].host_local_id, keyed_page::CARDS);
        let key_bytes = std::slice::from_raw_parts(rows[0].key.data, rows[0].key.len);
        assert_eq!(key_bytes, b"beta");
        res.present(player);

        assert_eq!(nux_player_driver_clear(player), NuxStatus::Ok);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// A routed static page with a pressable text field answers
/// `nux_player_focus_state` from its input machine after a tap so the host
/// knows to raise the keyboard, while an unrouted static page still returns
/// `NotFound` (UNIV-8121 item 1).
#[test]
fn routed_static_page_answers_focus_state_for_pressable_field() {
    let bytes = {
        let mut b = b"RIVE".to_vec();
        for n in [7, 3, 0, 0] {
            var(&mut b, n);
        }
        obj(&mut b, "Backboard", &[]);
        obj(
            &mut b,
            "FontAsset",
            &[("assetId", V::U(0)), ("name", V::S("Roboto"))],
        );
        // FileAssetContents with embedded Roboto font bytes.
        let fac_type = definition_by_name("FileAssetContents")
            .expect("FileAssetContents")
            .type_key
            .int;
        var(&mut b, fac_type.into());
        var(&mut b, key("FileAssetContents", "bytes").into());
        let font_bytes = include_bytes!("../../../fixtures/fonts/roboto-input.ttf");
        var(&mut b, font_bytes.len() as u64);
        b.extend_from_slice(font_bytes);
        var(&mut b, 0);

        // Static Artboard (no StateMachine) with a pressable TextInput at (0, 0, 200, 44).
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", V::S("StaticField")),
                ("width", V::F(300.0)),
                ("height", V::F(200.0)),
                ("styleId", V::U(11)),
            ],
        ); // 0
        obj(
            &mut b,
            "LayoutCssStyle",
            &[("parentId", V::U(0)), ("display", V::U(1))],
        ); // 1
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", V::S("FieldBox")),
                ("parentId", V::U(0)),
                ("styleId", V::U(12)),
            ],
        ); // 2
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", V::U(2)),
                ("widthKind", V::U(1)),
                ("width", V::F(200.0)),
                ("heightKind", V::U(1)),
                ("height", V::F(44.0)),
            ],
        ); // 3
        obj(
            &mut b,
            "TextInput",
            &[
                ("name", V::S("Field")),
                ("parentId", V::U(2)),
                ("text", V::S("hi")),
                ("multiline", V::U(0)),
            ],
        ); // 4
        obj(
            &mut b,
            "LayoutCssStyle",
            &[("parentId", V::U(4)), ("pressable", V::U(1))],
        ); // 5
        obj(&mut b, "FocusData", &[("parentId", V::U(4))]); // 6
        obj(
            &mut b,
            "TextStylePaint",
            &[
                ("parentId", V::U(4)),
                ("fontAssetId", V::U(0)),
                ("fontSize", V::F(16.0)),
            ],
        ); // 7
        obj(&mut b, "Fill", &[("parentId", V::U(7))]); // 8
        let sc_type = definition_by_name("SolidColor")
            .expect("SolidColor")
            .type_key
            .int;
        var(&mut b, sc_type.into());
        var(&mut b, key("SolidColor", "parentId").into());
        var(&mut b, 8);
        var(&mut b, key("SolidColor", "colorValue").into());
        b.extend_from_slice(&0xff00_0000u32.to_le_bytes());
        var(&mut b, 0); // 9
        obj(&mut b, "TextInputCursor", &[("parentId", V::U(4))]); // 10
        for parent in [0u64, 2] {
            obj(
                &mut b,
                "LayoutComponentStyle",
                &[("parentId", V::U(parent))],
            ); // 11, 12
        }
        b
    };

    let mut file = ptr::null_mut();
    let mut instance = ptr::null_mut();
    let mut player = ptr::null_mut();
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
        assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);

        // First settle binds the router and lays out the field at (0, 0, 200, 44).
        let settle_step = NuxPlayerStep {
            elapsed_seconds: 1.0 / 60.0,
            ..NuxPlayerStep::default()
        };
        let mut res = ptr::null_mut();
        assert_eq!(
            nux_player_step(player, &settle_step, &mut res),
            NuxStatus::Ok
        );
        Step(res).present(player);

        // Before tapping the field, focus_state succeeds with no focus yet.
        let mut before = NuxPlayerFocusState::default();
        assert_eq!(
            nux_player_focus_state(player, &mut before),
            NuxStatus::Ok,
            "routed static page must answer nux_player_focus_state"
        );
        assert_eq!(before.has_focus, 0);
        assert_eq!(before.expects_keyboard_input, 0);

        // Tap the pressable field to focus it; focus_state must now report keyboard expectation.
        let pointers = [
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_DOWN,
                x: 100.0,
                y: 22.0,
                pointer_id: 1,
                timestamp_seconds: 0.0,
            },
            NuxPlayerPointerEvent {
                kind: NUX_PLAYER_POINTER_KIND_UP,
                x: 100.0,
                y: 22.0,
                pointer_id: 1,
                timestamp_seconds: 0.01,
            },
        ];
        let tap = NuxPlayerStep {
            pointers: pointers.as_ptr(),
            pointer_count: pointers.len(),
            elapsed_seconds: 1.0 / 60.0,
            ..NuxPlayerStep::default()
        };
        let mut tap_res = ptr::null_mut();
        assert_eq!(nux_player_step(player, &tap, &mut tap_res), NuxStatus::Ok);
        Step(tap_res).present(player);

        let mut after = NuxPlayerFocusState::default();
        assert_eq!(
            nux_player_focus_state(player, &mut after),
            NuxStatus::Ok,
            "routed static page must answer nux_player_focus_state after tap"
        );
        assert_eq!(after.has_focus, 1);
        assert_eq!(after.expects_keyboard_input, 1);

        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(instance), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }

    // An unrouted static page (no pressable or DragSource) still returns NotFound.
    let plain = Played::new(&[page(vec![boxed(
        "Plain",
        at(16.0, 100.0, 200.0, 44.0),
        Vec::new(),
    )])]);
    plain.settle().present(plain.player);
    let mut refused = NuxPlayerFocusState::default();
    assert_eq!(
        unsafe { nux_player_focus_state(plain.player, &mut refused) },
        NuxStatus::NotFound
    );
}

/// A routed static page accepts `nux_player_trust_pointer_times` through its
/// input machine (even before its first step), while an unrouted static page
/// still returns `NotFound` (UNIV-8121 item 1 sweep).
#[test]
fn routed_static_page_accepts_trust_pointer_times() {
    let played = pressable_page();
    assert_eq!(
        unsafe { nux_player_trust_pointer_times(played.player) },
        NuxStatus::Ok,
        "routed static page must accept nux_player_trust_pointer_times before first step"
    );
    played.settle().present(played.player);
    assert_eq!(
        unsafe { nux_player_trust_pointer_times(played.player) },
        NuxStatus::Ok,
        "routed static page must accept nux_player_trust_pointer_times after settle"
    );

    // An unrouted static page still returns NotFound.
    let plain = Played::new(&[page(vec![boxed(
        "Plain",
        at(16.0, 100.0, 200.0, 44.0),
        Vec::new(),
    )])]);
    plain.settle().present(plain.player);
    assert_eq!(
        unsafe { nux_player_trust_pointer_times(plain.player) },
        NuxStatus::NotFound
    );
}
