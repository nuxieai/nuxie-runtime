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
                struct_size: sized::<NuxPlayerPress>() - 1,
                ..blank
            };
            assert_eq!(
                nux_player_step_result_press(result.0, 0, &mut small),
                NuxStatus::InvalidStructSize
            );
            assert_eq!(small.kind, u32::MAX);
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
