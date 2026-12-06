use crate::mechanical_port::source::{
    assets::script_asset::{ScriptInput, ScriptInputBehavior},
    core_context::CoreContext,
    generated::{
        custom_property_trigger_base::CustomPropertyTriggerBaseCallbacks,
        script_input_trigger_base::ScriptInputTriggerBase,
    },
    importers::import_stack::ImportStack,
    status_code::StatusCode,
};

pub struct ScriptInputTrigger {
    pub base: ScriptInputTriggerBase,
    script_input: ScriptInput,
}

impl Default for ScriptInputTrigger {
    fn default() -> Self {
        Self {
            base: ScriptInputTriggerBase::default(),
            script_input: ScriptInput::default(),
        }
    }
}

impl ScriptInputTrigger {
    pub fn claims_artboard_slot(&self, _import_stack: &mut ImportStack) -> bool {
        ScriptInput::takes_artboard_slot(&self.base)
    }

    fn name(&self) -> &str {
        self.base.base.base.base.base.base.base.name()
    }

    fn property_value(&self) -> u32 {
        self.base.base.base.property_value()
    }

    pub fn validate_for_script_init(&self) -> bool {
        true
    }

    pub fn import(&mut self, import_stack: &mut ImportStack) -> StatusCode {
        let Some(importer) = ScriptInput::owner_importer(import_stack, &self.base) else {
            return StatusCode::MissingObject;
        };
        let Some(this) = self.base.handle() else {
            return StatusCode::MissingObject;
        };
        importer.add_input(
            this,
            ScriptInputTriggerBase::TYPE_KEY.into(),
            &mut self.script_input,
        );

        if self.script_input.scripted_object().is_some_and(|object| {
            object
                .with(|object| object.as_component().is_some())
                .unwrap_or(false)
        }) {
            return self.base.base.base.base.base.base.import(import_stack);
        }
        StatusCode::Ok
    }

    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.base.base.base.on_added_clean(context);
        if code != StatusCode::Ok {
            return code;
        }

        if let (Some(this), Some(parent)) = (self.base.handle(), self.base.parent_handle()) {
            parent.with_mut(|parent| {
                parent.scripted_object_add_property_from_input(this, &mut self.script_input)
            });
        }
        StatusCode::Ok
    }

    /// Property mutation split before entering Lua so no Core receiver is
    /// mutably lent when `trigger_occurrence` invokes the script callback.
    pub fn set_property_value_handle(
        owner: &crate::mechanical_port::source::core::CoreHandle,
        value: u32,
    ) -> bool {
        let _retained = owner.retain_arena();
        let Some(pending) = owner.with_downcast_mut::<Self, _>(|trigger| {
            if !trigger.base.base.base.set_property_value_value(value) {
                return None;
            }
            trigger.base.base.property_value_changed();
            let fire = (value != 0).then(|| {
                let name = trigger.name().to_owned();
                let object = trigger
                    .script_input
                    .scripted_object()
                    .expect("a changed script trigger has a scripted object");
                (object, name)
            });
            Some(fire)
        }) else {
            return false;
        };
        let Some(fire) = pending else {
            return true;
        };
        if let Some((object, name)) = fire {
            crate::mechanical_port::source::scripted::scripted_object::ScriptedObject::trigger_occurrence(&object, name);
        }
        owner.notify_property_changed(
            crate::mechanical_port::source::generated::custom_property_trigger_base::CustomPropertyTriggerBase::PROPERTY_VALUE_PROPERTY_KEY,
        );
        true
    }

    pub fn property_value_changed(&mut self) {
        self.base.base.property_value_changed();
        if self.property_value() != 0 {
            let name = self.name().to_owned();
            let object = self
                .script_input
                .scripted_object()
                .expect("a changed script trigger has a scripted object");
            crate::mechanical_port::source::scripted::scripted_object::ScriptedObject::trigger_occurrence(&object, name);
        }
    }
}

impl ScriptInputBehavior for ScriptInputTrigger {
    fn script_input(&self) -> &ScriptInput {
        &self.script_input
    }

    fn script_input_mut(&mut self) -> &mut ScriptInput {
        &mut self.script_input
    }

    fn validate_for_script_init(&self) -> bool {
        ScriptInputTrigger::validate_for_script_init(self)
    }
}

impl CustomPropertyTriggerBaseCallbacks for ScriptInputTrigger {
    fn fire(
        &mut self,
        value: &mut crate::mechanical_port::source::core::field_types::core_callback_type::CallbackData<'_>,
    ) {
        self.base.base.fire(value);
    }

    fn property_value_changed(&mut self) {
        ScriptInputTrigger::property_value_changed(self);
    }

    fn notify_property_changed(&mut self, property_key: u16) {
        self.base
            .base
            .base
            .base
            .base
            .base
            .base
            .base
            .notify_property_changed(property_key);
    }
}

impl Drop for ScriptInputTrigger {
    fn drop(&mut self) {
        if let (Some(this), Some(object)) =
            (self.base.handle(), self.script_input.scripted_object())
        {
            object.with_mut(|object| object.scripted_object_remove_property(&this));
        }
    }
}

impl std::ops::Deref for ScriptInputTrigger {
    type Target = ScriptInputTriggerBase;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for ScriptInputTrigger {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
