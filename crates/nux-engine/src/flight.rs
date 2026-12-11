//! Flat Data-Oriented Design live-move & Magic Move flight table (`FlightTable`).
//!
//! Stores:
//! - `LiveFlight` (62003), `LiveStep` (62001), and `LiveStepUnit` (62002) records.
//! - Active native in-place surface flights (`BeginFlights` / `EndFlights`), driven
//!   by the 4-barrier frame protocol (Size -> Layout -> Pose -> Settle).
//! - Carried `Move` / `flightKey` (61108) damped-spring Magic Move flights that glide
//!   moved or cross-batched boxes smoothly from their pre-commit world rect to their
//!   newly solved world rect.
//!
//! Zero per-frame cost when no flights are active (`!has_active()`).

use std::collections::HashMap;

use nux_kernels::math::mat2d::Mat2D;
use nuxie_render_api::ColorInt;

use crate::id::{BoxId, NodeIdx};
use crate::layout::LayoutTable;
use crate::motion::InterpolatorDef;
use crate::nxcb::BorrowedValue;
use crate::transform::TransformTable;
use crate::tree::{DirtyBits, NodeFlags, NodeKind, TreeTable};

pub const TYPE_LIVE_STEP: u16 = 62001;
pub const TYPE_LIVE_STEP_UNIT: u16 = 62002;
pub const TYPE_LIVE_FLIGHT: u16 = 62003;

pub const PROP_LIVE_STEP_NAME: u16 = 62006;
pub const PROP_LIVE_STEP_FROM_ARTBOARD: u16 = 62007;
pub const PROP_LIVE_STEP_TO_ARTBOARD: u16 = 62008;
pub const PROP_LIVE_STEP_FLIGHT_ANIM_ID: u16 = 62030;

pub const PROP_LIVE_UNIT_INCOMING_KEY: u16 = 62009;
pub const PROP_LIVE_UNIT_OUTGOING_KEY: u16 = 62010;
pub const PROP_LIVE_UNIT_INCOMING_FLIGHT_KEY: u16 = 62011;
pub const PROP_LIVE_UNIT_OUTGOING_FLIGHT_KEY: u16 = 62012;
pub const PROP_LIVE_UNIT_ZOOM: u16 = 62026;
pub const PROP_LIVE_UNIT_TRANSFERS: u16 = 62029;

pub const PROP_LIVE_FLIGHT_KEY: u16 = 62031;
pub const PROP_LIVE_FLIGHT_SIZE_MODE: u16 = 62032;
pub const PROP_LIVE_FLIGHT_PROGRESS: u16 = 62033;
pub const PROP_LIVE_FLIGHT_PATH_X: u16 = 62034;
pub const PROP_LIVE_FLIGHT_PATH_Y: u16 = 62035;
pub const PROP_LIVE_FLIGHT_FADE: u16 = 62036;
pub const PROP_LIVE_FLIGHT_CORNER_TL: u16 = 62037;
pub const PROP_LIVE_FLIGHT_CORNER_TR: u16 = 62038;
pub const PROP_LIVE_FLIGHT_CORNER_BR: u16 = 62039;
pub const PROP_LIVE_FLIGHT_CORNER_BL: u16 = 62040;
pub const PROP_LIVE_FLIGHT_SHADOW_ALPHA: u16 = 62041;
pub const PROP_LIVE_FLIGHT_SHADOW_RED: u16 = 62042;
pub const PROP_LIVE_FLIGHT_SHADOW_GREEN: u16 = 62043;
pub const PROP_LIVE_FLIGHT_SHADOW_BLUE: u16 = 62044;
pub const PROP_LIVE_FLIGHT_SHADOW_BLUR: u16 = 62045;
pub const PROP_LIVE_FLIGHT_SHADOW_OFFSET_X: u16 = 62046;
pub const PROP_LIVE_FLIGHT_SHADOW_OFFSET_Y: u16 = 62047;

/// World-space bounding box snapshot used by surface flights and carried `Move` flights.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub opacity: f32,
}

/// Authored `LiveFlight` (62003) control record.
#[derive(Clone, Debug)]
pub struct LiveFlightRecord {
    pub alive: bool,
    pub node: NodeIdx,
    pub key: u32,
    /// `0` = Scale mode, `1` = Layout mode.
    pub size_mode: u32,
    pub progress: f32,
    pub path_x: f32,
    pub path_y: f32,
    pub fade: f32,
    pub corners: [f32; 4],
    pub shadow_alpha: f32,
    pub shadow_red: f32,
    pub shadow_green: f32,
    pub shadow_blue: f32,
    pub shadow_blur: f32,
    pub shadow_offset_x: f32,
    pub shadow_offset_y: f32,
}

impl LiveFlightRecord {
    fn new(node: NodeIdx) -> Self {
        Self {
            alive: true,
            node,
            key: 0,
            size_mode: 0,
            progress: 0.0,
            path_x: 0.0,
            path_y: 0.0,
            fade: 1.0,
            corners: [-1.0; 4],
            shadow_alpha: -1.0,
            shadow_red: 0.0,
            shadow_green: 0.0,
            shadow_blue: 0.0,
            shadow_blur: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
        }
    }

    #[inline]
    pub fn active_corners(&self) -> Option<[f32; 4]> {
        if self.corners.iter().all(|c| c.is_finite() && *c >= 0.0) {
            Some(self.corners)
        } else {
            None
        }
    }

    #[inline]
    pub fn active_shadow(&self) -> Option<FlightShadowOverride> {
        if self.shadow_alpha.is_finite() && self.shadow_alpha >= 0.0 {
            let a = (self.shadow_alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
            let r = self.shadow_red.clamp(0.0, 255.0).round() as u32;
            let g = self.shadow_green.clamp(0.0, 255.0).round() as u32;
            let b = self.shadow_blue.clamp(0.0, 255.0).round() as u32;
            Some(FlightShadowOverride {
                color: (a << 24) | (r << 16) | (g << 8) | b,
                blur: self.shadow_blur.max(0.0),
                offset_x: self.shadow_offset_x,
                offset_y: self.shadow_offset_y,
            })
        } else {
            None
        }
    }
}

/// Authored `LiveStep` (62001) record.
#[derive(Clone, Debug)]
pub struct LiveStepRecord {
    pub alive: bool,
    pub node: NodeIdx,
    pub name: String,
    pub from_artboard: String,
    pub to_artboard: String,
    pub flight_animation_id: u32,
}

/// Authored `LiveStepUnit` (62002) record.
#[derive(Clone, Debug)]
pub struct LiveStepUnitRecord {
    pub alive: bool,
    pub node: NodeIdx,
    pub step_node: NodeIdx,
    pub incoming_unit_key: u32,
    pub outgoing_unit_key: u32,
    pub incoming_flight_key: u32,
    pub outgoing_flight_key: u32,
    pub zoom: u32,
    pub transfers: bool,
}

/// Active outer-shadow override emitted by a flying `LiveFlight` (`shadowAlpha >= 0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightShadowOverride {
    pub color: ColorInt,
    pub blur: f32,
    pub offset_x: f32,
    pub offset_y: f32,
}

/// Per-element visual override active during a live flight (read by `DrawOrder`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightRenderOverride {
    pub opacity: Option<f32>,
    pub shadow: Option<FlightShadowOverride>,
}

/// Resolved input descriptor for starting an in-place surface flight (`BeginFlights`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedSurfaceFlight {
    pub record_slot: u32,
    pub element: NodeIdx,
    pub from: NodeIdx,
    pub to: NodeIdx,
    pub anchor: NodeIdx,
    pub from_row_root: Option<NodeIdx>,
    pub to_row_root: Option<NodeIdx>,
}

#[derive(Clone, Copy, Debug)]
struct ActiveSurfaceFlight {
    record_slot: u32,
    element: NodeIdx,
    from: NodeIdx,
    to: NodeIdx,
    _anchor: NodeIdx,
    from_row_root: Option<NodeIdx>,
    to_row_root: Option<NodeIdx>,
    last_from: WorldRect,
    last_to: WorldRect,
    has_from: bool,
    has_to: bool,
    render_override: FlightRenderOverride,
}

/// Damped-spring Magic Move flight carried across `Move` / `flightKey` edits.
#[derive(Clone, Copy, Debug)]
struct KeyedSpringFlight {
    node: NodeIdx,
    from_rect: WorldRect,
    elapsed: f32,
    duration: f32,
    spring: InterpolatorDef,
}

/// Flat table owning `LiveFlight`, `LiveStep`, `LiveStepUnit`, active surface
/// flights, and keyed spring flights.
pub struct FlightTable {
    records: Vec<LiveFlightRecord>,
    free_records: Vec<u32>,
    steps: Vec<LiveStepRecord>,
    free_steps: Vec<u32>,
    units: Vec<LiveStepUnitRecord>,
    free_units: Vec<u32>,
    active_surface: Vec<ActiveSurfaceFlight>,
    active_keyed: Vec<KeyedSpringFlight>,
    render_overrides: HashMap<NodeIdx, FlightRenderOverride>,
}

impl FlightTable {
    pub fn new() -> Self {
        Self {
            records: Vec::new(),
            free_records: Vec::new(),
            steps: Vec::new(),
            free_steps: Vec::new(),
            units: Vec::new(),
            free_units: Vec::new(),
            active_surface: Vec::new(),
            active_keyed: Vec::new(),
            render_overrides: HashMap::new(),
        }
    }

    #[inline]
    pub fn has_active(&self) -> bool {
        !self.active_surface.is_empty() || !self.active_keyed.is_empty()
    }

    #[inline]
    pub fn active_surface_count(&self) -> usize {
        self.active_surface.len()
    }

    #[inline]
    pub fn active_keyed_count(&self) -> usize {
        self.active_keyed.len()
    }

    /// Return all node indices currently lifted by an active surface or keyed flight.
    pub fn active_lifted_nodes(&self) -> Vec<NodeIdx> {
        let mut out = Vec::with_capacity(self.active_surface.len() + self.active_keyed.len());
        for f in &self.active_surface {
            if !out.contains(&f.element) {
                out.push(f.element);
            }
        }
        for k in &self.active_keyed {
            if !out.contains(&k.node) {
                out.push(k.node);
            }
        }
        out
    }

    #[inline]
    pub fn owes_time(&self) -> bool {
        !self.active_keyed.is_empty()
    }

    #[inline]
    pub fn render_override(&self, node: NodeIdx) -> Option<FlightRenderOverride> {
        if self.render_overrides.is_empty() {
            return None;
        }
        self.render_overrides.get(&node).copied()
    }

    pub fn alloc_flight_record(&mut self, node: NodeIdx) -> u32 {
        let rec = LiveFlightRecord::new(node);
        if let Some(id) = self.free_records.pop() {
            if let Some(slot) = self.records.get_mut(id as usize) {
                *slot = rec;
            }
            id
        } else {
            let id = self.records.len() as u32;
            self.records.push(rec);
            id
        }
    }

    pub fn retire_flight_record(&mut self, id: u32) {
        if let Some(r) = self.records.get_mut(id as usize)
            && r.alive
        {
            r.alive = false;
            self.free_records.push(id);
            self.active_surface.retain(|f| f.record_slot != id);
        }
    }

    pub fn flight_record(&self, id: u32) -> Option<&LiveFlightRecord> {
        self.records.get(id as usize).filter(|r| r.alive)
    }

    pub fn set_flight_property(
        &mut self,
        id: u32,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let Some(r) = self.records.get_mut(id as usize) else {
            return false;
        };
        if !r.alive {
            return false;
        }
        match (property, value) {
            (PROP_LIVE_FLIGHT_KEY, BorrowedValue::Unsigned(v)) => {
                let c = r.key != v;
                r.key = v;
                c
            }
            (PROP_LIVE_FLIGHT_SIZE_MODE, BorrowedValue::Unsigned(v)) => {
                let c = r.size_mode != v;
                r.size_mode = v;
                c
            }
            (PROP_LIVE_FLIGHT_PROGRESS, BorrowedValue::Number(v)) => {
                let c = r.progress.to_bits() != v.to_bits();
                r.progress = v;
                c
            }
            (PROP_LIVE_FLIGHT_PATH_X, BorrowedValue::Number(v)) => {
                let c = r.path_x.to_bits() != v.to_bits();
                r.path_x = v;
                c
            }
            (PROP_LIVE_FLIGHT_PATH_Y, BorrowedValue::Number(v)) => {
                let c = r.path_y.to_bits() != v.to_bits();
                r.path_y = v;
                c
            }
            (PROP_LIVE_FLIGHT_FADE, BorrowedValue::Number(v)) => {
                let c = r.fade.to_bits() != v.to_bits();
                r.fade = v;
                c
            }
            (PROP_LIVE_FLIGHT_CORNER_TL, BorrowedValue::Number(v)) => {
                let c = r.corners[0].to_bits() != v.to_bits();
                r.corners[0] = v;
                c
            }
            (PROP_LIVE_FLIGHT_CORNER_TR, BorrowedValue::Number(v)) => {
                let c = r.corners[1].to_bits() != v.to_bits();
                r.corners[1] = v;
                c
            }
            (PROP_LIVE_FLIGHT_CORNER_BR, BorrowedValue::Number(v)) => {
                let c = r.corners[2].to_bits() != v.to_bits();
                r.corners[2] = v;
                c
            }
            (PROP_LIVE_FLIGHT_CORNER_BL, BorrowedValue::Number(v)) => {
                let c = r.corners[3].to_bits() != v.to_bits();
                r.corners[3] = v;
                c
            }
            (PROP_LIVE_FLIGHT_SHADOW_ALPHA, BorrowedValue::Number(v)) => {
                let c = r.shadow_alpha.to_bits() != v.to_bits();
                r.shadow_alpha = v;
                c
            }
            (PROP_LIVE_FLIGHT_SHADOW_RED, BorrowedValue::Number(v)) => {
                let c = r.shadow_red.to_bits() != v.to_bits();
                r.shadow_red = v;
                c
            }
            (PROP_LIVE_FLIGHT_SHADOW_GREEN, BorrowedValue::Number(v)) => {
                let c = r.shadow_green.to_bits() != v.to_bits();
                r.shadow_green = v;
                c
            }
            (PROP_LIVE_FLIGHT_SHADOW_BLUE, BorrowedValue::Number(v)) => {
                let c = r.shadow_blue.to_bits() != v.to_bits();
                r.shadow_blue = v;
                c
            }
            (PROP_LIVE_FLIGHT_SHADOW_BLUR, BorrowedValue::Number(v)) => {
                let c = r.shadow_blur.to_bits() != v.to_bits();
                r.shadow_blur = v;
                c
            }
            (PROP_LIVE_FLIGHT_SHADOW_OFFSET_X, BorrowedValue::Number(v)) => {
                let c = r.shadow_offset_x.to_bits() != v.to_bits();
                r.shadow_offset_x = v;
                c
            }
            (PROP_LIVE_FLIGHT_SHADOW_OFFSET_Y, BorrowedValue::Number(v)) => {
                let c = r.shadow_offset_y.to_bits() != v.to_bits();
                r.shadow_offset_y = v;
                c
            }
            _ => false,
        }
    }

    pub fn alloc_step(&mut self, node: NodeIdx) -> u32 {
        let rec = LiveStepRecord {
            alive: true,
            node,
            name: String::new(),
            from_artboard: String::new(),
            to_artboard: String::new(),
            flight_animation_id: u32::MAX,
        };
        if let Some(id) = self.free_steps.pop() {
            if let Some(slot) = self.steps.get_mut(id as usize) {
                *slot = rec;
            }
            id
        } else {
            let id = self.steps.len() as u32;
            self.steps.push(rec);
            id
        }
    }

    pub fn retire_step(&mut self, id: u32) {
        if let Some(s) = self.steps.get_mut(id as usize)
            && s.alive
        {
            s.alive = false;
            self.free_steps.push(id);
        }
    }

    pub fn set_step_property(&mut self, id: u32, property: u16, value: BorrowedValue<'_>) -> bool {
        let Some(s) = self.steps.get_mut(id as usize) else {
            return false;
        };
        if !s.alive {
            return false;
        }
        match (property, value) {
            (PROP_LIVE_STEP_NAME, BorrowedValue::Text(t)) => {
                let c = s.name != t;
                s.name.clear();
                s.name.push_str(t);
                c
            }
            (PROP_LIVE_STEP_FROM_ARTBOARD, BorrowedValue::Text(t)) => {
                let c = s.from_artboard != t;
                s.from_artboard.clear();
                s.from_artboard.push_str(t);
                c
            }
            (PROP_LIVE_STEP_TO_ARTBOARD, BorrowedValue::Text(t)) => {
                let c = s.to_artboard != t;
                s.to_artboard.clear();
                s.to_artboard.push_str(t);
                c
            }
            (PROP_LIVE_STEP_FLIGHT_ANIM_ID, BorrowedValue::Unsigned(v)) => {
                let c = s.flight_animation_id != v;
                s.flight_animation_id = v;
                c
            }
            _ => false,
        }
    }

    pub fn alloc_unit(&mut self, node: NodeIdx, step_node: NodeIdx) -> u32 {
        let rec = LiveStepUnitRecord {
            alive: true,
            node,
            step_node,
            incoming_unit_key: 0,
            outgoing_unit_key: 0,
            incoming_flight_key: 0,
            outgoing_flight_key: 0,
            zoom: 0,
            transfers: false,
        };
        if let Some(id) = self.free_units.pop() {
            if let Some(slot) = self.units.get_mut(id as usize) {
                *slot = rec;
            }
            id
        } else {
            let id = self.units.len() as u32;
            self.units.push(rec);
            id
        }
    }

    pub fn retire_unit(&mut self, id: u32) {
        if let Some(u) = self.units.get_mut(id as usize)
            && u.alive
        {
            u.alive = false;
            self.free_units.push(id);
        }
    }

    pub fn set_unit_property(&mut self, id: u32, property: u16, value: BorrowedValue<'_>) -> bool {
        let Some(u) = self.units.get_mut(id as usize) else {
            return false;
        };
        if !u.alive {
            return false;
        }
        match (property, value) {
            (PROP_LIVE_UNIT_INCOMING_KEY, BorrowedValue::Unsigned(v)) => {
                let c = u.incoming_unit_key != v;
                u.incoming_unit_key = v;
                c
            }
            (PROP_LIVE_UNIT_OUTGOING_KEY, BorrowedValue::Unsigned(v)) => {
                let c = u.outgoing_unit_key != v;
                u.outgoing_unit_key = v;
                c
            }
            (PROP_LIVE_UNIT_INCOMING_FLIGHT_KEY, BorrowedValue::Unsigned(v)) => {
                let c = u.incoming_flight_key != v;
                u.incoming_flight_key = v;
                c
            }
            (PROP_LIVE_UNIT_OUTGOING_FLIGHT_KEY, BorrowedValue::Unsigned(v)) => {
                let c = u.outgoing_flight_key != v;
                u.outgoing_flight_key = v;
                c
            }
            (PROP_LIVE_UNIT_ZOOM, BorrowedValue::Unsigned(v)) => {
                let c = u.zoom != v;
                u.zoom = v;
                c
            }
            (PROP_LIVE_UNIT_TRANSFERS, BorrowedValue::Bool(v)) => {
                let c = u.transfers != v;
                u.transfers = v;
                c
            }
            _ => false,
        }
    }

    pub fn steps(&self) -> impl Iterator<Item = &LiveStepRecord> {
        self.steps.iter().filter(|s| s.alive)
    }

    pub fn units_for_step(&self, step_node: NodeIdx) -> impl Iterator<Item = &LiveStepUnitRecord> {
        self.units
            .iter()
            .filter(move |u| u.alive && u.step_node == step_node)
    }

    /// Begin a batch of native in-place surface flights (`CommandRecord::BeginFlights`).
    pub fn begin_surface_flights(
        &mut self,
        flights: &[ResolvedSurfaceFlight],
        tree: &TreeTable,
        layout: &mut LayoutTable,
        transforms: &TransformTable,
    ) {
        self.end_surface_flights(tree, layout);
        for &f in flights {
            let from_rect = sample_world_rect(f.from, tree, layout, transforms);
            let to_rect = sample_world_rect(f.to, tree, layout, transforms);
            self.active_surface.push(ActiveSurfaceFlight {
                record_slot: f.record_slot,
                element: f.element,
                from: f.from,
                to: f.to,
                _anchor: f.anchor,
                from_row_root: f.from_row_root,
                to_row_root: f.to_row_root,
                last_from: from_rect.unwrap_or_default(),
                last_to: to_rect.unwrap_or_default(),
                has_from: from_rect.is_some(),
                has_to: to_rect.is_some(),
                render_override: FlightRenderOverride {
                    opacity: None,
                    shadow: None,
                },
            });
        }
    }

    /// End all active surface flights (`CommandRecord::EndFlights`) and clear
    /// layout size/corner/render overrides.
    pub fn end_surface_flights(&mut self, tree: &TreeTable, layout: &mut LayoutTable) {
        for f in self.active_surface.drain(..) {
            if tree.is_idx_alive(f.element) && tree.kind(f.element).is_layout_box() {
                let box_id = BoxId(tree.payload(f.element));
                layout.clear_flight_overrides(box_id);
            }
            self.render_overrides.remove(&f.element);
        }
    }

    /// Prune any active flights referencing a dropped `node`.
    pub fn on_node_dropped(&mut self, node: NodeIdx, layout: &mut LayoutTable, tree: &TreeTable) {
        let mut i = 0;
        while i < self.active_surface.len() {
            let f = self.active_surface[i];
            if f.element == node
                || f.from == node
                || f.to == node
                || f.from_row_root == Some(node)
                || f.to_row_root == Some(node)
            {
                if tree.is_idx_alive(f.element) && tree.kind(f.element).is_layout_box() {
                    layout.clear_flight_overrides(BoxId(tree.payload(f.element)));
                }
                self.render_overrides.remove(&f.element);
                self.active_surface.swap_remove(i);
            } else {
                i += 1;
            }
        }
        self.active_keyed.retain(|k| k.node != node);
    }

    /// Snapshot current world rectangles for all live boxes with a nonzero `flightKey` (61108).
    pub fn snapshot_flight_keys(
        tree: &TreeTable,
        layout: &LayoutTable,
        transforms: &TransformTable,
    ) -> HashMap<u32, WorldRect> {
        let mut map = HashMap::new();
        for raw in 0..tree.slot_count() {
            let idx = NodeIdx(raw as u32);
            if !tree.is_idx_alive(idx) || !tree.kind(idx).is_layout_box() {
                continue;
            }
            let key = layout.flight_key(BoxId(tree.payload(idx)));
            if key != 0
                && let Some(rect) = sample_world_rect(idx, tree, layout, transforms)
            {
                map.insert(key, rect);
            }
        }
        map
    }

    /// Start damped-spring Magic Move flights for every live box whose `flightKey`
    /// appears in `before` and whose world rect changed.
    pub fn start_keyed_spring_flights(
        &mut self,
        before: &HashMap<u32, WorldRect>,
        spring: InterpolatorDef,
        duration: f32,
        tree: &TreeTable,
        layout: &LayoutTable,
        transforms: &TransformTable,
    ) -> usize {
        if before.is_empty() {
            return 0;
        }
        let mut started = 0usize;
        for raw in 0..tree.slot_count() {
            let idx = NodeIdx(raw as u32);
            if !tree.is_idx_alive(idx) || !tree.kind(idx).is_layout_box() {
                continue;
            }
            let key = layout.flight_key(BoxId(tree.payload(idx)));
            let Some(&from_rect) = before.get(&key) else {
                continue;
            };
            let Some(to_rect) = sample_world_rect(idx, tree, layout, transforms) else {
                continue;
            };
            let moved = (from_rect.x - to_rect.x).abs() > 0.01
                || (from_rect.y - to_rect.y).abs() > 0.01
                || (from_rect.width - to_rect.width).abs() > 0.01
                || (from_rect.height - to_rect.height).abs() > 0.01;
            if !moved {
                continue;
            }
            let flight = KeyedSpringFlight {
                node: idx,
                from_rect,
                elapsed: 0.0,
                duration: duration.max(0.001),
                spring,
            };
            if let Some(existing) = self.active_keyed.iter_mut().find(|k| k.node == idx) {
                *existing = flight;
            } else {
                self.active_keyed.push(flight);
            }
            started = started.saturating_add(1);
        }
        started
    }

    /// Start a single carried-`Move` spring flight directly on `node` from `from_rect`.
    pub fn start_node_spring_flight(
        &mut self,
        node: NodeIdx,
        from_rect: WorldRect,
        spring: InterpolatorDef,
        duration: f32,
    ) {
        let flight = KeyedSpringFlight {
            node,
            from_rect,
            elapsed: 0.0,
            duration: duration.max(0.001),
            spring,
        };
        if let Some(existing) = self.active_keyed.iter_mut().find(|k| k.node == node) {
            *existing = flight;
        } else {
            self.active_keyed.push(flight);
        }
    }

    /// Barrier 1 (Size): capture keyed `LiveFlight` controls and apply Layout-mode
    /// size holds and corner overrides before Taffy layout solves.
    pub fn apply_size_barrier(&mut self, tree: &TreeTable, layout: &mut LayoutTable) {
        if self.active_surface.is_empty() {
            return;
        }
        for f in &self.active_surface {
            let Some(rec) = self.records.get(f.record_slot as usize).filter(|r| r.alive) else {
                continue;
            };
            if !tree.is_idx_alive(f.element) || !tree.kind(f.element).is_layout_box() {
                continue;
            }
            let box_id = BoxId(tree.payload(f.element));
            let p = rec.progress.clamp(0.0, 1.0);
            if rec.size_mode == 1 && f.has_from && f.has_to {
                let w = lerp(f.last_from.width, f.last_to.width, p).max(0.0);
                let h = lerp(f.last_from.height, f.last_to.height, p).max(0.0);
                layout.set_flight_size_override(box_id, w, h);
            } else {
                layout.clear_flight_size_override(box_id);
            }
            if let Some(corners) = rec.active_corners() {
                layout.set_flight_corner_override(box_id, corners);
            } else {
                layout.clear_flight_corner_override(box_id);
            }
        }
    }

    /// Barriers 3 & 4 (Pose + Settle): sample awake endpoints, write lifted world
    /// transforms & render overrides, advance keyed spring flights, and settle
    /// descendants of every flying element.
    pub fn apply_pose_and_settle(
        &mut self,
        dt: f32,
        tree: &mut TreeTable,
        layout: &LayoutTable,
        transforms: &mut TransformTable,
        walk_scratch: &mut Vec<(NodeIdx, bool, bool)>,
    ) {
        if !self.has_active() {
            return;
        }

        // 1. In-place surface flights (`BeginFlights`).
        let mut lifted_nodes: Vec<NodeIdx> = Vec::new();
        for f in &mut self.active_surface {
            let Some(rec) = self.records.get(f.record_slot as usize).filter(|r| r.alive) else {
                continue;
            };
            if !tree.is_idx_alive(f.element) {
                continue;
            }
            // Update endpoint snapshots only when awake (retaining last settled pose when asleep).
            let from_asleep = f
                .from_row_root
                .is_some_and(|r| tree.flags(r).intersects(NodeFlags::ASLEEP))
                || tree.flags(f.from).intersects(NodeFlags::ASLEEP);
            if !from_asleep && let Some(rect) = sample_world_rect(f.from, tree, layout, transforms)
            {
                f.last_from = rect;
                f.has_from = true;
            }
            let to_asleep = f
                .to_row_root
                .is_some_and(|r| tree.flags(r).intersects(NodeFlags::ASLEEP))
                || tree.flags(f.to).intersects(NodeFlags::ASLEEP);
            if !to_asleep && let Some(rect) = sample_world_rect(f.to, tree, layout, transforms) {
                f.last_to = rect;
                f.has_to = true;
            }
            if !f.has_from || !f.has_to {
                continue;
            }

            let p = rec.progress.clamp(0.0, 1.0);
            let target_x = lerp(f.last_from.x, f.last_to.x, p) + rec.path_x;
            let target_y = lerp(f.last_from.y, f.last_to.y, p) + rec.path_y;
            let target_w = lerp(f.last_from.width, f.last_to.width, p);
            let target_h = lerp(f.last_from.height, f.last_to.height, p);

            let elem_rect = node_size(f.element, tree, layout);
            let (sx, sy) = if rec.size_mode == 0 {
                let sx = if elem_rect.0 > 1e-4 {
                    target_w / elem_rect.0
                } else {
                    1.0
                };
                let sy = if elem_rect.1 > 1e-4 {
                    target_h / elem_rect.1
                } else {
                    1.0
                };
                (sx, sy)
            } else {
                (1.0, 1.0)
            };

            let lifted = Mat2D::new(sx, 0.0, 0.0, sy, target_x, target_y);
            if let Some(slot) = transforms.world.get_mut(f.element.as_usize()) {
                *slot = lifted;
            }
            let blended_opacity =
                (lerp(f.last_from.opacity, f.last_to.opacity, p) * rec.fade).clamp(0.0, 1.0);
            if let Some(op) = transforms.render_opacity.get_mut(f.element.as_usize()) {
                *op = blended_opacity;
            }
            let ro = FlightRenderOverride {
                opacity: Some(blended_opacity),
                shadow: rec.active_shadow(),
            };
            f.render_override = ro;
            self.render_overrides.insert(f.element, ro);
            lifted_nodes.push(f.element);
        }

        // 2. Carried `Move` / `flightKey` damped-spring flights.
        let mut ki = 0usize;
        while ki < self.active_keyed.len() {
            let kf = &mut self.active_keyed[ki];
            if !tree.is_idx_alive(kf.node) {
                self.active_keyed.swap_remove(ki);
                continue;
            }
            kf.elapsed += dt.max(0.0);
            let raw = (kf.elapsed / kf.duration).clamp(0.0, 1.0);
            let eased = kf.spring.evaluate(raw, kf.duration);
            let done = match kf.spring {
                InterpolatorDef::Spring {
                    stiffness,
                    damping,
                    mass,
                    ..
                } if stiffness > 0.0 => {
                    kf.elapsed as f64 >= crate::motion::spring_rest_time(stiffness, damping, mass)
                }
                _ => raw >= 1.0,
            };

            if done {
                self.active_keyed.swap_remove(ki);
            } else {
                if let Some(to_rect) = sample_world_rect(kf.node, tree, layout, transforms) {
                    let cur_x = lerp(kf.from_rect.x, to_rect.x, eased);
                    let cur_y = lerp(kf.from_rect.y, to_rect.y, eased);
                    let cur_w = lerp(kf.from_rect.width, to_rect.width, eased);
                    let cur_h = lerp(kf.from_rect.height, to_rect.height, eased);
                    let sx = if to_rect.width > 1e-4 {
                        cur_w / to_rect.width
                    } else {
                        1.0
                    };
                    let sy = if to_rect.height > 1e-4 {
                        cur_h / to_rect.height
                    } else {
                        1.0
                    };
                    let lifted = Mat2D::new(sx, 0.0, 0.0, sy, cur_x, cur_y);
                    if let Some(slot) = transforms.world.get_mut(kf.node.as_usize()) {
                        *slot = lifted;
                    }
                    lifted_nodes.push(kf.node);
                }
                ki += 1;
            }
        }

        // Barrier 4 (Settle): propagate lifted world matrices to direct & nested descendants.
        for node in lifted_nodes {
            propagate_lifted_descendants(node, tree, transforms, walk_scratch);
        }
    }
}

impl Default for FlightTable {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn node_size(node: NodeIdx, tree: &TreeTable, layout: &LayoutTable) -> (f32, f32) {
    match tree.kind(node) {
        NodeKind::Root | NodeKind::Box => {
            let r = layout.solved_rect(BoxId(tree.payload(node)));
            (r.width, r.height)
        }
        NodeKind::Text | NodeKind::Image => {
            let r = layout.leaf_solved_rect(node);
            (r.width, r.height)
        }
        _ => (0.0, 0.0),
    }
}

/// Sample a node's settled world-space bounding rectangle.
pub fn sample_world_rect(
    node: NodeIdx,
    tree: &TreeTable,
    layout: &LayoutTable,
    transforms: &TransformTable,
) -> Option<WorldRect> {
    if !tree.is_idx_alive(node) {
        return None;
    }
    let world = transforms.world(node);
    let (w, h) = node_size(node, tree, layout);
    let sx = world[0].hypot(world[1]);
    let sy = world[2].hypot(world[3]);
    Some(WorldRect {
        x: world[4],
        y: world[5],
        width: w * sx,
        height: h * sy,
        opacity: transforms.render_opacity(node),
    })
}

fn propagate_lifted_descendants(
    root: NodeIdx,
    tree: &mut TreeTable,
    transforms: &mut TransformTable,
    stack: &mut Vec<(NodeIdx, bool, bool)>,
) {
    stack.clear();
    let mut child = tree.last_child(root);
    while child.is_some() {
        stack.push((child, true, true));
        child = tree.prev_sibling(child);
    }
    while let Some((node, _, _)) = stack.pop() {
        let flags = tree.flags(node);
        if flags.intersects(NodeFlags::ASLEEP) || flags.intersects(NodeFlags::COLLAPSED) {
            continue;
        }
        let parent = tree.parent(node);
        let parent_world = transforms.world(parent);
        let local = transforms.local(node);
        let world = parent_world * local;
        let ni = node.as_usize();
        if let Some(slot) = transforms.world.get_mut(ni) {
            *slot = world;
        }
        let parent_op = transforms.render_opacity(parent);
        let self_op = transforms.opacity.get(ni).copied().unwrap_or(1.0);
        if let Some(slot) = transforms.render_opacity.get_mut(ni) {
            *slot = parent_op * self_op;
        }
        if let Some(d) = tree.dirty.get_mut(ni) {
            d.remove(DirtyBits(
                DirtyBits::WORLD_TRANSFORM.0 | DirtyBits::OPACITY.0,
            ));
        }
        let mut c = tree.last_child(node);
        while c.is_some() {
            stack.push((c, true, true));
            c = tree.prev_sibling(c);
        }
    }
}
