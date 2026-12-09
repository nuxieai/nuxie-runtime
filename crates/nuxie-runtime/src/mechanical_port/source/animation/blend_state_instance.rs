use std::{any::Any, cell::RefCell, marker::PhantomData, rc::Rc};

use crate::mechanical_port::source::{
    animation::{
        linear_animation_instance::LinearAnimationInstance,
        state_instance::StateInstance,
        state_machine_instance::{AnimatorCallbackReporter, StateMachineInstance},
    },
    artboard::{MotionTargets, RuntimeArtboardInstanceWeakHandle},
    core::CoreHandle,
};

pub trait BlendAnimationDefinition {
    fn animation(&self) -> Option<CoreHandle>;
}

pub trait BlendStateDefinition<T> {
    fn animations(&self) -> Vec<CoreHandle>;
    fn flags(&self) -> u8;
}

pub struct BlendStateAnimationInstance<T: BlendAnimationDefinition + Any> {
    blend_animation: CoreHandle,
    animation_instance: LinearAnimationInstance,
    mix: f32,
    definition: PhantomData<T>,
}

impl<T: BlendAnimationDefinition + Any> BlendStateAnimationInstance<T> {
    pub fn new(blend_animation: CoreHandle, instance: RuntimeArtboardInstanceWeakHandle) -> Self {
        let animation = blend_animation
            .with_downcast::<T, _>(BlendAnimationDefinition::animation)
            .flatten()
            .expect("BlendAnimation exposes its authored or shared empty LinearAnimation");
        Self {
            blend_animation,
            animation_instance: LinearAnimationInstance::new(animation, instance, 1.0),
            mix: 0.0,
            definition: PhantomData,
        }
    }

    pub fn blend_animation(&self) -> CoreHandle {
        self.blend_animation.clone()
    }
    pub fn with_blend_animation<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.blend_animation
            .with_downcast::<T, _>(f)
            .expect("BlendStateAnimationInstance retains its typed definition")
    }
    pub fn animation_instance(&self) -> &LinearAnimationInstance {
        &self.animation_instance
    }
    pub fn mix(&mut self, value: f32) {
        self.mix = value;
    }
}

pub struct BlendStateInstance<K, T>
where
    K: BlendStateDefinition<T> + Any,
    T: BlendAnimationDefinition + Any,
{
    pub base: StateInstance,
    pub(crate) animation_instances: Vec<BlendStateAnimationInstance<T>>,
    pub(crate) accumulator: Rc<RefCell<super::blend_accumulator::BlendAccumulator>>,
    keep_going: bool,
    blend_state: CoreHandle,
    definition: PhantomData<K>,
}

impl<K, T> BlendStateInstance<K, T>
where
    K: BlendStateDefinition<T> + Any,
    T: BlendAnimationDefinition + Any,
{
    pub fn new(blend_state: CoreHandle, instance: RuntimeArtboardInstanceWeakHandle) -> Self {
        let animations = blend_state
            .with_downcast::<K, _>(|state| state.animations())
            .expect("BlendStateInstance retains its typed BlendState");
        let mut animation_instances = Vec::with_capacity(animations.len());
        for blend_animation in animations {
            animation_instances.push(BlendStateAnimationInstance::new(
                blend_animation,
                instance.clone(),
            ));
        }

        let accumulator = Rc::new(RefCell::new(
            super::blend_accumulator::BlendAccumulator::default(),
        ));
        for animation in &mut animation_instances {
            animation
                .animation_instance
                .set_blend_accumulator(&accumulator);
        }
        Self {
            base: StateInstance::new(blend_state.clone()),
            accumulator,
            animation_instances,
            keep_going: true,
            blend_state,
            definition: PhantomData,
        }
    }

    pub fn keep_going(&self) -> bool {
        self.keep_going
    }

    pub fn has_remaining_motion(&self) -> bool {
        self.animation_instances
            .iter()
            .any(|animation| animation.animation_instance.keep_going())
    }

    pub fn advance(&mut self, seconds: f32, state_machine_instance: &mut StateMachineInstance) {
        for animation in &mut self.animation_instances {
            if animation.animation_instance.keep_going() {
                animation
                    .animation_instance
                    .advance(seconds, Some(state_machine_instance));
            }
        }
    }

    pub fn apply(&mut self, mix: f32) {
        for animation in &mut self.animation_instances {
            let animation_mix = mix * animation.mix;
            if animation_mix != 0.0 {
                animation.animation_instance.apply(animation_mix);
            }
        }
        self.accumulator.borrow_mut().flush();
    }

    pub fn clear_spilled_time(&mut self) {
        for animation in &mut self.animation_instances {
            animation.animation_instance.clear_spilled_time();
        }
    }

    /// Nuxie: each blended animation plays on `targets`
    /// (`StateInstanceBehavior::play_on`).
    pub(crate) fn play_on(&mut self, targets: &Rc<MotionTargets>) {
        for animation in &mut self.animation_instances {
            animation.animation_instance.set_targets(Rc::clone(targets));
        }
    }

    /// Nuxie: `advance` for an animator, resolving keyed callbacks through
    /// `targets` by slot.
    pub(crate) fn advance_on(
        &mut self,
        seconds: f32,
        state_machine_instance: &mut StateMachineInstance,
        targets: &MotionTargets,
    ) {
        let mut reporter = AnimatorCallbackReporter::new(state_machine_instance, targets);
        for animation in &mut self.animation_instances {
            if animation.animation_instance.keep_going() {
                animation
                    .animation_instance
                    .advance(seconds, Some(&mut reporter));
            }
        }
    }

    pub fn animation_instance(
        &self,
        blend_animation: &CoreHandle,
    ) -> Option<&LinearAnimationInstance> {
        self.animation_instances
            .iter()
            .find(|animation| &animation.blend_animation == blend_animation)
            .map(BlendStateAnimationInstance::animation_instance)
    }

    pub fn with_animation_instance_mut(
        &mut self,
        blend_animation: &CoreHandle,
        callback: &mut dyn FnMut(&mut LinearAnimationInstance),
    ) {
        if let Some(animation) = self
            .animation_instances
            .iter_mut()
            .find(|animation| &animation.blend_animation == blend_animation)
        {
            callback(&mut animation.animation_instance);
        }
    }

    pub fn with_blend_state<R>(&self, f: impl FnOnce(&K) -> R) -> R {
        self.blend_state
            .with_downcast::<K, _>(f)
            .expect("BlendStateInstance retains its typed BlendState")
    }
}
