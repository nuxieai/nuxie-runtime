use std::{cell::RefCell, rc::Rc};

use crate::mechanical_port::source::{
    core::CoreHandle,
    core_context::{CoreContext, StatusCode},
    generated::shapes::paint::trim_path_base::TrimPathBase,
    math::{
        contour_measure::{ContourMeasure, ContourMeasureIter},
        raw_path::RawPath,
    },
    shapes::paint::{
        effects_container::{self, EffectsContainer},
        shape_paint::{ShapePaint, ShapePaintType},
        shape_paint_path::ShapePaintPath,
        stroke_effect::{EffectPath, PathProvider, StrokeEffect, StrokeEffectState},
    },
};
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrimPathMode {
    Sequential = 1,
    Synchronized = 2,
    Unknown(u8),
}
impl From<u32> for TrimPathMode {
    fn from(value: u32) -> Self {
        match value as u8 {
            1 => Self::Sequential,
            2 => Self::Synchronized,
            value => Self::Unknown(value),
        }
    }
}
pub struct TrimEffectPath {
    path: Rc<RefCell<ShapePaintPath>>,
    contours: Vec<Rc<ContourMeasure>>,
}
impl TrimEffectPath {
    pub fn new() -> Self {
        Self {
            path: Rc::new(RefCell::new(ShapePaintPath::new(true))),
            contours: Vec::new(),
        }
    }
}
impl EffectPath for TrimEffectPath {
    fn invalidate_effect(&mut self) {
        self.path.borrow_mut().rewind();
        self.contours.clear();
    }
    fn path(&mut self) -> Option<Rc<RefCell<ShapePaintPath>>> {
        Some(self.path.clone())
    }
    fn as_trim_mut(&mut self) -> Option<&mut TrimEffectPath> {
        Some(self)
    }
}
impl std::ops::Deref for TrimPath {
    type Target = TrimPathBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for TrimPath {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl TrimPath {
    pub const TYPE_KEY: u16 = TrimPathBase::TYPE_KEY;
}

pub struct TrimPath {
    pub base: TrimPathBase,
    stroke: StrokeEffectState,
}
impl Default for TrimPath {
    fn default() -> Self {
        Self {
            base: TrimPathBase::default(),
            stroke: StrokeEffectState::default(),
        }
    }
}
impl TrimPath {
    pub fn mode(&self) -> TrimPathMode {
        TrimPathMode::from(self.base.mode_value())
    }
    pub fn on_added_clean(&mut self, _context: &mut dyn CoreContext) -> StatusCode {
        let (Some(parent), Some(this)) = (self.base.parent_handle(), self.base.handle()) else {
            return StatusCode::InvalidObject;
        };
        let added = parent
            .with_mut(|parent| {
                parent
                    .as_effects_container_mut()
                    .map(|container| container.add_stroke_effect(this, self))
            })
            .flatten()
            .is_some();
        if !added {
            return StatusCode::InvalidObject;
        }
        StatusCode::Ok
    }
    fn trim_path(
        base: &TrimPathBase,
        destination: &mut ShapePaintPath,
        contours: &mut Vec<Rc<ContourMeasure>>,
        source: &RawPath,
        paint_type: ShapePaintType,
    ) {
        let raw = destination.mutable_raw_path();
        let render_offset = ((base.offset() % 1.0) + 1.0) % 1.0;
        let close_shape = paint_type == ShapePaintType::Fill;
        if contours.is_empty() {
            let mut iter = ContourMeasureIter::new(source, ContourMeasureIter::DEFAULT_TOLERANCE);
            while let Some(measure) = iter.next() {
                contours.push(measure);
            }
        }
        match TrimPathMode::from(base.mode_value()) {
            TrimPathMode::Sequential => {
                let total: f32 = contours.iter().map(|c| c.length()).sum();
                let mut start = total * (base.start() + render_offset);
                let mut end = total * (base.end() + render_offset);
                if end < start {
                    std::mem::swap(&mut start, &mut end);
                }
                if total > 0.0 && start > total {
                    let wrapped = start % total;
                    end -= start - wrapped;
                    start = wrapped;
                }
                // Past one full loop there is nothing more to draw. Preserve
                // std::min/max operand order, including unordered values.
                let nonnegative_start = if start < 0.0 { 0.0 } else { start };
                let limit = nonnegative_start + total;
                if limit < end {
                    end = limit;
                }
                let mut i = 0;
                let count = contours.len() as i32;
                let mut indices = Vec::new();
                let mut lengths = Vec::new();
                while end > 0.0 {
                    let current = i % count;
                    let length = contours[current as usize].length();
                    if start < length {
                        indices.push(current as usize);
                        lengths.push(start);
                        lengths.push(end);
                        end -= length;
                        start = 0.0;
                    } else {
                        start -= length;
                        end -= length;
                    }
                    i += 1;
                }
                let mut starting = 0i32;
                let mut index_count = 0usize;
                let mut previous = None;
                while index_count < indices.len() {
                    let index = ((if starting < 0 {
                        starting + indices.len() as i32
                    } else {
                        starting
                    }) % indices.len() as i32) as usize;
                    let contour_index = indices[index];
                    let contour = &contours[contour_index];
                    let length = contour.length();
                    let start = lengths[index * 2];
                    let end = lengths[index * 2 + 1];
                    contour.get_segment(
                        start,
                        end,
                        raw,
                        previous != Some(contour_index) || !contour.is_closed(),
                    );
                    if (start == 0.0 && end - start >= length && contour.is_closed()) || close_shape
                    {
                        raw.close();
                    }
                    previous = Some(contour_index);
                    index_count += 1;
                    starting -= 1;
                }
            }
            TrimPathMode::Synchronized => {
                for contour in contours.iter() {
                    let length = contour.length();
                    let mut start = length * (base.start() + render_offset);
                    let mut end = length * (base.end() + render_offset);
                    if end < start {
                        std::mem::swap(&mut start, &mut end);
                    }
                    if start >= length {
                        start -= length;
                        end -= length;
                    }
                    contour.get_segment(start, end, raw, true);
                    while end > length {
                        // Our layer (UNIV-7604): an end so far past the
                        // contour that taking one length off leaves it as it
                        // was would never end (upstream loops there,
                        // src/shapes/paint/trim_path.cpp:159 at the pin);
                        // the trim stops wrapping instead.
                        if end - length >= end {
                            break;
                        }
                        start = 0.0;
                        end -= length;
                        contour.get_segment(start, end, raw, !contour.is_closed());
                    }
                    if (base.start() == 0.0 && base.end() == 1.0 && contour.is_closed())
                        || close_shape
                    {
                        raw.close();
                    }
                }
            }
            TrimPathMode::Unknown(_) => {}
        }
        // getSegment has its own precision guards, but a tiny trim window can
        // still land a segment on a single point.
        raw.prune_empty_segments();
    }
    pub fn start_changed(&mut self) {
        StrokeEffect::invalidate_effect_from_local(self);
    }
    pub fn end_changed(&mut self) {
        StrokeEffect::invalidate_effect_from_local(self);
    }
    pub fn offset_changed(&mut self) {
        StrokeEffect::invalidate_effect_from_local(self);
    }
    pub fn mode_value_changed(&mut self) {
        StrokeEffect::invalidate_effect_from_local(self);
    }
    pub fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_dirty(context);
        if code != StatusCode::Ok {
            return code;
        }
        match self.mode() {
            TrimPathMode::Sequential | TrimPathMode::Synchronized => StatusCode::Ok,
            TrimPathMode::Unknown(_) => StatusCode::InvalidObject,
        }
    }
    pub fn update_effect(
        &mut self,
        provider: &PathProvider,
        source: &ShapePaintPath,
        paint: &ShapePaint,
    ) {
        let paths = std::rc::Rc::clone(self.stroke.effect_paths());
        let mut paths = paths.borrow_mut();
        let Some(effect) = paths
            .get_mut(&provider.identity())
            .and_then(|path| path.as_trim_mut())
        else {
            return;
        };
        if effect.path.borrow().has_render_path() {
            return;
        }
        effect
            .path
            .borrow_mut()
            .rewind_as(source.is_local(), source.fill_rule());
        Self::trim_path(
            &self.base,
            &mut effect.path.borrow_mut(),
            &mut effect.contours,
            source.raw_path(),
            paint.paint_type(),
        );
    }
}
impl StrokeEffect for TrimPath {
    fn stroke_effect_state(&mut self) -> &mut StrokeEffectState {
        &mut self.stroke
    }
    fn stroke_effect_handle(&self) -> Option<CoreHandle> {
        self.base.handle()
    }
    fn update_effect(&mut self, p: &PathProvider, s: &ShapePaintPath, paint: &ShapePaint) {
        TrimPath::update_effect(self, p, s, paint);
    }
    fn parent_paint_handle(&self) -> Option<CoreHandle> {
        self.base.parent_handle()
    }
    fn create_effect_path(&mut self) -> Box<dyn EffectPath> {
        Box::new(TrimEffectPath::new())
    }
    fn shared_effect_paths(
        &mut self,
    ) -> Option<crate::mechanical_port::source::shapes::paint::stroke_effect::EffectPaths> {
        Some(Rc::clone(self.stroke.effect_paths()))
    }
}
