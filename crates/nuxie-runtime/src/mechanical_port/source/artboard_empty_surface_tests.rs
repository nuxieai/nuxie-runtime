//! Stage 8: empty command-built surface (no `.riv` scene file), host asset
//! registration (`register_font`, `register_image`, `register_video`,
//! `register_blob`), and `LayoutCssStyle.flightKey` set by command.

use super::*;
use crate::css_layout::{LayoutCssStyle, keys as css_keys};
use crate::mechanical_port::source::{
    file::AssetRegisterError, generated::core_registry::CoreRegistry, math::vec2d::Vec2D,
    pointer_button::PointerButton,
};
use crate::video::artboard_videos;

fn minimal_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend_from_slice(&width.to_be_bytes());
    png.extend_from_slice(&height.to_be_bytes());
    png
}

#[test]
fn empty_surface_builds_css_tree_with_registered_font_image_video_and_blob() {
    let font_bytes: &[u8] = include_bytes!("../../../../../fixtures/fonts/roboto-input.ttf");
    let png_bytes = minimal_png(60, 40);

    let live = Live::empty(320.0, 200.0);

    assert_eq!(live._file.with_file(File::artboard_count), 1);
    assert_eq!(
        live.instance.with_artboard(|b| (
            b.name().to_owned(),
            b.width(),
            b.height(),
            b.state_machine_count()
        )),
        ("main".to_owned(), 320.0, 200.0, 1)
    );

    // Refusal paths before any valid registrations.
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_font("", font_bytes),
            Err(AssetRegisterError::EmptyName)
        );
        assert_eq!(
            f.register_font("f", &[]),
            Err(AssetRegisterError::EmptyBytes)
        );
        assert_eq!(
            f.register_font("f", b"not-a-font"),
            Err(AssetRegisterError::DecodeFailed)
        );
        assert_eq!(
            f.register_image("", &[], 10.0, 10.0),
            Err(AssetRegisterError::EmptyName)
        );
        assert_eq!(
            f.register_image("i", &[], 0.0, 0.0),
            Err(AssetRegisterError::InvalidDimensions)
        );
        assert_eq!(
            f.register_image("i", &[], -1.0, 10.0),
            Err(AssetRegisterError::InvalidDimensions)
        );
        assert_eq!(
            f.register_image("i", &[], f32::NAN, 10.0),
            Err(AssetRegisterError::InvalidDimensions)
        );
        assert_eq!(
            f.register_video("", Some(b"mp4"), "", "", 10.0, 10.0),
            Err(AssetRegisterError::EmptyName)
        );
        assert_eq!(
            f.register_video("v", None, "", "", 0.0, 0.0),
            Err(AssetRegisterError::EmptyBytes)
        );
        assert_eq!(
            f.register_blob("", b"abc"),
            Err(AssetRegisterError::EmptyName)
        );
        assert_eq!(f.assets().len(), 0);
    });

    // Register font, image placeholder (no bytes yet), video, and blob directly on File.
    live._file.with_file_mut(|f| {
        assert_eq!(f.register_font("body-font", font_bytes), Ok((0, true)));
        assert_eq!(f.register_image("hero-img", &[], 60.0, 40.0), Ok((1, true)));
        assert_eq!(
            f.register_video(
                "hero-video",
                Some(b"ftypmp42"),
                "https://cdn.example/hero.mp4",
                "video/mp4",
                120.0,
                80.0,
            ),
            Ok((2, true))
        );
        assert_eq!(f.register_blob("meta", b"{\"ok\":true}"), Ok((3, true)));
        assert_eq!(f.assets().len(), 4);
    });

    let machine = live
        .instance
        .default_state_machine()
        .expect("empty surface includes a default state machine");

    // Build a CSS flex column container holding a pressable button, text, image, and video.
    let batch = vec![
        // Container (id 10)
        Command::Create {
            id: 10,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Create {
            id: 12,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("LayoutCssStyle", "display"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("LayoutCssStyle", "flexDirection"),
            value: CommandValue::Unsigned(2), // column
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(320.0),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("LayoutCssStyle", "height"),
            value: CommandValue::Number(200.0),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        // Pressable button (id 20)
        Command::Create {
            id: 20,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Create {
            id: 21,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Create {
            id: 22,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(21)),
        },
        Command::Set {
            object: ObjectRef::Id(20),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(21)),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(100.0),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: key("LayoutCssStyle", "height"),
            value: CommandValue::Number(40.0),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: key("LayoutCssStyle", "pressable"),
            value: CommandValue::Unsigned(1),
        },
        Command::Create {
            id: 23,
            kind: kind("Fill"),
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(22)),
        },
        Command::Create {
            id: 24,
            kind: kind("SolidColor"),
            parent: Some(ObjectRef::Id(23)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(24),
            property: key("SolidColor", "colorValue"),
            value: CommandValue::Color(fixtures::RED),
        },
        // Text using registered font "body-font" (id 30)
        Command::Create {
            id: 30,
            kind: kind("Text"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(20)),
        },
        Command::Create {
            id: 31,
            kind: kind("TextStylePaint"),
            parent: Some(ObjectRef::Id(30)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(31),
            property: key("TextStyle", "fontSize"),
            value: CommandValue::Number(18.0),
        },
        Command::Set {
            object: ObjectRef::Id(31),
            property: key("TextStyle", "fontAssetId"),
            value: CommandValue::Asset("body-font".to_owned()),
        },
        Command::Create {
            id: 32,
            kind: kind("Fill"),
            parent: Some(ObjectRef::Id(31)),
            after: None,
        },
        Command::Create {
            id: 33,
            kind: kind("SolidColor"),
            parent: Some(ObjectRef::Id(32)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(33),
            property: key("SolidColor", "colorValue"),
            value: CommandValue::Color(fixtures::BLUE),
        },
        Command::Create {
            id: 34,
            kind: kind("TextValueRun"),
            parent: Some(ObjectRef::Id(30)),
            after: Some(ObjectRef::Id(31)),
        },
        Command::Set {
            object: ObjectRef::Id(34),
            property: key("TextValueRun", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(31)),
        },
        Command::Set {
            object: ObjectRef::Id(34),
            property: key("TextValueRun", "text"),
            value: CommandValue::Text("Stage 8".to_owned()),
        },
        // Image using registered placeholder "hero-img" (id 40)
        Command::Create {
            id: 40,
            kind: kind("Image"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(30)),
        },
        Command::Set {
            object: ObjectRef::Id(40),
            property: key("Image", "assetId"),
            value: CommandValue::Asset("hero-img".to_owned()),
        },
        // Video using registered video "hero-video" (id 50)
        Command::Create {
            id: 50,
            kind: kind("Video"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(40)),
        },
        Command::Set {
            object: ObjectRef::Id(50),
            property: key("Video", "assetId"),
            value: CommandValue::Asset("hero-video".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(50),
            property: key("Video", "autoplay"),
            value: CommandValue::Unsigned(1),
        },
    ];

    let applied = live
        .apply(&batch)
        .expect("command batch applies on empty surface");
    assert!(!applied.created.is_empty());

    machine.with_instance_mut(|sm| sm.advance_seconds(0.0));
    let before_image_frame = live.frame(0.0);
    assert!(
        !before_image_frame.is_empty(),
        "button and shaped text draw on empty surface"
    );
    assert!(
        !before_image_frame.contains("drawImage"),
        "placeholder image has no picture before bytes arrive"
    );

    // Video enumeration discovers the command-built Video.
    assert_eq!(artboard_videos(&live.root).len(), 1);

    // Button handles tap presses through the empty surface's default state machine.
    let presses = machine.with_instance_mut(|sm| {
        sm.pointer_down(Vec2D::new(50.0, 20.0), 1, PointerButton::Primary);
        sm.pointer_up(Vec2D::new(50.0, 20.0), 1, PointerButton::Primary);
        sm.take_presses()
    });
    assert!(
        presses
            .iter()
            .any(|press| press.object == ObjectRef::Id(20)),
        "expected tap press on command-built button, got {presses:?}"
    );

    // Late-arriving image bytes update "hero-img" in-place (same index, is_new == false).
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_image("hero-img", &png_bytes, 60.0, 40.0),
            Ok((1, false))
        );
        assert_eq!(f.assets().len(), 4);
    });
    let after_image_frame = live.frame(0.0);
    assert!(
        after_image_frame.contains("drawImage"),
        "late-arriving image bytes now draw: {after_image_frame}"
    );

    // Sleeping the container removes its videos and stops button presses; waking restores both.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Id(10)],
        asleep: true,
    }])
    .expect("sleep container");
    live.frame(0.0);
    assert!(
        artboard_videos(&live.root).is_empty(),
        "sleeping container leaves video list"
    );
    let asleep_presses = machine.with_instance_mut(|sm| {
        sm.pointer_down(Vec2D::new(50.0, 20.0), 2, PointerButton::Primary);
        sm.pointer_up(Vec2D::new(50.0, 20.0), 2, PointerButton::Primary);
        sm.take_presses()
    });
    assert!(
        asleep_presses.is_empty(),
        "sleeping button does not receive presses"
    );

    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Id(10)],
        asleep: false,
    }])
    .expect("wake container");
    live.frame(0.0);
    assert_eq!(
        artboard_videos(&live.root).len(),
        1,
        "woken container restores video"
    );
}

#[test]
fn layout_css_style_flight_key_sets_and_updates_by_command_with_full_u32_precision() {
    let live = Live::empty(200.0, 200.0);

    let create_batch = vec![
        Command::Create {
            id: 10,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Create {
            id: 12,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("LayoutCssStyle", "flightKey"),
            value: CommandValue::Unsigned(42),
        },
    ];
    live.apply(&create_batch)
        .expect("create box with flightKey");
    let css = live.object(12);
    assert_eq!(
        css.with_downcast::<LayoutCssStyle, _>(LayoutCssStyle::flight_key),
        Some(42)
    );
    assert_eq!(
        CoreRegistry::get_uint_handle(&css, i32::from(css_keys::FLIGHT_KEY)),
        Some(42)
    );

    // Update existing LayoutCssStyle.flightKey to a value > 2^24 to verify exact u32 storage.
    let large_key: u32 = 0x1234_5679;
    live.apply(&[Command::Set {
        object: ObjectRef::Id(12),
        property: key("LayoutCssStyle", "flightKey"),
        value: CommandValue::Unsigned(large_key),
    }])
    .expect("update flightKey on existing LayoutCssStyle");
    assert_eq!(
        css.with_downcast::<LayoutCssStyle, _>(LayoutCssStyle::flight_key),
        Some(large_key)
    );
    assert_eq!(
        CoreRegistry::get_uint_handle(&css, i32::from(css_keys::FLIGHT_KEY)),
        Some(large_key)
    );

    // Clear back to 0.
    live.apply(&[Command::Set {
        object: ObjectRef::Id(12),
        property: key("LayoutCssStyle", "flightKey"),
        value: CommandValue::Unsigned(0),
    }])
    .expect("clear flightKey");
    assert_eq!(
        css.with_downcast::<LayoutCssStyle, _>(LayoutCssStyle::flight_key),
        Some(0)
    );
}

#[test]
fn flight_key_command_writes_invalidate_live_move_plan_prepare_cache() {
    use crate::live_move::LiveMoves;
    use crate::live_move_fixture::{InPlaceFixture, in_place_fixture};

    let bytes = in_place_fixture(InPlaceFixture::Plain);
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        None,
        None,
        None,
    )
    .expect("in-place live-move page");
    let page = file
        .with_file(|f| f.artboard_named("Page"))
        .expect("Page artboard");
    let model = file
        .with_file(|f| f.create_default_view_model_instance_for_artboard(page.core_handle()))
        .expect("Page view model");
    let machine = page
        .default_state_machine_handle()
        .expect("Page state machine");
    machine.with_instance_mut(|m| m.bind_view_model_instance(model));
    machine.advance_and_apply(0.0);

    let mut moves = LiveMoves::default();
    moves
        .flush_membership(&page)
        .expect("initial Plan::prepare");

    let screens = crate::live_move::screens(&page).expect("page screens");
    let screen_a = screens.get("A").expect("screen A").clone();
    let scene = crate::hosted_scene::root_scene(&page).expect("root scene");
    let page_root = page.core_handle();

    let (card_css_idx, note_css_idx, note_handle) = screen_a.with_artboard(|board| {
        let mut card_css = None;
        let mut note_css = None;
        let mut note_box = None;
        for (idx, obj) in board.objects().iter().enumerate() {
            let Some(handle) = obj else {
                continue;
            };
            if let Some(parent) = handle
                .with_downcast::<LayoutCssStyle, _>(|css| css.component().parent_handle())
                .flatten()
            {
                let parent_name = parent
                    .with(|o| o.as_component().map(|c| c.name().to_owned()))
                    .flatten();
                match parent_name.as_deref() {
                    Some("card") => card_css = Some(idx as u32),
                    Some("note") => {
                        note_css = Some(idx as u32);
                        note_box = Some(parent);
                    }
                    _ => {}
                }
            }
        }
        (
            card_css.expect("card css"),
            note_css.expect("note css"),
            note_box.expect("note box"),
        )
    });

    let rev0 = crate::hosted_scene::membership_revision(&page_root);
    assert!(
        scene
            .plan
            .borrow()
            .screen_keyed_elements("A")
            .iter()
            .any(|(k, _)| *k == 1),
        "initial Plan::prepare caches card flightKey = 1"
    );

    // Clear existing card's flightKey to 0 -> revision advances & Plan::prepare sees key 1 gone.
    screen_a
        .apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(card_css_idx),
            property: key("LayoutCssStyle", "flightKey"),
            value: CommandValue::Unsigned(0),
        }])
        .expect("clear card flightKey");
    let rev1 = crate::hosted_scene::membership_revision(&page_root);
    assert!(
        rev1 > rev0,
        "clearing flightKey must bump membership revision"
    );
    moves.prepare(&page).expect("re-prepare after clear");
    assert!(
        scene.plan.borrow().screen_keyed_elements("A").is_empty(),
        "Plan::prepare must drop cleared flightKey"
    );

    // Assign flightKey = 1 to note -> revision advances & Plan::prepare sees (1, note).
    screen_a
        .apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(note_css_idx),
            property: key("LayoutCssStyle", "flightKey"),
            value: CommandValue::Unsigned(1),
        }])
        .expect("set note flightKey");
    let rev2 = crate::hosted_scene::membership_revision(&page_root);
    assert!(
        rev2 > rev1,
        "setting flightKey must bump membership revision"
    );
    moves.prepare(&page).expect("re-prepare after set");
    assert_eq!(
        scene.plan.borrow().screen_keyed_elements("A"),
        vec![(1, note_handle.clone())]
    );

    // Create a brand-new box with flightKey = 77 -> Plan::prepare discovers it; Drop removes it.
    screen_a
        .apply_commands(&[
            Command::Create {
                id: 500,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 501,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(500)),
                after: None,
            },
            Command::Create {
                id: 502,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(500)),
                after: Some(ObjectRef::Id(501)),
            },
            Command::Set {
                object: ObjectRef::Id(500),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(501)),
            },
            Command::Set {
                object: ObjectRef::Id(502),
                property: key("LayoutCssStyle", "flightKey"),
                value: CommandValue::Unsigned(77),
            },
        ])
        .expect("create keyed box");
    let rev3 = crate::hosted_scene::membership_revision(&page_root);
    assert!(
        rev3 > rev2,
        "creating keyed LayoutCssStyle must bump membership revision"
    );
    moves.prepare(&page).expect("re-prepare after create");
    assert!(
        scene
            .plan
            .borrow()
            .screen_keyed_elements("A")
            .iter()
            .any(|(k, _)| *k == 77),
        "Plan::prepare discovers command-created flightKey = 77"
    );

    screen_a
        .apply_commands(&[Command::Drop {
            element: ObjectRef::Id(500),
            exit: None,
        }])
        .expect("drop keyed box");
    let rev4 = crate::hosted_scene::membership_revision(&page_root);
    assert!(
        rev4 > rev3,
        "dropping keyed LayoutCssStyle must bump membership revision"
    );
    moves.prepare(&page).expect("re-prepare after drop");
    assert_eq!(
        scene.plan.borrow().screen_keyed_elements("A"),
        vec![(1, note_handle)]
    );
}

#[test]
fn reregistering_video_asset_resets_open_video_playback_and_frame() {
    use crate::video::{Video, hidden_video_revision, playback::PlaybackState};
    use nuxie_render_api::Factory;

    let live = Live::empty(200.0, 120.0);
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_video(
                "clip",
                Some(b"ftypmp42-v1"),
                "https://cdn.example/v1.mp4",
                "video/mp4",
                160.0,
                90.0,
            ),
            Ok((0, true))
        );
    });

    live.apply(&[
        Command::Create {
            id: 1,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 2,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(1)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(2)),
        },
        Command::Create {
            id: 10,
            kind: kind("Video"),
            parent: Some(ObjectRef::Id(1)),
            after: Some(ObjectRef::Id(2)),
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("Video", "assetId"),
            value: CommandValue::Asset("clip".to_owned()),
        },
    ])
    .expect("create video");

    let video_handle = live.object(10);
    let frame_img: std::rc::Rc<dyn nuxie_render_api::RenderImage> = std::rc::Rc::from(
        live.factory
            .borrow_mut()
            .decode_image(&minimal_png(160, 90))
            .expect("frame image"),
    );

    video_handle.with_downcast_mut::<Video, _>(|video| {
        assert_eq!(video.playback.generation(), 0);
        let _ = video.playback.opened(0, 12.5);
        assert!(video.present(0, frame_img.clone(), 1.0));
        assert!(video.has_video_frame());
        assert_eq!(video.playback.duration(), Some(12.5));
    });

    let rev_before = hidden_video_revision();
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_video(
                "clip",
                Some(b"ftypmp42-v2"),
                "https://cdn.example/v2.mp4",
                "video/mp4",
                320.0,
                180.0,
            ),
            Ok((0, false))
        );
    });
    assert!(
        hidden_video_revision() > rev_before,
        "video revision bumped on re-registration"
    );

    video_handle.with_downcast_mut::<Video, _>(|video| {
        assert_eq!(
            video.playback.generation(),
            1,
            "generation bumped on source replacement"
        );
        assert_eq!(video.playback.duration(), None, "duration cleared");
        assert_eq!(
            video.playback.state(),
            PlaybackState::Opening,
            "playback returned to Opening"
        );
        assert!(!video.has_video_frame(), "displayed frame cleared");
        assert!(
            !video.present(0, frame_img.clone(), 2.0),
            "stale generation frame rejected"
        );
    });
}

#[test]
fn register_image_rejects_undecodable_bytes_without_overwriting_existing_image() {
    use crate::mechanical_port::source::assets::image_asset::ImageAsset;

    let live = Live::empty(200.0, 200.0);
    let valid_png = minimal_png(60, 40);

    // Reject undecodable bytes on initial registration even with explicit dimensions.
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_image("hero", b"not-an-image", 60.0, 40.0),
            Err(AssetRegisterError::DecodeFailed)
        );
        assert!(f.assets().is_empty());
        assert_eq!(
            f.register_image("hero", &valid_png, 60.0, 40.0),
            Ok((0, true))
        );
    });

    // Reject undecodable bytes on update and keep the existing valid picture intact.
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_image("hero", b"not-an-image", 100.0, 100.0),
            Err(AssetRegisterError::DecodeFailed)
        );
        let asset = f.asset(0).expect("existing image asset");
        let kept = asset.with_downcast::<ImageAsset, _>(|img| {
            (
                img.base.base.width(),
                img.base.base.height(),
                img.render_image().map(|r| (r.width(), r.height())),
            )
        });
        assert_eq!(kept, Some((60.0, 40.0, Some((60, 40)))));
    });
}

#[test]
fn asset_name_index_tracks_renames_and_isolates_same_name_across_kinds() {
    use crate::mechanical_port::source::{
        assets::image_asset::ImageAsset,
        file::AssetLookup,
        generated::assets::{
            asset_base::AssetBase, blob_asset_base::BlobAssetBase, font_asset_base::FontAssetBase,
            image_asset_base::ImageAssetBase,
        },
    };
    use crate::video::VideoAsset;

    let font_bytes: &[u8] = include_bytes!("../../../../../fixtures/fonts/roboto-input.ttf");
    let png_bytes = minimal_png(32, 32);

    let live = Live::empty(200.0, 200.0);
    live._file.with_file_mut(|f| {
        assert_eq!(f.register_font("shared", font_bytes), Ok((0, true)));
        assert_eq!(
            f.register_image("shared", &png_bytes, 32.0, 32.0),
            Ok((1, true))
        );
        assert_eq!(
            f.register_video(
                "shared",
                Some(b"ftypmp42"),
                "cdn://s.mp4",
                "video/mp4",
                64.0,
                36.0
            ),
            Ok((2, true))
        );
        assert_eq!(f.register_blob("shared", b"blob-0"), Ok((3, true)));
        // Add many distinct blobs then rename them all to "shared" to confirm
        // ImageAsset/VideoAsset/FontAsset lookup stays isolated in O(1) by kind.
        for i in 0..32 {
            assert_eq!(
                f.register_blob(&format!("b-{i}"), b"x"),
                Ok((4 + i as u32, true))
            );
        }
    });

    for i in 0..32 {
        let blob = live._file.with_file(|f| f.asset(4 + i).expect("blob"));
        assert!(CoreRegistry::set_string_handle(
            &blob,
            i32::from(AssetBase::NAME_PROPERTY_KEY),
            "shared".to_owned(),
        ));
    }

    live._file.with_file(|f| {
        assert!(matches!(
            f.lookup_asset_named(BlobAssetBase::TYPE_KEY, "shared"),
            AssetLookup::Ambiguous
        ));
        assert!(matches!(
            f.lookup_asset_named(FontAssetBase::TYPE_KEY, "shared"),
            AssetLookup::Found(0, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(ImageAssetBase::TYPE_KEY, "shared"),
            AssetLookup::Found(1, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(VideoAsset::TYPE_KEY, "shared"),
            AssetLookup::Found(2, _)
        ));
    });

    // Rename the image asset via CoreRegistry::set_string_handle.
    let img_handle = live._file.with_file(|f| f.asset(1).expect("image"));
    assert!(CoreRegistry::set_string_handle(
        &img_handle,
        i32::from(AssetBase::NAME_PROPERTY_KEY),
        "renamed-via-registry".to_owned(),
    ));
    live._file.with_file(|f| {
        assert!(matches!(
            f.lookup_asset_named(ImageAssetBase::TYPE_KEY, "shared"),
            AssetLookup::Missing
        ));
        assert!(matches!(
            f.lookup_asset_named(ImageAssetBase::TYPE_KEY, "renamed-via-registry"),
            AssetLookup::Found(1, _)
        ));
    });

    // Rename again via Asset::set_name directly.
    img_handle.with_downcast_mut::<ImageAsset, _>(|img| {
        img.base
            .base
            .base
            .base
            .set_name("renamed-via-asset".to_owned());
    });
    live._file.with_file(|f| {
        assert!(matches!(
            f.lookup_asset_named(ImageAssetBase::TYPE_KEY, "renamed-via-registry"),
            AssetLookup::Missing
        ));
        assert!(!f.has_any_asset_named("renamed-via-registry"));
        assert!(matches!(
            f.lookup_asset_named(ImageAssetBase::TYPE_KEY, "renamed-via-asset"),
            AssetLookup::Found(1, _)
        ));
        assert!(f.has_any_asset_named("renamed-via-asset"));
    });

    // Command::Set resolves the renamed image asset cleanly.
    live.apply(&[
        Command::Create {
            id: 1,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 2,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(1)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(2)),
        },
        Command::Create {
            id: 10,
            kind: kind("Image"),
            parent: Some(ObjectRef::Id(1)),
            after: Some(ObjectRef::Id(2)),
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("Image", "assetId"),
            value: CommandValue::Asset("renamed-via-asset".to_owned()),
        },
    ])
    .expect("command resolves renamed asset");
}

#[test]
fn dropped_deferred_machine_clears_deferred_gesture_cancel_entry() {
    let live = Live::empty(200.0, 200.0);
    let dirty = live
        .root
        .artboard_dirty_handle()
        .expect("artboard dirty handle");
    assert!(!dirty.has_deferred_gesture_cancel());

    {
        let _machine = live
            .instance
            .default_state_machine()
            .expect("default state machine");
        let bound = dirty.live_bound_machines();
        assert_eq!(bound.len(), 1);
        dirty.defer_gesture_cancel(std::rc::Rc::downgrade(&bound[0]));
        assert!(dirty.has_deferred_gesture_cancel());
    }
    assert!(
        !dirty.has_deferred_gesture_cancel(),
        "dropping a deferred machine clears its deferred cancel entry in O(1)"
    );
}

#[test]
fn asset_name_index_supports_ancestor_kinds_and_cross_subclass_ambiguity() {
    use crate::mechanical_port::source::{
        file::AssetLookup,
        generated::assets::{
            asset_base::AssetBase, drawable_asset_base::DrawableAssetBase,
            file_asset_base::FileAssetBase, font_asset_base::FontAssetBase,
            image_asset_base::ImageAssetBase,
        },
    };
    use crate::video::VideoAsset;

    let font_bytes: &[u8] = include_bytes!("../../../../../fixtures/fonts/roboto-input.ttf");
    let png_bytes = minimal_png(24, 24);
    let live = Live::empty(200.0, 200.0);

    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_image("media", &png_bytes, 24.0, 24.0),
            Ok((0, true))
        );
    });

    // Unique ImageAsset is found through concrete and ancestor kinds.
    live._file.with_file(|f| {
        assert!(matches!(
            f.lookup_asset_named(ImageAssetBase::TYPE_KEY, "media"),
            AssetLookup::Found(0, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(DrawableAssetBase::TYPE_KEY, "media"),
            AssetLookup::Found(0, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(FileAssetBase::TYPE_KEY, "media"),
            AssetLookup::Found(0, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(AssetBase::TYPE_KEY, "media"),
            AssetLookup::Found(0, _)
        ));
    });

    // Adding a same-name VideoAsset makes DrawableAsset/FileAsset/Asset ambiguous
    // while keeping ImageAsset and VideoAsset individually unambiguous.
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_video(
                "media",
                Some(b"ftypmp42"),
                "cdn://m.mp4",
                "video/mp4",
                64.0,
                36.0,
            ),
            Ok((1, true))
        );
        assert_eq!(f.register_font("only-font", font_bytes), Ok((2, true)));
    });
    live._file.with_file(|f| {
        assert!(matches!(
            f.lookup_asset_named(ImageAssetBase::TYPE_KEY, "media"),
            AssetLookup::Found(0, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(VideoAsset::TYPE_KEY, "media"),
            AssetLookup::Found(1, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(DrawableAssetBase::TYPE_KEY, "media"),
            AssetLookup::Ambiguous
        ));
        assert!(matches!(
            f.lookup_asset_named(FileAssetBase::TYPE_KEY, "media"),
            AssetLookup::Ambiguous
        ));
        assert!(matches!(
            f.lookup_asset_named(AssetBase::TYPE_KEY, "media"),
            AssetLookup::Ambiguous
        ));
        assert!(matches!(
            f.lookup_asset_named(FontAssetBase::TYPE_KEY, "only-font"),
            AssetLookup::Found(2, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(FileAssetBase::TYPE_KEY, "only-font"),
            AssetLookup::Found(2, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(DrawableAssetBase::TYPE_KEY, "only-font"),
            AssetLookup::Missing
        ));
    });

    // Renaming the VideoAsset clears ambiguity under DrawableAsset/FileAsset/Asset
    // for "media" and indexes the renamed VideoAsset under all ancestor kinds.
    let video_asset = live._file.with_file(|f| f.asset(1).expect("video asset"));
    assert!(CoreRegistry::set_string_handle(
        &video_asset,
        i32::from(AssetBase::NAME_PROPERTY_KEY),
        "media-video".to_owned(),
    ));
    live._file.with_file(|f| {
        assert!(matches!(
            f.lookup_asset_named(DrawableAssetBase::TYPE_KEY, "media"),
            AssetLookup::Found(0, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(FileAssetBase::TYPE_KEY, "media"),
            AssetLookup::Found(0, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(DrawableAssetBase::TYPE_KEY, "media-video"),
            AssetLookup::Found(1, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(FileAssetBase::TYPE_KEY, "media-video"),
            AssetLookup::Found(1, _)
        ));
        assert!(matches!(
            f.lookup_asset_named(AssetBase::TYPE_KEY, "media-video"),
            AssetLookup::Found(1, _)
        ));
    });
}

fn empty_surface_scroll_commands(
    base: CommandId,
    physics_parent: ObjectRef,
    physics_id: CommandId,
    set_physics_props_after_link: bool,
) -> Vec<Command> {
    let view = base;
    let view_style = base + 1;
    let view_css = base + 2;
    let content = base + 3;
    let content_style = base + 4;
    let content_css = base + 5;
    let scroll = base + 6;
    let mut commands = vec![
        // Viewport (100x100, overflowY = scroll)
        Command::Create {
            id: view,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: view_style,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(view)),
            after: None,
        },
        Command::Create {
            id: view_css,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(view)),
            after: Some(ObjectRef::Id(view_style)),
        },
        Command::Set {
            object: ObjectRef::Id(view),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(view_style)),
        },
        Command::Set {
            object: ObjectRef::Id(view_css),
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(view_css),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(100.0),
        },
        Command::Set {
            object: ObjectRef::Id(view_css),
            property: key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(view_css),
            property: key("LayoutCssStyle", "height"),
            value: CommandValue::Number(100.0),
        },
        Command::Set {
            object: ObjectRef::Id(view_css),
            property: key("LayoutCssStyle", "overflowY"),
            value: CommandValue::Unsigned(2), // scroll
        },
        // Content column (100 wide, 4x 40px items = 160px tall)
        Command::Create {
            id: content,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Id(view)),
            after: Some(ObjectRef::Id(view_css)),
        },
        Command::Create {
            id: content_style,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(content)),
            after: None,
        },
        Command::Create {
            id: content_css,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(content)),
            after: Some(ObjectRef::Id(content_style)),
        },
        Command::Set {
            object: ObjectRef::Id(content),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(content_style)),
        },
        Command::Set {
            object: ObjectRef::Id(content_css),
            property: key("LayoutCssStyle", "display"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(content_css),
            property: key("LayoutCssStyle", "flexDirection"),
            value: CommandValue::Unsigned(2), // column
        },
        Command::Set {
            object: ObjectRef::Id(content_css),
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(content_css),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(100.0),
        },
        // ScrollConstraint on content
        Command::Create {
            id: scroll,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(content)),
            after: Some(ObjectRef::Id(content_css)),
        },
        Command::Set {
            object: ObjectRef::Id(scroll),
            property: key("DraggableConstraint", "directionValue"),
            value: CommandValue::Unsigned(1), // vertical
        },
        Command::Create {
            id: physics_id,
            kind: kind("ElasticScrollPhysics"),
            parent: Some(physics_parent),
            after: None,
        },
    ];
    let physics_props = [
        Command::Set {
            object: ObjectRef::Id(physics_id),
            property: key("ElasticScrollPhysics", "elasticFactor"),
            value: CommandValue::Number(0.55),
        },
        Command::Set {
            object: ObjectRef::Id(physics_id),
            property: key("ElasticScrollPhysics", "friction"),
            value: CommandValue::Number(9.0),
        },
        Command::Set {
            object: ObjectRef::Id(physics_id),
            property: key("ElasticScrollPhysics", "speedMultiplier"),
            value: CommandValue::Number(1.2),
        },
    ];
    let link_physics = Command::Set {
        object: ObjectRef::Id(scroll),
        property: key("ScrollConstraint", "physicsId"),
        value: CommandValue::Id(ObjectRef::Id(physics_id)),
    };
    if set_physics_props_after_link {
        commands.push(link_physics);
        commands.extend(physics_props);
    } else {
        commands.extend(physics_props);
        commands.push(link_physics);
    }
    let mut prev = if physics_parent == ObjectRef::Id(content) {
        physics_id
    } else {
        scroll
    };
    for (i, color) in [
        fixtures::RED,
        fixtures::GREEN,
        fixtures::BLUE,
        fixtures::YELLOW,
    ]
    .into_iter()
    .enumerate()
    {
        let item = base + 20 + (i as CommandId) * 5;
        commands.extend(css_box_commands(
            item,
            ObjectRef::Id(content),
            Some(ObjectRef::Id(prev)),
            &fixtures::sized(100.0, 40.0),
            Some(color),
        ));
        prev = item;
    }
    commands
}

#[test]
fn empty_surface_scroll_constraint_with_command_elastic_physics_scrolls_bounces_resets_and_drops() {
    use crate::mechanical_port::source::constraints::scrolling::{
        elastic_scroll_physics::ElasticScrollPhysics, scroll_constraint::ScrollConstraint,
    };
    use crate::page_player::{
        DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject, SceneWriter,
    };

    let live = Live::empty(100.0, 100.0);
    // Parent ElasticScrollPhysics (id 107) directly under ScrollConstraint (id 106),
    // and set its elastic properties AFTER linking `ScrollConstraint.physicsId`.
    let commands = empty_surface_scroll_commands(100, ObjectRef::Id(106), 107, true);
    live.apply(&commands)
        .expect("file-less scroll with command ElasticScrollPhysics applies");

    let scroll = live.object(106);
    let template_physics = live.object(107);
    let attached_physics = scroll
        .with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
        .flatten()
        .expect("ScrollConstraint took a clone of command ElasticScrollPhysics");
    assert_ne!(
        attached_physics, template_physics,
        "ScrollConstraint owns an independent physics clone"
    );
    assert_eq!(
        scroll.with_downcast::<ScrollConstraint, _>(|s| s.physics_id()),
        Some(u32::MAX),
        "command-linked physicsId does not alias a file backboard index"
    );
    attached_physics
        .with_downcast::<ElasticScrollPhysics, _>(|p| {
            assert_eq!(p.base.elastic_factor(), 0.55);
            assert_eq!(p.base.friction(), 9.0);
            assert_eq!(p.base.speed_multiplier(), 1.2);
        })
        .expect("attached physics is ElasticScrollPhysics");

    // End-to-end scroll drag + fling + elastic overscroll bounce on empty surface.
    let first_trace = scroll_script(&live, &scroll);
    let min_fling = first_trace
        .iter()
        .filter(|(part, _)| *part == "fling")
        .map(|(_, y)| *y)
        .fold(0.0_f32, f32::min);
    let max_overscroll = first_trace
        .iter()
        .filter(|(part, _)| *part == "overscroll")
        .map(|(_, y)| *y)
        .fold(0.0_f32, f32::max);
    let final_overscroll = first_trace
        .iter()
        .rev()
        .find(|(part, _)| *part == "overscroll")
        .map(|(_, y)| *y)
        .unwrap_or(f32::NAN);
    assert!(min_fling < -10.0, "fling scrolled content: {min_fling}");
    assert!(
        max_overscroll > 1.0,
        "elastic physics overscrolled past 0: {max_overscroll}"
    );
    assert!(
        final_overscroll.abs() < 0.5,
        "elastic physics sprang back to 0: {final_overscroll}"
    );

    let wheel_end = first_trace
        .iter()
        .rev()
        .find(|(part, _)| *part == "wheel")
        .map(|(_, y)| *y);
    let offset_before_reset = scroll
        .with_downcast::<ScrollConstraint, _>(ScrollConstraint::offset_y)
        .unwrap();
    assert!(
        offset_before_reset != 0.0,
        "expected wheel to leave scroll moved: offset={offset_before_reset}, wheel_end={wheel_end:?}, last5={:?}",
        &first_trace[first_trace.len().saturating_sub(5)..]
    );
    // even with no `.riv` file backboard physics.
    struct ResetOnce(bool);
    impl HostDriver for ResetOnce {
        fn drive(
            &mut self,
            _round: DriverRound<'_>,
            scene: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            if !self.0 {
                self.0 = true;
                let changed = scene
                    .reset(&SceneObject::created(Vec::new(), Vec::new(), 106))
                    .expect("reset succeeds");
                assert!(changed, "scroll had moved before reset");
            }
            Ok(())
        }
    }
    let player = PagePlayer::default();
    player.set_driver(Some(Box::new(ResetOnce(false)))).unwrap();
    let mut board =
        crate::ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    player
        .step(
            &mut board,
            &mut playback,
            crate::page_player::Step::default(),
            &[],
            None,
        )
        .expect("reset step");
    let rebuilt_physics = scroll
        .with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
        .flatten()
        .expect("reset preserves command ElasticScrollPhysics");
    assert_ne!(
        rebuilt_physics, attached_physics,
        "reset makes a fresh clone"
    );
    rebuilt_physics
        .with_downcast::<ElasticScrollPhysics, _>(|p| {
            assert_eq!(p.base.elastic_factor(), 0.55);
            assert_eq!(p.base.friction(), 9.0);
            assert_eq!(p.base.speed_multiplier(), 1.2);
        })
        .expect("rebuilt physics retains custom parameters");
    assert_eq!(scroll_script(&live, &scroll), first_trace);

    // Dropping the scroll viewport removes the ScrollConstraint, its private
    // physics clone, AND the command-created ElasticScrollPhysics template.
    live.apply(&[Command::Drop {
        element: ObjectRef::Id(100),
        exit: None,
    }])
    .expect("drop viewport cleans up scroll and physics");
    assert!(live.instance.command_object(106).is_none());
    assert!(live.instance.command_object(107).is_none());
    assert!(!scroll.is_alive());
    assert!(!template_physics.is_alive());
    assert!(!rebuilt_physics.is_alive());
}

#[test]
fn empty_surface_shared_root_physics_and_clamped_physics_work_across_batches() {
    use crate::mechanical_port::source::constraints::scrolling::{
        clamped_scroll_physics::ClampedScrollPhysics, elastic_scroll_physics::ElasticScrollPhysics,
        scroll_constraint::ScrollConstraint,
    };

    let live = Live::empty(100.0, 100.0);

    // Batch 1: create a shared ElasticScrollPhysics directly under root (Loaded(0)).
    live.apply(&[
        Command::Create {
            id: 1,
            kind: kind("ElasticScrollPhysics"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1),
            property: key("ElasticScrollPhysics", "elasticFactor"),
            value: CommandValue::Number(0.42),
        },
    ])
    .expect("root-parented ElasticScrollPhysics applies");

    // Batch 2: create a ScrollConstraint referencing the existing root physics (id 1)
    // and another ScrollConstraint referencing a same-batch ClampedScrollPhysics
    // parented under its content box.
    live.apply(&[
        Command::Create {
            id: 10,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(11)),
        },
        Command::Create {
            id: 12,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("ScrollConstraint", "physicsId"),
            value: CommandValue::Id(ObjectRef::Id(1)),
        },
        Command::Create {
            id: 20,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(10)),
        },
        Command::Create {
            id: 21,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(20),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(21)),
        },
        Command::Create {
            id: 22,
            kind: kind("ClampedScrollPhysics"),
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(21)),
        },
        Command::Create {
            id: 23,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(22)),
        },
        Command::Set {
            object: ObjectRef::Id(23),
            property: key("ScrollConstraint", "physicsTypeValue"),
            value: CommandValue::Unsigned(1), // clamped
        },
        Command::Set {
            object: ObjectRef::Id(23),
            property: key("ScrollConstraint", "physicsId"),
            value: CommandValue::Id(ObjectRef::Id(22)),
        },
    ])
    .expect("shared root ElasticScrollPhysics and ClampedScrollPhysics attach");

    live.frame(0.0);
    let elastic = live
        .object(12)
        .with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
        .flatten()
        .expect("elastic physics attached");
    assert_eq!(
        elastic.with_downcast::<ElasticScrollPhysics, _>(|p| p.base.elastic_factor()),
        Some(0.42)
    );
    let clamped = live
        .object(23)
        .with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
        .flatten()
        .expect("clamped physics attached");
    assert!(
        clamped
            .with_downcast::<ClampedScrollPhysics, _>(|_| ())
            .is_some()
    );

    // Dropping box 20 drops its ClampedScrollPhysics while leaving root physics 1
    // and box 10's ScrollConstraint untouched.
    live.apply(&[Command::Drop {
        element: ObjectRef::Id(20),
        exit: None,
    }])
    .expect("drop clamped scroll box");
    assert!(live.instance.command_object(22).is_none());
    assert!(live.instance.command_object(1).is_some());
    assert!(live.object(12).is_alive());
}

#[test]
fn scroll_constraint_command_physics_id_refusals() {
    use crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint;

    let live = Live::empty(100.0, 100.0);
    let physics_prop = key("ScrollConstraint", "physicsId");

    // 1. WrongKind: passing a LayoutComponent id to ScrollConstraint.physicsId.
    let err = live
        .apply(&[
            Command::Create {
                id: 10,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(11)),
            },
            Command::Create {
                id: 12,
                kind: kind("ScrollConstraint"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: physics_prop,
                value: CommandValue::Id(ObjectRef::Id(10)),
            },
        ])
        .expect_err("LayoutComponent is not ScrollPhysics");
    assert_eq!(
        err.problem,
        BatchProblem::WrongKind {
            property: physics_prop,
            kind: kind("LayoutComponent"),
        }
    );

    // 2. NoSuchObject: missing physics id.
    let err = live
        .apply(&[
            Command::Create {
                id: 10,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(11)),
            },
            Command::Create {
                id: 12,
                kind: kind("ScrollConstraint"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: physics_prop,
                value: CommandValue::Id(ObjectRef::Id(999)),
            },
        ])
        .expect_err("missing physics id");
    assert_eq!(err.problem, BatchProblem::NoSuchObject(ObjectRef::Id(999)));

    // 3. NamesItself: ScrollConstraint naming itself as physicsId.
    let err = live
        .apply(&[
            Command::Create {
                id: 10,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(11)),
            },
            Command::Create {
                id: 12,
                kind: kind("ScrollConstraint"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: physics_prop,
                value: CommandValue::Id(ObjectRef::Id(12)),
            },
        ])
        .expect_err("self-referential physicsId");
    assert_eq!(
        err.problem,
        BatchProblem::NamesItself {
            property: physics_prop,
        }
    );

    // 4. Unsigned index 0 on an empty surface -> NoSuchPhysics.
    let err = live
        .apply(&[
            Command::Create {
                id: 10,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(11)),
            },
            Command::Create {
                id: 12,
                kind: kind("ScrollConstraint"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: physics_prop,
                value: CommandValue::Unsigned(0),
            },
        ])
        .expect_err("empty surface has no file physics 0");
    assert_eq!(err.problem, BatchProblem::NoSuchPhysics { index: 0 });

    // 5. Clearing a command-linked physics with Unsigned(u32::MAX) leaves physics = None,
    // and mutating physicsId on an existing ScrollConstraint is refused with ResolvedOnlyAtAttach.
    live.apply(&[
        Command::Create {
            id: 1,
            kind: kind("ElasticScrollPhysics"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 10,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(11)),
        },
        Command::Create {
            id: 12,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: physics_prop,
            value: CommandValue::Id(ObjectRef::Id(1)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: physics_prop,
            value: CommandValue::Unsigned(u32::MAX),
        },
    ])
    .expect("u32::MAX clears command-linked physics");
    assert!(
        live.object(12)
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
            .flatten()
            .is_none()
    );

    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(12),
            property: physics_prop,
            value: CommandValue::Id(ObjectRef::Id(1)),
        }])
        .expect_err("existing ScrollConstraint cannot change physicsId");
    assert_eq!(
        err.problem,
        BatchProblem::ResolvedOnlyAtAttach {
            kind: kind("ScrollConstraint"),
            property: physics_prop,
        }
    );

    // 6. Existing non-root box cannot parent a newly created ElasticScrollPhysics.
    let err = live
        .apply(&[Command::Create {
            id: 50,
            kind: kind("ElasticScrollPhysics"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        }])
        .expect_err("non-root existing parent refused");
    assert_eq!(err.problem, BatchProblem::ParentNotNew(ObjectRef::Id(10)));
}

/// UNIV-8300: updating an existing `ScrollPhysics` template and creating a new
/// `ScrollConstraint` referencing it in the same batch must clone the template
/// with the same-batch updates already applied at each command point, while
/// leaving the live template untouched if `apply_creates` rolls back.
#[test]
fn same_batch_existing_scroll_physics_updates_apply_before_clone_and_preserve_rollback() {
    use crate::mechanical_port::source::constraints::scrolling::{
        elastic_scroll_physics::ElasticScrollPhysics, scroll_constraint::ScrollConstraint,
    };

    let live = Live::empty(100.0, 100.0);
    let elastic_factor = key("ElasticScrollPhysics", "elasticFactor");
    let physics_prop = key("ScrollConstraint", "physicsId");

    // Batch 1: existing shared ElasticScrollPhysics template with elasticFactor = 0.66.
    live.apply(&[
        Command::Create {
            id: 1,
            kind: kind("ElasticScrollPhysics"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1),
            property: elastic_factor,
            value: CommandValue::Number(0.66),
        },
    ])
    .expect("template physics created");

    // Batch 2: update template to 0.42 -> create scroll A -> update template to
    // 0.88 -> create scroll B, all in one batch.
    live.apply(&[
        Command::Set {
            object: ObjectRef::Id(1),
            property: elastic_factor,
            value: CommandValue::Number(0.42),
        },
        Command::Create {
            id: 10,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(11)),
        },
        Command::Create {
            id: 12,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: physics_prop,
            value: CommandValue::Id(ObjectRef::Id(1)),
        },
        Command::Set {
            object: ObjectRef::Id(1),
            property: elastic_factor,
            value: CommandValue::Number(0.88),
        },
        Command::Create {
            id: 20,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(10)),
        },
        Command::Create {
            id: 21,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(20),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(21)),
        },
        Command::Create {
            id: 22,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(21)),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: physics_prop,
            value: CommandValue::Id(ObjectRef::Id(1)),
        },
    ])
    .expect("same-batch updates and scroll creates apply");

    let factor_of_scroll = |scroll_id: CommandId| {
        live.object(scroll_id)
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
            .flatten()
            .and_then(|p| p.with_downcast::<ElasticScrollPhysics, _>(|e| e.base.elastic_factor()))
    };
    assert_eq!(factor_of_scroll(12), Some(0.42));
    assert_eq!(factor_of_scroll(22), Some(0.88));
    assert_eq!(
        live.object(1)
            .with_downcast::<ElasticScrollPhysics, _>(|e| e.base.elastic_factor()),
        Some(0.88)
    );

    // Batch 3: same-batch template write + scroll create followed by a failing
    // lifecycle attach rolls back without mutating the live template.
    let err = live
        .apply(&[
            Command::Set {
                object: ObjectRef::Id(1),
                property: elastic_factor,
                value: CommandValue::Number(0.25),
            },
            Command::Create {
                id: 30,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: Some(ObjectRef::Id(20)),
            },
            Command::Create {
                id: 31,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(30)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(30),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(31)),
            },
            Command::Create {
                id: 32,
                kind: kind("ScrollConstraint"),
                parent: Some(ObjectRef::Id(30)),
                after: Some(ObjectRef::Id(31)),
            },
            Command::Set {
                object: ObjectRef::Id(32),
                property: physics_prop,
                value: CommandValue::Id(ObjectRef::Id(1)),
            },
            // Missing styleId triggers Lifecycle rollback in attach_created.
            Command::Create {
                id: 40,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: Some(ObjectRef::Id(30)),
            },
        ])
        .expect_err("missing styleId rolls back batch");
    assert!(matches!(err.problem, BatchProblem::Lifecycle { .. }));
    assert!(live.instance.command_object(32).is_none());
    assert_eq!(
        live.object(1)
            .with_downcast::<ElasticScrollPhysics, _>(|e| e.base.elastic_factor()),
        Some(0.88),
        "rolled-back batch must not mutate existing ScrollPhysics template"
    );
}

fn minimal_rstb_envelope(wgsl_body: &str) -> Vec<u8> {
    let put_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u16).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    let mut source = vec![2, 0];
    put_str(&mut source, "vs_main");
    put_str(&mut source, "vs_main");
    source.push(1);
    put_str(&mut source, "fs_main");
    put_str(&mut source, "fs_main");
    source.extend_from_slice(&(wgsl_body.len() as u32).to_le_bytes());
    source.extend_from_slice(wgsl_body.as_bytes());
    let binding_map: &[u8] = &[
        0x03, 0x02, 0x0e, 0x00, 0x01, 0x00, 0x00, 0x00, 9, 0, 0, 0, 0x00, 0x00, 0x00, 0x02, 0x00,
        0xff, 0xff, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00,
    ];

    let mut payload = vec![0];
    payload.extend_from_slice(&0x5253_5442u32.to_le_bytes());
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(&[2, 0, 0]);
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&(source.len() as u32).to_le_bytes());
    payload.push(16);
    payload.extend_from_slice(&(source.len() as u32).to_le_bytes());
    payload.extend_from_slice(&(binding_map.len() as u32).to_le_bytes());
    payload.extend(source);
    payload.extend_from_slice(binding_map);
    payload
}

#[test]
fn empty_surface_registers_scripts_and_shaders_with_verification_and_rollback() {
    use crate::mechanical_port::source::{
        assets::{script_asset::ScriptAsset, shader_asset::ShaderAsset},
        file::AssetLookup,
        generated::assets::{
            file_asset_base::FileAssetBase, script_asset_base::ScriptAssetBase,
            shader_asset_base::ShaderAssetBase,
        },
        lua::scripting_vm::RuntimeScriptingVmHandle,
    };
    use crate::scripting::{
        ScriptAssetRegistration, ScriptAssetRegistrationResult, ScriptError, ScriptingVm,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    let live = Live::empty(200.0, 120.0);
    let unsigned_script = [0u8, 0x01, 0x02, 0x03];
    let unsigned_script_v2 = [0u8, 0x04, 0x05, 0x06, 0x07];
    let mut tampered_signed_script = vec![0x80u8];
    tampered_signed_script.extend_from_slice(&[0x55u8; 64]);
    tampered_signed_script.extend_from_slice(&[0x01, 0x02]);

    let rstb_v1 = minimal_rstb_envelope("wgsl-v1");
    let rstb_v2 = minimal_rstb_envelope("wgsl-v2");
    let mut tampered_signed_shader = vec![0x80u8];
    tampered_signed_shader.extend_from_slice(&[0xAAu8; 64]);
    tampered_signed_shader.extend_from_slice(&rstb_v1[1..]);

    // Safe refusal paths (validation & signature checks).
    live._file.with_file_mut(|f| {
        assert_eq!(
            f.register_script("", &unsigned_script),
            Err(AssetRegisterError::EmptyName)
        );
        assert_eq!(
            f.register_script("s", &[]),
            Err(AssetRegisterError::EmptyBytes)
        );
        assert_eq!(
            f.register_script("s", &[0]),
            Err(AssetRegisterError::DecodeFailed)
        );
        assert_eq!(
            f.register_script("s", &[0x80, 1, 2]),
            Err(AssetRegisterError::DecodeFailed)
        );
        assert_eq!(
            f.register_script("s", &tampered_signed_script),
            Err(AssetRegisterError::UnverifiedAsset)
        );
        if !File::accepts_script(false, false) {
            assert_eq!(
                f.register_script("s", &unsigned_script),
                Err(AssetRegisterError::UnverifiedAsset)
            );
        }

        assert_eq!(
            f.register_shader("", &rstb_v1),
            Err(AssetRegisterError::EmptyName)
        );
        assert_eq!(
            f.register_shader("sh", &[]),
            Err(AssetRegisterError::EmptyBytes)
        );
        assert_eq!(
            f.register_shader("sh", &[0, 1, 2, 3, 4]),
            Err(AssetRegisterError::DecodeFailed)
        );
        assert_eq!(
            f.register_shader("sh", &tampered_signed_shader),
            Err(AssetRegisterError::UnverifiedAsset)
        );
        if !File::accepts_script(false, false) {
            assert_eq!(
                f.register_shader("sh", &rstb_v1),
                Err(AssetRegisterError::UnverifiedAsset)
            );
        }
        assert_eq!(f.assets().len(), 0);
    });

    // Host-authorized registration, lookup, in-place update, and rollback.
    live._file.with_file_mut(|f| {
        // SAFETY: test-owned synthetic script and RSTB bytes.
        unsafe {
            assert_eq!(
                f.register_script_with_host_authorization("draw.luau", &unsigned_script),
                Ok((0, true))
            );
            assert_eq!(
                f.register_shader_with_host_authorization("fx.wgsl", &rstb_v1),
                Ok((1, true))
            );
            // Rollback of a newly inserted script removes it from assets, name index, and core_arena.
            let (temp_idx, is_new, temp_rb) = f
                .register_script_with_host_authorization_with_rollback(
                    "transient.luau",
                    &unsigned_script_v2,
                )
                .expect("transient script inserts");
            assert_eq!((temp_idx, is_new), (2, true));
            let temp_handle =
                match f.lookup_asset_named(ScriptAssetBase::TYPE_KEY, "transient.luau") {
                    AssetLookup::Found(2, handle) => handle,
                    _ => panic!("expected transient.luau at slot 2"),
                };
            assert!(temp_handle.is_alive());
            f.rollback_script_registration(temp_rb);
            assert!(
                !temp_handle.is_alive(),
                "rolled-back ScriptAsset must be removed from core_arena"
            );
            assert!(matches!(
                f.lookup_asset_named(ScriptAssetBase::TYPE_KEY, "transient.luau"),
                AssetLookup::Missing
            ));
            assert_eq!(f.assets().len(), 2);

            // Rollback of an in-place update restores the previous script bytes.
            let (upd_idx, is_new, upd_rb) = f
                .register_script_with_host_authorization_with_rollback(
                    "draw.luau",
                    &unsigned_script_v2,
                )
                .expect("update succeeds");
            assert_eq!((upd_idx, is_new), (0, false));
            f.rollback_script_registration(upd_rb);
            match f.lookup_asset_named(ScriptAssetBase::TYPE_KEY, "draw.luau") {
                AssetLookup::Found(0, handle) => {
                    assert_eq!(
                        handle.with_downcast::<ScriptAsset, _>(|s| s.module_bytecode().to_vec()),
                        Some(unsigned_script[1..].to_vec())
                    );
                }
                _ => panic!("expected draw.luau at slot 0"),
            }

            // Real in-place updates keep indices stable and replace bytes.
            assert_eq!(
                f.register_script_with_host_authorization("draw.luau", &unsigned_script_v2),
                Ok((0, false))
            );
            assert_eq!(
                f.register_shader_with_host_authorization("fx.wgsl", &rstb_v2),
                Ok((1, false))
            );
            assert_eq!(f.assets().len(), 2);
            match f.lookup_asset_named(FileAssetBase::TYPE_KEY, "fx.wgsl") {
                AssetLookup::Found(1, handle) => {
                    assert_eq!(
                        handle.with_downcast::<ShaderAsset, _>(|s| s.encoded_payload().to_vec()),
                        Some(rstb_v2.clone())
                    );
                }
                _ => panic!("expected fx.wgsl via FileAssetBase ancestor lookup"),
            }
            assert!(matches!(
                f.lookup_asset_named(ShaderAssetBase::TYPE_KEY, "fx.wgsl"),
                AssetLookup::Found(1, _)
            ));
        }
    });

    // sync_scripting_assets lazily builds a VM, registers scripts once, and
    // refreshes native assets without re-running already-registered scripts.
    struct SpyVm {
        backend: crate::mechanical_port::source::scripted::script_backend::ScriptBackend,
        registered_names: Rc<RefCell<Vec<String>>>,
        asset_syncs: Rc<RefCell<usize>>,
    }
    impl ScriptingVm for SpyVm {
        fn script_backend(
            &self,
        ) -> &crate::mechanical_port::source::scripted::script_backend::ScriptBackend {
            &self.backend
        }
        fn install_native_file_assets(
            &self,
            _file: crate::mechanical_port::source::file::RuntimeFileWeakHandle,
        ) -> Result<(), ScriptError> {
            *self.asset_syncs.borrow_mut() += 1;
            Ok(())
        }
        fn initialize_data_global(
            &self,
            _models: std::collections::BTreeMap<String, crate::scripting::ScriptViewModel>,
        ) -> Result<(), ScriptError> {
            Ok(())
        }
        fn install_render_factory(
            &self,
            _factory: &mut dyn nuxie_render_api::Factory,
        ) -> Result<(), ScriptError> {
            Ok(())
        }
        fn install_rive_globals(&self) -> Result<(), ScriptError> {
            Ok(())
        }
        fn register_module(&self, _name: &str, _payload: &[u8]) -> Result<(), ScriptError> {
            Ok(())
        }
        fn register_script_assets(
            &self,
            scripts: &[ScriptAssetRegistration<'_>],
        ) -> Vec<ScriptAssetRegistrationResult> {
            scripts
                .iter()
                .map(|script| {
                    self.registered_names
                        .borrow_mut()
                        .push(script.name.to_owned());
                    ScriptAssetRegistrationResult {
                        completed: true,
                        ..Default::default()
                    }
                })
                .collect()
        }
        fn instantiate_program(
            &self,
            _program: &crate::scripting::RuntimeScriptProgram,
            _context_present: bool,
            _context_source: Option<crate::scripting::ScriptedContextSource>,
            _view_model: Option<crate::scripting::ScriptViewModel>,
            _parent_view_models: Vec<Option<crate::scripting::ScriptViewModel>>,
            _host: &mut dyn crate::scripting::ScriptHost,
        ) -> Result<Box<dyn crate::scripting::ScriptInstance>, ScriptError> {
            Err(ScriptError::new("unused in spy vm"))
        }
        fn instantiate_script(
            &self,
            _name: &str,
            _payload: &[u8],
            _host: &mut dyn crate::scripting::ScriptHost,
        ) -> Result<Box<dyn crate::scripting::ScriptInstance>, ScriptError> {
            Err(ScriptError::new("unused in spy vm"))
        }
    }

    let registered_names = Rc::new(RefCell::new(Vec::new()));
    let asset_syncs = Rc::new(RefCell::new(0usize));
    let make_vm_calls = std::cell::Cell::new(0usize);
    let mut make_vm = |_factory| {
        make_vm_calls.set(make_vm_calls.get() + 1);
        RuntimeScriptingVmHandle::new(Box::new(SpyVm {
            backend:
                crate::mechanical_port::source::scripted::script_backend::ScriptBackend::default(),
            registered_names: registered_names.clone(),
            asset_syncs: asset_syncs.clone(),
        }))
    };

    File::sync_scripting_assets(&live._file, Some(&mut make_vm)).expect("initial sync succeeds");
    assert_eq!(make_vm_calls.get(), 1);
    assert_eq!(*registered_names.borrow(), vec!["draw.luau".to_owned()]);
    assert_eq!(*asset_syncs.borrow(), 1);

    // Second sync without script edits skips re-registering draw.luau but still syncs shaders.
    File::sync_scripting_assets(&live._file, Some(&mut make_vm)).expect("second sync succeeds");
    assert_eq!(make_vm_calls.get(), 1);
    assert_eq!(*registered_names.borrow(), vec!["draw.luau".to_owned()]);
    assert_eq!(*asset_syncs.borrow(), 2);

    // Updating draw.luau clears registration state and re-registers it on the next sync.
    live._file.with_file_mut(|f| {
        // SAFETY: test-owned synthetic script bytes.
        unsafe {
            assert_eq!(
                f.register_script_with_host_authorization("draw.luau", &unsigned_script),
                Ok((0, false))
            );
        }
    });
    File::sync_scripting_assets(&live._file, None).expect("resync after update succeeds");
    assert_eq!(
        *registered_names.borrow(),
        vec!["draw.luau".to_owned(), "draw.luau".to_owned()]
    );
    assert_eq!(*asset_syncs.borrow(), 3);

    // sync_script_asset registers ONLY the targeted index, leaving an unrelated
    // unregistered script untouched.
    live._file.with_file_mut(|f| {
        // SAFETY: test-owned synthetic script bytes.
        unsafe {
            assert_eq!(
                f.register_script_with_host_authorization("unrelated.luau", &unsigned_script),
                Ok((2, true))
            );
            assert_eq!(
                f.register_script_with_host_authorization("targeted.luau", &unsigned_script_v2),
                Ok((3, true))
            );
        }
    });
    File::sync_script_asset(&live._file, 3).expect("targeted sync succeeds");
    assert_eq!(
        *registered_names.borrow(),
        vec![
            "draw.luau".to_owned(),
            "draw.luau".to_owned(),
            "targeted.luau".to_owned()
        ],
        "targeted sync must not execute unrelated unregistered scripts"
    );
    assert_eq!(
        *asset_syncs.borrow(),
        3,
        "targeted script sync must not rescan file assets"
    );
}

/// UNIV-8019: an `Image` on an empty command-built surface can start cleared
/// (`CommandValue::Asset("")`), bind live to a registered runtime `ImageAsset`,
/// rebind live to a second `ImageAsset` with different dimensions (updating
/// referencers, intrinsic size, and CSS replaced-element layout), clear back to
/// `""` (detaching referencer and drawing nothing), and clear a same-batch
/// `Set` on a newly created `Image`.
#[test]
fn image_asset_id_live_rebind_and_empty_clear_updates_referencers_and_layout() {
    use crate::mechanical_port::source::shapes::image::Image;

    let live = Live::empty(320.0, 240.0);
    let pic_a = minimal_png(200, 100);
    let pic_b = minimal_png(80, 160);
    let (idx_a, idx_b) = live._file.with_file_mut(|f| {
        let (a, _) = f
            .register_image("https://cdn.nuxie.ai/a.png", &pic_a, 200.0, 100.0)
            .expect("register pic_a");
        let (b, _) = f
            .register_image("https://cdn.nuxie.ai/b.png", &pic_b, 80.0, 160.0)
            .expect("register pic_b");
        (a, b)
    });
    let asset_a = live._file.with_file(|f| f.asset(idx_a as usize)).unwrap();
    let asset_b = live._file.with_file(|f| f.asset(idx_b as usize)).unwrap();

    // 1. Create Image starting cleared via CommandValue::Asset("") (and verify
    //    a same-batch Set(a) followed by Set("") ends cleared).
    live.apply(&[
        Command::Create {
            id: 10,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(11)),
        },
        Command::Create {
            id: 12,
            kind: kind("Image"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("Image", "assetId"),
            value: CommandValue::Asset("https://cdn.nuxie.ai/a.png".into()),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: key("Image", "assetId"),
            value: CommandValue::Asset(String::new()),
        },
        Command::Create {
            id: 13,
            kind: kind("LayoutParticipant"),
            parent: Some(ObjectRef::Id(12)),
            after: None,
        },
    ])
    .expect("create cleared Image");
    live.frame(0.0);

    let img = live.object(12);
    img.with_downcast::<Image, _>(|i| {
        assert_eq!(i.image_asset(), None);
        assert!(!i.will_draw());
        assert_eq!(i.base.asset_id(), u32::MAX);
    })
    .unwrap();
    assert!(!referencers(&asset_a).contains(&img));

    // 2. Bind live to pic_a (200x100).
    live.apply(&[Command::Set {
        object: ObjectRef::Id(12),
        property: key("Image", "assetId"),
        value: CommandValue::Asset("https://cdn.nuxie.ai/a.png".into()),
    }])
    .expect("bind live to pic_a");
    live.frame(0.0);

    img.with_downcast::<Image, _>(|i| {
        assert_eq!(i.image_asset(), Some(asset_a.clone()));
        assert!(i.will_draw());
        assert_eq!(i.width(), 200.0);
        assert_eq!(i.height(), 100.0);
    })
    .unwrap();
    assert!(referencers(&asset_a).contains(&img));
    assert!(!referencers(&asset_b).contains(&img));

    // 3. Rebind live to pic_b (80x160): detaches from pic_a, attaches to pic_b, updates size.
    live.apply(&[Command::Set {
        object: ObjectRef::Id(12),
        property: key("Image", "assetId"),
        value: CommandValue::Asset("https://cdn.nuxie.ai/b.png".into()),
    }])
    .expect("rebind live to pic_b");
    live.frame(0.0);

    img.with_downcast::<Image, _>(|i| {
        assert_eq!(i.image_asset(), Some(asset_b.clone()));
        assert!(i.will_draw());
        assert_eq!(i.width(), 80.0);
        assert_eq!(i.height(), 160.0);
    })
    .unwrap();
    assert!(!referencers(&asset_a).contains(&img));
    assert!(referencers(&asset_b).contains(&img));

    // 4. Clear back to "": detaches from pic_b and stops drawing.
    live.apply(&[Command::Set {
        object: ObjectRef::Id(12),
        property: key("Image", "assetId"),
        value: CommandValue::Asset(String::new()),
    }])
    .expect("clear Image back to empty");
    live.frame(0.0);

    img.with_downcast::<Image, _>(|i| {
        assert_eq!(i.image_asset(), None);
        assert!(!i.will_draw());
        assert_eq!(i.base.asset_id(), u32::MAX);
    })
    .unwrap();
    assert!(!referencers(&asset_b).contains(&img));

    // 5. Unknown non-empty asset name is still refused without changing state.
    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(12),
            property: key("Image", "assetId"),
            value: CommandValue::Asset("https://cdn.nuxie.ai/missing.png".into()),
        }])
        .expect_err("unknown image asset must fail");
    assert_eq!(
        err.problem,
        BatchProblem::UnknownAsset {
            property: key("Image", "assetId"),
            name: "https://cdn.nuxie.ai/missing.png".into(),
        }
    );

    // 6. Ordinary Rive numeric setter (e.g. DataBindContextValueNumber -> CoreRegistry::set_uint_handle)
    //    must keep upstream behavior and NOT rebind or clear Image's live ImageAsset.
    live.apply(&[Command::Set {
        object: ObjectRef::Id(12),
        property: key("Image", "assetId"),
        value: CommandValue::Asset("https://cdn.nuxie.ai/a.png".into()),
    }])
    .expect("rebind back to pic_a");
    let asset_id_key = i32::from(key("Image", "assetId"));
    assert!(CoreRegistry::set_uint_handle(&img, asset_id_key, 1));
    img.with_downcast::<Image, _>(|i| {
        assert_eq!(
            i.image_asset(),
            Some(asset_a.clone()),
            "numeric CoreRegistry::set_uint_handle must not rebind ImageAsset"
        );
    })
    .unwrap();
    assert!(CoreRegistry::set_uint_handle(&img, asset_id_key, u32::MAX));
    img.with_downcast::<Image, _>(|i| {
        assert_eq!(
            i.image_asset(),
            Some(asset_a.clone()),
            "numeric CoreRegistry::set_uint_handle(u32::MAX) must not clear ImageAsset"
        );
    })
    .unwrap();
}
