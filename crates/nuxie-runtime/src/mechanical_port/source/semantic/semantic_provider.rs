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
use crate::page_player::ClipLayer;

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
    let geometry = semantic_geometry(component);
    let mut clipped = !geometry.is_empty();
    for (owner, polygon) in geometry {
        let region = clip_to_rendered_ancestors(&owner, polygon.to_vec());
        region.status()?;
        clipped &= region.is_empty();
    }
    Ok(clipped)
}

/// `polygon`, in the root's space, cut by every clip `component` draws
/// under, its own included.
fn clip_to_rendered_ancestors(component: &CoreHandle, polygon: Vec<Vec2D>) -> SemanticClipRegion {
    let mut region = SemanticClipRegion::from_polygon(&polygon);
    let complete = walk_drawn_clips(component, true, None, false, |clip, _| {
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
    /// The outline of the flight's zoom clip, in the root's space as drawn,
    /// and the layer it is drawn from.
    pub(crate) zoom: Option<(RawPath, ClipLayer)>,
    /// The upper Screen: the lift draws as its content, under its own clips
    /// and its page's.
    pub(crate) upper: CoreHandle,
}

/// Yields each clip `component` draws under, in the root's space as drawn,
/// in the draw's order. At rest: every clip from `component` to the root.
/// Under `flight`: the clips from `component` up to and including the copy,
/// through the flight's pose; then the zoom clip; then the upper Screen's
/// own clips and every clip above it. With `shapes`, each comes with the
/// shape it is drawn from (`ClipShape`), its space taken to the root's the
/// same way. False when `visit` stops the walk or a clip can't be read.
fn walk_drawn_clips(
    component: &CoreHandle,
    own_clip: bool,
    flight: Option<&IslandFlight>,
    shapes: bool,
    mut visit: impl FnMut(RenderedClip, Option<ClipShape>) -> bool,
) -> bool {
    let pose = flight.map(|flight| flight.pose);
    let mut to_root_space = |artboard: Option<&CoreHandle>,
                             clip: RenderedClip,
                             shape: Option<ClipShape>,
                             pose: Option<Mat2D>| {
        let (clip, shape) = match artboard {
            Some(artboard) => {
                let Some(clip) = artboard.with_downcast_mut::<Artboard, _>(|artboard| {
                    clip.mapped(|point| artboard.semantic_root_transform(point))
                }) else {
                    return false;
                };
                let shape = match shape {
                    Some(ClipShape::Layer(layer)) => {
                        let Some(space) = to_root(artboard, layer.space) else {
                            return false;
                        };
                        Some(ClipShape::Layer(ClipLayer { space, ..layer }))
                    }
                    shape => shape,
                };
                (clip, shape)
            }
            None => (clip, shape),
        };
        match pose {
            Some(pose) => visit(
                clip.mapped(|point| pose * point),
                shape.map(|shape| match shape {
                    ClipShape::Layer(layer) => ClipShape::Layer(ClipLayer {
                        space: pose * layer.space,
                        ..layer
                    }),
                    ClipShape::Other => ClipShape::Other,
                }),
            ),
            None => visit(clip, shape),
        }
    };
    if !walk_rendered_clips(
        component,
        own_clip,
        flight.map(|flight| ClipStop::Node(&flight.copy)),
        if flight.is_some() {
            AboveClipSkip::None
        } else {
            AboveClipSkip::Inferred
        },
        shapes,
        |artboard, clip, shape| to_root_space(artboard, clip, shape, pose),
    ) {
        return false;
    }
    let Some(flight) = flight else {
        return true;
    };
    if let Some((zoom, layer)) = &flight.zoom
        && !to_root_space(
            None,
            RenderedClip::Path(zoom.clone(), nuxie_render_api::FillRule::NonZero),
            shapes.then_some(ClipShape::Layer(*layer)),
            None,
        )
    {
        return false;
    }
    walk_rendered_clips(
        &flight.upper,
        true,
        None,
        AboveClipSkip::Inferred,
        shapes,
        |artboard, clip, shape| to_root_space(artboard, clip, shape, None),
    )
}

/// Test support: one clip `walk_drawn_clips` yields for an island, in the
/// root's space as drawn, for tests that hold the island read to the draw.
#[cfg(any(test, feature = "test-support"))]
pub struct DrawnClip(RenderedClip);

#[cfg(any(test, feature = "test-support"))]
impl DrawnClip {
    /// Its outline's points: its path's, or its polygon's corners.
    pub fn points(&self) -> Vec<Vec2D> {
        match &self.0 {
            RenderedClip::Path(path, _) => path.points().to_vec(),
            RenderedClip::Polygon(corners) => corners.to_vec(),
        }
    }

    /// Whether `point`, in the root's space, is inside it, as the island
    /// read's path test asks.
    pub fn contains(&self, point: Vec2D) -> bool {
        self.0.contains(point)
    }
}

/// Test support: the clips `component` draws under, as `island_clip_walk` walks
/// them, in the walk's order (innermost first).
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn island_drawn_clips(
    component: &CoreHandle,
    flight: Option<&IslandFlight>,
) -> Vec<DrawnClip> {
    let mut clips = Vec::new();
    walk_drawn_clips(component, false, flight, false, |clip, _| {
        clips.push(DrawnClip(clip));
        true
    });
    clips
}

/// `world`, in `board`'s drawing space, in the root artboard's space.
pub(crate) fn to_root(board: &CoreHandle, world: Mat2D) -> Option<Mat2D> {
    board.with_downcast_mut::<Artboard, _>(|board| {
        if let Some(root) = board.semantic_root_matrix() {
            return root * world;
        }
        // A host callback maps the root: only points can be read.
        let origin = board.semantic_root_transform(world * Vec2D::new(0.0, 0.0));
        let x = board.semantic_root_transform(world * Vec2D::new(1.0, 0.0)) - origin;
        let y = board.semantic_root_transform(world * Vec2D::new(0.0, 1.0)) - origin;
        Mat2D::new(x.x, x.y, y.x, y.y, origin.x, origin.y)
    })
}

/// The shape a clip is drawn from, in its owner's space.
#[derive(Clone, Copy, Debug)]
enum ClipShape {
    /// A rectangle with rounded corners, from the function that builds the
    /// clip's path.
    Layer(ClipLayer),
    /// Another shape: a Rive clipping shape with curves, or of straight
    /// lines that form no parallelogram, or a Rive box whose corner turns
    /// inward.
    Other,
}

/// What clips a box, for a host laying a platform view over it.
pub(crate) enum IslandClips {
    /// Each clip it draws under, outermost first, one layer per clip.
    Layers(Vec<ClipLayer>),
    /// A clip is no rectangle with rounded corners.
    NotRounded,
    /// A clip can't be read, such as one with no path, which draws nothing:
    /// the box is clipped away.
    Incomplete,
}

/// What one walk over the clips a box draws under reads, for a host laying
/// a platform view over it (page_player/island.rs).
pub(crate) struct IslandClipWalk {
    /// Whether the clips cut away every point of the box's own outline, as
    /// `semantic_clipped_away` asks without the box's own clip; the
    /// geometry error a clip's path raised when cutting it. False for a box
    /// with no area of its own, which shows nothing to cut.
    pub(crate) clipped_away: Result<bool, SemanticGeometryError>,
    pub(crate) clips: IslandClips,
}

/// The clips `component` draws under, in one walk from it to the root
/// (`walk_drawn_clips`), each as the shape the draw builds its path from.
/// Each clip cuts the box's outline while any of it is left, and each is
/// read as a rounded rectangle or not; the walk stops once nothing is left
/// and a clip that is not one has been seen. Its own overflow clip is left
/// out: that clips what is inside the box, not the box. Under `flight`, the
/// box's outline is posed as the flight draws it, and the clips are those
/// the flight draws it under.
pub(crate) fn island_clip_walk(
    component: &CoreHandle,
    flight: Option<&IslandFlight>,
) -> IslandClipWalk {
    let mut region = node_root_polygon(component).map(|mut polygon| {
        if let Some(flight) = flight {
            for point in &mut polygon {
                *point = flight.pose * *point;
            }
        }
        SemanticClipRegion::from_polygon(&polygon)
    });
    let mut layers = Vec::new();
    let mut rounded = true;
    let complete = walk_drawn_clips(component, false, flight, true, |clip, shape| {
        if let Some(region) = region.as_mut().filter(|region| !region.is_empty()) {
            clip.intersect(region);
        }
        match shape {
            Some(ClipShape::Layer(layer)) => layers.push(layer),
            _ => rounded = false,
        }
        rounded || region.as_ref().is_some_and(|region| !region.is_empty())
    });
    let clipped_away = match &region {
        None => Ok(false),
        // A walk that could not finish draws nothing of the box.
        Some(region) if !complete && !region.is_empty() => Ok(true),
        Some(region) => region.status().map(|()| region.is_empty()),
    };
    let clips = if !rounded {
        IslandClips::NotRounded
    } else if !complete {
        IslandClips::Incomplete
    } else {
        layers.reverse();
        IslandClips::Layers(layers)
    };
    IslandClipWalk {
        clipped_away,
        clips,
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
            Self::Path(..) => self.straight_points().and_then(polygon_rect),
        }
    }

    /// A path's points, when it is one contour of straight lines.
    fn straight_points(&self) -> Option<&[Vec2D]> {
        let Self::Path(path, _) = self else {
            return None;
        };
        let verbs = path.verbs();
        let straight = verbs.first() == Some(&PathVerb::Move)
            && verbs.iter().enumerate().skip(1).all(|(index, verb)| {
                *verb == PathVerb::Line || (*verb == PathVerb::Close && index == verbs.len() - 1)
            });
        straight.then(|| path.points())
    }

    /// The layer this clip is when it is a path of four straight corners
    /// that form a parallelogram, such as a turned rectangle: under the
    /// space whose origin is its first corner and whose axes run along its
    /// first and last edges, the rectangle (0, 0) to the two edges'
    /// lengths.
    fn parallelogram(&self) -> Option<ClipLayer> {
        let points = self.straight_points()?;
        let mut corners: Vec<Vec2D> = Vec::with_capacity(5);
        for &point in points {
            if corners.last() != Some(&point) {
                corners.push(point);
            }
        }
        if corners.len() > 1 && corners.first() == corners.last() {
            corners.pop();
        }
        let [origin, second, third, fourth] = corners[..] else {
            return None;
        };
        let (x, y) = (second - origin, fourth - origin);
        let (width, height) = (x.length(), y.length());
        let far = origin + x + y;
        let tolerance = 1.0e-4 * width.max(height);
        let closes = (far.x - third.x).abs() <= tolerance && (far.y - third.y).abs() <= tolerance;
        // Two edges along one line enclose no area.
        if !closes || !(Vec2D::cross(x, y).abs() > 0.0) || !width.is_finite() || !height.is_finite()
        {
            return None;
        }
        Some(layer(
            Mat2D::new(
                x.x / width,
                x.y / width,
                y.x / height,
                y.y / height,
                origin.x,
                origin.y,
            ),
            Aabb::new(0.0, 0.0, width, height),
            (true, true),
            [Vec2D::default(); 4],
        ))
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
    visit: impl FnMut(RenderedClip) -> bool,
) -> bool {
    walk_geometry_clips_to(component, spaces, None, AboveClipSkip::Inferred, visit)
}

fn walk_geometry_clips_to(
    component: &CoreHandle,
    spaces: &[(CoreHandle, Mat2D)],
    stop: Option<ClipStop<'_>>,
    above: AboveClipSkip,
    mut visit: impl FnMut(RenderedClip) -> bool,
) -> bool {
    let mut hosts = None;
    let map_space = |artboard: &CoreHandle, hosts: &mut Option<Vec<(CoreHandle, Mat2D)>>| {
        let find = |spaces: &[(CoreHandle, Mat2D)]| {
            spaces
                .iter()
                .find(|(owner, _)| owner == artboard)
                .map(|(_, transform)| *transform)
        };
        find(spaces).or_else(|| find(hosts.get_or_insert_with(|| host_spaces(spaces))))
    };
    let complete =
        walk_rendered_clips(component, false, stop, above, false, |artboard, clip, _| {
            let clip = if let Some(artboard) = artboard {
                let Some(transform) = map_space(artboard, &mut hosts) else {
                    return false;
                };
                clip.mapped(|point| transform * point)
            } else {
                clip
            };
            visit(clip)
        });
    if !complete {
        return false;
    }
    if let Some(ClipStop::Raster(raster)) = stop {
        let Some(transform) = map_space(&raster.artboard, &mut hosts) else {
            return false;
        };
        let corners = bounds_corners(raster.bounds).map(|point| transform * point);
        if !visit(RenderedClip::Polygon(corners)) {
            return false;
        }
    }
    true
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
                if artboard.active_raster().is_some() {
                    return None;
                }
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

/// The clip in force where `component` draws, as a bound in its artboard's
/// drawing space: the clips on the renderer above `component`
/// (`walk_rendered_clips`, its own content clip left out, an artboard's frame
/// kept, crossing hosts up to `stop`), each by the bound of its path or
/// polygon, and those bounds joined where they overlap. `stop` names where the
/// climb ends (a flight's copy root, a kept offscreen raster, or the root
/// surface), and `AboveClipSkip::ActivePass` reads independently from each
/// artboard whether `draw_lifted` is currently executing `ScreenPassKind::Above`
/// on it. A bound holds every pixel its clip lets through, so nothing outside
/// it draws. None when the walk can't finish or nothing bounds both axes: an
/// axis a clip leaves open reaches `clip_local_bounds`'s far edge.
pub(crate) fn clip_in_force(component: &CoreHandle, stop: Option<ClipStop<'_>>) -> Option<Aabb> {
    const OPEN: f32 = 1.0e6;
    let artboard = component
        .with(|object| object.component_artboard_handle())
        .flatten()?;
    let mut bound: Option<Aabb> = None;
    let complete = walk_geometry_clips_to(
        component,
        &[(artboard, Mat2D::identity())],
        stop,
        AboveClipSkip::ActivePass,
        |clip| {
            let next = match &clip {
                RenderedClip::Path(path, _) => path.bounds(),
                RenderedClip::Polygon(corners) => {
                    let mut bound = Aabb::new(f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                    for corner in corners {
                        bound = Aabb::new(
                            bound.left().min(corner.x),
                            bound.top().min(corner.y),
                            bound.right().max(corner.x),
                            bound.bottom().max(corner.y),
                        );
                    }
                    bound
                }
            };
            bound = Some(bound.map_or(next, |bound| {
                Aabb::new(
                    bound.left().max(next.left()),
                    bound.top().max(next.top()),
                    bound.right().min(next.right()),
                    bound.bottom().min(next.bottom()),
                )
            }));
            true
        },
    );
    let bound = bound.filter(|_| complete)?;
    (bound.left() > -OPEN && bound.top() > -OPEN && bound.right() < OPEN && bound.bottom() < OPEN)
        .then_some(bound)
}

pub(crate) fn rendered_geometry_contains_point(
    component: &CoreHandle,
    point: Vec2D,
    spaces: &[(CoreHandle, Mat2D)],
) -> bool {
    walk_geometry_clips(component, spaces, |clip| clip.contains(point))
}

#[derive(Clone, Copy)]
pub(crate) enum ClipStop<'a> {
    /// Stop after this node's clips (a lifted flight's copy root).
    Node(&'a CoreHandle),
    /// Stop at the active kept raster's artboard, including only the clips on
    /// that artboard that actually run on the raster's renderer.
    Raster(&'a crate::source::artboard::ActiveRaster),
}

/// Whether a Screen's `Above` pass skips ancestor box clips (`!marked_above`)
/// during this walk, independent of where the climb ends (`ClipStop`).
#[derive(Clone, Copy)]
enum AboveClipSkip {
    /// No Screen `Above` pass skips ancestor box clips (for example, walking
    /// below a flight's copy root, which `draw_lift_entries` draws with no
    /// Screen pass).
    None,
    /// Live draw (`clip_in_force`): read directly from each artboard whether
    /// `draw_lifted` is currently executing `ScreenPassKind::Above` on it.
    ActivePass,
    /// Offline query (`walk_drawn_clips`, `walk_geometry_clips`): infer
    /// whether a plain draw lifts the node into `Above` (`lifted_on`).
    Inferred,
}

/// Yield each rendered clip once, crossing hosts into their parent
/// artboards. Own paint precedes the owner's content clip, but stays
/// inside an artboard's frame and any clipping shapes that cover it.
/// With `stop` the walk ends, complete, after that boundary; `above` decides
/// independently whether an `Above` pass skips ancestor box clips. With
/// `shapes`, each clip comes with the shape its path is built from, in the
/// same artboard's drawing space.
fn walk_rendered_clips(
    component: &CoreHandle,
    own_clip: bool,
    stop: Option<ClipStop<'_>>,
    above: AboveClipSkip,
    shapes: bool,
    mut visit: impl FnMut(Option<&CoreHandle>, RenderedClip, Option<ClipShape>) -> bool,
) -> bool {
    use crate::css_layout::group_opacity::{lifted_on, marked_above};
    let mut current = Some(component.clone());
    let mut visited = std::collections::HashSet::new();
    let mut applied_shapes = std::collections::HashSet::new();
    let stop_node_artboard = match stop {
        Some(ClipStop::Node(node)) => node
            .with(|object| object.component_artboard_handle())
            .flatten(),
        _ => None,
    };
    // Our layer: the artboard the walk is on, and whether a Screen's `Above`
    // pass skips ancestor box clips above its mark of 3 on that artboard.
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
        let lifted_past = match above {
            AboveClipSkip::None => false,
            AboveClipSkip::ActivePass => on.as_ref().is_some_and(|artboard| {
                if lift.as_ref().is_none_or(|(seen, _)| seen != artboard) {
                    let active = artboard
                        .with_downcast::<Artboard, _>(Artboard::drawing_above)
                        .unwrap_or(false);
                    lift = Some((artboard.clone(), active));
                }
                lift.as_ref().is_some_and(|&(_, active)| active) && !marked_above(&owner)
            }),
            AboveClipSkip::Inferred => on.as_ref().is_some_and(|artboard| {
                if lift.as_ref().is_none_or(|(seen, _)| seen != artboard) {
                    let lifted = lifted_on(artboard, &owner);
                    lift = Some((artboard.clone(), lifted));
                }
                lift.as_ref().is_some_and(|&(_, lifted)| lifted) && !marked_above(&owner)
            }),
        };
        let outside_raster_artboard_clips = matches!(
            stop,
            Some(ClipStop::Raster(raster))
                if raster.artboard == owner && !raster.includes_artboard_clips()
        );
        let outside_raster_layout_clip = matches!(
            stop,
            Some(ClipStop::Raster(raster))
                if on.as_ref() == Some(&raster.artboard) && !raster.includes_layout_clip(&owner)
        );
        let Some((clip, parent, css_artboard_clip)) = owner.with_mut(|object| {
            let is_artboard = object.as_artboard().is_some();
            // A CSS artboard's record clips its content at its padding box,
            // inside its own clip (docs/CSS_LAYOUT.md, 4.2).
            let css_artboard_clip = (!outside_raster_artboard_clips)
                .then(|| {
                    object
                        .as_artboard()
                        .filter(|artboard| artboard.css_clips())
                        .and_then(|artboard| {
                            let paths = artboard.base.base.render_paths_handle()?;
                            let paths = paths.borrow();
                            let shape = shapes.then(|| {
                                match artboard.artboard_clip_shapes().css_clip.flatten() {
                                    Some((rect, radii, bounded)) => ClipShape::Layer(layer(
                                        Mat2D::identity(),
                                        rect,
                                        bounded,
                                        radii,
                                    )),
                                    None => ClipShape::Other,
                                }
                            });
                            Some((paths.clip.raw_path().clone(), paths.clip.fill_rule(), shape))
                        })
                })
                .flatten();
            let parent = object
                .component_parent_handle()
                .or_else(|| object.as_artboard().and_then(Artboard::host));
            let fallback = if let Some(artboard) = object.as_artboard() {
                (!outside_raster_artboard_clips && artboard.clip()).then(|| {
                    let origin = artboard.content_origin();
                    let bounds = Aabb::from_ltwh(
                        -origin.x,
                        -origin.y,
                        artboard.layout_width(),
                        artboard.layout_height(),
                    );
                    let shapes = shapes.then(|| {
                        let frame = artboard.artboard_clip_shapes().frame();
                        (
                            square(Mat2D::identity(), bounds),
                            ClipShape::Layer(layer(
                                Mat2D::identity(),
                                frame.0,
                                (true, true),
                                frame.1.unwrap_or_default(),
                            )),
                        )
                    });
                    (bounds_corners(bounds), Some(owner.clone()), shapes, true)
                })
            } else if skip_own
                || lifted_past
                || outside_raster_layout_clip
                || (object.as_drawable().is_some()
                    && object.drawable_is_hidden()
                    && !object.as_layout_component().is_some_and(
                        crate::mechanical_port::source::layout_component::LayoutComponent::keeps_scope_hidden,
                    ))
            {
                // A hidden box's clip is not drawn: its proxy, which saves
                // the clip, is hidden with it (`LayoutProxy::is_proxy_hidden`).
                // A box at `visibility: hidden` keeps it for what it holds
                // (`LayoutComponent::keeps_scope_hidden`).
                None
            } else {
                // A CSS box clips by its computed overflow, at its padding
                // box (docs/CSS_LAYOUT.md, 4.2).
                object
                    .as_layout_component()
                    .filter(|layout| layout.clips())
                    .map(|layout| {
                        let world = layout.shape_world_transform();
                        (
                            bounds_corners(layout.clip_local_bounds()).map(|point| world * point),
                            layout.artboard_handle(),
                            shapes.then(|| box_clip_shapes(layout, world)),
                            true,
                        )
                    })
            };
            let clip = fallback.map(|(corners, artboard, shapes, use_path)| {
                let layout = object.as_layout_component_mut().expect("layout clip owner");
                let path = if !use_path {
                    None
                } else if is_artboard {
                    layout.frame_clip_path()
                } else {
                    layout.clip_world_path()
                };
                let path = path.map(|path| (path.raw_path().clone(), path.fill_rule()));
                // The shape of the path when there is one, else of the
                // polygon drawn in its place.
                let shape =
                    shapes.map(|(polygon, drawn)| if path.is_some() { drawn } else { polygon });
                (corners, artboard, path, shape)
            });
            (clip, parent, css_artboard_clip)
        }) else {
            return false;
        };
        if let Some((path, rule, shape)) = css_artboard_clip.filter(|_| !skip_own) {
            if !visit(Some(&owner), RenderedClip::Path(path, rule), shape) {
                return false;
            }
        }
        let clipping = owner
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
        for shape in clipping {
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
            match stop {
                Some(ClipStop::Raster(raster))
                    if artboard.as_ref() == Some(&raster.artboard)
                        && !raster.includes_clipping_shape(&shape) =>
                {
                    continue;
                }
                Some(ClipStop::Node(node)) => {
                    if let Some(root) = stop_node_artboard.as_ref()
                        && artboard.as_ref() == Some(root)
                        && !crate::css_layout::lift::under_copy(&shape, node, root)
                    {
                        continue;
                    }
                }
                _ => {}
            }
            // A visible clip without a path suppresses drawing altogether.
            let Some((path, rule)) = path else {
                return false;
            };
            let clip = RenderedClip::Path(path, rule);
            // A Rive clipping shape is a layer only when its path is a
            // rectangle in its artboard's drawing space: upright, in that
            // space, or four straight corners forming a parallelogram,
            // such as a turned one, in a space along its edges.
            let shape = shapes.then(|| match clip.axis_aligned_rect() {
                Some(rect) => ClipShape::Layer(ClipLayer {
                    space: Mat2D::identity(),
                    rect,
                    bounded: (true, true),
                    radii: Default::default(),
                }),
                None => clip
                    .parallelogram()
                    .map_or(ClipShape::Other, ClipShape::Layer),
            });
            if !visit(artboard.as_ref(), clip, shape) {
                return false;
            }
        }
        if let Some((corners, artboard, path, shape)) = clip {
            let clip = path.map_or_else(
                || RenderedClip::Polygon(corners),
                |(path, rule)| RenderedClip::Path(path, rule),
            );
            if !visit(artboard.as_ref(), clip, shape) {
                return false;
            }
        }
        if match stop {
            Some(ClipStop::Node(node)) => node == &owner,
            Some(ClipStop::Raster(raster)) => raster.artboard == owner,
            None => false,
        } {
            return true;
        }
        current = parent;
    }
    true
}

/// A layer in `space`: `rect` on its bounded axes, an unbounded axis's
/// edges written as 0, and `radii` only when both axes are bounded.
fn layer(space: Mat2D, rect: Aabb, bounded: (bool, bool), radii: [Vec2D; 4]) -> ClipLayer {
    let (x, y) = bounded;
    ClipLayer {
        space,
        rect: Bounds {
            min_x: if x { rect.min_x } else { 0.0 },
            min_y: if y { rect.min_y } else { 0.0 },
            max_x: if x { rect.max_x } else { 0.0 },
            max_y: if y { rect.max_y } else { 0.0 },
        },
        bounded,
        radii: if x && y { radii } else { [Vec2D::default(); 4] },
    }
}

/// A plain rectangle in `space`, bounded on both axes.
fn square(space: Mat2D, rect: Aabb) -> ClipShape {
    ClipShape::Layer(layer(space, rect, (true, true), [Vec2D::default(); 4]))
}

/// The shapes of a box's clip, in its artboard's drawing space: the polygon
/// drawn when it has no path (`clip_local_bounds` on its clipped axes),
/// then its path's: in CSS mode the overflow clip (`overflow_clip_shape`,
/// as `update_css_render_path` builds `paths.clip`), and in Rive mode its
/// own rounded box (`rive_box_clip_shape`, as `update_render_path` builds
/// `paths.world`), each under `world`.
fn box_clip_shapes(
    layout: &crate::mechanical_port::source::layout_component::LayoutComponent,
    world: Mat2D,
) -> (ClipShape, ClipShape) {
    use crate::mechanical_port::source::shapes::path::Path;
    let geometry = layout.css_box_geometry();
    let polygon = match geometry {
        Some(_) => ClipShape::Layer(layer(
            world,
            layout.clip_local_bounds(),
            layout.clipped_axes(),
            [Vec2D::default(); 4],
        )),
        None => square(world, layout.clip_local_bounds()),
    };
    let drawn = if layout.is_css_mode() {
        geometry
            .and_then(|geometry| {
                crate::css_layout::paint::overflow_clip_shape(
                    geometry.padding,
                    geometry.inner,
                    layout.clipped_axes(),
                )
            })
            .map_or(ClipShape::Other, |(rect, radii, bounded)| {
                ClipShape::Layer(layer(world, rect, bounded, radii))
            })
    } else {
        let (rect, authored) = layout.rive_box_clip_shape();
        let mut radii = [Vec2D::default(); 4];
        let mut inward = false;
        for (radius, authored) in radii.iter_mut().zip(authored) {
            if authored != 0.0 {
                let (size, turned) = Path::rounded_rect_radius(rect, authored);
                inward |= turned;
                *radius = Vec2D::new(size, size);
            }
        }
        if inward {
            ClipShape::Other
        } else {
            ClipShape::Layer(layer(world, rect, (true, true), radii))
        }
    };
    (polygon, drawn)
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
