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

    // ---- Image and video script inputs (E2, UNIV-7604) ----

    const SCRIPT_INPUT_IMAGE_KIND: u16 = 60008;
    const SCRIPT_INPUT_VIDEO_KIND: u16 = 60009;
    const SCRIPT_INPUT_IMAGE_ASSET_ID: u16 = 60048;
    const SCRIPT_INPUT_VIDEO_ASSET_ID: u16 = 60049;

    const IMAGE_INPUT_SCRIPT: &str = r#"
return function(_context)
    local sampler = ImageSampler("clamp", "clamp", "nearest")
    return {
        art = nil,
        initWidth = 0,
        updateCount = 0,
        init = function(self)
            if self.art ~= nil then
                self.initWidth = self.art.width
            end
            return true
        end,
        update = function(self)
            self.updateCount = self.updateCount + 1
        end,
        draw = function(self, renderer)
            if self.art ~= nil then
                renderer:drawImage(self.art, sampler, "srcOver", 1.0)
                local marker = Path.new()
                marker:moveTo(Vector.xy(0, 0))
                marker:lineTo(Vector.xy(self.art.width, self.art.height))
                marker:lineTo(Vector.xy(self.initWidth, self.updateCount))
                marker:close()
                local paint = Paint.with({ style = "fill", color = 0xff112233 })
                renderer:drawPath(marker, paint)
            end
        end,
    }
end
"#;

    const VIDEO_INPUT_SCRIPT: &str = r#"
return function(_context)
    local sampler = ImageSampler("clamp", "clamp", "nearest")
    return {
        clip = nil,
        picture = nil,
        updateCount = 0,
        init = function(self)
            if self.clip ~= nil then
                self.clip:play()
                self.picture = self.clip:image()
            end
            return true
        end,
        update = function(self)
            self.updateCount = self.updateCount + 1
            if self.clip ~= nil then
                self.picture = self.clip:image()
            end
        end,
        draw = function(self, renderer)
            if self.picture ~= nil and self.picture.width > 0 then
                renderer:drawImage(self.picture, sampler, "srcOver", 1.0)
                local marker = Path.new()
                marker:moveTo(Vector.xy(0, 0))
                marker:lineTo(Vector.xy(self.picture.width, self.picture.height))
                marker:lineTo(Vector.xy(self.updateCount, 1))
                marker:close()
                local paint = Paint.with({ style = "fill", color = 0xff445566 })
                renderer:drawPath(marker, paint)
            end
        end,
    }
end
"#;

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(24);
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes
    }

    fn push_raw_object(bytes: &mut Vec<u8>, type_key: u16, properties: impl FnOnce(&mut Vec<u8>)) {
        push_var_uint(bytes, u64::from(type_key));
        properties(bytes);
        push_var_uint(bytes, 0);
    }

    fn push_raw_uint(bytes: &mut Vec<u8>, prop_key: u16, value: u64) {
        push_var_uint(bytes, u64::from(prop_key));
        push_var_uint(bytes, value);
    }

    fn media_scripted_file(
        script_source: &str,
        imported_input: Option<(u16, u16, &str, u64)>,
    ) -> Vec<u8> {
        let script_payload = compile_script_payload(script_source);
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
                    &png_bytes(dims.0, dims.1),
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
        push_object(&mut bytes, "ScriptAsset", |bytes| {
            push_uint(bytes, "ScriptAsset", "assetId", 4);
            push_string(bytes, "ScriptAsset", "name", "media_canvas");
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
        if let Some((input_kind, asset_prop_key, input_name, asset_index)) = imported_input {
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
                push_uint(bytes, "ScriptedDrawable", "scriptAssetId", 4);
            });
            push_raw_object(&mut bytes, input_kind, |bytes| {
                push_uint(bytes, "Component", "parentId", 6);
                push_string(bytes, "Component", "name", input_name);
                push_raw_uint(bytes, asset_prop_key, asset_index);
            });
        }
        bytes
    }

    fn create_media_canvas_commands(
        input_kind: u16,
        asset_prop_key: u16,
        input_name: &str,
        asset_name: &str,
    ) -> Vec<Command> {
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
                value: CommandValue::Asset("media_canvas".into()),
            },
            Command::Create {
                id: 5,
                kind: input_kind,
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("Component", "name"),
                value: CommandValue::Text(input_name.into()),
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: asset_prop_key,
                value: CommandValue::Asset(asset_name.into()),
            },
        ]
    }

    fn artboard_video_handles(board: &RuntimeArtboardInstanceHandle) -> Vec<CoreHandle> {
        nuxie_runtime::video::artboard_videos(&board.core_handle())
    }

    /// E2 test 1 (image): imported scene file and command-built scene carrying
    /// ScriptInputImage give the script the same picture userdata and draw
    /// identical record streams.
    #[test]
    fn image_input_imported_and_command_built_match_record_streams() {
        let mut imported = ScriptedPage::open(&media_scripted_file(
            IMAGE_INPUT_SCRIPT,
            Some((
                SCRIPT_INPUT_IMAGE_KIND,
                SCRIPT_INPUT_IMAGE_ASSET_ID,
                "art",
                0,
            )),
        ));
        let imported_stream = imported.draw_stream();
        assert!(
            imported_stream.contains("drawImage image={id=1,width=8,height=6"),
            "imported image input must draw ImageAsset 0: {imported_stream}"
        );
        assert!(
            imported_stream.contains("(8,6)"),
            "imported image input must expose width and height: {imported_stream}"
        );

        let mut by_command = ScriptedPage::open(&media_scripted_file(IMAGE_INPUT_SCRIPT, None));
        let receipt = by_command
            .apply(create_media_canvas_commands(
                SCRIPT_INPUT_IMAGE_KIND,
                SCRIPT_INPUT_IMAGE_ASSET_ID,
                "art",
                "portrait",
            ))
            .expect("image input command batch applies");
        assert!(receipt.rebuilt);
        let command_stream = by_command.draw_stream();
        assert_eq!(
            command_stream, imported_stream,
            "command-built ScriptInputImage must match imported draw record stream"
        );
    }

    /// E2 test 2: a mid-life Set of ScriptInputImage.assetId to another
    /// ImageAsset swaps the picture, runs update, and does not rebuild.
    #[test]
    fn mid_life_image_input_set_swaps_picture_updates_without_rebuild() {
        let mut page = ScriptedPage::open(&media_scripted_file(IMAGE_INPUT_SCRIPT, None));
        page.apply(create_media_canvas_commands(
            SCRIPT_INPUT_IMAGE_KIND,
            SCRIPT_INPUT_IMAGE_ASSET_ID,
            "art",
            "portrait",
        ))
        .expect("create image input applies");
        let before = page.draw_stream();
        assert!(
            before.contains("drawImage image={id=1,width=8,height=6"),
            "{before}"
        );
        assert!(before.contains("(8,6)"), "{before}");
        // initWidth=8, updateCount=1 -> (8,1).
        assert!(before.contains("(8,1)"), "{before}");

        let rebuilds_before = Artboard::rebuilds();
        let swapped = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(5),
                property: SCRIPT_INPUT_IMAGE_ASSET_ID,
                value: CommandValue::Asset("banner".into()),
            }])
            .expect("mid-life image Set applies");
        assert!(!swapped.rebuilt, "image asset Set must not rebuild");
        assert_eq!(swapped.written, 1);
        assert_eq!(
            Artboard::rebuilds(),
            rebuilds_before,
            "rebuild count must not advance for image input Set"
        );

        let after = page.draw_stream();
        assert_ne!(after, before);
        assert!(
            after.contains("drawImage image={id=1,width=16,height=10"),
            "next draw must show the new ImageAsset: {after}"
        );
        assert!(
            after.contains("(16,10)"),
            "next draw must expose the new picture dimensions: {after}"
        );
        // updateCount incremented from 1 to 2 -> (8,2).
        assert!(
            after.contains("(8,2)"),
            "update(self) must run after mid-life image input Set: {after}"
        );
    }

    /// E2 tests 1 (video) and 3: imported and command-built ScriptInputVideo
    /// draw equal record streams from the current frame, count the drawable as
    /// a reader only while on screen, support mid-life Set without rebuild, and
    /// stop being a reader after drop.
    #[test]
    fn video_input_draws_current_frame_matches_imported_and_tracks_reader_visibility() {
        use nuxie_render_api::Factory;
        use nuxie_runtime::source::semantic::semantic_snapshot::Bounds;
        use nuxie_runtime::video::{Video, visibility::is_visible_in};
        use std::rc::Rc;

        let mut imported = ScriptedPage::open(&media_scripted_file(
            VIDEO_INPUT_SCRIPT,
            Some((
                SCRIPT_INPUT_VIDEO_KIND,
                SCRIPT_INPUT_VIDEO_ASSET_ID,
                "clip",
                2,
            )),
        ));
        let imported_videos = artboard_video_handles(&imported.board.native_handle());
        assert_eq!(
            imported_videos.len(),
            1,
            "imported ScriptInputVideo must expose one hidden Video occurrence"
        );
        let imported_frame: Rc<dyn nuxie_render_api::RenderImage> = Rc::from(
            imported
                .factory
                .borrow_mut()
                .decode_image(&png_bytes(12, 8))
                .expect("frame 1"),
        );
        imported_videos[0]
            .with_downcast_mut::<Video, _>(|video| {
                video.playback.opened(0, 5.0);
                assert!(video.present(0, imported_frame, 0.0));
            })
            .expect("live imported video");
        let imported_stream = imported.draw_stream();
        assert!(
            imported_stream.contains("drawImage image={id=1,width=12,height=8"),
            "imported video input must draw the current frame: {imported_stream}"
        );
        assert!(
            imported_stream.contains("(12,8)"),
            "imported video input must expose current frame size: {imported_stream}"
        );

        let mut by_command = ScriptedPage::open(&media_scripted_file(VIDEO_INPUT_SCRIPT, None));
        let receipt = by_command
            .apply(create_media_canvas_commands(
                SCRIPT_INPUT_VIDEO_KIND,
                SCRIPT_INPUT_VIDEO_ASSET_ID,
                "clip",
                "reel",
            ))
            .expect("video input command batch applies");
        assert!(receipt.rebuilt);

        let command_videos = artboard_video_handles(&by_command.board.native_handle());
        assert_eq!(
            command_videos.len(),
            1,
            "command-built ScriptInputVideo must expose one hidden Video occurrence"
        );
        let video = command_videos[0].clone();
        let drawable = by_command
            .board
            .native_handle()
            .command_object(4)
            .expect("drawable");
        let command_frame_1: Rc<dyn nuxie_render_api::RenderImage> = Rc::from(
            by_command
                .factory
                .borrow_mut()
                .decode_image(&png_bytes(12, 8))
                .expect("frame 1"),
        );
        video
            .with_downcast_mut::<Video, _>(|video| {
                assert!(video.drawn_by_script);
                assert!(video.script_readers().contains(&drawable));
                video.playback.opened(0, 5.0);
                let actions = video.playback.drain_actions();
                assert!(
                    actions.contains(&nuxie_runtime::video::playback::DecoderAction::Play),
                    "self.clip:play() in init must enqueue DecoderAction::Play: {actions:?}"
                );
                assert!(video.playback.wants_play());
                assert!(video.present(0, command_frame_1, 0.0));
            })
            .expect("live command video");
        let command_stream = by_command.draw_stream();
        assert_eq!(
            command_stream, imported_stream,
            "command-built ScriptInputVideo must match imported draw record stream"
        );

        // Present a second frame and confirm the script draws the updated frame.
        let command_frame_2: Rc<dyn nuxie_render_api::RenderImage> = Rc::from(
            by_command
                .factory
                .borrow_mut()
                .decode_image(&png_bytes(20, 14))
                .expect("frame 2"),
        );
        video
            .with_downcast_mut::<Video, _>(|video| {
                assert!(video.present(0, command_frame_2, 0.5));
            })
            .expect("live video");
        let after_frame_2 = by_command.draw_stream();
        assert!(
            after_frame_2.contains("drawImage image={id=1,width=20,height=14"),
            "{after_frame_2}"
        );
        assert!(after_frame_2.contains("(20,14)"), "{after_frame_2}");

        // Visibility tracks whether the ScriptedDrawable's box is on screen.
        let on_screen = Bounds {
            min_x: 0.0,
            min_y: 0.0,
            max_x: 200.0,
            max_y: 120.0,
        };
        let off_screen = Bounds {
            min_x: 300.0,
            min_y: 300.0,
            max_x: 400.0,
            max_y: 400.0,
        };
        assert!(
            is_visible_in(&video, on_screen).expect("visibility"),
            "video input must be visible while its drawable is on screen"
        );
        assert!(
            !is_visible_in(&video, off_screen).expect("visibility"),
            "video input must not be visible when its drawable is off screen"
        );

        // Mid-life Set swaps to another VideoAsset without a rebuild.
        let rebuilds_before = Artboard::rebuilds();
        let swapped = by_command
            .apply(vec![Command::Set {
                object: ObjectRef::Id(5),
                property: SCRIPT_INPUT_VIDEO_ASSET_ID,
                value: CommandValue::Asset("trailer".into()),
            }])
            .expect("mid-life video Set applies");
        assert!(!swapped.rebuilt);
        assert_eq!(swapped.written, 1);
        assert_eq!(Artboard::rebuilds(), rebuilds_before);
        assert!(
            !video.is_alive(),
            "old hidden Video must be disposed on mid-life asset swap"
        );
        assert!(!is_visible_in(&video, on_screen).expect("old video invisible"));

        let swapped_videos = artboard_video_handles(&by_command.board.native_handle());
        assert_eq!(swapped_videos.len(), 1);
        let new_video = swapped_videos[0].clone();
        assert_ne!(new_video, video);
        let swapped_frame: Rc<dyn nuxie_render_api::RenderImage> = Rc::from(
            by_command
                .factory
                .borrow_mut()
                .decode_image(&png_bytes(28, 16))
                .expect("swapped frame"),
        );
        new_video
            .with_downcast_mut::<Video, _>(|video| {
                assert!(video.script_readers().contains(&drawable));
                video.playback.opened(0, 4.0);
                assert!(video.present(0, swapped_frame, 0.0));
            })
            .expect("live swapped video");
        let after_swap = by_command.draw_stream();
        assert!(after_swap.contains("(28,16)"), "{after_swap}");
        assert!(
            after_swap.contains("(2,1)"),
            "update(self) must run after mid-life video Set: {after_swap}"
        );
        assert!(is_visible_in(&new_video, on_screen).expect("new video visible"));

        // Dropping the drawable's box drops the video and stops decoding demand.
        let dropped = by_command
            .apply(vec![Command::Drop {
                element: ObjectRef::Id(1),
                exit: None,
            }])
            .expect("drop applies");
        assert!(dropped.rebuilt);
        assert!(!new_video.is_alive());
        assert!(
            !is_visible_in(&new_video, on_screen).expect("dropped video invisible"),
            "video input must stop being a reader after drawable is dropped"
        );
        assert!(artboard_video_handles(&by_command.board.native_handle()).is_empty());
    }

    // ---- UNIV-8164: late input hydration order and single init per batch ----

    const LATE_INPUTS_AND_SET_SCRIPT: &str = r#"
return function(_context)
    local sampler = ImageSampler("clamp", "clamp", "nearest")
    return {
        base = 0,
        art = nil,
        gain = 0,
        initCount = 0,
        updateCount = 0,
        pingSawArt = 0,
        pingSawGain = 0,
        pingSawBase = 0,
        updateSawArt = 0,
        updateSawGain = 0,
        updateSawBase = 0,
        init = function(self)
            self.initCount = self.initCount + 1
            return true
        end,
        ping = function(self)
            if self.art ~= nil then
                self.pingSawArt = self.art.width
            end
            self.pingSawGain = self.gain
            self.pingSawBase = self.base
        end,
        update = function(self)
            self.updateCount = self.updateCount + 1
            if self.art ~= nil then
                self.updateSawArt = self.art.width
            end
            self.updateSawGain = self.gain
            self.updateSawBase = self.base
        end,
        draw = function(self, renderer)
            if self.art ~= nil then
                renderer:drawImage(self.art, sampler, "srcOver", 1.0)
            end
            local marker = Path.new()
            marker:moveTo(Vector.xy(self.initCount, self.updateCount))
            marker:lineTo(Vector.xy(self.pingSawArt, self.pingSawGain))
            marker:lineTo(Vector.xy(self.pingSawBase, self.updateSawArt))
            marker:lineTo(Vector.xy(self.updateSawGain, self.updateSawBase))
            marker:close()
            local paint = Paint.with({ style = "fill", color = 0xff112233 })
            renderer:drawPath(marker, paint)
        end,
    }
end
"#;

    const DEFERRED_INIT_TWO_INPUTS_SCRIPT: &str = r#"
return function(_context)
    local sampler = ImageSampler("clamp", "clamp", "nearest")
    local liveInitCalls = 0
    return {
        art = nil,
        gain = 0,
        initSawArt = 0,
        initSawGain = 0,
        initCalls = 0,
        init = function(self)
            if self.art == nil or self.gain == 0 then
                return false
            end
            liveInitCalls = liveInitCalls + 1
            self.initCalls = liveInitCalls
            self.initSawArt = self.art.width
            self.initSawGain = self.gain
            self.gain = self.gain + 100
            return true
        end,
        draw = function(self, renderer)
            if self.art ~= nil then
                renderer:drawImage(self.art, sampler, "srcOver", 1.0)
            end
            local marker = Path.new()
            marker:moveTo(Vector.xy(self.initCalls, self.initSawArt))
            marker:lineTo(Vector.xy(self.initSawGain, self.gain))
            marker:close()
            local paint = Paint.with({ style = "fill", color = 0xff223344 })
            renderer:drawPath(marker, paint)
        end,
    }
end
"#;

    #[test]
    fn later_batch_hydrates_new_inputs_before_existing_sets_and_keeps_single_init() {
        let mut page = ScriptedPage::open(&media_scripted_file(LATE_INPUTS_AND_SET_SCRIPT, None));
        page.apply(vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(1),
                property: key("Component", "name"),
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
                after: None,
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
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("Component", "name"),
                value: CommandValue::Text("canvas".into()),
            },
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("media_canvas".into()),
            },
            Command::Create {
                id: 5,
                kind: kind("ScriptInputNumber"),
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("Component", "name"),
                value: CommandValue::Text("base".into()),
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(1.0),
            },
            Command::Create {
                id: 6,
                kind: kind("ScriptInputTrigger"),
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("Component", "name"),
                value: CommandValue::Text("ping".into()),
            },
        ])
        .expect("initial create applies");

        let initial = page.draw_stream();
        assert!(initial.contains("(1,1)"), "init ran once: {initial}");

        // Later batch: create two inputs (image + number) under the existing
        // drawable and Set two existing inputs (number + trigger) in one batch.
        page.apply(vec![
            Command::Create {
                id: 7,
                kind: SCRIPT_INPUT_IMAGE_KIND,
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(7),
                property: key("Component", "name"),
                value: CommandValue::Text("art".into()),
            },
            Command::Set {
                object: ObjectRef::Id(7),
                property: SCRIPT_INPUT_IMAGE_ASSET_ID,
                value: CommandValue::Asset("portrait".into()),
            },
            Command::Create {
                id: 8,
                kind: kind("ScriptInputNumber"),
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(8),
                property: key("Component", "name"),
                value: CommandValue::Text("gain".into()),
            },
            Command::Set {
                object: ObjectRef::Id(8),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(20.0),
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(5.0),
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("ScriptInputTrigger", "propertyValue"),
                value: CommandValue::Unsigned(1),
            },
        ])
        .expect("later batch applies");

        let after = page.draw_stream();
        assert!(
            after.contains("drawImage image={id=1,width=8,height=6"),
            "new image input must draw: {after}"
        );
        // initCount=1, updateCount=2 -> (1,2)
        assert!(
            after.contains("(1,2)"),
            "init must stay at 1 and update must run after batch: {after}"
        );
        // Existing trigger Set must see newly hydrated image (width=8) and number (gain=20)
        // along with existing number Set (base=5).
        assert!(
            after.contains("(8,20)"),
            "existing Set reached script before new inputs hydrated: {after}"
        );
        assert!(
            after.contains("(5,8)"),
            "trigger must see base=5 and update must see art width=8: {after}"
        );
        assert!(
            after.contains("(20,5)"),
            "update must see gain=20 and base=5: {after}"
        );
    }

    #[test]
    fn not_live_drawable_runs_init_once_with_both_inputs_without_rehydrating() {
        let mut page =
            ScriptedPage::open(&media_scripted_file(DEFERRED_INIT_TWO_INPUTS_SCRIPT, None));
        page.apply(vec![
            Command::Create {
                id: 1,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(1),
                property: key("Component", "name"),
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
                after: None,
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
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("Component", "name"),
                value: CommandValue::Text("canvas".into()),
            },
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptedDrawable", "scriptAssetId"),
                value: CommandValue::Asset("media_canvas".into()),
            },
        ])
        .expect("initial create without required inputs applies");

        // init returned false without inputs, so the script is not live yet.
        let before = page.draw_stream();
        assert!(
            !before.contains("drawPath") && !before.contains("drawImage"),
            "drawable with failed init must not be live yet: {before}"
        );

        // Add both inputs in one batch: init must run once, see both inputs,
        // and not have the second input re-hydrated over init's state.
        page.apply(vec![
            Command::Create {
                id: 5,
                kind: SCRIPT_INPUT_IMAGE_KIND,
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("Component", "name"),
                value: CommandValue::Text("art".into()),
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: SCRIPT_INPUT_IMAGE_ASSET_ID,
                value: CommandValue::Asset("portrait".into()),
            },
            Command::Create {
                id: 6,
                kind: kind("ScriptInputNumber"),
                parent: Some(ObjectRef::Id(4)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("Component", "name"),
                value: CommandValue::Text("gain".into()),
            },
            Command::Set {
                object: ObjectRef::Id(6),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(20.0),
            },
        ])
        .expect("two-input batch applies");

        let after = page.draw_stream();
        assert!(
            after.contains("drawImage image={id=1,width=8,height=6"),
            "drawable must draw its image once live: {after}"
        );
        // initCalls=1, initSawArt=8 -> (1,8)
        assert!(
            after.contains("(1,8)"),
            "init must run once and see art width=8: {after}"
        );
        // initSawGain=20, self.gain after init=120 -> (20,120).
        // Re-hydrating gain after init would overwrite self.gain back to 20.
        assert!(
            after.contains("(20,120)"),
            "second input must not be re-hydrated over init: {after}"
        );
    }

    // ---- UNIV-8184: late/replaced ImageAsset updates and hidden Video assetId ----

    const ASSET_UPDATE_IMAGE_SCRIPT: &str = r#"
return function(_context)
    local sampler = ImageSampler("clamp", "clamp", "nearest")
    return {
        art = nil,
        updateCount = 0,
        updateWidth = 0,
        advanceCount = 0,
        init = function(self)
            return true
        end,
        update = function(self)
            self.updateCount = self.updateCount + 1
            if self.art ~= nil then
                self.updateWidth = self.art.width
            else
                self.updateWidth = 0
            end
        end,
        advance = function(self, _seconds)
            self.advanceCount = self.advanceCount + 1
            return false
        end,
        draw = function(self, renderer)
            if self.art ~= nil then
                renderer:drawImage(self.art, sampler, "srcOver", 1.0)
            end
            local marker = Path.new()
            marker:moveTo(Vector.xy(0, 0))
            marker:lineTo(Vector.xy(self.updateCount, self.updateWidth))
            marker:lineTo(Vector.xy(self.advanceCount, 100 + (self.art ~= nil and self.art.height or 0)))
            marker:close()
            local paint = Paint.with({ style = "fill", color = 0xff334455 })
            renderer:drawPath(marker, paint)
        end,
    }
end
"#;

    fn undecoded_image_scripted_file(script_source: &str, with_imported_scene: bool) -> Vec<u8> {
        let script_payload = compile_script_payload(script_source);
        let mut bytes = b"RIVE".to_vec();
        push_var_uint(&mut bytes, 7);
        push_var_uint(&mut bytes, 0);
        push_var_uint(&mut bytes, 991);
        push_var_uint(&mut bytes, 0);
        push_object(&mut bytes, "Backboard", |_| {});
        // ImageAsset with no FileAssetContents: models a CDN image not yet decoded.
        push_object(&mut bytes, "ImageAsset", |bytes| {
            push_uint(bytes, "ImageAsset", "assetId", 0);
            push_string(bytes, "ImageAsset", "name", "cdn_portrait");
            push_f32(bytes, "ImageAsset", "width", 8.0);
            push_f32(bytes, "ImageAsset", "height", 6.0);
        });
        push_object(&mut bytes, "ScriptAsset", |bytes| {
            push_uint(bytes, "ScriptAsset", "assetId", 1);
            push_string(bytes, "ScriptAsset", "name", "media_canvas");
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
                push_uint(bytes, "ScriptedDrawable", "scriptAssetId", 1);
            });
            push_raw_object(&mut bytes, SCRIPT_INPUT_IMAGE_KIND, |bytes| {
                push_uint(bytes, "Component", "parentId", 6);
                push_string(bytes, "Component", "name", "art");
                push_raw_uint(bytes, SCRIPT_INPUT_IMAGE_ASSET_ID, 0);
            });
        }
        bytes
    }

    #[test]
    fn image_input_receives_late_decoded_picture_after_hydrate() {
        use nuxie_render_api::Factory;
        use nuxie_runtime::source::assets::image_asset::ImageAsset;

        for with_imported_scene in [true, false] {
            let mut page = ScriptedPage::open(&undecoded_image_scripted_file(
                ASSET_UPDATE_IMAGE_SCRIPT,
                with_imported_scene,
            ));
            if !with_imported_scene {
                page.apply(create_media_canvas_commands(
                    SCRIPT_INPUT_IMAGE_KIND,
                    SCRIPT_INPUT_IMAGE_ASSET_ID,
                    "art",
                    "cdn_portrait",
                ))
                .expect("create image input applies");
            }

            // Flush initial update, then run advance once and confirm it sleeps.
            page.board.native_handle().advance_default(0.0);
            page.board.native_handle().advance_default(1.0 / 60.0);
            page.board.native_handle().advance_default(1.0 / 60.0);
            let before = page.draw_stream();
            assert!(
                !before.contains("drawImage"),
                "undecoded asset must start nil: {before}"
            );
            assert!(
                before.contains("(1,0),(1,100)"),
                "before arrival: updateCount=1, updateWidth=0, advanceCount=1, height=0: {before}"
            );

            // Late picture arrives on the ImageAsset (no rebuild).
            let rebuilds_before = Artboard::rebuilds();
            let asset = page
                ._file
                .with_file(|file| file.asset(0))
                .expect("ImageAsset 0");
            let decoded: std::rc::Rc<dyn nuxie_render_api::RenderImage> = std::rc::Rc::from(
                page.factory
                    .borrow_mut()
                    .decode_image(&png_bytes(12, 9))
                    .expect("decode late png"),
            );
            ImageAsset::set_render_image_occurrence(&asset, Some(decoded));
            assert_eq!(Artboard::rebuilds(), rebuilds_before);

            // First advance runs update(self) and wakes advance; second advance
            // runs advance(self), proving the wake fired.
            page.board.native_handle().advance_default(1.0 / 60.0);
            let after_update = page.draw_stream();
            assert!(
                after_update.contains("drawImage image={id=1,width=12,height=9"),
                "late decoded picture must draw: {after_update}"
            );
            assert!(
                after_update.contains("(2,12)"),
                "update(self) must run and see late image width=12: {after_update}"
            );

            page.board.native_handle().advance_default(1.0 / 60.0);
            let after_wake = page.draw_stream();
            assert!(
                after_wake.contains("(2,12),(2,109)"),
                "late image update must wake advance (advanceCount=2, height=9): {after_wake}"
            );
        }
    }

    #[test]
    fn image_input_sees_replaced_asset_image_mid_life() {
        use nuxie_render_api::Factory;
        use nuxie_runtime::source::assets::image_asset::ImageAsset;

        let mut page = ScriptedPage::open(&media_scripted_file(ASSET_UPDATE_IMAGE_SCRIPT, None));
        page.apply(create_media_canvas_commands(
            SCRIPT_INPUT_IMAGE_KIND,
            SCRIPT_INPUT_IMAGE_ASSET_ID,
            "art",
            "portrait",
        ))
        .expect("create applies");

        // Run initial advance until asleep.
        page.board.native_handle().advance_default(1.0 / 60.0);
        page.board.native_handle().advance_default(1.0 / 60.0);
        let initial = page.draw_stream();
        assert!(
            initial.contains("drawImage image={id=1,width=8,height=6"),
            "initial image must draw: {initial}"
        );
        assert!(
            initial.contains("(1,8),(1,106)"),
            "initial updateCount=1, updateWidth=8, advanceCount=1, height=6: {initial}"
        );

        // Replace the ImageAsset's RenderImage mid-life without changing assetId.
        let rebuilds_before = Artboard::rebuilds();
        let asset = page
            ._file
            .with_file(|file| file.asset(0))
            .expect("ImageAsset 0");
        let replacement: std::rc::Rc<dyn nuxie_render_api::RenderImage> = std::rc::Rc::from(
            page.factory
                .borrow_mut()
                .decode_image(&png_bytes(24, 14))
                .expect("decode replacement png"),
        );
        ImageAsset::set_render_image_occurrence(&asset, Some(replacement));
        assert_eq!(Artboard::rebuilds(), rebuilds_before);

        page.board.native_handle().advance_default(1.0 / 60.0);
        let after_update = page.draw_stream();
        assert!(
            after_update.contains("drawImage image={id=1,width=24,height=14"),
            "replaced image must draw: {after_update}"
        );
        assert!(
            after_update.contains("(2,24)"),
            "update(self) must run and see replaced image width=24: {after_update}"
        );

        page.board.native_handle().advance_default(1.0 / 60.0);
        let after_wake = page.draw_stream();
        assert!(
            after_wake.contains("(2,24),(2,114)"),
            "replaced image must wake advance (advanceCount=2, height=14): {after_wake}"
        );
    }

    /// A picture decoded into a live ImageAsset while the asset is mutably
    /// borrowed (the browser loader and its decoded callback) reaches the
    /// script image input after that borrow ends, without a RefCell panic.
    #[test]
    fn image_input_receives_picture_decoded_into_borrowed_asset() {
        use nuxie_runtime::source::assets::image_asset::ImageAsset;

        for with_imported_scene in [true, false] {
            let mut page = ScriptedPage::open(&undecoded_image_scripted_file(
                ASSET_UPDATE_IMAGE_SCRIPT,
                with_imported_scene,
            ));
            if !with_imported_scene {
                page.apply(create_media_canvas_commands(
                    SCRIPT_INPUT_IMAGE_KIND,
                    SCRIPT_INPUT_IMAGE_ASSET_ID,
                    "art",
                    "cdn_portrait",
                ))
                .expect("create image input applies");
            }
            page.board.native_handle().advance_default(0.0);
            page.board.native_handle().advance_default(1.0 / 60.0);
            page.board.native_handle().advance_default(1.0 / 60.0);
            let before = page.draw_stream();
            assert!(
                !before.contains("drawImage"),
                "undecoded asset must start nil: {before}"
            );

            let asset = page
                ._file
                .with_file(|file| file.asset(0))
                .expect("ImageAsset 0");
            let factory = RuntimeFactoryHandle::from_factory(&mut page.factory).expect("factory");
            let decoded = asset
                .with_downcast_mut::<ImageAsset, _>(|asset| {
                    asset.decode(&png_bytes(12, 9), &factory)
                })
                .expect("live ImageAsset");
            assert!(decoded, "late png decodes");

            // The browser decode completes later; its callback notifies with
            // no borrow of the asset held.
            page.board.native_handle().advance_default(1.0 / 60.0);
            let pending = page.draw_stream();
            assert!(
                !pending.contains("drawImage"),
                "the script sees the picture only once its decode completes: {pending}"
            );
            ImageAsset::decoded_async(&asset);

            page.board.native_handle().advance_default(1.0 / 60.0);
            let after_update = page.draw_stream();
            assert!(
                after_update.contains("drawImage image={id=1,width=12,height=9"),
                "decoded picture must draw: {after_update}"
            );
            assert!(
                after_update.contains("(2,12)"),
                "update(self) must run and see decoded image width=12: {after_update}"
            );
        }
    }

    #[test]
    fn video_input_hidden_video_reports_asset_id_before_and_after_swap() {
        use nuxie_runtime::video::{Video, artboard_videos};

        let mut imported = ScriptedPage::open(&media_scripted_file(
            VIDEO_INPUT_SCRIPT,
            Some((
                SCRIPT_INPUT_VIDEO_KIND,
                SCRIPT_INPUT_VIDEO_ASSET_ID,
                "clip",
                2,
            )),
        ));
        let imported_videos = artboard_videos(&imported.board.native_handle().core_handle());
        assert_eq!(imported_videos.len(), 1);
        assert_eq!(
            imported_videos[0].with_downcast::<Video, _>(Video::asset_id),
            Some(2),
            "imported ScriptInputVideo hidden Video must carry assetId 2"
        );

        let mut by_command = ScriptedPage::open(&media_scripted_file(VIDEO_INPUT_SCRIPT, None));
        by_command
            .apply(create_media_canvas_commands(
                SCRIPT_INPUT_VIDEO_KIND,
                SCRIPT_INPUT_VIDEO_ASSET_ID,
                "clip",
                "reel",
            ))
            .expect("create applies");
        let initial_videos = artboard_videos(&by_command.board.native_handle().core_handle());
        assert_eq!(initial_videos.len(), 1);
        assert_eq!(
            initial_videos[0].with_downcast::<Video, _>(Video::asset_id),
            Some(2),
            "command-built ScriptInputVideo hidden Video must carry assetId 2"
        );

        by_command
            .apply(vec![Command::Set {
                object: ObjectRef::Id(5),
                property: SCRIPT_INPUT_VIDEO_ASSET_ID,
                value: CommandValue::Asset("trailer".into()),
            }])
            .expect("swap video asset applies");
        let swapped_videos = artboard_videos(&by_command.board.native_handle().core_handle());
        assert_eq!(swapped_videos.len(), 1);
        assert_eq!(
            swapped_videos[0].with_downcast::<Video, _>(Video::asset_id),
            Some(3),
            "swapped ScriptInputVideo hidden Video must carry new assetId 3"
        );
    }

    struct MaskFactory {
        inner: RecordingFactory,
        host: nuxie_render_api::DeferredCanvasHostHandle,
        rasterize_count: std::rc::Rc<std::cell::Cell<usize>>,
        canvases: std::rc::Rc<RefCell<Vec<std::rc::Rc<RefCell<String>>>>>,
    }

    impl MaskFactory {
        fn new() -> Self {
            use nuxie_render_api::{
                ColorInt, DeferredCanvasHost, RenderCanvas, RenderCanvasError, RenderCanvasFrame,
                RenderCanvasFrameMode, RenderCanvasHandle, RenderImage, RenderImageSizeState,
                Renderer,
            };
            use std::any::Any;
            use std::cell::Cell;
            use std::rc::Rc;

            struct CanvasImage {
                id: usize,
                width: u32,
                height: u32,
                size_state: RenderImageSizeState,
                contents: Rc<RefCell<String>>,
            }
            impl RenderImage for CanvasImage {
                fn image_size_state(&self) -> &RenderImageSizeState {
                    &self.size_state
                }
                fn as_any(&self) -> &dyn Any {
                    self
                }
                fn retain_image(&self) -> Rc<dyn RenderImage> {
                    Rc::new(Self {
                        id: self.id,
                        width: self.width,
                        height: self.height,
                        size_state: RenderImageSizeState::default(),
                        contents: Rc::clone(&self.contents),
                    })
                }
                fn image_identity(&self) -> usize {
                    self.id
                }
                fn width(&self) -> u32 {
                    self.size_state.visible_width(self.width)
                }
                fn height(&self) -> u32 {
                    self.size_state.visible_height(self.height)
                }
            }

            struct Canvas {
                id: usize,
                width: u32,
                height: u32,
                contents: Rc<RefCell<String>>,
                active: RefCell<Option<RecordingFactory>>,
            }
            impl RenderCanvas for Canvas {
                fn width(&self) -> u32 {
                    self.width
                }
                fn height(&self) -> u32 {
                    self.height
                }
                fn is_backed(&self) -> bool {
                    true
                }
                fn render_image(&self) -> Rc<dyn RenderImage> {
                    Rc::new(CanvasImage {
                        id: self.id,
                        width: self.width,
                        height: self.height,
                        size_state: RenderImageSizeState::default(),
                        contents: Rc::clone(&self.contents),
                    })
                }
                fn begin_frame_with_mode(
                    &mut self,
                    _: ColorInt,
                    _: RenderCanvasFrameMode,
                ) -> Result<Box<dyn RenderCanvasFrame>, RenderCanvasError> {
                    Err(RenderCanvasError::unsupported())
                }
            }

            struct MaskHost {
                next_id: usize,
                rasterize_count: Rc<Cell<usize>>,
                canvases: Rc<RefCell<Vec<Rc<RefCell<String>>>>>,
            }
            impl DeferredCanvasHost for MaskHost {
                fn supports_layer_mask(&self) -> bool {
                    true
                }
                fn make_content_canvas(
                    &mut self,
                    width: u32,
                    height: u32,
                ) -> Option<RenderCanvasHandle> {
                    self.next_id += 1;
                    let contents = Rc::new(RefCell::new(String::new()));
                    self.canvases.borrow_mut().push(Rc::clone(&contents));
                    Some(Rc::new(RefCell::new(Box::new(Canvas {
                        id: self.next_id,
                        width,
                        height,
                        contents,
                        active: RefCell::new(None),
                    }))))
                }
                fn content_canvas_image(
                    &mut self,
                    canvas: &RenderCanvasHandle,
                ) -> Option<Rc<dyn RenderImage>> {
                    Some(canvas.borrow().render_image())
                }
                fn begin_canvas_content(
                    &mut self,
                    canvas: RenderCanvasHandle,
                    _: ColorInt,
                ) -> Option<Box<dyn Renderer>> {
                    let sub = RecordingFactory::new();
                    let renderer = sub.make_renderer();
                    let canvas_ref = canvas.borrow();
                    let recorded = (&**canvas_ref as &dyn Any)
                        .downcast_ref::<Canvas>()
                        .expect("Canvas");
                    *recorded.active.borrow_mut() = Some(sub);
                    Some(Box::new(renderer))
                }
                fn end_canvas_content(&mut self, canvas: &RenderCanvasHandle) {
                    let canvas_ref = canvas.borrow();
                    let recorded = (&**canvas_ref as &dyn Any)
                        .downcast_ref::<Canvas>()
                        .expect("Canvas");
                    if let Some(sub) = recorded.active.borrow_mut().take() {
                        *recorded.contents.borrow_mut() =
                            sub.canonical_recording().stream().to_owned();
                        self.rasterize_count.set(self.rasterize_count.get() + 1);
                    }
                }
            }

            let rasterize_count = Rc::new(Cell::new(0));
            let canvases = Rc::new(RefCell::new(Vec::new()));
            Self {
                inner: RecordingFactory::new(),
                host: Rc::new(RefCell::new(MaskHost {
                    next_id: 1,
                    rasterize_count: Rc::clone(&rasterize_count),
                    canvases: Rc::clone(&canvases),
                })),
                rasterize_count,
                canvases,
            }
        }
        fn combined_canvas_streams(&self) -> String {
            self.canvases
                .borrow()
                .iter()
                .map(|c| c.borrow().clone())
                .collect::<Vec<_>>()
                .join("\n---\n")
        }
    }

    impl nuxie_render_api::Factory for MaskFactory {
        fn supports_layer_mask(&self) -> bool {
            true
        }
        fn canvas_content_host(&mut self) -> Option<nuxie_render_api::DeferredCanvasHostHandle> {
            Some(std::rc::Rc::clone(&self.host))
        }
        fn make_render_buffer(
            &mut self,
            buffer_type: nuxie_render_api::RenderBufferType,
            flags: nuxie_render_api::RenderBufferFlags,
            size_in_bytes: usize,
        ) -> Box<dyn nuxie_render_api::RenderBuffer> {
            self.inner
                .make_render_buffer(buffer_type, flags, size_in_bytes)
        }
        fn make_linear_gradient(
            &mut self,
            sx: f32,
            sy: f32,
            ex: f32,
            ey: f32,
            colors: &[nuxie_render_api::ColorInt],
            stops: &[f32],
        ) -> Box<dyn nuxie_render_api::RenderShader> {
            self.inner
                .make_linear_gradient(sx, sy, ex, ey, colors, stops)
        }
        fn make_radial_gradient(
            &mut self,
            cx: f32,
            cy: f32,
            radius: f32,
            colors: &[nuxie_render_api::ColorInt],
            stops: &[f32],
        ) -> Box<dyn nuxie_render_api::RenderShader> {
            self.inner
                .make_radial_gradient(cx, cy, radius, colors, stops)
        }
        fn make_angular_gradient(
            &mut self,
            colors: &[nuxie_render_api::ColorInt],
            stops: &[f32],
        ) -> Box<dyn nuxie_render_api::RenderShader> {
            self.inner.make_angular_gradient(colors, stops)
        }
        fn make_render_path(
            &mut self,
            raw_path: nuxie_render_api::RawPath,
            fill_rule: nuxie_render_api::FillRule,
        ) -> Box<dyn nuxie_render_api::RenderPath> {
            self.inner.make_render_path(raw_path, fill_rule)
        }
        fn make_empty_render_path(&mut self) -> Box<dyn nuxie_render_api::RenderPath> {
            self.inner.make_empty_render_path()
        }
        fn make_render_paint(&mut self) -> Box<dyn nuxie_render_api::RenderPaint> {
            self.inner.make_render_paint()
        }
        fn decode_image(
            &mut self,
            data: &[u8],
        ) -> Result<Box<dyn nuxie_render_api::RenderImage>, nuxie_render_api::ImageDecodeError>
        {
            self.inner.decode_image(data)
        }
    }

    #[test]
    fn image_input_update_invalidates_owning_layer_mask() {
        use nuxie_render_api::{Factory, RenderImage};
        use nuxie_runtime::script_input_media::ScriptInputImage;
        use nuxie_runtime::source::assets::image_asset::ImageAsset;
        use std::rc::Rc;

        let build_masked_file = |script_as_source: bool| -> Vec<u8> {
            let script_payload = compile_script_payload(ASSET_UPDATE_IMAGE_SCRIPT);
            let mut bytes = b"RIVE".to_vec();
            push_var_uint(&mut bytes, 7);
            push_var_uint(&mut bytes, 0);
            push_var_uint(&mut bytes, 991);
            push_var_uint(&mut bytes, 0);
            push_object(&mut bytes, "Backboard", |_| {});
            // Asset 0: starts as 8x6 picture.
            push_object(&mut bytes, "ImageAsset", |bytes| {
                push_uint(bytes, "ImageAsset", "assetId", 0);
                push_string(bytes, "ImageAsset", "name", "portrait");
                push_f32(bytes, "ImageAsset", "width", 8.0);
                push_f32(bytes, "ImageAsset", "height", 6.0);
            });
            push_object(&mut bytes, "FileAssetContents", |bytes| {
                push_blob(bytes, "FileAssetContents", "bytes", &png_bytes(8, 6));
            });
            // Asset 1: alternate 16x10 picture for direct assetId swap.
            push_object(&mut bytes, "ImageAsset", |bytes| {
                push_uint(bytes, "ImageAsset", "assetId", 1);
                push_string(bytes, "ImageAsset", "name", "banner");
                push_f32(bytes, "ImageAsset", "width", 16.0);
                push_f32(bytes, "ImageAsset", "height", 10.0);
            });
            push_object(&mut bytes, "FileAssetContents", |bytes| {
                push_blob(bytes, "FileAssetContents", "bytes", &png_bytes(16, 10));
            });
            // Asset 2: script.
            push_object(&mut bytes, "ScriptAsset", |bytes| {
                push_uint(bytes, "ScriptAsset", "assetId", 2);
                push_string(bytes, "ScriptAsset", "name", "media_canvas");
            });
            push_object(&mut bytes, "FileAssetContents", |bytes| {
                push_blob(bytes, "FileAssetContents", "bytes", &script_payload);
            });
            // 0: Artboard
            push_object(&mut bytes, "Artboard", |bytes| {
                push_string(bytes, "Artboard", "name", "stage");
                push_f32(bytes, "Artboard", "width", 200.0);
                push_f32(bytes, "Artboard", "height", 120.0);
            });
            // 1: Node "group_a" (holds plain Shape rect)
            push_object(&mut bytes, "Node", |bytes| {
                push_string(bytes, "Node", "name", "group_a");
                push_uint(bytes, "Node", "parentId", 0);
            });
            // 2: Shape under group_a
            push_object(&mut bytes, "Shape", |bytes| {
                push_uint(bytes, "Shape", "parentId", 1);
                push_f32(bytes, "Shape", "x", 50.0);
                push_f32(bytes, "Shape", "y", 30.0);
            });
            // 3: Rectangle under Shape
            push_object(&mut bytes, "Rectangle", |bytes| {
                push_uint(bytes, "Rectangle", "parentId", 2);
                push_f32(bytes, "Rectangle", "width", 100.0);
                push_f32(bytes, "Rectangle", "height", 60.0);
            });
            // 4: Fill under Shape
            push_object(&mut bytes, "Fill", |bytes| {
                push_uint(bytes, "Fill", "parentId", 2);
            });
            // 5: SolidColor under Fill
            push_object(&mut bytes, "SolidColor", |bytes| {
                push_uint(bytes, "SolidColor", "parentId", 4);
                push_color(bytes, "SolidColor", "colorValue", 0xffff_ffff);
            });
            // 6: Node "group_b" (holds ScriptedDrawable + ScriptInputImage)
            push_object(&mut bytes, "Node", |bytes| {
                push_string(bytes, "Node", "name", "group_b");
                push_uint(bytes, "Node", "parentId", 0);
            });
            // 7: ScriptedDrawable under group_b
            push_object(&mut bytes, "ScriptedDrawable", |bytes| {
                push_string(bytes, "ScriptedDrawable", "name", "canvas");
                push_uint(bytes, "ScriptedDrawable", "parentId", 6);
                push_uint(bytes, "ScriptedDrawable", "scriptAssetId", 2);
            });
            // 8: ScriptInputImage under ScriptedDrawable
            push_raw_object(&mut bytes, SCRIPT_INPUT_IMAGE_KIND, |bytes| {
                push_uint(bytes, "Component", "parentId", 7);
                push_string(bytes, "Component", "name", "art");
                push_raw_uint(bytes, SCRIPT_INPUT_IMAGE_ASSET_ID, 0);
            });
            // 9: LayerMask on either group_b (content role) or group_a (source role)
            let (mask_parent, mask_source) = if script_as_source { (1, 6) } else { (6, 1) };
            push_object(&mut bytes, "LayerMask", |bytes| {
                push_uint(bytes, "LayerMask", "parentId", mask_parent);
                push_uint(bytes, "LayerMask", "sourceId", mask_source);
            });
            bytes
        };

        for (role, script_as_source) in [("content", false), ("source", true)] {
            let bytes = build_masked_file(script_as_source);
            let mut factory = PersistentFactory::new(MaskFactory::new());
            let vm = RuntimeScriptingVmHandle::new(Box::new(
                ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).expect("vm"),
            ));
            let file = File::import(
                &bytes,
                RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
                None,
                None,
                Some(vm),
            )
            .expect("masked scripted file imports");
            let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard");

            let draw = |factory: &mut PersistentFactory<MaskFactory>| -> String {
                board.native_handle().advance_default(1.0 / 60.0);
                factory.borrow_mut().inner.clear();
                let mut renderer = factory.borrow().inner.make_renderer();
                board.native_handle().draw(&mut renderer);
                factory.borrow().combined_canvas_streams()
            };

            // Frame 1: LayerMask rasterizes content + source canvases with initial 8x6 picture.
            let initial = draw(&mut factory);
            let count_after_initial = factory.borrow().rasterize_count.get();
            assert_eq!(
                count_after_initial, 2,
                "{role}: LayerMask must rasterize both canvases on frame 1"
            );
            assert!(
                initial.contains("drawImage image={id=1,width=8,height=6"),
                "{role}: initial mask canvas must hold 8x6 picture: {initial}"
            );

            // Frame 2 with no change: LayerMask must reuse its cached canvases.
            let _ = draw(&mut factory);
            assert_eq!(
                factory.borrow().rasterize_count.get(),
                count_after_initial,
                "{role}: steady LayerMask must keep its cached canvases"
            );

            // Replace ImageAsset 0's RenderImage via set_render_image_occurrence.
            let asset0 = file.with_file(|file| file.asset(0)).expect("ImageAsset 0");
            let replacement: Rc<dyn RenderImage> = Rc::from(
                factory
                    .borrow_mut()
                    .decode_image(&png_bytes(12, 9))
                    .expect("decode replacement png"),
            );
            ImageAsset::set_render_image_occurrence(&asset0, Some(replacement));

            let after_replace = draw(&mut factory);
            let count_after_replace = factory.borrow().rasterize_count.get();
            assert!(
                count_after_replace > count_after_initial,
                "{role}: replacing ImageAsset picture must re-rasterize owning LayerMask \
                 (before={count_after_initial}, after={count_after_replace})"
            );
            assert!(
                after_replace.contains("drawImage image={id=1,width=12,height=9"),
                "{role}: LayerMask must show replaced 12x9 picture instead of stale 8x6: {after_replace}"
            );

            // Decode into borrowed asset + notify via decoded_async (browser async path).
            let runtime_factory =
                RuntimeFactoryHandle::from_factory(&mut factory).expect("runtime factory");
            let decoded = asset0
                .with_downcast_mut::<ImageAsset, _>(|asset| {
                    asset.decode(&png_bytes(20, 14), &runtime_factory)
                })
                .expect("live ImageAsset");
            assert!(decoded);
            ImageAsset::decoded_async(&asset0);

            let after_async = draw(&mut factory);
            let count_after_async = factory.borrow().rasterize_count.get();
            assert!(
                count_after_async > count_after_replace,
                "{role}: decoded_async must re-rasterize owning LayerMask \
                 (before={count_after_replace}, after={count_after_async})"
            );
            assert!(
                after_async.contains("drawImage image={id=1,width=20,height=14"),
                "{role}: LayerMask must show async-decoded 20x14 picture: {after_async}"
            );

            // Direct ScriptInputImage::set_asset_id_handle to Asset 1 (16x10).
            let input = board.object_handle(8).expect("ScriptInputImage 8");
            assert!(ScriptInputImage::set_asset_id_handle(&input, 1));

            let after_swap = draw(&mut factory);
            let count_after_swap = factory.borrow().rasterize_count.get();
            assert!(
                count_after_swap > count_after_async,
                "{role}: ScriptInputImage::set_asset_id_handle must re-rasterize owning LayerMask \
                 (before={count_after_async}, after={count_after_swap})"
            );
            assert!(
                after_swap.contains("drawImage image={id=1,width=16,height=10"),
                "{role}: LayerMask must show swapped 16x10 picture: {after_swap}"
            );
        }
    }

    #[test]
    fn video_input_present_invalidates_owning_layer_mask() {
        use nuxie_render_api::{Factory, RenderImage};
        use nuxie_runtime::video::Video;
        use std::rc::Rc;

        const MASKED_VIDEO_SCRIPT: &str = r#"
return function(_context)
    local sampler = ImageSampler("clamp", "clamp", "nearest")
    return {
        clip = nil,
        picture = nil,
        init = function(self)
            if self.clip ~= nil then
                self.clip:play()
                self.picture = self.clip:image()
            end
            return true
        end,
        draw = function(self, renderer)
            if self.picture ~= nil and self.picture.width > 0 then
                renderer:drawImage(self.picture, sampler, "srcOver", 1.0)
            end
        end,
    }
end
"#;

        let build_masked_file = |script_as_source: bool| -> Vec<u8> {
            let script_payload = compile_script_payload(MASKED_VIDEO_SCRIPT);
            let mut bytes = b"RIVE".to_vec();
            push_var_uint(&mut bytes, 7);
            push_var_uint(&mut bytes, 0);
            push_var_uint(&mut bytes, 991);
            push_var_uint(&mut bytes, 0);
            push_object(&mut bytes, "Backboard", |_| {});
            // Asset 0: VideoAsset
            push_object(&mut bytes, "VideoAsset", |bytes| {
                push_uint(bytes, "VideoAsset", "assetId", 0);
                push_string(bytes, "VideoAsset", "name", "reel");
            });
            push_object(&mut bytes, "FileAssetContents", |bytes| {
                push_blob(bytes, "FileAssetContents", "bytes", b"fake-mp4-reel");
            });
            // Asset 1: ScriptAsset
            push_object(&mut bytes, "ScriptAsset", |bytes| {
                push_uint(bytes, "ScriptAsset", "assetId", 1);
                push_string(bytes, "ScriptAsset", "name", "masked_video");
            });
            push_object(&mut bytes, "FileAssetContents", |bytes| {
                push_blob(bytes, "FileAssetContents", "bytes", &script_payload);
            });
            // 0: Artboard
            push_object(&mut bytes, "Artboard", |bytes| {
                push_string(bytes, "Artboard", "name", "stage");
                push_f32(bytes, "Artboard", "width", 200.0);
                push_f32(bytes, "Artboard", "height", 120.0);
            });
            // 1: Node "group_a" (plain Shape rect)
            push_object(&mut bytes, "Node", |bytes| {
                push_string(bytes, "Node", "name", "group_a");
                push_uint(bytes, "Node", "parentId", 0);
            });
            // 2: Shape under group_a
            push_object(&mut bytes, "Shape", |bytes| {
                push_uint(bytes, "Shape", "parentId", 1);
                push_f32(bytes, "Shape", "x", 50.0);
                push_f32(bytes, "Shape", "y", 30.0);
            });
            // 3: Rectangle under Shape
            push_object(&mut bytes, "Rectangle", |bytes| {
                push_uint(bytes, "Rectangle", "parentId", 2);
                push_f32(bytes, "Rectangle", "width", 100.0);
                push_f32(bytes, "Rectangle", "height", 60.0);
            });
            // 4: Fill under Shape
            push_object(&mut bytes, "Fill", |bytes| {
                push_uint(bytes, "Fill", "parentId", 2);
            });
            // 5: SolidColor under Fill
            push_object(&mut bytes, "SolidColor", |bytes| {
                push_uint(bytes, "SolidColor", "parentId", 4);
                push_color(bytes, "SolidColor", "colorValue", 0xffff_ffff);
            });
            // 6: Node "group_b" (ScriptedDrawable + ScriptInputVideo)
            push_object(&mut bytes, "Node", |bytes| {
                push_string(bytes, "Node", "name", "group_b");
                push_uint(bytes, "Node", "parentId", 0);
            });
            // 7: ScriptedDrawable under group_b
            push_object(&mut bytes, "ScriptedDrawable", |bytes| {
                push_string(bytes, "ScriptedDrawable", "name", "canvas");
                push_uint(bytes, "ScriptedDrawable", "parentId", 6);
                push_uint(bytes, "ScriptedDrawable", "scriptAssetId", 1);
            });
            // 8: ScriptInputVideo under ScriptedDrawable
            push_raw_object(&mut bytes, SCRIPT_INPUT_VIDEO_KIND, |bytes| {
                push_uint(bytes, "Component", "parentId", 7);
                push_string(bytes, "Component", "name", "clip");
                push_raw_uint(bytes, SCRIPT_INPUT_VIDEO_ASSET_ID, 0);
            });
            // 9: LayerMask on either group_b (content role) or group_a (source role)
            let (mask_parent, mask_source) = if script_as_source { (1, 6) } else { (6, 1) };
            push_object(&mut bytes, "LayerMask", |bytes| {
                push_uint(bytes, "LayerMask", "parentId", mask_parent);
                push_uint(bytes, "LayerMask", "sourceId", mask_source);
            });
            bytes
        };

        for (role, script_as_source) in [("content", false), ("source", true)] {
            let bytes = build_masked_file(script_as_source);
            let mut factory = PersistentFactory::new(MaskFactory::new());
            let vm = RuntimeScriptingVmHandle::new(Box::new(
                ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).expect("vm"),
            ));
            let file = File::import(
                &bytes,
                RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
                None,
                None,
                Some(vm),
            )
            .expect("masked scripted video file imports");
            let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard");

            let draw = |factory: &mut PersistentFactory<MaskFactory>| -> String {
                board.native_handle().advance_default(1.0 / 60.0);
                factory.borrow_mut().inner.clear();
                let mut renderer = factory.borrow().inner.make_renderer();
                board.native_handle().draw(&mut renderer);
                factory.borrow().combined_canvas_streams()
            };

            let videos = artboard_video_handles(&board.native_handle());
            assert_eq!(videos.len(), 1, "{role}: expected one hidden Video");
            let video = videos[0].clone();

            // Present initial 12x8 frame and rasterize the LayerMask.
            let frame_1: Rc<dyn RenderImage> = Rc::from(
                factory
                    .borrow_mut()
                    .decode_image(&png_bytes(12, 8))
                    .expect("frame 1"),
            );
            video
                .with_downcast_mut::<Video, _>(|v| {
                    v.playback.opened(0, 5.0);
                    assert!(v.present(0, frame_1, 0.0));
                })
                .expect("live video");

            let initial = draw(&mut factory);
            let count_after_initial = factory.borrow().rasterize_count.get();
            assert_eq!(
                count_after_initial, 2,
                "{role}: LayerMask must rasterize both canvases on frame 1"
            );
            assert!(
                initial.contains("drawImage image={id=1,width=12,height=8"),
                "{role}: initial mask canvas must hold 12x8 video frame: {initial}"
            );

            // Steady frame with no new video frame must reuse cached mask canvases.
            let _ = draw(&mut factory);
            assert_eq!(
                factory.borrow().rasterize_count.get(),
                count_after_initial,
                "{role}: steady LayerMask must reuse cached canvases"
            );

            // Present a second decoded frame with the SAME dimensions (12x8).
            // Must invalidate owning LayerMask without any RefCell borrow panic.
            let frame_2_same_size: Rc<dyn RenderImage> = Rc::from(
                factory
                    .borrow_mut()
                    .decode_image(&png_bytes(12, 8))
                    .expect("frame 2"),
            );
            video
                .with_downcast_mut::<Video, _>(|v| {
                    assert!(v.present(0, frame_2_same_size, 0.25));
                })
                .expect("live video");

            let _ = draw(&mut factory);
            let count_after_same_size = factory.borrow().rasterize_count.get();
            assert!(
                count_after_same_size > count_after_initial,
                "{role}: presenting a same-size decoded video frame must re-rasterize owning LayerMask \
                 (before={count_after_initial}, after={count_after_same_size})"
            );

            // Present a third decoded frame with updated 20x14 dimensions.
            let frame_3: Rc<dyn RenderImage> = Rc::from(
                factory
                    .borrow_mut()
                    .decode_image(&png_bytes(20, 14))
                    .expect("frame 3"),
            );
            video
                .with_downcast_mut::<Video, _>(|v| {
                    assert!(v.present(0, frame_3, 0.5));
                })
                .expect("live video");

            let after_frame_3 = draw(&mut factory);
            let count_after_frame_3 = factory.borrow().rasterize_count.get();
            assert!(
                count_after_frame_3 > count_after_same_size,
                "{role}: presenting a new decoded video frame must re-rasterize owning LayerMask \
                 (before={count_after_same_size}, after={count_after_frame_3})"
            );
            assert!(
                after_frame_3.contains("drawImage image={id=1,width=20,height=14"),
                "{role}: LayerMask must show updated 20x14 video frame instead of stale 12x8: {after_frame_3}"
            );

            // A stale/rejected generation must NOT needlessly invalidate the LayerMask.
            let stale_frame: Rc<dyn RenderImage> = Rc::from(
                factory
                    .borrow_mut()
                    .decode_image(&png_bytes(4, 4))
                    .expect("stale frame"),
            );
            video
                .with_downcast_mut::<Video, _>(|v| {
                    assert!(!v.present(99, stale_frame, 0.75));
                })
                .expect("live video");
            let _ = draw(&mut factory);
            assert_eq!(
                factory.borrow().rasterize_count.get(),
                count_after_frame_3,
                "{role}: rejected video frame must not invalidate owning LayerMask"
            );

            // Clearing the active frame back to poster/blank must invalidate the LayerMask.
            video
                .with_downcast_mut::<Video, _>(|v| {
                    v.clear_frame();
                })
                .expect("live video");
            let after_clear = draw(&mut factory);
            let count_after_clear = factory.borrow().rasterize_count.get();
            assert!(
                count_after_clear > count_after_frame_3,
                "{role}: clear_frame must re-rasterize owning LayerMask \
                 (before={count_after_frame_3}, after={count_after_clear})"
            );
            assert!(
                !after_clear.contains("drawImage image={id=1,width=20,height=14"),
                "{role}: cleared video frame must not linger in cached LayerMask: {after_clear}"
            );
        }
    }

    #[test]
    fn imported_media_inputs_attach_to_non_component_converter_and_no_duplicates_on_component() {
        use nuxie_render_api::{Factory, RenderImage};
        use nuxie_runtime::script_input_media::{ScriptInputImage, ScriptInputVideo};
        use nuxie_runtime::source::{
            assets::{image_asset::ImageAsset, script_asset::ScriptInputBehavior},
            data_bind::{
                data_context::{DataContext, RuntimeDataContextHandle},
                data_values::data_value_string::DataValueString,
            },
            generated::core_registry::CoreRegistry,
            scripted::{
                scripted_data_converter::ScriptedDataConverter, scripted_drawable::ScriptedDrawable,
            },
        };
        use std::rc::Rc;

        const CONVERTER_MEDIA_SCRIPT: &str = r#"
return function(_context)
    return {
        art = nil,
        clip = nil,
        convert = function(self, _input)
            local img = "nil"
            if self.art ~= nil then
                img = tostring(self.art.width) .. "x" .. tostring(self.art.height)
            end
            local vid = (self.clip ~= nil) and "live" or "nil"
            local out = DataValue.string()
            out.value = img .. "|" .. vid
            return out
        end,
    }
end
"#;

        let converter_payload = compile_script_payload(CONVERTER_MEDIA_SCRIPT);
        let drawable_payload = compile_script_payload(IMAGE_INPUT_SCRIPT);
        let mut bytes = b"RIVE".to_vec();
        push_var_uint(&mut bytes, 7);
        push_var_uint(&mut bytes, 0);
        push_var_uint(&mut bytes, 991);
        push_var_uint(&mut bytes, 0);
        push_object(&mut bytes, "Backboard", |_| {});
        // Asset 0: ImageAsset 8x6
        push_object(&mut bytes, "ImageAsset", |bytes| {
            push_uint(bytes, "ImageAsset", "assetId", 0);
            push_string(bytes, "ImageAsset", "name", "portrait");
            push_f32(bytes, "ImageAsset", "width", 8.0);
            push_f32(bytes, "ImageAsset", "height", 6.0);
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", &png_bytes(8, 6));
        });
        // Asset 1: ImageAsset 16x10
        push_object(&mut bytes, "ImageAsset", |bytes| {
            push_uint(bytes, "ImageAsset", "assetId", 1);
            push_string(bytes, "ImageAsset", "name", "banner");
            push_f32(bytes, "ImageAsset", "width", 16.0);
            push_f32(bytes, "ImageAsset", "height", 10.0);
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", &png_bytes(16, 10));
        });
        // Asset 2: VideoAsset 0
        push_object(&mut bytes, "VideoAsset", |bytes| {
            push_uint(bytes, "VideoAsset", "assetId", 2);
            push_string(bytes, "VideoAsset", "name", "reel");
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", b"fake-mp4-reel");
        });
        // Asset 3: VideoAsset 1
        push_object(&mut bytes, "VideoAsset", |bytes| {
            push_uint(bytes, "VideoAsset", "assetId", 3);
            push_string(bytes, "VideoAsset", "name", "trailer");
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", b"fake-mp4-trailer");
        });
        // Asset 4: ScriptAsset for ScriptedDataConverter
        push_object(&mut bytes, "ScriptAsset", |bytes| {
            push_uint(bytes, "ScriptAsset", "assetId", 4);
            push_string(bytes, "ScriptAsset", "name", "media_converter");
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", &converter_payload);
        });
        // Asset 5: ScriptAsset for ScriptedDrawable
        push_object(&mut bytes, "ScriptAsset", |bytes| {
            push_uint(bytes, "ScriptAsset", "assetId", 5);
            push_string(bytes, "ScriptAsset", "name", "media_drawable");
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", &drawable_payload);
        });

        // Non-component ScriptedDataConverter with imported ScriptInputImage + ScriptInputVideo.
        push_object(&mut bytes, "ScriptedDataConverter", |bytes| {
            push_uint(bytes, "ScriptedDataConverter", "scriptAssetId", 4);
        });
        push_raw_object(&mut bytes, SCRIPT_INPUT_IMAGE_KIND, |bytes| {
            push_uint(bytes, "Component", "parentId", 0);
            push_string(bytes, "Component", "name", "art");
            push_raw_uint(bytes, SCRIPT_INPUT_IMAGE_ASSET_ID, 0);
        });
        push_raw_object(&mut bytes, SCRIPT_INPUT_VIDEO_KIND, |bytes| {
            push_uint(bytes, "Component", "parentId", 0);
            push_string(bytes, "Component", "name", "clip");
            push_raw_uint(bytes, SCRIPT_INPUT_VIDEO_ASSET_ID, 2);
        });

        // Component-backed ScriptedDrawable with imported ScriptInputImage + ScriptInputVideo.
        push_object(&mut bytes, "Artboard", |bytes| {
            push_string(bytes, "Artboard", "name", "stage");
            push_f32(bytes, "Artboard", "width", 100.0);
            push_f32(bytes, "Artboard", "height", 100.0);
        });
        push_object(&mut bytes, "ScriptedDrawable", |bytes| {
            push_string(bytes, "ScriptedDrawable", "name", "canvas");
            push_uint(bytes, "ScriptedDrawable", "parentId", 0);
            push_uint(bytes, "ScriptedDrawable", "scriptAssetId", 5);
        });
        push_raw_object(&mut bytes, SCRIPT_INPUT_IMAGE_KIND, |bytes| {
            push_uint(bytes, "Component", "parentId", 1);
            push_string(bytes, "Component", "name", "art");
            push_raw_uint(bytes, SCRIPT_INPUT_IMAGE_ASSET_ID, 0);
        });
        push_raw_object(&mut bytes, SCRIPT_INPUT_VIDEO_KIND, |bytes| {
            push_uint(bytes, "Component", "parentId", 1);
            push_string(bytes, "Component", "name", "clip");
            push_raw_uint(bytes, SCRIPT_INPUT_VIDEO_ASSET_ID, 2);
        });

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let vm = RuntimeScriptingVmHandle::new(Box::new(
            ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).expect("vm"),
        ));
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            Some(vm),
        )
        .expect("file with converter + drawable media inputs imports");

        // 1) Non-component ScriptedDataConverter registers both imported media inputs once.
        let source_converter = file
            .with_file(|file| file.testing_data_converters().first().cloned())
            .expect("imported ScriptedDataConverter");
        let source_props = source_converter
            .with_downcast::<ScriptedDataConverter, _>(|c| c.properties.clone())
            .expect("live converter");
        assert_eq!(
            source_props.len(),
            2,
            "ScriptedDataConverter must register both imported media inputs via ScriptedObjectImporter"
        );
        assert_eq!(
            source_props[0]
                .with_downcast::<ScriptInputImage, _>(|i| i.script_input().scripted_object()),
            Some(Some(source_converter.clone())),
            "imported ScriptInputImage must point back to ScriptedDataConverter"
        );
        assert_eq!(
            source_props[1]
                .with_downcast::<ScriptInputVideo, _>(|i| i.script_input().scripted_object()),
            Some(Some(source_converter.clone())),
            "imported ScriptInputVideo must point back to ScriptedDataConverter"
        );

        let convert_string = |converter: &nuxie_runtime::source::core::CoreHandle| -> String {
            let output = ScriptedDataConverter::convert_handle(
                converter,
                &DataValueString::default(),
                false,
            );
            output
                .as_any()
                .downcast_ref::<DataValueString>()
                .expect("converter returns DataValueString")
                .value()
                .to_owned()
        };

        // Clone, bind, and hydrate: ScriptInputImage resolves 8x6, while
        // ScriptInputVideo does not allocate an undiscoverable hidden Video on
        // a non-artboard converter.
        let cloned_converter = source_converter
            .clone_occurrence()
            .expect("clone ScriptedDataConverter");
        let cloned_props = cloned_converter
            .with_downcast::<ScriptedDataConverter, _>(|c| c.properties.clone())
            .expect("cloned converter");
        assert_eq!(
            cloned_props.len(),
            2,
            "cloned ScriptedDataConverter must retain both media inputs without loss or duplication"
        );
        let converter_arena = cloned_converter.retain_arena().expect("converter arena");
        let arena_len_before_bind = converter_arena.len();
        let context = RuntimeDataContextHandle::new(DataContext::new(None));
        ScriptedDataConverter::bind_from_context_occurrence(&cloned_converter, context, None);
        assert_eq!(
            convert_string(&cloned_converter),
            "8x6|nil",
            "ScriptedDataConverter must receive non-nil self.art (8x6) and nil for non-artboard self.clip"
        );
        assert!(
            cloned_props[1]
                .with_downcast::<ScriptInputVideo, _>(|i| i.playback_video())
                .flatten()
                .is_none(),
            "non-artboard ScriptInputVideo must not allocate an undiscoverable hidden Video"
        );
        assert_eq!(
            converter_arena.len(),
            arena_len_before_bind,
            "binding a converter with ScriptInputVideo must not allocate extra hidden arena slots"
        );

        // Swapping ScriptInputImage.assetId via CoreRegistry::set_uint_handle
        // must resolve valid ImageAssets from File (not turn self.art into nil).
        assert!(CoreRegistry::set_uint_handle(
            &cloned_props[0],
            i32::from(SCRIPT_INPUT_IMAGE_ASSET_ID),
            1,
        ));
        assert_eq!(
            convert_string(&cloned_converter),
            "16x10|nil",
            "set_asset_id_handle on converter ScriptInputImage must swap to ImageAsset 1 (16x10)"
        );
        // Same-ID set is a no-op.
        assert!(ScriptInputImage::set_asset_id_handle(&cloned_props[0], 1));
        assert_eq!(convert_string(&cloned_converter), "16x10|nil");
        // Live asset replacement on newly bound ImageAsset 1 propagates to self.art.
        let asset1 = file.with_file(|file| file.asset(1)).expect("ImageAsset 1");
        let replaced_img: Rc<dyn RenderImage> = Rc::from(
            factory
                .borrow_mut()
                .decode_image(&png_bytes(24, 18))
                .expect("replacement png"),
        );
        ImageAsset::set_render_image_occurrence(&asset1, Some(replaced_img));
        assert_eq!(
            convert_string(&cloned_converter),
            "24x18|nil",
            "swapped converter ScriptInputImage must stay attached for live ImageAsset updates"
        );
        // Wrong asset type (VideoAsset 2) and out-of-range ID both clear self.art to nil.
        assert!(ScriptInputImage::set_asset_id_handle(&cloned_props[0], 2));
        assert_eq!(convert_string(&cloned_converter), "nil|nil");
        assert!(ScriptInputImage::set_asset_id_handle(&cloned_props[0], 999));
        assert_eq!(convert_string(&cloned_converter), "nil|nil");
        // Swapping back from invalid ID to valid ImageAsset 0 restores self.art.
        assert!(ScriptInputImage::set_asset_id_handle(&cloned_props[0], 0));
        assert_eq!(
            convert_string(&cloned_converter),
            "8x6|nil",
            "swapping converter ScriptInputImage back from invalid ID to ImageAsset 0 must restore 8x6"
        );

        // Swapping ScriptInputVideo.assetId on a converter updates asset metadata
        // without allocating or leaking any hidden Video slot.
        let asset3 = file.with_file(|file| file.asset(3)).expect("VideoAsset 3");
        assert!(ScriptInputVideo::set_asset_id_handle(&cloned_props[1], 3));
        assert_eq!(
            cloned_props[1].with_downcast::<ScriptInputVideo, _>(|i| (i.asset_id(), i.asset())),
            Some((3, Some(asset3)))
        );
        assert!(
            cloned_props[1]
                .with_downcast::<ScriptInputVideo, _>(|i| i.playback_video())
                .flatten()
                .is_none()
        );
        assert_eq!(
            converter_arena.len(),
            arena_len_before_bind,
            "swapping converter ScriptInputVideo.assetId must not allocate or leak arena slots"
        );
        assert!(ScriptInputVideo::set_asset_id_handle(&cloned_props[1], 999));
        assert_eq!(
            cloned_props[1].with_downcast::<ScriptInputVideo, _>(|i| (i.asset_id(), i.asset())),
            Some((999, None))
        );

        // Unbinding and mutating assetId remains safe before removal.
        ScriptedDataConverter::unbind_occurrence(&cloned_converter);
        assert!(ScriptInputImage::set_asset_id_handle(&cloned_props[0], 1));
        assert_eq!(
            cloned_props[0].with_downcast::<ScriptInputImage, _>(|i| i.asset()),
            Some(Some(asset1))
        );
        assert!(cloned_converter.remove_occurrence());

        // 2) Component-backed ScriptedDrawable still registers both media inputs ONCE (no duplicates)
        // on both the source artboard and its live ArtboardInstance clone, and owns a discoverable
        // hidden Video on the live artboard instance.
        let source_artboard = file
            .with_file(|file| file.artboard())
            .expect("source artboard");
        let source_drawable = source_artboard
            .with_downcast::<Artboard, _>(|board| board.objects().get(1).cloned().flatten())
            .flatten()
            .expect("source ScriptedDrawable");
        let source_drawable_props = source_drawable
            .with_downcast::<ScriptedDrawable, _>(|d| d.properties.clone())
            .expect("source drawable props");
        assert_eq!(
            source_drawable_props.len(),
            2,
            "source ScriptedDrawable must register each imported media input exactly once"
        );

        let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard instance");
        let instance_drawable = board.object_handle(1).expect("instance ScriptedDrawable");
        let instance_drawable_props = instance_drawable
            .with_downcast::<ScriptedDrawable, _>(|d| d.properties.clone())
            .expect("instance drawable props");
        assert_eq!(
            instance_drawable_props.len(),
            2,
            "instanced ScriptedDrawable must register each imported media input exactly once"
        );
        assert_eq!(
            artboard_video_handles(&board.native_handle()).len(),
            1,
            "artboard-owned ScriptInputVideo must expose one discoverable hidden Video"
        );
    }

    fn push_solid_card_artboard(
        bytes: &mut Vec<u8>,
        name: &str,
        width: f32,
        height: f32,
        color: u32,
    ) {
        push_object(bytes, "Artboard", |bytes| {
            push_string(bytes, "Artboard", "name", name);
            push_f32(bytes, "Artboard", "width", width);
            push_f32(bytes, "Artboard", "height", height);
        });
        push_object(bytes, "Shape", |bytes| {
            push_uint(bytes, "Shape", "parentId", 0);
        });
        push_object(bytes, "Rectangle", |bytes| {
            push_uint(bytes, "Rectangle", "parentId", 1);
            push_f32(bytes, "Rectangle", "width", width);
            push_f32(bytes, "Rectangle", "height", height);
        });
        push_object(bytes, "Fill", |bytes| {
            push_uint(bytes, "Fill", "parentId", 1);
        });
        push_object(bytes, "SolidColor", |bytes| {
            push_uint(bytes, "SolidColor", "parentId", 3);
            push_color(bytes, "SolidColor", "colorValue", color);
        });
    }

    fn artboard_input_scripted_file(script_source: &str, include_loop_board: bool) -> Vec<u8> {
        let script_payload = compile_script_payload(script_source);
        let mut bytes = b"RIVE".to_vec();
        push_var_uint(&mut bytes, 7);
        push_var_uint(&mut bytes, 0);
        push_var_uint(&mut bytes, 991);
        push_var_uint(&mut bytes, 0);
        push_object(&mut bytes, "Backboard", |_| {});
        push_object(&mut bytes, "ScriptAsset", |bytes| {
            push_uint(bytes, "ScriptAsset", "assetId", 0);
            push_string(bytes, "ScriptAsset", "name", "host");
        });
        push_object(&mut bytes, "FileAssetContents", |bytes| {
            push_blob(bytes, "FileAssetContents", "bytes", &script_payload);
        });
        // Artboard 0: stage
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
            push_uint(bytes, "LayoutCssStyle", "widthKind", 1);
            push_f32(bytes, "LayoutCssStyle", "width", 200.0);
            push_uint(bytes, "LayoutCssStyle", "heightKind", 1);
            push_f32(bytes, "LayoutCssStyle", "height", 120.0);
        });
        // Artboard 1: card_a (40x30, red)
        push_solid_card_artboard(&mut bytes, "card_a", 40.0, 30.0, 0xffff_0000);
        // Artboard 2: card_b (80x50, blue)
        push_solid_card_artboard(&mut bytes, "card_b", 80.0, 50.0, 0xff00_00ff);
        if include_loop_board {
            // Artboard 3: loop (self-referencing ScriptInputArtboard -> index 3)
            push_object(&mut bytes, "Artboard", |bytes| {
                push_string(bytes, "Artboard", "name", "loop");
                push_f32(bytes, "Artboard", "width", 40.0);
                push_f32(bytes, "Artboard", "height", 30.0);
            });
            push_object(&mut bytes, "Shape", |bytes| {
                push_uint(bytes, "Shape", "parentId", 0);
            });
            push_object(&mut bytes, "Rectangle", |bytes| {
                push_uint(bytes, "Rectangle", "parentId", 1);
                push_f32(bytes, "Rectangle", "width", 40.0);
                push_f32(bytes, "Rectangle", "height", 30.0);
            });
            push_object(&mut bytes, "Fill", |bytes| {
                push_uint(bytes, "Fill", "parentId", 1);
            });
            push_object(&mut bytes, "SolidColor", |bytes| {
                push_uint(bytes, "SolidColor", "parentId", 3);
                push_color(bytes, "SolidColor", "colorValue", 0xff00_ff00);
            });
            push_object(&mut bytes, "ScriptedDrawable", |bytes| {
                push_uint(bytes, "ScriptedDrawable", "parentId", 0);
                push_uint(bytes, "ScriptedDrawable", "scriptAssetId", 0);
            });
            push_object(&mut bytes, "ScriptInputArtboard", |bytes| {
                push_uint(bytes, "ScriptInputArtboard", "parentId", 5);
                push_string(bytes, "ScriptInputArtboard", "name", "card");
                push_uint(bytes, "ScriptInputArtboard", "artboardId", 3);
            });
        }
        bytes
    }

    #[test]
    fn script_input_artboard_command_create_rebind_clear_and_instance() {
        const SCRIPT: &str = r#"
type Host = {
    card: Input<Artboard>,
    initCount: number,
    inst: Artboard?,
}

local function syncInstance(self: Host)
    if self.card ~= nil then
        local inst = self.card:instance()
        inst:advance(0)
        self.inst = inst
    else
        self.inst = nil
    end
end

function init(self: Host): boolean
    self.initCount = self.initCount + 1
    syncInstance(self)
    return true
end

function update(self: Host)
    syncInstance(self)
end

function draw(self: Host, renderer: Renderer)
    if self.card == nil or self.inst == nil then
        return
    end
    self.inst:draw(renderer)
    local marker = Path.new()
    local w = self.initCount * 100 + self.card.width
    marker:moveTo(Vector.xy(0, 0))
    marker:lineTo(Vector.xy(w, 0))
    marker:lineTo(Vector.xy(w, self.card.height))
    marker:close()
    local paint = Paint.with({ style = 'fill', color = Color.rgba(0x12, 0x34, 0x56, 0xff) })
    renderer:drawPath(marker, paint)
end

return function(): Node<Host>
    return {
        card = late(),
        initCount = 0,
        inst = nil,
        init = init,
        update = update,
        draw = draw,
    }
end
"#;
        let bytes = artboard_input_scripted_file(SCRIPT, false);
        let mut page = ScriptedPage::open(&bytes);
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
                value: CommandValue::Asset("host".into()),
            },
            Command::Create {
                id: 4,
                kind: kind("ScriptInputArtboard"),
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
                property: key("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("card_a".into()),
            },
        ];
        page.apply(build).expect("create applies");
        let stream_a = page.draw_stream();
        assert!(
            stream_a.contains("ffff0000"),
            "card_a red fill should draw: {stream_a}"
        );
        assert!(
            stream_a.contains("140,0"),
            "initCount=1 + card_a width=40 marker expected: {stream_a}"
        );
        assert!(!stream_a.contains("ff0000ff"));

        // Live rebind card_a -> card_b: no rebuild, init does NOT re-run.
        let rebind = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("card_b".into()),
            }])
            .expect("rebind applies");
        assert!(!rebind.rebuilt);
        assert_eq!(rebind.written, 1);
        let stream_b = page.draw_stream();
        assert!(
            stream_b.contains("ff0000ff"),
            "card_b blue fill should draw: {stream_b}"
        );
        assert!(
            stream_b.contains("180,0"),
            "initCount must remain 1 + card_b width=80 marker expected: {stream_b}"
        );
        assert!(!stream_b.contains("ffff0000"));

        // Live clear via Asset(""): Lua sees self.card == nil and draws nothing.
        let clear = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset(String::new()),
            }])
            .expect("clear applies");
        assert!(!clear.rebuilt);
        assert_eq!(clear.written, 1);
        let stream_nil = page.draw_stream();
        assert!(
            !stream_nil.contains("ffff0000")
                && !stream_nil.contains("ff0000ff")
                && !stream_nil.contains("ff123456"),
            "cleared artboard input must draw nothing: {stream_nil}"
        );

        // Live rebind back to card_a: init STILL ran only once.
        let rebind_a = page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("card_a".into()),
            }])
            .expect("rebind back applies");
        assert!(!rebind_a.rebuilt);
        assert_eq!(rebind_a.written, 1);
        let stream_a2 = page.draw_stream();
        assert!(stream_a2.contains("ffff0000"), "{stream_a2}");
        assert!(stream_a2.contains("140,0"), "{stream_a2}");
    }

    #[test]
    fn script_input_artboard_initially_unbound_then_bound_triggers_cold_init_once() {
        const SCRIPT_WITH_INIT: &str = r#"
type Host = {
    tag: Input<number>,
    card: Input<Artboard>,
    initMarker: number,
    inst: Artboard?,
}

function init(self: Host): boolean
    self.initMarker = self.tag * 100 + self.card.width
    local inst = self.card:instance()
    inst:advance(0)
    self.inst = inst
    return true
end

function draw(self: Host, renderer: Renderer)
    if self.inst == nil then
        return
    end
    self.inst:draw(renderer)
    local marker = Path.new()
    marker:moveTo(Vector.xy(0, 0))
    marker:lineTo(Vector.xy(self.initMarker, 0))
    marker:lineTo(Vector.xy(self.initMarker, 10))
    marker:close()
    local paint = Paint.with({ style = 'fill', color = Color.rgba(0x12, 0x34, 0x56, 0xff) })
    renderer:drawPath(marker, paint)
end

return function(): Node<Host>
    return {
        tag = 0,
        card = late(),
        initMarker = 0,
        inst = nil,
        init = init,
        draw = draw,
    }
end
"#;
        const SCRIPT_WITHOUT_INIT: &str = r#"
type Host = {
    tag: Input<number>,
    card: Input<Artboard>,
}

function draw(self: Host, renderer: Renderer)
    if self.card == nil then
        return
    end
    local inst = self.card:instance()
    inst:advance(0)
    inst:draw(renderer)
    local marker = Path.new()
    local w = self.tag * 100 + self.card.width
    marker:moveTo(Vector.xy(0, 0))
    marker:lineTo(Vector.xy(w, 0))
    marker:lineTo(Vector.xy(w, 10))
    marker:close()
    local paint = Paint.with({ style = 'fill', color = Color.rgba(0x12, 0x34, 0x56, 0xff) })
    renderer:drawPath(marker, paint)
end

return function(): Node<Host>
    return {
        tag = 0,
        card = late(),
        draw = draw,
    }
end
"#;

        for (source, tag_val, board_name, expected_color, expected_marker) in [
            (SCRIPT_WITH_INIT, 7.0f32, "card_a", "ffff0000", "740,0"),
            (SCRIPT_WITHOUT_INIT, 3.0f32, "card_b", "ff0000ff", "380,0"),
        ] {
            let bytes = artboard_input_scripted_file(source, false);
            let mut page = ScriptedPage::open(&bytes);
            let build_unbound = vec![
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
                    value: CommandValue::Asset("host".into()),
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
                    value: CommandValue::Text("tag".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputNumber", "propertyValue"),
                    value: CommandValue::Number(tag_val),
                },
                Command::Create {
                    id: 5,
                    kind: kind("ScriptInputArtboard"),
                    parent: Some(ObjectRef::Id(3)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(5),
                    property: key("ScriptInputArtboard", "name"),
                    value: CommandValue::Text("card".into()),
                },
            ];
            page.apply(build_unbound).expect("unbound create applies");
            let before = page.draw_stream();
            assert!(
                !before.contains("ff123456") && !before.contains(expected_color),
                "unbound ScriptInputArtboard must defer hydration/init: {before}"
            );

            // Late bind triggers full initial hydration (tag + card) and init(self) once.
            let bind = page
                .apply(vec![Command::Set {
                    object: ObjectRef::Id(5),
                    property: key("ScriptInputArtboard", "artboardId"),
                    value: CommandValue::Asset(board_name.into()),
                }])
                .expect("late bind applies");
            assert!(!bind.rebuilt);
            assert_eq!(bind.written, 1);
            let after = page.draw_stream();
            assert!(
                after.contains(expected_color),
                "expected {expected_color} after late bind: {after}"
            );
            assert!(
                after.contains(expected_marker),
                "expected marker {expected_marker} after late bind (proving tag + card hydrated): {after}"
            );
        }
    }

    #[test]
    fn script_input_artboard_self_reference_cycle_is_guarded() {
        const SCRIPT: &str = r#"
type Host = {
    card: Input<Artboard>,
}

function draw(self: Host, renderer: Renderer)
    if self.card ~= nil then
        self.card:advance(0)
        self.card:draw(renderer)
    end
end

return function(): Node<Host>
    return {
        card = late(),
        draw = draw,
    }
end
"#;
        let bytes = artboard_input_scripted_file(SCRIPT, true);
        let mut page = ScriptedPage::open(&bytes);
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
                value: CommandValue::Asset("host".into()),
            },
            Command::Create {
                id: 4,
                kind: kind("ScriptInputArtboard"),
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
                property: key("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("loop".into()),
            },
        ];
        page.apply(build)
            .expect("self-referencing target binds without recursion");
        let stream = page.draw_stream();
        assert!(
            stream.contains("ff00ff00"),
            "loop artboard green shape should render once without infinite recursion: {stream}"
        );
    }

    #[test]
    fn empty_surface_zero_riv_component_artboard_commands_move_drop_copy_and_script_instance() {
        use nuxie_runtime::source::file::AssetRegisterError;

        const HOST_SCRIPT: &str = r#"
type Host = {
    scene: Input<Artboard>,
    inst: Artboard?,
}

function init(self: Host, context: Context): boolean
    local _fx = context:shader('fx')
    local inst = self.scene:instance()
    inst:advance(0)
    self.inst = inst
    return true
end

function draw(self: Host, renderer: Renderer)
    if self.inst == nil then
        return
    end
    self.inst:draw(renderer)
    local marker = Path.new()
    marker:moveTo(Vector.xy(0, 0))
    marker:lineTo(Vector.xy(self.scene.width, 0))
    marker:lineTo(Vector.xy(self.scene.width, self.scene.height))
    marker:close()
    local paint = Paint.with({ style = 'fill', color = Color.rgba(0x12, 0x34, 0x56, 0xff) })
    renderer:drawPath(marker, paint)
end

return function(): Node<Host>
    return {
        scene = late(),
        inst = nil,
        init = init,
        draw = draw,
    }
end
"#;

        // 1. Start from File::new_empty_surface — ZERO `.riv` bytes anywhere!
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::new_empty_surface(
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            200.0,
            120.0,
            None,
        );
        let vm = RuntimeScriptingVmHandle::new(Box::new(
            ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).expect("vm"),
        ));
        file.with_file_mut(|f| f.set_scripting_vm(Some(vm.clone())));

        // 2. Register shader + script + empty component artboard "Card" (80x60).
        let shader_payload = minimal_shader_payload("fx");
        let script_payload = compile_script_payload(HOST_SCRIPT);
        let card_index = file.with_file_mut(|f| {
            assert_eq!(
                f.register_empty_artboard("", 80.0, 60.0),
                Err(AssetRegisterError::EmptyName)
            );
            assert_eq!(
                f.register_empty_artboard("Bad", -1.0, 60.0),
                Err(AssetRegisterError::InvalidDimensions)
            );
            assert_eq!(
                f.register_empty_artboard("Bad", f32::NAN, 60.0),
                Err(AssetRegisterError::InvalidDimensions)
            );
            let (shader_idx, is_new) = unsafe {
                f.register_shader_with_host_authorization("fx", &shader_payload)
                    .expect("shader registers")
            };
            assert!(is_new);
            let (script_idx, is_new) = unsafe {
                f.register_script_with_host_authorization("host", &script_payload)
                    .expect("script registers")
            };
            assert!(is_new);
            assert_ne!(shader_idx, script_idx);
            let (idx, is_new) = f
                .register_empty_artboard("Card", 40.0, 30.0)
                .expect("Card registers");
            assert!(is_new);
            // Idempotent re-registration updates dimensions in place.
            assert_eq!(
                f.register_empty_artboard("Card", 80.0, 60.0),
                Ok((idx, false))
            );
            assert_eq!(f.artboard_count(), 2);
            idx as usize
        });
        vm.with_vm_mut(|vm| vm.install_native_file_assets(file.downgrade()))
            .expect("install native file assets");
        File::sync_script_asset(&file, 1).expect("script syncs to VM");

        // 3. Build "Card" entirely via commands: Create red, blue, green boxes,
        //    then Move blue before red and Drop green.
        let card_board = ArtboardInstance::from_native(file.clone(), card_index).expect("Card");
        let mut card_page = ScriptedPage {
            factory: PersistentFactory::new(RecordingFactory::new()),
            _file: file.clone(),
            vm: vm.clone(),
            board: card_board,
            playback: Playback::StaticArtboard,
            player: PagePlayer::default(),
        };
        let make_colored_box =
            |base: u64, parent: ObjectRef, after: Option<ObjectRef>, color: u32| {
                vec![
                    Command::Create {
                        id: base,
                        kind: kind("LayoutComponent"),
                        parent: Some(parent),
                        after,
                    },
                    Command::Create {
                        id: base + 1,
                        kind: kind("LayoutComponentStyle"),
                        parent: Some(ObjectRef::Id(base)),
                        after: None,
                    },
                    Command::Set {
                        object: ObjectRef::Id(base),
                        property: key("LayoutComponent", "styleId"),
                        value: CommandValue::Id(ObjectRef::Id(base + 1)),
                    },
                    Command::Create {
                        id: base + 2,
                        kind: kind("Shape"),
                        parent: Some(ObjectRef::Id(base)),
                        after: Some(ObjectRef::Id(base + 1)),
                    },
                    Command::Create {
                        id: base + 3,
                        kind: kind("Rectangle"),
                        parent: Some(ObjectRef::Id(base + 2)),
                        after: None,
                    },
                    Command::Set {
                        object: ObjectRef::Id(base + 3),
                        property: key("Rectangle", "width"),
                        value: CommandValue::Number(30.0),
                    },
                    Command::Set {
                        object: ObjectRef::Id(base + 3),
                        property: key("Rectangle", "height"),
                        value: CommandValue::Number(20.0),
                    },
                    Command::Create {
                        id: base + 4,
                        kind: kind("Fill"),
                        parent: Some(ObjectRef::Id(base + 2)),
                        after: Some(ObjectRef::Id(base + 3)),
                    },
                    Command::Create {
                        id: base + 5,
                        kind: kind("SolidColor"),
                        parent: Some(ObjectRef::Id(base + 4)),
                        after: None,
                    },
                    Command::Set {
                        object: ObjectRef::Id(base + 5),
                        property: key("SolidColor", "colorValue"),
                        value: CommandValue::Color(color),
                    },
                ]
            };
        let mut build_card = vec![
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
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(11)),
            },
        ];
        build_card.extend(make_colored_box(20, ObjectRef::Id(10), None, 0xffff_0000));
        build_card.extend(make_colored_box(
            30,
            ObjectRef::Id(10),
            Some(ObjectRef::Id(20)),
            0xff00_00ff,
        ));
        build_card.extend(make_colored_box(
            40,
            ObjectRef::Id(10),
            Some(ObjectRef::Id(30)),
            0xff00_ff00,
        ));
        card_page.apply(build_card).expect("Card create applies");
        let before_move = card_page.draw_stream();
        assert!(
            before_move.find("ffff0000").expect("red before move")
                < before_move.find("ff0000ff").expect("blue before move"),
            "before Move, CSS child red (20) must paint before blue (30): {before_move}"
        );
        assert!(
            before_move.contains("ff00ff00"),
            "before Drop, green (40) must paint: {before_move}"
        );

        // Move blue (30) BEFORE red (20), and Drop green (40).
        card_page
            .apply(vec![
                Command::Move {
                    id: ObjectRef::Id(30),
                    parent: ObjectRef::Id(10),
                    after: None,
                },
                Command::Drop {
                    element: ObjectRef::Id(40),
                    exit: None,
                },
            ])
            .expect("Card move + drop applies");
        let after_move = card_page.draw_stream();
        assert!(
            after_move.find("ff0000ff").expect("blue after move")
                < after_move.find("ffff0000").expect("red after move"),
            "after Move, CSS child blue (30) must paint before red (20): {after_move}"
        );
        assert!(
            !after_move.contains("ff00ff00"),
            "after Drop, green (40) must be absent: {after_move}"
        );

        // 4. Direct copyability before commit: command-edited ArtboardInstance
        //    is directly copyable and draws bit-for-bit identically to after_move.
        let direct_copy = card_page
            .board
            .native_handle()
            .instance()
            .expect("command-edited Card instance must be directly copyable");
        direct_copy.advance_default(0.0);
        let copy_factory = PersistentFactory::new(RecordingFactory::new());
        let mut copy_renderer = copy_factory.borrow().make_renderer();
        direct_copy.draw(&mut copy_renderer);
        let direct_stream = copy_factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned();
        assert_eq!(
            direct_stream, after_move,
            "direct copy of command-edited Card must match live Card bit-for-bit"
        );

        // 5. Commit "Card" back into File::artboards[card_index] as a clean source.
        let committed = file.with_file_mut(|f| {
            f.commit_artboard_instance(card_index, &card_page.board.native_handle())
        });
        assert!(committed, "committing command-built Card must succeed");

        // 6. On "main", bind ScriptInputArtboard scene="Card" on a ScriptedDrawable
        //    and let Luau call self.scene:instance(), :advance(0), :draw(renderer).
        let main_board = ArtboardInstance::from_native(file.clone(), 0).expect("main");
        let mut main_page = ScriptedPage {
            factory,
            _file: file,
            vm,
            board: main_board,
            playback: Playback::StaticArtboard,
            player: PagePlayer::default(),
        };
        main_page
            .apply(vec![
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
                    value: CommandValue::Asset("host".into()),
                },
                Command::Create {
                    id: 4,
                    kind: kind("ScriptInputArtboard"),
                    parent: Some(ObjectRef::Id(3)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "name"),
                    value: CommandValue::Text("scene".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "artboardId"),
                    value: CommandValue::Asset("Card".into()),
                },
            ])
            .expect("main batch applies");

        let main_stream = main_page.draw_stream();
        let main_blue = main_stream
            .find("ff0000ff")
            .expect("Card blue fill drawn via self.scene:instance()");
        let main_red = main_stream
            .find("ffff0000")
            .expect("Card red fill drawn via self.scene:instance()");
        assert!(
            main_blue < main_red,
            "moved blue box must paint before red box via self.scene:instance(): {main_stream}"
        );
        assert!(
            !main_stream.contains("ff00ff00"),
            "dropped green box must not draw via self.scene:instance(): {main_stream}"
        );
        assert!(
            main_stream.contains("(80,0),(80,60)"),
            "marker must prove Card dimensions 80x60: {main_stream}"
        );
    }

    /// UNIV-8332: binding an initially-unbound `ScriptInputArtboard` and
    /// updating an existing numeric input `gain` in the SAME batch
    /// (`[Set(artboardId="card_a"), Set(gain=1.0)]`) must defer cold hydration
    /// until after all `Set` commands in the batch apply so `init(self)` sees
    /// `self.gain == 1.0` instead of rejecting `gain == 0` and detaching.
    #[test]
    fn script_input_artboard_late_bind_defers_cold_init_until_after_batch_sets() {
        const SCRIPT_REQUIRING_POSITIVE_GAIN: &str = r#"
type Host = {
    gain: Input<number>,
    card: Input<Artboard>,
    inst: Artboard?,
}

function init(self: Host): boolean
    if self.gain <= 0 then
        return false
    end
    local inst = self.card:instance()
    inst:advance(0)
    self.inst = inst
    return true
end

function draw(self: Host, renderer: Renderer)
    if self.inst == nil then
        return
    end
    self.inst:draw(renderer)
end

return function(): Node<Host>
    return {
        gain = 0,
        card = late(),
        inst = nil,
        init = init,
        draw = draw,
    }
end
"#;
        let bytes = artboard_input_scripted_file(SCRIPT_REQUIRING_POSITIVE_GAIN, false);
        let mut page = ScriptedPage::open(&bytes);
        // Batch 1: create drawable with gain = 0 and unbound ScriptInputArtboard.
        page.apply(vec![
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
                value: CommandValue::Asset("host".into()),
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
                value: CommandValue::Text("gain".into()),
            },
            Command::Set {
                object: ObjectRef::Id(4),
                property: key("ScriptInputNumber", "propertyValue"),
                value: CommandValue::Number(0.0),
            },
            Command::Create {
                id: 5,
                kind: kind("ScriptInputArtboard"),
                parent: Some(ObjectRef::Id(3)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputArtboard", "name"),
                value: CommandValue::Text("card".into()),
            },
        ])
        .expect("unbound create applies");
        assert!(
            !page.draw_stream().contains("ffff0000"),
            "unbound drawable must not draw before late bind"
        );

        // Batch 2: bind artboardId FIRST, then set gain = 1.0 in the same batch.
        let bind_and_set = page
            .apply(vec![
                Command::Set {
                    object: ObjectRef::Id(5),
                    property: key("ScriptInputArtboard", "artboardId"),
                    value: CommandValue::Asset("card_a".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputNumber", "propertyValue"),
                    value: CommandValue::Number(1.0),
                },
            ])
            .expect("late bind + gain set applies");
        assert!(!bind_and_set.rebuilt);
        assert_eq!(bind_and_set.written, 2);
        let after = page.draw_stream();
        assert!(
            after.contains("ffff0000"),
            "deferred cold init must see gain=1.0 and succeed instead of detaching: {after}"
        );
    }

    /// Helper: build a single colored box on a command-driven empty-surface
    /// artboard (`width` x `height`, `color` ARGB).
    fn single_box_commands(color: u32, width: f32, height: f32) -> Vec<Command> {
        vec![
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
                property: key("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: key("LayoutCssStyle", "width"),
                value: CommandValue::Number(width),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: key("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: key("LayoutCssStyle", "height"),
                value: CommandValue::Number(height),
            },
            Command::Create {
                id: 13,
                kind: kind("Fill"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(12)),
            },
            Command::Create {
                id: 14,
                kind: kind("SolidColor"),
                parent: Some(ObjectRef::Id(13)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(14),
                property: key("SolidColor", "colorValue"),
                value: CommandValue::Color(color),
            },
        ]
    }

    /// UNIV-8336 (P1 #1): `canonical_source_from_handle` must store a weak
    /// arena reference on the committed source `Artboard` (`set_core_arena`),
    /// never a strong `CoreArena` clone, so `File` drops cleanly after commit.
    #[test]
    fn commit_artboard_instance_does_not_leak_file_arena() {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory, 100.0, 100.0, None);
        let weak_file = file.downgrade();

        let (card_index, created) = file
            .with_file_mut(|f| f.register_empty_artboard("Card", 80.0, 40.0))
            .expect("register Card");
        assert!(created);
        let card_index = card_index as usize;

        {
            let card_board = ArtboardInstance::from_native(file.clone(), card_index).expect("Card");
            let mut card_page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: RuntimeScriptingVmHandle::new(Box::new(
                    ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
                )),
                board: card_board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            card_page
                .apply(single_box_commands(0xffff_0000, 80.0, 40.0))
                .expect("build Card");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(card_index, &card_page.board.native_handle())
            }));
        }

        // Instantiate and drop a copy of the committed source to verify it works
        // and does not pin the file either.
        let inst = file
            .with_file(|f| f.artboard_at(card_index))
            .expect("committed Card instantiates");
        inst.advance_default(0.0);
        drop(inst);

        drop(file);
        assert!(
            weak_file.upgrade().is_none(),
            "File must drop cleanly after commit_artboard_instance (no strong core_arena cycle)"
        );
    }

    /// UNIV-8336 (P1 #2): cloning a `ScrollConstraint` across arenas (during
    /// `commit_artboard_instance` and subsequent `instance()`) must clone its
    /// `ScrollPhysics` into the destination occurrence's arena rather than the
    /// builder's arena so dropping the builder never leaves a dangling physics
    /// handle.
    #[test]
    fn commit_artboard_with_scroll_constraint_clones_physics_into_destination_arena() {
        use nuxie_runtime::source::constraints::scrolling::scroll_constraint::ScrollConstraint;

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory, 100.0, 100.0, None);
        let (card_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("ScrollCard", 100.0, 100.0))
            .expect("register ScrollCard");
        let card_index = card_index as usize;

        {
            let builder =
                ArtboardInstance::from_native(file.clone(), card_index).expect("ScrollCard");
            let mut builder_page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: RuntimeScriptingVmHandle::new(Box::new(
                    ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
                )),
                board: builder,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            let mut commands = single_box_commands(0xff00_ff00, 100.0, 100.0);
            commands.extend([
                Command::Create {
                    id: 20,
                    kind: kind("ElasticScrollPhysics"),
                    parent: Some(ObjectRef::Loaded(0)),
                    after: Some(ObjectRef::Id(10)),
                },
                Command::Create {
                    id: 21,
                    kind: kind("ScrollConstraint"),
                    parent: Some(ObjectRef::Id(10)),
                    after: Some(ObjectRef::Id(13)),
                },
                Command::Set {
                    object: ObjectRef::Id(21),
                    property: key("ScrollConstraint", "physicsId"),
                    value: CommandValue::Id(ObjectRef::Id(20)),
                },
            ]);
            builder_page
                .apply(commands)
                .expect("build ScrollCard with ElasticScrollPhysics");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(card_index, &builder_page.board.native_handle())
            }));
        }
        // Builder instance is now completely dropped; flush retired sources too.
        file.with_file_mut(File::delete_unused_retired_artboards);

        let inst1 = file
            .with_file(|f| f.artboard_at(card_index))
            .expect("instantiating committed ScrollCard after builder drop must succeed");
        inst1.advance_default(0.0);
        let inst2 = inst1
            .instance()
            .expect("cloning ScrollCard instance must succeed after builder drop");
        inst2.advance_default(0.0);

        let find_physics = |board: &RuntimeArtboardInstanceHandle| -> CoreHandle {
            board
                .with_artboard(|b| {
                    b.base.objects().iter().flatten().find_map(|obj| {
                        obj.with_downcast::<ScrollConstraint, _>(ScrollConstraint::physics)
                            .flatten()
                    })
                })
                .expect("ScrollConstraint must carry live cloned ScrollPhysics")
        };
        let phys1 = find_physics(&inst1);
        let phys2 = find_physics(&inst2);
        assert!(phys1.is_alive(), "inst1 physics must be alive");
        assert!(phys2.is_alive(), "inst2 physics must be alive");
        assert_ne!(
            phys1, phys2,
            "each instance must own an independent physics clone"
        );

        // Dropping inst1 must leave inst2's physics completely alive and cloneable.
        drop(inst1);
        assert!(
            !phys1.is_alive(),
            "dropping inst1 must drop inst1's own physics"
        );
        assert!(phys2.is_alive(), "inst2's physics must survive inst1 drop");
        let inst3 = inst2
            .instance()
            .expect("inst2 must remain cloneable after inst1 drops");
        assert!(find_physics(&inst3).is_alive());
    }

    /// UNIV-8336 (P1 #3): a command-edited imported artboard (`tree_revision > 0`)
    /// with authored linear animations or a non-empty state machine must refuse
    /// canonical tree-order copying (`is_copyable() == false`, `instance() == None`)
    /// and `commit_artboard_instance` instead of shifting `KeyedObject.objectId`
    /// slots out from under inherited timelines.
    #[test]
    fn command_edited_artboard_with_authored_animation_or_non_empty_state_machine_refuses_copy() {
        let make_riv = |with_animation: bool, with_non_empty_sm: bool| -> Vec<u8> {
            let mut bytes = b"RIVE".to_vec();
            push_var_uint(&mut bytes, 7);
            push_var_uint(&mut bytes, 0);
            push_var_uint(&mut bytes, 8336);
            push_var_uint(&mut bytes, 0);
            push_object(&mut bytes, "Backboard", |_| {});
            push_object(&mut bytes, "Artboard", |b| {
                push_string(b, "Artboard", "name", "main");
                push_f32(b, "Artboard", "width", 100.0);
                push_f32(b, "Artboard", "height", 100.0);
                push_uint(b, "Artboard", "styleId", 1);
            });
            push_object(&mut bytes, "LayoutComponentStyle", |b| {
                push_uint(b, "LayoutComponentStyle", "parentId", 0);
            });
            push_object(&mut bytes, "LayoutCssStyle", |b| {
                push_uint(b, "LayoutCssStyle", "parentId", 0);
            });
            if with_animation {
                push_object(&mut bytes, "LinearAnimation", |b| {
                    push_string(b, "LinearAnimation", "name", "anim");
                });
            }
            if with_non_empty_sm {
                push_object(&mut bytes, "StateMachine", |b| {
                    push_string(b, "StateMachine", "name", "sm");
                });
                push_object(&mut bytes, "StateMachineLayer", |b| {
                    push_string(b, "StateMachineLayer", "name", "layer0");
                });
                push_object(&mut bytes, "EntryState", |_| {});
                push_object(&mut bytes, "AnyState", |_| {});
                push_object(&mut bytes, "ExitState", |_| {});
            }
            bytes
        };

        for (label, with_anim, with_sm) in [
            ("LinearAnimation", true, false),
            ("non-empty StateMachine", false, true),
        ] {
            let bytes = make_riv(with_anim, with_sm);
            let mut factory = PersistentFactory::new(RecordingFactory::new());
            let runtime_factory =
                RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
            let file =
                File::import(&bytes, runtime_factory, None, None, None).expect("fixture imports");
            let board = ArtboardInstance::from_native(file.clone(), 0).expect("main");
            assert!(
                board
                    .native_handle()
                    .with_artboard(|b| b.base.is_copyable()),
                "{label}: untouched imported artboard must remain copyable"
            );
            assert!(
                board.native_handle().instance().is_some(),
                "{label}: untouched imported artboard copies via slot-preserving path"
            );

            let mut page = ScriptedPage {
                factory,
                _file: file.clone(),
                vm: RuntimeScriptingVmHandle::new(Box::new(
                    ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
                )),
                board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            page.apply(single_box_commands(0xffff_0000, 40.0, 40.0))
                .expect("command edit applies");
            assert!(
                !page
                    .board
                    .native_handle()
                    .with_artboard(|b| b.base.is_copyable()),
                "{label}: tree-edited artboard with authored timeline targets must refuse copy"
            );
            assert!(
                page.board.native_handle().instance().is_none(),
                "{label}: instance() must return None once tree_revision > 0"
            );
            assert!(
                !file.with_file_mut(|f| {
                    f.commit_artboard_instance(0, &page.board.native_handle())
                }),
                "{label}: commit_artboard_instance must refuse authored timeline targets"
            );
        }
    }

    /// UNIV-8336 (P2 #4): re-committing a component artboard `"Card"` must
    /// repoint resolved `ArtboardReferencer` objects (such as `ScriptInputArtboard`)
    /// in other committed source artboards so instantiating `"Host"` picks up
    /// the updated `"Card"` without re-committing `"Host"`.
    #[test]
    fn recommit_artboard_repoints_existing_script_input_artboard_referencers() {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory.clone(), 200.0, 100.0, None);
        let vm = RuntimeScriptingVmHandle::new(Box::new(
            ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
        ));
        let host_script = r#"
type Host = {
    scene: Input<Artboard>,
    inst: Artboard?,
}
function init(self: Host): boolean
    local inst = self.scene:instance()
    inst:advance(0)
    self.inst = inst
    return true
end
function draw(self: Host, renderer: Renderer)
    if self.inst ~= nil then
        self.inst:draw(renderer)
    end
end
return function(): Node<Host>
    return {
        scene = late(),
        inst = nil,
        init = init,
        draw = draw,
    }
end
"#;
        let bytecode = compile_script_payload(host_script);
        file.with_file_mut(|f| f.register_script("host", &bytecode))
            .expect("register host script");
        let mut vm_for_sync = Some(vm.clone());
        File::sync_scripting_assets(
            &file,
            Some(&mut |_factory| vm_for_sync.take().expect("vm once")),
        )
        .expect("sync scripts");

        let (card_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Card", 60.0, 40.0))
            .expect("register Card");
        let card_index = card_index as usize;
        let (host_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Host", 200.0, 100.0))
            .expect("register Host");
        let host_index = host_index as usize;

        let build_and_commit_card = |color: u32, replace_existing: bool| {
            let board = ArtboardInstance::from_native(file.clone(), card_index).expect("Card");
            let mut page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: vm.clone(),
                board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            let mut commands = Vec::new();
            if replace_existing {
                let existing_box = page
                    .board
                    .native_handle()
                    .with_artboard(|b| {
                        b.base
                            .objects()
                            .iter()
                            .enumerate()
                            .skip(1)
                            .find_map(|(slot, obj)| {
                                obj.as_ref()
                                    .is_some_and(|h| h.is_type_of(LayoutComponentBase::TYPE_KEY))
                                    .then_some(slot as u32)
                            })
                    })
                    .expect("existing box slot");
                commands.push(Command::Drop {
                    element: ObjectRef::Loaded(existing_box),
                    exit: None,
                });
            }
            commands.extend(single_box_commands(color, 60.0, 40.0));
            page.apply(commands).expect("build Card");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(card_index, &page.board.native_handle())
            }));
        };

        // 1. Commit Card v1 (red).
        build_and_commit_card(0xffff_0000, false);

        // 2. Build and commit Host referencing Card.
        {
            let host_board = ArtboardInstance::from_native(file.clone(), host_index).expect("Host");
            let mut host_page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: vm.clone(),
                board: host_board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            host_page
                .apply(vec![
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
                        value: CommandValue::Asset("host".into()),
                    },
                    Command::Create {
                        id: 4,
                        kind: kind("ScriptInputArtboard"),
                        parent: Some(ObjectRef::Id(3)),
                        after: None,
                    },
                    Command::Set {
                        object: ObjectRef::Id(4),
                        property: key("ScriptInputArtboard", "name"),
                        value: CommandValue::Text("scene".into()),
                    },
                    Command::Set {
                        object: ObjectRef::Id(4),
                        property: key("ScriptInputArtboard", "artboardId"),
                        value: CommandValue::Asset("Card".into()),
                    },
                ])
                .expect("build Host");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(host_index, &host_page.board.native_handle())
            }));
        }

        let draw_host = || -> String {
            let inst = file
                .with_file(|f| f.artboard_at(host_index))
                .expect("instantiate Host");
            inst.advance_default(0.0);
            let rec_factory = PersistentFactory::new(RecordingFactory::new());
            let mut renderer = rec_factory.borrow().make_renderer();
            inst.draw(&mut renderer);
            rec_factory
                .borrow()
                .canonical_recording()
                .stream()
                .to_owned()
        };

        let v1_stream = draw_host();
        assert!(
            v1_stream.contains("ffff0000"),
            "Host v1 must draw Card v1 red: {v1_stream}"
        );

        // 3. Re-commit Card v2 (blue) WITHOUT re-committing Host.
        build_and_commit_card(0xff00_00ff, true);

        let v2_stream = draw_host();
        assert!(
            v2_stream.contains("ff0000ff") && !v2_stream.contains("ffff0000"),
            "re-committing Card must repoint Host's ScriptInputArtboard to Card v2 blue: {v2_stream}"
        );
    }

    /// UNIV-8336 (P2 #5): `commit_artboard_instance` must refuse instances or
    /// target sources that carry `DataBind`s so bindings are never silently
    /// dropped during canonical snapshot.
    #[test]
    fn commit_artboard_instance_refuses_data_bindings() {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory, 100.0, 100.0, None);
        let (card_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("BoundCard", 60.0, 40.0))
            .expect("register BoundCard");
        let card_index = card_index as usize;
        let original_source = file
            .with_file(|f| f.artboard_handle(card_index))
            .expect("original source");

        let board = ArtboardInstance::from_native(file.clone(), card_index).expect("BoundCard");
        // Attach a DataBind directly to the instance's data_bind_container.
        let bind_handle = board.native_handle().with_artboard_mut(|b| {
            let bind = b
                .base
                .core_arena()
                .insert(nuxie_runtime::source::data_bind::data_bind::DataBind::default());
            b.add_data_bind(bind.clone());
            bind
        });
        assert!(bind_handle.is_alive());

        let committed =
            file.with_file_mut(|f| f.commit_artboard_instance(card_index, &board.native_handle()));
        assert!(
            !committed,
            "commit_artboard_instance must refuse an instance with data bindings"
        );
        assert_eq!(
            file.with_file(|f| f.artboard_handle(card_index)),
            Some(original_source),
            "refused commit must leave the existing artboard source untouched"
        );
    }

    /// UNIV-8336 (P2 #6): repeated `commit_artboard_instance` calls must retire
    /// superseded sources that still have live instances (keeping them working)
    /// and dispose unused retired sources so `File::core_arena` stays bounded.
    #[test]
    fn repeated_commit_disposes_superseded_sources_and_keeps_live_retired_sources_alive() {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory, 100.0, 100.0, None);
        let (card_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Card", 60.0, 40.0))
            .expect("register Card");
        let card_index = card_index as usize;

        let commit_color = |color: u32, replace_existing: bool| {
            let board = ArtboardInstance::from_native(file.clone(), card_index).expect("Card");
            let mut page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: RuntimeScriptingVmHandle::new(Box::new(
                    ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
                )),
                board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            let mut commands = Vec::new();
            if replace_existing {
                let existing_box = page
                    .board
                    .native_handle()
                    .with_artboard(|b| {
                        b.base
                            .objects()
                            .iter()
                            .enumerate()
                            .skip(1)
                            .find_map(|(slot, obj)| {
                                obj.as_ref()
                                    .is_some_and(|h| h.is_type_of(LayoutComponentBase::TYPE_KEY))
                                    .then_some(slot as u32)
                            })
                    })
                    .expect("existing box slot");
                commands.push(Command::Drop {
                    element: ObjectRef::Loaded(existing_box),
                    exit: None,
                });
            }
            commands.extend(single_box_commands(color, 60.0, 40.0));
            page.apply(commands).expect("build Card");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(card_index, &page.board.native_handle())
            }));
        };

        // 1. Commit v1 (red) and retain a live instance of v1.
        commit_color(0xffff_0000, false);
        let live_v1 = file
            .with_file(|f| f.artboard_at(card_index))
            .expect("live v1 instance");

        // 2. Commit v2 (blue) while live_v1 is still alive -> v1 must stay retired.
        commit_color(0xff00_00ff, true);
        assert!(
            file.with_file(|f| f.retired_artboard_count()) >= 1,
            "superseded source with live instance must be retired, not disposed"
        );
        live_v1.advance_default(0.0);
        let v1_factory = PersistentFactory::new(RecordingFactory::new());
        let mut v1_renderer = v1_factory.borrow().make_renderer();
        live_v1.draw(&mut v1_renderer);
        assert!(
            v1_factory
                .borrow()
                .canonical_recording()
                .stream()
                .contains("ffff0000"),
            "live v1 instance must keep drawing red while retired"
        );

        // 3. Drop live_v1 and run 20 repeated commits -> arena size must stay O(1) bounded.
        drop(live_v1);
        commit_color(0xff00_ff00, true);
        commit_color(0xff00_ff00, true);
        let arena_len_baseline = file.with_file(|f| f.core_arena().len());

        for i in 0..20u32 {
            commit_color(0xff00_0000 | (i + 1), true);
        }
        let arena_len_after_20 = file.with_file(|f| f.core_arena().len());
        assert_eq!(
            arena_len_after_20, arena_len_baseline,
            "repeated commits must dispose unused superseded sources instead of leaking core_arena slots"
        );

        file.with_file_mut(File::delete_unused_retired_artboards);
        assert_eq!(
            file.with_file(|f| f.retired_artboard_count()),
            0,
            "all unused retired sources must dispose cleanly once builders drop"
        );
    }

    /// UNIV-8336 (r3 P2): a cold live `Host` instance holding a `ScriptInputArtboard`
    /// pointing at `Card v1` (while `Card v1` has zero live instances, e.g. before
    /// `Host` receives its script asset or while another required input keeps `Host`
    /// cold) must not panic if `Card` is recommitted as `Card v2` and `Card v1` is
    /// disposed before `Host` hydrates; hydrating (and cloning) `Host` must refresh
    /// the stale handle to the current committed `Card v2`.
    #[test]
    fn cold_script_input_artboard_refreshes_disposed_source_on_late_hydration() {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory, 200.0, 100.0, None);
        let vm = RuntimeScriptingVmHandle::new(Box::new(
            ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
        ));
        let host_script = r#"
type Host = {
    scene: Input<Artboard>,
    gate: Input<Artboard>,
    inst: Artboard?,
}
function init(self: Host): boolean
    local inst = self.scene:instance()
    inst:advance(0)
    self.inst = inst
    return true
end
function draw(self: Host, renderer: Renderer)
    if self.inst ~= nil then
        self.inst:draw(renderer)
    end
end
return function(): Node<Host>
    return {
        scene = late(),
        gate = late(),
        inst = nil,
        init = init,
        draw = draw,
    }
end
"#;
        let bytecode = compile_script_payload(host_script);
        file.with_file_mut(|f| f.register_script("host", &bytecode))
            .expect("register host script");
        let mut vm_for_sync = Some(vm.clone());
        File::sync_scripting_assets(
            &file,
            Some(&mut |_factory| vm_for_sync.take().expect("vm once")),
        )
        .expect("sync scripts");

        let (card_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Card", 60.0, 40.0))
            .expect("register Card");
        let card_index = card_index as usize;
        let (host_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Host", 200.0, 100.0))
            .expect("register Host");
        let host_index = host_index as usize;

        let commit_card = |color: u32, replace_existing: bool| {
            let board = ArtboardInstance::from_native(file.clone(), card_index).expect("Card");
            let mut page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: vm.clone(),
                board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            let mut commands = Vec::new();
            if replace_existing {
                let existing_box = page
                    .board
                    .native_handle()
                    .with_artboard(|b| {
                        b.base
                            .objects()
                            .iter()
                            .enumerate()
                            .skip(1)
                            .find_map(|(slot, obj)| {
                                obj.as_ref()
                                    .is_some_and(|h| h.is_type_of(LayoutComponentBase::TYPE_KEY))
                                    .then_some(slot as u32)
                            })
                    })
                    .expect("existing box slot");
                commands.push(Command::Drop {
                    element: ObjectRef::Loaded(existing_box),
                    exit: None,
                });
            }
            commands.extend(single_box_commands(color, 60.0, 40.0));
            page.apply(commands).expect("build Card");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(card_index, &page.board.native_handle())
            }));
        };

        // 1. Commit Card v1 (red) and record its source handle; flush retired sources.
        commit_card(0xffff_0000, false);
        file.with_file_mut(File::delete_unused_retired_artboards);
        let card_v1_source = file
            .with_file(|f| f.artboard_handle(card_index))
            .expect("Card v1 source");
        assert!(card_v1_source.is_alive());

        // 2. Create a live Host instance whose ScriptedDrawable stays COLD:
        //    `scene` binds to Card v1 while `gate` is still unbound, so Card v1's
        //    `instance_count` stays 0.
        let host_board = ArtboardInstance::from_native(file.clone(), host_index).expect("Host");
        let mut host_page = ScriptedPage {
            factory,
            _file: file.clone(),
            vm: vm.clone(),
            board: host_board,
            playback: Playback::StaticArtboard,
            player: PagePlayer::default(),
        };
        host_page
            .apply(vec![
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
                    value: CommandValue::Asset("host".into()),
                },
                Command::Create {
                    id: 4,
                    kind: kind("ScriptInputArtboard"),
                    parent: Some(ObjectRef::Id(3)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "name"),
                    value: CommandValue::Text("scene".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "artboardId"),
                    value: CommandValue::Asset("Card".into()),
                },
                Command::Create {
                    id: 5,
                    kind: kind("ScriptInputArtboard"),
                    parent: Some(ObjectRef::Id(3)),
                    after: Some(ObjectRef::Id(4)),
                },
                Command::Set {
                    object: ObjectRef::Id(5),
                    property: key("ScriptInputArtboard", "name"),
                    value: CommandValue::Text("gate".into()),
                },
            ])
            .expect("cold Host create applies");
        assert!(
            !host_page.draw_stream().contains("ffff0000"),
            "Host must remain cold while `gate` is unbound"
        );

        // 3. Re-commit Card v2 (blue), drop its builder, and collect retired sources:
        //    Card v1 is now completely disposed even though live cold Host still holds it.
        commit_card(0xff00_00ff, true);
        file.with_file_mut(File::delete_unused_retired_artboards);
        assert!(
            !card_v1_source.is_alive(),
            "Card v1 must be disposed once Card v2 replaces it with no live Card v1 instances"
        );

        // 4. Cloning the cold Host must refresh the disposed `scene` handle onto live Card v2.
        let cloned_host = host_page
            .board
            .native_handle()
            .instance()
            .expect("cloning cold Host with disposed input target must succeed");
        drop(cloned_host);

        // 5. Completing Host's prerequisites triggers cold hydration of `scene` (which
        //    held disposed Card v1): it must NOT panic and must draw live Card v2 (blue).
        host_page
            .apply(vec![Command::Set {
                object: ObjectRef::Id(5),
                property: key("ScriptInputArtboard", "artboardId"),
                value: CommandValue::Asset("Card".into()),
            }])
            .expect("late bind completing cold Host must succeed");
        let after = host_page.draw_stream();
        assert!(
            after.contains("ff0000ff") && !after.contains("ffff0000"),
            "hydrating cold Host after Card v1 disposal must refresh to live Card v2 blue: {after}"
        );
    }

    /// UNIV-8336 (r3 P2): a live `Host` instance whose `ScriptedDrawable` is
    /// cold because the scripting VM has not been attached/synced yet (holding a
    /// `ScriptInputArtboard` pointing at `Card v1` with zero live `Card v1`
    /// instances) must refresh to `Card v2` when `Card v1` is disposed and
    /// `File::sync_scripting_assets` later attaches the VM and hydrates `Host`.
    #[test]
    fn cold_script_input_artboard_refreshes_disposed_source_on_late_script_sync() {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory, 200.0, 100.0, None);
        let vm = RuntimeScriptingVmHandle::new(Box::new(
            ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
        ));
        let host_script = r#"
type Host = {
    scene: Input<Artboard>,
    inst: Artboard?,
}
function init(self: Host): boolean
    local inst = self.scene:instance()
    inst:advance(0)
    self.inst = inst
    return true
end
function draw(self: Host, renderer: Renderer)
    if self.inst ~= nil then
        self.inst:draw(renderer)
    end
end
return function(): Node<Host>
    return {
        scene = late(),
        inst = nil,
        init = init,
        draw = draw,
    }
end
"#;
        // Register the script asset BEFORE syncing/attaching a VM so Host starts cold.
        let host_bytecode = compile_script_payload(host_script);
        file.with_file_mut(|f| f.register_script("host_late", &host_bytecode))
            .expect("register host_late script");

        let (card_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Card", 60.0, 40.0))
            .expect("register Card");
        let card_index = card_index as usize;
        let (host_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Host", 200.0, 100.0))
            .expect("register Host");
        let host_index = host_index as usize;

        let commit_card = |color: u32, replace_existing: bool| {
            let board = ArtboardInstance::from_native(file.clone(), card_index).expect("Card");
            let mut page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: vm.clone(),
                board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            let mut commands = Vec::new();
            if replace_existing {
                let existing_box = page
                    .board
                    .native_handle()
                    .with_artboard(|b| {
                        b.base
                            .objects()
                            .iter()
                            .enumerate()
                            .skip(1)
                            .find_map(|(slot, obj)| {
                                obj.as_ref()
                                    .is_some_and(|h| h.is_type_of(LayoutComponentBase::TYPE_KEY))
                                    .then_some(slot as u32)
                            })
                    })
                    .expect("existing box slot");
                commands.push(Command::Drop {
                    element: ObjectRef::Loaded(existing_box),
                    exit: None,
                });
            }
            commands.extend(single_box_commands(color, 60.0, 40.0));
            page.apply(commands).expect("build Card");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(card_index, &page.board.native_handle())
            }));
        };

        // 1. Commit Card v1 (red), flush retired sources.
        commit_card(0xffff_0000, false);
        file.with_file_mut(File::delete_unused_retired_artboards);
        let card_v1_source = file
            .with_file(|f| f.artboard_handle(card_index))
            .expect("Card v1 source");
        assert!(card_v1_source.is_alive());

        // 2. Create live Host bound to Card v1 before any scripting VM is synced.
        let host = ArtboardInstance::from_native(file.clone(), host_index).expect("Host");
        let mut host_page = ScriptedPage {
            factory,
            _file: file.clone(),
            vm: vm.clone(),
            board: host,
            playback: Playback::StaticArtboard,
            player: PagePlayer::default(),
        };
        host_page
            .apply(vec![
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
                    value: CommandValue::Asset("host_late".into()),
                },
                Command::Create {
                    id: 4,
                    kind: kind("ScriptInputArtboard"),
                    parent: Some(ObjectRef::Id(3)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "name"),
                    value: CommandValue::Text("scene".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "artboardId"),
                    value: CommandValue::Asset("Card".into()),
                },
            ])
            .expect("cold host create");
        assert!(
            !host_page.draw_stream().contains("ffff0000"),
            "Host must remain cold before scripting VM is synced"
        );

        // 3. Re-commit Card v2 (green), drop builder, and dispose Card v1.
        commit_card(0xff00_ff00, true);
        file.with_file_mut(File::delete_unused_retired_artboards);
        assert!(
            !card_v1_source.is_alive(),
            "Card v1 must be disposed after Card v2 commit with zero live Card v1 instances"
        );

        // 4. Sync scripting assets (attaching the VM) and hydrate: both cloning
        //    the cold Host and hydrating the live Host drawable itself must
        //    refresh the disposed Card v1 handle onto live Card v2 (green).
        let mut vm_for_sync = Some(vm.clone());
        File::sync_scripting_assets(
            &file,
            Some(&mut |_factory| vm_for_sync.take().expect("vm once")),
        )
        .expect("sync host_late");
        host_page
            .board
            .native_handle()
            .with_artboard_mut(|b| b.base.set_scripting_vm(Some(vm.clone())));

        let cloned_host = host_page
            .board
            .native_handle()
            .instance()
            .expect("cloning cold Host after late script sync must succeed");
        cloned_host.advance_default(0.0);
        let clone_factory = PersistentFactory::new(RecordingFactory::new());
        let mut clone_renderer = clone_factory.borrow().make_renderer();
        cloned_host.draw(&mut clone_renderer);
        let clone_stream = clone_factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned();
        assert!(
            clone_stream.contains("ff00ff00") && !clone_stream.contains("ffff0000"),
            "cloned Host after late script sync must draw live Card v2 green: {clone_stream}"
        );

        host_page
            .apply(vec![
                Command::Create {
                    id: 5,
                    kind: kind("ScriptInputNumber"),
                    parent: Some(ObjectRef::Id(3)),
                    after: Some(ObjectRef::Id(4)),
                },
                Command::Set {
                    object: ObjectRef::Id(5),
                    property: key("ScriptInputNumber", "name"),
                    value: CommandValue::Text("unused".into()),
                },
            ])
            .expect("hydrating live cold Host after late script sync must succeed");
        let host_after = host_page.draw_stream();
        assert!(
            host_after.contains("ff00ff00") && !host_after.contains("ffff0000"),
            "late script hydration after Card v1 disposal must hydrate live Card v2 green: {host_after}"
        );
    }

    /// UNIV-8336 (r4 P2): committing a live cold `Host` instance whose
    /// `ScriptInputArtboard` still caches a disposed `Card v1` handle via
    /// `file.with_file_mut(|f| f.commit_artboard_instance(...))` must NOT panic
    /// by re-borrowing `File`'s `RefCell`, must refresh the committed `Host`
    /// source onto live `Card v2`, and must keep `Host` repointable on later
    /// `Card v3` recommits.
    #[test]
    fn commit_cold_host_after_referenced_card_disposed_avoids_file_reborrow_and_uses_new_card() {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let runtime_factory = RuntimeFactoryHandle::from_factory(&mut factory).expect("factory");
        let file = File::new_empty_surface(runtime_factory, 200.0, 100.0, None);
        let vm = RuntimeScriptingVmHandle::new(Box::new(
            ScriptVm::new_with_execution_limits(ScriptExecutionLimits::default()).unwrap(),
        ));
        let host_script = r#"
type Host = {
    scene: Input<Artboard>,
    inst: Artboard?,
}
function init(self: Host): boolean
    local inst = self.scene:instance()
    inst:advance(0)
    self.inst = inst
    return true
end
function draw(self: Host, renderer: Renderer)
    if self.inst ~= nil then
        self.inst:draw(renderer)
    end
end
return function(): Node<Host>
    return {
        scene = late(),
        inst = nil,
        init = init,
        draw = draw,
    }
end
"#;
        // Register the script asset BEFORE syncing a VM so Host starts cold.
        let host_bytecode = compile_script_payload(host_script);
        file.with_file_mut(|f| f.register_script("host_commit", &host_bytecode))
            .expect("register host_commit script");

        let (card_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Card", 60.0, 40.0))
            .expect("register Card");
        let card_index = card_index as usize;
        let (host_index, _) = file
            .with_file_mut(|f| f.register_empty_artboard("Host", 200.0, 100.0))
            .expect("register Host");
        let host_index = host_index as usize;

        let commit_card = |color: u32, replace_existing: bool| {
            let board = ArtboardInstance::from_native(file.clone(), card_index).expect("Card");
            let mut page = ScriptedPage {
                factory: PersistentFactory::new(RecordingFactory::new()),
                _file: file.clone(),
                vm: vm.clone(),
                board,
                playback: Playback::StaticArtboard,
                player: PagePlayer::default(),
            };
            let mut commands = Vec::new();
            if replace_existing {
                let existing_box = page
                    .board
                    .native_handle()
                    .with_artboard(|b| {
                        b.base
                            .objects()
                            .iter()
                            .enumerate()
                            .skip(1)
                            .find_map(|(slot, obj)| {
                                obj.as_ref()
                                    .is_some_and(|h| h.is_type_of(LayoutComponentBase::TYPE_KEY))
                                    .then_some(slot as u32)
                            })
                    })
                    .expect("existing box slot");
                commands.push(Command::Drop {
                    element: ObjectRef::Loaded(existing_box),
                    exit: None,
                });
            }
            commands.extend(single_box_commands(color, 60.0, 40.0));
            page.apply(commands).expect("build Card");
            assert!(file.with_file_mut(|f| {
                f.commit_artboard_instance(card_index, &page.board.native_handle())
            }));
        };

        // 1. Commit Card v1 (red) and dispose any empty retired placeholder.
        commit_card(0xffff_0000, false);
        file.with_file_mut(File::delete_unused_retired_artboards);
        let card_v1_source = file
            .with_file(|f| f.artboard_handle(card_index))
            .expect("Card v1 source");
        assert!(card_v1_source.is_alive());

        // 2. Build a live cold Host instance referencing Card v1 (no VM synced yet).
        let host = ArtboardInstance::from_native(file.clone(), host_index).expect("Host");
        let mut host_page = ScriptedPage {
            factory,
            _file: file.clone(),
            vm: vm.clone(),
            board: host,
            playback: Playback::StaticArtboard,
            player: PagePlayer::default(),
        };
        host_page
            .apply(vec![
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
                    value: CommandValue::Asset("host_commit".into()),
                },
                Command::Create {
                    id: 4,
                    kind: kind("ScriptInputArtboard"),
                    parent: Some(ObjectRef::Id(3)),
                    after: None,
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "name"),
                    value: CommandValue::Text("scene".into()),
                },
                Command::Set {
                    object: ObjectRef::Id(4),
                    property: key("ScriptInputArtboard", "artboardId"),
                    value: CommandValue::Asset("Card".into()),
                },
            ])
            .expect("cold host create");

        // 3. Re-commit Card v2 (blue) and dispose Card v1 while cold Host still holds it.
        commit_card(0xff00_00ff, true);
        file.with_file_mut(File::delete_unused_retired_artboards);
        assert!(
            !card_v1_source.is_alive(),
            "Card v1 must be disposed before Host is committed"
        );

        // 4. Commit cold Host while File is mutably borrowed -> must NOT panic on RefCell reborrow!
        assert!(
            file.with_file_mut(|f| {
                f.commit_artboard_instance(host_index, &host_page.board.native_handle())
            }),
            "committing cold Host with disposed ScriptInputArtboard target must succeed without reborrow panic"
        );
        drop(host_page);

        // 5. Attach/sync VM and instantiate committed Host -> must draw live Card v2 (blue).
        let mut vm_for_sync = Some(vm.clone());
        File::sync_scripting_assets(
            &file,
            Some(&mut |_factory| vm_for_sync.take().expect("vm once")),
        )
        .expect("sync host_commit");

        let draw_host = || -> String {
            let inst = file
                .with_file(|f| f.artboard_at(host_index))
                .expect("instantiate committed Host");
            inst.advance_default(0.0);
            let rec_factory = PersistentFactory::new(RecordingFactory::new());
            let mut renderer = rec_factory.borrow().make_renderer();
            inst.draw(&mut renderer);
            rec_factory
                .borrow()
                .canonical_recording()
                .stream()
                .to_owned()
        };

        let v2_stream = draw_host();
        assert!(
            v2_stream.contains("ff0000ff") && !v2_stream.contains("ffff0000"),
            "committed Host must refresh disposed Card v1 onto live Card v2 blue: {v2_stream}"
        );

        // 6. Re-commit Card v3 (green) WITHOUT re-committing Host -> committed Host's
        //    resolved ScriptInputArtboard must repoint to Card v3 green!
        commit_card(0xff00_ff00, true);
        let v3_stream = draw_host();
        assert!(
            v3_stream.contains("ff00ff00") && !v3_stream.contains("ff0000ff"),
            "subsequent Card v3 commit must repoint committed Host to Card v3 green: {v3_stream}"
        );
    }
}
