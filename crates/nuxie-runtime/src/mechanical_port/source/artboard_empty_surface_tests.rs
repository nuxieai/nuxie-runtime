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
