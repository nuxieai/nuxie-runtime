use crate::mechanical_port::source::{
    animation::{
        linear_animation_instance::LinearAnimationInstance,
        state_machine_instance::StateMachineInstance,
    },
    artboard::{MotionTargets, RuntimeArtboardInstanceWeakHandle},
    core::CoreHandle,
};
use std::{cell::RefCell, hash::Hash, rc::Rc};

/// Shared identity for one runtime-only `StateInstance` occurrence.
///
/// Authored `LayerState` definitions remain in the file's `CoreArena`; this
/// handle owns only the instance produced by `LayerState::makeInstance`, just
/// as the pinned state-machine layer owns the corresponding C++ pointer.
#[derive(Clone)]
pub struct RuntimeStateInstanceHandle {
    definition: CoreHandle,
    behavior: Rc<RefCell<Box<dyn StateInstanceBehavior>>>,
}

impl RuntimeStateInstanceHandle {
    pub fn new(definition: CoreHandle, behavior: Box<dyn StateInstanceBehavior>) -> Self {
        Self {
            definition,
            behavior: Rc::new(RefCell::new(behavior)),
        }
    }

    pub fn definition(&self) -> CoreHandle {
        self.definition.clone()
    }

    // The instance owns this immutable definition for its entire lifetime.
    // Borrowing its identity does not acquire an authored payload loan.
    pub(crate) fn definition_ref(&self) -> &CoreHandle {
        &self.definition
    }

    pub fn with_state<R>(&self, use_state: impl FnOnce(&dyn StateInstanceBehavior) -> R) -> R {
        use_state(self.behavior.borrow().as_ref())
    }

    pub fn with_state_mut<R>(
        &self,
        use_state: impl FnOnce(&mut dyn StateInstanceBehavior) -> R,
    ) -> R {
        use_state(self.behavior.borrow_mut().as_mut())
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.behavior, &other.behavior)
    }

    fn identity(&self) -> *const () {
        Rc::as_ptr(&self.behavior).cast::<()>()
    }

    pub fn first_animation<R>(
        &self,
        use_animation: impl FnOnce(&mut LinearAnimationInstance) -> R,
    ) -> Option<R> {
        let mut use_animation = Some(use_animation);
        let mut result = None;
        self.with_state_mut(|state| {
            state.with_animation_instance(&mut |animation| {
                if let Some(use_animation) = use_animation.take() {
                    result = Some(use_animation(animation));
                }
            });
        });
        result
    }

    pub fn animation_for_blend<R>(
        &self,
        blend_animation: &CoreHandle,
        use_animation: impl FnOnce(&mut LinearAnimationInstance) -> R,
    ) -> Option<R> {
        let mut use_animation = Some(use_animation);
        let mut result = None;
        self.with_state_mut(|state| {
            state.with_animation_instance_for_blend(blend_animation, &mut |animation| {
                if let Some(use_animation) = use_animation.take() {
                    result = Some(use_animation(animation));
                }
            });
        });
        result
    }
}

impl PartialEq for RuntimeStateInstanceHandle {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other)
    }
}

impl Eq for RuntimeStateInstanceHandle {}

impl Hash for RuntimeStateInstanceHandle {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

pub struct StateInstance {
    layer_state: CoreHandle,
}

impl StateInstance {
    pub fn new(layer_state: CoreHandle) -> Self {
        Self { layer_state }
    }

    pub fn clear_spilled_time(&mut self) {}

    pub fn state(&self) -> CoreHandle {
        self.layer_state.clone()
    }
}

impl Drop for StateInstance {
    fn drop(&mut self) {}
}

pub trait StateInstanceBehavior {
    fn advance(&mut self, seconds: f32, state_machine_instance: &mut StateMachineInstance);
    fn apply(&mut self, artboard_instance: &RuntimeArtboardInstanceWeakHandle, mix: f32);
    fn keep_going(&self) -> bool;
    /// Our layer (UNIV-8289): whether this state still has remaining motion
    /// when positive time arrives (unlike `keep_going`, which can report
    /// `false` after a `0.0`-second advance of an unfinished one-shot
    /// animation).
    fn has_remaining_motion(&self) -> bool {
        self.keep_going()
    }
    fn clear_spilled_time(&mut self) {}
    // Rust dynamic dispatch for AnimationStateInstance::animationInstance().
    fn with_animation_instance(&mut self, _callback: &mut dyn FnMut(&mut LinearAnimationInstance)) {
    }
    fn with_animation_instance_for_blend(
        &mut self,
        _blend_animation: &CoreHandle,
        _callback: &mut dyn FnMut(&mut LinearAnimationInstance),
    ) {
    }
    /// Nuxie: play this state on `targets`, an animator's targets by slot
    /// (`artboard_motions`): its animations resolve their keyed objects
    /// through them, not the artboard's table. A state with no animation
    /// has nothing to point. A state that writes a reset when made is made
    /// on the targets instead
    /// (`CoreCapabilities::layer_state_make_animator_instance`).
    fn play_on(&mut self, _targets: &Rc<MotionTargets>) {}
    /// Nuxie: `advance` for an animator, whose keyed callbacks resolve
    /// through `targets` by slot rather than the artboard's table. A state
    /// with no animation inherits `advance`.
    fn advance_on(
        &mut self,
        seconds: f32,
        state_machine_instance: &mut StateMachineInstance,
        _targets: &MotionTargets,
    ) {
        self.advance(seconds, state_machine_instance);
    }
    /// Nuxie: `apply` for an animator, whose state resets seed through
    /// `targets` by slot rather than the artboard's table. A state without
    /// its own reset inherits `apply`.
    fn apply_on(
        &mut self,
        artboard_instance: &RuntimeArtboardInstanceWeakHandle,
        _targets: &MotionTargets,
        mix: f32,
    ) {
        self.apply(artboard_instance, mix);
    }
    /// Nuxie: slot `slot` of `targets` was bound
    /// (`RuntimeStateMachineInstanceHandle::targets_changed`, the one place
    /// that asks). A state that wrote anything from its targets when made
    /// writes it again; one that resolves them at each apply has nothing to
    /// do.
    fn targets_changed(&mut self, _targets: &MotionTargets, _slot: u32) {}
}
