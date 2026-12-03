//! Our layer (UNIV-7709): a state machine instance bound to an instance
//! follows a batch, and keeps a scripted drawable's hit only while the
//! script listens to what it did when the hit was made. A machine bound
//! before the batch equals one bound right after it.
use nuxie_render_api::{PersistentFactory, RecordingFactory};
use nuxie_runtime::{
    File, RuntimeFactoryHandle, RuntimeFileHandle, RuntimeStateMachineInstanceHandle,
    source::{
        animation::state_machine_instance::HitComponent,
        artboard::{Command, CommandValue, ObjectRef, RuntimeArtboardInstanceHandle},
        core::CoreHandle,
        drawable::RuntimeDrawableOccurrence,
        generated::world_transform_component_base::WorldTransformComponentBase,
        lua::scripting_vm::RuntimeScriptingVmHandle,
        math::vec2d::Vec2D,
    },
};
use nuxie_scripting::vm::{ScriptExecutionLimits, ScriptVm};

/// The pinned `legacy_script_hit_test.riv`, with a scripting VM: its
/// artboard "PointerHandler" holds a scripted drawable whose script
/// handles pointers.
fn load() -> RuntimeFileHandle {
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
    File::import(
        &bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        Some(vm),
    )
    .expect("legacy_script_hit_test imports")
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

/// A scripted drawable whose script stopped listening to pointers before a
/// batch: the bound machine drops its hit, as a machine bound after the
/// batch has none.
#[test]
fn a_scripted_drawable_that_stopped_listening_loses_its_hit_at_a_batch() {
    let file = load();
    let instance = || {
        file.with_file(|file| file.artboard_named("PointerHandler"))
            .expect("the artboard")
    };
    let batch = |slot: u32| {
        [Command::Set {
            object: ObjectRef::Loaded(slot),
            property: WorldTransformComponentBase::OPACITY_PROPERTY_KEY,
            value: CommandValue::Number(0.9),
        }]
    };

    let early = instance();
    let (slot, drawable) = scripted_drawable(&early);
    let bound = early.state_machine_instance_handle(0).expect("a machine");
    bound.advance_and_apply(0.0);
    early.advance_default(0.0);
    assert!(
        view(&bound, &drawable).0.contains(&true),
        "the script listens, so the drawable has a hit"
    );
    stop_listening(&drawable);
    early.apply_commands(&batch(slot)).expect("applies");
    bound.advance_and_apply(0.0);
    early.advance_default(0.0);

    let late = instance();
    let (late_slot, late_drawable) = scripted_drawable(&late);
    assert_eq!(late_slot, slot);
    late.advance_default(0.0);
    stop_listening(&late_drawable);
    late.apply_commands(&batch(slot)).expect("applies");
    let fresh = late.state_machine_instance_handle(0).expect("a machine");
    fresh.advance_and_apply(0.0);
    late.advance_default(0.0);

    let expected = view(&fresh, &late_drawable);
    assert!(
        !expected.0.contains(&true),
        "a fresh machine has no hit for it"
    );
    assert_eq!(view(&bound, &drawable), expected);
}
