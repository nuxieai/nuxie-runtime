pub use super::semantic_clip::SemanticGeometryError;
use crate::mechanical_port::source::{
    artboard::Artboard,
    artboard_component_list::ArtboardComponentList,
    core::CoreHandle,
    generated::{container_component_base::ContainerComponentBase, node_base::NodeBase},
    math::{aabb::Aabb, mat2d::Mat2D, path_types::PathVerb, raw_path::RawPath, vec2d::Vec2D},
    semantic::{
        semantic_clip::SemanticClipRegion,
        semantic_inference_registry::{resolve_inferred_semantics, supports_inferred_semantics},
        semantic_snapshot::Bounds,
    },
    shapes::clipping_shape::ClippingShape,
};
use crate::page_player::IslandClip;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedSemanticData {
    pub has_semantics: bool,
    pub role: u32,
    pub label: String,
}

impl Bounds {
    pub fn for_expansion() -> Self {
        Self {
            min_x: f32::MAX,
            min_y: f32::MAX,
            max_x: -f32::MAX,
            max_y: -f32::MAX,
        }
    }

    pub fn is_empty_or_nan(self) -> bool {
        !(self.max_x - self.min_x > 0.0 && self.max_y - self.min_y > 0.0)
    }

    pub fn expand(&mut self, point: (f32, f32)) {
        self.min_x = if point.0 < self.min_x {
            point.0
        } else {
            self.min_x
        };
        self.min_y = if point.1 < self.min_y {
            point.1
        } else {
            self.min_y
        };
        self.max_x = if self.max_x < point.0 {
            point.0
        } else {
            self.max_x
        };
        self.max_y = if self.max_y < point.1 {
            point.1
        } else {
            self.max_y
        };
    }
}

/// Map occurrence-local geometry using the same transforms as semantic drawing.
/// Exposes the existing mapping for native host overlays without duplicating
/// nested-artboard, origin, or list-layout traversal in each platform adapter.
pub fn root_transform_point(artboard: &CoreHandle, point: Vec2D) -> Option<Vec2D> {
    artboard.with_downcast_mut::<Artboard, _>(|artboard| artboard.semantic_root_transform(point))
}

pub fn root_transform_aabb(artboard: &CoreHandle, bounds: Bounds) -> Bounds {
    let mut transformed = Bounds::for_expansion();
    let points = [
        (bounds.min_x, bounds.min_y),
        (bounds.max_x, bounds.min_y),
        (bounds.max_x, bounds.max_y),
        (bounds.min_x, bounds.max_y),
    ];
    let mapped = artboard.with_downcast_mut::<Artboard, _>(|artboard| {
        points.map(|(x, y)| artboard.root_transform(Vec2D::new(x, y)))
    });
    let Some(mapped) = mapped else {
        return bounds;
    };
    for point in mapped {
        transformed.expand((point.x, point.y));
    }
    transformed
}

pub fn can_infer_semantics(component: Option<&CoreHandle>) -> bool {
    supports_inferred_semantics(component)
}

pub fn resolve_semantic_data(component: Option<&CoreHandle>) -> ResolvedSemanticData {
    let Some(component) = component else {
        return ResolvedSemanticData::default();
    };
    if !component.is_type_of(NodeBase::TYPE_KEY) {
        return ResolvedSemanticData::default();
    }
    let explicit = component
        .with(|component| {
            let node = component.as_node()?;
            node.children().iter().find_map(|child| {
                child
                    .with(|child| {
                        child
                            .as_semantic_data()
                            .map(|semantic_data| ResolvedSemanticData {
                                has_semantics: true,
                                role: semantic_data.base.role(),
                                label: semantic_data.base.label().to_owned(),
                            })
                    })
                    .flatten()
            })
        })
        .flatten();
    if let Some(explicit) = explicit {
        return explicit;
    }
    let mut inferred = ResolvedSemanticData::default();
    resolve_inferred_semantics(Some(component), &mut inferred);
    inferred
}

/// Authored visibility is checked again at action dispatch, before a pending
/// opacity update has necessarily propagated into the rendered component tree.
pub fn semantic_source_is_visible(component: &CoreHandle) -> bool {
    source_ancestors_are_visible(component, None) && !semantic_is_fully_clipped(component)
}

/// Whether `component` and every ancestor across hosts shows: authored
/// visibility and an opacity above zero. With `stop` the walk ends at that
/// ancestor, for a host reading a box under a copy flying in place
/// (page_player/island.rs): the flight draws the copy's entries alone, and
/// at the copy only hidden and collapsed count, since the copy's render
/// opacity, which the reader takes, starts from it or leaves its own out.
pub(crate) fn source_ancestors_are_visible(
    component: &CoreHandle,
    stop: Option<&CoreHandle>,
) -> bool {
    use crate::css_layout::group_opacity::{ScreenLayer, screen_fade_is_zero, screen_layer_of};
    let mut current = Some(component.clone());
    let mut visited = std::collections::HashSet::new();
    // Our layer: the first node met on each artboard, which says where what
    // the walk started from draws on a Screen (css_layout/group_opacity.rs).
    let mut kept: Option<CoreHandle> = None;
    while let Some(component) = current {
        if !visited.insert(component.clone()) {
            return false;
        }
        let kept_here = kept.get_or_insert_with(|| component.clone()).clone();
        let Some((shown, visible, screen_at_zero, parent, crosses)) = component.with(|component| {
            let shown = !component.component_is_collapsed()
                && !(component.as_drawable().is_some() && component.drawable_is_hidden());
            let opacity = component
                .as_world_transform_component()
                .map(|transform| transform.opacity());
            let visible =
                shown && opacity.is_none_or(|opacity| opacity.is_finite() && opacity > 0.0);
            // A Screen at 0 still shows what draws at its own strength. It
            // reads 0 where its draw does, below 0 too.
            let screen_at_zero = shown && component.as_artboard().is_some_and(screen_fade_is_zero);
            let parent = component
                .component_parent_handle()
                .or_else(|| component.as_artboard().and_then(Artboard::host));
            (
                shown,
                visible,
                screen_at_zero,
                parent,
                component.as_artboard().is_some(),
            )
        }) else {
            return false;
        };
        if stop == Some(&component) {
            return shown;
        }
        let visible = visible
            || (screen_at_zero
                && matches!(
                    screen_layer_of(&component, &kept_here),
                    ScreenLayer::OwnStrength | ScreenLayer::Above
                ));
        if !visible {
            return false;
        }
        if crosses {
            kept = None;
        }
        current = parent;
    }
    true
}

fn semantic_is_fully_clipped(component: &CoreHandle) -> bool {
    let geometry = semantic_geometry(component);
    !geometry.is_empty()
        && geometry
            .into_iter()
            .all(|(owner, polygon)| clip_to_rendered_ancestors(&owner, polygon.to_vec()).is_empty())
}

/// Whether every part of `component` is cut away by the rendered clips
/// around it, for scroll regions (semantic_scroll_regions.rs). A clip past
/// the geometry budget fails with its error, as `validate_semantic_geometry`
/// fails a node's, rather than reading as cut away; every part is checked.
pub(crate) fn semantic_clipped_away(component: &CoreHandle) -> Result<bool, SemanticGeometryError> {
    clipped_away(component, true, None)
}

/// `semantic_clipped_away` without the box's own overflow clip, for a
/// host laying a platform view over the box (page_player/island.rs): that
/// clip cuts what is inside the box, not the box, as `island_clip` reads.
/// Under `flight`, the box and the clips it draws under are those
/// `island_clip` reads, in the root's space as the flight draws them.
pub(crate) fn island_clipped_away(
    component: &CoreHandle,
    flight: Option<&IslandFlight>,
) -> Result<bool, SemanticGeometryError> {
    clipped_away(component, false, flight)
}

fn clipped_away(
    component: &CoreHandle,
    own_clip: bool,
    flight: Option<&IslandFlight>,
) -> Result<bool, SemanticGeometryError> {
    let geometry = semantic_geometry(component);
    let mut clipped = !geometry.is_empty();
    for (owner, polygon) in geometry {
        let region = clip_region(&owner, polygon.to_vec(), own_clip, flight);
        region.status()?;
        clipped &= region.is_empty();
    }
    Ok(clipped)
}

fn clip_to_rendered_ancestors(component: &CoreHandle, polygon: Vec<Vec2D>) -> SemanticClipRegion {
    clip_region(component, polygon, true, None)
}

/// `polygon`, in the root's space where `component` rests, cut by every clip
/// `component` draws under: through `flight`'s pose while it flies.
fn clip_region(
    component: &CoreHandle,
    mut polygon: Vec<Vec2D>,
    own_clip: bool,
    flight: Option<&IslandFlight>,
) -> SemanticClipRegion {
    if let Some(flight) = flight {
        for point in &mut polygon {
            *point = flight.pose * *point;
        }
    }
    let mut region = SemanticClipRegion::from_polygon(&polygon);
    let complete = walk_drawn_clips(component, own_clip, flight, |clip| {
        clip.intersect(&mut region);
        !region.is_empty()
    });
    if !complete && !region.is_empty() {
        return SemanticClipRegion::default();
    }
    region
}

/// A copy flying in place, as its lift draws it (css_layout/lift.rs), for
/// a host reading a box at or under it (page_player/island.rs).
pub(crate) struct IslandFlight {
    /// The copy. The box's own walk ends with its clips: the lift draws
    /// the copy above its ancestors' clips.
    pub(crate) copy: CoreHandle,
    /// From the root's space where the box rests to the root's space where
    /// the lift draws it.
    pub(crate) pose: Mat2D,
    /// The outline of the flight's zoom clip, in the root's space as drawn.
    pub(crate) zoom: Option<RawPath>,
    /// The upper Screen: the lift draws as its content, under its own clips
    /// and its page's.
    pub(crate) upper: CoreHandle,
}

/// Yields each clip `component` draws under, in the root's space as drawn,
/// in the draw's order. At rest: every clip from `component` to the root.
/// Under `flight`: the clips from `component` up to and including the copy,
/// through the flight's pose; then the zoom clip; then the upper Screen's
/// own clips and every clip above it. False when `visit` stops the walk or
/// a clip can't be read.
fn walk_drawn_clips(
    component: &CoreHandle,
    own_clip: bool,
    flight: Option<&IslandFlight>,
    mut visit: impl FnMut(RenderedClip) -> bool,
) -> bool {
    let pose = flight.map(|flight| flight.pose);
    let mut to_root = |artboard: Option<&CoreHandle>, clip: RenderedClip, pose: Option<Mat2D>| {
        let clip = match artboard {
            Some(artboard) => {
                match artboard.with_downcast_mut::<Artboard, _>(|artboard| {
                    clip.mapped(|point| artboard.semantic_root_transform(point))
                }) {
                    Some(clip) => clip,
                    None => return false,
                }
            }
            None => clip,
        };
        visit(match pose {
            Some(pose) => clip.mapped(|point| pose * point),
            None => clip,
        })
    };
    if !walk_rendered_clips(
        component,
        own_clip,
        flight.map(|flight| &flight.copy),
        |artboard, clip| to_root(artboard, clip, pose),
    ) {
        return false;
    }
    let Some(flight) = flight else {
        return true;
    };
    if let Some(zoom) = &flight.zoom
        && !to_root(
            None,
            RenderedClip::Path(zoom.clone(), nuxie_render_api::FillRule::NonZero),
            None,
        )
    {
        return false;
    }
    walk_rendered_clips(&flight.upper, true, None, |artboard, clip| {
        to_root(artboard, clip, None)
    })
}

/// What clips `component` in the root artboard's space, for a host that
/// lays a platform view over it (page_player/island.rs). Its own overflow
/// clip is left out: that clips what is inside the box, not the box.
/// Rectangles meet in their intersection. A walk that cannot finish, such
/// as a clip with no path, which draws nothing, clips the box away. Under
/// `flight`, the clips the flight draws the box under, as drawn
/// (`walk_drawn_clips`).
pub(crate) fn island_clip(component: &CoreHandle, flight: Option<&IslandFlight>) -> IslandClip {
    let mut met = IslandClip::None;
    let complete = walk_drawn_clips(component, false, flight, |clip| {
        met = match (met, clip.axis_aligned_rect()) {
            (IslandClip::NotRect, _) | (_, None) => IslandClip::NotRect,
            (IslandClip::None, Some(rect)) => IslandClip::Rect(rect),
            (IslandClip::Rect(seen), Some(rect)) => IslandClip::Rect(intersect_bounds(seen, rect)),
        };
        true
    });
    if complete {
        met
    } else {
        IslandClip::Rect(Bounds::default())
    }
}

/// Where two rectangles meet; an empty rectangle at the nearer corner when
/// they do not.
fn intersect_bounds(a: Bounds, b: Bounds) -> Bounds {
    let min_x = a.min_x.max(b.min_x);
    let min_y = a.min_y.max(b.min_y);
    Bounds {
        min_x,
        min_y,
        max_x: a.max_x.min(b.max_x).max(min_x),
        max_y: a.max_y.min(b.max_y).max(min_y),
    }
}

/// The rectangle `points` outline, when they are one closed axis-aligned
/// rectangle: each point a corner of their bounds and each edge, the
/// closing one too, level or upright. Repeated points count once.
fn polygon_rect(points: &[Vec2D]) -> Option<Bounds> {
    let mut corners: Vec<Vec2D> = Vec::with_capacity(points.len());
    for &point in points {
        if corners.last() != Some(&point) {
            corners.push(point);
        }
    }
    if corners.len() > 1 && corners.first() == corners.last() {
        corners.pop();
    }
    let mut bounds = Bounds::for_expansion();
    for point in &corners {
        bounds.expand((point.x, point.y));
    }
    if corners.is_empty() || corners.len() > 4 {
        return None;
    }
    let on_corner = |point: &Vec2D| {
        (point.x == bounds.min_x || point.x == bounds.max_x)
            && (point.y == bounds.min_y || point.y == bounds.max_y)
    };
    let level_or_upright = corners
        .iter()
        .zip(corners.iter().cycle().skip(1))
        .all(|(a, b)| a.x == b.x || a.y == b.y);
    let has_area = bounds.max_x > bounds.min_x && bounds.max_y > bounds.min_y;
    (corners.iter().all(on_corner) && level_or_upright && (!has_area || corners.len() == 4))
        .then_some(bounds)
}

/// A clip in its owning artboard's drawing space. Both host geometry
/// consumers use the same paths and fill rules as rendered semantics.
enum RenderedClip {
    Path(RawPath, nuxie_render_api::FillRule),
    Polygon([Vec2D; 4]),
}

impl RenderedClip {
    fn mapped(self, mut map: impl FnMut(Vec2D) -> Vec2D) -> Self {
        match self {
            Self::Path(path, rule) => Self::Path(path.morph(map), rule),
            Self::Polygon(corners) => Self::Polygon(corners.map(&mut map)),
        }
    }

    fn intersect(&self, region: &mut SemanticClipRegion) {
        match self {
            Self::Path(path, rule) => region.intersect_path(path, *rule),
            Self::Polygon(corners) => region.intersect_polygon(corners),
        }
    }

    /// The rectangle this clip is, when it is one closed axis-aligned
    /// rectangle: a polygon whose corners are, or a path of one contour of
    /// straight lines that outlines one.
    fn axis_aligned_rect(&self) -> Option<Bounds> {
        match self {
            Self::Polygon(corners) => polygon_rect(corners),
            Self::Path(path, _) => {
                let verbs = path.verbs();
                let straight = verbs.first() == Some(&PathVerb::Move)
                    && verbs.iter().enumerate().skip(1).all(|(index, verb)| {
                        *verb == PathVerb::Line
                            || (*verb == PathVerb::Close && index == verbs.len() - 1)
                    });
                straight.then(|| polygon_rect(path.points())).flatten()
            }
        }
    }

    fn contains(&self, point: Vec2D) -> bool {
        match self {
            Self::Path(path, rule) => super::semantic_clip::path_contains(path, *rule, point),
            Self::Polygon(corners) => super::semantic_clip::polygon_contains(corners, point),
        }
    }
}

/// Visit clips through each nested artboard's host, mapping them with the
/// same occurrence transforms the host geometry catalogue draws with.
fn walk_geometry_clips(
    component: &CoreHandle,
    spaces: &[(CoreHandle, Mat2D)],
    mut visit: impl FnMut(RenderedClip) -> bool,
) -> bool {
    let mut hosts = None;
    walk_rendered_clips(component, false, None, |artboard, clip| {
        let clip = if let Some(artboard) = artboard {
            let find = |spaces: &[(CoreHandle, Mat2D)]| {
                spaces
                    .iter()
                    .find(|(owner, _)| owner == artboard)
                    .map(|(_, transform)| *transform)
            };
            let Some(transform) =
                find(spaces).or_else(|| find(hosts.get_or_insert_with(|| host_spaces(spaces))))
            else {
                return false;
            };
            clip.mapped(|point| transform * point)
        } else {
            clip
        };
        visit(clip)
    })
}

/// The drawing spaces of the artboards hosting the query's root (the first
/// of `spaces`), in the query's root space. A query of a hosted artboard
/// climbs into them for their clips. Drawing maps a hosted artboard's space
/// into its host's by the host's transform for it, so each host's space is
/// reached through that transform's inverse.
fn host_spaces(spaces: &[(CoreHandle, Mat2D)]) -> Vec<(CoreHandle, Mat2D)> {
    let mut hosts = Vec::new();
    let Some((mut child, mut child_drawing)) = spaces.first().cloned() else {
        return hosts;
    };
    loop {
        let Some((host, frame, weak)) = child
            .with(|object| {
                let artboard = object.as_artboard()?;
                let frame_offset = if artboard.frame_origin() {
                    artboard.content_origin()
                } else {
                    Vec2D::default()
                };
                Some((
                    artboard.host()?,
                    Mat2D::from_translation(frame_offset) * artboard.self_transform(),
                    artboard.runtime_weak_handle(),
                ))
            })
            .flatten()
        else {
            break;
        };
        let Some((parent, host_world)) = host
            .with(|object| {
                let world =
                    if let Some(list) = object.as_any().downcast_ref::<ArtboardComponentList>() {
                        list.draw_transform_for_artboard(weak)?
                    } else {
                        object
                            .as_artboard_host()?
                            .world_transform_for_artboard(weak)
                    };
                Some((object.component_artboard_handle()?, world))
            })
            .flatten()
        else {
            break;
        };
        let mut frame_inverse = Mat2D::default();
        let mut world_inverse = Mat2D::default();
        if !frame.invert(&mut frame_inverse) || !host_world.invert(&mut world_inverse) {
            break;
        }
        let parent_drawing = child_drawing * frame_inverse * world_inverse;
        if spaces
            .iter()
            .chain(&hosts)
            .any(|(owner, _)| owner == &parent)
        {
            break;
        }
        hosts.push((parent.clone(), parent_drawing));
        child = parent;
        child_drawing = parent_drawing;
    }
    hosts
}

/// A host geometry polygon in root space, clipped through
/// its hosts. Its own content clip is left out; an artboard's frame stays.
pub(crate) fn rendered_geometry_visible_bounds(
    component: &CoreHandle,
    polygon: [Vec2D; 4],
    spaces: &[(CoreHandle, Mat2D)],
) -> Option<Bounds> {
    let mut region = SemanticClipRegion::from_polygon(&polygon);
    let complete = walk_geometry_clips(component, spaces, |clip| {
        clip.intersect(&mut region);
        !region.is_empty()
    });
    (complete && !region.is_empty()).then(|| region.bounds())
}

pub(crate) fn rendered_geometry_contains_point(
    component: &CoreHandle,
    point: Vec2D,
    spaces: &[(CoreHandle, Mat2D)],
) -> bool {
    walk_geometry_clips(component, spaces, |clip| clip.contains(point))
}

/// Yield each rendered clip once, crossing hosts into their parent
/// artboards. Own paint precedes the owner's content clip, but stays
/// inside an artboard's frame and any clipping shapes that cover it.
/// With `stop` the walk ends, complete, after that ancestor's clips.
fn walk_rendered_clips(
    component: &CoreHandle,
    own_clip: bool,
    stop: Option<&CoreHandle>,
    mut visit: impl FnMut(Option<&CoreHandle>, RenderedClip) -> bool,
) -> bool {
    use crate::css_layout::group_opacity::{lifted_on, marked_above};
    let mut current = Some(component.clone());
    let mut visited = std::collections::HashSet::new();
    let mut applied_shapes = std::collections::HashSet::new();
    // Our layer: the artboard the walk is on, and whether a Screen's draw
    // lifts what the walk came from there above every row, which leaves out
    // the box clips above its mark of 3 (css_layout/group_opacity.rs).
    let mut lift: Option<(CoreHandle, bool)> = None;
    while let Some(owner) = current {
        if !visited.insert(owner.clone()) {
            return false;
        }
        let skip_own = !own_clip && &owner == component;
        let on = owner
            .with(|object| {
                object
                    .as_artboard()
                    .is_none()
                    .then(|| object.component_artboard_handle())
                    .flatten()
            })
            .flatten();
        // A walk with a stop reads a copy flying in place, whose lift draws
        // its entries with no Screen pass (`Artboard::draw_lift_entries`),
        // so the `Above` pass's skip doesn't apply below the copy.
        let lifted_past = stop.is_none()
            && on.is_some_and(|artboard| {
                if lift.as_ref().is_none_or(|(seen, _)| *seen != artboard) {
                    let lifted = lifted_on(&artboard, &owner);
                    lift = Some((artboard, lifted));
                }
                lift.as_ref().is_some_and(|&(_, lifted)| lifted) && !marked_above(&owner)
            });
        let Some((clip, parent, css_artboard_clip)) = owner.with_mut(|object| {
            let is_artboard = object.as_artboard().is_some();
            // A CSS artboard's record clips its content at its padding box,
            // inside its own clip (docs/CSS_LAYOUT.md, 4.2).
            let css_artboard_clip = object
                .as_artboard()
                .filter(|artboard| artboard.css_clips())
                .and_then(|artboard| artboard.base.base.render_paths_handle())
                .map(|paths| {
                    let paths = paths.borrow();
                    (paths.clip.raw_path().clone(), paths.clip.fill_rule())
                });
            let parent = object
                .component_parent_handle()
                .or_else(|| object.as_artboard().and_then(Artboard::host));
            let fallback = if let Some(artboard) = object.as_artboard() {
                artboard.clip().then(|| {
                    let origin = artboard.content_origin();
                    let bounds = Aabb::from_ltwh(
                        -origin.x,
                        -origin.y,
                        artboard.layout_width(),
                        artboard.layout_height(),
                    );
                    (bounds_corners(bounds), Some(owner.clone()))
                })
            } else if skip_own
                || lifted_past
                || (object.as_drawable().is_some() && object.drawable_is_hidden())
            {
                // A hidden box's clip is not drawn: its proxy, which saves
                // the clip, is hidden with it (`LayoutProxy::is_proxy_hidden`).
                None
            } else {
                // A CSS box clips by its computed overflow, at its padding
                // box (docs/CSS_LAYOUT.md, 4.2).
                object
                    .as_layout_component()
                    .filter(|layout| layout.clips())
                    .map(|layout| {
                        (
                            bounds_corners(layout.clip_local_bounds())
                                .map(|point| layout.shape_world_transform() * point),
                            layout.artboard_handle(),
                        )
                    })
            };
            let clip = fallback.map(|(corners, artboard)| {
                let layout = object.as_layout_component_mut().expect("layout clip owner");
                let path = if is_artboard {
                    layout.frame_clip_path()
                } else {
                    layout.clip_world_path()
                };
                let path = path.map(|path| (path.raw_path().clone(), path.fill_rule()));
                (corners, artboard, path)
            });
            (clip, parent, css_artboard_clip)
        }) else {
            return false;
        };
        if let Some((path, rule)) = css_artboard_clip.filter(|_| !skip_own) {
            if !visit(Some(&owner), RenderedClip::Path(path, rule)) {
                return false;
            }
        }
        let shapes = owner
            .with(|object| {
                // Artboard own paint precedes the drawable list's shape
                // clips. They still cover content and nested hosts.
                if skip_own && object.as_artboard().is_some() {
                    return None;
                }
                object
                    .as_drawable()
                    .map(|drawable| drawable.clipping_shapes().to_vec())
            })
            .flatten()
            .unwrap_or_default();
        for shape in shapes {
            if !applied_shapes.insert(shape.clone()) {
                continue;
            }
            let Some(clip) = shape.with_downcast_mut::<ClippingShape, _>(|shape| {
                if !shape.base.is_visible() {
                    return None;
                }
                let artboard = shape.base.artboard_handle();
                let path = shape
                    .path()
                    .map(|path| (path.raw_path().clone(), path.fill_rule()));
                Some((artboard, path))
            }) else {
                return false;
            };
            let Some((artboard, path)) = clip else {
                continue;
            };
            // A visible clip without a path suppresses drawing altogether.
            let Some((path, rule)) = path else {
                return false;
            };
            if !visit(artboard.as_ref(), RenderedClip::Path(path, rule)) {
                return false;
            }
        }
        if let Some((corners, artboard, path)) = clip {
            let clip = path.map_or_else(
                || RenderedClip::Polygon(corners),
                |(path, rule)| RenderedClip::Path(path, rule),
            );
            if !visit(artboard.as_ref(), clip) {
                return false;
            }
        }
        if stop == Some(&owner) {
            return true;
        }
        current = parent;
    }
    true
}

fn bounds_corners(bounds: Aabb) -> [Vec2D; 4] {
    [
        Vec2D::new(bounds.min_x, bounds.min_y),
        Vec2D::new(bounds.max_x, bounds.min_y),
        Vec2D::new(bounds.max_x, bounds.max_y),
        Vec2D::new(bounds.min_x, bounds.max_y),
    ]
}

fn polygon_has_area(polygon: &[Vec2D]) -> bool {
    let twice_area: f32 = polygon
        .iter()
        .zip(polygon.iter().cycle().skip(1))
        .take(polygon.len())
        .map(|(a, b)| a.x * b.y - a.y * b.x)
        .sum();
    twice_area.is_finite() && twice_area != 0.0
}

fn try_node_world_bounds(component: &CoreHandle) -> Option<Bounds> {
    // Upstream filters non-Node descendants before reading their bounds.
    // In Rust this also avoids borrowing the active SemanticData callback owner.
    if !component.is_type_of(NodeBase::TYPE_KEY) {
        return None;
    }
    component.with(|object| {
        let node = object.as_node()?;
        let local = object.semantic_provider_local_bounds()?;
        if local.is_empty_or_nan() {
            return None;
        }
        let world = node.world_transform().map_bounding_box(local);
        if world.is_empty_or_nan() {
            return None;
        }
        Some(Bounds {
            min_x: world.min_x,
            min_y: world.min_y,
            max_x: world.max_x,
            max_y: world.max_y,
        })
    })?
}

/// Native upstream bounds in the outermost artboard's coordinate space.
/// Rendered clipping and host frame-origin projection are separate operations.
pub fn semantic_bounds(component: Option<&CoreHandle>) -> Bounds {
    let Some(component) = component.filter(|component| component.is_type_of(NodeBase::TYPE_KEY))
    else {
        return Bounds::default();
    };
    let (point, artboard) = component
        .with(|object| {
            let node = object.as_node().expect("Node owner");
            (
                Vec2D::new(node.world_transform()[4], node.world_transform()[5]),
                node.artboard_handle(),
            )
        })
        .expect("live Node owner");
    if let Some(bounds) = try_node_world_bounds(component) {
        return artboard
            .as_ref()
            .map_or(bounds, |artboard| root_transform_aabb(artboard, bounds));
    }
    if component.is_type_of(ContainerComponentBase::TYPE_KEY) {
        let mut merged = Bounds::for_expansion();
        let mut has_descendant_bounds = false;
        crate::mechanical_port::source::container_component::ContainerComponent::for_each_child(
            component,
            |child| {
                if let Some(bounds) = try_node_world_bounds(&child) {
                    merged.expand((bounds.min_x, bounds.min_y));
                    merged.expand((bounds.max_x, bounds.max_y));
                    has_descendant_bounds = true;
                }
                true
            },
        );
        if has_descendant_bounds {
            return artboard
                .as_ref()
                .map_or(merged, |artboard| root_transform_aabb(artboard, merged));
        }
    }
    let point = artboard.as_ref().map_or(point, |artboard| {
        artboard
            .with_downcast_mut::<Artboard, _>(|artboard| artboard.root_transform(point))
            .expect("live Artboard owner")
    });
    Bounds {
        min_x: point.x,
        min_y: point.y,
        max_x: point.x,
        max_y: point.y,
    }
}

/// Host-only visible geometry, including rendered clipping and frame origins.
/// This is not the native SemanticProvider::semanticBounds contract.
pub fn rendered_geometry_bounds(component: Option<&CoreHandle>) -> Bounds {
    let Some(component) = component else {
        return Bounds::default();
    };
    let geometry = semantic_geometry(component);
    if !geometry.is_empty() {
        let mut result = Bounds::for_expansion();
        for (owner, polygon) in geometry {
            let visible = clip_to_rendered_ancestors(&owner, polygon.to_vec());
            if !visible.is_empty() {
                let bounds = visible.bounds();
                result.expand((bounds.min_x, bounds.min_y));
                result.expand((bounds.max_x, bounds.max_y));
            }
        }
        return result;
    }
    // Nodes without rectangular geometry retain the existing point fallback.
    let Some((point, artboard)) = component
        .with(|object| {
            let node = object.as_node()?;
            Some((
                Vec2D::new(node.world_transform()[4], node.world_transform()[5]),
                node.artboard_handle(),
            ))
        })
        .flatten()
    else {
        return Bounds::default();
    };
    let bounds = Bounds {
        min_x: point.x,
        min_y: point.y,
        max_x: point.x,
        max_y: point.y,
    };
    let Some(artboard) = artboard else {
        return bounds;
    };
    let Some(points) = artboard.with_downcast_mut::<Artboard, _>(|artboard| {
        [point; 4].map(|point| artboard.semantic_root_transform(point))
    }) else {
        return bounds;
    };
    let mut result = Bounds::for_expansion();
    for point in points {
        result.expand((point.x, point.y));
    }
    result
}

/// Test rendered geometry against a root-artboard-space viewport, preserving
/// clip contours and holes rather than intersecting only their bounding boxes.
/// This does not depend on an image or video frame having been decoded.
pub fn rendered_geometry_intersects_viewport(
    component: &CoreHandle,
    viewport: Bounds,
) -> Result<bool, SemanticGeometryError> {
    rendered_geometry_intersects_host_clip(component, viewport, None)
}

/// Intersect scene geometry with an additional host-owned clip in root space.
/// The host must provide the same path and fill rule used while drawing.
pub fn rendered_geometry_intersects_host_clip(
    component: &CoreHandle,
    viewport: Bounds,
    host_clip: Option<(
        &crate::source::math::raw_path::RawPath,
        nuxie_render_api::FillRule,
    )>,
) -> Result<bool, SemanticGeometryError> {
    if ![
        viewport.min_x,
        viewport.min_y,
        viewport.max_x,
        viewport.max_y,
    ]
    .iter()
    .all(|value| value.is_finite())
    {
        return Err(SemanticGeometryError::InvalidPath);
    }
    if viewport.is_empty_or_nan() || !source_ancestors_are_visible(component, None) {
        return Ok(false);
    }
    let corners = [
        Vec2D::new(viewport.min_x, viewport.min_y),
        Vec2D::new(viewport.max_x, viewport.min_y),
        Vec2D::new(viewport.max_x, viewport.max_y),
        Vec2D::new(viewport.min_x, viewport.max_y),
    ];
    let mesh = component
        .with_downcast::<crate::video::Video, _>(|video| video.image().mesh())
        .flatten();
    let geometry = if let Some(mesh) = mesh {
        let triangles = mesh
            .with_downcast::<crate::source::shapes::mesh::Mesh, _>(|mesh| {
                Some((mesh.rendered_triangles()?, mesh.base.artboard_handle()?))
            })
            .flatten()
            .ok_or(SemanticGeometryError::InvalidPath)?;
        let (triangles, artboard) = triangles;
        artboard
            .with_downcast_mut::<Artboard, _>(|artboard| {
                triangles
                    .into_iter()
                    .map(|triangle| {
                        (
                            component.clone(),
                            triangle
                                .into_iter()
                                .map(|point| artboard.semantic_root_transform(point))
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .ok_or(SemanticGeometryError::InvalidPath)?
    } else {
        semantic_geometry(component)
            .into_iter()
            .map(|(owner, polygon)| (owner, polygon.to_vec()))
            .collect()
    };
    for (owner, polygon) in geometry {
        if !polygon
            .iter()
            .all(|point| point.x.is_finite() && point.y.is_finite())
        {
            return Err(SemanticGeometryError::InvalidPath);
        }
        let mut region = clip_to_rendered_ancestors(&owner, polygon);
        region.status()?;
        region.intersect_polygon(&corners);
        if let Some((path, fill_rule)) = host_clip {
            region.intersect_path(path, fill_rule);
            region.status()?;
        }
        if !region.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn node_root_polygon(component: &CoreHandle) -> Option<[Vec2D; 4]> {
    if !component.is_type_of(NodeBase::TYPE_KEY) {
        return None;
    }
    let (local_bounds, transform, artboard) = component.with(|object| {
        let node = object.as_node()?;
        Some((
            object.semantic_provider_local_bounds()?,
            node.world_transform(),
            node.artboard_handle(),
        ))
    })??;
    if local_bounds.is_empty_or_nan() {
        return None;
    }
    let mut polygon = bounds_corners(local_bounds).map(|point| transform * point);
    if let Some(artboard) = artboard {
        polygon = artboard.with_downcast_mut::<Artboard, _>(|artboard| {
            polygon.map(|point| artboard.semantic_root_transform(point))
        })?;
    }
    polygon_has_area(&polygon).then_some(polygon)
}

/// Whether this node has a box of its own on screen.
pub(crate) fn node_has_area(component: &CoreHandle) -> bool {
    node_root_polygon(component).is_some()
}

fn semantic_geometry(component: &CoreHandle) -> Vec<(CoreHandle, [Vec2D; 4])> {
    if let Some(polygon) = node_root_polygon(component) {
        return vec![(component.clone(), polygon)];
    }
    let mut geometry = Vec::new();
    collect_descendant_geometry(component, &mut geometry);
    geometry
}

fn collect_descendant_geometry(
    component: &CoreHandle,
    geometry: &mut Vec<(CoreHandle, [Vec2D; 4])>,
) {
    if !component.is_type_of(ContainerComponentBase::TYPE_KEY) {
        return;
    }
    let children = component
        .with(|object| {
            object
                .as_container_component()
                .map(|container| container.children().to_vec())
        })
        .flatten()
        .unwrap_or_default();
    for child in children {
        if let Some(polygon) = node_root_polygon(&child) {
            geometry.push((child.clone(), polygon));
        }
        collect_descendant_geometry(&child, geometry);
    }
}

/// Reject incomplete geometry before exposing a semantic capture. Include
/// excluded nodes: an over-budget clip must not masquerade as a hidden control.
pub fn validate_semantic_geometry(root: &CoreHandle) -> Result<(), SemanticGeometryError> {
    let mut pending = vec![root.clone()];
    let mut visited = std::collections::HashSet::new();
    while let Some(handle) = pending.pop() {
        if !visited.insert(handle.clone()) {
            continue;
        }
        let parent = handle
            .with(|object| {
                append_semantic_children(object, &mut pending);
                object
                    .as_semantic_data()
                    .filter(|data| data.has_semantic_node())
                    .and_then(|_| object.component_parent_handle())
            })
            .flatten();
        if let Some(parent) = parent {
            for (owner, polygon) in semantic_geometry(&parent) {
                clip_to_rendered_ancestors(&owner, polygon.to_vec()).status()?;
            }
        }
    }
    Ok(())
}

fn append_semantic_children(
    object: &dyn crate::mechanical_port::source::core::CoreObject,
    pending: &mut Vec<CoreHandle>,
) {
    if let Some(container) = object.as_container_component() {
        pending.extend_from_slice(container.children());
    }
    // Nuxie per-row membership also bounds geometry validation.
    for instance in crate::hosted_scene::active_instances(object) {
        #[cfg(feature = "test-support")]
        crate::hosted_scene::record_walk(crate::hosted_scene::Walk::SemanticValidation);
        pending.push(instance.core_handle());
    }
}
