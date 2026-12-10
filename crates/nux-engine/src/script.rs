//! Flat DOD Luau scripting table (`ScriptTable`) backed by `nuxie-luau-vm`.
//!
//! Supports `ScriptedDrawable` (603), `ScriptedLayout` (637), `ScriptedPathEffect` (640),
//! `ScriptedTransitionCondition` (647), `ScriptedInterpolator` (972), and `ScriptInput*`
//! (611/626/627/631):
//! - Lazily initializes the safe pure-Rust `nuxie_luau_vm::Vm` ONLY when a script
//!   asset is loaded (zero startup/per-frame cost for script-free scenes).
//! - Pre-interns lifecycle method handles (`init`, `advance`, `draw`, `measure`,
//!   `resize`, `evaluate`, `interpolate`) on instantiation — zero string lookup per frame.
//! - Enforces a strict per-call instruction step budget via `Vm::set_interrupt` so
//!   runaway scripts fail safely without hanging a frame.
//! - Direct `nuxie_render_api` draw command bridge (`drawRect`, `drawCircle`) with
//!   zero `mechanical_port` dependency.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use nux_kernels::math::{aabb::Aabb, mat2d::Mat2D, path_types::PathDirection, raw_path::RawPath};
use nuxie_luau_vm::{Function, HostError, Limits, Table, Value, Vm};
use nuxie_render_api::{
    BlendMode, ColorInt, Factory, FillRule, Mat2D as RenderMat2D, RenderPaintStyle, Renderer,
};

use crate::id::{NodeIdx, ScriptId};
use crate::nxcb::BorrowedValue;
use crate::tree::{NodeFlags, TreeTable};

pub const TYPE_SCRIPTED_DRAWABLE: u16 = 603;
pub const TYPE_SCRIPT_INPUT_NUMBER: u16 = 611;
pub const TYPE_SCRIPT_INPUT_COLOR: u16 = 626;
pub const TYPE_SCRIPT_INPUT_STRING: u16 = 627;
pub const TYPE_SCRIPT_INPUT_BOOLEAN: u16 = 631;
pub const TYPE_SCRIPTED_LAYOUT: u16 = 637;
pub const TYPE_SCRIPTED_PATH_EFFECT: u16 = 640;
pub const TYPE_SCRIPTED_TRANSITION_CONDITION: u16 = 647;
pub const TYPE_SCRIPTED_INTERPOLATOR: u16 = 972;

pub const PROP_COMPONENT_NAME: u16 = 4;
pub const PROP_CUSTOM_NUMBER_VALUE: u16 = 243;
pub const PROP_CUSTOM_BOOL_VALUE: u16 = 245;
pub const PROP_CUSTOM_STRING_VALUE: u16 = 246;
pub const PROP_CUSTOM_COLOR_VALUE: u16 = 836;
pub const PROP_SCRIPTED_DRAWABLE_ASSET_ID: u16 = 848;
pub const PROP_SCRIPTED_PATH_EFFECT_ASSET_ID: u16 = 912;
pub const PROP_SCRIPTED_TRANSITION_ASSET_ID: u16 = 931;
pub const PROP_SCRIPTED_INTERPOLATOR_ASSET_ID: u16 = 1015;

/// Default instruction-budget cap per single script callback invocation.
pub const DEFAULT_SCRIPT_STEP_BUDGET: u64 = 500_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ScriptProtocol {
    Drawable = 0,
    Layout = 1,
    PathEffect = 2,
    TransitionCondition = 3,
    Interpolator = 4,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScriptInputValue {
    Number(f64),
    Bool(bool),
    String(String),
    Color(ColorInt),
}

/// Immediate draw command emitted by a `ScriptedDrawable::draw(self, renderer)` callback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScriptDrawCmd {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: ColorInt,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        color: ColorInt,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptError {
    VmInit(String),
    LoadFailed(String),
    Runtime(String),
    BudgetExceeded,
    MissingAsset(u32),
}

struct ScriptAsset {
    name: String,
    bytecode: Vec<u8>,
}

struct PreInternedMethods {
    self_table: Table,
    advance: Option<Function>,
    draw: Option<Function>,
    measure: Option<Function>,
    resize: Option<Function>,
    evaluate: Option<Function>,
    interpolate: Option<Function>,
}

/// One live script node instance in [`ScriptTable`].
pub struct ScriptEntry {
    pub alive: bool,
    pub node: NodeIdx,
    pub protocol: ScriptProtocol,
    pub asset_id: u32,
    pub initialized: bool,
    pub solved_width: f32,
    pub solved_height: f32,
    pub inputs: HashMap<String, ScriptInputValue>,
    methods: Option<PreInternedMethods>,
    pub last_error: Option<ScriptError>,
}

impl ScriptEntry {
    fn new(node: NodeIdx, protocol: ScriptProtocol) -> Self {
        Self {
            alive: true,
            node,
            protocol,
            asset_id: u32::MAX,
            initialized: false,
            solved_width: 0.0,
            solved_height: 0.0,
            inputs: HashMap::new(),
            methods: None,
            last_error: None,
        }
    }
}

struct ScriptInputSlot {
    alive: bool,
    owner_script: ScriptId,
    name: String,
    value: ScriptInputValue,
}

/// Statistics returned by [`ScriptTable::advance`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptAdvanceStats {
    pub scripts_advanced: usize,
    pub owes_time: bool,
}

/// Flat DOD script runtime backed by a lazily created safe `nuxie_luau_vm::Vm`.
pub struct ScriptTable {
    vm: Option<Vm>,
    step_counter: Rc<Cell<u64>>,
    step_budget: Rc<Cell<u64>>,
    draw_cmds: Rc<RefCell<Vec<ScriptDrawCmd>>>,
    renderer_table: Option<Table>,

    assets: HashMap<u32, ScriptAsset>,
    scripts: Vec<ScriptEntry>,
    free_scripts: Vec<ScriptId>,
    input_slots: Vec<ScriptInputSlot>,
    free_input_slots: Vec<u32>,
    raw_path_scratch: RawPath,
}

impl ScriptTable {
    pub fn new() -> Self {
        Self {
            vm: None,
            step_counter: Rc::new(Cell::new(0)),
            step_budget: Rc::new(Cell::new(DEFAULT_SCRIPT_STEP_BUDGET)),
            draw_cmds: Rc::new(RefCell::new(Vec::new())),
            renderer_table: None,
            assets: HashMap::new(),
            scripts: Vec::new(),
            free_scripts: Vec::new(),
            input_slots: Vec::new(),
            free_input_slots: Vec::new(),
            raw_path_scratch: RawPath::default(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.scripts.is_empty()
    }

    /// Configure the per-call interrupt step budget (default `500_000`).
    pub fn set_step_budget(&mut self, max_steps: u64) {
        self.step_budget.set(max_steps.max(1));
    }

    /// Register compiled Luau bytecode for `asset_id`.
    pub fn register_bytecode(&mut self, asset_id: u32, name: impl Into<String>, bytecode: Vec<u8>) {
        self.assets.insert(
            asset_id,
            ScriptAsset {
                name: name.into(),
                bytecode,
            },
        );
        // Bind any waiting script instances that already point to `asset_id`.
        let waiting: Vec<ScriptId> = self
            .scripts
            .iter()
            .enumerate()
            .filter(|(_, s)| s.alive && s.asset_id == asset_id && s.methods.is_none())
            .map(|(i, _)| ScriptId(i as u32))
            .collect();
        for sid in waiting {
            let _ = self.instantiate_script(sid);
        }
    }

    pub fn alloc_script(&mut self, node: NodeIdx, protocol: ScriptProtocol) -> ScriptId {
        let entry = ScriptEntry::new(node, protocol);
        if let Some(reused) = self.free_scripts.pop() {
            if let Some(slot) = self.scripts.get_mut(reused.as_usize()) {
                *slot = entry;
            }
            reused
        } else {
            let id = ScriptId(self.scripts.len() as u32);
            self.scripts.push(entry);
            id
        }
    }

    pub fn retire_script(&mut self, id: ScriptId) {
        if let Some(s) = self.scripts.get_mut(id.as_usize())
            && s.alive
        {
            s.alive = false;
            s.methods = None;
            s.inputs.clear();
            self.free_scripts.push(id);
        }
    }

    pub fn alloc_input_slot(&mut self, owner_script: ScriptId, initial: ScriptInputValue) -> u32 {
        let slot = ScriptInputSlot {
            alive: true,
            owner_script,
            name: String::new(),
            value: initial,
        };
        if let Some(reused) = self.free_input_slots.pop() {
            if let Some(dst) = self.input_slots.get_mut(reused as usize) {
                *dst = slot;
            }
            reused
        } else {
            let id = self.input_slots.len() as u32;
            self.input_slots.push(slot);
            id
        }
    }

    pub fn retire_input_slot(&mut self, id: u32) {
        if let Some(slot) = self.input_slots.get_mut(id as usize)
            && slot.alive
        {
            slot.alive = false;
            self.free_input_slots.push(id);
        }
    }

    #[inline]
    pub fn script(&self, id: ScriptId) -> Option<&ScriptEntry> {
        self.scripts.get(id.as_usize()).filter(|s| s.alive)
    }

    pub fn set_script_property(
        &mut self,
        id: ScriptId,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let resolved_aid = match (property, value) {
            (
                PROP_SCRIPTED_DRAWABLE_ASSET_ID
                | PROP_SCRIPTED_PATH_EFFECT_ASSET_ID
                | PROP_SCRIPTED_TRANSITION_ASSET_ID
                | PROP_SCRIPTED_INTERPOLATOR_ASSET_ID,
                BorrowedValue::Unsigned(aid),
            ) => Some(aid),
            (
                PROP_SCRIPTED_DRAWABLE_ASSET_ID
                | PROP_SCRIPTED_PATH_EFFECT_ASSET_ID
                | PROP_SCRIPTED_TRANSITION_ASSET_ID
                | PROP_SCRIPTED_INTERPOLATOR_ASSET_ID,
                BorrowedValue::Asset(name),
            ) => self
                .assets
                .iter()
                .find_map(|(&aid, a)| (a.name == name).then_some(aid)),
            _ => None,
        };
        let Some(aid) = resolved_aid else {
            return false;
        };
        let Some(s) = self.scripts.get_mut(id.as_usize()).filter(|s| s.alive) else {
            return false;
        };
        if s.asset_id == aid && s.methods.is_some() {
            return false;
        }
        s.asset_id = aid;
        s.methods = None;
        s.initialized = false;
        s.last_error = None;
        let _ = self.instantiate_script(id);
        true
    }

    pub fn set_input_property(
        &mut self,
        slot_id: u32,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let Some(slot) = self.input_slots.get_mut(slot_id as usize) else {
            return false;
        };
        if !slot.alive {
            return false;
        }
        let changed = match (property, value) {
            (PROP_COMPONENT_NAME, BorrowedValue::Text(name)) => {
                if slot.name != name {
                    slot.name.clear();
                    slot.name.push_str(name);
                    true
                } else {
                    false
                }
            }
            (PROP_CUSTOM_NUMBER_VALUE, BorrowedValue::Number(v)) => {
                let next = ScriptInputValue::Number(f64::from(v));
                let c = slot.value != next;
                slot.value = next;
                c
            }
            (PROP_CUSTOM_BOOL_VALUE, BorrowedValue::Bool(v)) => {
                let next = ScriptInputValue::Bool(v);
                let c = slot.value != next;
                slot.value = next;
                c
            }
            (PROP_CUSTOM_STRING_VALUE, BorrowedValue::Text(s)) => {
                let next = ScriptInputValue::String(s.to_owned());
                let c = slot.value != next;
                slot.value = next;
                c
            }
            (PROP_CUSTOM_COLOR_VALUE, BorrowedValue::Color(c)) => {
                let next = ScriptInputValue::Color(c);
                let ch = slot.value != next;
                slot.value = next;
                ch
            }
            _ => false,
        };
        if changed && !slot.name.is_empty() {
            let owner = slot.owner_script;
            let name = slot.name.clone();
            let val = slot.value.clone();
            self.write_script_input(owner, &name, val);
        }
        changed
    }

    /// Write a named input value into a script's `self` table directly.
    pub fn write_script_input(&mut self, id: ScriptId, name: &str, value: ScriptInputValue) {
        if let Some(s) = self.scripts.get_mut(id.as_usize()).filter(|s| s.alive) {
            s.inputs.insert(name.to_owned(), value.clone());
            if let Some(methods) = s.methods.as_ref() {
                let tbl = methods.self_table.clone();
                if let Some(vm) = self.vm.as_mut() {
                    let _ = set_table_input(vm, &tbl, name, &value);
                }
            }
        }
    }

    /// Read a numeric field directly from a script's `self` table (useful for state inspection).
    pub fn read_self_number(&mut self, id: ScriptId, field: &str) -> Option<f64> {
        let tbl = self
            .scripts
            .get(id.as_usize())
            .filter(|s| s.alive)
            .and_then(|s| s.methods.as_ref())
            .map(|m| m.self_table.clone())?;
        let vm = self.vm.as_mut()?;
        tbl.get::<_, f64>(vm, field).ok()
    }

    fn ensure_vm(&mut self) -> Result<(), ScriptError> {
        if self.vm.is_some() {
            return Ok(());
        }
        let mut vm = Vm::with_limits(Limits::default())
            .map_err(|e| ScriptError::VmInit(format!("{e:?}")))?;
        let counter = Rc::clone(&self.step_counter);
        let budget = Rc::clone(&self.step_budget);
        vm.set_interrupt(move || {
            let next = counter.get().saturating_add(1);
            counter.set(next);
            if next > budget.get() {
                Err(HostError::from(nuxie_luau_vm::Error::Host(
                    "script step budget exceeded".to_owned(),
                )))
            } else {
                Ok(())
            }
        });

        // Build shared lightweight renderer canvas table (`drawRect`, `drawCircle`).
        // `HostCtx::arg` uses Lua's 1-based argument indexing.
        let cmds_rect = Rc::clone(&self.draw_cmds);
        let draw_rect = vm
            .create_host_function("drawRect", move |ctx| {
                let x = arg_f64(ctx, 1) as f32;
                let y = arg_f64(ctx, 2) as f32;
                let w = arg_f64(ctx, 3) as f32;
                let h = arg_f64(ctx, 4) as f32;
                let color = arg_f64(ctx, 5) as u32;
                cmds_rect
                    .borrow_mut()
                    .push(ScriptDrawCmd::Rect { x, y, w, h, color });
                Ok(0)
            })
            .map_err(|e| ScriptError::VmInit(format!("{e:?}")))?;

        let cmds_circle = Rc::clone(&self.draw_cmds);
        let draw_circle = vm
            .create_host_function("drawCircle", move |ctx| {
                let cx = arg_f64(ctx, 1) as f32;
                let cy = arg_f64(ctx, 2) as f32;
                let r = arg_f64(ctx, 3) as f32;
                let color = arg_f64(ctx, 4) as u32;
                cmds_circle
                    .borrow_mut()
                    .push(ScriptDrawCmd::Circle { cx, cy, r, color });
                Ok(0)
            })
            .map_err(|e| ScriptError::VmInit(format!("{e:?}")))?;

        let renderer_tbl = vm
            .create_table()
            .map_err(|e| ScriptError::VmInit(format!("{e:?}")))?;
        renderer_tbl
            .set(&mut vm, "drawRect", draw_rect)
            .map_err(|e| ScriptError::VmInit(format!("{e:?}")))?;
        renderer_tbl
            .set(&mut vm, "drawCircle", draw_circle)
            .map_err(|e| ScriptError::VmInit(format!("{e:?}")))?;

        self.renderer_table = Some(renderer_tbl);
        self.vm = Some(vm);
        Ok(())
    }

    fn reset_budget(&self) {
        self.step_counter.set(0);
    }

    fn map_vm_err(&self, err: nuxie_luau_vm::Error) -> ScriptError {
        if self.step_counter.get() > self.step_budget.get() {
            ScriptError::BudgetExceeded
        } else {
            ScriptError::Runtime(format!("{err:?}"))
        }
    }

    /// Instantiate a script's Luau chunk, pre-intern all optional method slots,
    /// apply inputs, and invoke `init(self)` if present.
    pub fn instantiate_script(&mut self, id: ScriptId) -> Result<(), ScriptError> {
        let (asset_id, inputs_snapshot) = {
            let Some(s) = self.scripts.get(id.as_usize()).filter(|s| s.alive) else {
                return Ok(());
            };
            (s.asset_id, s.inputs.clone())
        };
        if asset_id == u32::MAX {
            return Ok(());
        }
        let Some((name, bytecode)) = self
            .assets
            .get(&asset_id)
            .map(|a| (a.name.clone(), a.bytecode.clone()))
        else {
            return Err(ScriptError::MissingAsset(asset_id));
        };

        self.ensure_vm()?;
        self.reset_budget();

        let step_counter = Rc::clone(&self.step_counter);
        let step_budget = Rc::clone(&self.step_budget);
        let map_err = |err: nuxie_luau_vm::Error| -> ScriptError {
            if step_counter.get() > step_budget.get() {
                ScriptError::BudgetExceeded
            } else {
                ScriptError::Runtime(format!("{err:?}"))
            }
        };

        let methods_res: Result<PreInternedMethods, ScriptError> = (|| {
            let Some(vm) = self.vm.as_mut() else {
                return Err(ScriptError::VmInit("vm missing".into()));
            };
            let chunk = vm
                .load(name.as_bytes(), &bytecode)
                .map_err(|e| ScriptError::LoadFailed(format!("{e:?}")))?;
            let top: Value = chunk.call(vm, ()).map_err(&map_err)?;
            let self_table: Table = match top {
                Value::Function(gen_fn) => gen_fn.call::<(), Table>(vm, ()).map_err(&map_err)?,
                Value::Table(tbl) => tbl,
                _ => {
                    return Err(ScriptError::Runtime(
                        "script chunk must return a generator function or instance table".into(),
                    ));
                }
            };
            for (k, v) in &inputs_snapshot {
                let _ = set_table_input(vm, &self_table, k, v);
            }
            let init = get_optional_fn(vm, &self_table, "init");
            let advance = get_optional_fn(vm, &self_table, "advance");
            let draw = get_optional_fn(vm, &self_table, "draw");
            let measure = get_optional_fn(vm, &self_table, "measure");
            let resize = get_optional_fn(vm, &self_table, "resize");
            let evaluate = get_optional_fn(vm, &self_table, "evaluate");
            let interpolate = get_optional_fn(vm, &self_table, "interpolate");

            if let Some(init_fn) = init.as_ref() {
                step_counter.set(0);
                let _: Value = init_fn.call(vm, self_table.clone()).map_err(&map_err)?;
            }

            Ok(PreInternedMethods {
                self_table,
                advance,
                draw,
                measure,
                resize,
                evaluate,
                interpolate,
            })
        })();

        match methods_res {
            Ok(methods) => {
                if let Some(s) = self.scripts.get_mut(id.as_usize()) {
                    s.methods = Some(methods);
                    s.initialized = true;
                    s.last_error = None;
                }
                Ok(())
            }
            Err(err) => {
                if let Some(s) = self.scripts.get_mut(id.as_usize()) {
                    s.last_error = Some(err.clone());
                }
                Err(err)
            }
        }
    }

    /// Advance all live awake scripts by `dt` seconds via pre-interned `advance(self, dt)`.
    /// Zero cost when `scripts.is_empty()`.
    pub fn advance(&mut self, dt: f32, tree: &TreeTable) -> ScriptAdvanceStats {
        if self.scripts.is_empty() || self.vm.is_none() {
            return ScriptAdvanceStats::default();
        }
        let mut stats = ScriptAdvanceStats::default();
        for i in 0..self.scripts.len() {
            let (node, maybe_call) = {
                let s = &self.scripts[i];
                if !s.alive || !tree.is_idx_alive(s.node) {
                    continue;
                }
                if tree.any_in_ancestry_has_flag(
                    s.node,
                    NodeFlags(NodeFlags::ASLEEP.0 | NodeFlags::COLLAPSED.0),
                ) {
                    continue;
                }
                let call = s.methods.as_ref().and_then(|m| {
                    m.advance
                        .as_ref()
                        .map(|f| (m.self_table.clone(), f.clone()))
                });
                (s.node, call)
            };
            let _ = node;
            let Some((self_table, adv_fn)) = maybe_call else {
                continue;
            };
            self.reset_budget();
            let call_res = if let Some(vm) = self.vm.as_mut() {
                adv_fn.call::<_, Value>(vm, (self_table, f64::from(dt)))
            } else {
                continue;
            };
            match call_res {
                Ok(val) => {
                    stats.scripts_advanced = stats.scripts_advanced.saturating_add(1);
                    let keep_going = match val {
                        Value::Boolean(b) => b,
                        Value::Nil => false,
                        _ => true,
                    };
                    if keep_going {
                        stats.owes_time = true;
                    }
                    if let Some(s) = self.scripts.get_mut(i) {
                        s.last_error = None;
                    }
                }
                Err(err) => {
                    let mapped = self.map_vm_err(err);
                    if let Some(s) = self.scripts.get_mut(i) {
                        s.last_error = Some(mapped);
                    }
                }
            }
        }
        stats
    }

    /// Call pre-interned `evaluate(self) -> bool` on a `ScriptedTransitionCondition`.
    pub fn evaluate_condition(&mut self, id: ScriptId) -> Result<bool, ScriptError> {
        let Some((self_table, eval_fn)) = self
            .scripts
            .get(id.as_usize())
            .filter(|s| s.alive)
            .and_then(|s| s.methods.as_ref())
            .and_then(|m| {
                m.evaluate
                    .as_ref()
                    .map(|f| (m.self_table.clone(), f.clone()))
            })
        else {
            return Ok(false);
        };
        self.reset_budget();
        let Some(vm) = self.vm.as_mut() else {
            return Ok(false);
        };
        let val: Value = eval_fn
            .call(vm, self_table)
            .map_err(|e| self.map_vm_err(e))?;
        Ok(!matches!(val, Value::Nil | Value::Boolean(false)))
    }

    /// Call pre-interned `interpolate(self, factor) -> f32` on a `ScriptedInterpolator`.
    pub fn evaluate_interpolator(&mut self, id: ScriptId, factor: f32) -> Result<f32, ScriptError> {
        let Some((self_table, interp_fn)) = self
            .scripts
            .get(id.as_usize())
            .filter(|s| s.alive)
            .and_then(|s| s.methods.as_ref())
            .and_then(|m| {
                m.interpolate
                    .as_ref()
                    .map(|f| (m.self_table.clone(), f.clone()))
            })
        else {
            return Ok(factor);
        };
        self.reset_budget();
        let Some(vm) = self.vm.as_mut() else {
            return Ok(factor);
        };
        let out: f64 = interp_fn
            .call(vm, (self_table, f64::from(factor)))
            .map_err(|e| self.map_vm_err(e))?;
        Ok(out as f32)
    }

    /// Call pre-interned `measure(self, max_w, max_h) -> (width, height)` on a `ScriptedLayout`.
    pub fn measure_layout(
        &mut self,
        id: ScriptId,
        max_w: f32,
        max_h: f32,
    ) -> Result<(f32, f32), ScriptError> {
        let Some((self_table, measure_fn)) = self
            .scripts
            .get(id.as_usize())
            .filter(|s| s.alive)
            .and_then(|s| s.methods.as_ref())
            .and_then(|m| {
                m.measure
                    .as_ref()
                    .map(|f| (m.self_table.clone(), f.clone()))
            })
        else {
            return Ok((0.0, 0.0));
        };
        self.reset_budget();
        let Some(vm) = self.vm.as_mut() else {
            return Ok((0.0, 0.0));
        };
        let (w, h): (f64, f64) = measure_fn
            .call(vm, (self_table, f64::from(max_w), f64::from(max_h)))
            .map_err(|e| self.map_vm_err(e))?;
        Ok(((w as f32).max(0.0), (h as f32).max(0.0)))
    }

    /// Notify a `ScriptedLayout` of its solved box size via `resize(self, w, h)`.
    pub fn notify_resize(&mut self, id: ScriptId, width: f32, height: f32) {
        let maybe_call = if let Some(s) = self.scripts.get_mut(id.as_usize()).filter(|s| s.alive) {
            if s.solved_width.to_bits() == width.to_bits()
                && s.solved_height.to_bits() == height.to_bits()
            {
                return;
            }
            s.solved_width = width;
            s.solved_height = height;
            s.methods
                .as_ref()
                .and_then(|m| m.resize.as_ref().map(|f| (m.self_table.clone(), f.clone())))
        } else {
            None
        };
        if let Some((self_table, resize_fn)) = maybe_call {
            self.reset_budget();
            if let Some(vm) = self.vm.as_mut() {
                let _ =
                    resize_fn.call::<_, ()>(vm, (self_table, f64::from(width), f64::from(height)));
            }
        }
    }

    /// Execute a `ScriptedDrawable` / `ScriptedLayout` `draw(self, renderer)` callback
    /// and emit its draw commands directly into `renderer`.
    pub fn draw_script(
        &mut self,
        id: ScriptId,
        world: Mat2D,
        opacity: f32,
        renderer: &mut dyn Renderer,
        factory: &mut dyn Factory,
    ) -> usize {
        let Some((self_table, draw_fn)) = self
            .scripts
            .get(id.as_usize())
            .filter(|s| s.alive)
            .and_then(|s| s.methods.as_ref())
            .and_then(|m| m.draw.as_ref().map(|f| (m.self_table.clone(), f.clone())))
        else {
            return 0;
        };
        let Some(renderer_tbl) = self.renderer_table.clone() else {
            return 0;
        };
        self.draw_cmds.borrow_mut().clear();
        self.reset_budget();
        let res = if let Some(vm) = self.vm.as_mut() {
            draw_fn.call::<_, ()>(vm, (self_table, renderer_tbl))
        } else {
            return 0;
        };
        if let Err(err) = res {
            let mapped = self.map_vm_err(err);
            if let Some(s) = self.scripts.get_mut(id.as_usize()) {
                s.last_error = Some(mapped);
            }
            return 0;
        }
        let cmds: Vec<ScriptDrawCmd> = self.draw_cmds.borrow_mut().drain(..).collect();
        if cmds.is_empty() {
            return 0;
        }
        renderer.save();
        renderer.transform(RenderMat2D(*world.values()));
        let mut count = 0usize;
        for cmd in cmds {
            self.raw_path_scratch.rewind();
            let color = match cmd {
                ScriptDrawCmd::Rect { x, y, w, h, color } => {
                    self.raw_path_scratch
                        .add_rect(Aabb::new(x, y, x + w, y + h), PathDirection::Clockwise);
                    color
                }
                ScriptDrawCmd::Circle { cx, cy, r, color } => {
                    self.raw_path_scratch.add_oval(
                        Aabb::new(cx - r, cy - r, cx + r, cy + r),
                        PathDirection::Clockwise,
                    );
                    color
                }
            };
            let mut rp = factory.make_empty_render_path();
            rp.fill_rule(FillRule::NonZero);
            rp.add_raw_path(self.raw_path_scratch.as_render_path_ref());
            let mut paint = factory.make_render_paint();
            paint.style(RenderPaintStyle::Fill);
            paint.blend_mode(BlendMode::SrcOver);
            paint.color(crate::shape::color_modulate_opacity(color, opacity));
            renderer.draw_path(rp.as_ref(), paint.as_ref());
            count = count.saturating_add(1);
        }
        renderer.restore();
        count
    }
}

impl Default for ScriptTable {
    fn default() -> Self {
        Self::new()
    }
}

fn get_optional_fn(vm: &mut Vm, table: &Table, key: &str) -> Option<Function> {
    match table.get::<_, Value>(vm, key).ok()? {
        Value::Function(f) => Some(f),
        _ => None,
    }
}

fn set_table_input(
    vm: &mut Vm,
    table: &Table,
    name: &str,
    value: &ScriptInputValue,
) -> Result<(), nuxie_luau_vm::Error> {
    match value {
        ScriptInputValue::Number(n) => table.set(vm, name, *n),
        ScriptInputValue::Bool(b) => table.set(vm, name, *b),
        ScriptInputValue::String(s) => table.set(vm, name, s.as_str()),
        ScriptInputValue::Color(c) => table.set(vm, name, f64::from(*c)),
    }
}

fn arg_f64(ctx: &nuxie_luau_vm::HostCtx<'_>, index: usize) -> f64 {
    match ctx.arg(index) {
        Some(nuxie_luau_vm::HostValue::Number(n)) => n,
        _ => 0.0,
    }
}
