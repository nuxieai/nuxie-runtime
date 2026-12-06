use crate::mechanical_port::source::{
    core::CoreHandle,
    layout::{
        layout_style_applier::{LayoutSyncContext, rive_default_style},
        layout_tree::LayoutNodeLink,
    },
    layout_component::Layout,
};
use taffy::prelude::Style;

/// Built-in pressed-look ease duration in seconds (120 ms down, 120 ms back).
pub(crate) const PRESS_LOOK_DURATION_SECONDS: f32 = 0.120;

/// Our layer (UNIV-7604): per-box pressed-look hold and 120 ms ease state.
/// `amount` runs from 0 (rest) to 1 (fully pressed) using the CSS ease-out
/// curve `cubic-bezier(0, 0, 0.58, 1)` and retargets smoothly from the current
/// `amount` without jumping.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PressLookState {
    pub(crate) held: bool,
    pub(crate) easing: bool,
    pub(crate) amount: f32,
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) elapsed: f32,
}

impl PressLookState {
    /// Update whether a press group holds this box. Returns whether `held`
    /// changed.
    pub(crate) fn set_held(&mut self, held: bool) -> bool {
        if self.held == held {
            return false;
        }
        self.held = held;
        let target = if held { 1.0 } else { 0.0 };
        if (self.amount - target).abs() <= f32::EPSILON {
            self.amount = target;
            self.from = target;
            self.to = target;
            self.elapsed = PRESS_LOOK_DURATION_SECONDS;
            self.easing = false;
        } else {
            self.from = self.amount;
            self.to = target;
            self.elapsed = 0.0;
            self.easing = true;
        }
        true
    }

    /// Advance the 120 ms ease by `dt` seconds. Returns whether `amount`
    /// changed.
    pub(crate) fn advance(&mut self, dt: f32) -> bool {
        if !self.easing || !dt.is_finite() || dt <= 0.0 {
            return false;
        }
        self.elapsed += dt;
        let prev = self.amount;
        if self.elapsed >= PRESS_LOOK_DURATION_SECONDS {
            self.elapsed = PRESS_LOOK_DURATION_SECONDS;
            self.amount = self.to;
            self.from = self.to;
            self.easing = false;
        } else {
            let progress = (self.elapsed / PRESS_LOOK_DURATION_SECONDS).clamp(0.0, 1.0);
            let eased = press_look_ease_out(progress);
            self.amount = (self.from + (self.to - self.from) * eased).clamp(0.0, 1.0);
        }
        self.amount.to_bits() != prev.to_bits()
    }

    /// Snap back to rest on `SceneWriter::reset`. Returns whether any state
    /// was active.
    pub(crate) fn reset(&mut self) -> bool {
        let was_active = self.held || self.easing || self.amount != 0.0;
        *self = Self::default();
        was_active
    }
}

/// Evaluate CSS `ease-out` (`cubic-bezier(0, 0, 0.58, 1)`) through the
/// engine's cubic interpolator solver.
pub(crate) fn press_look_ease_out(progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    if progress <= 0.0 {
        return 0.0;
    }
    if progress >= 1.0 {
        return 1.0;
    }
    let mut solver =
        crate::mechanical_port::source::animation::cubic_interpolator_solver::CubicInterpolatorSolver::default();
    solver.build(0.0, 0.58);
    crate::mechanical_port::source::animation::cubic_interpolator_solver::CubicInterpolatorSolver::calc_bezier(
        solver.get_t(progress),
        0.0,
        1.0,
    )
}

pub struct LayoutData {
    #[cfg(feature = "tools")]
    pub children: Vec<CoreHandle>,
    /// The node's CSS style, written by the style appliers. The owning layout
    /// root's Taffy tree receives a copy only when it changes.
    style: Style,
    pub solved_layout: Layout,
    /// Taffy's pending content item, or a picture participant's content box.
    /// Bounds updates apply it with the outer box.
    pub(crate) solved_content_layout: Option<Layout>,
    pub has_new_layout: bool,
    /// Queued for the owning layout tree since its last solve.
    queued: bool,
    /// The solved layout may change: the tree must discard cached results.
    invalidated: bool,
    /// `style` was resynced and may differ from the owning tree's copy.
    style_synced: bool,
    pub appliers: Option<Box<Vec<CoreHandle>>>,
    node: Option<LayoutNodeLink>,
    /// The layout hold while the owner flies in place
    /// (css_layout/flight_hold.rs). None at rest.
    pub(crate) flight_hold: Option<Box<crate::css_layout::flight_hold::FlightHold>>,
    /// Our layer (UNIV-7983): held translate from a `DragSource` child during
    /// active drag and spring-back. Composed into own transform at draw
    /// without mutating authored `x` or `y`, and excluded from rest transforms.
    pub(crate) drag_offset: crate::mechanical_port::source::math::vec2d::Vec2D,
    /// Our layer (UNIV-7604): held pressed-look amount and 120 ms ease state.
    /// Applied at draw without mutating the element's own properties.
    pub(crate) press_look: PressLookState,
    /// The owner's next bounds update takes its layout at once, not through
    /// its own interpolation. Set only with a new layout or a solve that
    /// makes one, so it never outlives the flight's last layout.
    snap_bounds: bool,
    /// Our layer (UNIV-7661): the owner was created by a batch in the
    /// driver round now running, so every bounds update takes its layout at
    /// once until that round's settle ends (`SceneWriter::apply_commands`
    /// sets it, the page player's drive clears it). An early update can
    /// measure it before its content's transforms are known; appearing is
    /// not a move or a resize, so its transition must not glide from that.
    created_in_round: bool,
}

impl Default for LayoutData {
    fn default() -> Self {
        let style = rive_default_style();
        Self {
            #[cfg(feature = "tools")]
            children: Vec::new(),
            style,
            // Positions are zero and dimensions undefined until the first solve.
            solved_layout: Layout::new(0.0, 0.0, f32::NAN, f32::NAN),
            solved_content_layout: None,
            has_new_layout: true,
            queued: false,
            invalidated: false,
            style_synced: false,
            appliers: None,
            node: None,
            flight_hold: None,
            drag_offset: crate::mechanical_port::source::math::vec2d::Vec2D::default(),
            press_look: PressLookState::default(),
            snap_bounds: false,
            created_in_round: false,
        }
    }
}

/// What a layout tree must do for a queued node.
pub(crate) struct LayoutDataUpdate<'a> {
    /// The resynced style, to compare against the tree's copy.
    pub style: Option<&'a Style>,
    pub invalidated: bool,
}

impl LayoutData {
    pub fn style(&self) -> &Style {
        &self.style
    }
    /// Take the style out for the appliers; [`LayoutData::set_style`] returns it.
    pub fn take_style(&mut self) -> Style {
        std::mem::take(&mut self.style)
    }
    /// Store a freshly synced style. The node is always revisited by the next
    /// solve; its tree discards cached results only if the style changed.
    pub fn set_style(&mut self, style: Style) {
        self.style = style;
        self.style_synced = true;
        self.enqueue();
    }
    /// The node's measured content or placement changed.
    pub fn mark_dirty(&mut self) {
        self.invalidated = true;
        self.enqueue();
    }
    /// Revisit the node in the next solve without discarding cached
    /// results: a held element's flight size changed (css_layout/flight_hold.rs).
    pub(crate) fn request_solve(&mut self) {
        self.enqueue();
    }
    /// A hold just ended: the next solve lays the node out again, so that a
    /// bounds update follows it, and that one takes the layout at once.
    pub(crate) fn land(&mut self) {
        self.snap_bounds = true;
        self.mark_dirty();
    }
    /// A bounds update is due, for a root carried by a held box, and takes
    /// the layout at once.
    pub(crate) fn snap_bounds_once(&mut self) {
        self.snap_bounds = true;
    }
    /// Whether the owner's own box may interpolate to its new layout in this
    /// bounds update: not while held, nor in the update a hold ends in.
    pub(crate) fn bounds_animate(&mut self, animate: bool) -> bool {
        animate && !self.take_snap()
    }
    /// Whether this bounds update takes the layout at once: once after a
    /// snap was asked (`snap_bounds_once`, `land`), while held, and while
    /// created in the running round (`set_created_in_round`).
    pub(crate) fn take_snap(&mut self) -> bool {
        std::mem::take(&mut self.snap_bounds) || self.flight_hold.is_some() || self.created_in_round
    }
    /// Our layer (UNIV-7661): mark the owner created by a batch of the
    /// running driver round, or clear that once the round's settle ends.
    pub(crate) fn set_created_in_round(&mut self, created: bool) {
        self.created_in_round = created;
    }
    /// Whether the node changed since its layout tree last solved.
    pub fn is_dirty(&self) -> bool {
        self.queued
    }
    #[cfg(test)]
    pub(crate) fn clear_dirty_for_test(&mut self) {
        self.queued = false;
        self.invalidated = false;
        self.style_synced = false;
    }
    fn enqueue(&mut self) {
        if self.queued {
            return;
        }
        self.queued = true;
        if let Some(node) = &self.node {
            node.enqueue();
        }
    }
    pub(crate) fn node(&self) -> Option<&LayoutNodeLink> {
        self.node.as_ref()
    }
    /// Attach to a tree node; the tree receives the current style itself.
    pub(crate) fn link(&mut self, node: LayoutNodeLink) -> Style {
        self.node = Some(node);
        self.queued = false;
        self.invalidated = false;
        self.style_synced = false;
        if self.flight_hold.is_some() {
            // The new tree learns of the hold from its queue.
            self.enqueue();
        }
        self.style.clone()
    }
    pub(crate) fn unlink(&mut self, node: &LayoutNodeLink) {
        if self.node.as_ref() == Some(node) {
            self.node = None;
        }
    }
    /// Consume the queued state for `node`'s tree.
    pub(crate) fn take_update(&mut self, node: &LayoutNodeLink) -> Option<LayoutDataUpdate<'_>> {
        if !self.queued || self.node.as_ref() != Some(node) {
            return None;
        }
        self.queued = false;
        let synced = std::mem::take(&mut self.style_synced);
        Some(LayoutDataUpdate {
            style: synced.then_some(&self.style),
            invalidated: std::mem::take(&mut self.invalidated),
        })
    }
    pub fn add_applier(&mut self, applier: CoreHandle) {
        let appliers = self.appliers.get_or_insert_with(|| Box::new(Vec::new()));
        if !appliers.contains(&applier) {
            appliers.push(applier);
        }
    }
    pub fn apply_layout_styles(&self, style: &mut Style, context: &LayoutSyncContext) {
        let Some(appliers) = &self.appliers else {
            return;
        };
        if appliers.is_empty() {
            return;
        }
        for applier in appliers.iter() {
            applier.with(|applier| {
                if let Some(applier) = applier.as_layout_style_applier() {
                    applier.apply_base_style(style, context);
                }
            });
        }
        for applier in appliers.iter() {
            applier.with(|applier| {
                if let Some(applier) = applier.as_layout_style_applier() {
                    applier.apply_container_style(style, context);
                }
            });
        }
        for applier in appliers.iter() {
            applier.with(|applier| {
                if let Some(applier) = applier.as_layout_style_applier() {
                    applier.apply_item_style(style, context);
                }
            });
        }
        for applier in appliers.iter() {
            applier.with(|applier| {
                if let Some(applier) = applier.as_layout_style_applier() {
                    applier.apply_placement_style(style, context);
                }
            });
        }
        for applier in appliers.iter() {
            applier.with(|applier| {
                if let Some(applier) = applier.as_layout_style_applier() {
                    applier.apply_css_style(style, context);
                }
            });
        }
    }
    #[cfg(feature = "tools")]
    pub fn clear_children(&mut self) {
        self.children.clear();
    }
}

#[cfg(feature = "tools")]
impl Drop for LayoutData {
    fn drop(&mut self) {
        self.clear_children();
    }
}

pub type LayoutDataRef = std::rc::Rc<std::cell::RefCell<LayoutData>>;
