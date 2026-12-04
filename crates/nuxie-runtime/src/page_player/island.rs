//! Where a host places a platform view over a box: the box's frame and
//! content box, the matrix that takes them to the root artboard's space,
//! whether it shows, how opaque it is and the clips it draws under, read
//! from the settled scene.
//!
//! A box under a copy that flies in place is read from the flight's pose:
//! the copy's matrix and opacity, and the clips the flight draws the copy
//! under: those inside the copy, the flight's own zoom clip, and the upper
//! Screen's own and its page's, since the copy draws above its ancestors'
//! clips (css_layout/lift.rs).
use super::driver::{SceneObject, scene_object_handle};
use crate::ArtboardInstance;
use crate::css_layout::{
    group_opacity::{held_box_fade, held_out_of},
    lift::{OpacityRoot, zoom_outline, zoom_shape},
    paint::overflow_clip_contains,
};
use crate::mechanical_port::source::{
    artboard::Artboard,
    artboard_component_list::ArtboardComponentList,
    core::CoreHandle,
    drawable::RuntimeDrawableOccurrence,
    layout_component::LayoutComponent,
    math::{aabb::Aabb, mat2d::Mat2D, vec2d::Vec2D},
    semantic::{
        semantic_provider::{
            IslandClips, IslandFlight, SemanticGeometryError, island_clip_walk, node_has_area,
            source_ancestors_are_visible, to_root,
        },
        semantic_snapshot::Bounds,
    },
};

/// One clip a box draws under: a rectangle in its own space, which
/// `space` takes to the root artboard's. An axis that does not clip is
/// unbounded, and its two edges carry no meaning. Radii are all zero
/// unless both axes are bounded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipLayer {
    pub space: Mat2D,
    pub rect: Bounds,
    pub bounded: (bool, bool),
    /// Top left, top right, bottom right, bottom left; x and y radii each.
    pub radii: [Vec2D; 4],
}

/// One box, as a host places a platform view over it.
#[derive(Clone, Debug, PartialEq)]
pub struct IslandFrame {
    /// Maps the box's own layout space into the root artboard's,
    /// nested placement, scroll offsets and the root's own transform
    /// included, and a flight's pose while the box flies in place. Turns,
    /// skews and mirrors are kept: a host places the view under all of it.
    pub world: Mat2D,
    /// The border box, in the box's own layout space.
    pub frame: Bounds,
    /// The frame less its border widths and padding.
    pub content: Bounds,
    /// Whether it shows: authored visibility and every ancestor's,
    /// an opacity above zero, an area, and not clipped away. False hides
    /// the view whatever `placeable` and `clips` are.
    pub visible: bool,
    /// Its render opacity times every fade held out of it: its own, the
    /// boxes' above it, and each hosting artboard's (`held_out_of`). While
    /// it flies in place, the flight's opacity times the fades held from
    /// it up to the copy instead.
    pub opacity: f32,
    /// The clips the box draws under that can cut what the surface shows,
    /// outermost first, each in its own space, as many as there are. A
    /// layer that holds the whole surface cuts nothing and is not listed.
    /// The host clips its island views to the surface itself: a field
    /// partly past the surface's edge still reads `visible` and lists no
    /// layer for that edge. Empty when nothing else clips it, or when
    /// `placeable` is false.
    pub clips: Vec<ClipLayer>,
    /// False only when a clip above the box is no rounded rectangle.
    pub placeable: bool,
}

/// Why an island frame could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IslandReadError {
    /// The object names nothing.
    NotFound,
    /// The object is not a LayoutComponent.
    NotABox,
    /// A clip around the box is past the geometry budget or not a path, as
    /// a semantic capture fails on it.
    Geometry(SemanticGeometryError),
}

/// `object`'s island frame, read against the surface: the player's root
/// artboard's laid-out frame (`artboard_bounds`), the rectangle the
/// renderer's layout fit draws over the host's surface. NotFound when it
/// names nothing; NotABox when it names something that is not a
/// LayoutComponent.
pub fn island_frame(
    artboard: &ArtboardInstance,
    object: &SceneObject,
) -> Result<IslandFrame, IslandReadError> {
    let handle = scene_object_handle(artboard, object).map_err(|_| IslandReadError::NotFound)?;
    let (x, y, width, height) = artboard.artboard_bounds();
    frame_of(
        &handle,
        Bounds {
            min_x: x,
            min_y: y,
            max_x: x + width,
            max_y: y + height,
        },
    )
}

/// What the read of `handle` starts from: its world at rest, its frame and
/// content box, its render opacity, and the flight it is or sits under.
struct Placed {
    rest: Mat2D,
    frame: Aabb,
    content: Aabb,
    render_opacity: f32,
    /// None at rest. Some(None) when a copy above it is marked to fly but
    /// its lift can't be read or solved.
    flight: Option<Option<Flight>>,
}

fn placed(handle: &CoreHandle) -> Result<Placed, IslandReadError> {
    let Some((world, frame, content, on)) = handle.with_downcast::<LayoutComponent, _>(|layout| {
        (
            layout.shape_world_transform(),
            layout.local_bounds(),
            layout.css_content_box(),
            layout.artboard_handle(),
        )
    }) else {
        return Err(IslandReadError::NotABox);
    };
    let on = on.ok_or(IslandReadError::NotFound)?;
    let render_opacity = handle
        .with(|object| {
            object
                .as_transform_component()
                .map(|transform| transform.render_opacity())
        })
        .flatten()
        .ok_or(IslandReadError::NotABox)?;
    let rest = to_root(&on, world).ok_or(IslandReadError::NotFound)?;
    let flight = lifted_above(handle).map(|(lifted, held)| read_flight(&lifted, held));
    Ok(Placed {
        rest,
        frame,
        content,
        render_opacity,
        flight,
    })
}

/// The island frame of `handle`, as `island_frame` reads it, against
/// `surface`, in the root's space.
fn frame_of(handle: &CoreHandle, surface: Bounds) -> Result<IslandFrame, IslandReadError> {
    let Placed {
        rest,
        frame,
        content,
        render_opacity,
        flight,
    } = placed(handle)?;
    let flight = match flight {
        None => None,
        Some(Some(flight)) => Some(flight),
        // A copy marked to fly whose lift can't be read or solved draws
        // nothing a platform view can be laid over.
        Some(None) => {
            return Ok(IslandFrame {
                world: rest,
                frame: bounds(frame),
                content: bounds(content),
                visible: false,
                opacity: 0.0,
                clips: Vec::new(),
                placeable: true,
            });
        }
    };
    // Read from the island box itself, never from inside it.
    let (world, opacity) = match &flight {
        None => (rest, render_opacity * held_out_of(handle)),
        Some(flight) => (flight.drawn.pose * rest, render_opacity * flight.opacity),
    };
    let drawn = flight.as_ref().map(|flight| &flight.drawn);
    // One walk reads both what `visible` needs and what `placeable` and the
    // clips need.
    let walk = island_clip_walk(handle, drawn);
    let (clips, placeable) = match walk.clips {
        IslandClips::Layers(walked) => {
            // A layer that holds the whole surface cuts nothing and is not
            // listed. The walk still reads it: `visible` is cut by every clip.
            let surface = ClipLayer {
                space: Mat2D::identity(),
                rect: surface,
                bounded: (true, true),
                radii: [Vec2D::default(); 4],
            };
            let mut clips = merge(walked);
            clips.retain(|layer| !holds(layer, &surface));
            (clips, true)
        }
        // The walk could not finish: the box is clipped away, and so not
        // visible, below.
        IslandClips::Incomplete => (Vec::new(), true),
        IslandClips::NotRounded => (Vec::new(), false),
    };
    let visible = source_ancestors_are_visible(handle, drawn.map(|drawn| &drawn.copy))
        && flight
            .as_ref()
            .is_none_or(|flight| flight.sorted && draws_through(&flight.drawn.upper))
        && !walk.clipped_away.map_err(IslandReadError::Geometry)?
        && node_has_area(handle)
        && opacity > 0.0;
    Ok(IslandFrame {
        world,
        frame: bounds(frame),
        content: bounds(content),
        visible,
        opacity,
        clips,
        placeable,
    })
}

/// Test support: the clips `object` draws under, as the draw draws them, in
/// the root's space, innermost first: what each of its island frame's
/// layers must outline. Empty under a copy marked to fly whose lift can't
/// be read.
#[cfg(feature = "test-support")]
pub fn island_drawn_clips(
    artboard: &ArtboardInstance,
    object: &SceneObject,
) -> Result<Vec<crate::source::semantic::semantic_provider::DrawnClip>, IslandReadError> {
    let handle = scene_object_handle(artboard, object).map_err(|_| IslandReadError::NotFound)?;
    Ok(match placed(&handle)?.flight {
        None => crate::source::semantic::semantic_provider::island_drawn_clips(&handle, None),
        Some(Some(flight)) => crate::source::semantic::semantic_provider::island_drawn_clips(
            &handle,
            Some(&flight.drawn),
        ),
        Some(None) => Vec::new(),
    })
}

/// How far apart, in points, two layers' edges and radii may be and still
/// be the same clip, and how far a mapped edge may drift for two spaces to
/// count as the same orientation.
const TIE: f32 = 0.01;

/// The clips a box draws under, from `walked` (outermost first, one layer
/// per clip), with every layer dropped or met that changes nothing drawn.
/// Every clip is convex, so a layer that holds another adds nothing. For
/// each newcomer, walking from the root inward:
/// 1. a tie with a kept layer, within `TIE`, drops the newcomer, so the
///    outer of two equal clips is kept;
/// 2. a newcomer that holds a kept layer is dropped;
/// 3. each kept layer that holds the newcomer is dropped, and the newcomer
///    goes on;
/// 4. a newcomer with zero radii meets a kept layer with zero radii in the
///    same orientation, written in the kept layer's space;
/// 5. otherwise it is a new layer. There is no limit on how many.
fn merge(walked: Vec<ClipLayer>) -> Vec<ClipLayer> {
    let mut kept: Vec<ClipLayer> = Vec::new();
    for layer in walked {
        if kept
            .iter()
            .any(|outer| ties(outer, &layer) || holds(&layer, outer))
        {
            continue;
        }
        kept.retain(|outer| !holds(outer, &layer));
        if is_square(&layer)
            && let Some(outer) = kept.iter_mut().find(|outer| {
                is_square(outer)
                    && between(outer, &layer).is_some_and(|m| aligned(m, outer, &layer))
            })
        {
            *outer = meet(outer, &layer);
            continue;
        }
        kept.push(layer);
    }
    kept
}

/// The matrix that takes `inner`'s space to `outer`'s, `S(outer)⁻¹ ·
/// S(inner)`; None when `outer`'s can't be inverted.
fn between(outer: &ClipLayer, inner: &ClipLayer) -> Option<Mat2D> {
    let mut inverse = Mat2D::default();
    outer
        .space
        .invert(&mut inverse)
        .then(|| inverse * inner.space)
}

/// The largest absolute coordinate of `layer`'s bounded edges.
fn reach(layer: &ClipLayer) -> f32 {
    let Bounds {
        min_x,
        min_y,
        max_x,
        max_y,
    } = layer.rect;
    let x = if layer.bounded.0 {
        min_x.abs().max(max_x.abs())
    } else {
        0.0
    };
    let y = if layer.bounded.1 {
        min_y.abs().max(max_y.abs())
    } else {
        0.0
    };
    x.max(y)
}

/// Whether `m`, from `b`'s space to `a`'s, keeps their axes: a and d above
/// 0, and b and c moving no bounded edge of either by `TIE` or more. An
/// axis either leaves unbounded reaches without end, so across it the
/// cross term must be exactly 0: b when an x axis is unbounded, c when a y
/// axis is.
fn aligned(m: Mat2D, a: &ClipLayer, b: &ClipLayer) -> bool {
    let [ma, mb, mc, md, _, _] = *m.values();
    let reach = reach(a).max(reach(b));
    let keeps = |cross: f32, unbounded: bool| {
        if unbounded {
            cross == 0.0
        } else {
            cross.abs() * reach < TIE
        }
    };
    ma > 0.0
        && md > 0.0
        && keeps(mb, !(a.bounded.0 && b.bounded.0))
        && keeps(mc, !(a.bounded.1 && b.bounded.1))
}

/// `b`'s interval on each axis in `a`'s space, through `m` taken as aligned.
fn intervals(m: Mat2D, b: &ClipLayer) -> ((f32, f32), (f32, f32)) {
    let [ma, _, _, md, tx, ty] = *m.values();
    (
        (ma * b.rect.min_x + tx, ma * b.rect.max_x + tx),
        (md * b.rect.min_y + ty, md * b.rect.max_y + ty),
    )
}

fn has_radii(layer: &ClipLayer) -> bool {
    layer
        .radii
        .iter()
        .any(|radius| radius.x != 0.0 || radius.y != 0.0)
}

fn is_square(layer: &ClipLayer) -> bool {
    !has_radii(layer)
}

fn aabb(rect: Bounds) -> Aabb {
    Aabb::new(rect.min_x, rect.min_y, rect.max_x, rect.max_y)
}

/// Whether `point`, in `a`'s space, lies inside `a`, as its clip is drawn.
fn inside(a: &ClipLayer, point: Vec2D) -> bool {
    overflow_clip_contains(point, aabb(a.rect), a.radii, a.bounded)
}

/// Whether `a` holds `b`: `b`'s region lies inside `a`'s. In the same
/// orientation, axis by axis (`a` unbounded on it, or `b` bounded and
/// inside), and `b`'s corners inside `a`'s rounded ones; across
/// orientations only a `b` bounded on both axes, by its four corners.
fn holds(a: &ClipLayer, b: &ClipLayer) -> bool {
    let Some(m) = between(a, b) else {
        return false;
    };
    let corners = || {
        let Bounds {
            min_x,
            min_y,
            max_x,
            max_y,
        } = b.rect;
        [
            Vec2D::new(min_x, min_y),
            Vec2D::new(max_x, min_y),
            Vec2D::new(max_x, max_y),
            Vec2D::new(min_x, max_y),
        ]
        .map(|corner| m * corner)
    };
    if aligned(m, a, b) {
        let (x, y) = intervals(m, b);
        let axis =
            |bounded_a: bool, bounded_b: bool, (low, high): (f32, f32), min: f32, max: f32| {
                !bounded_a || (bounded_b && low >= min && high <= max)
            };
        axis(a.bounded.0, b.bounded.0, x, a.rect.min_x, a.rect.max_x)
            && axis(a.bounded.1, b.bounded.1, y, a.rect.min_y, a.rect.max_y)
            && (!has_radii(a) || corners().into_iter().all(|corner| inside(a, corner)))
    } else {
        b.bounded == (true, true) && corners().into_iter().all(|corner| inside(a, corner))
    }
}

/// Whether `a` and `b` are the same clip: the same orientation, the same
/// bounded axes, and each bounded edge and each radius within `TIE`.
fn ties(a: &ClipLayer, b: &ClipLayer) -> bool {
    let Some(m) = between(a, b) else {
        return false;
    };
    if !aligned(m, a, b) || a.bounded != b.bounded {
        return false;
    }
    let near = |p: f32, q: f32| (p - q).abs() < TIE;
    let (x, y) = intervals(m, b);
    let [ma, _, _, md, _, _] = *m.values();
    (!a.bounded.0 || (near(x.0, a.rect.min_x) && near(x.1, a.rect.max_x)))
        && (!a.bounded.1 || (near(y.0, a.rect.min_y) && near(y.1, a.rect.max_y)))
        && a.radii
            .iter()
            .zip(&b.radii)
            .all(|(p, q)| near(p.x, ma * q.x) && near(p.y, md * q.y))
}

/// Where `outer` and `inner`, both with zero radii and in the same
/// orientation, meet, written in `outer`'s space: on each axis a bounded
/// interval meets an unbounded one as itself, and two bounded meet as
/// rectangles do; an empty interval at the nearer edge when they share
/// nothing.
fn meet(outer: &ClipLayer, inner: &ClipLayer) -> ClipLayer {
    let m = between(outer, inner).expect("an aligned pair");
    let (x, y) = intervals(m, inner);
    let axis = |bounded_a: bool, bounded_b: bool, a: (f32, f32), b: (f32, f32)| match (
        bounded_a, bounded_b,
    ) {
        (true, true) => {
            let low = a.0.max(b.0);
            (low, a.1.min(b.1).max(low))
        }
        (true, false) => a,
        (false, true) => b,
        (false, false) => (0.0, 0.0),
    };
    let (min_x, max_x) = axis(
        outer.bounded.0,
        inner.bounded.0,
        (outer.rect.min_x, outer.rect.max_x),
        x,
    );
    let (min_y, max_y) = axis(
        outer.bounded.1,
        inner.bounded.1,
        (outer.rect.min_y, outer.rect.max_y),
        y,
    );
    ClipLayer {
        space: outer.space,
        rect: Bounds {
            min_x,
            min_y,
            max_x,
            max_y,
        },
        bounded: (
            outer.bounded.0 || inner.bounded.0,
            outer.bounded.1 || inner.bounded.1,
        ),
        radii: [Vec2D::default(); 4],
    }
}

fn bounds(aabb: Aabb) -> Bounds {
    Bounds {
        min_x: aabb.min_x,
        min_y: aabb.min_y,
        max_x: aabb.max_x,
        max_y: aabb.max_y,
    }
}

/// Whether the draw draws `board`, the Screen a lift draws on, and so the
/// lift, asking the draw's own question of each node it passes on the way
/// up: each artboard draws its content (`Artboard::draws_content`), each
/// host is drawn (its `drawable_will_draw`, as `draw_range_prelude` asks),
/// and a list draws the row (`ArtboardComponentList::draws_row`). Each
/// host's answer is `Drawable::is_hidden`, the one answer to whether it is
/// shown. Boxes above a host are not asked: a hidden flag is not inherited,
/// a box at opacity 0 does not stop a lift, and collapse, `display: none`
/// and `visibility: hidden`, which inherits, reach the host's own answer.
fn draws_through(board: &CoreHandle) -> bool {
    let mut current = board.clone();
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(current.clone()) {
            return false;
        }
        let Some((draws, host)) =
            current.with_downcast::<Artboard, _>(|board| (board.draws_content(), board.host()))
        else {
            return false;
        };
        if !draws {
            return false;
        }
        let Some(host) = host else {
            return true;
        };
        if !RuntimeDrawableOccurrence::Authored(host.clone()).will_draw() {
            return false;
        }
        if host.with_downcast_mut::<ArtboardComponentList, _>(|list| list.draws_row(&current))
            == Some(false)
        {
            return false;
        }
        let Some(next) = host
            .with(|object| object.component_artboard_handle())
            .flatten()
        else {
            return false;
        };
        current = next;
    }
}

/// A copy flying in place that a box is or sits under, as its lift draws
/// it. Read from the lift each Pose barrier writes (`InPlaceFlight::apply_pose`).
struct Flight {
    /// The copy, the pose and the clips the lift draws under.
    drawn: IslandFlight,
    /// The lift's opacity times the fades held from the box up to and
    /// including the copy, and the fades the draw holds above the upper
    /// Screen.
    opacity: f32,
    /// Whether the lift has entries to draw. Until its Screen's sort fills
    /// them (`lift::mark_entries`), `draw_lift` draws nothing.
    sorted: bool,
}

/// The copy flying in place that `node` is or sits under, across hosts,
/// and the fades held from `node` up to and including it: a flight marks
/// its copy's opacity root while it lifts it (css_layout/lift.rs), so the
/// copy renders without its ancestors' opacity.
fn lifted_above(node: &CoreHandle) -> Option<(CoreHandle, f32)> {
    let mut current = Some(node.clone());
    let mut seen = std::collections::HashSet::new();
    let mut held = 1.0;
    while let Some(handle) = current {
        if !seen.insert(handle.clone()) {
            return None;
        }
        let (lifted, fade, next) = handle.with(|object| {
            let lifted = object
                .as_transform_component()
                .is_some_and(|transform| transform.opacity_root != OpacityRoot::None);
            match object.as_artboard() {
                Some(artboard) => (lifted, artboard.held_fade(), artboard.host()),
                None => (
                    lifted,
                    object.as_layout_component().map_or(1.0, held_box_fade),
                    object.component_parent_handle(),
                ),
            }
        })?;
        held *= fade;
        if lifted {
            return Some((handle, held));
        }
        current = next;
    }
    None
}

/// The flight of `lifted`, a copy marked to fly in place, from its lift in
/// its Screen's `away`; `held` is the fades held from the box up to it.
/// The lift draws in the upper Screen's draw, so it also takes the fades
/// that draw holds above that Screen: boxes on the page above the list,
/// the page's held part of its host's fade, and on up (`held_out_of`). The
/// upper Screen's own fade stays out: a lift draws at its own strength.
/// None when the lift is not there or the Screens can't be solved.
fn read_flight(lifted: &CoreHandle, held: f32) -> Option<Flight> {
    let row = lifted
        .with(|object| object.component_artboard_handle())
        .flatten()?;
    let lift = row
        .with_downcast::<Artboard, _>(|row| {
            row.lifts
                .borrow()
                .away
                .iter()
                .find(|lift| lift.0.borrow().element == *lifted)
                .cloned()
        })
        .flatten()?;
    let state = lift.0.borrow();
    let upper = state
        .anchor
        .with(|object| object.component_artboard_handle())
        .flatten()?;
    let drawn = to_root(&upper, Mat2D::identity())? * state.matrix;
    let above = upper
        .with_downcast::<Artboard, _>(Artboard::host)
        .flatten()
        .map_or(1.0, |host| held_out_of(&host));
    let mut from_row = Mat2D::identity();
    if !to_root(&state.row, Mat2D::identity())?.invert(&mut from_row) {
        return None;
    }
    // The zoom's outline under the matrix `lift::apply_clip` draws it
    // under, in the copy's Screen's drawing space, then under the lift, and
    // the rectangle and radii it is drawn from (`zoom_shape`). That matrix
    // already holds the lift's `clip_space`.
    let zoom = state.clip.and_then(|clip| {
        let (world, outline) = zoom_outline(lifted, clip, state.clip_space)?;
        let (_, rect, radii) = zoom_shape(lifted, clip, state.clip_space)?;
        let space = drawn * world;
        Some((
            outline.morph(|point| space * point),
            ClipLayer {
                space,
                rect: bounds(rect),
                bounded: (true, true),
                radii,
            },
        ))
    });
    Some(Flight {
        drawn: IslandFlight {
            copy: lifted.clone(),
            // U · M · L⁻¹: U and L the upper Screen's and the copy's
            // Screen's root matrices, M the lift's.
            pose: drawn * from_row,
            zoom,
            upper,
        },
        opacity: state.opacity * held * above,
        sorted: !state.entries.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css_layout::lift::{Lift, set_opacity_root};
    use crate::group_opacity_fixture::{
        Block, Item, MARKS, Overflow, Page, Unit, bind_page, box_record, screen_row,
        set_row_opacity,
    };
    use crate::mechanical_port::source::artboard::FlightClip;
    use crate::mechanical_port::source::generated::core_registry::CoreRegistry;
    use crate::{File, RuntimeArtboardInstanceHandle, RuntimeFactoryHandle, RuntimeFileHandle};
    use nuxie_render_api::{PersistentFactory, RecordingFactory};

    /// A 300 by 400 page that clips, as the compiler writes one, holding one
    /// 300 by 400 CSS Screen. Its surface is the page's frame, (0, 0) to
    /// (300, 400).
    struct Scene {
        _factory: PersistentFactory<RecordingFactory>,
        _file: RuntimeFileHandle,
        page: RuntimeArtboardInstanceHandle,
        screen: RuntimeArtboardInstanceHandle,
        /// The copy that flies: "Copy", 200 by 60, resting at (0, 280).
        copy: CoreHandle,
        lift: Option<Lift>,
    }

    fn block(name: &'static str, at: (f32, f32), size: (f32, f32), items: Vec<Item>) -> Block {
        Block {
            name: Some(name),
            at,
            size,
            items,
            ..Block::default()
        }
    }

    impl Scene {
        fn new(items: Vec<Item>) -> Self {
            Self::on(
                true,
                Unit {
                    items,
                    ..Unit::css(300.0, 400.0)
                },
            )
        }

        /// A 300 by 400 page that clips when `clips` holds `screen`.
        fn on(clips: bool, screen: Unit) -> Self {
            Self::in_page(Page {
                clips,
                ..Page::one((300.0, 400.0), screen)
            })
        }

        /// `page`, whose one Screen is "Screen".
        fn in_page(page: Page) -> Self {
            let mut factory = PersistentFactory::new(RecordingFactory::new());
            let file = File::import(
                &page.bytes(),
                RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
                None,
                None,
                None,
            )
            .unwrap();
            let page = file.with_file(File::artboard_default).unwrap();
            bind_page(&file, &page);
            let screen = screen_row(&page, "Screen");
            let node = |name| node(&screen, name);
            Self {
                copy: node("Copy"),
                _factory: factory,
                _file: file,
                page,
                screen,
                lift: None,
            }
        }

        /// Fixture A: a 50 by 50 "Frame" at (0, 0) that clips both axes at
        /// opacity 0.8 holds Copy at (0, 280), which holds Field at
        /// (20, 20); "Beside", 100 by 40, rests at (20, 160) in the Screen.
        fn framed() -> Self {
            let copy = block(
                "Copy",
                (0.0, 280.0),
                (200.0, 60.0),
                vec![Item::Block(block(
                    "Field",
                    (20.0, 20.0),
                    (100.0, 40.0),
                    Vec::new(),
                ))],
            );
            Self::new(vec![
                Item::Block(Block {
                    overflow: Overflow::Hidden,
                    opacity: Some(0.8),
                    ..block("Frame", (0.0, 0.0), (50.0, 50.0), vec![Item::Block(copy)])
                }),
                Item::Block(block("Beside", (20.0, 160.0), (100.0, 40.0), Vec::new())),
            ])
        }

        /// Fixture B: Copy at (0, 280) in the Screen, with `overflow`,
        /// holding Field at (`field_x`, 20).
        fn bare(overflow: Overflow, field_x: f32) -> Self {
            Self::new(vec![bare_copy(overflow, None, field_x)])
        }

        /// Lifts Copy as `InPlaceFlight::mark` does: its opacity root, its
        /// lift in its Screen's `away`, and its Screen marked to sort again,
        /// which fills the lift's entries when it settles. The upper Screen
        /// is its own, so the lift's matrix is the pose in the page's space.
        fn take_off(&mut self) {
            self.take_off_as(OpacityRoot::Own);
        }

        /// `take_off` with the opacity root `root`: `Nothing` lifts it as
        /// a zoomed pair's version, without its own opacity.
        fn take_off_as(&mut self, root: OpacityRoot) {
            let row = self.row();
            let lift = Lift::new(row.clone(), self.copy.clone(), self.copy.clone());
            set_opacity_root(&self.copy, root);
            row.with_downcast::<Artboard, _>(|row| row.lifts.borrow_mut().away.push(lift.clone()));
            let dirty = row.artboard_dirty_handle().expect("Copy's Screen");
            dirty.mark_css_draw_order_dirty();
            dirty.changed();
            self.lift = Some(lift);
        }

        /// Writes the lift's pose as a Pose barrier does
        /// (`InPlaceFlight::apply_pose`), and its zoom clip, then settles.
        fn pose(&self, matrix: Mat2D, opacity: f32, clip: Option<FlightClip>) {
            self.write_pose(matrix, opacity, clip);
            self.page.advance_default(0.0);
        }

        /// `pose`, without settling.
        fn write_pose(&self, matrix: Mat2D, opacity: f32, clip: Option<FlightClip>) {
            let mut state = self.lift.as_ref().expect("a flight").0.borrow_mut();
            state.matrix = matrix;
            state.opacity = opacity;
            state.clip = clip;
        }

        fn entries(&self) -> usize {
            self.lift
                .as_ref()
                .expect("a flight")
                .0
                .borrow()
                .entries
                .len()
        }

        /// Ends the flight as `InPlaceFlight::clear` does, then settles.
        fn land(&mut self) {
            let lift = self.lift.take().expect("a flight");
            set_opacity_root(&self.copy, OpacityRoot::None);
            self.row().with_downcast::<Artboard, _>(|row| {
                row.lifts
                    .borrow_mut()
                    .away
                    .retain(|away| !away.ptr_eq(&lift))
            });
            self.page.advance_default(0.0);
        }

        fn row(&self) -> CoreHandle {
            self.copy
                .with(|object| object.component_artboard_handle())
                .flatten()
                .expect("Copy's Screen")
        }

        fn read(&self, name: &str) -> IslandFrame {
            let surface = self.page.with_artboard(|page| bounds(page.bounds()));
            frame_of(&node(&self.screen, name), surface).expect("an island frame")
        }
    }

    /// Fixture B's Copy, 200 by 60 at (0, 280), with `overflow` and
    /// `opacity`, holding Field, 100 by 40 at (`field_x`, 20).
    fn bare_copy(overflow: Overflow, opacity: Option<f32>, field_x: f32) -> Item {
        Item::Block(Block {
            overflow,
            opacity,
            ..block(
                "Copy",
                (0.0, 280.0),
                (200.0, 60.0),
                vec![Item::Block(block(
                    "Field",
                    (field_x, 20.0),
                    (100.0, 40.0),
                    Vec::new(),
                ))],
            )
        })
    }

    fn node(screen: &RuntimeArtboardInstanceHandle, name: &str) -> CoreHandle {
        box_record(screen, name)
            .with(|record| record.component_parent_handle())
            .flatten()
            .expect("the box")
    }

    fn translate(x: f32, y: f32) -> Mat2D {
        Mat2D::from_translation(Vec2D::new(x, y))
    }

    /// A layer bounded on both axes under `space`, with `radius` at each
    /// corner on both axes.
    fn layer(
        space: Mat2D,
        (min_x, min_y, max_x, max_y): (f32, f32, f32, f32),
        radius: f32,
    ) -> ClipLayer {
        ClipLayer {
            space,
            rect: Bounds {
                min_x,
                min_y,
                max_x,
                max_y,
            },
            bounded: (true, true),
            radii: [Vec2D::new(radius, radius); 4],
        }
    }

    /// Two strips unbounded on x, y 0 to 1, one upright and one turned by
    /// 0.005 radians and moved up 5: they cross near x 1000, so meeting
    /// them in the upright one's space, where the turned one is y -5 to -4,
    /// would leave nothing. Both are kept.
    #[test]
    fn crossing_strips_unbounded_on_one_axis_are_not_met() {
        let strip = |space| ClipLayer {
            space,
            rect: Bounds {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 1.0,
            },
            bounded: (false, true),
            radii: [Vec2D::default(); 4],
        };
        let upright = strip(Mat2D::identity());
        let turned = strip(translate(0.0, -5.0) * Mat2D::from_rotation(0.005));
        assert_eq!(merge(vec![upright, turned]), vec![upright, turned]);
    }

    /// Copy's box, 200 by 60, at its top left `at` in the root's space.
    fn copy_box(at: (f32, f32), radius: f32) -> ClipLayer {
        layer(translate(at.0, at.1), (0.0, 0.0, 200.0, 60.0), radius)
    }

    /// `frame`'s layers are `expected`, each number within 1e-4.
    fn assert_clips(frame: &IslandFrame, expected: &[ClipLayer]) {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let same = |a: &ClipLayer, b: &ClipLayer| {
            a.bounded == b.bounded
                && a.space
                    .values()
                    .iter()
                    .zip(b.space.values())
                    .all(|(p, q)| near(*p, *q))
                && [
                    (a.rect.min_x, b.rect.min_x),
                    (a.rect.min_y, b.rect.min_y),
                    (a.rect.max_x, b.rect.max_x),
                    (a.rect.max_y, b.rect.max_y),
                ]
                .iter()
                .all(|(p, q)| near(*p, *q))
                && a.radii
                    .iter()
                    .zip(&b.radii)
                    .all(|(p, q)| near(p.x, q.x) && near(p.y, q.y))
        };
        assert!(
            frame.clips.len() == expected.len()
                && frame.clips.iter().zip(expected).all(|(a, b)| same(a, b)),
            "clips {:?}, expected {expected:?}",
            frame.clips
        );
    }

    fn zoom(radius: f32) -> FlightClip {
        FlightClip {
            width: 200.0,
            height: 60.0,
            radii: [Vec2D::new(radius, radius); 4],
        }
    }

    fn assert_world(frame: &IslandFrame, expected: [f32; 6]) {
        let world = *frame.world.values();
        assert!(
            world
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-4),
            "world {world:?}, expected {expected:?}"
        );
    }

    /// Field rests at (20, 300), cut away by the Frame's (0, 0) to
    /// (50, 50) at the Frame's 0.8: the page holds the Frame, so the Frame
    /// is the one layer. Flown up by 200 at 0.5 it draws at (20, 100) under
    /// the page's clip alone, which holds the whole surface and so is not
    /// listed; Beside, under it too, lists none and does not move; and once
    /// the flight lands, Field reads at rest again.
    #[test]
    fn a_box_under_a_copy_flying_in_place_reads_the_flights_pose() {
        let mut scene = Scene::framed();
        let at_rest = scene.read("Field");
        assert_world(&at_rest, [1.0, 0.0, 0.0, 1.0, 20.0, 300.0]);
        assert_clips(
            &at_rest,
            &[layer(Mat2D::identity(), (0.0, 0.0, 50.0, 50.0), 0.0)],
        );
        assert!(!at_rest.visible);
        assert_eq!(at_rest.opacity, 0.8);
        assert!(at_rest.placeable);
        let beside = scene.read("Beside");
        assert_world(&beside, [1.0, 0.0, 0.0, 1.0, 20.0, 160.0]);
        assert_clips(&beside, &[]);
        assert!(beside.visible);
        assert_eq!(beside.opacity, 1.0);
        assert!(beside.placeable);

        scene.take_off();
        scene.pose(translate(0.0, -200.0), 0.5, None);
        let flying = scene.read("Field");
        assert_world(&flying, [1.0, 0.0, 0.0, 1.0, 20.0, 100.0]);
        // 0.5, not 0.5 * 0.8: the Frame sits above the copy, and a copy
        // flying in place renders without its ancestors' opacity, which the
        // flight's own opacity stands in for.
        assert_eq!(flying.opacity, 0.5);
        assert_clips(&flying, &[]);
        assert!(flying.visible);
        assert!(flying.placeable);
        assert_eq!(scene.read("Beside"), beside);

        scene.land();
        assert_eq!(scene.read("Field"), at_rest);
    }

    /// Turned by 10 degrees the field is placed with its turn: (20, 300)
    /// turned, then up by 200. The page is its one clip, and it holds the
    /// whole surface, so none is listed.
    #[test]
    fn a_box_in_a_turned_flight_is_placed_with_its_turn() {
        let mut scene = Scene::framed();
        scene.take_off();
        scene.pose(
            translate(0.0, -200.0) * Mat2D::from_rotation(10f32.to_radians()),
            0.5,
            None,
        );
        let frame = scene.read("Field");
        assert_world(
            &frame,
            [
                0.9848078, 0.1736482, -0.1736482, 0.9848078, -32.3983, 98.9153,
            ],
        );
        assert!(frame.placeable);
        assert!(frame.visible);
        assert_clips(&frame, &[]);
    }

    /// The zoom's 200 by 60 box in Copy's box, which rests at (0, 280),
    /// draws at (0, 80) to (200, 140) under the pose, in its own space; the
    /// Frame's 50 by 50 clip, above the copy, does not apply. The page holds
    /// it and is dropped, square or rounded.
    #[test]
    fn a_box_in_a_flight_with_a_zoom_clip_is_cut_to_it() {
        let mut scene = Scene::framed();
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 0.5, Some(zoom(0.0)));
        let frame = scene.read("Field");
        assert_clips(&frame, &[copy_box((0.0, 80.0), 0.0)]);
        assert!(frame.visible);
        assert!(frame.placeable);

        scene.pose(translate(0.0, -200.0), 0.5, Some(zoom(8.0)));
        let frame = scene.read("Field");
        assert_clips(&frame, &[copy_box((0.0, 80.0), 8.0)]);
        assert!(frame.placeable);
    }

    /// Copy clips its own box with radius 8, and the zoom is that same box:
    /// the page holds both and is dropped, and of the two equal clips the
    /// zoom, the outer, is kept.
    #[test]
    fn a_zoom_the_same_as_the_copy_s_own_clip_is_kept_once() {
        let mut scene = Scene::new(vec![Item::Block(Block {
            overflow: Overflow::Hidden,
            radius: Some(8.0),
            ..block(
                "Copy",
                (0.0, 280.0),
                (200.0, 60.0),
                vec![Item::Block(block(
                    "Field",
                    (20.0, 20.0),
                    (100.0, 40.0),
                    Vec::new(),
                ))],
            )
        })]);
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, Some(zoom(8.0)));
        let frame = scene.read("Field");
        assert_clips(&frame, &[copy_box((0.0, 80.0), 8.0)]);
        assert!(frame.placeable);
    }

    /// Each layer, drawn as a rounded rectangle under its space, outlines
    /// the path the draw clips with: the zoom, square and rounded, and the
    /// copy's own rounded clip under a pose.
    #[test]
    fn a_zoom_layer_outlines_the_path_the_draw_clips_with() {
        let outline = |layer: &ClipLayer| {
            let mut path = crate::source::math::raw_path::RawPath::default();
            crate::css_layout::paint::add_rounded_rect(
                &mut path,
                Aabb::new(
                    layer.rect.min_x,
                    layer.rect.min_y,
                    layer.rect.max_x,
                    layer.rect.max_y,
                ),
                layer.radii,
            );
            path.points()
                .iter()
                .map(|point| layer.space * *point)
                .collect::<Vec<_>>()
        };
        let drawn = |scene: &Scene| {
            crate::source::semantic::semantic_provider::island_drawn_clips(
                &node(&scene.screen, "Field"),
                read_flight(&scene.copy, 1.0)
                    .as_ref()
                    .map(|flight| &flight.drawn),
            )
        };
        let check = |scene: &Scene, which: usize, layer: &ClipLayer| {
            let drawn = drawn(scene);
            let points = drawn[which].points();
            let expected = outline(layer);
            assert!(
                points.len() == expected.len()
                    && points
                        .iter()
                        .zip(&expected)
                        .all(|(p, q)| (p.x - q.x).abs() < 1e-4 && (p.y - q.y).abs() < 1e-4),
                "drawn {points:?}, layer {expected:?}"
            );
        };
        let mut scene = Scene::framed();
        scene.take_off();
        for radius in [0.0, 8.0] {
            scene.pose(translate(0.0, -200.0), 0.5, Some(zoom(radius)));
            let frame = scene.read("Field");
            // The walk yields the zoom first: nothing clips inside the copy.
            check(&scene, 0, &frame.clips[0]);
        }

        let mut scene = Scene::new(vec![Item::Block(Block {
            overflow: Overflow::Hidden,
            radius: Some(8.0),
            ..block(
                "Copy",
                (0.0, 280.0),
                (200.0, 60.0),
                vec![Item::Block(block(
                    "Field",
                    (20.0, 20.0),
                    (100.0, 40.0),
                    Vec::new(),
                ))],
            )
        })]);
        scene.take_off();
        scene.pose(
            translate(0.0, -200.0) * Mat2D::from_rotation(10f32.to_radians()),
            1.0,
            None,
        );
        let frame = scene.read("Field");
        // The copy's own clip, turned with the pose, is the walk's first;
        // the page does not hold it, so merging keeps both, and the page,
        // which holds the whole surface, is then not listed.
        assert_eq!(frame.clips.len(), 1);
        check(&scene, 0, &frame.clips[0]);
    }

    /// Copy is marked to fly, its opacity root set, but its Screen has no
    /// lift for it, so the read can't find the flight. Nothing a platform
    /// view can be laid over is drawn: the field is hidden, read at rest,
    /// with no clips, and still placeable, since no clip is of another
    /// shape.
    #[test]
    fn a_box_under_a_copy_whose_lift_cant_be_read_is_hidden_and_placeable() {
        let scene = Scene::bare(Overflow::Visible, 20.0);
        set_opacity_root(&scene.copy, OpacityRoot::Own);
        scene.page.advance_default(0.0);
        let frame = scene.read("Field");
        assert_world(&frame, [1.0, 0.0, 0.0, 1.0, 20.0, 300.0]);
        assert!(!frame.visible);
        assert_eq!(frame.opacity, 0.0);
        assert!(frame.placeable);
        assert_clips(&frame, &[]);
    }

    /// A field flying in from below the page's bottom edge is cut by the
    /// page's clip before, through and after the flight, and shows once it
    /// reaches the page. The page's clip holds the whole surface, so it is
    /// never listed.
    #[test]
    fn a_box_flying_in_from_off_the_page_is_hidden_until_it_reaches_it() {
        let mut scene = Scene::bare(Overflow::Visible, 20.0);
        let check = |frame: IslandFrame, y: f32, visible: bool| {
            assert_world(&frame, [1.0, 0.0, 0.0, 1.0, 20.0, y]);
            assert_clips(&frame, &[]);
            assert_eq!(frame.visible, visible, "visible at y {y}");
            assert_eq!(frame.opacity, 1.0);
            assert!(frame.placeable);
        };
        check(scene.read("Field"), 300.0, true);
        scene.take_off();
        for (dy, visible) in [(200.0, false), (60.0, true), (0.0, true)] {
            scene.pose(translate(0.0, dy), 1.0, None);
            check(scene.read("Field"), 300.0 + dy, visible);
        }
        scene.land();
        check(scene.read("Field"), 300.0, true);
    }

    /// Copy clips at its box, (0, 280) to (200, 340) at rest; Field at
    /// (150, 20) in it sticks out past its right edge. Flown up by 200, the
    /// copy's clip goes with it: (0, 80) to (200, 140). The page holds it
    /// both times and is dropped.
    #[test]
    fn a_box_in_a_flight_is_cut_by_the_clips_inside_the_copy() {
        let mut scene = Scene::bare(Overflow::Hidden, 150.0);
        assert_clips(&scene.read("Field"), &[copy_box((0.0, 280.0), 0.0)]);
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        let frame = scene.read("Field");
        assert_world(&frame, [1.0, 0.0, 0.0, 1.0, 150.0, 100.0]);
        assert_clips(&frame, &[copy_box((0.0, 80.0), 0.0)]);
        assert!(frame.visible);
        assert!(frame.placeable);
    }

    /// The page does not clip; the Screen, written as the compiler writes
    /// a box root, clips its content at (0, 0) to (300, 400), the whole
    /// surface, so it is not listed. The lift draws as the Screen's
    /// content, so a field flown below it is still cut away.
    #[test]
    fn a_box_in_a_flight_is_cut_by_the_screens_own_clip() {
        let mut scene = Scene::on(
            false,
            Unit {
                items: vec![bare_copy(Overflow::Visible, None, 20.0)],
                ..Unit::compiled(300.0, 400.0)
            },
        );
        let check = |frame: IslandFrame, y: f32, visible: bool| {
            assert_world(&frame, [1.0, 0.0, 0.0, 1.0, 20.0, y]);
            assert_clips(&frame, &[]);
            assert_eq!(frame.visible, visible, "visible at y {y}");
            assert!(frame.placeable);
        };
        check(scene.read("Field"), 300.0, true);
        scene.take_off();
        scene.pose(translate(0.0, 60.0), 1.0, None);
        check(scene.read("Field"), 360.0, true);
        scene.pose(translate(0.0, 200.0), 1.0, None);
        check(scene.read("Field"), 500.0, false);
    }

    /// Copy rests at opacity 0, so Field does not show. Lifted as a zoomed
    /// version, which leaves the copy's own opacity out, it draws at the
    /// flight's 0.5.
    #[test]
    fn a_zoomed_copy_at_opacity_zero_shows_at_its_flights_opacity() {
        let mut scene = Scene::new(vec![bare_copy(Overflow::Visible, Some(0.0), 20.0)]);
        let at_rest = scene.read("Field");
        assert_eq!(at_rest.opacity, 0.0);
        assert!(!at_rest.visible);
        scene.take_off_as(OpacityRoot::Nothing);
        scene.pose(translate(0.0, -200.0), 0.5, Some(zoom(0.0)));
        let frame = scene.read("Field");
        assert_eq!(frame.opacity, 0.5);
        assert!(frame.visible);
        assert_clips(&frame, &[copy_box((0.0, 80.0), 0.0)]);
        assert!(frame.placeable);
    }

    /// The clips a flight draws a box under cut it together. Flown left by
    /// 210, Copy's clip spans x -210 to -10 and the page's 0 to 300: each
    /// meets Field, at x -60 to 40, and the two share nothing, so they meet
    /// in the page's space as an empty rectangle. A rounded zoom over a
    /// field flown to (20, 600), below the page, cuts it away too: neither
    /// holds the other, and a rounded layer meets nothing, so merging keeps
    /// both; the page holds the whole surface and is not listed.
    #[test]
    fn a_box_cut_away_by_the_draws_clips_together_is_hidden() {
        let mut scene = Scene::bare(Overflow::Hidden, 150.0);
        scene.take_off();
        scene.pose(translate(-210.0, 0.0), 1.0, None);
        let frame = scene.read("Field");
        assert!(!frame.visible);
        assert_clips(
            &frame,
            &[layer(Mat2D::identity(), (0.0, 280.0, 0.0, 340.0), 0.0)],
        );

        let mut scene = Scene::framed();
        scene.take_off();
        scene.pose(translate(0.0, 300.0), 0.5, Some(zoom(8.0)));
        let frame = scene.read("Field");
        assert!(!frame.visible);
        assert_clips(&frame, &[copy_box((0.0, 580.0), 8.0)]);
        assert!(frame.placeable);
    }

    /// While its Screen fades, a box marked to draw above every row draws
    /// past its ancestors' clips at rest, under the page's alone, which
    /// holds the whole surface and is not listed. Flying in place, the lift
    /// draws the copy's entries with no Screen pass, so the copy's own clip
    /// still cuts Field: (0, 280) to (200, 340) at rest, flown up by 200.
    #[test]
    fn a_marked_box_in_a_flying_copy_keeps_the_copys_clip() {
        let mut scene = Scene::new(vec![Item::Block(Block {
            overflow: Overflow::Hidden,
            ..block(
                "Copy",
                (0.0, 280.0),
                (200.0, 60.0),
                vec![Item::Block(Block {
                    mark: Some(3.0),
                    ..block("Field", (150.0, 20.0), (100.0, 40.0), Vec::new())
                })],
            )
        })]);
        set_row_opacity(&scene.screen, 0.5);
        scene
            .screen
            .animation_named(MARKS)
            .expect("the Screen's marks")
            .apply(1.0);
        scene.page.advance_default(0.0);
        assert_clips(&scene.read("Field"), &[]);

        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        let frame = scene.read("Field");
        assert_world(&frame, [1.0, 0.0, 0.0, 1.0, 150.0, 100.0]);
        assert_clips(&frame, &[copy_box((0.0, 80.0), 0.0)]);
        assert!(frame.visible);
        assert!(frame.placeable);
    }

    /// A page at opacity 0 draws nothing, the lift on its Screen included
    /// (`Artboard::draws_content`), though a zoomed copy leaves the page's
    /// opacity out of its own. A Screen at 0 holds its fade, and its lift
    /// still draws over it at its own strength, in the Screen's Outside
    /// pass (`ScreenPass::step`, css_layout/group_opacity.rs: the Screen's
    /// zero hides only what rides its fade).
    #[test]
    fn a_zoomed_flight_under_a_page_at_opacity_zero_does_not_show() {
        let mut scene = Scene::bare(Overflow::Visible, 20.0);
        scene.take_off_as(OpacityRoot::Nothing);
        scene.pose(translate(0.0, -200.0), 0.5, Some(zoom(0.0)));

        set_row_opacity(&scene.page, 0.0);
        scene.page.advance_default(0.0);
        assert!(!scene.read("Field").visible);

        set_row_opacity(&scene.page, 1.0);
        scene.page.advance_default(0.0);
        let frame = scene.read("Field");
        assert!(frame.visible);
        assert_eq!(frame.opacity, 0.5);
        assert_clips(&frame, &[copy_box((0.0, 80.0), 0.0)]);

        set_row_opacity(&scene.screen, 0.0);
        scene.page.advance_default(0.0);
        let frame = scene.read("Field");
        assert!(frame.visible);
        assert_eq!(frame.opacity, 0.5);
    }

    /// Fixture B on a page whose list sits in "Fade", a box that holds its
    /// fade at 0.5 above the Screen. The lift draws in the Screen's draw,
    /// inside Fade's picture, so Field shows at 0.5 at rest and at 0.5 times
    /// the lift's opacity in flight. A box on the page stands in for a
    /// hosted page's fade: the read takes both through `held_out_of`.
    #[test]
    fn a_box_flying_under_a_fading_box_on_the_page_takes_its_fade() {
        let mut scene = Scene::in_page(Page {
            fade: Some(0.5),
            ..Page::one(
                (300.0, 400.0),
                Unit {
                    items: vec![bare_copy(Overflow::Visible, None, 20.0)],
                    ..Unit::css(300.0, 400.0)
                },
            )
        });
        // The list in Fade is still the page's `screens`, and Fade holds
        // its fade.
        assert!(
            scene
                .screen
                .with_artboard(|screen| crate::css_layout::group_opacity::is_screen(screen))
        );
        let fade = scene
            .page
            .with_artboard(|page| page.find_handle::<LayoutComponent>("Fade"))
            .expect("Fade");
        assert_eq!(
            fade.with_downcast::<LayoutComponent, _>(held_box_fade),
            Some(0.5)
        );
        let at_rest = scene.read("Field");
        assert_world(&at_rest, [1.0, 0.0, 0.0, 1.0, 20.0, 300.0]);
        assert_eq!(at_rest.opacity, 0.5);
        assert!(at_rest.visible);

        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        let flying = scene.read("Field");
        assert_world(&flying, [1.0, 0.0, 0.0, 1.0, 20.0, 100.0]);
        assert_eq!(flying.opacity, 0.5);
        assert!(flying.visible);

        scene.pose(translate(0.0, -200.0), 0.5, None);
        assert_eq!(scene.read("Field").opacity, 0.25);
    }

    /// A lift has no entries until its Screen sorts again, and `draw_lift`
    /// draws nothing until then (artboard.rs), so Field does not show. Once
    /// the Screen settles, the sort fills them and Field shows in flight.
    #[test]
    fn a_box_whose_lift_has_not_been_sorted_does_not_show() {
        let mut scene = Scene::bare(Overflow::Visible, 20.0);
        scene.take_off();
        scene.write_pose(translate(0.0, -200.0), 1.0, None);
        assert_eq!(scene.entries(), 0);
        assert!(!scene.read("Field").visible);

        scene.page.advance_default(0.0);
        assert!(scene.entries() > 0);
        let frame = scene.read("Field");
        assert!(frame.visible);
        assert_world(&frame, [1.0, 0.0, 0.0, 1.0, 20.0, 100.0]);
        assert!(frame.placeable);
    }

    /// The page's `screens` list, which hosts the upper Screen.
    fn screens_list(scene: &Scene) -> CoreHandle {
        scene
            .page
            .with_artboard(|page| page.find_handle::<ArtboardComponentList>("screens"))
            .expect("the page's screens")
    }

    fn list_will_draw(list: &CoreHandle) -> bool {
        list.with_downcast::<ArtboardComponentList, _>(ArtboardComponentList::will_draw)
            .expect("a list")
    }

    /// Fixture B flown up by 200. When the page's `screens` list is hidden,
    /// the draw skips the list, and with it the Screen and the lift drawn
    /// on it, so Field does not show.
    #[test]
    fn a_box_flying_under_a_hidden_screens_list_does_not_show() {
        let mut scene = Scene::bare(Overflow::Visible, 20.0);
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        assert!(scene.read("Field").visible);

        let list = screens_list(&scene);
        hide(&list);
        scene.page.advance_default(0.0);
        assert!(!list_will_draw(&list), "the draw skips the list");
        assert!(!scene.read("Field").visible);
    }

    /// The same flight on a page whose list sits in "Fade": with Fade at
    /// `display: none`, the list is collapsed, the draw skips it, and Field
    /// does not show.
    #[test]
    fn a_box_flying_under_a_collapsed_screens_list_does_not_show() {
        let mut scene = Scene::in_page(Page {
            fade: Some(1.0),
            ..Page::one(
                (300.0, 400.0),
                Unit {
                    items: vec![bare_copy(Overflow::Visible, None, 20.0)],
                    ..Unit::css(300.0, 400.0)
                },
            )
        });
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        assert!(scene.read("Field").visible);

        assert!(CoreRegistry::set_uint_handle(
            &box_record(&scene.page, "Fade"),
            i32::from(crate::css_layout::keys::DISPLAY),
            3,
        ));
        scene.page.advance_default(0.0);
        let list = screens_list(&scene);
        assert!(!list_will_draw(&list), "the draw skips the list");
        assert!(!scene.read("Field").visible);
    }

    /// Fixture B on a page whose list sits in "Fade", at `fade`.
    fn faded(fade: f32) -> Page {
        Page {
            fade: Some(fade),
            ..Page::one(
                (300.0, 400.0),
                Unit {
                    items: vec![bare_copy(Overflow::Visible, None, 20.0)],
                    ..Unit::css(300.0, 400.0)
                },
            )
        }
    }

    fn hide(drawable: &CoreHandle) {
        use crate::mechanical_port::source::{
            drawable_flag::DrawableFlag, generated::drawable_base::DrawableBase,
        };
        assert!(CoreRegistry::set_uint_handle(
            drawable,
            i32::from(DrawableBase::DRAWABLE_FLAGS_PROPERTY_KEY),
            u32::from(DrawableFlag::HIDDEN.0),
        ));
    }

    fn fade_box(scene: &Scene) -> CoreHandle {
        scene
            .page
            .with_artboard(|page| page.find_handle::<LayoutComponent>("Fade"))
            .expect("Fade")
    }

    /// A hidden flag is not inherited: with Fade, the box holding the
    /// list, only hidden, the list still draws, and so does the lift.
    #[test]
    fn a_box_flying_under_a_hidden_box_above_its_list_shows() {
        let mut scene = Scene::in_page(faded(1.0));
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        hide(&fade_box(&scene));
        scene.page.advance_default(0.0);
        assert!(
            list_will_draw(&screens_list(&scene)),
            "the draw draws the list"
        );
        let frame = scene.read("Field");
        assert!(frame.visible);
        assert_eq!(frame.opacity, 1.0);
    }

    /// Fade at opacity 0 holds no fade: its opacity reaches the list, which
    /// gives it to the Screen, and a lift draws at its own strength over a
    /// Screen at 0 (`ScreenPass::step`). So Field shows at the lift's
    /// opacity.
    #[test]
    fn a_box_flying_under_a_box_at_opacity_zero_above_its_list_shows() {
        let mut scene = Scene::in_page(faded(0.0));
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 0.5, None);
        let frame = scene.read("Field");
        assert!(frame.visible);
        assert_eq!(frame.opacity, 0.5);
    }

    /// A virtualized list whose window is empty draws no rows
    /// (`ArtboardComponentList::draw_occurrence`), so the Screen and the
    /// lift on it draw nothing, and Field does not show.
    #[test]
    fn a_box_flying_in_a_virtualized_list_with_an_empty_window_does_not_show() {
        let mut scene = Scene::in_page(Page {
            virtualized: true,
            ..faded(1.0)
        });
        let list = screens_list(&scene);
        assert_eq!(
            list.with_downcast::<ArtboardComponentList, _>(
                ArtboardComponentList::virtualization_enabled
            ),
            Some(true)
        );
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        assert!(scene.read("Field").visible);

        list.with_downcast_mut::<ArtboardComponentList, _>(
            ArtboardComponentList::clear_virtual_window,
        )
        .expect("a list");
        assert!(!scene.read("Field").visible);
    }

    /// A hidden box's own clip is not drawn: its proxy, which saves the
    /// clip, is hidden with it (`LayoutProxy::is_proxy_hidden`). Fade, cut
    /// to 200 wide and clipping at (0, 0), cuts the flight to (0, 0) to
    /// (200, 400) while it shows, the page holding it, and not once it is
    /// hidden, when only the page's, which holds the whole surface, is left
    /// and is not listed.
    #[test]
    fn a_box_flying_under_a_hidden_clipping_box_is_not_cut_by_it() {
        let mut scene = Scene::in_page(faded(1.0));
        assert!(CoreRegistry::set_double_handle(
            &box_record(&scene.page, "Fade"),
            i32::from(crate::css_layout::keys::WIDTH_KIND + 1),
            200.0,
        ));
        scene.take_off();
        scene.pose(translate(0.0, -200.0), 1.0, None);
        assert_clips(
            &scene.read("Field"),
            &[layer(Mat2D::identity(), (0.0, 0.0, 200.0, 400.0), 0.0)],
        );

        hide(&fade_box(&scene));
        scene.page.advance_default(0.0);
        let frame = scene.read("Field");
        assert!(frame.visible);
        assert_clips(&frame, &[]);
    }
}
