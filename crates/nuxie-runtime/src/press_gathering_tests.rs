//! Presses gathered from every machine a page plays (UNIV-7944): nested
//! artboards, keyed list rows, nested artboards inside keyed list rows, and
//! static pages whose hosted nested artboards or list rows carry pressable
//! elements.
use crate::css_layout::keys::PRESSABLE;
use crate::keyed_rows_fixture::{
    Cards, badge as keyed_badge, card as keyed_card, keyed_plans_fixture, page as keyed_page,
};
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::animation::press_group::PressKind;
use crate::mechanical_port::source::artboard::{Command, CommandValue, ObjectRef};
use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
use crate::mechanical_port::source::core::CoreHandle;
use crate::mechanical_port::source::input::focusable::{Key, KeyModifiers};
use crate::mechanical_port::source::math::vec2d::Vec2D;
use crate::mechanical_port::source::nested_artboard_layout::NestedArtboardLayout;
use crate::mechanical_port::source::semantic::semantic_data::SemanticData;
use crate::occurrence_fixture::{PageMachine, card, page, two_uses_fixture};
use crate::page_player::{
    DriverFault, DriverRound, FocusInput, HostDriver, Output, PagePlayer, Playback, Pointer,
    PointerKind, SceneObject, SceneWriter, Step, scene_object_handle,
};
use crate::{
    ArtboardInstance, File, RuntimeFactoryHandle, RuntimeGeometryHitPathSegment, RuntimeListRowKey,
    host_semantics::source_artboard_global_id,
};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

struct OnceDriver<F>(Option<F>);

impl<F> HostDriver for OnceDriver<F>
where
    F: FnMut(&mut SceneWriter<'_>),
{
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0
            && let Some(mut f) = self.0.take()
        {
            f(scene);
        }
        Ok(())
    }
}

struct PressFixture {
    _factory: PersistentFactory<RecordingFactory>,
    artboard: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
}

impl PressFixture {
    fn from_bytes(bytes: &[u8], static_playback: bool) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import press fixture");
        let native_ab = file
            .with_file(File::artboard_default)
            .expect("default artboard");
        let mut artboard = ArtboardInstance::from_native_handle(file.clone(), 0, native_ab);
        let playback = if static_playback {
            Playback::StaticArtboard
        } else {
            let machine = artboard.state_machine_instance(0).expect("state machine 0");
            Playback::StateMachine(Box::new(machine))
        };
        Self {
            _factory: factory,
            artboard,
            playback,
            player: PagePlayer::default(),
        }
    }

    fn step_with(
        &mut self,
        elapsed_seconds: f32,
        pointers: &[Pointer],
        focus_inputs: Vec<FocusInput>,
    ) -> Output {
        let mut pending = self
            .player
            .operation(
                &mut self.artboard,
                &mut self.playback,
                Step {
                    elapsed_seconds,
                    pointers: pointers.to_vec(),
                    focus_inputs,
                    ..Step::default()
                },
                None,
                &[],
                None,
                None,
                false,
                None,
                |_| (),
            )
            .expect("player step succeeds");
        let output = pending.output.take().expect("step output");
        pending.commit();
        output
    }

    fn step(&mut self, pointers: &[Pointer]) -> Output {
        self.step_with(1.0 / 60.0, pointers, Vec::new())
    }

    fn run_driver_once(&mut self, f: impl FnMut(&mut SceneWriter<'_>) + 'static) {
        self.player
            .set_driver(Some(Box::new(OnceDriver(Some(f)))))
            .expect("set driver");
        self.step(&[]);
        self.player.set_driver(None).expect("clear driver");
    }

    fn object_at(&self, local_id: usize) -> CoreHandle {
        self.artboard
            .native_handle()
            .with_artboard(|ab| ab.base.objects().get(local_id).cloned().flatten())
            .expect("root object at local_id")
    }

    fn resolve(&self, target: &SceneObject) -> CoreHandle {
        scene_object_handle(&self.artboard, target).expect("resolved target object")
    }
}

fn ptr(kind: PointerKind, x: f32, y: f32, pointer_id: i32) -> Pointer {
    Pointer {
        kind,
        x,
        y,
        pointer_id,
        timestamp_seconds: 0.0,
    }
}

fn tap(x: f32, y: f32, pointer_id: i32) -> [Pointer; 2] {
    [
        ptr(PointerKind::Down, x, y, pointer_id),
        ptr(PointerKind::Up, x, y, pointer_id),
    ]
}

fn nested_box_page_center(host: &CoreHandle, child_box: &CoreHandle) -> Vec2D {
    let host_bounds = host
        .with_downcast::<NestedArtboardLayout, _>(NestedArtboardLayout::layout_bounds)
        .expect("NestedArtboardLayout");
    let box_bounds = child_box
        .with(|o| {
            o.as_layout_component()
                .expect("LayoutComponent")
                .layout_bounds()
        })
        .expect("live box");
    Vec2D::new(
        host_bounds.left() + (box_bounds.left() + box_bounds.right()) * 0.5,
        host_bounds.top() + (box_bounds.top() + box_bounds.bottom()) * 0.5,
    )
}

fn list_row_box_page_center(list: &CoreHandle, row_index: i32, child_box: &CoreHandle) -> Vec2D {
    let box_bounds = child_box
        .with(|o| {
            o.as_layout_component()
                .expect("LayoutComponent")
                .layout_bounds()
        })
        .expect("live box");
    let local_center = Vec2D::new(
        (box_bounds.left() + box_bounds.right()) * 0.5,
        (box_bounds.top() + box_bounds.bottom()) * 0.5,
    );
    let wt = list
        .with_downcast::<ArtboardComponentList, _>(|list| {
            let row_ab = list.artboard_instance(row_index).expect("row artboard");
            list.world_transform_for_artboard(&row_ab)
        })
        .expect("ArtboardComponentList");
    wt * local_center
}

fn set_pressable(record_local_id: usize) -> Vec<Command> {
    vec![Command::Set {
        object: ObjectRef::Loaded(record_local_id as u32),
        property: PRESSABLE,
        value: CommandValue::Unsigned(1),
    }]
}

/// A pressable box inside a nested artboard reports taps, screen-reader taps,
/// and pressable text field change and submit through `PagePlayer::Output::presses`.
#[test]
fn press_inside_nested_artboard_reports_tap_screen_reader_and_field_change_submit() {
    let bytes = two_uses_fixture(PageMachine::OneLayer);
    let mut fx = PressFixture::from_bytes(&bytes, false);
    fx.step(&[]);

    let page_global_id = source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
    let first_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::FIRST,
    }];
    let second_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::SECOND,
    }];

    let first_root = SceneObject::nested(first_path.clone(), 0);
    let second_root = SceneObject::nested(second_path.clone(), 0);
    fx.run_driver_once(move |scene| {
        scene
            .apply_commands(&first_root, &set_pressable(card::BUTTON_RECORD))
            .expect("make FIRST button pressable");
        scene
            .apply_commands(&second_root, &set_pressable(card::BUTTON_RECORD))
            .expect("make SECOND button pressable");
    });
    fx.step(&[]);

    let second_host = fx.object_at(page::SECOND);
    let second_button = fx.resolve(&SceneObject::nested(second_path.clone(), card::BUTTON));
    let center = nested_box_page_center(&second_host, &second_button);

    // Tap SECOND's pressable button under host transform.
    let out = fx.step(&tap(center.x, center.y, 1));
    assert_eq!(
        out.presses.len(),
        1,
        "tap inside nested artboard must be reported on PagePlayer::Output"
    );
    assert_eq!(out.presses[0].kind, PressKind::Tap);
    assert_eq!(
        out.presses[0].object,
        ObjectRef::Loaded(card::BUTTON as u32)
    );
    assert_eq!(out.presses[0].path, second_path);
    assert!(out.presses[0].rows.is_empty());
    assert_eq!(
        scene_object_handle(&fx.artboard, &out.presses[0].scene_object()),
        Ok(second_button.clone()),
        "host must resolve the exact nested button from PressReport"
    );
    assert!(out.presses[0].text.is_none());

    // Tap outside SECOND's bounds (to the right of the card) reports nothing.
    let miss = fx.step(&tap(center.x + 250.0, center.y, 2));
    assert!(
        miss.presses.is_empty(),
        "tap outside nested clip reports nothing"
    );

    // Screen-reader tap on SECOND's button SemanticData (local id 12).
    let second_semantic = fx.resolve(&SceneObject::nested(second_path.clone(), 12));
    second_semantic.with_downcast::<SemanticData, _>(SemanticData::fire_semantic_tap);
    let sr = fx.step(&[]);
    assert_eq!(
        sr.presses.len(),
        1,
        "screen reader tap inside nested artboard must be reported"
    );
    assert_eq!(sr.presses[0].kind, PressKind::Tap);
    assert_eq!(sr.presses[0].object, ObjectRef::Loaded(card::BUTTON as u32));
    assert_eq!(sr.presses[0].path, second_path);
    assert!(sr.presses[0].rows.is_empty());
    assert_eq!(
        scene_object_handle(&fx.artboard, &sr.presses[0].scene_object()),
        Ok(second_button),
        "screen reader PressReport must resolve the exact nested button"
    );
}

/// Build a page with a nested artboard holding a pressable `TextInput` field
/// (local id 4 inside artboard 1) and a state machine on each artboard.
fn nested_pressable_field_fixture() -> Vec<u8> {
    use V::{Bytes, Color, F, S, U};
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "FontAsset",
        &[("assetId", U(0)), ("name", S("Roboto"))],
    );
    obj(
        &mut b,
        "FileAssetContents",
        &[(
            "bytes",
            Bytes(include_bytes!("../../../fixtures/fonts/roboto-input.ttf")),
        )],
    );
    // Artboard 0: Page.
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(300.0)),
            ("height", F(200.0)),
            ("styleId", U(5)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(
        &mut b,
        "NestedArtboardLayout",
        &[
            ("name", S("CardHost")),
            ("parentId", U(0)),
            ("artboardId", U(1)),
        ],
    ); // 2
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(2)),
            ("widthKind", U(1)),
            ("width", F(200.0)),
            ("heightKind", U(1)),
            ("height", F(60.0)),
        ],
    ); // 3
    obj(
        &mut b,
        "NestedStateMachine",
        &[("parentId", U(2)), ("animationId", U(0))],
    ); // 4
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 5
    obj(&mut b, "StateMachine", &[("name", S("page"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "AnyState", &[]);
    obj(&mut b, "ExitState", &[]);

    // Artboard 1: Card holding FieldBox (2) and pressable TextInput Field (4).
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Card")),
            ("width", F(200.0)),
            ("height", F(60.0)),
            ("styleId", U(11)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("FieldBox")),
            ("parentId", U(0)),
            ("styleId", U(12)),
        ],
    ); // 2
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(2)),
            ("widthKind", U(1)),
            ("width", F(180.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 3
    obj(
        &mut b,
        "TextInput",
        &[
            ("name", S("Field")),
            ("parentId", U(2)),
            ("text", S("hi")),
            ("multiline", U(0)),
        ],
    ); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(4)), ("pressable", U(1))],
    ); // 5
    obj(&mut b, "FocusData", &[("parentId", U(4))]); // 6
    obj(
        &mut b,
        "TextStylePaint",
        &[
            ("parentId", U(4)),
            ("fontAssetId", U(0)),
            ("fontSize", F(16.0)),
        ],
    ); // 7
    obj(&mut b, "Fill", &[("parentId", U(7))]); // 8
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(8)), ("colorValue", Color(0xff00_0000))],
    ); // 9
    obj(&mut b, "TextInputCursor", &[("parentId", U(4))]); // 10
    for parent in [0u64, 2] {
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(parent))]); // 11, 12
    }
    obj(&mut b, "StateMachine", &[("name", S("card"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "AnyState", &[]);
    obj(&mut b, "ExitState", &[]);
    b
}

/// A pressable text field inside a nested artboard reports change and submit
/// through `PagePlayer::Output::presses`.
#[test]
fn pressable_field_inside_nested_artboard_reports_change_and_submit() {
    let bytes = nested_pressable_field_fixture();
    let mut fx = PressFixture::from_bytes(&bytes, false);
    fx.step(&[]);

    let page_global_id = source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
    let card_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: 2,
    }];
    let card_host = fx.object_at(2);
    let field_box = fx.resolve(&SceneObject::nested(card_path.clone(), 2));
    let field_center = nested_box_page_center(&card_host, &field_box);

    let _focus = fx.step(&tap(field_center.x, field_center.y, 1));
    let field_out = fx.step_with(
        1.0 / 60.0,
        &[],
        vec![
            FocusInput::Text("!".to_owned()),
            FocusInput::Key {
                key: Key::ENTER,
                modifiers: KeyModifiers::NONE,
                pressed: true,
                repeat: false,
            },
            FocusInput::Key {
                key: Key::ENTER,
                modifiers: KeyModifiers::NONE,
                pressed: false,
                repeat: false,
            },
        ],
    );
    let field_handle = fx.resolve(&SceneObject::nested(card_path.clone(), 4));
    assert_eq!(
        field_out.presses.len(),
        2,
        "pressable field inside nested artboard must report change and submit"
    );
    assert_eq!(field_out.presses[0].kind, PressKind::Change);
    assert_eq!(field_out.presses[0].object, ObjectRef::Loaded(4));
    assert_eq!(field_out.presses[0].path, card_path);
    assert!(field_out.presses[0].rows.is_empty());
    assert_eq!(
        scene_object_handle(&fx.artboard, &field_out.presses[0].scene_object()),
        Ok(field_handle.clone())
    );
    assert_eq!(
        field_out.presses[0].text.as_ref().map(|t| t.as_str()),
        Some("hi!")
    );
    assert_eq!(field_out.presses[1].kind, PressKind::Submit);
    assert_eq!(field_out.presses[1].object, ObjectRef::Loaded(4));
    assert_eq!(field_out.presses[1].path, card_path);
    assert!(field_out.presses[1].rows.is_empty());
    assert_eq!(
        scene_object_handle(&fx.artboard, &field_out.presses[1].scene_object()),
        Ok(field_handle)
    );
    assert_eq!(
        field_out.presses[1].text.as_ref().map(|t| t.as_str()),
        Some("hi!")
    );
}

/// A pressable box inside a keyed list row reports once for the tapped row,
/// does not report for another row, and removing a row mid-press reports
/// nothing and leaves nothing held.
#[test]
fn press_inside_keyed_list_row_isolates_rows_and_drops_mid_press_removal() {
    let bytes = keyed_plans_fixture(Cards::Keyed);
    let mut fx = PressFixture::from_bytes(&bytes, false);
    fx.step(&[]);

    let page_global_id = source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
    let list_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: keyed_page::CARDS,
    }];
    let alpha_row = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: keyed_page::CARDS,
        key: b"alpha".as_slice().into(),
    }];
    let beta_row = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: keyed_page::CARDS,
        key: b"beta".as_slice().into(),
    }];

    let alpha_root = SceneObject::in_rows(list_path.clone(), alpha_row.clone(), 0);
    let beta_root = SceneObject::in_rows(list_path.clone(), beta_row.clone(), 0);
    fx.run_driver_once(move |scene| {
        let cards = SceneObject::root(keyed_page::CARDS);
        scene.mount_row(&cards, b"alpha").expect("mount alpha");
        scene.mount_row(&cards, b"beta").expect("mount beta");
        // card::BUTTON is 10, its LayoutCssStyle record is 11.
        scene
            .apply_commands(&alpha_root, &set_pressable(11))
            .expect("make alpha button pressable");
        scene
            .apply_commands(&beta_root, &set_pressable(11))
            .expect("make beta button pressable");
    });
    fx.step(&[]);

    let list = fx.object_at(keyed_page::CARDS);
    let alpha_btn = fx.resolve(&SceneObject::in_rows(
        list_path.clone(),
        alpha_row.clone(),
        keyed_card::BUTTON,
    ));
    let beta_btn = fx.resolve(&SceneObject::in_rows(
        list_path.clone(),
        beta_row.clone(),
        keyed_card::BUTTON,
    ));
    let alpha_center = list_row_box_page_center(&list, 0, &alpha_btn);
    let beta_center = list_row_box_page_center(&list, 1, &beta_btn);

    // Tap beta only: reported once, not for alpha.
    let out = fx.step(&tap(beta_center.x, beta_center.y, 1));
    assert_eq!(
        out.presses.len(),
        1,
        "tap inside keyed list row must be reported once"
    );
    assert_eq!(out.presses[0].kind, PressKind::Tap);
    assert_eq!(
        out.presses[0].object,
        ObjectRef::Loaded(keyed_card::BUTTON as u32)
    );
    assert_eq!(out.presses[0].path, list_path);
    assert_eq!(out.presses[0].rows, beta_row);
    assert_eq!(
        scene_object_handle(&fx.artboard, &out.presses[0].scene_object()),
        Ok(beta_btn.clone()),
        "host must resolve the exact keyed list row button from PressReport"
    );

    // Tap beta then alpha in one step: both reported in tap order.
    let two = fx.step(&[
        ptr(PointerKind::Down, beta_center.x, beta_center.y, 2),
        ptr(PointerKind::Up, beta_center.x, beta_center.y, 2),
        ptr(PointerKind::Down, alpha_center.x, alpha_center.y, 3),
        ptr(PointerKind::Up, alpha_center.x, alpha_center.y, 3),
    ]);
    assert_eq!(two.presses.len(), 2, "both row taps reported in order");
    assert_eq!(two.presses[0].rows, beta_row);
    assert_eq!(two.presses[1].rows, alpha_row);

    // Press down on beta, remove row beta mid-press, then lift: reports nothing
    // and leaves nothing held (subsequent tap on alpha still reports cleanly).
    let down = fx.step(&[ptr(PointerKind::Down, beta_center.x, beta_center.y, 4)]);
    assert!(down.presses.is_empty());
    fx.run_driver_once(|scene| {
        let cards = SceneObject::root(keyed_page::CARDS);
        scene.remove_row(&cards, b"beta").expect("remove beta");
    });
    let up = fx.step(&[ptr(PointerKind::Up, beta_center.x, beta_center.y, 4)]);
    assert!(
        up.presses.is_empty(),
        "removing a row mid-press must report nothing on lift"
    );
    let after = fx.step(&tap(alpha_center.x, alpha_center.y, 5));
    assert_eq!(
        after.presses.len(),
        1,
        "remaining row must still take presses cleanly after mid-press removal"
    );
    assert_eq!(after.presses[0].rows, alpha_row);
    assert_eq!(
        scene_object_handle(&fx.artboard, &after.presses[0].scene_object()),
        Ok(alpha_btn)
    );
}

/// A pressable box inside a nested artboard inside a keyed list row reports
/// through the page player with both path segments and the row key.
#[test]
fn press_inside_nested_artboard_in_keyed_list_row() {
    let bytes = keyed_plans_fixture(Cards::Badged);
    let mut fx = PressFixture::from_bytes(&bytes, false);
    fx.step(&[]);

    let page_global_id = source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
    let list_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: keyed_page::CARDS,
    }];
    let beta_row = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: keyed_page::CARDS,
        key: b"beta".as_slice().into(),
    }];

    fx.run_driver_once(|scene| {
        let cards = SceneObject::root(keyed_page::CARDS);
        scene.mount_row(&cards, b"alpha").expect("mount alpha");
        scene.mount_row(&cards, b"beta").expect("mount beta");
    });
    fx.step(&[]);

    let list = fx.object_at(keyed_page::CARDS);
    let beta_card_ab = list
        .with_downcast::<ArtboardComponentList, _>(|l| l.artboard_instance(1))
        .flatten()
        .expect("beta card artboard");
    let card_global_id = source_artboard_global_id(&beta_card_ab).expect("card global id");

    let badge_path = vec![
        list_path[0],
        RuntimeGeometryHitPathSegment {
            artboard_global_id: card_global_id,
            local_id: keyed_card::BADGE,
        },
    ];
    let badge_root = SceneObject::in_rows(badge_path.clone(), beta_row.clone(), 0);
    fx.run_driver_once(move |scene| {
        // badge::TAG is 2, its LayoutCssStyle record is 3.
        scene
            .apply_commands(&badge_root, &set_pressable(3))
            .expect("make badge tag pressable");
    });
    fx.step(&[]);

    let badge_host = fx.resolve(&SceneObject::in_rows(
        list_path.clone(),
        beta_row.clone(),
        keyed_card::BADGE,
    ));
    let badge_tag = fx.resolve(&SceneObject::in_rows(
        badge_path.clone(),
        beta_row.clone(),
        keyed_badge::TAG,
    ));
    let in_row = nested_box_page_center(&badge_host, &badge_tag);
    let row_wt = list
        .with_downcast::<ArtboardComponentList, _>(|l| {
            l.world_transform_for_artboard(&beta_card_ab)
        })
        .expect("row world transform");
    let page_pt = row_wt * in_row;

    let out = fx.step(&tap(page_pt.x, page_pt.y, 1));
    assert_eq!(
        out.presses.len(),
        1,
        "tap on nested artboard inside keyed list row must be reported"
    );
    assert_eq!(out.presses[0].kind, PressKind::Tap);
    assert_eq!(
        out.presses[0].object,
        ObjectRef::Loaded(keyed_badge::TAG as u32)
    );
    assert_eq!(out.presses[0].path, badge_path);
    assert_eq!(out.presses[0].rows, beta_row);
    assert_eq!(
        scene_object_handle(&fx.artboard, &out.presses[0].scene_object()),
        Ok(badge_tag),
        "host must resolve the exact badge tag inside the keyed list row"
    );
}

/// Build a static page (no authored StateMachine on root, nested card, or list
/// row) holding a `NestedArtboardLayout` of a pressable card and a keyed
/// `ArtboardComponentList` of a pressable row.
fn static_hosted_presses_fixture() -> Vec<u8> {
    use V::{F, S, U};
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    // Artboard 0: static Page (no StateMachine).
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(300.0)),
            ("height", F(300.0)),
            ("styleId", U(5)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(
        &mut b,
        "NestedArtboardLayout",
        &[
            ("name", S("CardHost")),
            ("parentId", U(0)),
            ("artboardId", U(1)),
        ],
    ); // 2
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(2)),
            ("widthKind", U(1)),
            ("width", F(120.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 3
    obj(
        &mut b,
        "ArtboardComponentList",
        &[
            ("name", S("Rows")),
            ("parentId", U(0)),
            ("rowArtboardId", U(2)),
        ],
    ); // 4
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 5

    // Artboard 1: static Card (no StateMachine), holding a pressable box (local id 2).
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Card")),
            ("width", F(120.0)),
            ("height", F(40.0)),
            ("styleId", U(4)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("CardBtn")),
            ("parentId", U(0)),
            ("styleId", U(5)),
        ],
    ); // 2
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(2)),
            ("widthKind", U(1)),
            ("width", F(120.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
            ("pressable", U(1)),
        ],
    ); // 3
    for parent in [0u64, 2] {
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(parent))]); // 4, 5
    }

    // Artboard 2: static Row (no StateMachine), holding a pressable box (local id 2).
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Row")),
            ("width", F(120.0)),
            ("height", F(40.0)),
            ("styleId", U(4)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("RowBtn")), ("parentId", U(0)), ("styleId", U(5))],
    ); // 2
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(2)),
            ("widthKind", U(1)),
            ("width", F(120.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
            ("pressable", U(1)),
        ],
    ); // 3
    for parent in [0u64, 2] {
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(parent))]); // 4, 5
    }

    b
}

/// A static page with no state machine on root, nested artboard, or keyed list
/// row still routes pointers into hosted pressable elements and reports them.
#[test]
fn static_page_routes_presses_through_static_nested_artboard_and_keyed_list_row() {
    let bytes = static_hosted_presses_fixture();
    let mut fx = PressFixture::from_bytes(&bytes, true);
    fx.step(&[]);

    let page_global_id = source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
    let card_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: 2,
    }];
    let card_host = fx.object_at(2);
    let card_btn = fx.resolve(&SceneObject::nested(card_path.clone(), 2));
    let card_center = nested_box_page_center(&card_host, &card_btn);

    let card_out = fx.step(&tap(card_center.x, card_center.y, 1));
    assert_eq!(
        card_out.presses.len(),
        1,
        "static page must route press inside static nested artboard"
    );
    assert_eq!(card_out.presses[0].kind, PressKind::Tap);
    assert_eq!(card_out.presses[0].object, ObjectRef::Loaded(2));
    assert_eq!(card_out.presses[0].path, card_path);
    assert!(card_out.presses[0].rows.is_empty());
    assert_eq!(
        scene_object_handle(&fx.artboard, &card_out.presses[0].scene_object()),
        Ok(card_btn)
    );

    // Mount a static keyed list row and tap its pressable box.
    let list_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: 4,
    }];
    let row_key = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: 4,
        key: b"row-1".as_slice().into(),
    }];
    fx.run_driver_once(|scene| {
        let rows = SceneObject::root(4);
        scene.mount_row(&rows, b"row-1").expect("mount static row");
    });
    fx.step(&[]);

    let list = fx.object_at(4);
    let row_btn = fx.resolve(&SceneObject::in_rows(list_path.clone(), row_key.clone(), 2));
    let row_center = list_row_box_page_center(&list, 0, &row_btn);

    let row_out = fx.step(&tap(row_center.x, row_center.y, 2));
    assert_eq!(
        row_out.presses.len(),
        1,
        "static page must route press inside static keyed list row"
    );
    assert_eq!(row_out.presses[0].kind, PressKind::Tap);
    assert_eq!(row_out.presses[0].object, ObjectRef::Loaded(2));
    assert_eq!(row_out.presses[0].path, list_path);
    assert_eq!(row_out.presses[0].rows, row_key);
    assert_eq!(
        scene_object_handle(&fx.artboard, &row_out.presses[0].scene_object()),
        Ok(row_btn)
    );
}
