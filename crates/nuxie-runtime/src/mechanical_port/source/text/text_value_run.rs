use super::{
    text::{Text, TextValueRunHandle},
    text_style_paint::TextStylePaint,
    utf::Utf,
};
use crate::mechanical_port::source::{
    command_path::CommandPath,
    component::Component,
    core::CoreHandle,
    core_context::CoreContext,
    generated::text::text_value_run_base::{TextValueRunBase, TextValueRunBaseCallbacks},
    hittest_command_path::HitTestCommandPath,
    math::{aabb::Aabb, mat2d::Mat2D, rectangles_to_contour::RectanglesToContour, vec2d::Vec2D},
    status_code::StatusCode,
};
impl std::ops::Deref for TextValueRun {
    type Target = TextValueRunBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for TextValueRun {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl TextValueRun {
    pub const TYPE_KEY: u16 = TextValueRunBase::TYPE_KEY;
    /// Our layer (UNIV-8235): Nuxie `pressable` (60050), from
    /// `defs/nuxie/text_value_run_pressable.json`.
    pub const PRESSABLE_PROPERTY_KEY: u16 = 60050;
}

pub struct TextValueRun {
    pub base: TextValueRunBase,
    rectangles: Option<Box<RectanglesToContour>>,
    local_bounds: Aabb,
    is_hit_target: bool,
    glyph_hit_rects: Vec<Aabb>,
    style: Option<super::text_style_reference::TextStyleReferenceHandle>,
    bound_style_value: Option<CoreHandle>,
    length: u32,
    display_length: Option<u32>,
    text_component: Option<CoreHandle>,
    /// Nuxie `pressable` (60050): whether the run takes presses with no
    /// listener object (animation/press_group.rs, `pressable_element`).
    pressable: bool,
}

impl Default for TextValueRun {
    fn default() -> Self {
        Self {
            base: TextValueRunBase::default(),
            rectangles: None,
            local_bounds: Aabb::default(),
            is_hit_target: false,
            glyph_hit_rects: Vec::new(),
            style: None,
            bound_style_value: None,
            length: u32::MAX,
            display_length: None,
            text_component: None,
            pressable: false,
        }
    }
}

impl TextValueRunBaseCallbacks for TextValueRun {
    fn notify_property_changed(&mut self, property_key: u16) {
        self.base
            .base
            .base
            .base
            .notify_property_changed(property_key);
    }

    fn style_id_changed(&mut self) {
        Self::style_id_changed(self);
    }

    fn text_changed(&mut self) {
        Self::text_changed(self);
    }
}

impl TextValueRun {
    pub fn set_bound_text(&mut self, value: String) {
        if !self.base.set_text_value(value) {
            return;
        }
        self.text_changed();
        self.base
            .base
            .base
            .base
            .notify_property_changed(TextValueRunBase::TEXT_PROPERTY_KEY);
    }
    pub fn set_bound_text_with_borrowed_text(&mut self, value: String, text: &mut Text) {
        if !self.base.set_text_value(value) {
            return;
        }
        self.length = u32::MAX;
        text.mark_shape_dirty();
        self.base
            .base
            .base
            .base
            .notify_property_changed(TextValueRunBase::TEXT_PROPERTY_KEY);
    }
    pub fn text_changed(&mut self) {
        self.length = u32::MAX;
        if let Some(text) = self.text_component() {
            text.with_mut(|text| {
                if let Some(text) = text.as_text_mut() {
                    text.mark_shape_dirty();
                }
            });
        }
    }
    pub fn text_component(&self) -> Option<CoreHandle> {
        self.text_component.clone().or_else(|| {
            self.base.parent_handle().filter(|parent| {
                parent.is_type_of(
                    crate::mechanical_port::source::generated::text::text_base::TextBase::TYPE_KEY,
                )
            })
        })
    }
    pub fn set_text_component(&mut self, value: CoreHandle) {
        self.text_component = Some(value);
    }
    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_clean(context);
        if code != StatusCode::Ok {
            return code;
        }
        let (Some(text), Some(this)) = (self.text_component(), self.base.handle()) else {
            return StatusCode::MissingObject;
        };
        let added = text
            .with_mut(|text| text.as_text_mut().map(|text| text.add_run(this)))
            .flatten()
            .is_some();
        if !added {
            return StatusCode::MissingObject;
        }
        StatusCode::Ok
    }
    pub fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_dirty(context);
        if code != StatusCode::Ok {
            return code;
        }
        let Some(style) = context.resolve(self.base.style_id()).filter(|style| {
            style
                .is_type_of(crate::mechanical_port::source::generated::text::text_style_reference_base::TextStyleReferenceBase::TYPE_KEY)
        }) else {
            return StatusCode::MissingObject;
        };
        self.style = Some(style.into());
        StatusCode::Ok
    }
    pub fn is_style_bound(&self) -> bool {
        self.bound_style_value.is_some()
    }
    pub fn bind_style_occurrence(owner: &CoreHandle, value: Option<CoreHandle>) {
        owner.with_downcast_mut::<Self, _>(|run| run.bound_style_value = value);
        Self::resolve_style_occurrence(owner);
    }
    pub fn resolve_style_occurrence(owner: &CoreHandle) {
        let Some((text, value, authored, previous)) = owner.with_downcast::<Self, _>(|run| {
            (
                run.text_component(),
                run.bound_style_value.clone(),
                run.authored_style(),
                run.style.clone(),
            )
        }) else {
            return;
        };
        let style = value
            .as_ref()
            .zip(text.as_ref())
            .and_then(|(value, text)| Text::bound_run_style_occurrence(text, value, owner))
            .or(authored);
        let Some(style) = style else {
            return;
        };
        if previous.as_ref() == Some(&style) {
            return;
        }
        owner.with_downcast_mut::<Self, _>(|run| run.style = Some(style));
        if let Some(text) = text {
            Text::run_style_changed_occurrence(&text);
        }
    }
    fn authored_style(&self) -> Option<super::text_style_reference::TextStyleReferenceHandle> {
        self.base.with_artboard(|artboard| artboard.resolve(self.base.style_id()))
            .flatten().filter(|style| style.is_type_of(crate::source::generated::text::text_style_reference_base::TextStyleReferenceBase::TYPE_KEY))
            .map(Into::into)
    }
    pub fn style_id_changed(&mut self) {
        self.resolve_style();
    }
    pub fn resolve_style(&mut self) {
        let text = self.text_component();
        let owner = self.base.handle();
        let style = self
            .bound_style_value
            .as_ref()
            .zip(text.as_ref())
            .zip(owner.as_ref())
            .and_then(|((value, text), owner)| Text::bound_run_style_occurrence(text, value, owner))
            .or_else(|| self.authored_style());
        let Some(style) = style else {
            return;
        };
        if self.style.as_ref() == Some(&style) {
            return;
        }
        self.style = Some(style);
        if let Some(text) = text {
            text.with_downcast_mut::<Text, _>(|text| {
                if let Some(owner) = &owner {
                    text.run_style_changed_with_borrowed_run(owner, self.style.clone());
                } else {
                    text.mark_shape_dirty();
                }
            });
        }
    }
    pub fn style(&self) -> Option<CoreHandle> {
        self.style.as_ref().and_then(|style| style.resolved_paint())
    }
    pub fn style_reference(&self) -> Option<super::text_style_reference::TextStyleReferenceHandle> {
        self.style.clone()
    }
    pub fn set_style(
        &mut self,
        value: impl Into<super::text_style_reference::TextStyleReferenceHandle>,
    ) {
        self.style = Some(value.into());
    }
    pub fn set_style_reference(
        &mut self,
        value: Option<super::text_style_reference::TextStyleReferenceHandle>,
    ) {
        self.style = value;
    }
    pub(crate) fn set_display_length(&mut self, length: Option<u32>) {
        self.display_length = length;
    }
    pub fn length(&mut self) -> u32 {
        if let Some(length) = self.display_length {
            return length;
        }
        if self.length == u32::MAX {
            let mut bytes = self.base.text().as_bytes();
            let mut n = 0;
            while !bytes.is_empty() && bytes[0] != 0 {
                Utf::next_utf8(&mut bytes);
                n += 1;
            }
            self.length = n;
        }
        self.length
    }
    pub fn offset(&mut self) -> u32 {
        if self.base.handle().is_none() {
            return 0;
        }
        let runs = self
            .text_component()
            .and_then(|text| text.with(|text| text.as_text().map(|text| text.runs().to_vec())))
            .flatten()
            .unwrap_or_default();
        self.offset_in_runs(&runs)
    }
    pub fn offset_with_borrowed_text(&mut self, text: &Text) -> u32 {
        if matches!((self.text_component(), text.base.handle()), (Some(run_text), Some(owner)) if run_text == owner)
        {
            // Text is already updating this modifier. Read that same owner's
            // run list directly, preserving the source's immediate length walk.
            self.offset_in_runs(text.runs())
        } else {
            // A range may reference a run belonging to a different Text owner.
            self.offset()
        }
    }
    fn offset_in_runs(&mut self, runs: &[TextValueRunHandle]) -> u32 {
        let Some(this) = self.base.handle() else {
            return 0;
        };
        let mut offset = 0;
        for run in runs {
            if matches!(run, TextValueRunHandle::Core(handle) if handle == &this) {
                break;
            }
            offset += run.with_mut(TextValueRun::length).unwrap_or(0);
        }
        offset
    }
    fn can_hit_test(&self) -> bool {
        self.is_hit_target
            && self.text_component().is_some()
            && !self.local_bounds.is_empty_or_nan()
    }
    pub fn reset_hit_test(&mut self) {
        self.glyph_hit_rects.clear();
        self.local_bounds = Aabb::for_expansion();
    }
    pub fn add_hit_rect(&mut self, rect: Aabb) {
        Aabb::expand_to_point(&mut self.local_bounds, rect.min());
        Aabb::expand_to_point(&mut self.local_bounds, rect.max());
        self.glyph_hit_rects.push(rect);
    }
    pub fn compute_hit_contours(&mut self) {
        let contour = self
            .rectangles
            .get_or_insert_with(|| Box::new(RectanglesToContour::default()));
        contour.reset();
        for rect in &self.glyph_hit_rects {
            contour.add_rect(*rect);
        }
        contour.compute_contours();
    }
    pub fn hit_test_aabb(&self, position: Vec2D) -> bool {
        if !self.can_hit_test() {
            return false;
        }
        self.text_component()
            .and_then(|text| {
                text.with(|text| {
                    let text = text.as_text()?;
                    if !text.overflow_visible() {
                        let mut inv = Mat2D::default();
                        if !text.world_transform().invert(&mut inv) {
                            return Some(false);
                        }
                        if !text.local_bounds().contains(inv * position) {
                            return Some(false);
                        }
                    }
                    let world = text.world_transform() * text.internal_transform();
                    let mut inv = Mat2D::default();
                    Some(world.invert(&mut inv) && self.local_bounds.contains(inv * position))
                })
            })
            .flatten()
            .unwrap_or(false)
    }
    pub fn hit_test_hi_fi(&self, position: Vec2D, radius: f32) -> bool {
        if !self.can_hit_test() {
            return false;
        }
        let area = Aabb::new(
            position.x - radius,
            position.y - radius,
            position.x + radius,
            position.y + radius,
        )
        .round();
        let Some(transform) = self
            .text_component()
            .and_then(|text| {
                text.with(|text| {
                    text.as_text()
                        .map(|text| text.world_transform() * text.internal_transform())
                })
            })
            .flatten()
        else {
            return false;
        };
        let mut tester = HitTestCommandPath::new(area);
        tester.set_xform(transform);
        for contour in self
            .rectangles
            .as_ref()
            .expect("computed hit contours")
            .contours()
        {
            let mut points = contour.iter();
            let first = points.next().expect("non-empty hit contour");
            tester.move_to(first.x, first.y);
            for point in points {
                tester.line_to(point.x, point.y);
            }
            tester.close();
        }
        tester.was_hit()
    }
    /// The run's own `pressable`, as its record or a batch's `Set` wrote it.
    pub fn pressable(&self) -> bool {
        self.pressable
    }
    pub fn set_pressable(&mut self, value: bool) {
        self.pressable = value;
    }
    /// `CoreRegistry::set_bool`'s write of the run's `pressable`, the route
    /// a batch's `Set` on a run that exists takes: whether `property_key` is
    /// `pressable` and `object` a run that took it. No change callback:
    /// the batch rebuilds, and bound machines derive their presses again.
    pub(crate) fn set_bool_property(
        object: &mut dyn std::any::Any,
        property_key: i32,
        value: bool,
        completion: &mut crate::mechanical_port::source::core::PropertySetterCompletion,
    ) -> bool {
        if property_key != i32::from(Self::PRESSABLE_PROPERTY_KEY) {
            return false;
        }
        let Some(run) = object.downcast_mut::<Self>() else {
            return false;
        };
        if run.pressable != value {
            run.pressable = value;
            completion.record(
                crate::mechanical_port::source::core::CoreObject::core(run),
                Self::PRESSABLE_PROPERTY_KEY,
            );
        }
        true
    }
    /// `CoreRegistry::get_bool`'s read of the run's `pressable`.
    pub(crate) fn bool_property(object: &dyn std::any::Any, property_key: i32) -> Option<bool> {
        if property_key != i32::from(Self::PRESSABLE_PROPERTY_KEY) {
            return None;
        }
        object.downcast_ref::<Self>().map(Self::pressable)
    }
    pub fn set_is_hit_target(&mut self, value: bool) {
        self.is_hit_target = value;
    }
    pub fn is_hit_target(&self) -> bool {
        self.is_hit_target
    }
    pub fn hit_test_point(&self, position: Vec2D, skip: bool, primary: bool) -> bool {
        self.hit_test_aabb(position)
            && if self.base.parent_handle().is_some() {
                crate::mechanical_port::source::component::Component::hit_test_point(
                    &self.base.base,
                    &position,
                    skip,
                    primary,
                )
            } else {
                self.text_component().is_some_and(|text| {
                    text.with_mut(|text| text.component_hit_test_point(&position, skip, false))
                        .flatten()
                        .unwrap_or(false)
                })
            }
            && self.hit_test_hi_fi(position, 2.0)
    }
}
