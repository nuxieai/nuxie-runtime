use crate::mechanical_port::source::layout::layout_style_applier::{
    YGAlign, YGDisplay, YGJustify, YGUnit, rive_align_self, rive_dimension, rive_hug_dimension,
};
use crate::mechanical_port::source::{
    advance_flags::AdvanceFlags,
    animation::keyframe_interpolator::KeyFrameInterpolator,
    component::ComponentDirt,
    core::{CoreHandle, CoreObject},
    core_context::{CoreContext, StatusCode},
    generated::layout::layout_participant_base::LayoutParticipantBase,
    intrinsically_sizeable::IntrinsicallySizeable,
    layout::{
        layout_data::LayoutData,
        layout_enums::{LayoutDirection, LayoutScaleType, LayoutStyleInterpolation},
        layout_measure_mode::LayoutMeasureMode,
        layout_node_provider::{LayoutNodeKey, LayoutNodeProvider, LayoutNodeProviderState},
        layout_style_applier::{LayoutStyleApplier, LayoutSyncContext},
    },
    layout_component::{Layout, LayoutAnimationData, LayoutComponent},
    math::{aabb::Aabb, vec2d::Vec2D},
};
use taffy::prelude::{Dimension, Style};

/// Check capability without invoking a measurer, especially scripted hosts.
/// CSS text keeps its intrinsic minimum regardless of its paint overflow.
pub(crate) fn host_supports_min_content_width(host: &CoreHandle, css: bool) -> bool {
    use crate::mechanical_port::source::{
        shapes::image::Image,
        text_engine::{TextOverflow, TextSizing},
    };
    host.with_mut(|object| {
        if css && object.as_text_mut().is_some() {
            return true;
        }
        object.as_intrinsically_sizeable_mut().is_none()
            || object.as_any().is::<Image>()
            || object
                .as_intrinsically_sizeable_mut()
                .and_then(|host| host.natural_size_for_layout())
                .is_some()
            || (object.as_transform_component().is_some()
                && object.as_layout_component().is_none()
                && object.as_text_mut().is_none()
                && object.as_text_input_mut().is_none()
                && object.as_scripted_layout().is_none()
                && object.as_nested_artboard().is_none())
            || object.as_text_mut().is_some_and(|text| {
                // Owned widths use content minima, including a whole NoWrap
                // line. Unowned authored boxes supply their declared width.
                (text.effective_sizing() == TextSizing::AutoWidth
                    || text.layout_owns_width()
                    || crate::source::intrinsically_sizeable::authored_text_box_width(text)
                        .is_some())
                    && !matches!(
                        text.overflow(),
                        TextOverflow::Hidden
                            | TextOverflow::Clipped
                            | TextOverflow::Ellipsis
                            | TextOverflow::Fit
                            | TextOverflow::FitFontSize
                    )
            })
    })
    .unwrap_or(false)
}

/// A host's natural size for its minimum: measured as a CSS box measures
/// it when `css`, else as a Rive box does (docs/CSS_LAYOUT.md, 5).
fn natural_for_minimum(host: &CoreHandle, css: bool) -> Option<Vec2D> {
    if css {
        crate::source::intrinsically_sizeable::natural_css_size_for_layout_host(host)
    } else {
        crate::source::intrinsically_sizeable::natural_size_for_layout_host(host)
    }
}

/// Image and CSS Video share the Image that holds their natural dimensions.
/// Video starts with its VideoAsset's declared size, then uses decoded frames.
pub(crate) fn picture_natural_size(host: &CoreHandle, css: bool) -> Option<Vec2D> {
    use crate::source::shapes::{image::Image, mesh_host::MeshHost};
    if !host.is_type_of(Image::TYPE_KEY) || (!css && host.core_type() != Some(Image::TYPE_KEY)) {
        return None;
    }
    let picture = MeshHost::from_handle(Some(host.clone()))?;
    picture.natural_size_for_layout()
}

/// Called after the unbounded measure populated Text's measured-shape cache.
/// `css`: the measuring box or participant is in CSS mode.
pub(crate) fn host_min_content_width(
    host: &CoreHandle,
    known_height: Option<f32>,
    cross_limits: (Option<f32>, Option<f32>),
    css: bool,
) -> Option<f32> {
    if let Some(size) = picture_natural_size(host, css) {
        return Some(picture_minimum(
            size.x,
            size.y,
            known_height,
            cross_limits,
            css,
        ));
    }
    let natural = natural_for_minimum(host, css);
    host.with_mut(|object| {
        if let Some(size) = natural {
            return Some(size.x);
        }
        if object.as_intrinsically_sizeable_mut().is_none() {
            return Some(0.0);
        }
        let text = object.as_text_mut()?;
        crate::source::intrinsically_sizeable::authored_text_box_width(text)
            .or_else(|| text.layout_min_content_width())
    })
    .flatten()
}

/// Adapt a host minimum to the same CSS resolver as direct and wrapped
/// participants. Transpose a vertical query at the caller, keeping ratio and
/// constraint handling in one place. Translated images keep their old path.
fn picture_minimum(
    main: f32,
    cross: f32,
    known_cross: Option<f32>,
    limits: (Option<f32>, Option<f32>),
    css: bool,
) -> f32 {
    if css {
        use taffy::{
            AvailableSpace, LengthPercentageAuto, Size,
            tree::{LayoutInput, RunMode, SizingMode},
        };
        let style = Style {
            min_size: Size {
                width: LengthPercentageAuto::auto(),
                height: limits
                    .0
                    .map_or(LengthPercentageAuto::auto(), LengthPercentageAuto::length),
            },
            max_size: Size {
                width: LengthPercentageAuto::auto(),
                height: limits
                    .1
                    .map_or(LengthPercentageAuto::auto(), LengthPercentageAuto::length),
            },
            ..Style::default()
        };
        let input = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            known_dimensions: Size {
                width: None,
                height: known_cross.filter(|value| value.is_finite() && *value >= 0.0),
            },
            available_space: Size {
                width: AvailableSpace::MinContent,
                height: AvailableSpace::MinContent,
            },
            ..LayoutInput::HIDDEN
        };
        return crate::css_layout::replaced::resolve_replaced_size(
            &style,
            input,
            Size {
                width: main,
                height: cross,
            },
        )
        .width;
    }
    translated_image_minimum(main, cross, known_cross, limits)
}

fn translated_image_minimum(
    main: f32,
    cross: f32,
    known_cross: Option<f32>,
    limits: (Option<f32>, Option<f32>),
) -> f32 {
    if cross <= 0.0 {
        return main;
    }
    let clamp = |value: f32| {
        let value = limits.1.map_or(value, |maximum| value.min(maximum));
        limits.0.map_or(value, |minimum| value.max(minimum))
    };
    let clamped_cross = clamp(cross);
    let content = if clamped_cross == cross {
        main
    } else {
        clamped_cross * main / cross
    };
    known_cross
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map_or(content, |value| content.min(clamp(value) * main / cross))
}

pub(crate) fn host_min_content_height(
    host: &CoreHandle,
    known_width: Option<f32>,
    cross_limits: (Option<f32>, Option<f32>),
    css: bool,
) -> Option<f32> {
    if let Some(size) = picture_natural_size(host, css) {
        return Some(picture_minimum(
            size.y,
            size.x,
            known_width,
            cross_limits,
            css,
        ));
    }
    let natural = natural_for_minimum(host, css);
    natural.map(|size| size.y)
}

struct ParticipantAnimation {
    animated_layout: Layout,
    a: LayoutAnimationData,
    b: LayoutAnimationData,
    is_smoothing: bool,
    interpolation: LayoutStyleInterpolation,
    interpolator: Option<CoreHandle>,
    interpolation_time: f32,
}

impl Default for ParticipantAnimation {
    fn default() -> Self {
        Self {
            animated_layout: Layout::default(),
            a: LayoutAnimationData::default(),
            b: LayoutAnimationData::default(),
            is_smoothing: false,
            interpolation: LayoutStyleInterpolation::Hold,
            interpolator: None,
            interpolation_time: 0.0,
        }
    }
}

impl std::ops::Deref for LayoutParticipant {
    type Target = LayoutParticipantBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for LayoutParticipant {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl LayoutParticipant {
    pub const TYPE_KEY: u16 = LayoutParticipantBase::TYPE_KEY;
}

pub struct LayoutParticipant {
    pub base: LayoutParticipantBase,
    provider: LayoutNodeProviderState,
    animation: Option<Box<ParticipantAnimation>>,
    host_bounds: Aabb,
    host_scale_x: f32,
    host_scale_y: f32,
    has_solved_layout: bool,
    host_bounds_valid: bool,
    layout_data: Option<Box<LayoutData>>,
}

impl Default for LayoutParticipant {
    fn default() -> Self {
        Self {
            base: LayoutParticipantBase::default(),
            provider: LayoutNodeProviderState::default(),
            animation: None,
            host_bounds: Aabb::default(),
            host_scale_x: 1.0,
            host_scale_y: 1.0,
            has_solved_layout: false,
            host_bounds_valid: false,
            layout_data: None,
        }
    }
}

impl Drop for LayoutParticipant {
    fn drop(&mut self) {
        self.animation = None;
        self.release_layout_data();
    }
}

impl LayoutParticipant {
    /// The approved layout backend owns native nodes; the Rive owner retains
    /// its style, dirt, and result exactly as its upstream LayoutData did.
    pub(crate) fn native_layout_data(&self) -> Option<&LayoutData> {
        self.layout_data.as_deref()
    }
    pub(crate) fn native_layout_data_mut(&mut self) -> Option<&mut LayoutData> {
        self.layout_data.as_deref_mut()
    }
    /// A participant is a child of its measured host, outside Node's ancestor
    /// walk. Queue its native measurement cache when the host dirties layout.
    /// This changes only Taffy cache state, without another source dirt callback.
    pub(crate) fn invalidate_host_measurements(children: &[CoreHandle]) {
        for child in children {
            if child.is_type_of(Self::TYPE_KEY) {
                child.with_downcast_mut::<Self, _>(|participant| {
                    if let Some(data) = participant.layout_data.as_deref_mut() {
                        data.mark_dirty();
                    }
                });
            }
        }
    }
    pub(crate) fn measurement_host_handle(&self) -> Option<CoreHandle> {
        self.owner_handle()
    }
    pub fn add_layout_style_applier(&mut self, applier: CoreHandle) {
        let Some(data) = self.layout_data.as_deref_mut() else {
            return;
        };
        data.add_applier(applier);
    }

    fn owner_handle(&self) -> Option<CoreHandle> {
        let parent = self.base.parent_handle()?;
        parent.is_type_of(crate::source::generated::transform_component_base::TransformComponentBase::TYPE_KEY)
            .then_some(parent)
    }

    fn with_host_mut<R>(&self, f: impl FnOnce(&mut dyn CoreObject) -> R) -> Option<R> {
        self.owner_handle()?.with_mut(f)
    }

    pub(crate) fn owning_layout_handle(&self) -> Option<CoreHandle> {
        // Source owningLayout walks every Component ancestor independently of
        // transformComponent's stricter host type check.
        Self::owning_layout_from(self.base.parent_handle())
    }
    pub(crate) fn owning_layout_from(mut current: Option<CoreHandle>) -> Option<CoreHandle> {
        while let Some(owner) = current {
            if owner
                .is_type_of(crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY)
            {
                return Some(owner);
            }
            current = owner
                .with(|owner| owner.component_parent_handle())
                .flatten();
        }
        None
    }

    fn with_owning_layout_mut<R>(&self, f: impl FnOnce(&mut LayoutComponent) -> R) -> Option<R> {
        self.owning_layout_handle()?
            .with_mut(|owner| owner.as_layout_component_mut().map(f))
            .flatten()
    }
    pub fn is_participating_in_layout(&self) -> bool {
        self.layout_data.is_some()
    }
    pub fn layout_constraint_handles(&self) -> Vec<CoreHandle> {
        self.provider.layout_constraints().to_vec()
    }
    pub fn apply_layout_constraints(owner: &CoreHandle) {
        let constraints = owner
            .with_downcast::<Self, _>(Self::layout_constraint_handles)
            .unwrap_or_default();
        for constraint in constraints {
            let constrain = constraint
                .with(|object| object.layout_constraint_child_handler())
                .flatten()
                .expect("registered LayoutConstraint exposes its child action");
            constrain(&constraint, owner.clone());
        }
    }
    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_clean(context);
        if code != StatusCode::Ok {
            return code;
        }
        self.resync();
        StatusCode::Ok
    }

    pub(crate) fn on_added_clean_occurrence(
        owner: &CoreHandle,
        context: &mut dyn CoreContext,
    ) -> StatusCode {
        let code = owner
            .with_downcast_mut::<Self, _>(|participant| participant.base.on_added_clean(context))
            .unwrap_or(StatusCode::MissingObject);
        if code != StatusCode::Ok {
            return code;
        }
        let host = owner
            .with_downcast_mut::<Self, _>(|participant| {
                let host = participant.owner_handle()?;
                if participant.layout_data.is_none() {
                    participant.layout_data = Some(Box::new(LayoutData::default()));
                    participant.add_layout_style_applier(owner.clone());
                }
                Some(host)
            })
            .expect("live LayoutParticipant");
        let Some(host) = host else {
            return StatusCode::Ok;
        };
        // A placement that cleaned before allocation could not add itself.
        // Replay the source's unique-applier registration before style sync.
        let placement = host
            .with(|host| {
                crate::source::layout::grid_item_placement::GridItemPlacement::from(
                    host.as_container_component(),
                )
            })
            .flatten();
        if let Some(placement) = placement {
            owner.with_downcast_mut::<Self, _>(|participant| {
                participant.add_layout_style_applier(placement)
            });
        }
        // So does the host's CSS record (docs/CSS_LAYOUT.md, 2.1).
        if let Some(record) = host
            .with(|host| {
                host.as_container_component()
                    .and_then(|host| crate::css_layout::record::find_in(host.children()))
            })
            .flatten()
        {
            owner.with_downcast_mut::<Self, _>(|participant| {
                participant.add_layout_style_applier(record)
            });
        }
        Self::sync_style_changes_occurrence(owner, None);
        if let Some(layout) = owner
            .with_downcast::<Self, _>(Self::owning_layout_handle)
            .flatten()
        {
            LayoutComponent::sync_layout_children_occurrence(&layout);
        }
        crate::source::component::ComponentOccurrenceHandle::Authored(host)
            .add_dirt(ComponentDirt::WORLD_TRANSFORM, true);
        Self::mark_layout_node_dirty_occurrence(owner, true);
        StatusCode::Ok
    }

    fn release_layout_data(&mut self) {
        self.layout_data.take();
    }

    pub fn apply_base_style(&self, style: &mut Style, context: &LayoutSyncContext) {
        self.base.apply_sizing_base_style(style, context);
        let width_scale = LayoutScaleType::from(self.base.layout_width_scale_type());
        let height_scale = LayoutScaleType::from(self.base.layout_height_scale_type());
        let width_fill = width_scale == LayoutScaleType::Fill;
        let height_fill = height_scale == LayoutScaleType::Fill;
        let hug = rive_hug_dimension(self.base.hug_unbounded());
        style.size.width = match width_scale {
            LayoutScaleType::Fixed => rive_dimension(
                self.base.width().max(0.0),
                YGUnit::from(self.base.width_units_value()),
            ),
            LayoutScaleType::Hug => hug,
            _ => Dimension::auto(),
        };
        style.size.height = match height_scale {
            LayoutScaleType::Fixed => rive_dimension(
                self.base.height().max(0.0),
                YGUnit::from(self.base.height_units_value()),
            ),
            LayoutScaleType::Hug => hug,
            _ => Dimension::auto(),
        };
        if context.parent_is_grid {
            style.flex_grow = 0.0;
            style.flex_shrink = 0.0;
            style.align_self = rive_align_self(if height_fill {
                YGAlign::Stretch
            } else {
                YGAlign::Auto
            });
        } else {
            let main_fill = if context.parent_is_row {
                width_fill
            } else {
                height_fill
            };
            let fraction = if context.parent_is_row {
                self.base.fractional_width()
            } else {
                self.base.fractional_height()
            };
            let grow = if main_fill && !fraction.is_nan() {
                fraction
            } else {
                0.0
            };
            // Fill is CSS `flex: <fraction> 1 0%` (docs/CSS_LAYOUT.md, 2.2).
            style.flex_grow = grow;
            style.flex_shrink = 1.0;
            style.flex_basis = if main_fill {
                Dimension::percent(0.0)
            } else {
                Dimension::auto()
            };
            let cross_fill = if context.parent_is_row {
                height_fill
            } else {
                width_fill
            };
            style.align_self = rive_align_self(if cross_fill {
                YGAlign::Stretch
            } else {
                YGAlign::Auto
            });
        }
    }

    pub fn resync(&mut self) {
        let Some(host) = self.owner_handle() else {
            return;
        };
        if self.layout_data.is_none() {
            self.layout_data = Some(Box::new(LayoutData::default()));
            if let Some(this) = self.base.handle() {
                self.add_layout_style_applier(this);
            }
        }
        // A sibling placement may have cleaned before this participant had
        // layout data. Re-register it now; appliers are unique.
        if let Some(placement) = host
            .with(|host| {
                crate::source::layout::grid_item_placement::GridItemPlacement::from(
                    host.as_container_component(),
                )
            })
            .flatten()
        {
            self.add_layout_style_applier(placement);
        }
        if let Some(record) = host
            .with(|host| {
                host.as_container_component()
                    .and_then(|host| crate::css_layout::record::find_in(host.children()))
            })
            .flatten()
        {
            self.add_layout_style_applier(record);
        }
        self.sync_style_changes();
        if let Some(layout) = self.owning_layout_handle() {
            LayoutComponent::sync_layout_children_with_participant_occurrence(&layout, Some(self));
        }
        host.with_mut(|host| {
            if let Some(host) = host.as_transform_component_mut() {
                host.add_dirt(ComponentDirt::WORLD_TRANSFORM, true);
            }
        });
        self.mark_layout_node_dirty(true);
    }
    pub(crate) fn layout_node_key(&self, _index: usize) -> Option<LayoutNodeKey> {
        self.layout_data.as_ref().map(|_| {
            self.provider
                .node_key(self.base.handle().expect("installed LayoutParticipant"), 0)
        })
    }
    fn solved_layout(&self) -> Layout {
        self.layout_data
            .as_deref()
            .map(|data| {
                let layout = data.solved_layout;
                Layout::new(
                    Self::defined_or_zero(layout.left()),
                    Self::defined_or_zero(layout.top()),
                    Self::defined_or_zero(layout.width()),
                    Self::defined_or_zero(layout.height()),
                )
            })
            .unwrap_or_default()
    }
    fn defined_or_zero(value: f32) -> f32 {
        if value.is_nan() { 0.0 } else { value }
    }
    pub fn resolved_left(&self) -> f32 {
        self.animation
            .as_ref()
            .map_or_else(|| self.solved_layout().left(), |a| a.animated_layout.left())
    }
    pub fn resolved_top(&self) -> f32 {
        self.animation
            .as_ref()
            .map_or_else(|| self.solved_layout().top(), |a| a.animated_layout.top())
    }
    pub fn resolved_width(&self) -> f32 {
        self.animation.as_ref().map_or_else(
            || self.solved_layout().width(),
            |a| a.animated_layout.width(),
        )
    }
    pub fn resolved_height(&self) -> f32 {
        self.animation.as_ref().map_or_else(
            || self.solved_layout().height(),
            |a| a.animated_layout.height(),
        )
    }

    /// Pictures fit inside their content box. Other hosts keep the border
    /// box. Keep the solved insets when the outer size is interpolating.
    pub(crate) fn resolved_host_layout(&self) -> Layout {
        let resolved = Layout::new(
            self.resolved_left(),
            self.resolved_top(),
            self.resolved_width(),
            self.resolved_height(),
        );
        let Some(content) = self
            .layout_data
            .as_deref()
            .and_then(|data| data.solved_content_layout)
        else {
            return resolved;
        };
        let outer = self.solved_layout();
        Layout::new(
            resolved.left() + content.left(),
            resolved.top() + content.top(),
            (resolved.width() - (outer.width() - content.width())).max(0.0),
            (resolved.height() - (outer.height() - content.height())).max(0.0),
        )
    }

    fn apply_resolved_layout_size(&mut self) {
        let direction = self
            .owning_layout_handle()
            .and_then(|layout| {
                layout.with(|layout| {
                    layout
                        .as_layout_component()
                        .map(LayoutComponent::actual_direction)
                })
            })
            .flatten()
            .unwrap_or(LayoutDirection::Inherit);
        let resolved = self.resolved_host_layout();
        let width_scale = LayoutScaleType::from(self.base.layout_width_scale_type());
        let height_scale = LayoutScaleType::from(self.base.layout_height_scale_type());
        let css = self.css_record().is_some();
        let Some(host) = self.owner_handle() else {
            return;
        };
        host.with_mut(|host| {
            if let Some(text) = host.as_text_mut() {
                text.set_owned_by_css_layout(css);
            }
            if let Some(sizeable) = host.as_intrinsically_sizeable_mut() {
                sizeable.control_size_from_participant(
                    Vec2D::new(resolved.width(), resolved.height()),
                    width_scale,
                    height_scale,
                    direction,
                    self,
                );
            }
        });
    }

    fn apply_resolved_layout_size_occurrence(owner: &CoreHandle) {
        let (host, layout, resolved, width_scale, height_scale, css) = owner
            .with_downcast::<Self, _>(|participant| {
                (
                    participant.owner_handle(),
                    participant.owning_layout_handle(),
                    participant.resolved_host_layout(),
                    LayoutScaleType::from(participant.layout_width_scale_type()),
                    LayoutScaleType::from(participant.layout_height_scale_type()),
                    participant.css_record().is_some(),
                )
            })
            .expect("live LayoutParticipant");
        let Some(host) = host else { return };
        let direction = layout
            .and_then(|layout| {
                layout.with(|layout| layout.as_layout_component().unwrap().actual_direction())
            })
            .unwrap_or(LayoutDirection::Inherit);
        host.with_mut(|object| {
            if let Some(text) = object.as_text_mut() {
                text.set_owned_by_css_layout(css);
            }
        });
        // Shape::controlSize reads and updates this participant's real bounds
        // and scale. End its arena borrow before the virtual host callback.
        crate::mechanical_port::source::intrinsically_sizeable::control_size_handle(
            &host,
            Vec2D::new(resolved.width(), resolved.height()),
            width_scale,
            height_scale,
            direction,
        );
    }

    fn dirty_host_transform_occurrence(owner: &CoreHandle) {
        if let Some(host) = owner.with_downcast::<Self, _>(Self::owner_handle).flatten() {
            crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(host)
                .add_dirt(ComponentDirt::WORLD_TRANSFORM, true);
        }
    }

    pub fn num_layout_nodes(&self) -> usize {
        usize::from(self.layout_data.is_some())
    }
    pub fn layout_bounds(&self) -> Aabb {
        let resolved = self
            .animation
            .as_ref()
            .map_or_else(|| self.solved_layout(), |a| a.animated_layout);
        Aabb::from_ltwh(
            resolved.left(),
            resolved.top(),
            resolved.width(),
            resolved.height(),
        )
    }
    pub fn layout_bounds_for_node(&self, _index: i32) -> Aabb {
        self.layout_bounds()
    }

    pub fn sync_style_changes(&mut self) -> bool {
        self.sync_style_changes_with_parent_style(None)
    }
    pub(crate) fn sync_style_changes_with_parent_style(
        &mut self,
        active_parent_style: Option<&crate::mechanical_port::source::layout::layout_style_applier::LayoutParentStyleSnapshot>,
    ) -> bool {
        if !self.sync_style_state(active_parent_style) {
            return false;
        }
        if let Some((owner, collapsed)) = self.host_collapse_request() {
            owner.with_mut(|host| host.component_collapse(collapsed));
        }
        true
    }

    pub(crate) fn sync_style_changes_occurrence(
        owner: &CoreHandle,
        active_parent_style: Option<&crate::mechanical_port::source::layout::layout_style_applier::LayoutParentStyleSnapshot>,
    ) -> bool {
        let changed = owner
            .with_downcast_mut::<Self, _>(|participant| {
                participant.sync_style_state(active_parent_style)
            })
            .expect("live LayoutParticipant");
        if !changed {
            return false;
        }
        let request = owner
            .with_downcast::<Self, _>(Self::host_collapse_request)
            .flatten();
        if let Some((host, collapsed)) = request {
            crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(host)
                .collapse(collapsed);
        }
        true
    }

    fn sync_style_state(
        &mut self,
        active_parent_style: Option<&crate::mechanical_port::source::layout::layout_style_applier::LayoutParentStyleSnapshot>,
    ) -> bool {
        if self.layout_data.is_none() {
            return false;
        }
        let width_scale = LayoutScaleType::from(self.base.layout_width_scale_type());
        let layout = self.owning_layout_handle();
        let (parent_is_row, parent_is_grid, parent_is_stack, justify, direction_ltr) = active_parent_style.filter(|snapshot| layout.as_ref() == Some(&snapshot.owner)).map(|snapshot| (snapshot.is_row, snapshot.is_grid, snapshot.is_stack, snapshot.justify_items as u8, snapshot.is_ltr)).or_else(|| layout
            .as_ref()
            .and_then(|layout| {
                layout.with(|layout| {
                    let layout = layout.as_layout_component()?;
                    if let Some((grid, stack, justify)) = layout.css_child_context() {
                        return Some((
                            layout.main_axis_is_row(),
                            grid,
                            stack,
                            justify,
                            layout.actual_direction() != LayoutDirection::Rtl,
                        ));
                    }
                    let style = layout.style_handle();
                    Some((
                        layout.main_axis_is_row(),
                        style
                            .as_ref()
                            .and_then(|style| {
                                style.with_downcast::<
                                    crate::mechanical_port::source::layout::layout_component_style::LayoutComponentStyle,
                                    _,
                                >(|style| style.is_grid())
                            })
                            .unwrap_or(false),
                        style
                            .as_ref()
                            .and_then(|style| {
                                style.with_downcast::<
                                    crate::mechanical_port::source::layout::layout_component_style::LayoutComponentStyle,
                                    _,
                                >(|style| style.is_stack())
                            })
                            .unwrap_or(false),
                        style
                            .as_ref()
                            .and_then(|style| {
                                style.with_downcast::<
                                    crate::mechanical_port::source::layout::layout_component_style::LayoutComponentStyle,
                                    _,
                                >(|style| style.base.justify_items_value())
                            })
                            .unwrap_or(YGJustify::Stretch as u8),
                        layout.actual_direction() != LayoutDirection::Rtl,
                    ))
                })
            })
            .flatten())
            .unwrap_or((true, false, false, YGJustify::Stretch as u8, true));
        let context = LayoutSyncContext {
            parent_is_grid,
            parent_is_stack,
            container_justify_items: u32::from(justify),
            inline_hugs: width_scale == LayoutScaleType::Hug,
            width_fills: width_scale == LayoutScaleType::Fill,
            parent_is_row,
            is_ltr: direction_ltr,
            has_layout_parent: layout.is_some(),
            css_role: crate::css_layout::CssRole::Participant,
            css: self.css_record().is_some(),
        };
        let Some(data) = self.layout_data.as_deref_mut() else {
            return false;
        };
        let mut style = data.take_style();
        let appliers = data.appliers.as_deref().cloned().unwrap_or_default();
        let this = self.base.handle();
        for pass in 0..5 {
            for applier in &appliers {
                let mut apply = |applier: &dyn LayoutStyleApplier| match pass {
                    0 => applier.apply_base_style(&mut style, &context),
                    1 => applier.apply_container_style(&mut style, &context),
                    2 => applier.apply_item_style(&mut style, &context),
                    3 => applier.apply_placement_style(&mut style, &context),
                    _ => applier.apply_css_style(&mut style, &context),
                };
                if this.as_ref() == Some(applier) {
                    apply(self);
                } else {
                    applier.with(|object| {
                        if let Some(applier) = object.as_layout_style_applier() {
                            apply(applier);
                        }
                    });
                }
            }
        }
        self.layout_data.as_deref_mut().unwrap().set_style(style);
        true
    }

    /// Whether this participant's display is none: its host's CSS record
    /// decides in CSS mode (docs/CSS_LAYOUT.md, 2.1), its own style otherwise.
    /// The host's `LayoutCssStyle`, when the participant is in CSS mode.
    pub(crate) fn css_record(&self) -> Option<CoreHandle> {
        self.layout_data
            .as_deref()
            .and_then(|data| data.appliers.as_deref())
            .and_then(|appliers| {
                appliers
                    .iter()
                    .find(|applier| applier.is_type_of(crate::css_layout::keys::LAYOUT_CSS_STYLE))
                    .cloned()
            })
    }
    fn display_none(&self) -> bool {
        self.css_record()
            .and_then(|record| {
                crate::css_layout::record::with_values(&record, |css| css.display_none())
            })
            .unwrap_or_else(|| YGDisplay::from(self.base.display_value()) == YGDisplay::None)
    }
    /// Our layer (UNIV-7604): the collapse `owner`, a participant, asks of its
    /// host, as its style sync asks it (only once it has layout data).
    pub(crate) fn host_collapse_occurrence(owner: &CoreHandle) -> Option<(CoreHandle, bool)> {
        owner
            .with_downcast::<Self, _>(|participant| {
                participant
                    .layout_data
                    .is_some()
                    .then(|| participant.host_collapse_request())
                    .flatten()
            })
            .flatten()
    }

    /// The collapse the host takes: what its parent passes its children,
    /// with an inactive solo member and this participant's own display on
    /// top. A layout box's collapse includes its own `display: none`
    /// (`LayoutComponent::is_collapsed`, which upstream's virtual
    /// `isCollapsed` reaches in `src/layout/layout_participant.cpp`), so a
    /// host under a hidden box stays hidden. The root of a sleeping row
    /// stays awake and passes its children the row's sleep
    /// (`live_move::apply_row_collapse`), so a host directly under it reads
    /// that sleep, at load, in a style sync and in a rebuild alike.
    fn host_collapse_request(&self) -> Option<(CoreHandle, bool)> {
        let owner = self.owner_handle();
        let mut parent_hides_host = owner
            .as_ref()
            .and_then(|owner| owner.with(|owner| owner.component_parent_handle()))
            .flatten()
            .and_then(|parent| {
                parent.with(|parent| {
                    let row_sleeps = parent
                        .as_artboard()
                        .and_then(crate::live_move::sleeping_row_of)
                        .is_some_and(|(_, hidden)| hidden);
                    let collapsed = match parent.as_layout_component() {
                        Some(layout) => Some(layout.is_collapsed()),
                        None => parent.as_component().map(|p| p.is_collapsed()),
                    };
                    collapsed.map(|collapsed| collapsed || row_sleeps)
                })
            })
            .flatten()
            .unwrap_or(false);
        if let Some(owner) = owner {
            let parent = owner
                .with(|owner| owner.component_parent_handle())
                .flatten();
            if let Some(parent) = parent {
                let solo_active = parent
                    .with_downcast::<crate::mechanical_port::source::solo::Solo, _>(|solo| {
                        solo.base.active_component_id()
                    });
                if let Some(active_id) = solo_active {
                    let owner_id = parent
                        .with(|parent| parent.component_artboard_handle())
                        .flatten()
                        .and_then(|artboard| artboard.with_downcast::<crate::mechanical_port::source::artboard::Artboard, _>(|artboard| artboard.id_of(&owner)));
                    parent_hides_host |= owner_id != Some(active_id);
                }
            }
            return Some((owner, parent_hides_host || self.display_none()));
        }
        None
    }

    pub fn update_layout_bounds(&mut self, animate: bool) {
        if self.update_layout_bounds_state(animate) {
            self.apply_resolved_layout_size();
            self.with_host_mut(|host| {
                host.component_add_dirt(ComponentDirt::WORLD_TRANSFORM, true);
            });
        }
    }

    pub(crate) fn update_layout_bounds_occurrence(owner: &CoreHandle, animate: bool) {
        let changed = owner
            .with_downcast_mut::<Self, _>(|participant| {
                participant.update_layout_bounds_state(animate)
            })
            .expect("live LayoutParticipant");
        if changed {
            Self::apply_resolved_layout_size_occurrence(owner);
            Self::dirty_host_transform_occurrence(owner);
        }
    }

    fn update_layout_bounds_state(&mut self, animate: bool) -> bool {
        {
            let Some(data) = self.layout_data.as_deref_mut() else {
                return false;
            };
            if !data.has_new_layout {
                return false;
            }
            data.has_new_layout = false;
            // A layout hold (css_layout/flight_hold.rs) snaps the box: while
            // held and in the update the hold ends in, it does not interpolate.
            let held_snap = animate && !data.bounds_animate(animate);
            let animate = animate && !held_snap;
            let new_layout = self.solved_layout();
            if self.animation.is_some() && animate && self.has_solved_layout {
                let animation = self.animation.as_mut().unwrap();
                let data = if animation.is_smoothing {
                    &mut animation.b
                } else {
                    &mut animation.a
                };
                if new_layout != data.to {
                    if data.elapsed_seconds != 0.0 {
                        if animation.is_smoothing {
                            animation.a.copy_from(&animation.b);
                        }
                        animation.is_smoothing = true;
                    } else {
                        animation.is_smoothing = false;
                    }
                    let data = if animation.is_smoothing {
                        &mut animation.b
                    } else {
                        &mut animation.a
                    };
                    data.from = animation.animated_layout;
                    data.to = new_layout;
                    data.elapsed_seconds = 0.0;
                }
            } else if let Some(animation) = &mut self.animation {
                animation.animated_layout = new_layout;
                animation.a.to = new_layout;
                if held_snap {
                    // Nothing the hold snapped past may resume: the box rests
                    // at its new layout.
                    let rest = LayoutAnimationData {
                        elapsed_seconds: 0.0,
                        from: new_layout,
                        to: new_layout,
                    };
                    animation.a = rest;
                    animation.b = rest;
                    animation.is_smoothing = false;
                }
            }
            self.has_solved_layout = true;
            true
        }
    }

    pub fn mark_layout_node_dirty(&mut self, force: bool) {
        {
            if let Some(data) = self.layout_data.as_deref_mut() {
                data.mark_dirty();
            }
            if let Some(layout) = self.owning_layout_handle() {
                LayoutComponent::mark_layout_node_dirty_occurrence(&layout, force);
            }
        }
    }
    pub(crate) fn mark_layout_node_dirty_occurrence(owner: &CoreHandle, force: bool) {
        let layout = owner
            .with_downcast_mut::<Self, _>(|participant| {
                if let Some(data) = participant.layout_data.as_deref_mut() {
                    data.mark_dirty();
                }
                participant.owning_layout_handle()
            })
            .flatten();
        // The parent can synchronously invoke the tools layout callback. Its
        // reads and mutations of this participant occur after the local write.
        if let Some(layout) = layout {
            LayoutComponent::mark_layout_node_dirty_occurrence(&layout, force);
        }
    }
    pub(crate) fn mark_layout_node_dirty_from_host(&mut self, host: &dyn CoreObject, force: bool) {
        if let Some(data) = self.layout_data.as_deref_mut() {
            data.mark_dirty();
        }
        // The source's owningLayout walk starts at this same active host.
        // Read its parent directly rather than borrowing its arena slot again.
        let start = if host.as_layout_component().is_some() {
            host.core().handle()
        } else {
            host.component_parent_handle()
        };
        if let Some(layout) = Self::owning_layout_from(start) {
            LayoutComponent::mark_layout_node_dirty_occurrence(&layout, force);
        }
    }
    fn on_sizing_changed(&mut self) {
        {
            self.sync_style_changes();
            self.mark_layout_node_dirty(false);
        }
    }
    pub fn layout_width_scale_type_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn layout_height_scale_type_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn hug_unbounded_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn width_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn height_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn fractional_width_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn fractional_height_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn min_width_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn max_width_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn min_height_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn max_height_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn min_width_units_value_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn max_width_units_value_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn min_height_units_value_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn max_height_units_value_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn width_units_value_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn height_units_value_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn justify_self_value_changed(&mut self) {
        self.on_sizing_changed();
    }
    pub fn display_value_changed(&mut self) {
        self.on_sizing_changed();
    }

    fn current_animation_data(&mut self) -> &mut LayoutAnimationData {
        let animation = self.animation.as_mut().unwrap();
        if animation.is_smoothing {
            &mut animation.b
        } else {
            &mut animation.a
        }
    }
    pub fn animates(&self) -> bool {
        self.animation.is_some()
    }
    pub fn interpolation(&self) -> LayoutStyleInterpolation {
        self.animation
            .as_ref()
            .map_or(LayoutStyleInterpolation::Hold, |value| value.interpolation)
    }
    pub fn interpolation_time(&self) -> f32 {
        self.animation
            .as_ref()
            .map_or(0.0, |value| value.interpolation_time)
    }
    pub fn interpolator(&self) -> Option<CoreHandle> {
        self.animation
            .as_ref()
            .and_then(|value| value.interpolator.clone())
    }

    pub fn quiet_state(&self) -> crate::source::advancing_component::QuietState {
        use crate::source::advancing_component::QuietState;
        let Some(animation) = &self.animation else {
            return QuietState::Quiet;
        };
        let data = if animation.is_smoothing {
            &animation.b
        } else {
            &animation.a
        };
        if data.to == animation.animated_layout {
            QuietState::Quiet
        } else {
            QuietState::Busy
        }
    }

    pub fn advance_component(&mut self, elapsed_seconds: f32, flags: AdvanceFlags) -> bool {
        if self.animation.is_none() || !flags.contains(AdvanceFlags::NEW_FRAME) {
            return false;
        }
        self.apply_interpolation(
            elapsed_seconds,
            flags.contains(AdvanceFlags::ANIMATE) || flags.contains(AdvanceFlags::ADVANCE_NESTED),
        )
    }

    pub(crate) fn advance_component_occurrence(
        owner: &CoreHandle,
        elapsed_seconds: f32,
        flags: AdvanceFlags,
    ) -> bool {
        if !flags.contains(AdvanceFlags::NEW_FRAME) {
            return false;
        }
        // Our layer (UNIV-7710): a participant in a leaving box, across
        // mounts, is held where it is drawn; its interpolation never
        // advances again.
        let busy = owner
            .with_downcast::<Self, _>(|participant| {
                participant.quiet_state() == crate::source::advancing_component::QuietState::Busy
            })
            .unwrap_or(false);
        if busy && LayoutComponent::is_within_leaving_or_sleeping(owner) {
            return false;
        }
        let (changed, increment_elapsed, needs_advance) = owner
            .with_downcast_mut::<Self, _>(|participant| {
                participant.apply_interpolation_state(
                    elapsed_seconds,
                    flags.contains(AdvanceFlags::ANIMATE)
                        || flags.contains(AdvanceFlags::ADVANCE_NESTED),
                )
            })
            .expect("live LayoutParticipant");
        if changed {
            Self::apply_resolved_layout_size_occurrence(owner);
            Self::dirty_host_transform_occurrence(owner);
        }
        if increment_elapsed {
            owner.with_downcast_mut::<Self, _>(|participant| {
                participant.current_animation_data().elapsed_seconds += elapsed_seconds
            });
        }
        needs_advance
    }

    /// What a host's reset does to this participant (the page player's
    /// `SceneWriter::reset`), as to a layout
    /// (`LayoutComponent::reset_in_place_occurrence`): the participant is
    /// returned in place, and an interpolation in flight ends where it was
    /// going. Whether one was in flight. One in a leaving box is held, as a
    /// layout is (UNIV-7710).
    pub(crate) fn reset_in_place_occurrence(owner: &CoreHandle) -> bool {
        if LayoutComponent::is_within_leaving(owner) {
            return false;
        }
        let ended = owner
            .with_downcast_mut::<Self, _>(Self::reset_in_place)
            .unwrap_or(false);
        if ended {
            Self::apply_resolved_layout_size_occurrence(owner);
            Self::dirty_host_transform_occurrence(owner);
        }
        ended
    }

    /// `reset_in_place_occurrence` on this participant alone. Every field is
    /// named below with what the reset does to it, so a field added later
    /// fails to compile until that is decided.
    fn reset_in_place(&mut self) -> bool {
        let ended = self.animation.as_deref_mut().is_some_and(|animation| {
            let target = if animation.is_smoothing {
                animation.b.to
            } else {
                animation.a.to
            };
            let in_flight = animation.is_smoothing || animation.animated_layout != target;
            if in_flight {
                let rest = LayoutAnimationData {
                    elapsed_seconds: 0.0,
                    from: target,
                    to: target,
                };
                animation.animated_layout = target;
                animation.a = rest;
                animation.b = rest;
                animation.is_smoothing = false;
            }
            in_flight
        });
        let Self {
            // Ended above. Its interpolation settings stay: its layout's
            // style cascades them.
            animation: _,
            // What the file gives it and what its layout's solve derives.
            base: _,
            provider: _,
            layout_data: _,
            has_solved_layout: _,
            // Set by its host.
            host_bounds: _,
            host_bounds_valid: _,
            host_scale_x: _,
            host_scale_y: _,
        } = self;
        ended
    }

    pub fn cascade_layout_style(
        &mut self,
        inherited: LayoutStyleInterpolation,
        interpolator: Option<CoreHandle>,
        time: f32,
        _direction: LayoutDirection,
    ) -> bool {
        let will_animate = inherited != LayoutStyleInterpolation::Hold && time > 0.0;
        if will_animate {
            if self.animation.is_none() {
                let current = self.solved_layout();
                let mut animation = ParticipantAnimation::default();
                animation.animated_layout = current;
                animation.a.from = current;
                animation.a.to = current;
                self.animation = Some(Box::new(animation));
            }
            let animation = self.animation.as_mut().unwrap();
            animation.interpolation = inherited;
            animation.interpolator = interpolator;
            animation.interpolation_time = time;
        } else if self.animation.is_some() {
            self.animation = None;
        }
        will_animate
    }

    fn apply_interpolation(&mut self, elapsed_seconds: f32, animate: bool) -> bool {
        let (changed, increment_elapsed, needs_advance) =
            self.apply_interpolation_state(elapsed_seconds, animate);
        if changed {
            self.apply_resolved_layout_size();
            self.with_host_mut(|host| {
                host.component_add_dirt(ComponentDirt::WORLD_TRANSFORM, true);
            });
        }
        if increment_elapsed {
            self.current_animation_data().elapsed_seconds += elapsed_seconds;
        }
        needs_advance
    }

    fn apply_interpolation_state(
        &mut self,
        elapsed_seconds: f32,
        animate: bool,
    ) -> (bool, bool, bool) {
        let Some(animation) = &self.animation else {
            return (false, false, false);
        };
        let target = if animation.is_smoothing {
            animation.b.to
        } else {
            animation.a.to
        };
        if !animate || target == animation.animated_layout {
            return (false, false, false);
        }
        if self.animation.as_ref().unwrap().is_smoothing {
            let animation = self.animation.as_mut().unwrap();
            let mut fraction = (if animation.interpolation_time > 0.0 {
                animation.a.elapsed_seconds / animation.interpolation_time
            } else {
                1.0
            })
            .min(1.0);
            if animation.interpolation != LayoutStyleInterpolation::Linear {
                if let Some(interpolator) = animation.interpolator.as_ref() {
                    fraction = crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(
                        interpolator,
                        fraction,
                    )
                    .unwrap_or(fraction);
                }
            }
            animation.b.from = animation.a.interpolate(fraction);
            if fraction == 1.0 {
                animation.a.copy_from(&animation.b);
                animation.is_smoothing = false;
            } else {
                animation.a.elapsed_seconds += elapsed_seconds;
            }
        }
        let time = self.interpolation_time();
        if self.current_animation_data().elapsed_seconds >= time {
            let target = self.current_animation_data().to;
            let animation = self.animation.as_mut().unwrap();
            animation.animated_layout = target;
            if animation.is_smoothing {
                animation.is_smoothing = false;
                animation.a.copy_from(&animation.b);
                animation.a.elapsed_seconds = 0.0;
                animation.b.elapsed_seconds = 0.0;
            } else {
                animation.a.elapsed_seconds = 0.0;
            }
            return (true, false, false);
        }
        let elapsed = self.current_animation_data().elapsed_seconds;
        let mut fraction = (if time > 0.0 { elapsed / time } else { 1.0 }).min(1.0);
        if self.interpolation() != LayoutStyleInterpolation::Linear {
            if let Some(interpolator) = self.interpolator() {
                fraction = crate::mechanical_port::source::animation::keyframe_interpolator::transform_occurrence(&interpolator, fraction)
                    .unwrap_or(fraction);
            }
        }
        let current = self.current_animation_data().interpolate(fraction);
        let changed = self.animation.as_ref().unwrap().animated_layout != current;
        if changed {
            self.animation.as_mut().unwrap().animated_layout = current;
        }
        (changed, true, fraction != 1.0)
    }

    pub fn host_scale_x(&self) -> f32 {
        self.host_scale_x
    }
    pub fn host_scale_y(&self) -> f32 {
        self.host_scale_y
    }
    pub fn set_host_scale(&mut self, x: f32, y: f32) {
        self.host_scale_x = x;
        self.host_scale_y = y;
    }
    pub fn host_bounds_valid(&self) -> bool {
        self.host_bounds_valid
    }
    pub fn host_bounds(&self) -> &Aabb {
        &self.host_bounds
    }
    pub fn set_host_bounds(&mut self, bounds: Aabb, cache: bool) {
        self.host_bounds = bounds;
        self.host_bounds_valid = cache;
    }
    pub fn invalidate_host_bounds(&mut self) {
        self.host_bounds_valid = false;
    }
}

impl LayoutStyleApplier for LayoutParticipant {
    fn apply_base_style(&self, style: &mut Style, context: &LayoutSyncContext) {
        LayoutParticipant::apply_base_style(self, style, context);
    }
    fn apply_item_style(&self, style: &mut Style, context: &LayoutSyncContext) {
        self.base.apply_sizing_item_style(style, context);
    }
}

impl LayoutNodeProvider for LayoutParticipant {
    fn provider_state(&mut self) -> &mut LayoutNodeProviderState {
        &mut self.provider
    }
    fn provider_handle(&self) -> Option<CoreHandle> {
        self.base.base.base.base.base.base.handle()
    }
    fn owner_handle(&self) -> Option<CoreHandle> {
        LayoutParticipant::owner_handle(self)
    }
    fn layout_bounds(&self) -> Aabb {
        LayoutParticipant::layout_bounds(self)
    }
    fn layout_bounds_for_node(&self, index: usize) -> Aabb {
        LayoutParticipant::layout_bounds_for_node(self, index as i32)
    }
    fn sync_style_changes(&mut self) -> bool {
        LayoutParticipant::sync_style_changes(self)
    }
    fn update_layout_bounds(&mut self, animate: bool) {
        LayoutParticipant::update_layout_bounds(self, animate);
    }
    fn mark_layout_node_dirty(&mut self, force: bool) {
        LayoutParticipant::mark_layout_node_dirty(self, force);
    }
    fn add_layout_style_applier(&mut self, applier: CoreHandle) {
        LayoutParticipant::add_layout_style_applier(self, applier);
    }
    fn num_layout_nodes(&self) -> usize {
        LayoutParticipant::num_layout_nodes(self)
    }
    fn cascade_layout_style(
        &mut self,
        interpolation: LayoutStyleInterpolation,
        interpolator: Option<CoreHandle>,
        time: f32,
        direction: LayoutDirection,
    ) -> bool {
        LayoutParticipant::cascade_layout_style(self, interpolation, interpolator, time, direction)
    }
}

#[cfg(test)]
#[path = "layout_participant_contract_tests.rs"]
mod layout_participant_contract_tests;
