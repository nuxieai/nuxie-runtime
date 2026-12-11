//! Flat DOD pools for rich text shaping, single-shape multi-width-probe Taffy
//! measurement, and O(dirty) glyph outline construction (`TextTable`).
//!
//! Key optimization over `mechanical_port`:
//! - HarfRust shaping (`Font::shape`) runs **once** per text change (`shape_dirty`),
//!   and the shaped `Vec<Paragraph>` stays resident on `TextEntry`.
//! - When Taffy probes a `Text` leaf across multiple candidate widths
//!   (`min-content`, `max-content`, `final`), `measure_for_taffy` runs pure
//!   arithmetic `GlyphLine::break_lines_with_word_break` over the already-shaped
//!   paragraphs — **zero** repeated HarfRust calls.
//! - Per-style GPU `RenderPath`s are reused in place (`rewind()` + `add_raw_path`)
//!   and rebuilt strictly in `O(dirty)`.

use std::collections::HashMap;

use nux_kernels::math::{aabb::Aabb, mat2d::Mat2D, raw_path::RawPath, vec2d::Vec2D};
use nux_kernels::text::glyph_lookup::GlyphLookup;
use nux_kernels::text::text_engine::{
    Coord, Feature, FontRef, GlyphLine, GlyphRenderKind, GlyphRun, OrderedLine, Paragraph,
    TextAlign, TextOrigin, TextOverflow, TextRun, TextSizing, TextWordBreak, TextWrap, Unichar,
    VerticalTextAlign,
};
use nuxie_render_api::{Factory, FillRule, RenderPath};
use taffy::prelude::{AvailableSpace, Size};

use crate::id::{NodeIdx, PaintId, TextId, TextRunId, TextStyleId};
use crate::nxcb::BorrowedValue;
use crate::tree::{NodeKind, TreeTable};

/// Schema type keys for text objects.
pub const TYPE_TEXT: u16 = 134;
pub const TYPE_TEXT_RUN: u16 = 135;
pub const TYPE_TEXT_STYLE_AXIS: u16 = 144;
pub const TYPE_TEXT_STYLE_FEATURE: u16 = 164;
pub const TYPE_TEXT_STYLE: u16 = 573;
pub const TYPE_TEXT_STYLE_DECORATION: u16 = 60002;

/// Schema property keys for `Text` (134).
pub const PROP_TEXT_ALIGN: u16 = 281;
pub const PROP_TEXT_SIZING: u16 = 284;
pub const PROP_TEXT_WIDTH: u16 = 285;
pub const PROP_TEXT_HEIGHT: u16 = 286;
pub const PROP_TEXT_OVERFLOW: u16 = 287;
pub const PROP_TEXT_ORIGIN_X: u16 = 366;
pub const PROP_TEXT_ORIGIN_Y: u16 = 367;
pub const PROP_TEXT_PARAGRAPH_SPACING: u16 = 371;
pub const PROP_TEXT_ORIGIN: u16 = 377;
pub const PROP_TEXT_WORD_BREAK: u16 = 446;
pub const PROP_TEXT_WRAP: u16 = 683;
pub const PROP_TEXT_VERTICAL_ALIGN: u16 = 685;

/// Schema property keys for `TextValueRun` (135).
pub const PROP_TEXT_RUN_TEXT: u16 = 268;
pub const PROP_TEXT_RUN_STYLE_ID: u16 = 272;
pub const PROP_TEXT_RUN_PRESSABLE: u16 = 60050;

/// Schema property keys for `TextStyleDecoration` (60002).
pub const PROP_TEXT_DECORATION_LINE: u16 = 60022;

/// Schema property keys for `TextStyle` (573).
pub const PROP_TEXT_STYLE_FONT_SIZE: u16 = 274;
pub const PROP_TEXT_STYLE_FONT_ASSET_ID: u16 = 279;
pub const PROP_TEXT_STYLE_LINE_HEIGHT: u16 = 370;
pub const PROP_TEXT_STYLE_LETTER_SPACING: u16 = 390;

/// Schema property keys for `TextStyleAxis` (144) and `TextStyleFeature` (164).
pub const PROP_TEXT_AXIS_VALUE: u16 = 288;
pub const PROP_TEXT_AXIS_TAG: u16 = 289;
pub const PROP_TEXT_FEATURE_TAG: u16 = 356;
pub const PROP_TEXT_FEATURE_VALUE: u16 = 357;

/// Per-style GPU path buffer owned by a [`TextEntry`].
pub struct TextStylePath {
    pub style_id: TextStyleId,
    pub raw: RawPath,
    pub render_path: Option<Box<dyn RenderPath>>,
    pub has_glyphs: bool,
}

pub struct TextAxisEntry {
    pub alive: bool,
    pub owner_style: TextStyleId,
    pub node: NodeIdx,
    pub tag: u32,
    pub value: f32,
}

pub struct TextFeatureEntry {
    pub alive: bool,
    pub owner_style: TextStyleId,
    pub node: NodeIdx,
    pub tag: u32,
    pub value: u32,
}

pub struct TextStyleEntry {
    pub alive: bool,
    pub owner_text: TextId,
    pub node: NodeIdx,
    pub font_size: f32,
    pub line_height: f32,
    pub letter_spacing: f32,
    pub font_asset_id: u32,
    /// Decoration bitmask from `TextStyleDecoration::line` (bit 0 = underline, bit 1 = line-through).
    pub decoration_line: u32,
    pub paints: Vec<PaintId>,
    pub axes: Vec<u32>,
    pub features: Vec<u32>,
    font_options_dirty: bool,
    resolved_font: Option<FontRef>,
}

pub struct TextRunEntry {
    pub alive: bool,
    pub owner_text: TextId,
    pub node: NodeIdx,
    pub style_id: TextStyleId,
    pub text: String,
    pub pressable: bool,
}

pub struct TextEntry {
    pub alive: bool,
    pub node: NodeIdx,
    pub align: TextAlign,
    pub sizing: TextSizing,
    pub overflow: TextOverflow,
    pub wrap: TextWrap,
    pub word_break: TextWordBreak,
    pub origin: TextOrigin,
    pub vertical_align: VerticalTextAlign,
    pub width: f32,
    pub height: f32,
    pub origin_x: f32,
    pub origin_y: f32,
    pub paragraph_spacing: f32,
    /// Solved layout dimensions written back by `LayoutTable` (NaN when not in layout).
    pub layout_width: f32,
    pub layout_height: f32,
    pub styles: Vec<TextStyleId>,
    pub runs: Vec<TextRunId>,
    /// HarfRust shaped paragraphs — invalidated ONLY when text/font/style/axes change.
    shape_dirty: bool,
    codepoints: Vec<Unichar>,
    paragraphs: Vec<Paragraph>,
    glyph_lookup: GlyphLookup,
    /// Cached line-breaking result for `last_wrap_width`.
    last_wrap_width: f32,
    lines: Vec<Vec<GlyphLine>>,
    pub bounds: Aabb,
    /// Per-style GPU paths rebuilt in O(dirty).
    paths_dirty: bool,
    queued: bool,
    pub render_styles: Vec<TextStylePath>,
    /// Codepoint ranges for pressable runs `(start_cp, end_cp, run_node)`.
    pressable_run_ranges: Vec<(u32, u32, NodeIdx)>,
    /// Local-space hit boxes for pressable `TextValueRun`s rebuilt during `rebuild_dirty`.
    pub pressable_run_bounds: Vec<(NodeIdx, Aabb)>,
}

/// Statistics returned by [`TextTable::rebuild_dirty`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextRebuildStats {
    pub texts_shaped: usize,
    pub texts_rebuilt: usize,
}

/// Flat DOD pools for all text nodes, styles, runs, axes, features, and font assets.
pub struct TextTable {
    texts: Vec<TextEntry>,
    styles: Vec<TextStyleEntry>,
    runs: Vec<TextRunEntry>,
    axes: Vec<TextAxisEntry>,
    features: Vec<TextFeatureEntry>,
    dirty_texts: Vec<TextId>,
    free_texts: Vec<TextId>,
    free_styles: Vec<TextStyleId>,
    free_runs: Vec<TextRunId>,
    free_axes: Vec<u32>,
    free_features: Vec<u32>,
    fonts: HashMap<u32, FontRef>,
    font_names: HashMap<String, u32>,
    default_font: Option<FontRef>,
}

impl TextTable {
    pub fn new() -> Self {
        Self {
            texts: Vec::new(),
            styles: Vec::new(),
            runs: Vec::new(),
            axes: Vec::new(),
            features: Vec::new(),
            dirty_texts: Vec::new(),
            free_texts: Vec::new(),
            free_styles: Vec::new(),
            free_runs: Vec::new(),
            free_axes: Vec::new(),
            free_features: Vec::new(),
            fonts: HashMap::new(),
            font_names: HashMap::new(),
            default_font: None,
        }
    }

    /// Register a decoded font under `asset_id` (and mark all live texts using it dirty).
    pub fn register_font(&mut self, asset_id: u32, font: FontRef) {
        self.fonts.insert(asset_id, font);
        self.invalidate_all_fonts();
    }

    /// Register a decoded font under both `asset_id` and `name` so `NXCB`
    /// `BorrowedValue::Asset(name)` resolves directly to `asset_id`.
    pub fn register_named_font(&mut self, asset_id: u32, name: impl Into<String>, font: FontRef) {
        self.fonts.insert(asset_id, font);
        self.font_names.insert(name.into(), asset_id);
        self.invalidate_all_fonts();
    }

    /// Register a fallback/default font used when `font_asset_id` is 0 or not explicitly mapped.
    pub fn set_default_font(&mut self, font: FontRef) {
        self.default_font = Some(font);
        self.invalidate_all_fonts();
    }

    fn invalidate_all_fonts(&mut self) {
        for style in &mut self.styles {
            if style.alive {
                style.font_options_dirty = true;
                style.resolved_font = None;
            }
        }
        let ids: Vec<TextId> = self
            .texts
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.alive.then_some(TextId(i as u32)))
            .collect();
        for id in ids {
            self.mark_shape_dirty(id);
        }
    }

    #[inline]
    pub fn text(&self, id: TextId) -> Option<&TextEntry> {
        self.texts.get(id.as_usize()).filter(|t| t.alive)
    }

    #[inline]
    pub fn style(&self, id: TextStyleId) -> Option<&TextStyleEntry> {
        self.styles.get(id.as_usize()).filter(|s| s.alive)
    }

    #[inline]
    pub fn run(&self, id: TextRunId) -> Option<&TextRunEntry> {
        self.runs.get(id.as_usize()).filter(|r| r.alive)
    }

    #[inline]
    pub fn style_paints(&self, id: TextStyleId) -> &[PaintId] {
        self.style(id).map_or(&[], |s| &s.paints)
    }

    pub fn alloc_text(&mut self, node: NodeIdx) -> TextId {
        let id = if let Some(reused) = self.free_texts.pop() {
            if let Some(entry) = self.texts.get_mut(reused.as_usize()) {
                entry.alive = true;
                entry.node = node;
                entry.align = TextAlign::Left;
                entry.sizing = TextSizing::AutoWidth;
                entry.overflow = TextOverflow::Visible;
                entry.wrap = TextWrap::Wrap;
                entry.word_break = TextWordBreak::BreakWord;
                entry.origin = TextOrigin::Top;
                entry.vertical_align = VerticalTextAlign::Top;
                entry.width = 0.0;
                entry.height = 0.0;
                entry.origin_x = 0.0;
                entry.origin_y = 0.0;
                entry.paragraph_spacing = 0.0;
                entry.layout_width = f32::NAN;
                entry.layout_height = f32::NAN;
                entry.styles.clear();
                entry.runs.clear();
                entry.shape_dirty = true;
                entry.codepoints.clear();
                entry.paragraphs.clear();
                entry.last_wrap_width = f32::NAN;
                entry.lines.clear();
                entry.bounds = Aabb::default();
                entry.paths_dirty = true;
                entry.queued = false;
                entry.render_styles.clear();
                entry.pressable_run_ranges.clear();
                entry.pressable_run_bounds.clear();
            }
            reused
        } else {
            let id = TextId(self.texts.len() as u32);
            self.texts.push(TextEntry {
                alive: true,
                node,
                align: TextAlign::Left,
                sizing: TextSizing::AutoWidth,
                overflow: TextOverflow::Visible,
                wrap: TextWrap::Wrap,
                word_break: TextWordBreak::BreakWord,
                origin: TextOrigin::Top,
                vertical_align: VerticalTextAlign::Top,
                width: 0.0,
                height: 0.0,
                origin_x: 0.0,
                origin_y: 0.0,
                paragraph_spacing: 0.0,
                layout_width: f32::NAN,
                layout_height: f32::NAN,
                styles: Vec::new(),
                runs: Vec::new(),
                shape_dirty: true,
                codepoints: Vec::new(),
                paragraphs: Vec::new(),
                glyph_lookup: GlyphLookup::default(),
                last_wrap_width: f32::NAN,
                lines: Vec::new(),
                bounds: Aabb::default(),
                paths_dirty: true,
                queued: false,
                render_styles: Vec::new(),
                pressable_run_ranges: Vec::new(),
                pressable_run_bounds: Vec::new(),
            });
            id
        };
        self.mark_shape_dirty(id);
        id
    }

    pub fn alloc_style(&mut self, owner_text: TextId, node: NodeIdx) -> TextStyleId {
        let id = if let Some(reused) = self.free_styles.pop() {
            if let Some(entry) = self.styles.get_mut(reused.as_usize()) {
                entry.alive = true;
                entry.owner_text = owner_text;
                entry.node = node;
                entry.font_size = 12.0;
                entry.line_height = -1.0;
                entry.letter_spacing = 0.0;
                entry.font_asset_id = 0;
                entry.decoration_line = 0;
                entry.paints.clear();
                entry.axes.clear();
                entry.features.clear();
                entry.font_options_dirty = true;
                entry.resolved_font = None;
            }
            reused
        } else {
            let id = TextStyleId(self.styles.len() as u32);
            self.styles.push(TextStyleEntry {
                alive: true,
                owner_text,
                node,
                font_size: 12.0,
                line_height: -1.0,
                letter_spacing: 0.0,
                font_asset_id: 0,
                decoration_line: 0,
                paints: Vec::new(),
                axes: Vec::new(),
                features: Vec::new(),
                font_options_dirty: true,
                resolved_font: None,
            });
            id
        };
        if let Some(text) = self.texts.get_mut(owner_text.as_usize())
            && text.alive
        {
            text.styles.push(id);
        }
        self.mark_shape_dirty(owner_text);
        id
    }

    pub fn alloc_run(&mut self, owner_text: TextId, node: NodeIdx) -> TextRunId {
        let default_style = self
            .texts
            .get(owner_text.as_usize())
            .and_then(|t| t.styles.first().copied())
            .unwrap_or(TextStyleId::NONE);
        let id = if let Some(reused) = self.free_runs.pop() {
            if let Some(entry) = self.runs.get_mut(reused.as_usize()) {
                entry.alive = true;
                entry.owner_text = owner_text;
                entry.node = node;
                entry.style_id = default_style;
                entry.text.clear();
                entry.pressable = false;
            }
            reused
        } else {
            let id = TextRunId(self.runs.len() as u32);
            self.runs.push(TextRunEntry {
                alive: true,
                owner_text,
                node,
                style_id: default_style,
                text: String::new(),
                pressable: false,
            });
            id
        };
        if let Some(text) = self.texts.get_mut(owner_text.as_usize())
            && text.alive
        {
            text.runs.push(id);
        }
        self.mark_shape_dirty(owner_text);
        id
    }

    pub fn alloc_axis(&mut self, owner_style: TextStyleId, node: NodeIdx) -> u32 {
        let id = if let Some(reused) = self.free_axes.pop() {
            if let Some(entry) = self.axes.get_mut(reused as usize) {
                entry.alive = true;
                entry.owner_style = owner_style;
                entry.node = node;
                entry.tag = 0;
                entry.value = 0.0;
            }
            reused
        } else {
            let id = self.axes.len() as u32;
            self.axes.push(TextAxisEntry {
                alive: true,
                owner_style,
                node,
                tag: 0,
                value: 0.0,
            });
            id
        };
        if let Some(style) = self.styles.get_mut(owner_style.as_usize())
            && style.alive
        {
            style.axes.push(id);
            style.font_options_dirty = true;
            let owner_text = style.owner_text;
            self.mark_shape_dirty(owner_text);
        }
        id
    }

    pub fn alloc_feature(&mut self, owner_style: TextStyleId, node: NodeIdx) -> u32 {
        let id = if let Some(reused) = self.free_features.pop() {
            if let Some(entry) = self.features.get_mut(reused as usize) {
                entry.alive = true;
                entry.owner_style = owner_style;
                entry.node = node;
                entry.tag = 0;
                entry.value = 0;
            }
            reused
        } else {
            let id = self.features.len() as u32;
            self.features.push(TextFeatureEntry {
                alive: true,
                owner_style,
                node,
                tag: 0,
                value: 0,
            });
            id
        };
        if let Some(style) = self.styles.get_mut(owner_style.as_usize())
            && style.alive
        {
            style.features.push(id);
            style.font_options_dirty = true;
            let owner_text = style.owner_text;
            self.mark_shape_dirty(owner_text);
        }
        id
    }

    pub fn attach_style_paint(&mut self, style_id: TextStyleId, paint_id: PaintId) {
        if let Some(style) = self.styles.get_mut(style_id.as_usize())
            && style.alive
        {
            style.paints.push(paint_id);
        }
    }

    pub fn detach_style_paint(&mut self, style_id: TextStyleId, paint_id: PaintId) {
        if let Some(style) = self.styles.get_mut(style_id.as_usize())
            && style.alive
        {
            style.paints.retain(|&p| p != paint_id);
        }
    }

    pub fn retire_text(&mut self, id: TextId) {
        if let Some(entry) = self.texts.get_mut(id.as_usize())
            && entry.alive
        {
            entry.alive = false;
            entry.styles.clear();
            entry.runs.clear();
            entry.codepoints.clear();
            entry.paragraphs.clear();
            entry.lines.clear();
            entry.render_styles.clear();
            entry.queued = false;
            self.free_texts.push(id);
        }
    }

    pub fn retire_style(&mut self, id: TextStyleId) {
        let owner = if let Some(entry) = self.styles.get_mut(id.as_usize())
            && entry.alive
        {
            entry.alive = false;
            entry.paints.clear();
            entry.axes.clear();
            entry.features.clear();
            entry.resolved_font = None;
            let owner = entry.owner_text;
            self.free_styles.push(id);
            Some(owner)
        } else {
            None
        };
        if let Some(owner) = owner
            && let Some(text) = self.texts.get_mut(owner.as_usize())
            && text.alive
        {
            text.styles.retain(|&s| s != id);
            self.mark_shape_dirty(owner);
        }
    }

    pub fn retire_run(&mut self, id: TextRunId) {
        let owner = if let Some(entry) = self.runs.get_mut(id.as_usize())
            && entry.alive
        {
            entry.alive = false;
            entry.text.clear();
            let owner = entry.owner_text;
            self.free_runs.push(id);
            Some(owner)
        } else {
            None
        };
        if let Some(owner) = owner
            && let Some(text) = self.texts.get_mut(owner.as_usize())
            && text.alive
        {
            text.runs.retain(|&r| r != id);
            self.mark_shape_dirty(owner);
        }
    }

    pub fn retire_axis(&mut self, id: u32) {
        let owner = if let Some(entry) = self.axes.get_mut(id as usize)
            && entry.alive
        {
            entry.alive = false;
            let owner = entry.owner_style;
            self.free_axes.push(id);
            Some(owner)
        } else {
            None
        };
        if let Some(owner) = owner
            && let Some(style) = self.styles.get_mut(owner.as_usize())
            && style.alive
        {
            style.axes.retain(|&a| a != id);
            style.font_options_dirty = true;
            let text = style.owner_text;
            self.mark_shape_dirty(text);
        }
    }

    pub fn retire_feature(&mut self, id: u32) {
        let owner = if let Some(entry) = self.features.get_mut(id as usize)
            && entry.alive
        {
            entry.alive = false;
            let owner = entry.owner_style;
            self.free_features.push(id);
            Some(owner)
        } else {
            None
        };
        if let Some(owner) = owner
            && let Some(style) = self.styles.get_mut(owner.as_usize())
            && style.alive
        {
            style.features.retain(|&f| f != id);
            style.font_options_dirty = true;
            let text = style.owner_text;
            self.mark_shape_dirty(text);
        }
    }

    #[inline]
    pub fn mark_shape_dirty(&mut self, id: TextId) {
        if let Some(entry) = self.texts.get_mut(id.as_usize())
            && entry.alive
        {
            entry.shape_dirty = true;
            entry.last_wrap_width = f32::NAN;
            entry.paths_dirty = true;
            if !entry.queued {
                entry.queued = true;
                self.dirty_texts.push(id);
            }
        }
    }

    #[inline]
    pub fn mark_layout_dirty(&mut self, id: TextId) {
        if let Some(entry) = self.texts.get_mut(id.as_usize())
            && entry.alive
        {
            entry.last_wrap_width = f32::NAN;
            entry.paths_dirty = true;
            if !entry.queued {
                entry.queued = true;
                self.dirty_texts.push(id);
            }
        }
    }

    /// Record solved Taffy layout dimensions for a `Text` leaf.
    ///
    /// Invalidates line wrapping / glyph paths ONLY if the solved size changed.
    /// Never invalidates HarfRust shaping (`shape_dirty` stays false!).
    pub fn set_solved_size(&mut self, id: TextId, width: f32, height: f32) {
        if let Some(entry) = self.texts.get_mut(id.as_usize())
            && entry.alive
            && (entry.layout_width.to_bits() != width.to_bits()
                || entry.layout_height.to_bits() != height.to_bits())
        {
            entry.layout_width = width;
            entry.layout_height = height;
            entry.paths_dirty = true;
            if !entry.queued {
                entry.queued = true;
                self.dirty_texts.push(id);
            }
        }
    }

    /// Write a property on a `Text` (134). Returns `true` if a layout-affecting field changed.
    pub fn set_text_property(
        &mut self,
        id: TextId,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> bool {
        let Some(entry) = self.texts.get_mut(id.as_usize()) else {
            return false;
        };
        if !entry.alive {
            return false;
        }
        let changed = match (property, value) {
            (PROP_TEXT_ALIGN, BorrowedValue::Unsigned(v)) => {
                let next = match v {
                    1 => TextAlign::Right,
                    2 => TextAlign::Center,
                    _ => TextAlign::Left,
                };
                if entry.align != next {
                    entry.align = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_SIZING, BorrowedValue::Unsigned(v)) => {
                let next = match v {
                    1 => TextSizing::AutoHeight,
                    2 => TextSizing::Fixed,
                    _ => TextSizing::AutoWidth,
                };
                if entry.sizing != next {
                    entry.sizing = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_OVERFLOW, BorrowedValue::Unsigned(v)) => {
                let next = match v {
                    1 => TextOverflow::Hidden,
                    2 => TextOverflow::Clipped,
                    3 => TextOverflow::Ellipsis,
                    4 => TextOverflow::Fit,
                    5 => TextOverflow::FitFontSize,
                    _ => TextOverflow::Visible,
                };
                if entry.overflow != next {
                    entry.overflow = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_WRAP, BorrowedValue::Unsigned(v)) => {
                let next = match v {
                    1 => TextWrap::NoWrap,
                    _ => TextWrap::Wrap,
                };
                if entry.wrap != next {
                    entry.wrap = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_WORD_BREAK, BorrowedValue::Unsigned(v)) => {
                let next = match v {
                    1 => TextWordBreak::Normal,
                    2 => TextWordBreak::BreakAll,
                    _ => TextWordBreak::BreakWord,
                };
                if entry.word_break != next {
                    entry.word_break = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_ORIGIN, BorrowedValue::Unsigned(v)) => {
                let next = match v {
                    1 => TextOrigin::Baseline,
                    _ => TextOrigin::Top,
                };
                if entry.origin != next {
                    entry.origin = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_VERTICAL_ALIGN, BorrowedValue::Unsigned(v)) => {
                let next = match v {
                    1 => VerticalTextAlign::Bottom,
                    2 => VerticalTextAlign::Middle,
                    _ => VerticalTextAlign::Top,
                };
                if entry.vertical_align != next {
                    entry.vertical_align = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_WIDTH, BorrowedValue::Number(v)) => set_f32(&mut entry.width, v),
            (PROP_TEXT_HEIGHT, BorrowedValue::Number(v)) => set_f32(&mut entry.height, v),
            (PROP_TEXT_ORIGIN_X, BorrowedValue::Number(v)) => set_f32(&mut entry.origin_x, v),
            (PROP_TEXT_ORIGIN_Y, BorrowedValue::Number(v)) => set_f32(&mut entry.origin_y, v),
            (PROP_TEXT_PARAGRAPH_SPACING, BorrowedValue::Number(v)) => {
                set_f32(&mut entry.paragraph_spacing, v)
            }
            _ => false,
        };
        if changed {
            self.mark_layout_dirty(id);
        }
        changed
    }

    /// Write a property on a `TextStyle` (573). Returns the owning `TextId` if changed.
    pub fn set_style_property(
        &mut self,
        id: TextStyleId,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> Option<TextId> {
        let resolved_font_asset = match (property, value) {
            (PROP_TEXT_STYLE_FONT_ASSET_ID, BorrowedValue::Unsigned(v)) => Some(v),
            (PROP_TEXT_STYLE_FONT_ASSET_ID, BorrowedValue::Asset(name)) => {
                self.font_names.get(name).copied()
            }
            _ => None,
        };
        let entry = self.styles.get_mut(id.as_usize())?;
        if !entry.alive {
            return None;
        }
        let owner = entry.owner_text;
        let changed = if let Some(next) = resolved_font_asset {
            if entry.font_asset_id != next {
                entry.font_asset_id = next;
                entry.font_options_dirty = true;
                entry.resolved_font = None;
                true
            } else {
                false
            }
        } else {
            match (property, value) {
                (PROP_TEXT_STYLE_FONT_SIZE, BorrowedValue::Number(v)) => {
                    set_f32(&mut entry.font_size, v)
                }
                (PROP_TEXT_STYLE_LINE_HEIGHT, BorrowedValue::Number(v)) => {
                    set_f32(&mut entry.line_height, v)
                }
                (PROP_TEXT_STYLE_LETTER_SPACING, BorrowedValue::Number(v)) => {
                    set_f32(&mut entry.letter_spacing, v)
                }
                _ => false,
            }
        };
        if changed {
            self.mark_shape_dirty(owner);
            Some(owner)
        } else {
            None
        }
    }

    /// Write a property on a `TextValueRun` (135). Returns the owning `TextId` if changed.
    pub fn set_run_property(
        &mut self,
        id: TextRunId,
        property: u16,
        value: BorrowedValue<'_>,
        resolved_style: Option<TextStyleId>,
    ) -> Option<TextId> {
        let entry = self.runs.get_mut(id.as_usize())?;
        if !entry.alive {
            return None;
        }
        let owner = entry.owner_text;
        let changed = match (property, value) {
            (PROP_TEXT_RUN_TEXT, BorrowedValue::Text(s)) => {
                if entry.text != s {
                    entry.text.clear();
                    entry.text.push_str(s);
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_RUN_STYLE_ID, _) => {
                if let Some(style_id) = resolved_style
                    && entry.style_id != style_id
                {
                    entry.style_id = style_id;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_RUN_PRESSABLE, BorrowedValue::Bool(b)) => {
                if entry.pressable != b {
                    entry.pressable = b;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if changed {
            self.mark_shape_dirty(owner);
            Some(owner)
        } else {
            None
        }
    }

    pub fn set_axis_property(
        &mut self,
        id: u32,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> Option<TextId> {
        let entry = self.axes.get_mut(id as usize)?;
        if !entry.alive {
            return None;
        }
        let owner_style = entry.owner_style;
        let changed = match (property, value) {
            (PROP_TEXT_AXIS_TAG, BorrowedValue::Unsigned(v)) => {
                let next = v as u32;
                if entry.tag != next {
                    entry.tag = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_AXIS_VALUE, BorrowedValue::Number(v)) => set_f32(&mut entry.value, v),
            _ => false,
        };
        if changed && let Some(style) = self.styles.get_mut(owner_style.as_usize()) {
            style.font_options_dirty = true;
            let owner = style.owner_text;
            self.mark_shape_dirty(owner);
            return Some(owner);
        }
        None
    }

    pub fn set_feature_property(
        &mut self,
        id: u32,
        property: u16,
        value: BorrowedValue<'_>,
    ) -> Option<TextId> {
        let entry = self.features.get_mut(id as usize)?;
        if !entry.alive {
            return None;
        }
        let owner_style = entry.owner_style;
        let changed = match (property, value) {
            (PROP_TEXT_FEATURE_TAG, BorrowedValue::Unsigned(v)) => {
                let next = v as u32;
                if entry.tag != next {
                    entry.tag = next;
                    true
                } else {
                    false
                }
            }
            (PROP_TEXT_FEATURE_VALUE, BorrowedValue::Unsigned(v)) => {
                let next = v as u32;
                if entry.value != next {
                    entry.value = next;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if changed && let Some(style) = self.styles.get_mut(owner_style.as_usize()) {
            style.font_options_dirty = true;
            let owner = style.owner_text;
            self.mark_shape_dirty(owner);
            return Some(owner);
        }
        None
    }

    fn resolve_style_font(&mut self, style_id: TextStyleId) -> Option<FontRef> {
        let style = self.styles.get(style_id.as_usize())?;
        if !style.alive {
            return None;
        }
        if !style.font_options_dirty && style.resolved_font.is_some() {
            return style.resolved_font.clone();
        }
        let base = self
            .fonts
            .get(&style.font_asset_id)
            .cloned()
            .or_else(|| self.default_font.clone())?;
        let coords: Vec<Coord> = style
            .axes
            .iter()
            .filter_map(|&aid| self.axes.get(aid as usize))
            .filter(|a| a.alive && a.tag != 0)
            .map(|a| Coord {
                axis: a.tag,
                value: a.value,
            })
            .collect();
        let features: Vec<Feature> = style
            .features
            .iter()
            .filter_map(|&fid| self.features.get(fid as usize))
            .filter(|f| f.alive && f.tag != 0)
            .map(|f| Feature {
                tag: f.tag,
                value: f.value,
            })
            .collect();
        let resolved = if coords.is_empty() && features.is_empty() {
            base
        } else {
            base.with_options(&coords, &features)
        };
        if let Some(style_mut) = self.styles.get_mut(style_id.as_usize()) {
            style_mut.resolved_font = Some(resolved.clone());
            style_mut.font_options_dirty = false;
        }
        Some(resolved)
    }

    /// Ensure HarfRust shaping is up to date for `id`.
    ///
    /// Returns `true` if HarfRust ran during this call, `false` if already shaped.
    pub fn ensure_shaped(&mut self, id: TextId) -> bool {
        let Some(entry) = self.texts.get(id.as_usize()) else {
            return false;
        };
        if !entry.alive || !entry.shape_dirty {
            return false;
        }
        let run_ids = entry.runs.clone();
        let fallback_style = entry.styles.first().copied().unwrap_or(TextStyleId::NONE);

        let mut codepoints: Vec<Unichar> = Vec::new();
        let mut text_runs: Vec<TextRun> = Vec::new();
        let mut style_order: Vec<TextStyleId> = Vec::new();
        let mut pressable_ranges: Vec<(u32, u32, NodeIdx)> = Vec::new();
        let mut first_font: Option<FontRef> = None;

        for run_id in run_ids {
            let Some((style_id, text_str, run_node, is_pressable)) = self
                .runs
                .get(run_id.as_usize())
                .filter(|r| r.alive && !r.text.is_empty())
                .map(|r| {
                    let sid = if r.style_id.is_some() {
                        r.style_id
                    } else {
                        fallback_style
                    };
                    (sid, r.text.clone(), r.node, r.pressable)
                })
            else {
                continue;
            };
            let Some(font) = self.resolve_style_font(style_id) else {
                continue;
            };
            let (font_size, line_height, letter_spacing) = self
                .styles
                .get(style_id.as_usize())
                .filter(|s| s.alive)
                .map_or((12.0, -1.0, 0.0), |s| {
                    (s.font_size, s.line_height, s.letter_spacing)
                });
            let style_slot = match style_order.iter().position(|&s| s == style_id) {
                Some(pos) => pos as u16,
                None => {
                    let pos = style_order.len() as u16;
                    style_order.push(style_id);
                    pos
                }
            };
            let before = codepoints.len();
            codepoints.extend(text_str.chars().map(u32::from));
            let count = (codepoints.len() - before) as u32;
            if count == 0 {
                continue;
            }
            if is_pressable {
                pressable_ranges.push((before as u32, codepoints.len() as u32, run_node));
            }
            if first_font.is_none() {
                first_font = Some(font.clone());
            }
            text_runs.push(TextRun {
                font: Some(font),
                size: font_size,
                line_height,
                letter_spacing,
                unichar_count: count,
                script: 0,
                style_id: style_slot,
                level: 0,
                shape_at_size: false,
            });
        }

        let paragraphs = if let Some(font) = first_font
            && !codepoints.is_empty()
            && !text_runs.is_empty()
        {
            font.shape_text(&codepoints, &text_runs, 0)
        } else {
            Vec::new()
        };

        if let Some(entry) = self.texts.get_mut(id.as_usize()) {
            entry.glyph_lookup.compute(&codepoints, &paragraphs);
            entry.codepoints = codepoints;
            entry.paragraphs = paragraphs;
            entry.pressable_run_ranges = pressable_ranges;
            entry.shape_dirty = false;
            entry.last_wrap_width = f32::NAN;
            entry.paths_dirty = true;
            // Sync `render_styles` slots to `style_order` while reusing existing GPU `RenderPath`s.
            let mut old = std::mem::take(&mut entry.render_styles);
            for sid in style_order {
                if let Some(pos) = old.iter().position(|rs| rs.style_id == sid) {
                    entry.render_styles.push(old.swap_remove(pos));
                } else {
                    entry.render_styles.push(TextStylePath {
                        style_id: sid,
                        raw: RawPath::default(),
                        render_path: None,
                        has_glyphs: false,
                    });
                }
            }
        }
        true
    }

    /// Break lines and compute bounds at `wrap_width` without re-shaping.
    ///
    /// Returns `(measured_width, measured_height)`.
    fn layout_lines_for_width(&mut self, id: TextId, wrap_width: f32) -> (f32, f32) {
        let Some(entry) = self.texts.get_mut(id.as_usize()) else {
            return (0.0, 0.0);
        };
        if !entry.alive {
            return (0.0, 0.0);
        }
        if entry.last_wrap_width.to_bits() == wrap_width.to_bits() {
            return (entry.bounds.width(), entry.bounds.height());
        }
        entry.lines.clear();
        if entry.paragraphs.is_empty() {
            entry.bounds = Aabb::default();
            entry.last_wrap_width = wrap_width;
            return (0.0, 0.0);
        }

        let effective_wrap = if entry.wrap == TextWrap::NoWrap {
            -1.0
        } else {
            wrap_width
        };

        let mut max_width = 0.0f32;
        for paragraph in &entry.paragraphs {
            let para_lines = GlyphLine::break_lines_with_word_break(
                &paragraph.runs,
                effective_wrap,
                entry.word_break,
            );
            let para_max = GlyphLine::compute_max_width(&para_lines, &paragraph.runs);
            max_width = max_width.max(para_max);
            entry.lines.push(para_lines);
        }

        let align_width = if effective_wrap >= 0.0 {
            effective_wrap
        } else {
            max_width
        };

        let mut y = 0.0f32;
        for (pidx, paragraph) in entry.paragraphs.iter().enumerate() {
            let Some(para_lines) = entry.lines.get_mut(pidx) else {
                continue;
            };
            if para_lines.is_empty() {
                continue;
            }
            GlyphLine::compute_line_spacing(
                pidx == 0,
                para_lines,
                &paragraph.runs,
                align_width,
                entry.align,
            );
            if let Some(last) = para_lines.last() {
                y += last.bottom;
            }
            if pidx + 1 < entry.paragraphs.len() {
                y += entry.paragraph_spacing;
            }
        }

        let measured_w = if effective_wrap >= 0.0 {
            max_width.min(effective_wrap).max(0.0)
        } else {
            max_width.max(0.0)
        };
        let measured_h = y.max(0.0);
        entry.bounds = Aabb::new(0.0, 0.0, measured_w, measured_h);
        entry.last_wrap_width = wrap_width;
        (measured_w, measured_h)
    }

    /// Taffy measure callback for a `Text` leaf.
    ///
    /// Runs HarfRust **at most once** across all width probes (`min-content`,
    /// `max-content`, `Definite(w)`). Subsequent probes run pure line-breaking math.
    pub fn measure_for_taffy(
        &mut self,
        id: TextId,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
    ) -> Size<f32> {
        self.ensure_shaped(id);
        let wrap_width = if let Some(w) = known_dimensions.width {
            w.max(0.0)
        } else {
            match available_space.width {
                AvailableSpace::Definite(w) => w.max(0.0),
                AvailableSpace::MinContent => 0.0,
                AvailableSpace::MaxContent => -1.0,
            }
        };
        let (measured_w, measured_h) = self.layout_lines_for_width(id, wrap_width);
        Size {
            width: known_dimensions.width.unwrap_or(measured_w),
            height: known_dimensions.height.unwrap_or(measured_h),
        }
    }

    /// Rebuild glyph outlines and GPU `RenderPath`s strictly for dirty texts (`O(dirty)`).
    pub fn rebuild_dirty(&mut self, factory: &mut dyn Factory) -> TextRebuildStats {
        let mut stats = TextRebuildStats::default();
        let mut idx = 0usize;
        while idx < self.dirty_texts.len() {
            let Some(&text_id) = self.dirty_texts.get(idx) else {
                break;
            };
            idx = idx.saturating_add(1);
            let ti = text_id.as_usize();
            let Some(alive) = self.texts.get_mut(ti).map(|t| {
                t.queued = false;
                t.alive
            }) else {
                continue;
            };
            if !alive {
                continue;
            }
            if self.ensure_shaped(text_id) {
                stats.texts_shaped = stats.texts_shaped.saturating_add(1);
            }

            let wrap_width = match self.texts.get(ti) {
                Some(t) if t.layout_width.is_finite() => t.layout_width.max(0.0),
                Some(t) if t.sizing != TextSizing::AutoWidth && t.width > 0.0 => t.width,
                _ => -1.0,
            };
            self.layout_lines_for_width(text_id, wrap_width);

            // Snapshot per-style decoration flags before borrowing `self.texts` mutably.
            let style_decorations: Vec<u32> = self
                .texts
                .get(ti)
                .map(|t| {
                    t.render_styles
                        .iter()
                        .map(|rs| {
                            self.styles
                                .get(rs.style_id.as_usize())
                                .filter(|s| s.alive)
                                .map_or(0, |s| s.decoration_line)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let Some(entry) = self.texts.get_mut(ti) else {
                continue;
            };
            if !entry.paths_dirty {
                continue;
            }
            for rs in &mut entry.render_styles {
                rs.raw.rewind();
                rs.has_glyphs = false;
            }
            entry.pressable_run_bounds.clear();

            let align_width = if wrap_width >= 0.0 {
                wrap_width
            } else {
                entry.bounds.width()
            };
            let box_height = if entry.layout_height.is_finite() && entry.layout_height > 0.0 {
                entry.layout_height
            } else if entry.sizing == TextSizing::Fixed && entry.height > 0.0 {
                entry.height
            } else {
                0.0
            };
            let y_offset = if box_height > entry.bounds.height() {
                match entry.vertical_align {
                    VerticalTextAlign::Middle => (box_height - entry.bounds.height()) * 0.5,
                    VerticalTextAlign::Bottom => box_height - entry.bounds.height(),
                    VerticalTextAlign::Top | VerticalTextAlign::Unknown(_) => 0.0,
                }
            } else {
                0.0
            };
            let clip_height = matches!(
                entry.overflow,
                TextOverflow::Hidden | TextOverflow::Clipped | TextOverflow::Ellipsis
            ) && box_height > 0.0;
            let mut y = y_offset;
            let mut ellipsis_run = GlyphRun::new(0);
            let want_ellipsis = entry.overflow == TextOverflow::Ellipsis && wrap_width >= 0.0;

            'para_loop: for (pidx, paragraph) in entry.paragraphs.iter().enumerate() {
                let Some(para_lines) = entry.lines.get(pidx) else {
                    continue;
                };
                for (lidx, line) in para_lines.iter().enumerate() {
                    if clip_height && lidx > 0 && y + line.bottom > box_height + 0.5 {
                        break 'para_loop;
                    }
                    let next_clips = clip_height
                        && para_lines
                            .get(lidx + 1)
                            .is_some_and(|nl| y + nl.bottom > box_height + 0.5);
                    let is_last = next_clips
                        || (pidx + 1 == entry.paragraphs.len() && lidx + 1 == para_lines.len());
                    let ordered = OrderedLine::new(
                        paragraph,
                        line,
                        align_width,
                        entry.align,
                        want_ellipsis,
                        is_last,
                        &mut ellipsis_run,
                        y + line.baseline,
                    );
                    let mut x = ordered.start_x();
                    let baseline_y = ordered.y();
                    let line_top = y + line.top;
                    let line_bottom = y + line.bottom;
                    let mut itr = ordered.begin();
                    let end = ordered.end();
                    while itr != end {
                        let run = itr.run();
                        let gi = itr.glyph_index() as usize;
                        if let Some(font) = run.font.as_ref()
                            && gi < run.glyphs.len()
                        {
                            let adv = run.advances.get(gi).copied().unwrap_or(0.0);
                            if run.glyph_render_kind(gi) == GlyphRenderKind::Outline {
                                let glyph_id = run.glyphs[gi];
                                let offset = run.offsets.get(gi).copied().unwrap_or_default();
                                let glyph_path = font.glyph_path(glyph_id);
                                if !glyph_path.empty()
                                    && let Some(rs) =
                                        entry.render_styles.get_mut(run.style_id as usize)
                                {
                                    let mat = Mat2D::new(
                                        run.size,
                                        0.0,
                                        0.0,
                                        run.size,
                                        x + offset.x,
                                        baseline_y + offset.y,
                                    );
                                    rs.raw.add_path(&glyph_path, Some(&mat));
                                    rs.has_glyphs = true;
                                }
                            }
                            let deco = style_decorations
                                .get(run.style_id as usize)
                                .copied()
                                .unwrap_or(0);
                            if deco != 0
                                && adv > 0.0
                                && let Some(rs) = entry.render_styles.get_mut(run.style_id as usize)
                            {
                                let thickness = (run.size * 0.07).max(1.0);
                                if (deco & 1) != 0 {
                                    let uy = baseline_y + thickness * 1.5;
                                    add_rect_quad(&mut rs.raw, x, uy, adv, thickness);
                                    rs.has_glyphs = true;
                                }
                                if (deco & 2) != 0 {
                                    let sy = baseline_y - run.size * 0.32;
                                    add_rect_quad(&mut rs.raw, x, sy, adv, thickness);
                                    rs.has_glyphs = true;
                                }
                            }
                            if !entry.pressable_run_ranges.is_empty()
                                && adv > 0.0
                                && let Some(&cp) = run.text_indices.get(gi)
                            {
                                for &(start_cp, end_cp, run_node) in &entry.pressable_run_ranges {
                                    if cp >= start_cp && cp < end_cp {
                                        let glyph_box =
                                            Aabb::new(x, line_top, x + adv, line_bottom);
                                        if let Some(existing) =
                                            entry.pressable_run_bounds.iter_mut().find(|(n, b)| {
                                                *n == run_node && (b.min_y - line_top).abs() < 0.5
                                            })
                                        {
                                            existing.1.min_x =
                                                existing.1.min_x.min(glyph_box.min_x);
                                            existing.1.max_x =
                                                existing.1.max_x.max(glyph_box.max_x);
                                            existing.1.min_y =
                                                existing.1.min_y.min(glyph_box.min_y);
                                            existing.1.max_y =
                                                existing.1.max_y.max(glyph_box.max_y);
                                        } else {
                                            entry.pressable_run_bounds.push((run_node, glyph_box));
                                        }
                                        break;
                                    }
                                }
                            }
                            x += adv;
                        }
                        itr.advance();
                    }
                    if next_clips {
                        break 'para_loop;
                    }
                }
                if let Some(last) = para_lines.last() {
                    y += last.bottom;
                }
                if pidx + 1 < entry.paragraphs.len() {
                    y += entry.paragraph_spacing;
                }
            }

            // Upload into reused GPU RenderPaths.
            for rs in &mut entry.render_styles {
                if rs.has_glyphs {
                    let rp = rs
                        .render_path
                        .get_or_insert_with(|| factory.make_empty_render_path());
                    rp.rewind();
                    rp.fill_rule(FillRule::NonZero);
                    rp.add_raw_path(rs.raw.as_render_path_ref());
                } else if let Some(rp) = rs.render_path.as_mut() {
                    rp.rewind();
                }
            }
            entry.paths_dirty = false;
            stats.texts_rebuilt = stats.texts_rebuilt.saturating_add(1);
        }
        self.dirty_texts.clear();
        stats
    }

    /// Set `TextStyleDecoration::line` on a `TextStyle`.
    pub fn set_style_decoration_line(&mut self, id: TextStyleId, line: u32) -> Option<TextId> {
        let entry = self.styles.get_mut(id.as_usize())?;
        if !entry.alive || entry.decoration_line == line {
            return None;
        }
        entry.decoration_line = line;
        let owner = entry.owner_text;
        self.mark_layout_dirty(owner);
        Some(owner)
    }

    /// Hit-test pressable `TextValueRun` glyph boxes in `Text` local coordinates.
    pub fn hit_test_pressable_run(&self, id: TextId, local_pt: Vec2D) -> Option<NodeIdx> {
        let entry = self.text(id)?;
        for &(run_node, bounds) in entry.pressable_run_bounds.iter().rev() {
            if local_pt.x >= bounds.min_x
                && local_pt.x <= bounds.max_x
                && local_pt.y >= bounds.min_y
                && local_pt.y <= bounds.max_y
            {
                return Some(run_node);
            }
        }
        None
    }

    /// Compute the local-space caret rectangle at `codepoint_index`.
    pub fn caret_rect(&self, id: TextId, codepoint_index: usize) -> Option<Aabb> {
        let entry = self.text(id)?;
        let cp = codepoint_index.min(entry.codepoints.len()) as u32;
        let mut y = 0.0f32;
        let align_width = if entry.last_wrap_width >= 0.0 {
            entry.last_wrap_width
        } else {
            entry.bounds.width()
        };
        let mut ellipsis_run = GlyphRun::new(0);
        let mut fallback: Option<Aabb> = None;

        for (pidx, paragraph) in entry.paragraphs.iter().enumerate() {
            let Some(para_lines) = entry.lines.get(pidx) else {
                continue;
            };
            for line in para_lines {
                let ordered = OrderedLine::new(
                    paragraph,
                    line,
                    align_width,
                    entry.align,
                    false,
                    false,
                    &mut ellipsis_run,
                    y + line.baseline,
                );
                let mut x = ordered.start_x();
                let line_top = y + line.top;
                let line_bottom = y + line.bottom;
                let mut itr = ordered.begin();
                let end = ordered.end();
                while itr != end {
                    let run = itr.run();
                    let gi = itr.glyph_index() as usize;
                    let text_idx = run.text_indices.get(gi).copied().unwrap_or(0);
                    let adv = run.advances.get(gi).copied().unwrap_or(0.0);
                    if text_idx == cp {
                        return Some(Aabb::new(x, line_top, x + 1.5, line_bottom));
                    }
                    if text_idx < cp {
                        fallback = Some(Aabb::new(x + adv, line_top, x + adv + 1.5, line_bottom));
                    }
                    x += adv;
                    itr.advance();
                }
                if fallback.is_none() {
                    fallback = Some(Aabb::new(x, line_top, x + 1.5, line_bottom));
                }
            }
            if let Some(last) = para_lines.last() {
                y += last.bottom;
            }
            if pidx + 1 < entry.paragraphs.len() {
                y += entry.paragraph_spacing;
            }
        }
        fallback.or_else(|| Some(Aabb::new(0.0, 0.0, 1.5, entry.bounds.height().max(14.0))))
    }

    /// Compute local-space selection highlight rectangles for codepoint range `[start_cp, end_cp)`.
    pub fn selection_rects(&self, id: TextId, start_cp: usize, end_cp: usize) -> Vec<Aabb> {
        let mut out = Vec::new();
        let lo = start_cp.min(end_cp) as u32;
        let hi = start_cp.max(end_cp) as u32;
        if lo == hi {
            return out;
        }
        let Some(entry) = self.text(id) else {
            return out;
        };
        let align_width = if entry.last_wrap_width >= 0.0 {
            entry.last_wrap_width
        } else {
            entry.bounds.width()
        };
        let mut y = 0.0f32;
        let mut ellipsis_run = GlyphRun::new(0);
        for (pidx, paragraph) in entry.paragraphs.iter().enumerate() {
            let Some(para_lines) = entry.lines.get(pidx) else {
                continue;
            };
            for line in para_lines {
                let ordered = OrderedLine::new(
                    paragraph,
                    line,
                    align_width,
                    entry.align,
                    false,
                    false,
                    &mut ellipsis_run,
                    y + line.baseline,
                );
                let mut x = ordered.start_x();
                let mut min_x = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut itr = ordered.begin();
                let end = ordered.end();
                while itr != end {
                    let run = itr.run();
                    let gi = itr.glyph_index() as usize;
                    let text_idx = run.text_indices.get(gi).copied().unwrap_or(0);
                    let adv = run.advances.get(gi).copied().unwrap_or(0.0);
                    if text_idx >= lo && text_idx < hi {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x + adv);
                    }
                    x += adv;
                    itr.advance();
                }
                if min_x < max_x {
                    out.push(Aabb::new(min_x, y + line.top, max_x, y + line.bottom));
                }
            }
            if let Some(last) = para_lines.last() {
                y += last.bottom;
            }
            if pidx + 1 < entry.paragraphs.len() {
                y += entry.paragraph_spacing;
            }
        }
        out
    }

    /// Walk up from `cursor` to find the enclosing `TextId`.
    pub fn find_enclosing_text(tree: &TreeTable, mut cursor: NodeIdx) -> Option<TextId> {
        while cursor.is_some() {
            if tree.kind(cursor) == NodeKind::Text {
                return Some(TextId(tree.payload(cursor)));
            }
            cursor = tree.parent(cursor);
        }
        None
    }

    /// Walk up from `cursor` to find the enclosing `TextStyleId`.
    pub fn find_enclosing_style(tree: &TreeTable, mut cursor: NodeIdx) -> Option<TextStyleId> {
        while cursor.is_some() {
            if tree.kind(cursor) == NodeKind::TextStyle {
                return Some(TextStyleId(tree.payload(cursor)));
            }
            cursor = tree.parent(cursor);
        }
        None
    }

    /// Read a variable-font axis value (e.g. `wght` = `u32::from_be_bytes(*b"wght")`) on `id`.
    pub fn style_axis_value(&self, id: TextStyleId, tag: u32) -> Option<f32> {
        let style = self.style(id)?;
        style.axes.iter().find_map(|&axis_id| {
            let axis = self.axes.get(axis_id as usize).filter(|a| a.alive)?;
            (axis.tag == tag).then_some(axis.value)
        })
    }

    /// Whether a font asset with `asset_id` is currently registered in this table.
    #[inline]
    pub fn has_font_asset(&self, asset_id: u32) -> bool {
        self.fonts.contains_key(&asset_id)
    }

    /// Concatenated text across all live runs of `TextId` in run order.
    pub fn settled_text(&self, id: TextId) -> String {
        let Some(text) = self.text(id) else {
            return String::new();
        };
        let mut out = String::new();
        for &run_id in &text.runs {
            if let Some(run) = self.runs.get(run_id.as_usize()).filter(|r| r.alive) {
                out.push_str(&run.text);
            }
        }
        out
    }

    /// First shaped line's baseline Y in local text coordinates, if shaped.
    pub fn first_baseline(&self, id: TextId) -> Option<f32> {
        let entry = self.text(id)?;
        let line = entry.lines.first()?.first()?;
        let box_height = if entry.layout_height.is_finite() && entry.layout_height > 0.0 {
            entry.layout_height
        } else if entry.sizing == TextSizing::Fixed && entry.height > 0.0 {
            entry.height
        } else {
            0.0
        };
        let y_offset = if box_height > entry.bounds.height() {
            match entry.vertical_align {
                VerticalTextAlign::Middle => (box_height - entry.bounds.height()) * 0.5,
                VerticalTextAlign::Bottom => box_height - entry.bounds.height(),
                VerticalTextAlign::Top | VerticalTextAlign::Unknown(_) => 0.0,
            }
        } else {
            0.0
        };
        Some(y_offset + line.baseline)
    }

    /// First live run's `TextStyleId` on `id`, if any.
    pub fn first_run_style(&self, id: TextId) -> Option<TextStyleId> {
        let text = self.text(id)?;
        text.runs.iter().find_map(|&run_id| {
            let run = self.runs.get(run_id.as_usize()).filter(|r| r.alive)?;
            (run.style_id != TextStyleId::NONE).then_some(run.style_id)
        })
    }
}

impl Default for TextTable {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn set_f32(slot: &mut f32, value: f32) -> bool {
    if slot.to_bits() != value.to_bits() {
        *slot = value;
        true
    } else {
        false
    }
}

fn add_rect_quad(out: &mut RawPath, x: f32, y: f32, w: f32, h: f32) {
    out.move_to(x, y);
    out.line_to(x + w, y);
    out.line_to(x + w, y + h);
    out.line_to(x, y + h);
    out.close();
}
