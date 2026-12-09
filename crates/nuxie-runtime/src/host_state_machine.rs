//! Host projections over the translated state-machine occurrence.

mod listener_invocation;
pub(crate) mod nested_events;
#[cfg(test)]
mod settle_tests;
pub use listener_invocation::{
    ListenerInvocationKind, ScriptGamepadInputChange, ScriptGamepadMappingKind,
    ScriptGamepadSnapshot, ScriptListenerInvocation, ScriptPointerEventKind,
};

use crate::mechanical_port::source::{
    advance_flags::AdvanceFlags,
    animation::{
        animation_state::AnimationState,
        state_machine::StateMachine,
        state_machine_instance::{EventReport, RuntimeStateMachineInstanceHandle},
    },
    artboard::{Artboard, RuntimeArtboardInstanceHandle},
    core::CoreHandle,
    file::RuntimeFileHandle,
    generated::{component_base::ComponentBase, core_registry::CoreRegistry},
    input::{
        focus_manager::FocusManager,
        focusable::{Key, KeyModifiers},
    },
    math::vec2d::Vec2D,
    open_url_event::OpenUrlEvent,
};
use crate::{RuntimeGeometryHitOccurrence, RuntimeGeometryHitPathSegment, RuntimeListRowKey};
use std::cell::RefCell;

pub use crate::mechanical_port::source::{
    animation::state_machine_instance::{FieldText, FocusState},
    hit_result::HitResult as RuntimeHitResult,
};

impl RuntimeHitResult {
    pub fn is_hit(self) -> bool {
        self != Self::None
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RuntimeEventPropertyValue {
    Number(f32),
    Bool(bool),
    String(Vec<u8>),
    Color(u32),
    Enum(u64),
    Trigger(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeEventProperty {
    pub name: Option<String>,
    pub value: RuntimeEventPropertyValue,
}

#[derive(Clone, Debug)]
pub struct StateMachineEventStringProperty {
    name: String,
    value: String,
}
impl StateMachineEventStringProperty {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn value(&self) -> &str {
        &self.value
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StateMachineInputKind {
    Bool,
    Number,
    Trigger,
}

/// An owned observation. Mutations go through the machine's real input owner.
#[derive(Clone, Debug)]
pub struct StateMachineInputInstance {
    index: usize,
    name: String,
    kind: StateMachineInputKind,
    bool_value: Option<bool>,
    number_value: Option<f32>,
    fired: bool,
}

impl StateMachineInputInstance {
    pub fn index(&self) -> usize {
        self.index
    }
    pub fn name(&self) -> Option<&str> {
        Some(&self.name)
    }
    pub fn kind(&self) -> StateMachineInputKind {
        self.kind
    }
    pub fn input_core_type(&self) -> u16 {
        match self.kind {
            StateMachineInputKind::Bool => 59,
            StateMachineInputKind::Number => 56,
            StateMachineInputKind::Trigger => 58,
        }
    }
    pub fn bool_value(&self) -> Option<bool> {
        self.bool_value
    }
    pub fn number_value(&self) -> Option<f32> {
        self.number_value
    }
    pub fn trigger_fired(&self) -> bool {
        self.fired
    }
}

pub type RuntimeStateMachineInput = StateMachineInputInstance;

#[derive(Clone, Debug)]
pub struct RuntimeLayerState {
    pub handle: CoreHandle,
    pub core_type: u16,
}

/// An owned observation of the ordinary animation currently selected by one
/// state-machine layer.
///
/// The translated layer retains the live animation instance. Hosts receive a
/// snapshot because borrowing that instance across the translated owner's
/// `RefCell` boundary would let a reference outlive its owner borrow.
#[derive(Clone, Debug, PartialEq)]
pub struct StateMachineCurrentAnimation {
    animation_index: usize,
    name: String,
    time: f32,
}

impl StateMachineCurrentAnimation {
    pub fn animation_index(&self) -> usize {
        self.animation_index
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn time(&self) -> f32 {
        self.time
    }
}

/// Live occurrence associated with a reported event or host-routed pointer event.
///
/// The path and repetition records must come from translated live-occurrence
/// observations. This DTO only carries that information through the event
/// queue; it does not own or reconstruct an authored graph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StateMachineEventContext {
    path: Vec<RuntimeGeometryHitPathSegment>,
    occurrence: Vec<RuntimeGeometryHitOccurrence>,
    rows: Vec<RuntimeListRowKey>,
    view_model_instance_id: Option<u64>,
}

impl StateMachineEventContext {
    pub fn new(
        path: Vec<RuntimeGeometryHitPathSegment>,
        occurrence: Vec<RuntimeGeometryHitOccurrence>,
    ) -> Self {
        Self {
            path,
            occurrence,
            rows: Vec::new(),
            view_model_instance_id: None,
        }
    }

    /// The same context with the keyed list rows its path passes through.
    pub fn with_rows(mut self, rows: Vec<RuntimeListRowKey>) -> Self {
        self.rows = rows;
        self
    }

    pub fn view_model_instance_id(&self) -> Option<u64> {
        self.view_model_instance_id
    }

    pub fn path(&self) -> &[RuntimeGeometryHitPathSegment] {
        &self.path
    }

    pub fn occurrence(&self) -> &[RuntimeGeometryHitOccurrence] {
        &self.occurrence
    }

    /// The keyed list rows the path passes through, in path order: one for
    /// each step whose host is a keyed list, naming that host and the key
    /// the row was mounted by. Steps through lists that are not keyed have
    /// none; their rows are in `occurrence`.
    pub fn rows(&self) -> &[RuntimeListRowKey] {
        &self.rows
    }

    /// Heap bytes retained by the owned path, occurrence and row records,
    /// row keys included.
    #[doc(hidden)]
    pub(crate) fn owned_bytes_parts(
        path: &[RuntimeGeometryHitPathSegment],
        occurrence: &[RuntimeGeometryHitOccurrence],
        rows: &[RuntimeListRowKey],
    ) -> Option<usize> {
        let rows = rows.iter().try_fold(
            rows.len()
                .checked_mul(std::mem::size_of::<RuntimeListRowKey>())?,
            |total, row| total.checked_add(row.key.len()),
        )?;
        path.len()
            .checked_mul(std::mem::size_of::<RuntimeGeometryHitPathSegment>())?
            .checked_add(
                occurrence
                    .len()
                    .checked_mul(std::mem::size_of::<RuntimeGeometryHitOccurrence>())?,
            )?
            .checked_add(rows)
    }

    pub fn owned_bytes(&self) -> Option<usize> {
        Self::owned_bytes_parts(&self.path, &self.occurrence, &self.rows)
    }
}

impl RuntimeLayerState {
    pub fn native_handle(&self) -> CoreHandle {
        self.handle.clone()
    }
}

#[derive(Clone, Debug)]
pub struct StateMachineReportedEvent {
    event: CoreHandle,
    local_index: Option<usize>,
    source_artboard_global_id: Option<u32>,
    core_type: u16,
    name: Option<String>,
    url: Option<String>,
    target: Option<String>,
    seconds_delay: f32,
    properties: Vec<RuntimeEventProperty>,
    string_properties: Vec<StateMachineEventStringProperty>,
    context: Option<StateMachineEventContext>,
    listener_target_local_id: Option<usize>,
    field_text: Option<FieldText>,
    host_sequence: u64,
}

impl StateMachineReportedEvent {
    pub(crate) fn from_native(
        report: EventReport,
        artboard: &RuntimeArtboardInstanceHandle,
        context: Option<StateMachineEventContext>,
    ) -> Option<Self> {
        let local_index = report.event.as_ref().and_then(|event| {
            artboard.with_artboard(|a| usize::try_from(a.base.object_index(event)).ok())
        });
        Self::from_native_with_local_index(report, artboard, local_index, context)
    }

    pub(crate) fn from_native_with_local_index(
        report: EventReport,
        artboard: &RuntimeArtboardInstanceHandle,
        local_index: Option<usize>,
        context: Option<StateMachineEventContext>,
    ) -> Option<Self> {
        let event = report.event?;
        let core_type = event.core_type()?;
        let listener_target_local_id = report
            .listener_target
            .and_then(|target| usize::try_from(target).ok());
        let name =
            CoreRegistry::get_string_handle(&event, i32::from(ComponentBase::NAME_PROPERTY_KEY))
                .filter(|name| !name.is_empty());
        let (url, target) = event
            .with_downcast::<OpenUrlEvent, _>(|event| {
                let target = match event.base.target_value() {
                    1 => "_self",
                    2 => "_parent",
                    3 => "_top",
                    _ => "_blank",
                };
                (Some(event.base.url().to_owned()), Some(target.to_owned()))
            })
            .unwrap_or_default();
        let properties = event_properties(&event);
        let string_properties = properties
            .iter()
            .filter_map(|property| {
                let RuntimeEventPropertyValue::String(value) = &property.value else {
                    return None;
                };
                Some(StateMachineEventStringProperty {
                    name: property.name.clone().unwrap_or_default(),
                    value: String::from_utf8_lossy(value).into_owned(),
                })
            })
            .collect();
        Some(Self {
            event,
            local_index,
            source_artboard_global_id: crate::host_semantics::source_artboard_global_id(artboard),
            core_type,
            name,
            url,
            target,
            seconds_delay: report.seconds_delay,
            properties,
            string_properties,
            context,
            listener_target_local_id,
            field_text: report.field_text,
            host_sequence: report.host_sequence,
        })
    }
    pub fn native_handle(&self) -> CoreHandle {
        self.event.clone()
    }
    pub fn event_local_index(&self) -> Option<usize> {
        self.local_index
    }
    /// File-global source artboard containing `event_local_index`.
    pub fn source_artboard_global_id(&self) -> Option<u32> {
        self.source_artboard_global_id
    }
    pub fn event_core_type(&self) -> u32 {
        u32::from(self.core_type)
    }
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }
    pub fn seconds_delay(&self) -> f32 {
        self.seconds_delay
    }
    pub fn properties(&self) -> &[RuntimeEventProperty] {
        &self.properties
    }
    pub fn string_properties(&self) -> &[StateMachineEventStringProperty] {
        &self.string_properties
    }

    pub fn context(&self) -> Option<&StateMachineEventContext> {
        self.context.as_ref()
    }

    /// Local id of the object the reporting listener listens on, in the
    /// artboard the event's `context` path leads to (the root when it has no
    /// path). `None` when no listener reported the event.
    pub fn listener_target_local_id(&self) -> Option<usize> {
        self.listener_target_local_id
    }

    /// The text in the field the reporting listener is on, as it stood when
    /// the event was reported. `None` when the listener is not on a text
    /// field, or no listener reported the event.
    pub fn field_text(&self) -> Option<&FieldText> {
        self.field_text.as_ref()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ReportObservationKey {
    event_identity: Option<(usize, usize, u64)>,
    seconds_delay_bits: u32,
}

impl From<&EventReport> for ReportObservationKey {
    fn from(report: &EventReport) -> Self {
        Self {
            event_identity: report.event.as_ref().map(CoreHandle::identity_key),
            seconds_delay_bits: report.seconds_delay.to_bits(),
        }
    }
}

#[derive(Default)]
struct HostReportedEventObservations {
    reports: Vec<ReportObservationKey>,
    contexts: Vec<Option<StateMachineEventContext>>,
    drained: usize,
}

fn event_properties(event: &CoreHandle) -> Vec<RuntimeEventProperty> {
    use crate::mechanical_port::source::generated::{
        custom_property_boolean_base::CustomPropertyBooleanBase as Boolean,
        custom_property_color_base::CustomPropertyColorBase as Color,
        custom_property_enum_base::CustomPropertyEnumBase as Enum,
        custom_property_number_base::CustomPropertyNumberBase as Number,
        custom_property_string_base::CustomPropertyStringBase as StringProperty,
        custom_property_trigger_base::CustomPropertyTriggerBase as Trigger,
    };
    let children = event
        .with(|event| {
            event
                .as_container_component()
                .map(|container| container.children().to_vec())
        })
        .flatten()
        .unwrap_or_default();
    children
        .into_iter()
        .filter_map(|property| {
            let value = if property.is_type_of(Number::TYPE_KEY) {
                RuntimeEventPropertyValue::Number(CoreRegistry::get_double_handle(
                    &property,
                    i32::from(Number::PROPERTY_VALUE_PROPERTY_KEY),
                )?)
            } else if property.is_type_of(Boolean::TYPE_KEY) {
                RuntimeEventPropertyValue::Bool(CoreRegistry::get_bool_handle(
                    &property,
                    i32::from(Boolean::PROPERTY_VALUE_PROPERTY_KEY),
                )?)
            } else if property.is_type_of(StringProperty::TYPE_KEY) {
                RuntimeEventPropertyValue::String(
                    CoreRegistry::get_string_handle(
                        &property,
                        i32::from(StringProperty::PROPERTY_VALUE_PROPERTY_KEY),
                    )?
                    .into_bytes(),
                )
            } else if property.is_type_of(Color::TYPE_KEY) {
                RuntimeEventPropertyValue::Color(CoreRegistry::get_color_handle(
                    &property,
                    i32::from(Color::PROPERTY_VALUE_PROPERTY_KEY),
                )? as u32)
            } else if property.is_type_of(Enum::TYPE_KEY) {
                RuntimeEventPropertyValue::Enum(u64::from(CoreRegistry::get_uint_handle(
                    &property,
                    i32::from(Enum::PROPERTY_VALUE_PROPERTY_KEY),
                )?))
            } else if property.is_type_of(Trigger::TYPE_KEY) {
                RuntimeEventPropertyValue::Trigger(u64::from(CoreRegistry::get_uint_handle(
                    &property,
                    i32::from(Trigger::PROPERTY_VALUE_PROPERTY_KEY),
                )?))
            } else {
                return None;
            };
            let name = CoreRegistry::get_string_handle(
                &property,
                i32::from(ComponentBase::NAME_PROPERTY_KEY),
            )
            .filter(|name| !name.is_empty());
            Some(RuntimeEventProperty { name, value })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RuntimeStateMachineAdvanceResult {
    pub changed: bool,
    pub keep_going: bool,
}

/// The public multi-machine adaptation of StateMachineInstance::advanceAndApply.
/// Machine callbacks run with neither the Artboard nor another machine borrowed.
fn advance_native_state_machines(
    artboard: &RuntimeArtboardInstanceHandle,
    machines: &[RuntimeStateMachineInstanceHandle],
    seconds: f32,
    _advance_view_models: bool,
) -> RuntimeStateMachineAdvanceResult {
    let frame_flags = AdvanceFlags(
        AdvanceFlags::IS_ROOT.0
            | AdvanceFlags::ANIMATE.0
            | AdvanceFlags::ADVANCE_NESTED.0
            | AdvanceFlags::NEW_FRAME.0,
    );
    let mut changed = false;
    for machine in machines {
        changed |= machine.with_instance_mut(|machine| machine.advance(seconds, true));
        if let Some(focus) = machine.with_instance(|machine| machine.focus_manager()) {
            focus.with_focus_manager_mut(FocusManager::drop_focus_if_focus_target_hidden);
        }
    }
    changed |= artboard.advance_internal(seconds, frame_flags);
    changed |= settle_native_state_machines(artboard, machines);
    let mut keep_going = changed || seconds == 0.0;
    keep_going |= machines.iter().any(|machine| {
        machine.with_instance(|machine| {
            machine.has_pending_event_reports() || machine.has_pending_listener_view_model_reports()
        })
    });
    RuntimeStateMachineAdvanceResult {
        changed,
        keep_going,
    }
}

/// The most update passes one settle runs.
const SETTLE_PASS_LIMIT: usize = 5;

/// Test support: one settle's update passes, and whether it ended with the
/// artboard it settled having no component dirt and no layout to solve.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettlePasses {
    pub passes: usize,
    pub settled: bool,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static SETTLES: std::cell::RefCell<Option<Vec<SettlePasses>>> =
        const { std::cell::RefCell::new(None) };
}

/// Test support: the settle loop's limit on update passes.
#[cfg(any(test, feature = "test-support"))]
pub fn settle_pass_limit() -> usize {
    SETTLE_PASS_LIMIT
}

/// Test support: starts (`true`) or stops recording each settle on this
/// thread, and returns the settles recorded since the last start.
#[cfg(any(test, feature = "test-support"))]
pub fn measure_settles(enabled: bool) -> Vec<SettlePasses> {
    SETTLES.with(|settles| settles.replace(enabled.then(Vec::new)).unwrap_or_default())
}

/// The settle half of `advance_native_state_machines`: update, try each
/// machine's transitions and advance by zero without starting a frame, up to
/// `SETTLE_PASS_LIMIT` passes, until no component is dirty and no layout is
/// left to solve.
/// Only an update pass solves the layout, before it updates the components,
/// so a layout marked dirty while they update (a text that reshaped in a
/// font its solve did not measure) waits for the next pass, as upstream's
/// `StateMachineInstance::advanceAndApply` keeps going for it. Whether
/// anything changed.
fn settle_native_state_machines(
    artboard: &RuntimeArtboardInstanceHandle,
    machines: &[RuntimeStateMachineInstanceHandle],
) -> bool {
    let settle_flags = AdvanceFlags(
        AdvanceFlags::IS_ROOT.0 | AdvanceFlags::ANIMATE.0 | AdvanceFlags::ADVANCE_NESTED.0,
    );
    let mut changed = false;
    for _pass in 1..=SETTLE_PASS_LIMIT {
        changed |= artboard.update_pass(true);
        for machine in machines {
            let transitioned = machine.with_instance_mut(|machine| machine.try_change_state());
            if transitioned {
                machine.with_instance_mut(|machine| machine.advance(0.0, false));
                changed = true;
            }
        }
        changed |= artboard.advance_internal(0.0, settle_flags);
        let settled = artboard.with_artboard(|artboard| {
            !artboard.base.has_component_dirt() && !artboard.base.has_dirty_layout()
        });
        #[cfg(any(test, feature = "test-support"))]
        if settled || _pass == SETTLE_PASS_LIMIT {
            SETTLES.with(|settles| {
                if let Some(settles) = settles.borrow_mut().as_mut() {
                    settles.push(SettlePasses {
                        passes: _pass,
                        settled,
                    });
                }
            });
        }
        if settled {
            break;
        }
    }
    changed
}

pub struct StateMachineInstance {
    native: RuntimeStateMachineInstanceHandle,
    artboard: RuntimeArtboardInstanceHandle,
    file: RuntimeFileHandle,
    index: usize,
    host_reported_events: RefCell<HostReportedEventObservations>,
}

impl std::fmt::Debug for StateMachineInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateMachineInstance")
            .field("index", &self.index)
            .field("name", &self.name())
            .finish()
    }
}

impl StateMachineInstance {
    /// Wrap a state machine instance the runtime already runs, as
    /// [`crate::ArtboardInstance::from_native_handle`] wraps an artboard: a
    /// nested artboard's machine, or a component list row's
    /// (`ArtboardComponentList::state_machine_instance`), which its host
    /// advances. `artboard` is the artboard the machine runs on and `index`
    /// is the machine's index in that artboard. The wrapper reads and writes
    /// that same instance.
    pub fn from_native_handle(
        file: RuntimeFileHandle,
        artboard: RuntimeArtboardInstanceHandle,
        index: usize,
        native: RuntimeStateMachineInstanceHandle,
    ) -> Self {
        Self {
            native,
            artboard,
            file,
            index,
            host_reported_events: RefCell::new(HostReportedEventObservations::default()),
        }
    }

    fn native_reported_events(&self) -> Vec<EventReport> {
        self.native.with_instance(|machine| {
            (0..machine.reported_event_count())
                .map(|index| machine.reported_event_at(index))
                .collect()
        })
    }

    fn synchronize_host_reported_events(&self) -> Vec<EventReport> {
        let reports = self.native_reported_events();
        let keys: Vec<_> = reports.iter().map(ReportObservationKey::from).collect();
        let mut observations = self.host_reported_events.borrow_mut();
        let common_prefix = observations
            .reports
            .iter()
            .zip(&keys)
            .take_while(|(previous, current)| previous == current)
            .count();
        if common_prefix < observations.reports.len().min(keys.len())
            || keys.len() < observations.reports.len()
        {
            observations.contexts.truncate(common_prefix);
            observations.drained = observations.drained.min(common_prefix);
        }
        observations.contexts.resize(keys.len(), None);
        observations.reports = keys;
        observations.drained = observations.drained.min(reports.len());
        reports
    }

    fn begin_native_frame(&self) {
        *self.host_reported_events.borrow_mut() = HostReportedEventObservations::default();
    }

    fn attach_context_to_new_reports(
        &self,
        previous_count: usize,
        context: &StateMachineEventContext,
    ) {
        let reports = self.synchronize_host_reported_events();
        let mut observations = self.host_reported_events.borrow_mut();
        for slot in observations
            .contexts
            .iter_mut()
            .take(reports.len())
            .skip(previous_count)
        {
            *slot = Some(context.clone());
        }
    }

    pub fn native_handle(&self) -> RuntimeStateMachineInstanceHandle {
        self.native.clone()
    }
    pub fn native_artboard(&self) -> RuntimeArtboardInstanceHandle {
        self.artboard.clone()
    }
    pub fn native_file(&self) -> RuntimeFileHandle {
        self.file.clone()
    }
    pub fn state_machine_index(&self) -> usize {
        self.index
    }
    pub fn name(&self) -> String {
        self.native.with_instance(|machine| machine.name())
    }
    pub fn input_count(&self) -> usize {
        self.native.with_instance(|machine| machine.input_count())
    }
    pub fn input(&self, index: usize) -> Option<StateMachineInputInstance> {
        let id = u32::try_from(index).ok()?;
        self.native.with_instance(|machine| {
            let input = machine.input(index)?;
            let bool_value = machine.bool_input(id).map(|input| input.value());
            let number_value = machine.number_input(id).map(|input| input.value());
            let trigger = machine.trigger_input(id);
            let kind = if bool_value.is_some() {
                StateMachineInputKind::Bool
            } else if number_value.is_some() {
                StateMachineInputKind::Number
            } else if trigger.is_some() {
                StateMachineInputKind::Trigger
            } else {
                return None;
            };
            Some(StateMachineInputInstance {
                index,
                name: input.name().to_owned(),
                kind,
                bool_value,
                number_value,
                fired: trigger.is_some_and(|trigger| trigger.fired()),
            })
        })
    }
    pub fn input_index_named(&self, name: &str) -> Option<usize> {
        (0..self.input_count()).find(|&index| {
            self.input(index)
                .is_some_and(|input| input.name() == Some(name))
        })
    }
    pub fn input_named(&self, name: &str) -> Option<StateMachineInputInstance> {
        self.input(self.input_index_named(name)?)
    }
    pub fn get_bool(&self, name: &str) -> Option<StateMachineInputInstance> {
        self.input_named(name)
            .filter(|input| input.kind == StateMachineInputKind::Bool)
    }
    pub fn get_number(&self, name: &str) -> Option<StateMachineInputInstance> {
        self.input_named(name)
            .filter(|input| input.kind == StateMachineInputKind::Number)
    }
    pub fn get_trigger(&self, name: &str) -> Option<StateMachineInputInstance> {
        self.input_named(name)
            .filter(|input| input.kind == StateMachineInputKind::Trigger)
    }
    pub fn set_bool(&mut self, index: usize, value: bool) -> bool {
        let Ok(index) = u32::try_from(index) else {
            return false;
        };
        self.native.with_instance_mut(|machine| {
            let Some(input) = machine.bool_input_mut(index) else {
                return false;
            };
            let changed = input.value() != value;
            input.set_value(value);
            changed
        })
    }
    pub fn set_number(&mut self, index: usize, value: f32) -> bool {
        let Ok(index) = u32::try_from(index) else {
            return false;
        };
        self.native.with_instance_mut(|machine| {
            let Some(input) = machine.number_input_mut(index) else {
                return false;
            };
            let changed = input.value() != value;
            input.set_value(value);
            changed
        })
    }
    pub fn fire_trigger(&mut self, index: usize) -> bool {
        let Ok(index) = u32::try_from(index) else {
            return false;
        };
        self.native.with_instance_mut(|machine| {
            let Some(input) = machine.trigger_input_mut(index) else {
                return false;
            };
            input.fire();
            true
        })
    }
    pub fn advance(&mut self, seconds: f32, new_frame: bool) -> bool {
        if new_frame {
            self.begin_native_frame();
        }
        let changed = self
            .native
            .with_instance_mut(|machine| machine.advance(seconds, new_frame));
        self.synchronize_host_reported_events();
        changed
    }
    pub fn advance_and_apply(&mut self, seconds: f32) -> bool {
        self.advance_and_apply_view_models(seconds, true)
    }
    pub fn advance_and_apply_view_models(
        &mut self,
        seconds: f32,
        advance_view_models: bool,
    ) -> bool {
        self.begin_native_frame();
        let changed = self
            .native
            .advance_and_apply_view_models(seconds, advance_view_models);
        self.synchronize_host_reported_events();
        changed
    }

    pub fn advance_and_apply_batch(
        artboard: &mut crate::host_artboard::ArtboardInstance,
        machines: &mut [Self],
        seconds: f32,
        advance_view_models: bool,
    ) -> anyhow::Result<RuntimeStateMachineAdvanceResult> {
        anyhow::ensure!(
            !machines.is_empty(),
            "state-machine advance requires at least one machine"
        );
        let root = artboard.native_handle();
        let root_identity = root.core_handle();
        let mut native = Vec::with_capacity(machines.len());
        for machine in machines.iter() {
            anyhow::ensure!(
                machine.artboard.core_handle() == root_identity,
                "state machine belongs to another Artboard"
            );
            anyhow::ensure!(
                !native
                    .iter()
                    .any(|previous: &RuntimeStateMachineInstanceHandle| previous
                        .downgrade()
                        .ptr_eq(&machine.native.downgrade())),
                "a state-machine occurrence cannot appear twice in one batch"
            );
            native.push(machine.native.clone());
        }
        for machine in machines.iter() {
            machine.begin_native_frame();
        }
        let result = advance_native_state_machines(&root, &native, seconds, advance_view_models);
        for machine in machines.iter() {
            machine.synchronize_host_reported_events();
        }
        Ok(result)
    }
    /// Lay out and advance by zero within the current frame, after a host
    /// changed the scene between the frame's advance and its draw. No time
    /// passes and no frame starts, so reports the frame already made stay
    /// drained and only new ones are returned by `take_reported_events`.
    /// `machine` is the artboard's player machine, when it has one. Whether
    /// anything changed.
    pub fn settle_within_frame(
        artboard: &mut crate::host_artboard::ArtboardInstance,
        machine: Option<&mut Self>,
    ) -> anyhow::Result<bool> {
        let root = artboard.native_handle();
        let native = match machine {
            Some(machine) => {
                anyhow::ensure!(
                    machine.artboard.core_handle() == root.core_handle(),
                    "state machine belongs to another Artboard"
                );
                vec![machine.native.clone()]
            }
            None => Vec::new(),
        };
        Ok(settle_native_state_machines(&root, &native))
    }
    pub fn needs_advance(&self) -> bool {
        self.native.with_instance(|machine| machine.needs_advance())
    }
    pub fn has_listeners(&self) -> bool {
        self.native.with_instance(|machine| machine.has_listeners())
    }
    pub fn changed_state_count(&self) -> usize {
        self.native
            .with_instance(|machine| machine.state_changed_count())
    }
    pub fn changed_state(&self, index: usize) -> Option<RuntimeLayerState> {
        let handle = self
            .native
            .with_instance_mut(|machine| machine.state_changed_by_index(index))?;
        Some(RuntimeLayerState {
            core_type: handle.core_type()?,
            handle,
        })
    }
    pub fn current_animation_count(&self) -> usize {
        self.native
            .with_instance_mut(|machine| machine.current_animation_count())
    }
    pub fn current_animation(&self, index: usize) -> Option<StateMachineCurrentAnimation> {
        let state = self
            .native
            .with_instance_mut(|machine| machine.current_animation_by_index(index))?;
        let animation = state
            .definition()
            .with_downcast::<AnimationState, _>(AnimationState::animation)
            .flatten()?;
        let animation_index = self.artboard.with_artboard(|artboard| {
            (0..artboard.base.animation_count()).find(|&index| {
                artboard.base.animation_handle_at(index).as_ref() == Some(&animation)
            })
        })?;
        let (name, time) =
            state.first_animation(|animation| (animation.name(), animation.time()))?;
        Some(StateMachineCurrentAnimation {
            animation_index,
            name,
            time,
        })
    }
    pub fn layer_count(&self) -> usize {
        let machine = self.native.with_instance(|machine| machine.state_machine());
        machine
            .with_downcast::<StateMachine, _>(|machine| machine.layer_count())
            .unwrap_or(0)
    }
    #[cfg(test)]
    pub fn layer_state(&self, index: usize) -> Option<RuntimeLayerState> {
        let handle = self
            .native
            .with_instance_mut(|machine| machine.layer_state(index))?;
        Some(RuntimeLayerState {
            core_type: handle.core_type()?,
            handle,
        })
    }
    pub fn reported_event_count(&self) -> usize {
        self.synchronize_host_reported_events().len()
    }
    pub fn reported_event(&self, index: usize) -> Option<StateMachineReportedEvent> {
        let report = self.synchronize_host_reported_events().get(index)?.clone();
        let context = self
            .host_reported_events
            .borrow()
            .contexts
            .get(index)
            .cloned()
            .flatten();
        StateMachineReportedEvent::from_native(report, &self.artboard, context)
    }
    pub fn reported_events(&self) -> Vec<StateMachineReportedEvent> {
        (0..self.reported_event_count())
            .filter_map(|index| self.reported_event(index))
            .collect()
    }
    /// Drain root and live nested reports without consuming translated queues.
    ///
    /// Pinned C++ keeps listener-fired reports available until the next
    /// `advance(..., true)` applies them. The host cursor is therefore kept on
    /// this adapter: repeated drains are empty, while native event delivery
    /// still observes the original queue on the following frame. Nested reports
    /// retain a monotonic observation identity across native queue moves; the
    /// host cursor neither retains retired occurrences nor replays old reports.
    pub fn take_reported_events(&mut self) -> Vec<StateMachineReportedEvent> {
        let reports = self.synchronize_host_reported_events();
        let (start, contexts) = {
            let mut observations = self.host_reported_events.borrow_mut();
            let start = observations.drained.min(reports.len());
            observations.drained = reports.len();
            (start, observations.contexts.clone())
        };
        let mut events: Vec<_> = reports
            .into_iter()
            .enumerate()
            .skip(start)
            .filter_map(|(index, report)| {
                StateMachineReportedEvent::from_native(
                    report,
                    &self.artboard,
                    contexts.get(index).cloned().flatten(),
                )
            })
            .collect();
        let after = self
            .artboard
            .with_artboard(|artboard| artboard.host_nested_event_sequence);
        let nested = nested_events::collect(&self.artboard, after);
        if let Some(sequence) = nested.iter().map(|event| event.host_sequence).max() {
            self.artboard
                .with_artboard_mut(|artboard| artboard.host_nested_event_sequence = sequence);
        }
        events.extend(nested);
        events.sort_by_key(|event| event.host_sequence);
        events
    }
    pub fn has_pending_listener_view_model_reports(&self) -> bool {
        self.native
            .with_instance(|machine| machine.has_pending_listener_view_model_reports())
    }
    pub fn submit_gamepads_from_buffer(&mut self, data: &[u8]) -> bool {
        self.native.submit_gamepads_from_buffer(data)
    }
    /// Use host pointer time for scroll drag velocity on this machine.
    pub fn set_pointer_scroll_clock(&mut self, enabled: bool) {
        self.native
            .with_instance_mut(|machine| machine.set_pointer_scroll_clock(enabled));
    }
    /// Whether this machine uses host pointer time for scroll drag velocity.
    pub fn pointer_scroll_clock(&self) -> bool {
        self.native
            .with_instance(|machine| machine.pointer_scroll_clock())
    }
    /// Set the pointer travel distance in points before a `DragSource` press
    /// becomes a drag on this machine.
    pub(crate) fn set_drag_start_distance(&mut self, distance_points: f32) {
        self.native
            .with_instance_mut(|machine| machine.set_drag_start_distance(distance_points));
    }
    /// Pass the player's Reduce Motion preference to this machine.
    pub(crate) fn set_reduce_motion(&mut self, on: bool) {
        self.native
            .with_instance_mut(|machine| machine.set_reduce_motion(on));
    }
    pub fn pointer_down_at(
        &mut self,
        x: f32,
        y: f32,
        timestamp_seconds: f32,
        pointer_id: i32,
    ) -> RuntimeHitResult {
        self.native.with_instance_mut(|machine| {
            machine.pointer_down_at(
                Vec2D::new(x, y),
                timestamp_seconds,
                pointer_id,
                crate::source::pointer_button::PointerButton::Primary,
            )
        })
    }
    pub fn pointer_up_at(
        &mut self,
        x: f32,
        y: f32,
        timestamp_seconds: f32,
        pointer_id: i32,
    ) -> RuntimeHitResult {
        self.native.with_instance_mut(|machine| {
            machine.pointer_up_at(
                Vec2D::new(x, y),
                timestamp_seconds,
                pointer_id,
                crate::source::pointer_button::PointerButton::Primary,
            )
        })
    }
    pub fn pointer_move(
        &mut self,
        x: f32,
        y: f32,
        timestamp_seconds: f32,
        pointer_id: i32,
    ) -> RuntimeHitResult {
        self.native.with_instance_mut(|machine| {
            machine.pointer_move(Vec2D::new(x, y), timestamp_seconds, pointer_id)
        })
    }
    pub fn pointer_down(&mut self, x: f32, y: f32, pointer_id: i32) -> RuntimeHitResult {
        self.native.with_instance_mut(|machine| {
            machine.pointer_down(
                Vec2D::new(x, y),
                pointer_id,
                crate::source::pointer_button::PointerButton::Primary,
            )
        })
    }
    pub fn pointer_down_at_with_event_context(
        &mut self,
        x: f32,
        y: f32,
        timestamp_seconds: f32,
        pointer_id: i32,
        context: &StateMachineEventContext,
    ) -> RuntimeHitResult {
        let previous_count = self.synchronize_host_reported_events().len();
        let result = self.pointer_down_at(x, y, timestamp_seconds, pointer_id);
        self.attach_context_to_new_reports(previous_count, context);
        result
    }
    pub fn pointer_down_with_event_context(
        &mut self,
        x: f32,
        y: f32,
        pointer_id: i32,
        context: &StateMachineEventContext,
    ) -> RuntimeHitResult {
        let previous_count = self.synchronize_host_reported_events().len();
        let result = self.pointer_down(x, y, pointer_id);
        self.attach_context_to_new_reports(previous_count, context);
        result
    }
    pub fn pointer_up(&mut self, x: f32, y: f32, pointer_id: i32) -> RuntimeHitResult {
        self.native.with_instance_mut(|machine| {
            machine.pointer_up(
                Vec2D::new(x, y),
                pointer_id,
                crate::source::pointer_button::PointerButton::Primary,
            )
        })
    }
    pub fn pointer_up_at_with_event_context(
        &mut self,
        x: f32,
        y: f32,
        timestamp_seconds: f32,
        pointer_id: i32,
        context: &StateMachineEventContext,
    ) -> RuntimeHitResult {
        let previous_count = self.synchronize_host_reported_events().len();
        let result = self.pointer_up_at(x, y, timestamp_seconds, pointer_id);
        self.attach_context_to_new_reports(previous_count, context);
        result
    }
    pub fn pointer_up_with_event_context(
        &mut self,
        x: f32,
        y: f32,
        pointer_id: i32,
        context: &StateMachineEventContext,
    ) -> RuntimeHitResult {
        let previous_count = self.synchronize_host_reported_events().len();
        let result = self.pointer_up(x, y, pointer_id);
        self.attach_context_to_new_reports(previous_count, context);
        result
    }
    pub fn pointer_exit(&mut self, x: f32, y: f32, pointer_id: i32) -> RuntimeHitResult {
        self.native
            .with_instance_mut(|machine| machine.pointer_exit(Vec2D::new(x, y), pointer_id))
    }
    pub fn pointer_scroll(
        &mut self,
        x: f32,
        y: f32,
        event: &crate::source::scroll_event::ScrollEvent,
        timestamp_seconds: f32,
        pointer_id: i32,
    ) -> RuntimeHitResult {
        self.native.with_instance_mut(|machine| {
            machine.pointer_scroll(Vec2D::new(x, y), event, timestamp_seconds, pointer_id)
        })
    }
    pub fn wants_scroll(
        &mut self,
        x: f32,
        y: f32,
        event: &crate::source::scroll_event::ScrollEvent,
    ) -> bool {
        self.native
            .with_instance_mut(|machine| machine.wants_scroll(Vec2D::new(x, y), event))
    }
    /// What the pressable elements took since the last read, in the order
    /// they took it (docs/CSS_LAYOUT.md, 4.8).
    pub fn take_presses(&mut self) -> Vec<crate::source::animation::press_group::PressReport> {
        nested_events::collect_presses(&self.artboard, &self.native)
    }
    /// The pointers a CSS scroll took since the last read, each once: those
    /// presses are no longer taps (docs/CSS_LAYOUT.md, 4.5).
    pub fn take_scroll_taken(&mut self) -> Vec<i32> {
        self.native
            .with_instance_mut(|machine| machine.take_scroll_taken())
    }
    /// The swipes committed on CSS `DragSource` elements since the last read,
    /// in the order their pointers lifted.
    pub fn take_swipes(&mut self) -> Vec<crate::drag_source::SwipeReport> {
        nested_events::collect_swipes(&self.artboard, &self.native)
    }
    pub fn has_scroll_latch(&mut self) -> bool {
        self.native
            .with_instance_mut(|machine| machine.has_scroll_latch())
    }
    pub fn has_scroll_target_at(&mut self, x: f32, y: f32) -> bool {
        self.native
            .with_instance_mut(|machine| machine.has_scroll_target_at(Vec2D::new(x, y)))
    }
    pub fn scroll_occluded_at(&mut self, x: f32, y: f32) -> bool {
        self.native
            .with_instance_mut(|machine| machine.scroll_occluded_at(Vec2D::new(x, y)))
    }
    pub fn cancel_scroll(&mut self) {
        self.native
            .with_instance_mut(|machine| machine.cancel_scroll());
    }
    pub fn bind_native_view_model(&mut self, instance: Option<CoreHandle>) {
        self.native
            .with_instance_mut(|machine| machine.bind_view_model_instance(instance));
    }
    pub fn bind_owned_view_model_handle(&mut self, instance: crate::RuntimeOwnedViewModelHandle) {
        self.bind_native_view_model(Some(instance.native_handle()));
    }
    pub fn has_focus_nodes(&self) -> bool {
        self.native
            .with_instance(|machine| machine.has_focus_nodes())
    }
    pub fn focus_state(&self) -> FocusState {
        self.native.with_instance(|machine| machine.focus_state())
    }
    pub fn focus_next(&mut self) -> bool {
        let manager = self.native.with_instance(|machine| machine.focus_manager());
        manager.is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_next))
    }
    pub fn focus_previous(&mut self) -> bool {
        let manager = self.native.with_instance(|machine| machine.focus_manager());
        manager.is_some_and(|manager| manager.with_focus_manager_mut(FocusManager::focus_previous))
    }
    pub fn focus_up(&mut self) -> bool {
        self.native.with_instance_mut(|machine| machine.focus_up())
    }
    pub fn focus_down(&mut self) -> bool {
        self.native
            .with_instance_mut(|machine| machine.focus_down())
    }
    pub fn focus_left(&mut self) -> bool {
        self.native
            .with_instance_mut(|machine| machine.focus_left())
    }
    pub fn focus_right(&mut self) -> bool {
        self.native
            .with_instance_mut(|machine| machine.focus_right())
    }
    pub fn clear_focus(&mut self) {
        let manager = self.native.with_instance(|machine| machine.focus_manager());
        if let Some(manager) = manager {
            manager.with_focus_manager_mut(FocusManager::clear_focus);
        }
    }
    pub fn key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        is_pressed: bool,
        is_repeat: bool,
    ) -> bool {
        self.native.key_input(key, modifiers, is_pressed, is_repeat)
    }
    pub fn text_input(&mut self, text: &str) -> bool {
        self.native.text_input(text)
    }
    pub fn reset_state(&mut self) {
        self.native
            .with_instance_mut(|machine| machine.reset_state());
    }
}
