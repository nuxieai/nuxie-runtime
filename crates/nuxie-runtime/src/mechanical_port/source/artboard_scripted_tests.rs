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
        "ScriptInputArtboard",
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
