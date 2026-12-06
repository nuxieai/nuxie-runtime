//! The persistent Taffy tree of one layout root.
//!
//! Every LayoutComponent and LayoutParticipant under a layout root owns one
//! stable node in that root's tree. Style appliers write the owner's
//! [`LayoutData`](super::layout_data::LayoutData) style and queue the node;
//! a solve copies only queued, changed styles into the tree, reconciles
//! children only where topology changed, and lets Taffy's per-node caches
//! carry every untouched subtree across passes.
//!
//! The queue lives outside the tree, so a measure callback that runs script
//! mid-solve (and dirties layout) only appends to it; the next solve picks
//! the change up.
use crate::css_layout::flight_hold::Flying;
use crate::mechanical_port::source::{
    core::CoreHandle, layout::layout_measure_mode::LayoutMeasureMode, math::vec2d::Vec2D,
};
use std::{cell::RefCell, collections::HashSet, rc::Rc};
use taffy::{
    DetailedGridTracksInfo, LengthPercentage, LengthPercentageAuto, TraversePartialTree,
    prelude::{
        AvailableSpace, Dimension, Display, GridPlacement, Line, NodeId, Size, Style,
        TaffyGridLine, TaffyTree,
    },
    style::{ExpandedDimension, ExpandedLengthPercentage, ExpandedLengthPercentageAuto},
};

/// Nodes queued for a tree by their owners since its last solve.
struct DirtyQueue {
    nodes: RefCell<Vec<NodeId>>,
    owner: CoreHandle,
}

/// An owner's stable node: the tree identity (its queue) and the node id.
#[derive(Clone)]
pub(crate) struct LayoutNodeLink {
    queue: Rc<DirtyQueue>,
    id: NodeId,
}

impl PartialEq for LayoutNodeLink {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && Rc::ptr_eq(&self.queue, &other.queue)
    }
}

impl LayoutNodeLink {
    pub(crate) fn root_owner(&self) -> CoreHandle {
        self.queue.owner.clone()
    }
    pub(crate) fn id(&self) -> NodeId {
        self.id
    }
    pub(crate) fn enqueue(&self) {
        self.queue.nodes.borrow_mut().push(self.id);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LayoutNodeKind {
    Layout,
    Participant,
    /// The measured content of a CSS leaf, with no corresponding provider.
    Content,
}

#[derive(Clone)]
pub(crate) struct LayoutNodeContext {
    pub(crate) owner: CoreHandle,
    pub(crate) kind: LayoutNodeKind,
    /// Measured through the owner's intrinsic size (text, images, scripted
    /// layouts, intrinsically sized layouts without layout children).
    pub(crate) measured: bool,
    /// Whether this subtree supplies usable width and height minima. Hosted
    /// artboards are opaque until their host protocol defines them.
    pub(crate) minimum_supported: [bool; 2],
    pub(crate) zero_auto_minimums: [bool; 2],
    /// Taffy-only grid items standing in for a virtualized grid's
    /// unrealized items; appended after the realized children.
    pub(crate) virtual_items: Vec<NodeId>,
    pub(crate) content_item: Option<NodeId>,
}

/// Snapshot of a leaving box's last layout state captured before it leaves
/// its parent's layout (UNIV-7799).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LeavingLayoutState {
    /// Frozen origin (left, top) in the box's parent.
    pub(crate) origin: Vec2D,
    /// Last border-box size (width, height; NaN on an axis never laid out).
    pub(crate) size: Vec2D,
    /// Parent content-box available space (width, height; NaN when unbounded).
    pub(crate) available: Vec2D,
    /// Authored Taffy size style when the exit started: an axis whose current
    /// authored size still equals this value was not keyed by the exit and
    /// takes `size` as a definite size.
    pub(crate) initial_size: Size<Dimension>,
}

pub(crate) struct LayoutTree {
    pub(crate) taffy: TaffyTree<LayoutNodeContext>,
    queue: Rc<DirtyQueue>,
    pub(crate) root: NodeId,
    /// Available size of the last root style resolution (NaN: unbounded).
    pub(crate) root_available: (f32, f32),
    pub(crate) intrinsic_height: Option<(NodeId, u32, f32)>,
    /// Elements flying in place (css_layout/flight_hold.rs) and how each
    /// flies: each solve lays their insides out again so.
    pub(crate) held: Vec<(NodeId, Flying)>,
    /// Present when this tree solves an outermost leaving box on its own rather
    /// than a normal artboard layout root (UNIV-7799).
    pub(crate) leaving_state: Option<LeavingLayoutState>,
}

impl LayoutTree {
    pub(crate) fn new(root_owner: CoreHandle, kind: LayoutNodeKind) -> Self {
        Self::new_with_mode(root_owner, kind, None)
    }

    pub(crate) fn new_leaving(
        root_owner: CoreHandle,
        kind: LayoutNodeKind,
        state: LeavingLayoutState,
    ) -> Self {
        Self::new_with_mode(root_owner, kind, Some(state))
    }

    fn new_with_mode(
        root_owner: CoreHandle,
        kind: LayoutNodeKind,
        leaving_state: Option<LeavingLayoutState>,
    ) -> Self {
        let mut taffy = TaffyTree::new();
        taffy.disable_rounding();
        let root = taffy
            .new_leaf_with_context(
                Style::default(),
                LayoutNodeContext {
                    owner: root_owner.clone(),
                    kind,
                    measured: false,
                    minimum_supported: [true; 2],
                    zero_auto_minimums: [false; 2],
                    virtual_items: Vec::new(),
                    content_item: None,
                },
            )
            .expect("new layout root");
        Self {
            taffy,
            queue: Rc::new(DirtyQueue {
                nodes: RefCell::default(),
                owner: root_owner,
            }),
            intrinsic_height: None,
            held: Vec::new(),
            leaving_state,
            root,
            root_available: (f32::NAN, f32::NAN),
        }
    }

    /// Resolve this tree's root style according to whether it is a normal
    /// layout root or a standalone leaving root.
    pub(crate) fn root_style_for(&self, style: &Style) -> Style {
        if let Some(state) = self.leaving_state {
            leaving_root_style(
                style,
                self.root_available,
                (state.size.x, state.size.y),
                state.initial_size,
            )
        } else {
            root_style(style, self.root_available)
        }
    }

    /// Record whether `id` is held and how it flies.
    pub(crate) fn set_held(&mut self, id: NodeId, flying: Option<Flying>) {
        let at = self.held.iter().position(|(node, _)| *node == id);
        match (at, flying) {
            (Some(at), Some(flying)) => self.held[at].1 = flying,
            (Some(at), None) => {
                self.held.swap_remove(at);
            }
            (None, Some(flying)) => self.held.push((id, flying)),
            (None, None) => {}
        }
    }

    pub(crate) fn link(&self, id: NodeId) -> LayoutNodeLink {
        LayoutNodeLink {
            queue: self.queue.clone(),
            id,
        }
    }

    /// Whether `link` addresses a live node of this tree owned by `owner`.
    pub(crate) fn owns(&self, link: &LayoutNodeLink, owner: &CoreHandle) -> bool {
        Rc::ptr_eq(&link.queue, &self.queue)
            && self
                .taffy
                .get_node_context(link.id)
                .is_some_and(|context| &context.owner == owner)
    }

    pub(crate) fn new_node(&mut self, owner: CoreHandle, kind: LayoutNodeKind) -> NodeId {
        self.taffy
            .new_leaf_with_context(
                Style::default(),
                LayoutNodeContext {
                    owner,
                    kind,
                    measured: false,
                    minimum_supported: [true; 2],
                    zero_auto_minimums: [false; 2],
                    virtual_items: Vec::new(),
                    content_item: None,
                },
            )
            .expect("new layout node")
    }

    pub(crate) fn take_queue(&self) -> Vec<NodeId> {
        std::mem::take(&mut *self.queue.nodes.borrow_mut())
    }

    /// Replace `node`'s style only if it differs; returns whether it did.
    pub(crate) fn sync_style(&mut self, node: NodeId, style: &Style) -> bool {
        if self.taffy.style(node).expect("live layout node") == style {
            return false;
        }
        self.taffy
            .set_style(node, style.clone())
            .expect("live layout node");
        true
    }

    /// Drop every removal candidate that no longer has a parent, together
    /// with the subtree it still holds. Returns the owners whose node was
    /// dropped so they can be unlinked.
    pub(crate) fn sweep(&mut self, candidates: Vec<NodeId>) -> Vec<(CoreHandle, LayoutNodeLink)> {
        let mut dropped = Vec::new();
        let mut removed = HashSet::new();
        let mut pending = candidates;
        while let Some(node) = pending.pop() {
            if node == self.root || removed.contains(&node) || self.taffy.parent(node).is_some() {
                continue;
            }
            pending.extend(self.taffy.child_ids(node).collect::<Vec<_>>());
            if let Some(context) = self.taffy.get_node_context(node)
                && context.kind != LayoutNodeKind::Content
            {
                dropped.push((context.owner.clone(), self.link(node)));
            }
            self.taffy.remove(node).expect("live layout node");
            removed.insert(node);
        }
        if !removed.is_empty() {
            self.held.retain(|(node, _)| !removed.contains(node));
        }
        dropped
    }

    /// Keep one measured anonymous item under a CSS leaf. It has CSS's
    /// initial item properties; its owner supplies only the measure function.
    pub(crate) fn sync_content_item(&mut self, container: NodeId, enabled: bool) -> Option<NodeId> {
        let context = self
            .taffy
            .get_node_context(container)
            .expect("live layout node");
        let previous = context.content_item;
        let item = if enabled {
            if let Some(item) = previous {
                Some(item)
            } else {
                let owner = context.owner.clone();
                let item = self.new_node(owner, LayoutNodeKind::Content);
                self.taffy.get_node_context_mut(item).unwrap().measured = true;
                self.taffy
                    .add_child(container, item)
                    .expect("live content container");
                Some(item)
            }
        } else {
            if let Some(item) = previous {
                self.taffy.remove(item).expect("live content item");
            }
            None
        };
        if let Some(item) = item {
            let style = content_item_style(self.taffy.style(container).expect("live layout node"));
            self.sync_style(item, &style);
        }
        self.taffy
            .get_node_context_mut(container)
            .unwrap()
            .content_item = item;
        item
    }

    /// Rebuild a grid container's stand-ins for unrealized items (see
    /// [`virtual_item_styles`]), reusing existing nodes.
    pub(crate) fn sync_virtual_items(
        &mut self,
        container: NodeId,
        rows: &[f32],
        columns: &[f32],
    ) -> Vec<NodeId> {
        let styles = virtual_item_styles(rows, columns);
        let mut items = std::mem::take(
            &mut self
                .taffy
                .get_node_context_mut(container)
                .expect("live grid container")
                .virtual_items,
        );
        for extra in items.drain(styles.len().min(items.len())..) {
            let _ = self.taffy.remove(extra);
        }
        for (index, style) in styles.into_iter().enumerate() {
            if let Some(&item) = items.get(index) {
                self.sync_style(item, &style);
            } else {
                items.push(self.taffy.new_leaf(style).expect("new virtual grid item"));
            }
        }
        self.taffy
            .get_node_context_mut(container)
            .expect("live grid container")
            .virtual_items = items.clone();
        items
    }
}

/// An anonymous item establishes a block formatting context for its content.
/// With no children, its display only selects the measured leaf path.
pub(crate) fn content_item_style(container: &Style) -> Style {
    Style {
        display: Display::Block,
        box_sizing: taffy::BoxSizing::ContentBox,
        direction: container.direction,
        // Block text fills the inline space and aligns through text-align.
        // Only grid items inherit the container's inline item alignment.
        justify_self: matches!(container.display, Display::Block | Display::FlowRoot)
            .then_some(taffy::AlignSelf::STRETCH),
        ..Style::default()
    }
}

/// Stock Taffy's per-axis grid track limit (`taffy::compute::grid`'s
/// private `MAX_GRID_TRACKS`). Rive's Yoga grid accepted any `int32` line.
pub const MAX_GRID_TRACKS: usize = 10_000;

/// Taffy-only grid items that stand in for a virtualized grid's unrealized
/// items. Each nonzero contribution becomes a fixed-size item in its track
/// (and on line one of the other axis), so the track sizes exactly as it
/// would around the realized item. The last track always gets one, so the
/// implicit grid still extends over every virtual track. Stock Taffy clamps
/// a grid to [`MAX_GRID_TRACKS`] tracks per axis (CSS "overlarge grids"), so
/// tracks past that limit are not represented.
pub fn virtual_item_styles(rows: &[f32], columns: &[f32]) -> Vec<Style> {
    let mut styles = Vec::new();
    for (contributions, rows_axis) in [(rows, true), (columns, false)] {
        let count = contributions.len().min(MAX_GRID_TRACKS);
        for (index, &size) in contributions.iter().enumerate().take(count) {
            let size = if size.is_finite() { size } else { 0.0 };
            if size <= 0.0 && index + 1 != count {
                continue;
            }
            let track = GridPlacement::from_line_index(index as i16 + 1);
            let first = GridPlacement::from_line_index(1);
            let (row, column, width, height) = if rows_axis {
                (track, first, 0.0, size.max(0.0))
            } else {
                (first, track, size.max(0.0), 0.0)
            };
            styles.push(Style {
                size: Size {
                    width: Dimension::length(width),
                    height: Dimension::length(height),
                },
                grid_row: Line {
                    start: row,
                    end: GridPlacement::Auto,
                },
                grid_column: Line {
                    start: column,
                    end: GridPlacement::Auto,
                },
                ..Style::default()
            });
        }
    }
    styles
}

/// Map a Taffy measurement request onto Rive's intrinsic measure protocol.
/// A known axis is measured exactly at its content-box size (Taffy's Definite
/// available space already excludes padding and border). Both intrinsic modes
/// start unbounded because Rive clamps bounded answers. `measure_fit_content`
/// replaces MinContent with a true minimum when the host supplies one.
pub fn measure_axis(known: Option<f32>, available: AvailableSpace) -> (f32, LayoutMeasureMode) {
    let bounded = |value: f32| {
        if value.is_nan() {
            value
        } else {
            value.max(0.0)
        }
    };
    if let Some(outer) = known {
        let inner = match available {
            AvailableSpace::Definite(value) => value,
            _ => outer,
        };
        return (bounded(inner), LayoutMeasureMode::Exactly);
    }
    match available {
        AvailableSpace::Definite(value) => (bounded(value), LayoutMeasureMode::AtMost),
        AvailableSpace::MinContent | AvailableSpace::MaxContent => {
            (f32::NAN, LayoutMeasureMode::Undefined)
        }
    }
}

/// Resolve a replaced picture at measurement time. The natural ratio belongs
/// to its content box; Style::aspect_ratio remains the authored CSS property.
pub(crate) fn compute_picture_leaf(
    inputs: taffy::tree::LayoutInput,
    style: &Style,
    natural: Vec2D,
) -> taffy::tree::LayoutOutput {
    let size = crate::css_layout::replaced::resolve_replaced_size(
        style,
        inputs,
        Size {
            width: natural.x,
            height: natural.y,
        },
    );
    // The resolver owns preferred sizing, ratio transfer and constraints.
    // Keep the box metrics for overflow and baselines, without letting the
    // generic leaf algorithm reapply the ratio after its final clamps.
    let leaf_style = Style {
        size: Size::auto(),
        min_size: Size::auto(),
        max_size: Size::auto(),
        aspect_ratio: None,
        ..style.clone()
    };
    let resolved = taffy::tree::LayoutInput {
        known_dimensions: size.map(Some),
        ..inputs
    };
    taffy::compute_leaf_layout(resolved, &leaf_style, |_, _| 0.0, |_, _| Size::ZERO)
}

/// Resolve width limits even during ContentSize, where Taffy defers these
/// clamps. Height must already reflect the final content-box width.
pub(crate) fn content_width_limits(
    style: &Style,
    parent: taffy::geometry::Size<Option<f32>>,
) -> (Option<f32>, Option<f32>) {
    use taffy::util::{MaybeMath, MaybeResolve, ResolveOrZero};
    let calc = |_: *const (), _: f32| 0.0;
    let padding_border = style.padding.resolve_or_zero(parent.width, calc)
        + style.border.resolve_or_zero(parent.width, calc);
    let inset = if style.box_sizing == taffy::BoxSizing::BorderBox {
        padding_border.horizontal_axis_sum()
    } else {
        0.0
    } + if style.overflow.y == taffy::Overflow::Scroll {
        style.scrollbar_width
    } else {
        0.0
    };
    let content = |value: Option<f32>| value.map(|value| (value - inset).max(0.0));
    (
        content(
            style
                .min_size
                .maybe_resolve(parent, calc)
                .maybe_apply_aspect_ratio(style.aspect_ratio)
                .width,
        ),
        content(style.max_size.width.maybe_resolve(parent.width, calc)),
    )
}

/// Content-box block-size limits for a replaced item's ratio transfer.
pub(crate) fn content_height_limits(
    style: &Style,
    parent: taffy::geometry::Size<Option<f32>>,
) -> (Option<f32>, Option<f32>) {
    use taffy::util::{MaybeMath, MaybeResolve, ResolveOrZero};
    let calc = |_: *const (), _: f32| 0.0;
    let padding_border = style.padding.resolve_or_zero(parent.width, calc)
        + style.border.resolve_or_zero(parent.width, calc);
    let inset = if style.box_sizing == taffy::BoxSizing::BorderBox {
        padding_border.vertical_axis_sum()
    } else {
        0.0
    } + if style.overflow.x == taffy::Overflow::Scroll {
        style.scrollbar_width
    } else {
        0.0
    };
    let content = |value: Option<f32>| value.map(|value| (value - inset).max(0.0));
    (
        content(
            style
                .min_size
                .maybe_resolve(parent, calc)
                .maybe_apply_aspect_ratio(style.aspect_ratio)
                .height,
        ),
        content(style.max_size.height.maybe_resolve(parent.height, calc)),
    )
}

/// Answer a bounded intrinsic inline-size offer using CSS fit-content:
/// min(max-content, max(min-content, stretch-fit)), or answer MinContent
/// with the host's true intrinsic minimum. Taffy passes content-box
/// offers here; width limits are resolved from the same style and box sizing.
/// A host without a meaningful minimum keeps its existing measurement protocol.
/// Exact widths and MaxContent keep their existing measurement modes.
pub(crate) fn measure_fit_content(
    width: (f32, LayoutMeasureMode),
    height: (f32, LayoutMeasureMode),
    limits: (Option<f32>, Option<f32>),
    min_content: bool,
    supports_minimum: bool,
    minimum: impl FnOnce() -> Option<f32>,
    mut measure: impl FnMut(f32, LayoutMeasureMode, f32, LayoutMeasureMode) -> Vec2D,
) -> Vec2D {
    if supports_minimum
        && (min_content || (width.1 == LayoutMeasureMode::AtMost && width.0.is_finite()))
    {
        let maximum = measure(f32::NAN, LayoutMeasureMode::Undefined, height.0, height.1);
        if let Some(minimum) = minimum().filter(|minimum| minimum.is_finite()) {
            if maximum.x.is_finite() {
                let inline = if min_content {
                    minimum
                } else {
                    maximum.x.min(minimum.max(width.0))
                };
                let mut wrapping_width = inline;
                if let Some(maximum) = limits.1 {
                    wrapping_width = wrapping_width.min(maximum);
                }
                if let Some(minimum) = limits.0 {
                    wrapping_width = wrapping_width.max(minimum);
                }
                let mut measured = measure(
                    wrapping_width,
                    LayoutMeasureMode::Exactly,
                    height.0,
                    height.1,
                );
                // Upstream text returns the widest wrapped line even for an
                // exact offer. The CSS box keeps the chosen inline size.
                // Preserve the intrinsic flex basis: ContentSize intentionally
                // ignores min/max on its main axis. Taffy clamps the box later;
                // its block size must already use that final wrapping width.
                measured.x = inline;
                return measured;
            }
        }
    }
    measure(width.0, width.1, height.0, height.1)
}

fn resolve_percent(value: ExpandedLengthPercentageAuto, owner: f32) -> Option<f32> {
    match value {
        ExpandedLengthPercentageAuto::Length(value) => Some(value),
        ExpandedLengthPercentageAuto::Percent(value) if !owner.is_nan() => Some(value * owner),
        _ => None,
    }
}

/// The style a layout root solves with. A Rive layout root without an
/// authored size or maximum on an axis fills the space its host offers
/// (less margins); otherwise it keeps its authored sizing.
pub fn root_style(style: &Style, available: (f32, f32)) -> Style {
    let mut root = style.clone();
    let margin = |start: LengthPercentageAuto, end: LengthPercentageAuto| {
        resolve_percent(start.expand(), available.0).unwrap_or(0.0)
            + resolve_percent(end.expand(), available.0).unwrap_or(0.0)
    };
    for (owner, size, min, max, margin) in [
        (
            available.0,
            &mut root.size.width,
            style.min_size.width,
            style.max_size.width,
            margin(style.margin.left, style.margin.right),
        ),
        (
            available.1,
            &mut root.size.height,
            style.min_size.height,
            style.max_size.height,
            margin(style.margin.top, style.margin.bottom),
        ),
    ] {
        if owner.is_nan() {
            continue;
        }
        let sized = match size.expand() {
            ExpandedDimension::Length(value) => value >= 0.0,
            ExpandedDimension::Percent(value) => value >= 0.0,
            _ => false,
        };
        let pinned = !min.is_auto() && min == max;
        if sized || pinned || resolve_percent(max.expand(), owner).is_some() {
            continue;
        }
        *size = Dimension::length((owner - margin).max(0.0));
    }
    root
}

/// The style a leaving root solves with on its own (UNIV-7799):
/// - Strip parent-placement keys (margin, insets, out-of-flow positioning,
///   flex item properties, self alignment, and grid placement) so keys that
///   only place the box among its siblings have no effect on its standalone
///   solve.
/// - On each axis, if the authored size style is still what it was when the
///   exit started (`initial_size`), take `last_size` (the box's border-box
///   size from its last frame in layout) as a definite size, adjusted for
///   padding and border when `box_sizing` is `ContentBox`.
/// - If the exit changed the axis's authored size style, keep the keyed value.
///   `min_size` and `max_size` are kept from `style`.
pub fn leaving_root_style(
    style: &Style,
    available: (f32, f32),
    last_size: (f32, f32),
    initial_size: Size<Dimension>,
) -> Style {
    use taffy::prelude::{BoxSizing, TaffyAuto, TaffyZero};
    use taffy::util::ResolveOrZero;
    let mut root = style.clone();
    root.margin = taffy::geometry::Rect::zero();
    root.inset = taffy::geometry::Rect::auto();
    if root.position != taffy::style::Position::Static {
        root.position = taffy::style::Position::Relative;
    }
    root.flex_grow = 0.0;
    root.flex_shrink = 1.0;
    root.flex_basis = Dimension::auto();
    root.align_self = None;
    root.justify_self = None;
    root.grid_row = Line::auto();
    root.grid_column = Line::auto();
    root.scroll_content = false;
    let parent_width = (!available.0.is_nan()).then_some(available.0);
    let (inset_x, inset_y) = if root.box_sizing == BoxSizing::ContentBox {
        let padding_border = root.padding.resolve_or_zero(parent_width, |_, _| 0.0)
            + root.border.resolve_or_zero(parent_width, |_, _| 0.0);
        (
            padding_border.left + padding_border.right,
            padding_border.top + padding_border.bottom,
        )
    } else {
        (0.0, 0.0)
    };
    if root.size.width == initial_size.width && last_size.0.is_finite() {
        root.size.width = Dimension::length((last_size.0 - inset_x).max(0.0));
    }
    if root.size.height == initial_size.height && last_size.1.is_finite() {
        root.size.height = Dimension::length((last_size.1 - inset_y).max(0.0));
    }
    root
}

/// Solved grid lines (each track start, then the last track's end) and the
/// realized gap between adjacent tracks, relative to the container's border
/// box. With fewer than two tracks the authored gap is reported.
pub fn grid_lines(info: &DetailedGridTracksInfo, authored_gap: f32) -> (Vec<f32>, f32) {
    let positions = &info.positions;
    let mut lines: Vec<f32> = positions.iter().map(|track| track.start).collect();
    match positions.last() {
        Some(last) => lines.push(last.end),
        None => lines.push(info.empty_axis_line.unwrap_or(0.0)),
    }
    let gap = if positions.len() >= 2 {
        positions[1].start - positions[0].end
    } else {
        authored_gap
    };
    (lines, gap)
}

/// An authored gap resolved against the container's content size.
pub(crate) fn resolve_gap(gap: LengthPercentage, content: f32) -> f32 {
    match gap.expand() {
        ExpandedLengthPercentage::Length(value) => value,
        ExpandedLengthPercentage::Percent(value) if !content.is_nan() => value * content,
        _ => 0.0,
    }
}

pub(crate) fn is_grid(style: &Style) -> bool {
    style.display == Display::Grid
}

#[cfg(test)]
mod tests {
    use super::*;
    use taffy::{
        geometry::Rect,
        prelude::TaffyMaxContent,
        style_helpers::length,
        tree::{LayoutInput, RunMode, SizingMode},
    };

    #[test]
    fn measure_axis_maps_taffy_requests_onto_rive_modes() {
        use AvailableSpace::{Definite, MaxContent, MinContent};
        assert!(measure_axis(Some(4.0), Definite(0.0)) == (0.0, LayoutMeasureMode::Exactly));
        assert!(measure_axis(Some(4.0), Definite(-4.0)) == (0.0, LayoutMeasureMode::Exactly));
        assert!(measure_axis(Some(4.0), MaxContent) == (4.0, LayoutMeasureMode::Exactly));
        assert!(measure_axis(None, Definite(-4.0)) == (0.0, LayoutMeasureMode::AtMost));
        assert!(measure_axis(None, Definite(f32::NAN)).0.is_nan());
        for intrinsic in [MinContent, MaxContent] {
            let (size, mode) = measure_axis(None, intrinsic);
            assert!(size.is_nan());
            assert!(mode == LayoutMeasureMode::Undefined);
        }
    }

    #[test]
    fn padded_leaf_measures_its_content_box_and_keeps_its_outer_box() {
        let style: Style = Style {
            padding: Rect {
                left: length(10.0),
                right: length(10.0),
                top: length(2.0),
                bottom: length(2.0),
            },
            ..Style::default()
        };
        for (known, expected_inner, expected_outer) in [
            (
                Size {
                    width: Some(100.0),
                    height: None,
                },
                (80.0, LayoutMeasureMode::Exactly),
                Size {
                    width: 100.0,
                    height: 12.0,
                },
            ),
            (
                Size {
                    width: None,
                    height: Some(80.0),
                },
                (76.0, LayoutMeasureMode::Exactly),
                Size {
                    width: 28.0,
                    height: 80.0,
                },
            ),
        ] {
            let mut calls = 0;
            let output = taffy::compute_leaf_layout(
                LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    sizing_mode: SizingMode::InherentSize,
                    known_dimensions: known,
                    available_space: Size {
                        width: AvailableSpace::MaxContent,
                        height: AvailableSpace::MaxContent,
                    },
                    ..LayoutInput::HIDDEN
                },
                &style,
                |_, _| 0.0,
                |known, available| {
                    calls += 1;
                    let width = measure_axis(known.width, available.width);
                    let height = measure_axis(known.height, available.height);
                    assert!((if known.width.is_some() { width } else { height }) == expected_inner);
                    Size {
                        width: 8.0,
                        height: 8.0,
                    }
                },
            );
            assert_eq!(calls, 1);
            assert_eq!(output.size, expected_outer);
        }
    }

    #[test]
    fn layout_root_without_authored_size_fills_the_offered_space() {
        let style = Style {
            margin: Rect {
                left: LengthPercentageAuto::length(5.0),
                right: LengthPercentageAuto::percent(0.1),
                top: LengthPercentageAuto::length(0.0),
                bottom: LengthPercentageAuto::length(0.0),
            },
            ..Style::default()
        };
        let root = root_style(&style, (200.0, f32::NAN));
        assert_eq!(root.size.width, Dimension::length(175.0));
        assert!(root.size.height.is_auto());
        let sized = Style {
            size: Size {
                width: Dimension::length(50.0),
                height: Dimension::auto(),
            },
            max_size: Size {
                width: LengthPercentageAuto::auto(),
                height: LengthPercentageAuto::length(30.0),
            },
            ..Style::default()
        };
        assert_eq!(root_style(&sized, (200.0, 100.0)), sized);
    }

    #[test]
    fn leaving_root_style_keeps_authored_size_and_strips_parent_placement() {
        use taffy::prelude::{AlignSelf, BoxSizing, Position, TaffyAuto, TaffyZero};
        let initial_size = Size {
            width: Dimension::auto(),
            height: Dimension::length(100.0),
        };
        let style = Style {
            box_sizing: BoxSizing::ContentBox,
            position: Position::Absolute,
            inset: Rect {
                left: LengthPercentageAuto::length(12.0),
                right: LengthPercentageAuto::length(8.0),
                top: LengthPercentageAuto::length(4.0),
                bottom: LengthPercentageAuto::auto(),
            },
            margin: Rect {
                left: LengthPercentageAuto::length(15.0),
                right: LengthPercentageAuto::length(10.0),
                top: LengthPercentageAuto::length(5.0),
                bottom: LengthPercentageAuto::length(5.0),
            },
            size: Size {
                width: Dimension::auto(),
                height: Dimension::length(40.0),
            },
            min_size: Size {
                width: LengthPercentageAuto::length(20.0),
                height: LengthPercentageAuto::length(10.0),
            },
            max_size: Size {
                width: LengthPercentageAuto::length(300.0),
                height: LengthPercentageAuto::length(200.0),
            },
            padding: Rect {
                left: length(6.0),
                right: length(6.0),
                top: length(4.0),
                bottom: length(4.0),
            },
            flex_grow: 2.0,
            flex_shrink: 0.0,
            flex_basis: Dimension::length(50.0),
            align_self: Some(AlignSelf::CENTER),
            justify_self: Some(AlignSelf::END),
            grid_row: Line {
                start: GridPlacement::from_line_index(2),
                end: GridPlacement::Auto,
            },
            grid_column: Line {
                start: GridPlacement::from_line_index(3),
                end: GridPlacement::Auto,
            },
            ..Style::default()
        };
        // Width is unkeyed (auto == initial auto): pinned to last border-box
        // width 180 minus horizontal padding 12 = 168 content-box width.
        // Height is keyed (40 != initial 100): keeps the keyed 40.
        let leaving = leaving_root_style(&style, (300.0, 200.0), (180.0, 108.0), initial_size);
        assert_eq!(leaving.size.width, Dimension::length(168.0));
        assert_eq!(leaving.size.height, Dimension::length(40.0));
        assert_eq!(leaving.min_size, style.min_size);
        assert_eq!(leaving.max_size, style.max_size);
        assert_eq!(leaving.padding, style.padding);
        assert_eq!(leaving.position, Position::Relative);
        assert_eq!(leaving.margin, Rect::zero());
        assert_eq!(leaving.inset, Rect::auto());
        assert_eq!(leaving.flex_grow, 0.0);
        assert_eq!(leaving.flex_shrink, 1.0);
        assert_eq!(leaving.flex_basis, Dimension::auto());
        assert_eq!(leaving.align_self, None);
        assert_eq!(leaving.justify_self, None);
        assert_eq!(leaving.grid_row, Line::auto());
        assert_eq!(leaving.grid_column, Line::auto());
    }

    fn grid_with_virtual_items(rows: &[f32], realized: &[(i16, f32)]) -> (TaffyTree<()>, NodeId) {
        let mut taffy = TaffyTree::<()>::new();
        let mut children = Vec::new();
        for &(row, height) in realized {
            children.push(
                taffy
                    .new_leaf(Style {
                        size: Size {
                            width: length(10.0),
                            height: length(height),
                        },
                        grid_row: Line {
                            start: GridPlacement::from_line_index(row),
                            end: GridPlacement::Auto,
                        },
                        grid_column: Line {
                            start: GridPlacement::from_line_index(1),
                            end: GridPlacement::Auto,
                        },
                        ..Style::default()
                    })
                    .unwrap(),
            );
        }
        for style in virtual_item_styles(rows, &[]) {
            children.push(taffy.new_leaf(style).unwrap());
        }
        let grid = taffy
            .new_with_children(
                Style {
                    display: Display::Grid,
                    ..Style::default()
                },
                &children,
            )
            .unwrap();
        (taffy, grid)
    }

    #[test]
    fn virtual_grid_items_size_tracks_as_realized_items_would() {
        let rows = [30.0, 0.0, 50.0, 20.0];
        let (mut all, all_grid) = grid_with_virtual_items(&[], &[(1, 30.0), (3, 50.0), (4, 20.0)]);
        all.compute_layout(all_grid, Size::MAX_CONTENT).unwrap();
        let (mut some, some_grid) = grid_with_virtual_items(&rows, &[(3, 50.0)]);
        some.compute_layout(some_grid, Size::MAX_CONTENT).unwrap();
        let lines = |taffy: &TaffyTree<()>, node| match taffy.detailed_layout_info(node) {
            taffy::tree::DetailedLayoutInfo::Grid(info) => grid_lines(&info.rows, 0.0).0,
            _ => unreachable!(),
        };
        assert_eq!(lines(&all, all_grid), lines(&some, some_grid));
        assert_eq!(lines(&some, some_grid), vec![0.0, 30.0, 30.0, 80.0, 100.0]);
        assert_eq!(
            all.layout(all_grid).unwrap().size,
            some.layout(some_grid).unwrap().size
        );
    }
}
