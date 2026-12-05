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
