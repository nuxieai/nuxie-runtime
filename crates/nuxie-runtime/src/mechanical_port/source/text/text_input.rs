use super::raw_text_input::{Flags, RawTextInput};
use super::text_input_cursor::TextInputCursor;
use super::{text_interface::TextInterface, text_style::TextStyle};
use crate::mechanical_port::source::{
    advance_flags::AdvanceFlags,
    advancing_component::AdvancingComponent,
    animation::listener_invocation::ListenerInvocation,
    artboard::Artboard,
    component_dirt::ComponentDirt,
    constraints::scrolling::scroll_constraint::ScrollConstraint,
    core::{CoreHandle, CoreType},
    core_context::CoreContext,
    focus_data::FocusData,
    generated::text::text_input_base::{TextInputBase, TextInputBaseCallbacks},
    input::focusable::{Focusable, Key, KeyModifiers},
    layout::{
        layout_enums::{LayoutDirection, LayoutScaleType},
        layout_measure_mode::LayoutMeasureMode,
    },
    math::{aabb::Aabb, mat2d::Mat2D, vec2d::Vec2D},
    renderer::Renderer,
    status_code::StatusCode,
    text_engine::{TextAlign, TextSizing, VerticalTextAlign},
};
impl std::ops::Deref for TextInput {
    type Target = TextInputBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for TextInput {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

crate::mechanical_port::source::transform_component::impl_transform_update!(
    TextInput,
    |owner, dirt| {
        crate::mechanical_port::source::transform_component::update_transform_super::<Self>(
            owner, dirt,
        );
        if owner.is_alive() {
            Self::update_after_transform_occurrence(owner, dirt);
        }
    },
    crate::mechanical_port::source::transform_component::update_local_transform::<Self>,
    crate::mechanical_port::source::node::Node::update_world_transform_occurrence::<Self>,
    crate::mechanical_port::source::transform_component::compose_world_transform::<Self>,
    crate::mechanical_port::source::transform_component::update_constraints_super::<Self>
);

impl TextInput {
    pub fn painted_world_bounds(
        &mut self,
        out: &mut crate::mechanical_port::source::math::aabb::Aabb,
    ) -> crate::mechanical_port::source::drawable::BoundsFidelity {
        let fidelity =
            crate::mechanical_port::source::drawable::Drawable::painted_bounds_from_local(
                &self.local_bounds(),
                &self.base.world_transform(),
                None,
                out,
            );
        if fidelity == crate::mechanical_port::source::drawable::BoundsFidelity::None {
            fidelity
        } else {
            crate::mechanical_port::source::drawable::BoundsFidelity::Approximate
        }
    }
    pub const TYPE_KEY: u16 = TextInputBase::TYPE_KEY;
}

pub struct TextInput {
    pub base: TextInputBase,
    world_bounds: Aabb,
    source_text: String,
    // Distinguish user edits from authored/data-bound text for live moves.
    user_edited_text: bool,
    /// The text last written to the field from outside typing: the file's,
    /// a bind's or a host's. A reset puts typed text back to it.
    written_text: String,
    text_style: Option<CoreHandle>,
    scroll_constraint: Option<CoreHandle>,
    is_dragging: bool,
    // Whether the user placed the caret since externally supplied text reset it.
    caret_placed: bool,
    focused: bool,
    cursor_blink_visible: bool,
    cursor_blink_seconds: f32,
    last_drag_world_position: Vec2D,
    scroll_x: f32,
    scroll_y: f32,
    layout_width: f32,
    layout_height: f32,
    raw_text_input: RawTextInput,
    /// Upstream 8e1862e2 `m_fallbackFontsGeneration`: the generation the input
    /// last shaped for, so new fallback fonts reshape it on the next advance.
    fallback_fonts_generation: u32,
    /// Nuxie: the shape an update just made, for the occurrence to report
    /// once the input's slot is released (`with_shape_fallback_sink`).
    shape_report: Option<bool>,
}

impl Default for TextInput {
    fn default() -> Self {
        Self {
            base: TextInputBase::default(),
            world_bounds: Aabb::default(),
            source_text: String::new(),
            user_edited_text: false,
            written_text: String::new(),
            text_style: None,
            scroll_constraint: None,
            is_dragging: false,
            caret_placed: false,
            focused: false,
            cursor_blink_visible: true,
            cursor_blink_seconds: 0.0,
            last_drag_world_position: Vec2D::new(f32::NAN, f32::NAN),
            scroll_x: 0.0,
            scroll_y: 0.0,
            layout_width: f32::NAN,
            layout_height: f32::NAN,
            raw_text_input: RawTextInput::default(),
            // Upstream records it in onAddedClean; every TextInput, read or
            // cloned, is built through Default here.
            fallback_fonts_generation: super::text_engine::fallback_fonts_generation(),
            shape_report: None,
        }
    }
}

impl TextInput {
    pub fn set_select_all_on_focus(&mut self, value: bool) {
        let mut completion = crate::source::core::PropertySetterCompletion::default();
        self.set_select_all_on_focus_with_completion(value, &mut completion);
        completion.finish();
    }
    pub(crate) fn set_select_all_on_focus_with_completion(
        &mut self,
        value: bool,
        completion: &mut crate::source::core::PropertySetterCompletion,
    ) {
        if self.base.set_select_all_on_focus_value(value) {
            completion.record(
                crate::source::core::CoreObject::core(self),
                TextInputBase::SELECT_ALL_ON_FOCUS_PROPERTY_KEY,
            );
        }
    }

    pub fn draw(&mut self, _renderer: &mut Renderer) {}
    pub fn hit_test(&self) -> Option<CoreHandle> {
        None
    }
    /// The scroll viewport the field is laid out in, if any.
    fn field_viewport(&self) -> Option<CoreHandle> {
        self.scroll_constraint.as_ref()?.with(|scroll| {
            let scroll = scroll.as_scroll_constraint()?;
            if !scroll.has_layout_parent() {
                return None;
            }
            let content = scroll.content_handle()?;
            let parent = content.with(|content| content.component_parent_handle())??;
            if !parent.with(|parent| parent.as_layout_component().is_some())? {
                return None;
            }
            scroll.viewport_handle()
        })?
    }
    pub fn hit_test_point(&mut self, position: Vec2D, skip: bool, primary: bool) -> bool {
        self.contains_point(position) && self.base.base.hit_test_point(&position, skip, primary)
    }
    /// The field's own target, before interaction or rendered ancestor clips.
    pub(crate) fn contains_point(&mut self, position: Vec2D) -> bool {
        // The field is the whole viewport when the content hugs its text.
        // Resolve its bounds live, since its transform can change independently.
        if let Some(viewport) = self.field_viewport() {
            let contains = viewport
                .with(|viewport| {
                    let viewport = viewport.as_layout_component()?;
                    let mut inverse_viewport = Mat2D::default();
                    if !viewport.world_transform().invert(&mut inverse_viewport) {
                        return Some(false);
                    }
                    Some(
                        viewport
                            .local_bounds()
                            .contains(inverse_viewport * position),
                    )
                })
                .flatten()
                .unwrap_or(false);
            if !contains {
                return false;
            }
        } else {
            let mut inverse_world = Mat2D::default();
            if !self.base.world_transform().invert(&mut inverse_world) {
                return false;
            }
            let mut bounds = self.local_bounds();
            if !self.layout_width.is_nan() && !self.layout_height.is_nan() {
                Aabb::expand_to_point(&mut bounds, Vec2D::new(0.0, 0.0));
                Aabb::expand_to_point(
                    &mut bounds,
                    Vec2D::new(self.layout_width, self.layout_height),
                );
            }
            if !bounds.contains(inverse_world * position) {
                return false;
            }
        }
        true
    }
    pub fn raw_text_input(&mut self) -> &mut RawTextInput {
        &mut self.raw_text_input
    }
    pub(crate) fn text_style(&self) -> Option<&CoreHandle> {
        self.text_style.as_ref()
    }
    pub fn mark_paint_dirty(&mut self) {
        self.restart_cursor_blink();
        self.base.add_dirt(ComponentDirt::PAINT, false);
    }
    pub fn mark_shape_dirty(&mut self) {
        self.restart_cursor_blink();
        self.base.add_dirt(ComponentDirt::TEXT_SHAPE, false);
        self.base.mark_layout_node_dirty();
    }
    fn restart_cursor_blink(&mut self) {
        self.cursor_blink_seconds = 0.0;
        self.cursor_blink_visible = true;
    }
    /// Toggle the caret when the blink interval elapses, dirtying the cursor
    /// drawables whenever that changes whether the caret shows. Returns true
    /// while focused so frames keep coming and the caret keeps blinking.
    fn advance_cursor_blink(&mut self, elapsed_seconds: f32) -> bool {
        const CURSOR_BLINK_SECONDS: f32 = 0.5;
        if !self.focused {
            self.restart_cursor_blink();
            return false;
        }
        self.cursor_blink_seconds += elapsed_seconds;
        if self.cursor_blink_seconds >= CURSOR_BLINK_SECONDS {
            // A long frame can span multiple phases; only an odd count flips
            // visibility, and the remainder carries into the next advance.
            let phases = (self.cursor_blink_seconds / CURSOR_BLINK_SECONDS).floor();
            self.cursor_blink_seconds %= CURSOR_BLINK_SECONDS;
            if phases % 2.0 != 0.0 {
                let was_visible = self.is_cursor_visible();
                self.cursor_blink_visible = !self.cursor_blink_visible;
                // The cursor reads visibility at draw time. Dirty it rather than
                // mark_paint_dirty(), which restarts the blink and re-scrolls
                // a scrolled field to the caret. A selection hides the caret,
                // so its toggles change nothing.
                if self.is_cursor_visible() != was_visible {
                    for child in self.base.children() {
                        if child.is_type_of(TextInputCursor::TYPE_KEY) {
                            child.with_mut(|child| {
                                child
                                    .as_component_mut()
                                    .expect("TextInputCursor component")
                                    .add_dirt(ComponentDirt::PAINT, false);
                            });
                        }
                    }
                }
            }
        }
        // Keep advancing while focused so the caret keeps toggling.
        true
    }
    pub fn align_value_changed(&mut self) {
        self.update_alignment();
        self.mark_shape_dirty();
    }
    pub fn vertical_align_value_changed(&mut self) {
        self.update_alignment();
        self.mark_shape_dirty();
    }
    fn update_alignment(&mut self) -> bool {
        let align = match self.base.align_value() {
            0 => TextAlign::Left,
            1 => TextAlign::Right,
            2 => TextAlign::Center,
            other => TextAlign::Unknown(other),
        };
        let vertical = match self.base.vertical_align_value() {
            0 => VerticalTextAlign::Top,
            1 => VerticalTextAlign::Bottom,
            2 => VerticalTextAlign::Middle,
            other => VerticalTextAlign::Unknown(other),
        };
        // Upstream 7098a7c8: align against the viewport content box, not the
        // scrolling distance measured from the content origin to its far edge.
        let viewport = self.scroll_constraint.as_ref().and_then(|scroll| {
            scroll
                .with(|scroll| {
                    scroll
                        .as_scroll_constraint()
                        .and_then(ScrollConstraint::viewport_handle)
                })
                .flatten()
        });
        let (width, height) = viewport
            .and_then(|viewport| {
                viewport
                    .with(|viewport| {
                        viewport.as_layout_component().map(|viewport| {
                            (
                                viewport.layout_width()
                                    - viewport.padding_left()
                                    - viewport.padding_right(),
                                viewport.layout_height()
                                    - viewport.padding_top()
                                    - viewport.padding_bottom(),
                            )
                        })
                    })
                    .flatten()
            })
            .unwrap_or((self.layout_width, self.layout_height));
        let width = if width.is_nan() || width < 0.0 {
            0.0
        } else {
            width
        };
        let height = if height.is_nan() || height < 0.0 {
            0.0
        } else {
            height
        };
        if self.raw_text_input.align() == align
            && self.raw_text_input.align_width() == width
            && self.raw_text_input.vertical_align() == vertical
            && self.raw_text_input.align_height() == height
        {
            return false;
        }
        self.raw_text_input.set_align(align);
        self.raw_text_input.set_align_width(width);
        self.raw_text_input.set_vertical_align(vertical);
        self.raw_text_input.set_align_height(height);
        true
    }
    pub fn local_bounds(&self) -> Aabb {
        self.raw_text_input.bounds()
    }
    /// The scroll constraint as this text input keeps it, for the command
    /// oracles (UNIV-7604).
    #[cfg(test)]
    pub(crate) fn kept_scroll_constraint(&self) -> Option<CoreHandle> {
        self.scroll_constraint.clone()
    }
    /// Our layer (UNIV-7604): what a text input keeps about its ancestors,
    /// read from the tree as it stands: the scroll constraint it scrolls
    /// into view by, the one on its grandparent. Attach reads it here, and a
    /// move reads it again for every text input in the moved box
    /// (`Artboard::derive_from_ancestors_within`).
    pub(crate) fn derive_from_ancestors(&mut self) {
        self.scroll_constraint = self
            .base
            .parent_handle()
            .and_then(|parent| {
                parent.with(|parent| {
                    parent
                        .as_component()
                        .and_then(|parent| parent.parent_handle())
                })?
            })
            .and_then(|parent| {
                parent.with(|parent| {
                    parent.as_transform_component().and_then(|parent| {
                        parent
                            .constraints()
                            .iter()
                            .find(|constraint| {
                                constraint
                                    .is_type_of(crate::mechanical_port::source::generated::constraints::scrolling::scroll_constraint_base::ScrollConstraintBase::TYPE_KEY)
                            })
                            .cloned()
                    })
                })?
            });
    }

    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        self.base.on_added_clean(context);
        self.source_text = self.base.text().to_owned();
        self.written_text = self.source_text.clone();
        self.text_style = self
            .base
            .children()
            .iter()
            .find(|child| {
                child
                    .is_type_of(crate::mechanical_port::source::generated::text::text_style_base::TextStyleBase::TYPE_KEY)
            })
            .cloned();
        self.configure_edit_state();
        self.derive_from_ancestors();
        self.update_multiline(false);
        self.update_alignment();
        if self.text_style.is_none() {
            StatusCode::MissingObject
        } else {
            StatusCode::Ok
        }
    }
    /// Give the edit state the field's style, its limits and its text, as
    /// the field is set up when it is loaded.
    fn configure_edit_state(&mut self) {
        // Upstream's onAddedClean sets the style only once it has a font.
        self.apply_style(false);
        self.raw_text_input.set_obscured(self.base.obscured());
        self.raw_text_input
            .set_max_characters(self.base.max_characters());
        // Nuxie: a field in CSS content counts its limit as the web's
        // `maxlength` does, in UTF-16 code units.
        let in_css = self.in_css_box();
        self.raw_text_input.set_counts_utf16(in_css);
        self.raw_text_input.set_max_lines(self.base.max_lines());
        self.sync_displayed_text_from_source(false);
    }
    /// Nuxie: whether the field's box is in CSS mode: the box holds a
    /// `LayoutCssStyle` child (docs/CSS_LAYOUT.md, 2.1). Every child is in
    /// place once the field is added, wherever the file writes it.
    fn in_css_box(&self) -> bool {
        crate::source::layout_component::content_sizing_layout(self.base.parent_handle())
            .and_then(|layout| {
                layout.with(|layout| {
                    layout.as_container_component().is_some_and(|layout| {
                        crate::css_layout::record::find_in(layout.children()).is_some()
                    })
                })
            })
            .unwrap_or(false)
    }
    /// Give the edit state the field's style: its font and size, and in a
    /// CSS box its line height and letter spacing too. `without_font` sets
    /// the style when it has no font, as upstream's update does; its
    /// onAddedClean waits for one.
    ///
    /// Nuxie: a CSS field lays its line out as CSS text does, from its own
    /// run as the strut, so `normal` is the font's rounded CSS line. As
    /// Blink's text control does for an `<input>`, a single-line field's
    /// line height no larger than its font size is `normal`
    /// (`TextControlInnerEditorElement::CustomStyleForLayoutObject`); a
    /// multiline field is a `<textarea>`, which keeps its line height.
    /// Blink's other clause, `normal` for a fixed height taller than the
    /// line, needs the input's height, which the field does not see. A field outside CSS keeps Rive's line: its
    /// run keeps line height -1 and letter spacing 0, as upstream's does.
    fn apply_style(&mut self, without_font: bool) {
        let Some((font, font_size, line_height, letter_spacing)) = self
            .text_style
            .as_ref()
            .and_then(|style| {
                style.with_mut(|style| {
                    style.as_text_style_mut().map(|style| {
                        (
                            style.font(),
                            style.base.font_size(),
                            style.base.line_height(),
                            style.base.letter_spacing(),
                        )
                    })
                })
            })
            .flatten()
        else {
            return;
        };
        if font.is_none() && !without_font {
            return;
        }
        self.raw_text_input.set_font(font);
        self.raw_text_input.set_font_size(font_size);
        if self.in_css_box() {
            let line_height = if self.base.multiline() || line_height > font_size {
                line_height
            } else {
                -1.0
            };
            self.raw_text_input.set_line_height(line_height);
            self.raw_text_input.set_letter_spacing(letter_spacing);
            self.raw_text_input.set_css_strut(true);
        }
    }
    fn update_after_transform_state(
        &mut self,
        value: ComponentDirt,
    ) -> Option<(CoreHandle, super::cursor::CursorVisualPosition, bool)> {
        if self.text_style.is_some()
            && value.intersects(ComponentDirt::TEXT_SHAPE | ComponentDirt::PAINT)
        {
            let factory = self
                .base
                .with_artboard(|artboard| artboard.factory())
                .flatten()
                .expect("TextInput retains its imported renderer factory");
            self.apply_style(true);
            self.update_alignment();
            let changed = self.raw_text_input.update(&factory);
            if changed & Flags::ShapeDirty as u8 != 0 {
                self.shape_report = Some(self.raw_text_input.shape_uses_fallback());
                self.world_bounds = self
                    .base
                    .world_transform()
                    .map_bounding_box(self.raw_text_input.bounds());
                self.base.mark_layout_node_dirty();
            }
            if changed & Flags::SelectionDirty as u8 != 0 {
                for child in self.base.children().to_vec() {
                    child.with_mut(|child| {
                        if let Some(drawable) = child.as_text_input_drawable_mut() {
                            drawable.paints.invalidate_stroke_effects();
                        }
                    });
                }
            }

            if self.scroll_x == 0.0 && self.scroll_y == 0.0 && !self.is_dragging {
                if let Some(scroll) = self.scroll_constraint.clone() {
                    return Some((
                        scroll,
                        self.raw_text_input.cursor_visual_position(),
                        self.base.multiline(),
                    ));
                }
            }
        }
        None
    }

    pub(crate) fn update_after_transform_occurrence(owner: &CoreHandle, dirt: ComponentDirt) {
        let (pending, shaped) = owner
            .with_downcast_mut::<Self, _>(|input| {
                let pending = input.update_after_transform_state(dirt);
                (pending, input.shape_report.take())
            })
            .unwrap_or((None, None));
        if let Some(used_fallback) = shaped {
            super::text_engine::report_shape_fallback(owner, used_fallback);
        }
        let Some((scroll, cursor, multiline)) = pending else {
            return;
        };
        // Preserve TextInput::update's scroll tail after shape/selection work,
        // but release the TextInput slot before scroll dirt reaches it again.
        scroll.with_downcast_mut::<ScrollConstraint, _>(|scroll| {
            let viewport_width = scroll.viewport_width();
            let viewport_height = scroll.viewport_height();
            let viewport_x = cursor.x() + scroll.authored_scroll_offset_x();
            let viewport_top = cursor.top() + scroll.authored_scroll_offset_y();
            let viewport_bottom = cursor.bottom() + scroll.authored_scroll_offset_y();
            let horizontal = !multiline && scroll.base.constrains_horizontal();
            let vertical = multiline && scroll.base.constrains_vertical();
            if horizontal && viewport_x < 0.0 {
                scroll.stop_physics();
                scroll.set_authored_scroll_offset_x(scroll.authored_scroll_offset_x() - viewport_x);
            } else if horizontal && viewport_x > viewport_width - 1.0 {
                scroll.stop_physics();
                scroll.set_authored_scroll_offset_x(
                    scroll.authored_scroll_offset_x() - (viewport_x - viewport_width + 1.0),
                );
            }
            if vertical && viewport_top < 0.0 {
                scroll.stop_physics();
                scroll
                    .set_authored_scroll_offset_y(scroll.authored_scroll_offset_y() - viewport_top);
            } else if vertical && viewport_bottom > viewport_height {
                scroll.stop_physics();
                scroll.set_authored_scroll_offset_y(
                    scroll.authored_scroll_offset_y() - (viewport_bottom - viewport_height),
                );
            }
        });
    }
    pub fn measure_layout(
        &mut self,
        width: f32,
        width_mode: LayoutMeasureMode,
        height: f32,
        height_mode: LayoutMeasureMode,
    ) -> Vec2D {
        let max_width = if width_mode == LayoutMeasureMode::Undefined {
            f32::MAX
        } else {
            width
        };
        let max_height = if height_mode == LayoutMeasureMode::Undefined {
            f32::MAX
        } else {
            height
        };
        self.raw_text_input.measure(max_width, max_height).size()
    }
    pub fn control_size(
        &mut self,
        size: Vec2D,
        width_scale: LayoutScaleType,
        _h: LayoutScaleType,
        _direction: LayoutDirection,
    ) {
        self.layout_width = size.x;
        self.layout_height = size.y;
        let sizing =
            crate::source::layout_component::content_sizing_layout(self.base.parent_handle())
                .and_then(|layout| {
                    layout.with_downcast::<crate::source::layout_component::LayoutComponent, _>(
                        |layout| (layout.is_css_mode(), layout.effective_width_scale_type()),
                    )
                });
        // CSS measures against its actual box, never Rive's stored Hug or
        // legacy Yoga hug encoding (docs/CSS_LAYOUT.md, section 2.1).
        let hugs_width = match sizing {
            Some((true, _)) => false,
            Some((false, effective)) => {
                width_scale == LayoutScaleType::Hug || effective == LayoutScaleType::Hug
            }
            None => width_scale == LayoutScaleType::Hug,
        };
        self.raw_text_input.set_hugs_width(hugs_width);
        self.update_multiline(false);
    }
    pub(crate) fn live_move_typed_text(&self) -> Option<String> {
        self.user_edited_text.then(|| self.base.text().to_owned())
    }
    /// Nuxie: where the caret stands, counted from the end of the shown
    /// text, and whether it was placed, for a host's text write to put back
    /// with `restore_caret_from_end`.
    pub(crate) fn caret_from_end(&self) -> (u32, bool) {
        let length = self.raw_text_input.length() as u32;
        let caret = self
            .raw_text_input
            .cursor()
            .end()
            .code_point_index()
            .min(length);
        (length - caret, self.caret_placed)
    }
    /// Nuxie: puts the caret back as `caret_from_end` read it, clamped to the
    /// start of the text; a selection collapses to it.
    pub(crate) fn restore_caret_from_end(&mut self, (from_end, placed): (u32, bool)) {
        let length = self.raw_text_input.length() as u32;
        self.raw_text_input
            .place_caret(length.saturating_sub(from_end));
        self.caret_placed = placed;
        self.mark_paint_dirty();
    }
    pub fn text_changed(&mut self) {
        self.user_edited_text = false;
        self.source_text = self.base.text().to_owned();
        self.written_text = self.source_text.clone();
        self.sync_displayed_text_from_source(false);
        self.mark_shape_dirty();
    }
    /// What a host's reset does to this field (the page player's
    /// `SceneWriter::reset`). The field is an object of the file, so it is
    /// returned in place: its text goes back to the text last written to it
    /// from outside typing, the file's, a bind's or a host's. Its edit state
    /// (the text being edited, the caret, the selection and the undo
    /// history) is rebuilt from that text, made and set up as when the field
    /// is loaded. The text property is the edit state's working copy, which
    /// typing writes, so returning the edit state to its start puts it back;
    /// the text last written from outside typing is what it starts from and
    /// is left alone. Whether the field held typed text or a placed caret.
    ///
    /// Every field is named below with what the reset does to it, so a field
    /// added later fails to compile until that is decided.
    pub fn reset_in_place(&mut self) -> bool {
        let edited = self.user_edited_text || self.caret_placed;
        let written = self.written_text.clone();
        let text_changed = self.base.set_text_value(written);
        self.user_edited_text = false;
        self.source_text = self.base.text().to_owned();
        self.written_text = self.source_text.clone();
        // The layout gives the field whether it hugs its width; the rebuilt
        // edit state takes it as the old one had it.
        let hugs_width = self.raw_text_input.hugs_width();
        self.raw_text_input = RawTextInput::default();
        self.raw_text_input.set_hugs_width(hugs_width);
        self.configure_edit_state();
        self.update_multiline(false);
        self.update_alignment();
        self.caret_placed = false;
        self.is_dragging = false;
        self.last_drag_world_position = Vec2D::new(f32::NAN, f32::NAN);
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.fallback_fonts_generation = super::text_engine::fallback_fonts_generation();
        // Shapes the rebuilt edit state on the next update, which also
        // restarts the cursor's blink.
        self.mark_shape_dirty();
        if text_changed {
            crate::mechanical_port::source::core::CoreObject::core_mut(self)
                .notify_property_changed(TextInputBase::TEXT_PROPERTY_KEY);
        }
        let Self {
            // Returned above: the text, back to the written text, and the
            // record of what was typed.
            base: _,
            source_text: _,
            user_edited_text: _,
            written_text: _,
            // Rebuilt above: the edit state, with what a selection drag and
            // its edge scrolling hold, and the fallback font generation it
            // is shaped for.
            raw_text_input: _,
            caret_placed: _,
            is_dragging: _,
            last_drag_world_position: _,
            scroll_x: _,
            scroll_y: _,
            fallback_fonts_generation: _,
            // Returned by marking the shape dirty: the cursor's blink, and
            // the bounds and shape report the next update makes.
            cursor_blink_visible: _,
            cursor_blink_seconds: _,
            world_bounds: _,
            shape_report: _,
            // What the field's objects and its layout give it: its style, the
            // scroll view it sits in and the size its layout gave it.
            text_style: _,
            scroll_constraint: _,
            layout_width: _,
            layout_height: _,
            // Left as it is: whether the field has focus, which the focus
            // manager holds and a reset does not move.
            focused: _,
        } = self;
        edited || text_changed
    }
    pub fn selection_radius_changed(&mut self) {
        self.raw_text_input
            .set_selection_corner_radius(self.base.selection_radius());
        self.mark_shape_dirty();
    }
    pub fn multiline_changed(&mut self) {
        self.update_multiline(true);
    }
    // Limits constrain later edits; changing them does not trim displayed text.
    pub fn max_characters_changed(&mut self) {
        self.raw_text_input
            .set_max_characters(self.base.max_characters());
    }
    pub fn max_lines_changed(&mut self) {
        self.raw_text_input.set_max_lines(self.base.max_lines());
    }
    pub fn obscured_changed(&mut self) {
        self.raw_text_input.set_obscured(self.base.obscured());
        self.base.mark_layout_node_dirty();
        self.mark_shape_dirty();
    }
    fn stripped_line_breaks(text: &str) -> String {
        let mut stripped = String::with_capacity(text.len());
        let mut in_line_break = false;
        for character in text.chars() {
            if character == '\n' || character == '\r' {
                if !in_line_break {
                    stripped.push(' ');
                    in_line_break = true;
                }
            } else {
                stripped.push(character);
                in_line_break = false;
            }
        }
        stripped
    }
    fn displayed_text(&self) -> String {
        if self.base.multiline() {
            self.source_text.clone()
        } else {
            Self::stripped_line_breaks(&self.source_text)
        }
    }
    fn sync_displayed_text_from_source(&mut self, preserve_cursor: bool) {
        {
            let next_display_text = self.displayed_text();
            if self.raw_text_input.text() == next_display_text {
                return;
            }
            if preserve_cursor {
                self.raw_text_input
                    .set_text_preserve_cursor(next_display_text);
            } else {
                self.raw_text_input.set_text(next_display_text);
                self.caret_placed = false;
            }
        }
        self.mark_shape_dirty();
    }
    fn sync_source_text_from_raw(&mut self) {
        {
            let mut displayed = self.raw_text_input.text();
            if !self.base.multiline() {
                let single_line = Self::stripped_line_breaks(&displayed);
                if single_line != displayed {
                    self.raw_text_input
                        .set_text_preserve_cursor(single_line.clone());
                    displayed = single_line;
                }
            }
            self.source_text = displayed;
            if self.base.set_text_value(self.source_text.clone()) {
                let written = std::mem::take(&mut self.written_text);
                self.text_changed();
                self.written_text = written;
                self.user_edited_text = true;
                crate::mechanical_port::source::core::CoreObject::core_mut(self)
                    .notify_property_changed(TextInputBase::TEXT_PROPERTY_KEY);
            }
        }
    }
    fn update_multiline(&mut self, sync: bool) {
        if self.base.multiline() {
            self.raw_text_input.set_max_width(self.layout_width);
            self.raw_text_input.set_sizing(TextSizing::AutoHeight);
        } else {
            self.raw_text_input.set_max_width(0.0);
            self.raw_text_input.set_sizing(TextSizing::AutoWidth);
        }
        if let Some(scroll) = self.scroll_constraint.clone() {
            scroll.with_downcast_mut::<ScrollConstraint, _>(|scroll| {
                if self.base.multiline() && scroll.authored_scroll_offset_x() != 0.0 {
                    scroll.stop_physics();
                    scroll.set_authored_scroll_offset_x(0.0);
                } else if !self.base.multiline() && scroll.authored_scroll_offset_y() != 0.0 {
                    scroll.stop_physics();
                    scroll.set_authored_scroll_offset_y(0.0);
                }
            });
        }
        if sync {
            self.sync_displayed_text_from_source(true);
        }
        self.base.mark_layout_node_dirty();
        self.base.add_dirt(ComponentDirt::TEXT_SHAPE, false);
    }
    pub fn key_input(
        &mut self,
        key: Key,
        modifiers: KeyModifiers,
        pressed: bool,
        _repeat: bool,
    ) -> bool {
        {
            if pressed {
                self.caret_placed = true;
                let system_modifier = if cfg!(target_os = "windows") {
                    KeyModifiers::CTRL.0
                } else {
                    KeyModifiers::META.0
                };
                let select = modifiers.0 & KeyModifiers::SHIFT.0 != 0;
                let boundary = if modifiers.0 & KeyModifiers::META.0 != 0 {
                    super::raw_text_input::CursorBoundary::Line
                } else if modifiers.0 & KeyModifiers::ALT.0 != 0 {
                    if modifiers.0 & KeyModifiers::CTRL.0 != 0 {
                        super::raw_text_input::CursorBoundary::SubWord
                    } else {
                        super::raw_text_input::CursorBoundary::Word
                    }
                } else {
                    super::raw_text_input::CursorBoundary::Character
                };
                match key {
                    Key::Z
                        if modifiers.0 & (system_modifier | KeyModifiers::SHIFT.0)
                            == system_modifier | KeyModifiers::SHIFT.0 =>
                    {
                        self.raw_text_input.redo();
                        self.sync_source_text_from_raw();
                        self.mark_shape_dirty();
                        return true;
                    }
                    Key::Z if modifiers.0 & system_modifier != 0 => {
                        self.raw_text_input.undo();
                        self.sync_source_text_from_raw();
                        self.mark_shape_dirty();
                        return true;
                    }
                    Key::A if modifiers.0 & system_modifier != 0 => {
                        self.raw_text_input.select_all();
                        self.mark_paint_dirty();
                        return true;
                    }
                    Key::HOME => self
                        .raw_text_input
                        .cursor_left(super::raw_text_input::CursorBoundary::Line, select),
                    Key::END => self
                        .raw_text_input
                        .cursor_right(super::raw_text_input::CursorBoundary::Line, select),
                    Key::BACKSPACE => {
                        self.raw_text_input.backspace(-1);
                        self.sync_source_text_from_raw();
                        self.mark_shape_dirty();
                        return true;
                    }
                    Key::DELETE => {
                        self.raw_text_input.backspace(1);
                        self.sync_source_text_from_raw();
                        self.mark_shape_dirty();
                        return true;
                    }
                    Key::LEFT => self.raw_text_input.cursor_left(boundary, select),
                    Key::RIGHT => self.raw_text_input.cursor_right(boundary, select),
                    Key::UP => self.raw_text_input.cursor_up(select),
                    Key::DOWN => self.raw_text_input.cursor_down(select),
                    Key::ENTER if self.base.multiline() => {
                        if self.raw_text_input.insert("\n") {
                            self.sync_source_text_from_raw();
                            self.mark_paint_dirty();
                        }
                        return true;
                    }
                    Key::ENTER => return false,
                    _ => return false,
                }
                self.mark_paint_dirty();
                return true;
            }
        }
        false
    }
    pub fn text_input(&mut self, value: &str) -> bool {
        self.caret_placed = true;
        let value = if self.base.multiline() {
            value.to_owned()
        } else {
            Self::stripped_line_breaks(value)
        };
        if value.is_empty() {
            return true;
        }
        // A refused insert must preserve source line breaks in single-line mode.
        if self.raw_text_input.insert(&value) {
            self.sync_source_text_from_raw();
            self.mark_shape_dirty();
        }
        true
    }
    /// `Some` is upstream's handled result, including an empty secure selection.
    /// `None` lets the focus lookup continue to an ancestor.
    pub fn selected_text(&self) -> Option<String> {
        if self.base.obscured() {
            Some(String::new())
        } else {
            let text = self.raw_text_input.selected_text();
            (!text.is_empty()).then_some(text)
        }
    }
    pub fn gamepad_dispatch(&mut self, _invocation: &ListenerInvocation) -> bool {
        false
    }
    pub fn focused(&mut self) {
        self.focused_with_focus_data(None);
    }

    // FocusData's callback already owns its mutable arena borrow. Pass that
    // owner through so the first-child lookup can use it without reborrowing.
    pub(crate) fn focused_with_focus_data(&mut self, focus_data: Option<&mut FocusData>) {
        self.focused = true;
        if self.base.select_all_on_focus() || self.focused_by_traversal(focus_data) {
            self.raw_text_input.select_all();
        } else if !self.caret_placed {
            self.raw_text_input.move_cursor_to_end();
        }
        self.caret_placed = true;
        self.mark_paint_dirty();
    }

    fn focused_by_traversal(&self, focus_data: Option<&mut FocusData>) -> bool {
        let borrowed_owner = focus_data.as_ref().and_then(|data| {
            crate::mechanical_port::source::core::CoreObject::core(&**data).handle()
        });
        let Some(child) = self.base.children().iter().find(|child| {
            Some(*child) == borrowed_owner.as_ref() || child.is_type_of(FocusData::TYPE_KEY)
        }) else {
            return false;
        };
        let node = if Some(child) == borrowed_owner.as_ref() {
            focus_data.map(FocusData::focus_node)
        } else {
            child.with_downcast_mut::<FocusData, _>(FocusData::focus_node)
        };
        node.is_some_and(|node| node.borrow().manager.is_traversing())
    }
    pub fn blurred(&mut self) {
        self.focused = false;
        self.raw_text_input.clear_selection();
        self.mark_paint_dirty();
    }
    pub fn world_position(&mut self, out: &mut Vec2D) -> bool {
        let local = self.base.world_transform() * Vec2D::new(0.0, 0.0);
        *out = self
            .base
            .with_artboard_mut(|artboard| artboard.root_transform(local))
            .unwrap_or(local);
        true
    }
    pub fn world_bounds(&mut self, out: &mut Aabb) -> bool {
        if self.world_bounds.is_empty_or_nan() {
            return false;
        }
        if let Some(bounds) = self.base.with_artboard_mut(|artboard| {
            let minimum = artboard.root_transform(self.world_bounds.min());
            let maximum = artboard.root_transform(self.world_bounds.max());
            Aabb::new(minimum.x, minimum.y, maximum.x, maximum.y)
        }) {
            *out = bounds;
        } else {
            *out = self.world_bounds;
        }
        true
    }

    pub fn blurs_on_outside_press(&self) -> bool {
        true
    }

    pub fn hit_test_focusable(&mut self, position: Vec2D) -> bool {
        let Some(local) = self
            .base
            .with_artboard_mut(|artboard| artboard.root_to_local(position))
            .flatten()
        else {
            return false;
        };
        self.hit_test_point(local, true, true)
    }
    fn edge_scroll_speed_for_distance(&self, d: f32) -> f32 {
        const EDGE_SCROLL_BASE_SPEED: f32 = 45.0;
        const EDGE_SCROLL_MAX_SPEED: f32 = 400.0;
        const EDGE_SCROLL_SPEED_RAMP: f32 = 4.0;
        (EDGE_SCROLL_BASE_SPEED + d * EDGE_SCROLL_SPEED_RAMP)
            .clamp(EDGE_SCROLL_BASE_SPEED, EDGE_SCROLL_MAX_SPEED)
    }
    fn edge_activation_distance(&self, position: f32, edge: f32) -> f32 {
        if position >= edge {
            0.0
        } else {
            edge - position
        }
    }
    fn world_to_local_with_viewport(
        &mut self,
        world: Vec2D,
        out: &mut Vec2D,
        enable_scroll: bool,
    ) -> bool {
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        let mut inv = Mat2D::default();
        if !self.base.world_transform().invert(&mut inv) {
            return false;
        }
        let mut local = inv * world;
        if let Some(scroll) = self.scroll_constraint.clone() {
            scroll.with_downcast_mut::<ScrollConstraint, _>(|scroll| {
                let viewport_width = scroll.viewport_width();
                let viewport_height = scroll.viewport_height();
                let scroll_offset_x = scroll.authored_scroll_offset_x();
                let scroll_offset_y = scroll.authored_scroll_offset_y();
                const EDGE_THRESHOLD: f32 = 20.0;
                let horizontal = !self.base.multiline() && scroll.base.constrains_horizontal();
                let vertical = self.base.multiline() && scroll.base.constrains_vertical();
                if horizontal {
                    let viewport_x = local.x + scroll_offset_x;
                    let left_distance = self.edge_activation_distance(viewport_x, EDGE_THRESHOLD);
                    let right_distance =
                        self.edge_activation_distance(viewport_width - viewport_x, EDGE_THRESHOLD);
                    if enable_scroll && left_distance > 0.0 {
                        self.scroll_x = self.edge_scroll_speed_for_distance(left_distance);
                        if viewport_x < 0.0 {
                            local.x = -scroll_offset_x;
                        }
                    } else if enable_scroll && right_distance > 0.0 {
                        self.scroll_x = -self.edge_scroll_speed_for_distance(right_distance);
                        if viewport_x > viewport_width {
                            local.x = viewport_width - scroll_offset_x;
                        }
                    }
                }
                if vertical {
                    let viewport_y = local.y + scroll_offset_y;
                    let top_distance = self.edge_activation_distance(viewport_y, EDGE_THRESHOLD);
                    let bottom_distance =
                        self.edge_activation_distance(viewport_height - viewport_y, EDGE_THRESHOLD);
                    if enable_scroll && top_distance > 0.0 {
                        self.scroll_y = self.edge_scroll_speed_for_distance(top_distance);
                        if viewport_y < 0.0 {
                            local.y = -scroll_offset_y;
                        }
                    } else if enable_scroll && bottom_distance > 0.0 {
                        self.scroll_y = -self.edge_scroll_speed_for_distance(bottom_distance);
                        if viewport_y > viewport_height {
                            local.y = viewport_height - scroll_offset_y;
                        }
                    }
                }
            });
        }
        *out = local;
        true
    }
    pub fn start_drag(&mut self, world: Vec2D) {
        self.is_dragging = true;
        self.caret_placed = true;
        self.last_drag_world_position = world;
        let mut local = Vec2D::default();
        if self.world_to_local_with_viewport(world, &mut local, false) {
            self.raw_text_input.move_cursor_to(local, false);
            self.mark_paint_dirty();
        }
    }
    pub fn drag(&mut self, world: Vec2D) {
        if !self.is_dragging {
            return;
        }
        let mut local = Vec2D::default();
        if self.world_to_local_with_viewport(world, &mut local, true) {
            self.last_drag_world_position = world;
            self.raw_text_input.move_cursor_to(local, true);
            self.mark_paint_dirty();
        }
    }
    pub fn end_drag(&mut self, _world: Vec2D) {
        self.is_dragging = false;
        self.last_drag_world_position = Vec2D::new(f32::NAN, f32::NAN);
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
    }
    pub fn select_word(&mut self) {
        self.raw_text_input.select_word();
        self.mark_paint_dirty();
    }
    pub fn select_line(&mut self) {
        self.raw_text_input.select_line();
        self.mark_paint_dirty();
    }
    pub fn advance_drag(&mut self, elapsed: f32) -> bool {
        if !self.is_dragging {
            self.scroll_x = 0.0;
            self.scroll_y = 0.0;
            return false;
        }
        {
            let Some(scroll) = self.scroll_constraint.clone() else {
                return false;
            };
            if self.scroll_x == 0.0 && self.scroll_y == 0.0 {
                return false;
            }
            scroll.with_downcast_mut::<ScrollConstraint, _>(|scroll| {
                scroll.stop_physics();
                if self.scroll_x != 0.0 {
                    let mut offset = scroll.authored_scroll_offset_x() + self.scroll_x * elapsed;
                    if !scroll.loops_x() {
                        offset = offset.clamp(scroll.max_offset_x(), 0.0);
                    }
                    scroll.set_authored_scroll_offset_x(offset);
                }
                if self.scroll_y != 0.0 {
                    let mut offset = scroll.authored_scroll_offset_y() + self.scroll_y * elapsed;
                    if !scroll.loops_y() {
                        offset = offset.clamp(scroll.max_offset_y(), 0.0);
                    }
                    scroll.set_authored_scroll_offset_y(offset);
                }
            });
            if self.last_drag_world_position.x.is_finite()
                && self.last_drag_world_position.y.is_finite()
            {
                let mut local = Vec2D::default();
                if self.world_to_local_with_viewport(
                    self.last_drag_world_position,
                    &mut local,
                    true,
                ) {
                    self.raw_text_input.move_cursor_to(local, true);
                    self.mark_paint_dirty();
                }
            }
        }
        self.is_dragging
    }
    pub fn advance_component(&mut self, elapsed: f32, flags: AdvanceFlags) -> bool {
        // Upstream 8e1862e2 TextInput::advanceComponent: new fallback fonts
        // reshape the input (see Text::advance_component_occurrence). Its
        // system-language half waits for the sync that takes the language.
        let fallbacks = super::text_engine::fallback_fonts_generation();
        if fallbacks != self.fallback_fonts_generation {
            self.fallback_fonts_generation = fallbacks;
            self.raw_text_input.invalidate_shape();
            self.base.add_dirt(ComponentDirt::TEXT_SHAPE, false);
            self.base.mark_layout_node_dirty();
        }
        if self.update_alignment() {
            self.base.add_dirt(ComponentDirt::TEXT_SHAPE, false);
        }
        let mut keep_going = self.advance_drag(elapsed);
        if flags.contains(AdvanceFlags::ANIMATE) && self.advance_cursor_blink(elapsed) {
            keep_going = true;
        }
        keep_going
    }
    pub fn is_dragging(&self) -> bool {
        self.is_dragging
    }
    pub fn is_focused(&self) -> bool {
        self.focused
    }
    pub fn is_cursor_visible(&self) -> bool {
        if !self.raw_text_input.cursor().is_collapsed() {
            return false;
        }
        self.focused && self.cursor_blink_visible
    }
    pub fn accepts_keyboard_input(&self) -> bool {
        true
    }
    pub fn accepts_text_input(&self) -> bool {
        true
    }
    pub fn focusable_artboard(&self) -> Option<CoreHandle> {
        self.base.artboard_handle()
    }
}
#[cfg(all(test, feature = "tools"))]
use crate as native_runtime;
#[cfg(all(test, feature = "tools"))]
#[path = "../../../../tests/cpp_probe_text_support/mod.rs"]
mod cpp_probe_text_test_support;

#[cfg(all(test, feature = "tools"))]
mod cpp_probe_tests {
    use super::{TextInput, cpp_probe_text_test_support::*};
    use crate::RuntimeArtboardInstanceHandle;
    use crate::source::{
        component_dirt::ComponentDirt,
        core::CoreHandle,
        generated::core_registry::CoreRegistry,
        layout::layout_enums::{LayoutDirection, LayoutScaleType},
        math::vec2d::Vec2D,
    };

    // Invoke the original private conversion and native cursor operation;
    // unlike startDrag this does not introduce drag state into a point hit.
    fn move_to_local(artboard: &RuntimeArtboardInstanceHandle, input: &CoreHandle, x: f32, y: f32) {
        let world = world_point(artboard, input, x, y);
        with_input(input, |input| {
            let mut local = Vec2D::default();
            assert!(input.world_to_local_with_viewport(world, &mut local, false));
            input.raw_text_input.move_cursor_to(local, false);
            input.mark_paint_dirty();
            let factory = artboard
                .with_artboard(|artboard| artboard.factory())
                .expect("retained factory");
            input.raw_text_input.update(&factory);
        });
    }

    #[test]
    fn upstream_text_input_single_line_raw_sync_preserves_cursor_before_source_publication() {
        let (_file, _artboard, input) = fixture();
        let text_key = property_key("TextInput", "text");
        let _ =
            CoreRegistry::set_bool_handle(&input, property_key("TextInput", "multiline"), false);
        assert!(CoreRegistry::set_string_handle(
            &input,
            text_key,
            "seed".into()
        ));
        with_input(&input, |input| input.raw_text_input.set_text("a\nb".into()));
        set_cursor(&input, 3, 3);
        with_input(&input, TextInput::sync_source_text_from_raw);
        assert_eq!(
            Some(with_input(&input, |input| input.raw_text_input.text())).as_deref(),
            Some("a b")
        );
        assert_eq!(cursor(&input), Some((3, 3)));
        assert_eq!(
            Some(with_input(&input, |input| input
                .base
                .text()
                .as_bytes()
                .to_vec()))
            .as_deref(),
            Some(&b"a b"[..])
        );
    }

    #[test]
    fn upstream_text_input_drag_uses_conversion_success_and_zeros_velocity_before_failure() {
        let (_file, artboard, input) = fixture();
        artboard.update_pass(true);
        let world = world_point(&artboard, &input, 8.0, 8.0);
        with_input(&input, |input| input.start_drag(world));
        let before = cursor(&input);
        clear_dirt(&input);
        with_input(&input, |input| input.start_drag(world));
        assert_eq!(cursor(&input), before);
        assert!(dirt(&input).is_some_and(|dirt| dirt.contains(ComponentDirt::PAINT)));
        clear_dirt(&input);
        with_input(&input, |input| input.drag(world));
        assert!(dirt(&input).is_some_and(|dirt| dirt.contains(ComponentDirt::PAINT)));
        assert!(CoreRegistry::set_double_handle(
            &input,
            property_key("TransformComponent", "scaleX"),
            0.0
        ));
        artboard.update_pass(true);
        with_input(&input, |input| {
            input.scroll_x = 45.0;
            input.scroll_y = -45.0;
        });
        let world = world_point(&artboard, &input, 8.0, 8.0);
        assert!(!with_input(&input, |input| input
            .world_to_local_with_viewport(
                world,
                &mut Vec2D::default(),
                false
            )));
        assert_eq!(
            Some(with_input(&input, |input| (input.scroll_x, input.scroll_y))),
            Some((0.0, 0.0))
        );
    }
    #[test]
    fn upstream_text_input_ltr_rtl_and_mixed_bidi_hits_are_ported() {
        for (text, expected_metrics, expected_left, expected_right, expected_rtl) in [
            (
                "one two three four five",
                vec![(0, 13, 0.0, 108.0), (14, 23, 108.0, 216.0)],
                14,
                23,
                false,
            ),
            (
                "اربك تكست هو اول موقع يسمح لزواره",
                vec![
                    (0, 12, 0.0, 108.0),
                    (13, 26, 108.0, 216.0),
                    (27, 33, 216.0, 324.0),
                ],
                26,
                13,
                true,
            ),
            (
                "one two three four اربك تكست هو اول موقع يسمح لزواره الكرام بتحويل",
                vec![
                    (0, 13, 0.0, 108.0),
                    (14, 28, 108.0, 216.0),
                    (29, 40, 216.0, 324.0),
                    (41, 59, 324.0, 432.0),
                    (60, 66, 432.0, 540.0),
                ],
                14,
                19,
                false,
            ),
        ] {
            let (_file, artboard, text_input) = fixture();
            let style = style(&text_input);
            install_font(&style, "fonts/IBMPlexSansArabic-Regular.ttf");
            assert!(CoreRegistry::set_double_handle(
                &style,
                property_key("TextStyle", "fontSize"),
                72.0
            ));
            assert!(CoreRegistry::set_string_handle(
                &text_input,
                property_key("TextInput", "text"),
                text.into()
            ));
            artboard.update_pass(true);
            // The old debug helper retained an explicit 500x400 viewport
            // override. Apply it after ordinary authored layout so the layout
            // solver cannot replace the test's manual control-size input.
            with_input(&text_input, |input| {
                input.control_size(
                    Vec2D::new(500.0, 400.0),
                    LayoutScaleType::Fixed,
                    LayoutScaleType::Fixed,
                    LayoutDirection::Inherit,
                )
            });
            update_raw(&artboard, &text_input);
            let metrics = line_metrics(&text_input).unwrap();
            assert_eq!(metrics, expected_metrics);
            assert!(
                line_directions(&text_input)
                    .unwrap()
                    .iter()
                    .all(|rtl| *rtl == expected_rtl)
            );
            let line = metrics[1];
            let y = (line.2 + line.3) * 0.5;
            move_to_local(&artboard, &text_input, -20.0, y);
            let left_cursor = cursor(&text_input).unwrap();
            move_to_local(&artboard, &text_input, 520.0, y);
            let right_cursor = cursor(&text_input).unwrap();
            assert_eq!(left_cursor, (expected_left, expected_left));
            assert_eq!(right_cursor, (expected_right, expected_right));
            let interior_samples: &[(f32, u32, f32)] = if text.starts_with("اربك") {
                &[
                    (125.0, 23, 143.50781),
                    (250.0, 19, 252.35156),
                    (375.0, 15, 383.66016),
                ]
            } else if text.starts_with("one two three four اربك") {
                &[
                    (125.0, 18, 130.71094),
                    (250.0, 26, 273.41016),
                    (375.0, 22, 407.3203),
                ]
            } else {
                &[]
            };
            for &(x, expected_cursor, expected_caret_x) in interior_samples {
                move_to_local(&artboard, &text_input, x, y);
                assert_eq!(
                    cursor(&text_input),
                    Some((expected_cursor, expected_cursor))
                );
                let (top, bottom) = caret(&text_input).expect("retained bidi caret geometry");
                assert!((top.0 - expected_caret_x).abs() < 1.0e-4);
                assert!((bottom.0 - expected_caret_x).abs() < 1.0e-4);
            }
        }
    }
}

#[cfg(all(test, feature = "tools"))]
#[path = "text_input_limits_tests.rs"]
mod limits_tests;
