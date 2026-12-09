//! Our layer (UNIV-7604): command-layer checks, rebuild counting, drop, and
//! refusal codes for `ScriptedDrawable` and its value inputs. Full Luau VM
//! execution and draw parity run in `tests/scripted_drawable_batch.rs` and
//! `crates/nuxie/tests/imported_gpu_canvas.rs`.
use super::*;
use crate::ArtboardInstance;
use crate::mechanical_port::source::generated::assets::script_asset_base::ScriptAssetBase;
use crate::page_player::command_buffer::{batch_problem_code, encode_commands, refusal};
use crate::page_player::{
    CommandRefusal, DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject,
    SceneWriter, Step,
};
use std::cell::RefCell;

fn push_var_uint(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        bytes.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn push_object(bytes: &mut Vec<u8>, type_name: &str, properties: impl FnOnce(&mut Vec<u8>)) {
    push_var_uint(bytes, u64::from(kind(type_name)));
    properties(bytes);
    push_var_uint(bytes, 0);
}

fn push_uint(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: u64) {
    push_var_uint(bytes, u64::from(key(type_name, name)));
    push_var_uint(bytes, value);
}

fn push_f32(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: f32) {
    push_var_uint(bytes, u64::from(key(type_name, name)));
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_blob(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: &[u8]) {
    push_var_uint(bytes, u64::from(key(type_name, name)));
    push_var_uint(bytes, value.len() as u64);
    bytes.extend_from_slice(value);
}

fn push_string(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: &str) {
    push_blob(bytes, type_name, name, value.as_bytes());
}

/// Minimal file carrying two ShaderAssets ("tint", "glow"), one ScriptAsset
/// ("badge"), and an empty 200x120 CSS artboard.
fn scripted_assets_file() -> Vec<u8> {
    let mut bytes = b"RIVE".to_vec();
    push_var_uint(&mut bytes, 7);
    push_var_uint(&mut bytes, 0);
    push_var_uint(&mut bytes, 991);
    push_var_uint(&mut bytes, 0);
    push_object(&mut bytes, "Backboard", |_| {});
    push_object(&mut bytes, "ShaderAsset", |bytes| {
        push_uint(bytes, "ShaderAsset", "assetId", 0);
        push_string(bytes, "ShaderAsset", "name", "tint");
    });
    push_object(&mut bytes, "FileAssetContents", |bytes| {
        push_blob(bytes, "FileAssetContents", "bytes", &[0]);
    });
    push_object(&mut bytes, "ShaderAsset", |bytes| {
        push_uint(bytes, "ShaderAsset", "assetId", 1);
        push_string(bytes, "ShaderAsset", "name", "glow");
    });
    push_object(&mut bytes, "FileAssetContents", |bytes| {
        push_blob(bytes, "FileAssetContents", "bytes", &[0]);
    });
    push_object(&mut bytes, "ScriptAsset", |bytes| {
        push_uint(bytes, "ScriptAsset", "assetId", 2);
        push_string(bytes, "ScriptAsset", "name", "badge");
    });
    push_object(&mut bytes, "FileAssetContents", |bytes| {
        push_blob(bytes, "FileAssetContents", "bytes", &[0]);
    });
    push_object(&mut bytes, "Artboard", |bytes| {
        push_string(bytes, "Artboard", "name", "stage");
        push_f32(bytes, "Artboard", "width", 200.0);
        push_f32(bytes, "Artboard", "height", 120.0);
        push_uint(bytes, "Artboard", "styleId", 1);
    });
    push_object(&mut bytes, "LayoutComponentStyle", |bytes| {
        push_uint(bytes, "LayoutComponentStyle", "parentId", 0);
    });
    push_object(&mut bytes, "LayoutCssStyle", |bytes| {
        push_uint(bytes, "LayoutCssStyle", "parentId", 0);
    });
    bytes
}

fn create_drawable_and_inputs_commands() -> Vec<Command> {
    vec![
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
            id: 3,
            kind: kind("ScriptedDrawable"),
            parent: Some(ObjectRef::Id(1)),
            after: Some(ObjectRef::Id(2)),
        },
        Command::Set {
            object: ObjectRef::Id(3),
            property: key("ScriptedDrawable", "scriptAssetId"),
            value: CommandValue::Asset("badge".into()),
        },
        Command::Create {
            id: 4,
            kind: kind("ScriptInputNumber"),
            parent: Some(ObjectRef::Id(3)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: key("ScriptInputNumber", "name"),
            value: CommandValue::Text("radius".into()),
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: key("ScriptInputNumber", "propertyValue"),
            value: CommandValue::Number(18.0),
        },
        Command::Create {
            id: 5,
            kind: kind("ScriptInputColor"),
            parent: Some(ObjectRef::Id(3)),
            after: Some(ObjectRef::Id(4)),
        },
        Command::Set {
            object: ObjectRef::Id(5),
            property: key("ScriptInputColor", "name"),
            value: CommandValue::Text("fillColor".into()),
        },
        Command::Set {
            object: ObjectRef::Id(5),
            property: key("ScriptInputColor", "propertyValue"),
            value: CommandValue::Color(0xff22_88cc),
        },
    ]
}

fn apply_refused_via_buffer(bytes: &[u8], commands: Vec<Command>) -> CommandRefusal {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        None,
        None,
        None,
    )
    .expect("file imports");
    let mut board = ArtboardInstance::from_native(file, 0).expect("board");
    let mut playback = Playback::StaticArtboard;
    let mut player = PagePlayer::default();
    let encoded = encode_commands(&commands).expect("encodes");
    let result = std::rc::Rc::new(RefCell::new(None));
    struct Capture {
        buf: RefCell<Option<Vec<u8>>>,
        out: std::rc::Rc<RefCell<Option<CommandRefusal>>>,
    }
    impl HostDriver for Capture {
        fn drive(
            &mut self,
            round: DriverRound<'_>,
            scene: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            if round.index == 0
                && let Some(buf) = self.buf.borrow_mut().take()
            {
                let err = scene
                    .apply_command_buffer(&SceneObject::root(0), &buf)
                    .expect_err("refused");
                *self.out.borrow_mut() = Some(err);
            }
            Ok(())
        }
    }
    player
        .set_driver(Some(Box::new(Capture {
            buf: RefCell::new(Some(encoded)),
            out: result.clone(),
        })))
        .expect("driver");
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("step");
    let refusal = result.borrow_mut().take().expect("captured refusal");
    assert_eq!(refusal.kind(), refusal::COMMAND);
    refusal
}

#[test]
fn scripted_drawable_inputs_create_set_without_rebuild_and_drop() {
    let bytes = scripted_assets_file();
    let live = Live::load(&bytes).expect("loads");
    let receipt = live
        .apply(&create_drawable_and_inputs_commands())
        .expect("create applies");
    assert!(receipt.rebuilt);
    assert_eq!(receipt.created, vec![1, 2, 3, 4, 5]);

    let drawable = live.instance.command_object(3).expect("drawable");
    let number_input = live.instance.command_object(4).expect("number input");
    let color_input = live.instance.command_object(5).expect("color input");
    let properties =
        crate::mechanical_port::source::scripted::scripted_object::ScriptedObject::custom_properties(
            &drawable,
        );
    assert_eq!(properties, vec![number_input.clone(), color_input.clone()]);

    let asset = live
        ._file
        .with_file(|file| {
            file.assets()
                .iter()
                .find(|asset| asset.is_type_of(ScriptAssetBase::TYPE_KEY))
                .cloned()
        })
        .expect("script asset");
    assert_eq!(
        drawable
            .with(|obj| obj.as_scripted_object().and_then(|s| s.script_asset()))
            .flatten(),
        Some(asset.clone())
    );

    // Later batch creates boolean, string, and trigger inputs under the
    // existing ScriptedDrawable.
    let later = live
        .apply(&[
            Command::Create {
                id: 6,
                kind: kind("ScriptInputBoolean"),
                parent: Some(ObjectRef::Id(3)),
                after: Some(ObjectRef::Id(5)),
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("ScriptInputBoolean", "name"),
                value: CommandValue::Text("active".into()),
            },
            Command::Create {
                id: 7,
                kind: kind("ScriptInputString"),
                parent: Some(ObjectRef::Id(3)),
                after: Some(ObjectRef::Id(6)),
            },
            Command::Set {
                object: ObjectRef::Id(7),
                property: key("ScriptInputString", "name"),
                value: CommandValue::Text("tag".into()),
            },
            Command::Create {
                id: 8,
                kind: kind("ScriptInputTrigger"),
                parent: Some(ObjectRef::Id(3)),
                after: Some(ObjectRef::Id(7)),
            },
            Command::Set {
                object: ObjectRef::Id(8),
                property: key("ScriptInputTrigger", "name"),
                value: CommandValue::Text("ping".into()),
            },
        ])
        .expect("later batch inputs attach");
    assert!(later.rebuilt);

    // Mid-life Sets on all five value input kinds do not rebuild.
    let rebuilds_before = Artboard::rebuilds();
    let value_set = live
        .apply(&[
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(42.0),
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputColor", "propertyValue"),
                value: CommandValue::Color(0xff44_aa11),
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("ScriptInputBoolean", "propertyValue"),
                value: CommandValue::Bool(true),
            },
            Command::Set {
                object: ObjectRef::Id(7),
                property: key("ScriptInputString", "propertyValue"),
                value: CommandValue::Text("wide".into()),
            },
            Command::Set {
                object: ObjectRef::Id(8),
                property: key("ScriptInputTrigger", "propertyValue"),
                value: CommandValue::Unsigned(1),
            },
        ])
        .expect("value Sets apply");
    assert!(!value_set.rebuilt);
    assert_eq!(value_set.written, 5);
    assert_eq!(Artboard::rebuilds(), rebuilds_before);

    // Drop releases drawable and inputs; later batches cannot name or reuse ids.
    let dropped = live
        .apply(&[Command::Drop {
            element: ObjectRef::Id(1),
            exit: None,
        }])
        .expect("drop applies");
    assert!(dropped.rebuilt);
    assert!(!drawable.is_alive());
    assert!(!number_input.is_alive());
    assert!(
        live.root
            .with_downcast::<Artboard, _>(|artboard| artboard.scripted_objects.view().is_empty())
            .unwrap_or(false)
    );
    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: key("ScriptInputNumber", "propertyValue"),
            value: CommandValue::Number(1.0),
        }])
        .expect_err("dropped input cannot be named");
    assert_eq!(err.problem, BatchProblem::NoSuchObject(ObjectRef::Id(4)));
    let err = live
        .apply(&[Command::Create {
            id: 3,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        }])
        .expect_err("dropped id cannot be reused");
    assert_eq!(err.problem, BatchProblem::IdNotAboveMark { id: 3, mark: 8 });
}

#[test]
fn scripted_drawable_and_input_refusals_report_expected_codes() {
    let file_bytes = scripted_assets_file();

    // 1. ScriptedDrawable whose script asset name is not in the file -> UnknownAsset (43).
    let missing_name = vec![
        Command::Create {
            id: 1,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 2,
            kind: kind("ScriptedDrawable"),
            parent: Some(ObjectRef::Id(1)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(2),
            property: key("ScriptedDrawable", "scriptAssetId"),
            value: CommandValue::Asset("no_such_script".into()),
        },
    ];
    let err = Live::load(&file_bytes)
        .expect("loads")
        .apply(&missing_name)
        .expect_err("unknown script asset refused");
    assert_eq!(
        err.problem,
        BatchProblem::UnknownAsset {
            property: key("ScriptedDrawable", "scriptAssetId"),
            name: "no_such_script".into(),
        }
    );
    assert_eq!(batch_problem_code(&err.problem), 43);
    assert_eq!(
        apply_refused_via_buffer(&file_bytes, missing_name).problem_code(),
        43
    );

    // Naming a ShaderAsset ("tint") for scriptAssetId is also UnknownAsset (43).
    let wrong_asset_kind = vec![
        Command::Create {
            id: 1,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 2,
            kind: kind("ScriptedDrawable"),
            parent: Some(ObjectRef::Id(1)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(2),
            property: key("ScriptedDrawable", "scriptAssetId"),
            value: CommandValue::Asset("tint".into()),
        },
    ];
    let err = Live::load(&file_bytes)
        .expect("loads")
        .apply(&wrong_asset_kind)
        .expect_err("shader asset name refused for scriptAssetId");
    assert_eq!(batch_problem_code(&err.problem), 43);

    // 2. ScriptedDrawable created without setting scriptAssetId -> MissingScriptAsset (88).
    let omitted_asset = vec![
        Command::Create {
            id: 1,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 2,
            kind: kind("ScriptedDrawable"),
            parent: Some(ObjectRef::Id(1)),
            after: None,
        },
    ];
    let err = Live::load(&file_bytes)
        .expect("loads")
        .apply(&omitted_asset)
        .expect_err("missing scriptAssetId refused");
    assert_eq!(err.command, 1);
    assert_eq!(err.problem, BatchProblem::MissingScriptAsset);
    assert_eq!(batch_problem_code(&err.problem), 88);
    assert_eq!(
        apply_refused_via_buffer(&file_bytes, omitted_asset).problem_code(),
        88
    );

    // 3. Each lifted ScriptInput created under a non-ScriptedDrawable parent
    // (both a new LayoutComponent and existing Artboard Loaded(0)) ->
    // ParentNotScriptedDrawable (87).
    for input_kind in [
        "ScriptInputNumber",
        "ScriptInputBoolean",
        "ScriptInputString",
        "ScriptInputColor",
        "ScriptInputTrigger",
    ] {
        let under_new_box = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind(input_kind),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
        ];
        let err = Live::load(&file_bytes)
            .expect("loads")
            .apply(&under_new_box)
            .expect_err("input under layout box refused");
        assert_eq!(err.command, 1, "{input_kind}");
        assert_eq!(
            err.problem,
            BatchProblem::ParentNotScriptedDrawable(ObjectRef::Id(1)),
            "{input_kind}"
        );
        assert_eq!(batch_problem_code(&err.problem), 87, "{input_kind}");
        assert_eq!(
            apply_refused_via_buffer(&file_bytes, under_new_box).problem_code(),
            87,
            "{input_kind}"
        );

        let under_existing_artboard = vec![Command::Create {
            id: 1,
            kind: kind(input_kind),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        }];
        let err = Live::load(&file_bytes)
            .expect("loads")
            .apply(&under_existing_artboard)
            .expect_err("input under existing artboard refused");
        assert_eq!(
            err.problem,
            BatchProblem::ParentNotScriptedDrawable(ObjectRef::Loaded(0)),
            "{input_kind}"
        );
        assert_eq!(batch_problem_code(&err.problem), 87, "{input_kind}");
    }

    // 4. Set of scriptAssetId on an existing command-created ScriptedDrawable ->
    // ResolvedOnlyAtAttach (20).
    let live = Live::load(&file_bytes).expect("loads");
    live.apply(&create_drawable_and_inputs_commands())
        .expect("create applies");
    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(3),
            property: key("ScriptedDrawable", "scriptAssetId"),
            value: CommandValue::Asset("badge".into()),
        }])
        .expect_err("rebinding scriptAssetId on existing drawable refused");
    assert_eq!(
        err.problem,
        BatchProblem::ResolvedOnlyAtAttach {
            kind: kind("ScriptedDrawable"),
            property: key("ScriptedDrawable", "scriptAssetId"),
        }
    );
    assert_eq!(batch_problem_code(&err.problem), 20);

    // 5. Still-refused scripted kinds and object-valued inputs -> RefusedKind (6).
    for still_refused in [
        "ScriptedLayout",
        "ScriptedTransition",
        "ScriptedPathEffect",
        "ScriptedInterpolator",
        "ScriptInputViewModelProperty",
    ] {
        let batch = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind(still_refused),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
        ];
        let err = Live::load(&file_bytes)
            .expect("loads")
            .apply(&batch)
            .expect_err("still-refused scripted kind must be refused");
        assert!(
            matches!(err.problem, BatchProblem::RefusedKind { kind: k, .. } if k == kind(still_refused)),
            "{still_refused}: {err:?}"
        );
        assert_eq!(batch_problem_code(&err.problem), 6, "{still_refused}");
    }
}

// ---- ScriptInputImage (60008) and ScriptInputVideo (60009) by command (UNIV-7604) ----

const SCRIPT_INPUT_IMAGE_KIND: u16 = 60008;
const SCRIPT_INPUT_VIDEO_KIND: u16 = 60009;
const SCRIPT_INPUT_IMAGE_ASSET_ID: u16 = 60048;
const SCRIPT_INPUT_VIDEO_ASSET_ID: u16 = 60049;

fn media_png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(24);
    bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes
}

/// Minimal file carrying two ImageAssets ("portrait", "banner"), two
/// VideoAssets ("reel", "trailer"), one ShaderAsset ("tint"), one ScriptAsset
/// ("badge"), and an empty 200x120 CSS artboard.
fn scripted_media_assets_file() -> Vec<u8> {
    let mut bytes = b"RIVE".to_vec();
    push_var_uint(&mut bytes, 7);
    push_var_uint(&mut bytes, 0);
    push_var_uint(&mut bytes, 991);
    push_var_uint(&mut bytes, 0);
    push_object(&mut bytes, "Backboard", |_| {});
    for (id, name, dims) in [(0u64, "portrait", (8, 6)), (1u64, "banner", (16, 10))] {
        push_object(&mut bytes, "ImageAsset", |bytes| {
            push_uint(bytes, "ImageAsset", "assetId", id);
            push_string(bytes, "ImageAsset", "name", name);
            push_f32(bytes, "ImageAsset", "width", dims.0 as f32);
            push_f32(bytes, "ImageAsset", "height", dims.1 as f32);
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(
                bytes,
                "FileAssetContents",
                "bytes",
                &media_png(dims.0, dims.1),
            );
        });
    }
    for (id, name, source_key) in [
        (2u64, "reel", "assets/reel.mp4"),
        (3u64, "trailer", "assets/trailer.mp4"),
    ] {
        push_object(&mut bytes, "VideoAsset", |bytes| {
            push_uint(bytes, "VideoAsset", "assetId", id);
            push_string(bytes, "VideoAsset", "name", name);
            push_f32(bytes, "VideoAsset", "width", 64.0);
            push_f32(bytes, "VideoAsset", "height", 36.0);
            push_string(bytes, "VideoAsset", "sourceKey", source_key);
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", b"ftyp");
        });
    }
    push_object(&mut bytes, "ShaderAsset", |bytes| {
        push_uint(bytes, "ShaderAsset", "assetId", 4);
        push_string(bytes, "ShaderAsset", "name", "tint");
    });
    push_object(&mut bytes, "FileAssetContents", |bytes| {
        push_blob(bytes, "FileAssetContents", "bytes", &[0]);
    });
    push_object(&mut bytes, "ScriptAsset", |bytes| {
        push_uint(bytes, "ScriptAsset", "assetId", 5);
        push_string(bytes, "ScriptAsset", "name", "badge");
    });
    push_object(&mut bytes, "FileAssetContents", |bytes| {
        push_blob(bytes, "FileAssetContents", "bytes", &[0]);
    });
    push_object(&mut bytes, "Artboard", |bytes| {
        push_string(bytes, "Artboard", "name", "stage");
        push_f32(bytes, "Artboard", "width", 200.0);
        push_f32(bytes, "Artboard", "height", 120.0);
        push_uint(bytes, "Artboard", "styleId", 1);
    });
    push_object(&mut bytes, "LayoutComponentStyle", |bytes| {
        push_uint(bytes, "LayoutComponentStyle", "parentId", 0);
    });
    push_object(&mut bytes, "LayoutCssStyle", |bytes| {
        push_uint(bytes, "LayoutCssStyle", "parentId", 0);
    });
    bytes
}

fn create_drawable_and_media_inputs_commands() -> Vec<Command> {
    vec![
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
            id: 3,
            kind: kind("ScriptedDrawable"),
            parent: Some(ObjectRef::Id(1)),
            after: Some(ObjectRef::Id(2)),
        },
        Command::Set {
            object: ObjectRef::Id(3),
            property: key("ScriptedDrawable", "scriptAssetId"),
            value: CommandValue::Asset("badge".into()),
        },
        Command::Create {
            id: 4,
            kind: SCRIPT_INPUT_IMAGE_KIND,
            parent: Some(ObjectRef::Id(3)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: key("Component", "name"),
            value: CommandValue::Text("art".into()),
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: SCRIPT_INPUT_IMAGE_ASSET_ID,
            value: CommandValue::Asset("portrait".into()),
        },
        Command::Create {
            id: 5,
            kind: SCRIPT_INPUT_VIDEO_KIND,
            parent: Some(ObjectRef::Id(3)),
            after: Some(ObjectRef::Id(4)),
        },
        Command::Set {
            object: ObjectRef::Id(5),
            property: key("Component", "name"),
            value: CommandValue::Text("clip".into()),
        },
        Command::Set {
            object: ObjectRef::Id(5),
            property: SCRIPT_INPUT_VIDEO_ASSET_ID,
            value: CommandValue::Asset("reel".into()),
        },
    ]
}

#[test]
fn script_input_image_and_video_create_set_without_rebuild_and_drop() {
    let bytes = scripted_media_assets_file();
    let live = Live::load(&bytes).expect("loads");
    let receipt = live
        .apply(&create_drawable_and_media_inputs_commands())
        .expect("create image and video inputs applies");
    assert!(receipt.rebuilt);
    assert_eq!(receipt.created, vec![1, 2, 3, 4, 5]);

    let drawable = live.instance.command_object(3).expect("drawable");
    let image_input = live.instance.command_object(4).expect("image input");
    let video_input = live.instance.command_object(5).expect("video input");
    let properties =
        crate::mechanical_port::source::scripted::scripted_object::ScriptedObject::custom_properties(
            &drawable,
        );
    assert_eq!(properties, vec![image_input.clone(), video_input.clone()]);

    // Mid-life Set of assetId on both image and video inputs is a Value set with no rebuild.
    let rebuilds_before = Artboard::rebuilds();
    let swapped = live
        .apply(&[
            Command::Set {
                object: ObjectRef::Id(4),
                property: SCRIPT_INPUT_IMAGE_ASSET_ID,
                value: CommandValue::Asset("banner".into()),
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: SCRIPT_INPUT_VIDEO_ASSET_ID,
                value: CommandValue::Asset("trailer".into()),
            },
        ])
        .expect("mid-life asset Sets apply without rebuild");
    assert!(!swapped.rebuilt);
    assert_eq!(swapped.written, 2);
    assert_eq!(Artboard::rebuilds(), rebuilds_before);

    // Drop releases both inputs cleanly.
    let dropped = live
        .apply(&[Command::Drop {
            element: ObjectRef::Id(1),
            exit: None,
        }])
        .expect("drop applies");
    assert!(dropped.rebuilt);
    assert!(!image_input.is_alive());
    assert!(!video_input.is_alive());
}

#[test]
fn script_input_image_and_video_refusals_report_expected_codes() {
    let file_bytes = scripted_media_assets_file();

    // 1. Image input naming a non-ImageAsset (VideoAsset, ScriptAsset, ShaderAsset) -> code 89.
    for wrong_name in ["reel", "badge", "tint"] {
        let batch = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind("ScriptedDrawable"),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(2),
                property: key("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("badge".into()),
            },
            Command::Create {
                id: 3,
                kind: SCRIPT_INPUT_IMAGE_KIND,
                parent: Some(ObjectRef::Id(2)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(3),
                property: SCRIPT_INPUT_IMAGE_ASSET_ID,
                value: CommandValue::Asset(wrong_name.into()),
            },
        ];
        let err = Live::load(&file_bytes)
            .expect("loads")
            .apply(&batch)
            .expect_err("non-image asset refused for ScriptInputImage");
        assert_eq!(err.command, 4, "{wrong_name}");
        assert_eq!(
            err.problem,
            BatchProblem::AssetNotImage {
                property: SCRIPT_INPUT_IMAGE_ASSET_ID,
                name: wrong_name.into(),
            },
            "{wrong_name}"
        );
        assert_eq!(
            batch_problem_code(&err.problem),
            89,
            "{wrong_name}: {:?}",
            err.problem
        );
        assert_eq!(
            apply_refused_via_buffer(&file_bytes, batch).problem_code(),
            89,
            "{wrong_name}"
        );
    }

    // 2. Video input naming a non-VideoAsset (ImageAsset, ScriptAsset, ShaderAsset) -> code 90.
    for wrong_name in ["portrait", "badge", "tint"] {
        let batch = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind("ScriptedDrawable"),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(2),
                property: key("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("badge".into()),
            },
            Command::Create {
                id: 3,
                kind: SCRIPT_INPUT_VIDEO_KIND,
                parent: Some(ObjectRef::Id(2)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(3),
                property: SCRIPT_INPUT_VIDEO_ASSET_ID,
                value: CommandValue::Asset(wrong_name.into()),
            },
        ];
        let err = Live::load(&file_bytes)
            .expect("loads")
            .apply(&batch)
            .expect_err("non-video asset refused for ScriptInputVideo");
        assert_eq!(err.command, 4, "{wrong_name}");
        assert_eq!(
            err.problem,
            BatchProblem::AssetNotVideo {
                property: SCRIPT_INPUT_VIDEO_ASSET_ID,
                name: wrong_name.into(),
            },
            "{wrong_name}"
        );
        assert_eq!(
            batch_problem_code(&err.problem),
            90,
            "{wrong_name}: {:?}",
            err.problem
        );
        assert_eq!(
            apply_refused_via_buffer(&file_bytes, batch).problem_code(),
            90,
            "{wrong_name}"
        );
    }

    // 3. Asset name not in the file keeps UnknownAsset (43) for both inputs.
    for (input_kind, prop_key) in [
        (SCRIPT_INPUT_IMAGE_KIND, SCRIPT_INPUT_IMAGE_ASSET_ID),
        (SCRIPT_INPUT_VIDEO_KIND, SCRIPT_INPUT_VIDEO_ASSET_ID),
    ] {
        let batch = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: kind("ScriptedDrawable"),
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(2),
                property: key("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("badge".into()),
            },
            Command::Create {
                id: 3,
                kind: input_kind,
                parent: Some(ObjectRef::Id(2)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(3),
                property: prop_key,
                value: CommandValue::Asset("does_not_exist".into()),
            },
        ];
        let err = Live::load(&file_bytes)
            .expect("loads")
            .apply(&batch)
            .expect_err("unknown asset name refused");
        assert_eq!(
            err.problem,
            BatchProblem::UnknownAsset {
                property: prop_key,
                name: "does_not_exist".into(),
            }
        );
        assert_eq!(batch_problem_code(&err.problem), 43);
        assert_eq!(
            apply_refused_via_buffer(&file_bytes, batch).problem_code(),
            43
        );
    }

    // 4. Mid-life Set refusals on existing inputs: wrong kind (89/90) and unknown (43).
    let live = Live::load(&file_bytes).expect("loads");
    live.apply(&create_drawable_and_media_inputs_commands())
        .expect("create applies");
    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: SCRIPT_INPUT_IMAGE_ASSET_ID,
            value: CommandValue::Asset("reel".into()),
        }])
        .expect_err("mid-life Set of video asset on image input refused");
    assert_eq!(
        err.problem,
        BatchProblem::AssetNotImage {
            property: SCRIPT_INPUT_IMAGE_ASSET_ID,
            name: "reel".into(),
        }
    );
    assert_eq!(batch_problem_code(&err.problem), 89);

    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(5),
            property: SCRIPT_INPUT_VIDEO_ASSET_ID,
            value: CommandValue::Asset("portrait".into()),
        }])
        .expect_err("mid-life Set of image asset on video input refused");
    assert_eq!(
        err.problem,
        BatchProblem::AssetNotVideo {
            property: SCRIPT_INPUT_VIDEO_ASSET_ID,
            name: "portrait".into(),
        }
    );
    assert_eq!(batch_problem_code(&err.problem), 90);

    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: SCRIPT_INPUT_IMAGE_ASSET_ID,
            value: CommandValue::Asset("missing".into()),
        }])
        .expect_err("mid-life Set of unknown asset refused");
    assert_eq!(batch_problem_code(&err.problem), 43);

    // 5. Creating either media input under a non-ScriptedDrawable parent -> code 87.
    for input_kind in [SCRIPT_INPUT_IMAGE_KIND, SCRIPT_INPUT_VIDEO_KIND] {
        let under_box = vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: input_kind,
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
        ];
        let err = Live::load(&file_bytes)
            .expect("loads")
            .apply(&under_box)
            .expect_err("media input under layout box refused");
        assert_eq!(
            err.problem,
            BatchProblem::ParentNotScriptedDrawable(ObjectRef::Id(1))
        );
        assert_eq!(batch_problem_code(&err.problem), 87);
    }
}

// ---- ScriptInputArtboard (621) by command ----

/// Minimal file carrying one ScriptAsset ("badge") and multiple Artboards:
/// "stage" (index 0, 200x120), "card_a" (index 1, 40x30), "card_b" (index 2,
/// 80x50), plus optional duplicate "dup" artboards when `include_duplicate` is
/// true.
fn scripted_artboard_input_file(include_duplicate: bool) -> Vec<u8> {
    let mut bytes = b"RIVE".to_vec();
    push_var_uint(&mut bytes, 7);
    push_var_uint(&mut bytes, 0);
    push_var_uint(&mut bytes, 991);
    push_var_uint(&mut bytes, 0);
    push_object(&mut bytes, "Backboard", |_| {});
    push_object(&mut bytes, "ScriptAsset", |bytes| {
        push_uint(bytes, "ScriptAsset", "assetId", 0);
        push_string(bytes, "ScriptAsset", "name", "badge");
    });
    push_object(&mut bytes, "FileAssetContents", |bytes| {
        push_blob(bytes, "FileAssetContents", "bytes", &[0]);
    });
    // Index 0: stage
    push_object(&mut bytes, "Artboard", |bytes| {
        push_string(bytes, "Artboard", "name", "stage");
        push_f32(bytes, "Artboard", "width", 200.0);
        push_f32(bytes, "Artboard", "height", 120.0);
        push_uint(bytes, "Artboard", "styleId", 1);
    });
    push_object(&mut bytes, "LayoutComponentStyle", |bytes| {
        push_uint(bytes, "LayoutComponentStyle", "parentId", 0);
    });
    push_object(&mut bytes, "LayoutCssStyle", |bytes| {
        push_uint(bytes, "LayoutCssStyle", "parentId", 0);
    });
    // Index 1: card_a
    push_object(&mut bytes, "Artboard", |bytes| {
        push_string(bytes, "Artboard", "name", "card_a");
        push_f32(bytes, "Artboard", "width", 40.0);
        push_f32(bytes, "Artboard", "height", 30.0);
    });
    // Index 2: card_b
    push_object(&mut bytes, "Artboard", |bytes| {
        push_string(bytes, "Artboard", "name", "card_b");
        push_f32(bytes, "Artboard", "width", 80.0);
        push_f32(bytes, "Artboard", "height", 50.0);
    });
    if include_duplicate {
        for _ in 0..2 {
            push_object(&mut bytes, "Artboard", |bytes| {
                push_string(bytes, "Artboard", "name", "dup");
                push_f32(bytes, "Artboard", "width", 20.0);
                push_f32(bytes, "Artboard", "height", 20.0);
            });
        }
    }
    bytes
}

#[test]
fn script_input_artboard_commands_bind_rebind_clear_and_refuse() {
    use crate::mechanical_port::source::{
        artboard_referencer::ArtboardReferencerBehavior, script_input_artboard::ScriptInputArtboard,
    };

    let artboard_kind = kind("ScriptInputArtboard");
    let artboard_id_prop = key("ScriptInputArtboard", "artboardId");
    let file_bytes = scripted_artboard_input_file(true);
    let live = Live::load(&file_bytes).expect("loads");

    // 1. Create ScriptedDrawable + bound ScriptInputArtboard ("card_a" -> index 1).
    let build = vec![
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
            id: 3,
            kind: kind("ScriptedDrawable"),
            parent: Some(ObjectRef::Id(1)),
            after: Some(ObjectRef::Id(2)),
        },
        Command::Set {
            object: ObjectRef::Id(3),
            property: key("ScriptedDrawable", "scriptAssetId"),
            value: CommandValue::Asset("badge".into()),
        },
        Command::Create {
            id: 4,
            kind: artboard_kind,
            parent: Some(ObjectRef::Id(3)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: key("ScriptInputArtboard", "name"),
            value: CommandValue::Text("card".into()),
        },
        Command::Set {
            object: ObjectRef::Id(4),
            property: artboard_id_prop,
            value: CommandValue::Asset("card_a".into()),
        },
    ];
    let receipt = live.apply(&build).expect("create applies");
    assert!(receipt.rebuilt);
    let input_handle = live.object(4);
    let read_state = |handle: &CoreHandle| {
        handle
            .with_downcast::<ScriptInputArtboard, _>(|input| {
                let referenced_name =
                    input
                        .artboard_referencer()
                        .referenced_artboard()
                        .and_then(|board| {
                            board.with_downcast::<Artboard, _>(|board| board.base.name().to_owned())
                        });
                (input.base.artboard_id(), referenced_name)
            })
            .expect("live ScriptInputArtboard")
    };
    assert_eq!(read_state(&input_handle), (1, Some("card_a".to_owned())));

    // 2. Live Set rebind "card_a" -> "card_b" (index 2): SetClass::Value, no rebuild.
    let rebind = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: artboard_id_prop,
            value: CommandValue::Asset("card_b".into()),
        }])
        .expect("rebind applies");
    assert!(
        !rebind.rebuilt,
        "ScriptInputArtboard.artboardId is SetClass::Value"
    );
    assert_eq!(rebind.written, 1);
    assert_eq!(read_state(&input_handle), (2, Some("card_b".to_owned())));

    // 3. Live Set clear via Asset(""): sets artboardId = u32::MAX and clears reference, no rebuild.
    let clear = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: artboard_id_prop,
            value: CommandValue::Asset(String::new()),
        }])
        .expect("clear applies");
    assert!(!clear.rebuilt);
    assert_eq!(clear.written, 1);
    assert_eq!(read_state(&input_handle), (u32::MAX, None));

    // 4. Live Set re-bind from cleared -> "card_a": no rebuild.
    let rebind_back = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: artboard_id_prop,
            value: CommandValue::Asset("card_a".into()),
        }])
        .expect("rebind from clear applies");
    assert!(!rebind_back.rebuilt);
    assert_eq!(rebind_back.written, 1);
    assert_eq!(read_state(&input_handle), (1, Some("card_a".to_owned())));

    // 5. Create unbound ScriptInputArtboard (both omitted and cleared in same batch).
    let unbound = vec![
        Command::Create {
            id: 5,
            kind: artboard_kind,
            parent: Some(ObjectRef::Id(3)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(5),
            property: key("ScriptInputArtboard", "name"),
            value: CommandValue::Text("slot_a".into()),
        },
        Command::Create {
            id: 6,
            kind: artboard_kind,
            parent: Some(ObjectRef::Id(3)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(6),
            property: key("ScriptInputArtboard", "name"),
            value: CommandValue::Text("slot_b".into()),
        },
        Command::Set {
            object: ObjectRef::Id(6),
            property: artboard_id_prop,
            value: CommandValue::Asset("card_a".into()),
        },
        Command::Set {
            object: ObjectRef::Id(6),
            property: artboard_id_prop,
            value: CommandValue::Asset(String::new()),
        },
    ];
    live.apply(&unbound).expect("unbound creates apply");
    assert_eq!(read_state(&live.object(5)), (u32::MAX, None));
    assert_eq!(read_state(&live.object(6)), (u32::MAX, None));

    // 6. Refusals: unknown artboard (43), ambiguous artboard (44), numeric id (NamesAnAsset),
    // and non-ScriptedDrawable parent (87).
    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: artboard_id_prop,
            value: CommandValue::Asset("missing_board".into()),
        }])
        .expect_err("unknown artboard refused");
    assert_eq!(
        err.problem,
        BatchProblem::UnknownAsset {
            property: artboard_id_prop,
            name: "missing_board".into(),
        }
    );
    assert_eq!(batch_problem_code(&err.problem), 43);

    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: artboard_id_prop,
            value: CommandValue::Asset("dup".into()),
        }])
        .expect_err("ambiguous artboard refused");
    assert_eq!(
        err.problem,
        BatchProblem::AmbiguousAsset {
            property: artboard_id_prop,
            name: "dup".into(),
        }
    );
    assert_eq!(batch_problem_code(&err.problem), 44);

    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(4),
            property: artboard_id_prop,
            value: CommandValue::Unsigned(1),
        }])
        .expect_err("numeric artboardId refused");
    assert_eq!(
        err.problem,
        BatchProblem::NamesAnAsset {
            property: artboard_id_prop,
        }
    );

    let err = live
        .apply(&[Command::Create {
            id: 7,
            kind: artboard_kind,
            parent: Some(ObjectRef::Id(1)),
            after: None,
        }])
        .expect_err("ScriptInputArtboard under LayoutComponent refused");
    assert_eq!(
        err.problem,
        BatchProblem::ParentNotScriptedDrawable(ObjectRef::Id(1))
    );
    assert_eq!(batch_problem_code(&err.problem), 87);
}
