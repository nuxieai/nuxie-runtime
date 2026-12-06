//! Our layer (UNIV-7709): a state machine instance bound to an instance
//! follows a batch, and keeps a scripted drawable's hit only while the
//! script listens to what it did when the hit was made. A machine bound
//! before the batch equals one bound right after it. The batch takes the one
//! route into a live instance from outside the crate: a driver round of a
//! page player (`SceneWriter::apply_commands`).
use std::cell::RefCell;

use nuxie_render_api::{PersistentFactory, RecordingFactory};
use nuxie_runtime::page_player::{
    DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject, SceneWriter, Step,
};
use nuxie_runtime::{
    ArtboardInstance, File, RuntimeFactoryHandle, RuntimeFileHandle,
    RuntimeStateMachineInstanceHandle,
    source::{
        artboard::{Command, CommandValue, ObjectRef, RuntimeArtboardInstanceHandle},
        core::CoreHandle,
        drawable::RuntimeDrawableOccurrence,
        generated::{
            layout::layout_component_style_base::LayoutComponentStyleBase,
            layout_component_base::LayoutComponentBase,
        },
        lua::scripting_vm::RuntimeScriptingVmHandle,
        math::vec2d::Vec2D,
    },
};
use nuxie_scripting::vm::{ScriptExecutionLimits, ScriptVm};

/// The pinned `legacy_script_hit_test.riv`, with a scripting VM: its
/// artboard "PointerHandler" holds a scripted drawable whose script
/// handles pointers.
fn load() -> (RuntimeFileHandle, PersistentFactory<RecordingFactory>) {
    let root = std::env::var_os("RIVE_RUNTIME_DIR")
        .expect("RIVE_RUNTIME_DIR must name the pinned upstream checkout");
    let bytes = std::fs::read(
        std::path::PathBuf::from(root).join("tests/unit_tests/assets/legacy_script_hit_test.riv"),
    )
    .expect("pinned legacy_script_hit_test.riv");
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let vm = RuntimeScriptingVmHandle::new(Box::new(
        ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
    ));
    let file = File::import(
        &bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        Some(vm),
    )
    .expect("legacy_script_hit_test imports");
    (file, factory)
}

/// A fresh instance of the artboard "PointerHandler".
fn pointer_handler(file: &RuntimeFileHandle) -> ArtboardInstance {
    let count = file.with_file(|file| file.artboard_count());
    (0..count)
        .map(|index| ArtboardInstance::from_native(file.clone(), index).expect("an artboard"))
        .find(|board| board.name() == "PointerHandler")
        .expect("the artboard")
}

/// The scripted drawable's table slot and handle.
fn scripted_drawable(artboard: &RuntimeArtboardInstanceHandle) -> (u32, CoreHandle) {
    artboard.with_artboard(|artboard| {
        artboard
            .objects()
            .iter()
            .enumerate()
            .find_map(|(index, object)| {
                let object = object.as_ref()?;
                object
                    .with(|object| object.as_scripted_drawable().is_some())?
                    .then(|| (index as u32, object.clone()))
            })
            .expect("a scripted drawable")
    })
}

/// The script stops listening to pointers, as when it is initialized
/// again without its pointer methods; what else it implements stays.
fn stop_listening(drawable: &CoreHandle) {
    drawable
        .with_mut(|object| {
            let scripted = object.as_scripted_object_mut().expect("a scripted object");
            let methods = scripted.implemented_methods() & !scripted.pointer_methods();
            scripted.set_implemented_methods(methods);
        })
        .expect("a live drawable");
}

/// The machine's hits in order, each as whether it is the scripted
/// drawable's, and what a few points hit.
fn view(
    machine: &RuntimeStateMachineInstanceHandle,
    drawable: &CoreHandle,
) -> (Vec<bool>, Vec<bool>) {
    machine.with_instance(|machine| {
        let hits = (0..machine.hit_components_count())
            .map(|index| {
                matches!(
                    machine.hit_component(index).expect("a hit").component(),
                    RuntimeDrawableOccurrence::Authored(component) if component == *drawable
                )
            })
            .collect();
        let points = [20.0, 200.0, 380.0]
            .into_iter()
            .flat_map(|y| [20.0, 200.0, 380.0].map(|x| Vec2D::new(x, y)))
            .map(|point| machine.hit_test(point))
            .collect();
        (hits, points)
    })
}

/// A driver that runs one write in the first round it sees.
struct Once<W>(RefCell<Option<W>>);

impl<W: FnOnce(&mut SceneWriter<'_>)> HostDriver for Once<W> {
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0
            && let Some(write) = self.0.borrow_mut().take()
        {
            write(scene);
        }
        Ok(())
    }
}

/// An instance played by a page player, on its machine or with none.
struct Page {
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
}

impl Page {
    fn open(board: ArtboardInstance, playback: Playback) -> Self {
        let mut page = Self {
            board,
            playback,
            player: PagePlayer::default(),
        };
        page.step();
        page
    }

    fn step(&mut self) {
        self.player
            .step(
                &mut self.board,
                &mut self.playback,
                Step::default(),
                &[],
                None,
            )
            .expect("the step");
    }

    /// Apply `commands` to the page's own artboard in the next step's first
    /// driver round.
    fn apply(&mut self, commands: Vec<Command>) {
        let write = move |scene: &mut SceneWriter<'_>| {
            let receipt = scene
                .apply_commands(&SceneObject::root(0), &commands)
                .expect("the batch applies");
            assert!(receipt.rebuilt, "the batch rebuilds");
        };
        self.player
            .set_driver(Some(Box::new(Once(RefCell::new(Some(write))))))
            .expect("no step is running");
        self.step();
        self.player.set_driver(None).expect("no step is running");
    }
}

/// A scripted drawable whose script stopped listening to pointers before a
/// batch: the page's bound machine drops its hit, as a machine bound after
/// the batch has none.
#[test]
fn a_scripted_drawable_that_stopped_listening_loses_its_hit_at_a_batch() {
    let (file, _factory) = load();
    // A rebuilding batch (a new box under the artboard): `SetClass::Value`
    // sets do not rebuild, and no command can edit a script's methods.
    let batch = || {
        vec![
            Command::Create {
                id: 1,
                kind: LayoutComponentBase::TYPE_KEY,
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 2,
                kind: LayoutComponentStyleBase::TYPE_KEY,
                parent: Some(ObjectRef::Id(1)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(1),
                property: LayoutComponentBase::STYLE_ID_PROPERTY_KEY,
                value: CommandValue::Id(ObjectRef::Id(2)),
            },
        ]
    };

    let mut early = pointer_handler(&file);
    let (slot, drawable) = scripted_drawable(&early.native_handle());
    let machine = early.state_machine_instance(0).expect("a machine");
    let bound = machine.native_handle();
    let mut page = Page::open(early, Playback::StateMachine(Box::new(machine)));
    assert!(
        view(&bound, &drawable).0.contains(&true),
        "the script listens, so the drawable has a hit"
    );
    stop_listening(&drawable);
    page.apply(batch());

    let late = pointer_handler(&file);
    let late_root = late.native_handle();
    let (late_slot, late_drawable) = scripted_drawable(&late_root);
    assert_eq!(late_slot, slot);
    let mut static_page = Page::open(late, Playback::StaticArtboard);
    stop_listening(&late_drawable);
    static_page.apply(batch());
    let fresh = late_root
        .state_machine_instance_handle(0)
        .expect("a machine");
    fresh.advance_and_apply(0.0);

    let expected = view(&fresh, &late_drawable);
    assert!(
        !expected.0.contains(&true),
        "a fresh machine has no hit for it"
    );
    assert_eq!(view(&bound, &drawable), expected);
}

// ---- Scripted drawables and value inputs by command (UNIV-7604) ----

mod scripted_by_command {
    use super::*;
    use nuxie_runtime::page_player::CommandRefusal;
    use nuxie_runtime::page_player::command_buffer::{
        batch_problem_code, decode_commands, encode_commands,
    };
    use nuxie_runtime::source::artboard::{Artboard, BatchApplied, BatchProblem};
    use nuxie_schema::definition_by_name;

    const CANVAS_2D_SCRIPT: &str = r#"
return function(_context)
    return {
        radius = 4,
        fillColor = 0xff000000,
        active = false,
        tag = "none",
        initRadius = 0,
        initColor = 0,
        updateCount = 0,
        triggerCount = 0,
        init = function(self)
            self.initRadius = self.radius
            self.initColor = self.fillColor
            return true
        end,
        update = function(self)
            self.updateCount = self.updateCount + 1
        end,
        ping = function(self)
            self.triggerCount = self.triggerCount + 1
        end,
        draw = function(self, renderer)
            local main = Path.new()
            local w = self.radius
            local h = self.initRadius
            if self.active then
                w = w + 10
            end
            if self.tag == "wide" then
                h = h + 7
            end
            main:moveTo(Vector.xy(0, 0))
            main:lineTo(Vector.xy(w, 0))
            main:lineTo(Vector.xy(w, h))
            main:lineTo(Vector.xy(0, h))
            main:close()
            local paint = Paint.with({
                style = "fill",
                color = self.fillColor,
            })
            renderer:drawPath(main, paint)

            local marker = Path.new()
            local mw = 10 + self.updateCount * 5 + self.triggerCount * 20
            marker:moveTo(Vector.xy(2, 2))
            marker:lineTo(Vector.xy(2 + mw, 2))
            marker:lineTo(Vector.xy(2 + mw, 12))
            marker:close()
            local markerPaint = Paint.with({
                style = "fill",
                color = self.initColor,
            })
            renderer:drawPath(marker, markerPaint)
        end,
    }
end
"#;

    fn kind(type_name: &str) -> u16 {
        definition_by_name(type_name)
            .unwrap_or_else(|| panic!("schema kind {type_name}"))
            .type_key
            .int
    }

    fn key(type_name: &str, property_name: &str) -> u16 {
        let definition =
            definition_by_name(type_name).unwrap_or_else(|| panic!("schema kind {type_name}"));
        definition
            .properties
            .iter()
            .chain(definition.ancestors.iter().flat_map(|ancestor| {
                definition_by_name(ancestor)
                    .expect("ancestor exists")
                    .properties
                    .iter()
            }))
            .find(|property| property.name == property_name)
            .unwrap_or_else(|| panic!("property {type_name}.{property_name}"))
            .key
            .int
    }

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

    fn push_color(bytes: &mut Vec<u8>, type_name: &str, name: &str, value: u32) {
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

    fn put_u16(bytes: &mut Vec<u8>, value: u16) {
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut Vec<u8>, value: u32) {
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn put_string(bytes: &mut Vec<u8>, value: &str) {
        put_u16(bytes, value.len() as u16);
        bytes.extend_from_slice(value.as_bytes());
    }

    fn minimal_shader_payload(marker: &str) -> Vec<u8> {
        let wgsl = format!(
            "// {marker}\n@vertex fn vs() -> @builtin(position) vec4<f32> {{ return vec4<f32>(0.0, 0.0, 0.0, 1.0); }}\n\
             @fragment fn fs() -> @location(0) vec4<f32> {{ return vec4<f32>(1.0, 0.0, 0.0, 1.0); }}\n"
        );
        const EMPTY_BINDING_MAP: &[u8] = &[3, 2, 14, 0, 0, 0, 0, 0, 9, 0, 0, 0];
        let entries = [(0u8, "vs", "vs"), (1u8, "fs", "fs")];
        let mut source = vec![entries.len() as u8];
        for (stage, logical, physical) in entries {
            source.push(stage);
            put_string(&mut source, logical);
            put_string(&mut source, physical);
        }
        put_u32(&mut source, wgsl.len() as u32);
        source.extend_from_slice(wgsl.as_bytes());

        let mut payload = vec![0];
        put_u32(&mut payload, 0x5253_5442);
        put_u16(&mut payload, 4);
        payload.extend_from_slice(&[2, 0]);
        payload.push(0);
        put_u32(&mut payload, 0);
        put_u32(&mut payload, source.len() as u32);
        payload.push(16);
        put_u32(&mut payload, source.len() as u32);
        put_u32(&mut payload, EMPTY_BINDING_MAP.len() as u32);
        payload.extend(source);
        payload.extend_from_slice(EMPTY_BINDING_MAP);
        payload
    }

    fn compile_script_payload(source: &str) -> Vec<u8> {
        let bytecode = nuxie_scripting::luau::compile(source.as_bytes()).expect("script compiles");
        let mut payload = Vec::with_capacity(bytecode.len() + 1);
        payload.push(0);
        payload.extend_from_slice(&bytecode);
        payload
    }

    fn scripted_file(with_imported_scene: bool) -> Vec<u8> {
        let script_payload = compile_script_payload(CANVAS_2D_SCRIPT);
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
            push_blob(
                bytes,
                "FileAssetContents",
                "bytes",
                &minimal_shader_payload("tint-shader"),
            );
        });
        push_object(&mut bytes, "ShaderAsset", |bytes| {
            push_uint(bytes, "ShaderAsset", "assetId", 1);
            push_string(bytes, "ShaderAsset", "name", "glow");
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(
                bytes,
                "FileAssetContents",
                "bytes",
                &minimal_shader_payload("glow-shader"),
            );
        });
        push_object(&mut bytes, "ScriptAsset", |bytes| {
            push_uint(bytes, "ScriptAsset", "assetId", 2);
            push_string(bytes, "ScriptAsset", "name", "badge");
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", &script_payload);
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
        if with_imported_scene {
            push_object(&mut bytes, "LayoutComponent", |bytes| {
                push_string(bytes, "LayoutComponent", "name", "canvas-box");
                push_uint(bytes, "LayoutComponent", "parentId", 0);
                push_uint(bytes, "LayoutComponent", "styleId", 4);
            });
            push_object(&mut bytes, "LayoutComponentStyle", |bytes| {
                push_uint(bytes, "LayoutComponentStyle", "parentId", 3);
            });
            push_object(&mut bytes, "LayoutCssStyle", |bytes| {
                push_uint(bytes, "LayoutCssStyle", "parentId", 3);
                push_uint(bytes, "LayoutCssStyle", "widthKind", 1);
                push_f32(bytes, "LayoutCssStyle", "width", 100.0);
                push_uint(bytes, "LayoutCssStyle", "heightKind", 1);
                push_f32(bytes, "LayoutCssStyle", "height", 60.0);
            });
            push_object(&mut bytes, "ScriptedDrawable", |bytes| {
                push_string(bytes, "ScriptedDrawable", "name", "canvas");
                push_uint(bytes, "ScriptedDrawable", "parentId", 3);
                push_uint(bytes, "ScriptedDrawable", "scriptAssetId", 2);
            });
            push_object(&mut bytes, "ScriptInputNumber", |bytes| {
                push_uint(bytes, "ScriptInputNumber", "parentId", 6);
                push_string(bytes, "ScriptInputNumber", "name", "radius");
                push_f32(bytes, "ScriptInputNumber", "propertyValue", 18.0);
            });
            push_object(&mut bytes, "ScriptInputColor", |bytes| {
                push_uint(bytes, "ScriptInputColor", "parentId", 6);
                push_string(bytes, "ScriptInputColor", "name", "fillColor");
                push_color(bytes, "ScriptInputColor", "propertyValue", 0xff22_88cc);
            });
        }
        bytes
    }

    struct ScriptedPage {
        factory: PersistentFactory<RecordingFactory>,
        _file: RuntimeFileHandle,
        vm: RuntimeScriptingVmHandle,
        board: ArtboardInstance,
        playback: Playback,
        player: PagePlayer,
    }

    impl ScriptedPage {
        fn open(bytes: &[u8]) -> Self {
            let mut factory = PersistentFactory::new(RecordingFactory::new());
            let vm = RuntimeScriptingVmHandle::new(Box::new(
                ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).expect("vm"),
            ));
            let file = File::import(
                bytes,
                RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
                None,
                None,
                Some(vm.clone()),
            )
            .expect("scripted file imports");
            let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard");
            Self {
                factory,
                _file: file,
                vm,
                board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            }
        }

        fn apply(&mut self, commands: Vec<Command>) -> Result<BatchApplied, CommandRefusal> {
            let encoded = encode_commands(&commands).expect("encodes");
            let decoded = decode_commands(&encoded).expect("decodes");
            assert_eq!(decoded, commands);
            let out = std::rc::Rc::new(RefCell::new(None));
            struct ApplyBuf {
                buf: RefCell<Option<Vec<u8>>>,
                out: std::rc::Rc<RefCell<Option<Result<BatchApplied, CommandRefusal>>>>,
            }
            impl HostDriver for ApplyBuf {
                fn drive(
                    &mut self,
                    round: DriverRound<'_>,
                    scene: &mut SceneWriter<'_>,
                ) -> Result<(), DriverFault> {
                    if round.index == 0
                        && let Some(buf) = self.buf.borrow_mut().take()
                    {
                        *self.out.borrow_mut() =
                            Some(scene.apply_command_buffer(&SceneObject::root(0), &buf));
                    }
                    Ok(())
                }
            }
            self.player
                .set_driver(Some(Box::new(ApplyBuf {
                    buf: RefCell::new(Some(encoded)),
                    out: out.clone(),
                })))
                .expect("driver");
            self.player
                .step(
                    &mut self.board,
                    &mut self.playback,
                    Step::default(),
                    &[],
                    None,
                )
                .expect("step");
            self.player.set_driver(None).expect("clear driver");
            out.borrow_mut().take().expect("round ran")
        }

        fn draw_stream(&mut self) -> String {
            self.board.native_handle().advance_default(0.0);
            self.factory.borrow_mut().clear();
            let mut renderer = self.factory.borrow().make_renderer();
            self.board.native_handle().draw(&mut renderer);
            self.factory
                .borrow()
                .canonical_recording()
                .stream()
                .to_owned()
        }
    }

    fn create_canvas_commands() -> Vec<Command> {
        vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(1),
                property: key("LayoutComponent", "name"),
                value: CommandValue::Text("canvas-box".into()),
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
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(1)),
                after: Some(ObjectRef::Id(2)),
            },
            Command::Set {
                object: ObjectRef::Id(3),
                property: key("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(3),
                property: key("LayoutCssStyle", "width"),
                value: CommandValue::Number(100.0),
            },
            Command::Set {
                object: ObjectRef::Id(3),
                property: key("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(3),
                property: key("LayoutCssStyle", "height"),
                value: CommandValue::Number(60.0),
            },
            Command::Create {
                id: 4,
                kind: kind("ScriptedDrawable"),
                parent: Some(ObjectRef::Id(1)),
                after: Some(ObjectRef::Id(3)),
            },
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptedDrawable", "name"),
                value: CommandValue::Text("canvas".into()),
            },
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("badge".into()),
            },
            Command::Create {
                id: 5,
                kind: kind("ScriptInputNumber"),
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputNumber", "name"),
                value: CommandValue::Text("radius".into()),
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(18.0),
            },
            Command::Create {
                id: 6,
                kind: kind("ScriptInputColor"),
                parent: Some(ObjectRef::Id(4)),
                after: Some(ObjectRef::Id(5)),
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("ScriptInputColor", "name"),
                value: CommandValue::Text("fillColor".into()),
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("ScriptInputColor", "propertyValue"),
                value: CommandValue::Color(0xff22_88cc),
            },
        ]
    }

    /// Test 1: command-built ScriptedDrawable with number and color inputs
    /// draws the exact same record stream as the same scene imported from a
    /// file, proving `init` sees inputs set in the batch that created them.
    #[test]
    fn command_built_scripted_drawable_matches_imported_record_stream() {
        let mut imported = ScriptedPage::open(&scripted_file(true));
        let imported_stream = imported.draw_stream();
        assert!(
            imported_stream.contains("drawPath"),
            "imported 2D script draws paths: {imported_stream}"
        );
        assert!(
            imported_stream.contains("ff2288cc"),
            "imported 2D script uses hydrated color input: {imported_stream}"
        );

        let mut by_command = ScriptedPage::open(&scripted_file(false));
        let receipt = by_command
            .apply(create_canvas_commands())
            .expect("scripted drawable and inputs create");
        assert!(receipt.rebuilt);
        assert_eq!(receipt.created, vec![1, 2, 3, 4, 5, 6]);

        let command_stream = by_command.draw_stream();
        assert_eq!(
            command_stream, imported_stream,
            "command-built scripted drawable must match imported draw record stream"
        );
    }

    /// Test 2: a mid-life Set of a number input reaches self[name], runs
    /// update, and changes the next draw without a rebuild; later-batch inputs
    /// and mid-life bool/string/color Sets also reach the script with no rebuild.
    #[test]
    fn mid_life_number_input_set_updates_and_redraws_without_rebuild() {
        let mut page = ScriptedPage::open(&scripted_file(false));
        page.apply(create_canvas_commands())
            .expect("create applies");
        let before = page.draw_stream();

        let rebuilds_before = Artboard::rebuilds();
        let receipt = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(36.0),
            }])
            .expect("number Set applies");
        assert!(!receipt.rebuilt, "input value Set must not rebuild");
        assert_eq!(receipt.written, 1);
        assert_eq!(
            Artboard::rebuilds(),
            rebuilds_before,
            "rebuild count must not advance for input value Set"
        );

        let after_number = page.draw_stream();
        assert_ne!(after_number, before);
        assert!(
            after_number.contains("(36,0)"),
            "new radius 36 must appear in drawn path: {after_number}"
        );
        // updateCount incremented from 1 to 2 -> marker width 20 -> x = 22.
        assert!(
            after_number.contains("(22,2)"),
            "update(self) must run after input Set: {after_number}"
        );

        // Create boolean and string inputs in a later batch under the existing
        // ScriptedDrawable (id 4).
        let later = page
            .apply(vec![
                Command::Create {
                    id: 10,
                    kind: kind("ScriptInputBoolean"),
                    parent: Some(ObjectRef::Id(4)),
                    after: Some(ObjectRef::Id(6)),
                },
                Command::Set {
                    object: ObjectRef::Id(10),
                    property: key("ScriptInputBoolean", "name"),
                    value: CommandValue::Text("active".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(10),
                    property: key("ScriptInputBoolean", "propertyValue"),
                    value: CommandValue::Bool(true),
                },
                Command::Create {
                    id: 11,
                    kind: kind("ScriptInputString"),
                    parent: Some(ObjectRef::Id(4)),
                    after: Some(ObjectRef::Id(10)),
                },
                Command::Set {
                    object: ObjectRef::Id(11),
                    property: key("ScriptInputString", "name"),
                    value: CommandValue::Text("tag".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(11),
                    property: key("ScriptInputString", "propertyValue"),
                    value: CommandValue::Text("wide".into()),
                },
            ])
            .expect("later-batch inputs attach");
        assert!(later.rebuilt);
        let after_later = page.draw_stream();
        // active=true adds 10 -> w=46; tag="wide" adds 7 -> h=25.
        assert!(
            after_later.contains("(46,25)"),
            "later-batch inputs must hydrate onto live script: {after_later}"
        );

        let rebuilds_before = Artboard::rebuilds();
        let receipt = page
            .apply(vec![
                Command::Set {
                    object: ObjectRef::Id(10),
                    property: key("ScriptInputBoolean", "propertyValue"),
                    value: CommandValue::Bool(false),
                },
                Command::Set {
                    object: ObjectRef::Id(11),
                    property: key("ScriptInputString", "propertyValue"),
                    value: CommandValue::Text("narrow".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(6),
                    property: key("ScriptInputColor", "propertyValue"),
                    value: CommandValue::Color(0xff44_aa11),
                },
            ])
            .expect("bool/string/color Sets apply");
        assert!(!receipt.rebuilt);
        assert_eq!(receipt.written, 3);
        assert_eq!(Artboard::rebuilds(), rebuilds_before);
        let after_all = page.draw_stream();
        assert!(after_all.contains("(36,18)"), "{after_all}");
        assert!(after_all.contains("ff44aa11"), "{after_all}");
    }

    /// Test 3: a trigger input Set fires once without a rebuild.
    #[test]
    fn trigger_input_set_fires_once() {
        let mut page = ScriptedPage::open(&scripted_file(false));
        let mut commands = create_canvas_commands();
        commands.extend([
            Command::Create {
                id: 7,
                kind: kind("ScriptInputTrigger"),
                parent: Some(ObjectRef::Id(4)),
                after: Some(ObjectRef::Id(6)),
            },
            Command::Set {
                object: ObjectRef::Id(7),
                property: key("ScriptInputTrigger", "name"),
                value: CommandValue::Text("ping".into()),
            },
        ]);
        page.apply(commands).expect("create with trigger applies");
        let before = page.draw_stream();
        // updateCount=1, triggerCount=0 -> mw=15 -> x=17.
        assert!(
            before.contains("(17,2)"),
            "creating trigger must not fire it: {before}"
        );

        let rebuilds_before = Artboard::rebuilds();
        let fired = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(7),
                property: key("ScriptInputTrigger", "propertyValue"),
                value: CommandValue::Unsigned(1),
            }])
            .expect("trigger Set applies");
        assert!(!fired.rebuilt);
        assert_eq!(fired.written, 1);
        assert_eq!(Artboard::rebuilds(), rebuilds_before);
        let after_one = page.draw_stream();
        // updateCount=2, triggerCount=1 -> mw=40 -> x=42.
        assert!(
            after_one.contains("(42,2)"),
            "trigger Set must fire once: {after_one}"
        );

        let repeat = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(7),
                property: key("ScriptInputTrigger", "propertyValue"),
                value: CommandValue::Unsigned(1),
            }])
            .expect("repeat Set applies");
        assert!(!repeat.rebuilt);
        assert_eq!(repeat.written, 0);
        assert_eq!(page.draw_stream(), after_one);

        let zero = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(7),
                property: key("ScriptInputTrigger", "propertyValue"),
                value: CommandValue::Unsigned(0),
            }])
            .expect("zero Set applies");
        assert!(!zero.rebuilt);
        assert_eq!(page.draw_stream(), after_one);

        let second = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(7),
                property: key("ScriptInputTrigger", "propertyValue"),
                value: CommandValue::Unsigned(2),
            }])
            .expect("second trigger Set applies");
        assert!(!second.rebuilt);
        assert_eq!(second.written, 1);
        let after_two = page.draw_stream();
        // updateCount=3, triggerCount=2 -> mw=65 -> x=67.
        assert!(
            after_two.contains("(67,2)"),
            "second trigger Set must fire once more: {after_two}"
        );
    }

    /// Test 5: Drop releases the script instance and its inputs; a later batch
    /// cannot name or reuse any dropped id.
    #[test]
    fn drop_releases_script_and_blocks_later_use() {
        let mut page = ScriptedPage::open(&scripted_file(false));
        page.apply(create_canvas_commands())
            .expect("create applies");
        assert!(page.draw_stream().contains("drawPath"));

        let drawable = page
            .board
            .native_handle()
            .command_object(4)
            .expect("drawable handle");
        let input = page
            .board
            .native_handle()
            .command_object(5)
            .expect("input handle");
        assert_eq!(page.vm.scripted_object_count(), 1);
        assert!(page.vm.knows_scripted_object(&drawable));

        let dropped = page
            .apply(vec![Command::Drop {
                element: ObjectRef::Id(1),
                exit: None,
            }])
            .expect("drop applies");
        assert!(dropped.rebuilt);
        assert!(dropped.dropped.contains(&ObjectRef::Id(1)));
        assert!(dropped.dropped.contains(&ObjectRef::Id(4)));
        assert!(dropped.dropped.contains(&ObjectRef::Id(5)));
        assert!(dropped.dropped.contains(&ObjectRef::Id(6)));
        assert!(!drawable.is_alive());
        assert!(!input.is_alive());
        assert_eq!(page.vm.scripted_object_count(), 0);
        assert!(!page.vm.knows_scripted_object(&drawable));
        assert!(!page.draw_stream().contains("drawPath"));

        let err = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(99.0),
            }])
            .expect_err("dropped input cannot be named");
        assert_eq!(
            err.problem_code(),
            batch_problem_code(&BatchProblem::NoSuchObject(ObjectRef::Id(5)))
        );

        let err = page
            .apply(vec![Command::Create {
                id: 4,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            }])
            .expect_err("dropped id cannot be reused");
        assert_eq!(
            err.problem_code(),
            batch_problem_code(&BatchProblem::IdNotAboveMark { id: 4, mark: 6 })
        );
    }
}
