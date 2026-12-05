use std::any::Any;

use crate::mechanical_port::source::{
    animation::state_machine::StateMachine, core::CoreHandle, status_code::StatusCode,
};

use super::import_stack::ImportStackObject;

/// The most layers a state machine has: its instance counts them in 16 bits
/// (`StateMachineInstance::push_layers`).
pub(crate) const MAX_LAYERS: usize = u16::MAX as usize;

/// Whether a state machine with `count` layers is within `MAX_LAYERS`: the
/// one judge. A file's machine past it is refused when it resolves; so is
/// a batch's (`artboard_motions`, `TooManyLayers`).
pub(crate) fn layer_count_fits(count: usize) -> bool {
    count <= MAX_LAYERS
}

pub struct StateMachineImporter {
    state_machine: CoreHandle,
}

impl StateMachineImporter {
    pub fn new(state_machine: CoreHandle) -> Self {
        Self { state_machine }
    }
    pub fn state_machine(&self) -> CoreHandle {
        self.state_machine.clone()
    }
    pub fn add_layer(&mut self, layer: CoreHandle) {
        self.with_state_machine(|state_machine| state_machine.add_layer(layer));
    }
    pub fn add_input(&mut self, input: Option<CoreHandle>) {
        self.with_state_machine(|state_machine| state_machine.add_input(input));
    }
    pub fn add_listener(&mut self, listener: CoreHandle) {
        self.with_state_machine(|state_machine| state_machine.add_listener(listener));
    }
    pub fn add_data_bind(&mut self, data_bind: CoreHandle) {
        self.with_state_machine(|state_machine| state_machine.add_data_bind(data_bind));
    }
    pub fn add_scripted_object(&mut self, object: CoreHandle) {
        self.with_state_machine(|state_machine| state_machine.add_scripted_object(object));
    }

    fn with_state_machine(&self, f: impl FnOnce(&mut StateMachine)) {
        self.state_machine
            .with_downcast_mut::<StateMachine, _>(f)
            .expect("StateMachineImporter retains a StateMachine");
    }
}

impl ImportStackObject for StateMachineImporter {
    fn resolve(&mut self) -> StatusCode {
        self.state_machine
            .with_downcast::<StateMachine, _>(|machine| {
                if layer_count_fits(machine.layer_count()) {
                    StatusCode::Ok
                } else {
                    StatusCode::InvalidObject
                }
            })
            .expect("StateMachineImporter retains a StateMachine")
    }
    fn read_null_object(&mut self) -> bool {
        self.add_input(None);
        true
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{animation::state_machine_layer::StateMachineLayer, core::CoreArena};

    #[test]
    fn layer_count_accepts_u16_max_and_rejects_the_next_layer() {
        let arena = CoreArena::default();
        let machine = arena.insert(StateMachine::default());
        let layer = arena.insert(StateMachineLayer::default());
        let mut importer = StateMachineImporter::new(machine);
        assert_eq!(importer.resolve(), StatusCode::Ok);
        for _ in 0..u16::MAX {
            importer.add_layer(layer.clone());
        }
        assert_eq!(importer.resolve(), StatusCode::Ok);
        importer.add_layer(layer);
        assert_eq!(importer.resolve(), StatusCode::InvalidObject);
    }

    #[test]
    fn the_layer_bound_is_sixteen_bits() {
        assert_eq!(MAX_LAYERS, 65_535);
        assert!(layer_count_fits(0));
        assert!(layer_count_fits(MAX_LAYERS));
        assert!(!layer_count_fits(MAX_LAYERS + 1));
    }
}
