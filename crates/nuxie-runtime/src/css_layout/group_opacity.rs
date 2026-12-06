//! A CSS element that fades draws as one picture (docs/CSS_LAYOUT.md, 4.4):
//! a hosted CSS artboard, a CSS box whose opacity is below 1 or that clips
//! both axes, and a Screen, whose flights draw outside its picture. Rive has
//! no save layer, so opacity multiplies down the tree and each paint takes it
//! alone. CSS says an element and its descendants composite as one, so the
//! element draws whole into a canvas and the canvas goes down at the fade,
//! once. Rive-made content keeps upstream's per-paint fade.
use super::lift::{Lift, lift_of};
use super::{
    keys::{ABOVE_RANK, FADE_OUTSIDE},
    record::{LayoutCssStyle, find_in},
};
use crate::source::{
    artboard::Artboard,
    artboard_component_list::ArtboardComponentList,
    bitmap_cache::BitmapCache,
    core::{CoreHandle, CoreObject},
    drawable::{
        BoundsFidelity, DrawRangePrelude, Drawable, DrawableProxy, RuntimeDrawableOccurrence,
    },
    foreground_layout_drawable::ForegroundLayoutDrawable,
    generated::shapes::image_base::ImageBase,
    layout_component::LayoutComponent,
    math::{aabb::Aabb, mat2d::Mat2D},
    offscreen_raster::{
        CachedRaster, CanvasContentScope, K_SHRINK_DRAWS, RasterPlan, hold_raster_allocation,
    },
    renderer::Renderer,
    shapes::shape::Shape,
};
use crate::video::Video;
use nuxie_render_api::{BlendMode, DeferredCanvasHostHandle, ImageSampler};
use std::{collections::HashMap, rc::Rc};

/// Canvases round up to multiples of this.
const CANVAS_STEP: u32 = 64;
/// Device pixels kept around a box for the smoothing of a clip's own edge.
const GUARD_PIXELS: f32 = 2.0;

/// An element's held picture: its canvas, and how many draws in a row have
/// needed less than it.
#[derive(Default)]
pub(crate) struct GroupPicture {
    raster: CachedRaster,
    smaller_draws: u8,
}

impl GroupPicture {
    pub(crate) fn release(&mut self) {
        self.raster.release();
        self.smaller_draws = 0;
    }

    fn holds_canvas(&self) -> bool {
        self.raster.canvas.is_some()
    }

    /// Draws `content` into this picture and composites it at `held`. `area`
    /// is the box `content` can reach, mapped by `place` into the renderer's
    /// current space, with `guard` device pixels around it. None leaves
    /// `renderer` untouched and the fade still to apply.
    fn draw(
        &mut self,
        host: &DeferredCanvasHostHandle,
        renderer: &mut Renderer,
        (place, area, guard): (Mat2D, Aabb, f32),
        held: f32,
        content: impl FnOnce(&mut Renderer),
    ) -> Option<()> {
        let [xx, xy, yx, yy, tx, ty] = renderer.current_transform()?.0;
        let transform = Mat2D::new(xx, xy, yx, yy, tx, ty);
        let mut inverse = Mat2D::default();
        if !transform.invert(&mut inverse) {
            return None;
        }
        if host.borrow().composite_drops_clips() {
            return None;
        }
        let (left, top, need) = device_pixels((transform * place).map_bounding_box(area), guard)?;
        let size = self.fit(need, host)?;
        let canvas = self.raster.canvas.clone()?;
        let image = host.borrow_mut().content_canvas_image(&canvas)?;
        let mut plan = RasterPlan {
            bounds: Aabb::new(left, top, left + need.0 as f32, top + need.1 as f32),
            raster_scale: 1.0,
            width_px: need.0,
            height_px: need.1,
            ..RasterPlan::default()
        };
        hold_raster_allocation(size.0, size.1, &mut plan);
        {
            let mut scope = CanvasContentScope::new(Some(host), Some(&canvas), &plan, 0);
            let canvas_renderer = scope.renderer()?;
            canvas_renderer.transform(nuxie_render_api::Mat2D(*transform.values()));
            content(canvas_renderer);
        }
        // One texel to one device pixel, so nothing resamples. The renderer's
        // own scope applies on top of `held`.
        renderer.save();
        renderer.transform(nuxie_render_api::Mat2D(*inverse.values()));
        renderer.translate(left, top);
        renderer.draw_image(
            Some(image.as_ref()),
            ImageSampler::LINEAR_CLAMP,
            BlendMode::SrcOver,
            held,
        );
        renderer.restore();
        Some(())
    }

    /// Keeps or makes the canvas `need` takes, and answers its size. None
    /// when `need` is past the renderer's real limit or no canvas comes.
    fn fit(&mut self, need: (u32, u32), host: &DeferredCanvasHostHandle) -> Option<(u32, u32)> {
        let limit = host.borrow().max_canvas_dim();
        if need.0 > limit || need.1 > limit {
            return None;
        }
        let have = (self.raster.width_px, self.raster.height_px);
        let size = next_canvas_size(need, have, &mut self.smaller_draws, limit);
        if self.raster.canvas.is_none() || size != have {
            self.raster.canvas = host.borrow_mut().make_content_canvas(size.0, size.1);
            (self.raster.width_px, self.raster.height_px) = size;
        }
        Some(size)
    }
}

/// The canvas after a draw that needs `need`, holding `have`. The first
/// allocation is exact. A later growth takes half again on each axis, so a
/// growing element allocates a few times and not every frame. A canvas larger
/// than its need shrinks after `K_SHRINK_DRAWS` smaller draws. Upstream's
/// `decide_raster_resize` keeps its own cap, so a Screen-sized picture sizes
/// here against the renderer's limit (`limit`) instead.
fn next_canvas_size(
    need: (u32, u32),
    have: (u32, u32),
    smaller_draws: &mut u8,
    limit: u32,
) -> (u32, u32) {
    let exact = (rounded(need.0, limit), rounded(need.1, limit));
    if have.0 == 0 || have.1 == 0 {
        *smaller_draws = 0;
        return exact;
    }
    if need.0 > have.0 || need.1 > have.1 {
        *smaller_draws = 0;
        let grown =
            |need: u32, have: u32| rounded(need.saturating_mul(3).div_ceil(2), limit).max(have);
        return (grown(need.0, have.0), grown(need.1, have.1));
    }
    if exact.0 < have.0 || exact.1 < have.1 {
        *smaller_draws += 1;
        if *smaller_draws < K_SHRINK_DRAWS {
            return have;
        }
        *smaller_draws = 0;
        return exact;
    }
    *smaller_draws = 0;
    have
}

/// Up to the next multiple of `CANVAS_STEP`, stopping at the limit.
fn rounded(pixels: u32, limit: u32) -> u32 {
    pixels
        .div_ceil(CANVAS_STEP)
        .saturating_mul(CANVAS_STEP)
        .min(limit)
}

/// A device box rounded out to whole pixels with `guard` pixels around it:
/// its corner, and its size. A fractional corner would resample the picture.
fn device_pixels(area: Aabb, guard: f32) -> Option<(f32, f32, (u32, u32))> {
    let left = area.left().floor() - guard;
    let top = area.top().floor() - guard;
    let width = area.right().ceil() + guard - left;
    let height = area.bottom().ceil() + guard - top;
    (left.is_finite() && top.is_finite() && width.is_finite() && height.is_finite()).then_some((
        left,
        top,
        (width as u32, height as u32),
    ))
}

/// A host's fade, split: what a hosted artboard's children see, and what its
/// draw applies. Strictly between 0 and 1 a CSS artboard holds the fade for
/// its picture. Zero reaches the children, so every "is it hidden" check keeps
/// its answer, and a Rive-made artboard hands the whole fade down.
pub(crate) fn split_host_fade(css_mode: bool, value: f32) -> (f32, f32) {
    if css_mode && value > 0.0 && value < 1.0 {
        (1.0, value)
    } else {
        (value, 1.0)
    }
}

/// An element's fade as it draws here: its own, times the scope it draws
/// under. A canvas's renderer starts at 1, so an element inside a picture
/// doesn't count that picture's fade.
pub(crate) fn effective_fade(own: f32, renderer: &Renderer) -> f32 {
    own * renderer.current_modulated_opacity().unwrap_or(1.0)
}

/// Runs `draw` with `hosted`'s held fade back on as a scope: today's fade, paint
/// by paint, and one a child with a box reads as its own effective fade.
pub(crate) fn under_held_fade<R>(
    hosted: Option<&CoreHandle>,
    renderer: &mut Renderer,
    draw: impl FnOnce(&mut Renderer) -> R,
) -> R {
    let held = hosted
        .and_then(|hosted| hosted.with_downcast::<Artboard, _>(Artboard::held_fade))
        .unwrap_or(1.0);
    if held >= 1.0 {
        return draw(renderer);
    }
    renderer.save();
    renderer.modulate_opacity(held);
    let result = draw(renderer);
    renderer.restore();
    result
}

/// Draws a hosted artboard: as one picture while its effective fade is below
/// 1 and it can take one, and otherwise through `draw`, its usual draw, with
/// any held fade back on as a scope. `plain` is false under a draw visitor or a
/// mesh bypass, whose draws a picture would change.
pub(crate) fn draw_hosted(
    hosted: &CoreHandle,
    renderer: &mut Renderer,
    plain: bool,
    draw: impl FnOnce(&mut Renderer),
) {
    if let Some(held) = hosted
        .with_downcast::<Artboard, _>(held_screen_fade)
        .flatten()
    {
        return draw_screen(hosted, renderer, held, plain, draw);
    }
    let read = hosted.with_downcast::<Artboard, _>(|artboard| {
        let fades = artboard.base.base.is_css_mode() && artboard.child_opacity() != 0.0;
        (fades, artboard.held_fade())
    });
    let Some((true, held)) = read else {
        return draw(renderer);
    };
    let effective = effective_fade(held, renderer);
    if effective >= 1.0 {
        release(hosted);
        return draw(renderer);
    }
    if plain
        && effective > 0.0
        && !has_enabled_cache(hosted)
        && !is_lone_picture(hosted)
        && draw_picture(hosted, renderer, held)
    {
        return;
    }
    release(hosted);
    under_held_fade(Some(hosted), renderer, draw);
}

fn draw_picture(hosted: &CoreHandle, renderer: &mut Renderer, held: f32) -> bool {
    let Some(host) = canvas_host(hosted) else {
        return false;
    };
    let Term::Area(area) = box_term(hosted) else {
        return false;
    };
    let Some(place) = hosted.with_downcast::<Artboard, _>(Artboard::content_transform) else {
        return false;
    };
    // Out of the artboard for the draw: the renderer can reenter its owner.
    let Some(mut picture) = hosted
        .with_downcast_mut::<Artboard, _>(|artboard| std::mem::take(&mut artboard.group_picture))
    else {
        return false;
    };
    let drew = picture
        .draw(
            &host,
            renderer,
            (place, area, GUARD_PIXELS),
            held,
            |canvas| {
                Artboard::draw_content_with_visitor_handle(hosted, canvas, None);
            },
        )
        .is_some();
    hosted.with_downcast_mut::<Artboard, _>(|artboard| artboard.group_picture = picture);
    drew
}

fn release(hosted: &CoreHandle) {
    hosted.with_downcast_mut::<Artboard, _>(|artboard| artboard.group_picture.release());
}

/// The canvases `artboard` draws through, when its factory has them.
fn canvas_host(artboard: &CoreHandle) -> Option<DeferredCanvasHostHandle> {
    artboard
        .with_downcast::<Artboard, _>(Artboard::factory)
        .flatten()?
        .with_factory_mut(|factory| factory.canvas_content_host())
}

/// Whether an element holds its own fade out of what it and its children draw
/// at, to apply it to its picture or as a scope at its draw. Two do. A CSS
/// box does at an own fade strictly between 0 and 1, in a run that holds its
/// whole subtree (`box_run_is_whole`), whether or not it clips; zero reaches
/// its children, so every "is it hidden" check keeps its answer. A Screen
/// does at an own fade below 1, zero included, because its flights still draw
/// at its zero. Any other artboard hands its own opacity down as before. Read
/// by the writer of render opacity, the draw and a flight's pose, so the three
/// can't disagree.
pub(crate) fn holds_fade(element: &dyn CoreObject) -> bool {
    match element.as_artboard() {
        Some(artboard) => screen_holds_fade(artboard),
        None => element.as_layout_component().is_some_and(box_holds_fade),
    }
}

fn box_holds_fade(layout: &LayoutComponent) -> bool {
    let own = layout.effective_own_opacity();
    // A zoomed copy flying in place leaves its own opacity out.
    use crate::mechanical_port::source::generated::core_registry::CoreCapabilities;
    let skips_own = layout
        .as_transform_component()
        .is_some_and(|transform| transform.opacity_root == super::lift::OpacityRoot::Nothing);
    !skips_own && own > 0.0 && own < 1.0 && box_run_is_whole(layout)
}

/// Whether a CSS box's rule gives it a picture while its effective fade is
/// strictly between 0 and 1. A box does while it holds its fade
/// (`box_holds_fade`), whether or not it clips, as Chrome does, and one
/// that clips both axes does at any own fade, so a box at its own 1 under a
/// fading scope takes its picture too. A box at its own 1 that doesn't clip
/// takes none, and pays for none. `box_picture` reads it.
fn box_takes_picture(layout: &LayoutComponent) -> bool {
    box_holds_fade(layout) || (layout.clipped_axes() == (true, true) && box_run_is_whole(layout))
}

/// The one answer to whether a CSS box draws its run from `proxy` as one
/// picture, and the area that picture takes, in its artboard's space: the
/// draw reads it (`draw_box`). The box takes one when its rule gives it one
/// (`box_takes_picture`) and its run has no flight in it and isn't a lone
/// picture, nor the empty run of a box at `visibility: hidden`. A box that
/// clips both axes takes its overflow clip and own paints (`clipped_box`).
/// Any other takes what its run draws (`drawn_run`). In the ordinary pass on
/// the main surface (`may_borrow_crop`), that bound is cut to the clip in
/// force above it (`semantic_provider::clip_in_force`), and when its run has
/// no exact bound (a text with paint path effects, a `TextInput`, a host that
/// doesn't clip, a list, a mesh, a video) it takes that clip in force alone. Inside any kept offscreen
/// raster or lift pass, no crop is borrowed from above: an exact bound
/// keeps its tight picture, and an unknown bound takes no picture and fades
/// paint by paint. None also when the ordinary pass finds no clip bounding
/// both axes up to the surface.
fn box_picture(
    root: &CoreHandle,
    proxy: &RuntimeDrawableOccurrence,
    owner: &CoreHandle,
) -> Option<(RuntimeDrawableOccurrence, Aabb)> {
    let (clips, paints_hidden) = owner
        .with(|object| {
            object
                .as_layout_component()
                .filter(|layout| box_takes_picture(layout))
                .map(|layout| {
                    (
                        layout.clipped_axes() == (true, true),
                        layout.keeps_scope_hidden(),
                    )
                })
        })
        .flatten()?;
    // A box at `visibility: hidden` whose content draws nothing draws
    // nothing at all, so it takes no picture.
    let run = box_run(proxy, owner).filter(|run| !run.lone && !(paints_hidden && run.empty))?;
    let term = if clips {
        owner
            .with_mut(|object| object.as_layout_component_mut().map(clipped_box))
            .flatten()?
    } else {
        // Read out of the box's borrow: its proxy's bound reads the box, and
        // the walk of the clips above it starts at the box.
        let in_force = may_borrow_crop(owner)
            .then(|| crate::source::semantic::semantic_provider::clip_in_force(owner))
            .flatten();
        match (drawn_run(root, proxy, &run.end), in_force) {
            (Term::Area(area), Some(clip)) => Term::of(overlap(area, clip)),
            (Term::Unknown, Some(clip)) => Term::of(clip),
            (term, _) => term,
        }
    };
    let Term::Area(area) = term else {
        return None;
    };
    Some((run.end, area))
}

/// Whether `owner` is drawing in the ordinary pass on the main surface and
/// may borrow a crop from above (`semantic_provider::clip_in_force`). False
/// when any artboard on `owner`'s host chain is drawing into a kept offscreen
/// raster (`BitmapCache`, `NestedArtboardMeshHost`, `ArtboardPaintSource`, or
/// a `LayerMask` content or source canvas) or executing a lift pass (any
/// `ScreenPass` of a lifted Screen, or a flight via `drawing_lift`).
fn may_borrow_crop(owner: &CoreHandle) -> bool {
    let mut board = owner
        .with(|object| object.component_artboard_handle())
        .flatten();
    let mut seen = std::collections::HashSet::new();
    while let Some(current) = board {
        if !seen.insert(current.clone()) {
            return false;
        }
        let Some((blocked, host)) = current.with_downcast::<Artboard, _>(|artboard| {
            (artboard.in_raster_or_lift_pass(), artboard.host())
        }) else {
            return false;
        };
        if blocked {
            return false;
        }
        board = host
            .and_then(|host| host.with(|object| object.component_artboard_handle()))
            .flatten();
    }
    true
}

/// Whether a CSS box's run in the sorted list, its proxy, its content and then
/// the box, holds its whole subtree, so a picture of the run is a picture of
/// the box. The CSS sort keeps a box's subtree together while it clips, and
/// while its own opacity below 1 makes it a stacking context
/// (`fades_as_context`).
fn box_run_is_whole(layout: &LayoutComponent) -> bool {
    (layout.clipped_axes() == (true, true) || fades_as_context(layout))
        && layout.is_css_mode()
        && !layout.is_artboard()
        && run_holds_subtree(layout)
}

/// Whether a CSS box's own opacity below 1 makes it a stacking context, which
/// keeps its subtree together in the sort (docs/CSS_LAYOUT.md, 4.4), the
/// opacity half of `LayoutComponent::css_effect_stacking_context`. Read live,
/// as the sort reads it, and the sort runs again when the opacity crosses 1.
/// The sort reads it while it holds the artboard's borrow, so it reads
/// nothing of the artboard: it runs only where there are no draw rules.
pub(crate) fn fades_as_context(layout: &LayoutComponent) -> bool {
    layout.effective_own_opacity() < 1.0 && layout.is_css_mode() && !layout.is_artboard()
}

/// Whether `layout` opens a save/restore bracket (or picture) in the draw
/// list: any clipping box, or a CSS box that fades as its own stacking context
/// when the artboard has no draw rules. Read by `sort_draw_order` (for CSS
/// boxes, to keep Rive clipping shapes outside the bracket),
/// `paint_order::spans` (for flight escapes), and
/// `LayoutComponent::draw_proxy_scoped` (for fade-only saves).
pub(crate) fn box_opens_bracket(layout: &LayoutComponent, has_draw_rules: bool) -> bool {
    layout.clips() || (!has_draw_rules && fades_as_context(layout))
}

/// Whether a CSS box's run, its proxy, its content and then the box, holds
/// its subtree. The CSS sort keeps it whole, and runs only where the box's
/// artboard has no draw rules. Draw rules keep Rive's order, which can move
/// the box's draw or its content out of its run, so a box there keeps Rive's
/// per-paint fade and takes no picture. Draw targets are file objects, set at
/// load, so this moves with no write. The box reaches its artboard as its
/// clip's save does, and nothing that asks holds the artboard's borrow.
fn run_holds_subtree(layout: &LayoutComponent) -> bool {
    layout
        .with_artboard(|artboard| !artboard.has_draw_rules())
        .unwrap_or(false)
}

/// The fade a box's draw applies itself: its own while it holds it, and 1
/// when its children carry it.
pub(crate) fn held_box_fade(layout: &LayoutComponent) -> f32 {
    if box_holds_fade(layout) {
        layout.effective_own_opacity()
    } else {
        1.0
    }
}

/// The fades the boxes above `component` hold out of its render opacity,
/// multiplied, up to its artboard: what that number would carry if none of
/// them drew as a picture. A flight's pose reads it (decisions 68 and 69).
pub(crate) fn held_above(component: &CoreHandle) -> f32 {
    let mut fade = 1.0;
    let mut parent = component
        .with(|object| object.component_parent_handle())
        .flatten();
    while let Some(current) = parent {
        let Some((held, next)) = current
            .with(|object| {
                if object.as_artboard().is_some() {
                    return None;
                }
                let held = object.as_layout_component().map_or(1.0, held_box_fade);
                Some((held, object.component_parent_handle()))
            })
            .flatten()
        else {
            break;
        };
        fade *= held;
        parent = next;
    }
    fade
}

/// Every fade `component`'s render opacity leaves out of what it shows at,
/// multiplied, read along the walk its draw takes. On each artboard: the
/// held fade of the node the walk came from and of each box above it,
/// except, where a Screen's draw lifts that node above every row, the boxes
/// the `Above` pass leaves out, as the clip walk leaves out their clips
/// (`lifted_on`, `marked_above`). Then what the artboard's draw applies
/// itself (`draw_hosted`): a Screen's own fade, except to what draws
/// outside its picture at its own strength (`ScreenLayer`), as the
/// visibility walk reads it, and any other artboard's held part of its
/// host's fade. Then on to its host. A platform view laid over the box
/// takes its render opacity times this.
pub(crate) fn held_out_of(component: &CoreHandle) -> f32 {
    let mut fade = 1.0;
    let mut from = component.clone();
    let mut seen = std::collections::HashSet::new();
    loop {
        let Some(board) = from
            .with(|object| object.component_artboard_handle())
            .flatten()
        else {
            break;
        };
        if !seen.insert(board.clone()) {
            break;
        }
        let lifted = lifted_on(&board, &from);
        let mut node = Some(from.clone());
        while let Some(current) = node {
            let Some((held, next)) = current
                .with(|object| {
                    if object.as_artboard().is_some() {
                        return None;
                    }
                    let held = object.as_layout_component().map_or(1.0, held_box_fade);
                    Some((held, object.component_parent_handle()))
                })
                .flatten()
            else {
                break;
            };
            if !lifted || marked_above(&current) {
                fade *= held;
            }
            node = next;
        }
        let Some((screen, held, host)) = board.with_downcast::<Artboard, _>(|artboard| {
            (
                held_screen_fade(artboard),
                artboard.held_fade(),
                artboard.host(),
            )
        }) else {
            break;
        };
        fade *= match screen {
            Some(screen)
                if screen < 1.0
                    && matches!(
                        screen_layer_of(&board, &from),
                        ScreenLayer::OwnStrength | ScreenLayer::Above
                    ) =>
            {
                1.0
            }
            Some(screen) => screen,
            None => held,
        };
        let Some(host) = host else {
            break;
        };
        from = host;
    }
    fade
}

/// What a box's draw did with its run.
pub(crate) enum BoxDrawn {
    /// No picture: the run draws entry by entry, from the box's own paint.
    Entries,
    /// The whole run is in the picture: the range moves to its end, the box.
    Whole(RuntimeDrawableOccurrence),
    /// In a Screen's draw, the picture left out what draws otherwise: a
    /// picture never holds a marked descendant. `layer` is the box's.
    LeftOut {
        end: RuntimeDrawableOccurrence,
        layer: ScreenLayer,
    },
}

/// Draws a CSS box that takes a picture (`box_picture`), from `proxy`,
/// its own paint, as one picture while its effective fade is below 1 and it
/// can take one. `Entries` leaves the run to draw as usual, where a box that
/// holds its fade puts it back as a scope
/// (`LayoutComponent::draw_proxy`). `plain` is false under a draw visitor,
/// whose draws a picture would change. In a Screen's draw, `pass`, the
/// picture holds what answers as the box does and leaves the rest out
/// (`past_box`).
pub(crate) fn draw_box(
    root: &CoreHandle,
    renderer: &mut Renderer,
    proxy: &RuntimeDrawableOccurrence,
    plain: bool,
    pass: Option<&ScreenPass>,
) -> BoxDrawn {
    let Some(owner) = proxy.with_proxy(DrawableProxy::owner_handle) else {
        return BoxDrawn::Entries;
    };
    let Some((own, held, has_canvas)) = owner
        .with(|object| {
            let layout = object.as_layout_component()?;
            (layout.is_css_mode() && !layout.is_artboard()).then(|| {
                (
                    layout.effective_own_opacity(),
                    held_box_fade(layout),
                    layout.group_picture.holds_canvas(),
                )
            })
        })
        .flatten()
    else {
        return BoxDrawn::Entries;
    };
    let effective = effective_fade(own, renderer);
    let layer = pass.map(|pass| pass.list.layer(proxy));
    let hold = pass.zip(layer).map(|(pass, layer)| pass.hold(layer));
    let drew = (plain && effective > 0.0 && effective < 1.0)
        .then(|| box_picture(root, proxy, &owner))
        .flatten()
        .and_then(|(end, area)| {
            draw_box_picture(root, renderer, proxy, &owner, (end, area), held, hold)
        });
    if drew.is_none() && has_canvas {
        owner.with_mut(|object| {
            if let Some(layout) = object.as_layout_component_mut() {
                layout.group_picture.release();
            }
        });
    }
    match (drew, layer) {
        (None, _) => BoxDrawn::Entries,
        (Some((end, true)), Some(layer)) => BoxDrawn::LeftOut { end, layer },
        (Some((end, _)), _) => BoxDrawn::Whole(end),
    }
}

/// Where the range goes after `drawn`, a box's draw from `proxy`: past the
/// run when it is all in the picture, and otherwise None, to go on entry by
/// entry. A picture that left out what draws otherwise moves on as well in a
/// pass that draws into a picture, which then left it out too, since that
/// pass draws none of it. A pass on the renderer re-enters the box to draw
/// what it left out: its own paints skipped, its clip saved and its held
/// fade on as a scope, and from there what answers as the box does is
/// skipped, to the box, which restores the clip (`ScreenPass::step`).
pub(crate) fn past_box(
    drawn: BoxDrawn,
    pass: Option<&mut ScreenPass>,
    proxy: &RuntimeDrawableOccurrence,
    renderer: &mut Renderer,
) -> Option<RuntimeDrawableOccurrence> {
    match (drawn, pass) {
        (BoxDrawn::Entries, _) => None,
        (BoxDrawn::Whole(end), _) | (BoxDrawn::LeftOut { end, .. }, None) => Some(end),
        (BoxDrawn::LeftOut { end, .. }, Some(pass))
            if matches!(pass.kind, ScreenPassKind::Hold(_)) =>
        {
            pass.left_out = true;
            Some(end)
        }
        (BoxDrawn::LeftOut { end, layer }, Some(pass)) => {
            save_box_clip(proxy, renderer);
            pass.reentered.push((end, layer));
            None
        }
    }
}

/// A box's run in the sorted list, which the sort keeps whole for a box that
/// clips or fades (`box_run_is_whole`): its proxy, its content, then the box,
/// whose draw restores what its proxy saved.
struct BoxRun {
    end: RuntimeDrawableOccurrence,
    /// Its content is one image and nothing else, so it keeps its per-paint
    /// fade. A drawable that won't draw is nothing, and so is a paintless Shape.
    lone: bool,
    /// Nothing in its content draws, by the same count.
    empty: bool,
}

fn box_run(proxy: &RuntimeDrawableOccurrence, owner: &CoreHandle) -> Option<BoxRun> {
    let end = RuntimeDrawableOccurrence::Authored(owner.clone());
    let mut content = LoneContent::default();
    let mut current = proxy.with(Drawable::prev_drawable).flatten();
    while let Some(drawable) = current {
        if drawable == end {
            return Some(BoxRun {
                end: drawable,
                lone: content.is_lone_picture(),
                empty: content.drawn == 0,
            });
        }
        // A flight in the run draws out of the box's clip, which its picture
        // would hold: the box draws entry by entry instead.
        if lift_of(&drawable).is_some() {
            return None;
        }
        current = drawable.with(Drawable::prev_drawable).flatten();
        if drawable.is_clip_start() || drawable.is_clip_end() || !drawable.will_draw() {
            continue;
        }
        content.add(&drawable);
    }
    None
}

/// Draws a box's run from `proxy` to `end` into its picture of `area`
/// (`box_picture`): its own paints at the strength its children see, its
/// clip, its content and the clip's restore. The picture goes down at
/// `held`, under whatever scope `renderer` holds. In a Screen's draw `hold`
/// is the box's pass, which leaves out of the content what answers
/// otherwise. Answers `end`, and whether anything was left out.
fn draw_box_picture(
    root: &CoreHandle,
    renderer: &mut Renderer,
    proxy: &RuntimeDrawableOccurrence,
    owner: &CoreHandle,
    (end, area): (RuntimeDrawableOccurrence, Aabb),
    held: f32,
    hold: Option<ScreenPass>,
) -> Option<(RuntimeDrawableOccurrence, bool)> {
    let host = canvas_host(root)?;
    // Out of the box for the draw: its proxy and its draw borrow it.
    let mut picture = owner
        .with_mut(|object| {
            object
                .as_layout_component_mut()
                .map(|layout| std::mem::take(&mut layout.group_picture))
        })
        .flatten()?;
    let mut left_out = false;
    let drew = picture.draw(
        &host,
        renderer,
        (Mat2D::default(), area, GUARD_PIXELS),
        held,
        |canvas| {
            owner.with_mut(|object| {
                if let Some(layout) = object.as_layout_component_mut() {
                    layout.draw_proxy_with(canvas, 1.0);
                }
            });
            let content = proxy.with(Drawable::prev_drawable).flatten();
            left_out = Artboard::draw_drawable_range_holding(
                root,
                canvas,
                content,
                Some(end.clone()),
                hold,
            );
            end.draw(canvas);
        },
    );
    owner.with_mut(|object| {
        if let Some(layout) = object.as_layout_component_mut() {
            layout.group_picture = picture;
        }
    });
    drew.map(|()| (end, left_out))
}

/// A Screen: a CSS row of a list whose artboard clips and has no host of its
/// own, the page's `screens`, with no clip of its own: neither its `clip` nor
/// its record's overflow on either axis. Its box is the page's frame
/// (`screen_box`). A row anywhere else isn't one, so an ordinary list never
/// makes a surface-sized picture per row.
pub(crate) fn is_screen(artboard: &Artboard) -> bool {
    let layout = &artboard.base.base;
    layout.is_css_mode()
        && !artboard.clip()
        && layout.clipped_axes() == (false, false)
        && artboard.is_page_row()
}

fn screen_holds_fade(artboard: &Artboard) -> bool {
    artboard.base.base.opacity() < 1.0 && is_screen(artboard)
}

/// The fade a Screen's draw applies itself: its own while it holds it, and
/// 1 when its children carry it. None for anything but a Screen.
fn held_screen_fade(artboard: &Artboard) -> Option<f32> {
    is_screen(artboard).then(|| {
        if screen_holds_fade(artboard) {
            artboard.base.base.opacity().max(0.0)
        } else {
            1.0
        }
    })
}

/// Whether a Screen's draw reads its fade as 0: any own opacity at or below
/// 0, an easing's overshoot included (`held_screen_fade`). The visibility
/// walk asks this, so it reads the zero the draw does.
pub(crate) fn screen_fade_is_zero(artboard: &Artboard) -> bool {
    held_screen_fade(artboard) == Some(0.0)
}

/// Where an entry of a Screen's draw list draws while the Screen fades. The
/// draw and the visibility walk both read `ScreenList`, so they can't
/// disagree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScreenLayer {
    /// Marks 0 and 1 below the Screen's first flight: in its picture, each
    /// in its place in paint order. Hidden at its zero.
    Picture,
    /// Mark 0 after the first flight: outside the picture, under a scope at
    /// the Screen's fade. Hidden at its zero.
    Scope,
    /// A flight and all it draws, mark 1 at or above the first
    /// flight, and mark 2: outside the picture, at its own strength. Visible
    /// at the Screen's zero.
    OwnStrength,
    /// Mark 3: left out of every pass of the Screen and drawn after every
    /// row of its list, at its own strength, by its rank (`draw_lifted`).
    /// Visible at the Screen's zero.
    Above,
}

/// An element's mark, its record's `fadeOutside`: where a fading Screen draws
/// it and what it holds (docs/live-moves.md). A mark applies to the element
/// and all under it, and a mark under a marked element adds nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// 0, the default: in the Screen's picture.
    Inside,
    /// 1: below the Screen's first flight, in its picture as a mark of 0
    /// is, so it keeps its place in paint order and its own fade multiplies
    /// the Screen's, as an element under CSS group opacity does. Above the
    /// first flight, outside the picture at its own strength.
    Outside,
    /// 2: outside it, at its own strength.
    OwnStrength,
    /// 3: above every row of its list, at its own strength, ordered by its
    /// record's `aboveRank`.
    Above,
}

impl Mark {
    /// A value between two marks reads as the nearer, and one that isn't a
    /// number as 0.
    fn of(value: f32) -> Self {
        if value >= 2.5 {
            Self::Above
        } else if value >= 1.5 {
            Self::OwnStrength
        } else if value >= 0.5 {
            Self::Outside
        } else {
            Self::Inside
        }
    }

    /// Where an element with this mark draws, before the first flight or
    /// past it.
    fn layer(self, past_first: bool) -> ScreenLayer {
        match (self, past_first) {
            (Self::Above, _) => ScreenLayer::Above,
            (Self::OwnStrength, _) | (Self::Outside, true) => ScreenLayer::OwnStrength,
            (Self::Inside, true) => ScreenLayer::Scope,
            (Self::Inside | Self::Outside, false) => ScreenLayer::Picture,
        }
    }
}

/// The marks a Screen's elements draw by, each read once: the outermost mark
/// on the element or above it on its artboard, with the rank of the record
/// that gives it (0 for any mark but 3).
#[derive(Default)]
struct Marks(HashMap<CoreHandle, (Mark, f32)>);

impl Marks {
    fn of(&mut self, node: &CoreHandle) -> (Mark, f32) {
        let mut above = (Mark::Inside, 0.0);
        let mut unread = Vec::new();
        let mut current = Some(node.clone());
        while let Some(handle) = current {
            if let Some(&mark) = self.0.get(&handle) {
                above = mark;
                break;
            }
            let Some((own, parent)) = handle
                .with(|object| {
                    object
                        .as_artboard()
                        .is_none()
                        .then(|| (own_mark(object), object.component_parent_handle()))
                })
                .flatten()
            else {
                break;
            };
            unread.push((handle, own));
            current = parent;
        }
        for (handle, own) in unread.into_iter().rev() {
            if above.0 == Mark::Inside {
                above = own;
            }
            self.0.insert(handle, above);
        }
        above
    }
}

/// The mark on an element's own record, a box's or for a slot the one among
/// its children, and for a mark of 3 its rank (0 when it isn't a number).
fn own_mark(object: &dyn CoreObject) -> (Mark, f32) {
    let record = match object.as_layout_component() {
        Some(layout) => layout.css_record(),
        None => object
            .as_container_component()
            .and_then(|container| find_in(container.children())),
    };
    let read = |key| {
        record.as_ref().and_then(|record| {
            record
                .with_downcast::<LayoutCssStyle, _>(|record| record.number(key))
                .flatten()
        })
    };
    let mark = read(FADE_OUTSIDE).map_or(Mark::Inside, Mark::of);
    let rank = match mark {
        // + 0.0 reads -0 as 0, so equal ranks compare equal.
        Mark::Above => {
            read(ABOVE_RANK)
                .filter(|rank| rank.is_finite())
                .unwrap_or(0.0)
                + 0.0
        }
        _ => 0.0,
    };
    (mark, rank)
}

/// Where each entry of a Screen's sorted draw list draws, from one read of
/// the list in draw order: a flight at its own strength, and
/// anything else by its mark and whether the first flight is past
/// (`Mark::layer`). With no flight, everything is before the first. A mask
/// run stays whole, since a mask keeps one content canvas: everything in it
/// answers as the run's start does, by the marks on what the mask sits on
/// and above it, so a mark inside the run doesn't count. No flight sits in
/// a run. The draw reads the list once a frame, the walk on each ask, live,
/// because Android asks after the scene step and before drawing. The read
/// keeps each entry's layer by its marks; how a draw reads them, `lifts`
/// and `whole`, applies when an entry is asked about (`layer`).
#[derive(Clone)]
pub(crate) struct ScreenList {
    layers: Rc<HashMap<RuntimeDrawableOccurrence, ScreenLayer>>,
    /// Each entry marked 3, and its rank.
    ranks: Rc<HashMap<RuntimeDrawableOccurrence, f32>>,
    /// The ranks the entries marked 3 hold, each once, lowest first.
    above: Rc<Vec<f32>>,
    /// Some entry draws outside the picture, other than one marked 3.
    outside: bool,
    /// The list holds a flight.
    flight: bool,
    /// The draw lifts what is marked 3 above every row, as a plain one does.
    /// Otherwise it answers as 2, at its own strength in place.
    lifts: bool,
    /// A Screen at 1 during a step (`ScreenPassKind::Whole`): only what is
    /// marked 3 is split out, and everything else answers `OwnStrength`, as
    /// a plain draw at 1 draws it, a box's picture holding all of its run.
    whole: bool,
}

impl ScreenList {
    /// The list of `screen`. Only a draw whose list draws above every row
    /// after it, a plain one, `lifts`: under a draw visitor or a mesh bypass
    /// a mark of 3 answers as 2, at its own strength in place.
    fn of(screen: &CoreHandle, lifts: bool) -> Option<Self> {
        let (mut current, skip) = screen.with_downcast::<Artboard, _>(|artboard| {
            (
                artboard.first_drawable(),
                Rc::clone(&artboard.lifts.borrow().skip),
            )
        })?;
        let mut marks = Marks::default();
        let (mut layers, mut ranks, mut above) = (HashMap::new(), HashMap::new(), Vec::new());
        let (mut past_first, mut outside) = (false, false);
        // The answer of the mask run being read, its rank, and how many runs
        // deep.
        let mut run: Option<(ScreenLayer, f32, usize)> = None;
        while let Some(entry) = current {
            current = entry.with(Drawable::prev_drawable).flatten();
            // A copy flying in place draws in its lift, not here
            // (css_layout/lift.rs): no mark of its counts for the step.
            if skip.contains(&entry) {
                continue;
            }
            let (layer, rank) = if lift_of(&entry).is_some() {
                past_first = true;
                (ScreenLayer::OwnStrength, 0.0)
            } else if let Some((layer, rank, _)) = run {
                (layer, rank)
            } else {
                let (mark, rank) =
                    entry_node(&entry).map_or((Mark::Inside, 0.0), |node| marks.of(&node));
                (mark.layer(past_first), rank)
            };
            if entry.is_mask_start() {
                run = Some((layer, rank, run.map_or(1, |(_, _, depth)| depth + 1)));
            } else if entry.is_mask_end() {
                run = run
                    .filter(|&(_, _, depth)| depth > 1)
                    .map(|(layer, rank, depth)| (layer, rank, depth - 1));
            }
            if layer == ScreenLayer::Above {
                if !above.contains(&rank) {
                    above.push(rank);
                }
                ranks.insert(entry.clone(), rank);
            } else {
                outside |= layer != ScreenLayer::Picture;
            }
            layers.insert(entry, layer);
        }
        above.sort_by(f32::total_cmp);
        Some(Self {
            layers: Rc::new(layers),
            ranks: Rc::new(ranks),
            above: Rc::new(above),
            outside,
            flight: past_first,
            lifts,
            whole: false,
        })
    }

    /// This list as a Screen at 1 during a step reads it.
    fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    /// The ranks this draw lifts above every row, lowest first: none when it
    /// doesn't lift.
    fn above(&self) -> &[f32] {
        if self.lifts { &self.above } else { &[] }
    }

    /// Some entry draws outside the Screen's picture and not above every row.
    fn outside(&self) -> bool {
        self.outside || (!self.lifts && !self.above.is_empty())
    }

    /// The rank of an entry that answers `Above`.
    fn rank(&self, entry: &RuntimeDrawableOccurrence) -> Option<f32> {
        self.lifts.then(|| self.ranks.get(entry).copied()).flatten()
    }

    /// Where `entry` draws in this draw. One the read didn't meet, which a
    /// draw's callback has linked in since, draws in the picture.
    fn layer(&self, entry: &RuntimeDrawableOccurrence) -> ScreenLayer {
        match self.marked(entry) {
            ScreenLayer::Above if !self.lifts => ScreenLayer::OwnStrength,
            ScreenLayer::Above => ScreenLayer::Above,
            _ if self.whole => ScreenLayer::OwnStrength,
            layer => layer,
        }
    }

    /// Where `entry` draws by its marks alone, whatever the draw.
    fn marked(&self, entry: &RuntimeDrawableOccurrence) -> ScreenLayer {
        self.layers
            .get(entry)
            .copied()
            .unwrap_or(ScreenLayer::Picture)
    }

    /// Each entry of `screen`'s list and where its marks put it, in draw
    /// order. The map's own order changes from one read to the next. A draw
    /// visitor or a step reads the same marks differently, which is no change
    /// to report, so the fingerprint is the marks' alone.
    #[cfg(any(test, feature = "testing"))]
    fn fingerprint(&self, screen: &CoreHandle) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let mut current = screen
            .with_downcast::<Artboard, _>(Artboard::first_drawable)
            .flatten();
        while let Some(entry) = current {
            current = entry.with(Drawable::prev_drawable).flatten();
            entry.hash(&mut hasher);
            (self.marked(&entry) as u8).hash(&mut hasher);
            self.ranks
                .get(&entry)
                .map(|rank| rank.to_bits())
                .hash(&mut hasher);
        }
        hasher.finish()
    }
}

/// The element an entry draws for: itself, or a proxy's owner, which is a
/// box for its own paint and a mask for its run's markers.
fn entry_node(entry: &RuntimeDrawableOccurrence) -> Option<CoreHandle> {
    entry
        .authored_handle()
        .or_else(|| entry.with_proxy(DrawableProxy::owner_handle))
}

/// Where `element`, on the Screen `screen`, draws: where the first entry of
/// the sorted list that draws for it, it or anything under it, draws. One
/// no entry draws for reads by its mark, past the first flight when there
/// is one. The visibility walk asks while the Screen reads 0.
pub(crate) fn screen_layer_of(screen: &CoreHandle, element: &CoreHandle) -> ScreenLayer {
    let Some(list) = ScreenList::of(screen, true) else {
        return ScreenLayer::Picture;
    };
    let mut current = screen
        .with_downcast::<Artboard, _>(Artboard::first_drawable)
        .flatten();
    while let Some(entry) = current {
        current = entry.with(Drawable::prev_drawable).flatten();
        if draws_for(&entry, element) {
            return list.layer(&entry);
        }
    }
    Marks::default().of(element).0.layer(list.flight)
}

/// Whether a plain draw of `screen` lifts `element` above every row: the
/// Screen fades or its page has a step running, and `element` answers
/// `Above` there. The visibility walk asks, from the first node it meets on
/// the Screen, so it leaves out the box clips the `Above` pass leaves out
/// (`marked_above`). It reads the Screen's own fade, as the draw does unless
/// something above the Screen fades it too.
pub(crate) fn lifted_on(screen: &CoreHandle, element: &CoreHandle) -> bool {
    let fades = screen
        .with_downcast::<Artboard, _>(held_screen_fade)
        .flatten()
        .is_some_and(|held| held < 1.0);
    (fades || (is_screen_handle(screen) && step_runs(screen)))
        && screen_layer_of(screen, element) == ScreenLayer::Above
}

fn is_screen_handle(screen: &CoreHandle) -> bool {
    screen
        .with_downcast::<Artboard, _>(is_screen)
        .unwrap_or(false)
}

/// Whether `node` is marked 3 or sits under a mark of 3 on its artboard:
/// what the `Above` pass draws, its box clips with it. Its other ancestors'
/// box clips are left out.
pub(crate) fn marked_above(node: &CoreHandle) -> bool {
    Marks::default().of(node).0 == Mark::Above
}

/// Whether `entry` draws for `element`: it is the element, or the own paint
/// of a box that is, or sits under it on the element's artboard.
pub(crate) fn draws_for(entry: &RuntimeDrawableOccurrence, element: &CoreHandle) -> bool {
    let mut node = entry_node(entry);
    while let Some(current) = node {
        if current == *element {
            return true;
        }
        node = current
            .with(|object| {
                if object.as_artboard().is_some() {
                    None
                } else {
                    object.component_parent_handle()
                }
            })
            .flatten();
    }
    false
}

/// Which of a Screen's draws a draw of its content is.
#[derive(Clone, Copy, PartialEq)]
enum ScreenPassKind {
    /// Into a picture: only what answers this layer. Pass one is the
    /// Screen's picture, at `Picture`. In a Screen's draw a box's picture
    /// holds what answers as the box does.
    Hold(ScreenLayer),
    /// Pass two, on the renderer: the rest, the Screen's own paints left out.
    Outside,
    /// No picture: every entry and the Screen's own paints under a scope at
    /// its fade, but what draws at its own strength.
    Fallback,
    /// A Screen at 1 during a step whose list holds a mark of 3: every entry
    /// and the Screen's own paints as a plain draw draws them, less what
    /// answers `Above`.
    Whole,
    /// After every row of its list: only what answers `Above` at this rank,
    /// at its own strength. Its ancestors' box clips are left out, and so
    /// are the Screen's own paints.
    Above(f32),
}

/// One of a Screen's draws, which `draw_screen` sets on the Screen and the
/// draw of its content takes (`Artboard::draw_content_with_visitor_handle`),
/// or a box's picture inside one (`draw_box`).
pub(crate) struct ScreenPass {
    kind: ScreenPassKind,
    fade: f32,
    /// The Screen's effective fade is 0: what rides it draws nothing and makes
    /// no canvas (ruling U12).
    gone: bool,
    list: ScreenList,
    /// The boxes this pass re-entered after their pictures went down,
    /// innermost last: each box's own entry, which ends its run, and the
    /// layer it answers.
    reentered: Vec<(RuntimeDrawableOccurrence, ScreenLayer)>,
    /// A picture this pass draws into left something out.
    left_out: bool,
}

/// What a Screen's draw does with an entry its prelude would draw.
#[derive(Clone, Copy)]
pub(crate) enum ScreenStep {
    /// Draw it as usual.
    Draw,
    /// Leave it out.
    Skip,
    /// A box's own paint left in a picture: save its clip with its held fade
    /// on, for what draws outside under it, and paint nothing.
    Clip,
    /// Draw it as one entry under a scope at this fade.
    Scope(f32),
}

impl ScreenPass {
    fn new(kind: ScreenPassKind, fade: f32, gone: bool, list: ScreenList) -> Self {
        Self {
            kind,
            fade,
            gone,
            list,
            reentered: Vec::new(),
            left_out: false,
        }
    }

    /// The pass a box's picture draws its run with in this draw: what
    /// answers `layer`, the box's.
    fn hold(&self, layer: ScreenLayer) -> Self {
        Self::new(
            ScreenPassKind::Hold(layer),
            self.fade,
            self.gone,
            self.list.clone(),
        )
    }

    /// Whether a picture this pass drew into left something out.
    pub(crate) fn left_out(&self) -> bool {
        self.left_out
    }

    /// The scope the Screen's own paints take, or None to leave them out.
    pub(crate) fn own_paints(&self) -> Option<f32> {
        match self.kind {
            ScreenPassKind::Hold(_) => Some(1.0),
            ScreenPassKind::Outside | ScreenPassKind::Above(_) => None,
            ScreenPassKind::Fallback => Some(self.fade),
            ScreenPassKind::Whole => Some(1.0),
        }
    }

    /// Where `entry`, the next entry in draw order, draws. Every entry is
    /// read, whether it draws or not, so a re-entered box's run ends at the
    /// box even when the box doesn't draw.
    pub(crate) fn layer(&mut self, entry: &RuntimeDrawableOccurrence) -> ScreenLayer {
        if self.reentered.last().is_some_and(|(end, _)| end == entry) {
            self.reentered.pop();
        }
        self.list.layer(entry)
    }

    /// What this draw does with `entry`, at `layer`. What restores a save
    /// made before it, a clip's end or a box, draws whatever its layer,
    /// since its opening drew in this draw too. What a picture already holds
    /// leaves only its boxes' clips: in pass two, what answers `Picture`, and
    /// in a re-entered box's run, what answers as the box does. What answers
    /// `Above` is held the same way, for the list to draw after every row.
    /// The `Above` pass draws only that, at its rank: a box above it saves no
    /// clip and its end restores none, and a clipping shape's end restores
    /// the clip its start saved when what it clips drew.
    pub(crate) fn step(
        &mut self,
        layer: ScreenLayer,
        entry: &RuntimeDrawableOccurrence,
    ) -> ScreenStep {
        if let ScreenPassKind::Hold(held) = self.kind {
            if layer == held {
                return ScreenStep::Draw;
            }
            self.left_out = true;
            return ScreenStep::Skip;
        }
        if let ScreenPassKind::Above(rank) = self.kind {
            let ours = self.list.rank(entry) == Some(rank);
            // An `Above` box whose picture left out a flight it holds is
            // re-entered as in pass two: what its picture holds leaves only
            // its boxes' clips.
            let held = self
                .reentered
                .last()
                .is_some_and(|&(_, held)| held == layer);
            return if entry.is_clip_end() || (ours && (closes_bracket(entry) || !held)) {
                ScreenStep::Draw
            } else if ours && box_of(entry).is_some() {
                ScreenStep::Clip
            } else {
                ScreenStep::Skip
            };
        }
        let in_a_picture = self
            .reentered
            .last()
            .is_some_and(|&(_, held)| held == layer)
            || match (self.kind, layer) {
                (_, ScreenLayer::Above) => true,
                (ScreenPassKind::Outside, ScreenLayer::Picture) => true,
                // What rides the Screen's fade at 0 draws nothing and makes
                // no canvas (ruling U12).
                (_, ScreenLayer::Scope) => self.gone,
                _ => false,
            };
        if closes_bracket(entry) {
            ScreenStep::Draw
        } else if in_a_picture {
            if box_of(entry).is_some() {
                ScreenStep::Clip
            } else {
                ScreenStep::Skip
            }
        } else if layer == ScreenLayer::OwnStrength || self.kind == ScreenPassKind::Whole {
            ScreenStep::Draw
        } else {
            ScreenStep::Scope(self.fade)
        }
    }
}

/// The box whose own paint `entry` is: its proxy.
fn box_of(entry: &RuntimeDrawableOccurrence) -> Option<CoreHandle> {
    let owner = entry.with_proxy(DrawableProxy::owner_handle)?;
    owner
        .with(|object| object.as_layout_component().is_some() && object.as_artboard().is_none())
        .unwrap_or(false)
        .then_some(owner)
}

/// Whether `entry` restores a save an earlier entry made: a clip's end, or a
/// box, whose draw restores its proxy's clip.
fn closes_bracket(entry: &RuntimeDrawableOccurrence) -> bool {
    entry.is_clip_end()
        || entry.authored_handle().is_some_and(|handle| {
            handle
                .with(|object| {
                    object.as_layout_component().is_some() && object.as_artboard().is_none()
                })
                .unwrap_or(false)
        })
}

/// Whether `entry` is a box's own paint.
pub(crate) fn is_box_proxy(entry: &RuntimeDrawableOccurrence) -> bool {
    box_of(entry).is_some()
}

/// Whether `entry` paints ink of its own when `drawn_run` walks a box's run.
/// Bracket markers (clip starts, layer mask markers, and `closes_bracket`,
/// which `ScreenPass::step` reads for clip ends and a box's closing
/// `LayoutComponent::draw`), a box proxy that draws no own paints
/// (`LayoutComponent::proxy_paints`, shared with `draw_proxy_scoped`), and a
/// shape or foreground drawable with no shape paints draw nothing themselves.
/// `MaskStart` is skipped here without jumping to `MaskEnd`, so `drawn_run`
/// walks the masked group's inner drawables directly and bounds them. Read
/// only by `drawn_run`.
fn entry_paints(entry: &RuntimeDrawableOccurrence) -> bool {
    if entry.is_clip_start() || entry.layer_mask_marker().is_some() || closes_bracket(entry) {
        return false;
    }
    if let Some(owner) = box_of(entry) {
        return owner
            .with(|object| {
                object
                    .as_layout_component()
                    .is_some_and(LayoutComponent::proxy_paints)
            })
            .unwrap_or(false);
    }
    if is_paintless_shape(entry) {
        return false;
    }
    if let Some(handle) = entry.authored_handle()
        && handle
            .with_downcast::<ForegroundLayoutDrawable, _>(|fg| {
                fg.shape_paint_container().shape_paints().is_empty()
            })
            .unwrap_or(false)
    {
        return false;
    }
    true
}

/// A box's own paint left in a picture, in a pass that draws what is outside
/// it: nothing of its own, which the picture holds, but its clip saved with
/// its held fade on, so what draws outside under it is clipped and faded as
/// in place. The box's `draw` restores it.
pub(crate) fn save_box_clip(proxy: &RuntimeDrawableOccurrence, renderer: &mut Renderer) {
    let Some(owner) = box_of(proxy) else {
        return;
    };
    owner.with_mut(|object| {
        if let Some(layout) = object.as_layout_component_mut() {
            let held = held_box_fade(layout);
            layout.draw_proxy_scoped(renderer, None, held);
        }
    });
}

/// A flight's draw inside boxes' brackets (paint_order.rs, `Escape`):
/// restores the save each of `boxes`, innermost first, has open on
/// `renderer`, its clip or a fading box's scope alone, and answers those it
/// restored. Their held fades go with their saves, so the flight draws at its
/// own strength as it does outside.
pub(crate) fn leave_box_clips(boxes: &[CoreHandle], renderer: &mut Renderer) -> Vec<CoreHandle> {
    boxes
        .iter()
        .filter(|owner| {
            owner
                .with_mut(|object| {
                    object
                        .as_layout_component_mut()
                        .is_some_and(|layout| layout.restore_saved_clip(renderer))
                })
                .unwrap_or(false)
        })
        .cloned()
        .collect()
}

/// Opens again the clips `leave_box_clips` restored, outermost first, each
/// with its box's held fade on, as its proxy opened it. Each box's `draw`
/// restores its own later.
pub(crate) fn enter_box_clips(left: &[CoreHandle], renderer: &mut Renderer) {
    for owner in left.iter().rev() {
        owner.with_mut(|object| {
            if let Some(layout) = object.as_layout_component_mut() {
                let held = held_box_fade(layout);
                layout.draw_proxy_scoped(renderer, None, held);
            }
        });
    }
}

/// A box's own paint in a Screen's pass two, one entry under a scope at the
/// Screen's fade `fade`. A box that takes its picture draws its run into it,
/// and the composite takes the scope; answers the box, which ends the run,
/// or, when the picture left out a marked descendant, re-enters the box
/// (`past_box`). One that doesn't wraps its own paints in the scope and saves
/// its clip, and each of its children is an entry of its own.
pub(crate) fn draw_box_in_scope(
    root: &CoreHandle,
    renderer: &mut Renderer,
    proxy: &RuntimeDrawableOccurrence,
    fade: f32,
    plain: bool,
    pass: Option<&mut ScreenPass>,
) -> Option<RuntimeDrawableOccurrence> {
    renderer.save();
    renderer.modulate_opacity(fade);
    let drawn = draw_box(root, renderer, proxy, plain, pass.as_deref());
    renderer.restore();
    if let BoxDrawn::Entries = drawn {
        if let Some(owner) = box_of(proxy) {
            owner.with_mut(|object| {
                if let Some(layout) = object.as_layout_component_mut() {
                    let held = held_box_fade(layout);
                    layout.draw_proxy_scoped(renderer, Some(fade), held);
                }
            });
        }
        return None;
    }
    past_box(drawn, pass, proxy, renderer)
}

/// Draws a Screen at its fade `held` (rule 7). What answers `Picture` goes
/// into one picture, composited at `held`. Then the renderer draws the rest:
/// what answers `Scope` under a scope at `held`, and what answers
/// `OwnStrength`, its flights and what is marked to, at its own strength. At
/// an effective fade of 0 the draw is that second pass alone, straight onto
/// the renderer, and what rides the fade is left out, so no canvas is made
/// for the Screen. With no picture every entry but what draws at its own
/// strength takes the scope, the Screen's own paints too, so its paints fade
/// one by one as today. Below 1 a plain draw passes the Screen's bitmap
/// cache, whose raster would keep one frame's split across frames, so a
/// cached Screen fades as an uncached one does. At 1 the cache serves it,
/// unless a step is running and the Screen holds a mark of 3: then it draws
/// once, as a plain draw would, less what answers `Above`, past its cache
/// for that step. In every case a plain draw leaves what answers `Above` to
/// its list, which draws it after every row (`take_lifted`).
fn draw_screen(
    row: &CoreHandle,
    renderer: &mut Renderer,
    held: f32,
    plain: bool,
    draw: impl FnOnce(&mut Renderer),
) {
    set_lifted(row, None);
    let effective = effective_fade(held, renderer);
    if effective >= 1.0 {
        release(row);
        let lifts = (plain && step_runs(row))
            .then(|| ScreenList::of(row, true))
            .flatten()
            .filter(|list| !list.above().is_empty())
            .map(ScreenList::whole);
        let Some(list) = lifts else {
            return draw(renderer);
        };
        #[cfg(any(test, feature = "testing"))]
        let _seen = SplitSeen::check(row, &list);
        set_screen_pass(
            row,
            Some(ScreenPass::new(
                ScreenPassKind::Whole,
                1.0,
                false,
                list.clone(),
            )),
        );
        Artboard::draw_content_with_visitor_handle(row, renderer, None);
        set_screen_pass(row, None);
        set_lifted(row, Some(list));
        return;
    }
    let Some(list) = ScreenList::of(row, plain) else {
        return draw(renderer);
    };
    #[cfg(any(test, feature = "testing"))]
    let _seen = SplitSeen::check(row, &list);
    let pictured = plain
        && effective > 0.0
        && !is_lone_picture(row)
        && draw_screen_picture(row, renderer, held, list.clone());
    if !pictured {
        release(row);
    }
    if !list.above().is_empty() {
        set_lifted(row, Some(list.clone()));
    }
    if pictured && !list.outside() {
        return;
    }
    let kind = if pictured || effective <= 0.0 {
        ScreenPassKind::Outside
    } else {
        ScreenPassKind::Fallback
    };
    set_screen_pass(
        row,
        Some(ScreenPass::new(kind, held, effective <= 0.0, list)),
    );
    if plain {
        // `draw`, a plain draw's, less the bitmap cache, whose raster would
        // hold this pass (`Artboard::draw_internal_with_visitor_handle`).
        Artboard::draw_content_with_visitor_handle(row, renderer, None);
    } else {
        draw(renderer);
    }
    // The content draw takes the pass. This keeps one it missed from the next
    // draw.
    set_screen_pass(row, None);
}

/// Whether the page `row` is a Screen of has a live-move step running: begun
/// and not yet landed or cancelled (`Plan::step_running`), read from the
/// page's scene, which its occurrence decided once. Nothing is kept for the
/// draw, so outside a step a Screen at 1 reads nothing more.
fn step_runs(row: &CoreHandle) -> bool {
    crate::hosted_scene::scene_for(row).is_some_and(|scene| {
        scene
            .plan
            .try_borrow()
            .is_ok_and(|plan| plan.step_running())
    })
}

/// What a Screen's draw left for its list to draw after every row: the
/// list it read, or None. Its draw sets it and its list's loop takes it in
/// the same draw, so a later frame never reads it.
fn set_lifted(row: &CoreHandle, list: Option<ScreenList>) {
    row.with_downcast::<Artboard, _>(|artboard| artboard.lifted.set(list));
}

/// A row's draw that left what answers `Above` to its list, taken from the
/// row once its draw is done (`draw_lifted`).
pub(crate) struct Lifted {
    row: CoreHandle,
    list: ScreenList,
}

/// Takes what `row`'s draw just left for its list to draw above every row.
pub(crate) fn take_lifted(row: &CoreHandle) -> Option<Lifted> {
    let list = row
        .with_downcast::<Artboard, _>(|artboard| artboard.lifted.take())
        .flatten()?;
    Some(Lifted {
        row: row.clone(),
        list,
    })
}

/// Draws what each row of a list left out above every row, after them all:
/// at its own strength, under its row's transform `transform`, lowest rank
/// first, and within a rank in row order, `rows`' order, so a higher rank
/// and then a later row draws on top. One pass draws one row's entries of
/// one rank, in its paint order (design 6.9).
pub(crate) fn draw_lifted(rows: &[([f32; 6], Lifted)], renderer: &mut Renderer) {
    let mut passes: Vec<(f32, usize)> = rows
        .iter()
        .enumerate()
        .flat_map(|(index, (_, lifted))| lifted.list.above().iter().map(move |&rank| (rank, index)))
        .collect();
    passes.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (rank, index) in passes {
        let (transform, lifted) = &rows[index];
        renderer.save();
        renderer.transform(nuxie_render_api::Mat2D(*transform));
        set_screen_pass(
            &lifted.row,
            Some(ScreenPass::new(
                ScreenPassKind::Above(rank),
                1.0,
                false,
                lifted.list.clone(),
            )),
        );
        Artboard::draw_content_with_visitor_handle(&lifted.row, renderer, None);
        set_screen_pass(&lifted.row, None);
        renderer.restore();
    }
}

/// A test build's check that a Screen's split reports its changes (design,
/// "The split keeps Rive's two rules"): where each entry of its list draws,
/// from the last draw that read it, against the content revision a kept
/// result keys on. An input that moves the split and moves no revision fails
/// the draw, in place of a stale result nobody looks at.
#[cfg(any(test, feature = "testing"))]
struct SplitSeen<'a> {
    row: &'a CoreHandle,
    fingerprint: u64,
}

#[cfg(any(test, feature = "testing"))]
impl<'a> SplitSeen<'a> {
    fn check(row: &'a CoreHandle, list: &ScreenList) -> Self {
        let fingerprint = list.fingerprint(row);
        let seen = row
            .with_downcast::<Artboard, _>(|artboard| artboard.split_seen.get())
            .flatten();
        if let Some((seen_fingerprint, seen_revision)) = seen {
            assert!(
                seen_fingerprint == fingerprint || seen_revision != content_revision(row),
                "a Screen's split changed with no report: its entries draw elsewhere than on \
                 its last draw, at content revision {seen_revision}, which hasn't moved"
            );
        }
        Self { row, fingerprint }
    }
}

/// The revision is read after the draw, so a change the draw itself reports
/// doesn't disarm the next comparison.
#[cfg(any(test, feature = "testing"))]
impl Drop for SplitSeen<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let revision = content_revision(self.row);
        self.row.with_downcast::<Artboard, _>(|artboard| {
            artboard.split_seen.set(Some((self.fingerprint, revision)));
        });
    }
}

#[cfg(any(test, feature = "testing"))]
fn content_revision(row: &CoreHandle) -> u64 {
    row.artboard_dirty_handle()
        .map_or(0, |dirty| dirty.content_revision())
}

/// Draws what answers `Picture` on a Screen into its picture, composited at
/// `held`. False, having drawn nothing, when it can't take one.
fn draw_screen_picture(
    row: &CoreHandle,
    renderer: &mut Renderer,
    held: f32,
    list: ScreenList,
) -> bool {
    let Some(host) = canvas_host(row) else {
        return false;
    };
    let Some((place, area)) = screen_box(row) else {
        return false;
    };
    // Out of the artboard for the draw: the renderer can reenter its owner.
    let Some(mut picture) = row
        .with_downcast_mut::<Artboard, _>(|artboard| std::mem::take(&mut artboard.group_picture))
    else {
        return false;
    };
    let drew = picture
        .draw(&host, renderer, (place, area, 0.0), held, |canvas| {
            set_screen_pass(
                row,
                Some(ScreenPass::new(
                    ScreenPassKind::Hold(ScreenLayer::Picture),
                    held,
                    false,
                    list,
                )),
            );
            Artboard::draw_content_with_visitor_handle(row, canvas, None);
            set_screen_pass(row, None);
        })
        .is_some();
    row.with_downcast_mut::<Artboard, _>(|artboard| artboard.group_picture = picture);
    drew
}

fn set_screen_pass(row: &CoreHandle, pass: Option<ScreenPass>) {
    row.with_downcast::<Artboard, _>(|artboard| artboard.screen_pass.set(pass));
}

/// A Screen's box: the page's frame, which clips at the surface, mapped into
/// the Screen's space by the transform its list just drew it under. It takes
/// no guard pixels, so a Screen at the renderer's limit keeps its picture.
fn screen_box(row: &CoreHandle) -> Option<(Mat2D, Aabb)> {
    let (list, page, instance) = row
        .with_downcast::<Artboard, _>(|artboard| (artboard.host(), artboard.parent_artboard()))
        .map(|(list, page)| (list, page, row.runtime_artboard_instance()))?;
    let (list, page, instance) = (list?, page?, instance?);
    let area = page.with_downcast::<Artboard, _>(frame_clip).flatten()?;
    let drawn = list
        .with_downcast::<ArtboardComponentList, _>(|list| {
            list.draw_transform_for_index(list.index_of_artboard_instance(&instance))
        })
        .flatten()?;
    let mut place = Mat2D::default();
    drawn.invert(&mut place).then_some((place, area))
}

/// A hosted artboard's enabled bitmap cache is one picture already: it
/// composites under the fallback scope.
fn has_enabled_cache(artboard: &CoreHandle) -> bool {
    artboard
        .with_downcast::<Artboard, _>(Artboard::bitmap_cache)
        .flatten()
        .and_then(|cache| cache.with_downcast::<BitmapCache, _>(BitmapCache::cache_enabled))
        .unwrap_or(false)
}

/// Own paints plus one image, with nothing else, keep their per-paint fade:
/// that's Hero's image copy. Read at the draw, where the sorted list is
/// current.
fn is_lone_picture(artboard: &CoreHandle) -> bool {
    artboard
        .with_downcast::<Artboard, _>(DrawList::of)
        .is_some_and(|list| list.content.is_lone_picture())
}

/// What the lone-picture checks read of a draw list or a box's run: what draws,
/// which a Shape with no paints doesn't, whatever `Shape::will_draw` says. A
/// file's picture draws one, its opacity and visibility root, before its image.
#[derive(Default)]
struct LoneContent {
    drawn: usize,
    image: bool,
}

impl LoneContent {
    fn add(&mut self, drawable: &RuntimeDrawableOccurrence) {
        if !is_paintless_shape(drawable) {
            self.drawn += 1;
            self.image = is_image(drawable);
        }
    }

    fn is_lone_picture(&self) -> bool {
        self.drawn == 1 && self.image
    }
}

/// Draws a lift's entries into its picture, composited at `held`, when the
/// copy has a box: where a unit's one root box stood, the copy stands, so the
/// rule is a unit's (`box_term`, `one_root_box`, `one_hosted_component`), read
/// on the copy's own entries in its Screen's space, under a zoom's clip
/// `clip`. False, having drawn nothing, when it can't take one.
pub(crate) fn draw_lift_picture(
    lift: &Lift,
    entries: &[RuntimeDrawableOccurrence],
    clip: Option<Aabb>,
    renderer: &mut Renderer,
    held: f32,
    content: &dyn Fn(&mut Renderer),
) -> bool {
    let (row, element) = {
        let state = lift.0.borrow();
        (state.row.clone(), state.element.clone())
    };
    let Some(host) = canvas_host(&row) else {
        return false;
    };
    let Term::Area(area) = lift_term(&row, &element, entries, clip) else {
        return false;
    };
    // Out of the lift for the draw: the renderer can reenter it.
    let mut picture = std::mem::take(&mut lift.0.borrow_mut().picture);
    let drew = picture
        .draw(
            &host,
            renderer,
            (Mat2D::identity(), area, GUARD_PIXELS),
            held,
            content,
        )
        .is_some();
    lift.0.borrow_mut().picture = picture;
    drew
}

/// What a lifted copy's entries reach, in its Screen's space: as a unit's
/// root box reaches, its own paints and, when it clips both axes, its clip,
/// else what it holds; and as a unit's lone component host, what the
/// component reaches. Bounded by a zoom's clip.
fn lift_term(
    row: &CoreHandle,
    element: &CoreHandle,
    entries: &[RuntimeDrawableOccurrence],
    clip: Option<Aabb>,
) -> Term {
    let has_rules = row
        .with_downcast::<Artboard, _>(Artboard::has_draw_rules)
        .unwrap_or(true);
    let mut list = DrawList {
        first: None,
        last: None,
        count: 0,
        content: LoneContent::default(),
    };
    for drawable in entries {
        if drawable.is_clip_start() || drawable.is_clip_end() {
            continue;
        }
        list.count += 1;
        list.content.add(drawable);
        list.first.get_or_insert_with(|| drawable.clone());
        list.last = Some(drawable.clone());
    }
    let content = if element
        .with(|object| object.as_nested_artboard().is_some())
        .unwrap_or(false)
    {
        (list.count == 1)
            .then(|| one_hosted_component(&list))
            .flatten()
            .unwrap_or(Term::Unknown)
    } else {
        one_root_box(&list, has_rules).unwrap_or(Term::Unknown)
    };
    match (clip, content) {
        (Some(clip), Term::Area(area)) => Term::of(overlap(area, clip)),
        (Some(clip), Term::Unknown) => Term::of(clip),
        (_, term) => term,
    }
}

/// A Shape with a paint counts as a draw whatever the paint's strength.
fn is_paintless_shape(drawable: &RuntimeDrawableOccurrence) -> bool {
    drawable.authored_handle().is_some_and(|handle| {
        handle
            .with_downcast::<Shape, _>(|shape| shape.paint_container.shape_paints().is_empty())
            .unwrap_or(false)
    })
}

/// An image, which a video isn't: a video draws as an image but plays live.
fn is_image(drawable: &RuntimeDrawableOccurrence) -> bool {
    drawable.authored_handle().is_some_and(|image| {
        image.is_type_of(ImageBase::TYPE_KEY) && !image.is_type_of(Video::TYPE_KEY)
    })
}

/// An artboard's draw list with clip operations set aside.
struct DrawList {
    first: Option<RuntimeDrawableOccurrence>,
    last: Option<RuntimeDrawableOccurrence>,
    count: usize,
    content: LoneContent,
}

impl DrawList {
    fn of(artboard: &Artboard) -> Self {
        let mut list = Self {
            first: None,
            last: None,
            count: 0,
            content: LoneContent::default(),
        };
        let mut current = artboard.first_drawable();
        while let Some(drawable) = current {
            current = drawable.with(Drawable::prev_drawable).flatten();
            if drawable.is_clip_start() || drawable.is_clip_end() {
                continue;
            }
            list.count += 1;
            list.content.add(&drawable);
            list.first.get_or_insert_with(|| drawable.clone());
            list.last = Some(drawable);
        }
        list
    }
}

/// Part of a picture's box: nothing drawn, an area, or unknown, which only a
/// frame clip can answer for.
#[derive(Clone, Copy)]
enum Term {
    Empty,
    Area(Aabb),
    Unknown,
}

impl Term {
    fn of(area: Aabb) -> Self {
        if area.is_empty_or_nan() {
            Self::Empty
        } else {
            Self::Area(area)
        }
    }

    /// A painted bound counts only when exact: a picture cuts off anything
    /// its box misses.
    fn painted(fidelity: BoundsFidelity, area: Aabb) -> Self {
        match fidelity {
            BoundsFidelity::Exact => Self::of(area),
            BoundsFidelity::Approximate => Self::Unknown,
            BoundsFidelity::None => Self::Empty,
        }
    }

    fn joined(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Empty, term) | (term, Self::Empty) => term,
            (Self::Area(mut area), Self::Area(other)) => {
                area.expand(other);
                Self::Area(area)
            }
        }
    }
}

/// What an artboard's draw can reach, in the space its content draws in: its
/// frame clip around its own paints and its content. The
/// box holds every pixel the vectors would draw, so it comes only from clips
/// the draw installs and from own paints with an exact bound, and never from
/// bounding what the content paints.
fn box_term(artboard: &CoreHandle) -> Term {
    let read = artboard.with_downcast::<Artboard, _>(|artboard| {
        (
            frame_clip(artboard),
            own_paints(artboard),
            record_clip(artboard),
            DrawList::of(artboard),
            artboard.has_draw_rules(),
        )
    });
    let Some((clip, own, record, list, has_rules)) = read else {
        return Term::Unknown;
    };
    let content = record.unwrap_or_else(|| listed_content(&list, has_rules));
    match (clip, own.joined(content)) {
        (Some(clip), Term::Area(area)) => Term::of(overlap(area, clip)),
        (Some(clip), Term::Unknown) => Term::of(clip),
        (Some(_), Term::Empty) => Term::Empty,
        (None, term) => term,
    }
}

/// Where two areas overlap, empty when they don't.
fn overlap(a: Aabb, b: Aabb) -> Aabb {
    Aabb::new(
        a.left().max(b.left()),
        a.top().max(b.top()),
        a.right().min(b.right()),
        a.bottom().min(b.bottom()),
    )
}

/// The path the draw clips its frame to, in the space of the artboard's paths.
fn frame_clip(artboard: &Artboard) -> Option<Aabb> {
    if !artboard.clip() {
        return None;
    }
    let paths = artboard.base.base.render_paths_handle()?;
    let paths = paths.borrow();
    let clip = paths.frame_clip.as_ref().unwrap_or(&paths.local);
    Some(clip.raw_path().bounds())
}

/// The artboard's own paints, which sit outside its overflow clip. A Rive-made
/// artboard has no fixed set of them.
fn own_paints(artboard: &Artboard) -> Term {
    let layout = &artboard.base.base;
    let Some(geometry) = layout.css_paint_geometry() else {
        return Term::Unknown;
    };
    let origin = artboard.content_origin();
    let mut painted = Aabb::default();
    let fidelity = layout.css_painted_bounds(
        geometry.bounds.offset(-origin.x, -origin.y),
        &Mat2D::default(),
        &mut painted,
    );
    Term::painted(fidelity, painted)
}

/// The record's overflow clip, drawn before every drawable. A clip on one axis
/// is a band with no end on the other, so it counts as no clip.
fn record_clip(artboard: &Artboard) -> Option<Term> {
    let layout = &artboard.base.base;
    if !layout.is_css_mode() || layout.clipped_axes() != (true, true) {
        return None;
    }
    Some(layout.render_paths_handle().map_or(Term::Unknown, |paths| {
        Term::of(paths.borrow().clip.raw_path().bounds())
    }))
}

/// What a draw list reaches with no record clip above it.
fn listed_content(list: &DrawList, has_rules: bool) -> Term {
    let content = match list.count {
        0 => return Term::Empty,
        1 => one_hosted_component(list),
        _ => one_root_box(list, has_rules),
    };
    content.unwrap_or(Term::Unknown)
}

/// One component host: what its component reaches, placed as the host draws
/// it. A mesh host draws through its mesh, which no clip bounds.
fn one_hosted_component(list: &DrawList) -> Option<Term> {
    let host = list.first.as_ref()?.authored_handle()?;
    hosted_bound(&host)
}

/// What a hosted artboard entry (`NestedArtboard` or `NestedArtboardLayout`)
/// reaches in its parent artboard's space: its bounded area (`box_term`, or
/// its frame clip if its render paths have not been built yet) mapped by both
/// the host's world transform and the hosted artboard's `content_transform`.
/// Upstream `NestedArtboard::paintedWorldBounds` (`src/nested_artboard.cpp:1227-1253`)
/// omits `selfTransform`, so CSS picture bounds compute it here without
/// changing what Rive-made files read. None when `host` is not a nested
/// artboard host.
fn hosted_bound(host: &CoreHandle) -> Option<Term> {
    let info = host
        .with(|object| {
            let nested = object.as_nested_artboard()?;
            if nested.hosted_mesh().is_some() {
                return Some(None);
            }
            let Some(hosted) = nested.artboard_instance_default() else {
                return Some(Some((None, nested.world_transform())));
            };
            Some(Some((Some(hosted.core_handle()), nested.world_transform())))
        })
        .flatten()?;
    let Some((hosted, world)) = info else {
        return Some(Term::Unknown);
    };
    let Some(hosted) = hosted else {
        return Some(Term::Empty);
    };
    let area = match box_term(&hosted) {
        Term::Area(area) => Term::Area(area),
        Term::Empty => Term::Empty,
        Term::Unknown => hosted
            .with_downcast::<Artboard, _>(|artboard| {
                artboard.clip().then(|| {
                    let origin = artboard.content_origin();
                    Term::of(Aabb::from_ltwh(
                        -origin.x,
                        -origin.y,
                        artboard.layout_width(),
                        artboard.layout_height(),
                    ))
                })
            })
            .flatten()
            .unwrap_or(Term::Unknown),
    };
    Some(match area {
        Term::Area(area) => {
            let Some(content) = hosted.with_downcast::<Artboard, _>(Artboard::content_transform)
            else {
                return Some(Term::Unknown);
            };
            Term::of((world * content).map_bounding_box(area))
        }
        term => term,
    })
}

/// One root CSS box: the list begins with its proxy, which paints it and opens
/// its clip, and ends with the box, which closes it. It clips both axes, or
/// nothing sits between the two. Draw rules can move a box past its proxy, and
/// a hidden box installs no clip. A box at `visibility: hidden` keeps its clip
/// and paints nothing of its own (`LayoutComponent::keeps_scope_hidden`).
fn one_root_box(list: &DrawList, has_rules: bool) -> Option<Term> {
    if has_rules {
        return None;
    }
    let root = list.last.as_ref()?.authored_handle()?;
    let proxy_owner = list
        .first
        .as_ref()?
        .with_proxy(|proxy| proxy.owner_handle())?;
    if proxy_owner != root {
        return None;
    }
    let holds_nothing = list.count == 2;
    // Whether anything between the proxy and the box draws, read before the
    // box is borrowed, since the walk reads it too.
    let draws_nothing = holds_nothing
        || list
            .first
            .as_ref()
            .and_then(|proxy| box_run(proxy, &root))
            .is_some_and(|run| run.empty);
    root.with_mut(|object| {
        let layout = object.as_layout_component_mut()?;
        if !layout.is_css_mode() || layout.is_hidden_except_in_place() {
            return None;
        }
        let paints_hidden = layout.keeps_scope_hidden();
        // A box at `visibility: hidden` whose content draws nothing draws
        // nothing at all.
        if paints_hidden && draws_nothing {
            return Some(Term::Empty);
        }
        if holds_nothing {
            return Some(box_paints(layout));
        }
        (layout.clipped_axes() == (true, true)).then(|| clipped_box(layout))
    })
    .flatten()
}

/// A box's own paints, in its artboard's space.
fn box_paints(layout: &mut LayoutComponent) -> Term {
    let mut painted = Aabb::default();
    let fidelity = layout.painted_world_bounds(&mut painted);
    Term::painted(fidelity, painted)
}

/// What a CSS box that clips both axes can reach, in its artboard's space:
/// its overflow clip, and its own paints, which sit outside that clip. A box
/// at `visibility: hidden` draws none of its own paints, so only its clip
/// (docs/CSS_LAYOUT.md, 4.7). Both a lift picture's bounds and the box's own
/// picture read this, so the two can't disagree.
fn clipped_box(layout: &mut LayoutComponent) -> Term {
    if layout.keeps_scope_hidden() {
        return box_clip(layout);
    }
    box_paints(layout).joined(box_clip(layout))
}

/// A CSS box's overflow clip, in its artboard's space.
fn box_clip(layout: &LayoutComponent) -> Term {
    let Some(paths) = layout.render_paths_handle() else {
        return Term::Unknown;
    };
    let clip = paths.borrow().clip.raw_path().bounds();
    Term::of(clip)
}

/// What a box that doesn't clip both axes draws, in its artboard's space: the
/// painted bound of each entry of its run that draws, from `proxy`, its own
/// paints, up to `end`, the box, which paints nothing. The walk is upstream's
/// `rangeDrawBounds` (artboard.cpp:3183), which a layer mask reads for its
/// run, with its skips: what won't draw, what an empty clip hides, and clip
/// and mask markers. It does not jump from `MaskStart` to `MaskEnd`, so a
/// masked group contributes the bounds of its inner drawables (exact, or
/// `Unknown` when any inner drawable has non-exact bounds; never nothing). It
/// also leaves out what our layer draws elsewhere or not at all: an entry of
/// `root`'s copy flying in place, which its lift draws (css_layout/lift.rs),
/// and a box proxy that draws no own paints (`LayoutComponent::proxy_paints`).
/// Only an exact bound counts, since a picture cuts off anything its box
/// misses: `entry_term` decides per bound source whether an empty `Exact`
/// bound means the entry paints nothing (`Text::ink_world_bounds`,
/// `Image::painted_world_bounds`, `hosted_bound`) or means the bound is
/// unknown (geometry-based `painted_world_bounds` implementations that return
/// empty `Exact` before adding paint outsets when geometry collapses to zero
/// width or height). When any painting entry answers `Unknown`, the box takes
/// the clip in force instead (`box_picture`).
fn drawn_run(
    root: &CoreHandle,
    proxy: &RuntimeDrawableOccurrence,
    end: &RuntimeDrawableOccurrence,
) -> Term {
    let skip = root
        .with_downcast::<Artboard, _>(|artboard| {
            (artboard.drawing_lift == 0).then(|| Rc::clone(&artboard.lifts.borrow().skip))
        })
        .flatten();
    let mut term = Term::Empty;
    let mut empty_clips = 0;
    let mut current = Some(proxy.clone());
    while let Some(entry) = current {
        if entry == *end {
            break;
        }
        current = entry.with(Drawable::prev_drawable).flatten();
        if skip.as_ref().is_some_and(|skip| skip.contains(&entry))
            || !matches!(
                entry.draw_range_step(&mut empty_clips, true),
                DrawRangePrelude::Draw
            )
            || !entry_paints(&entry)
        {
            continue;
        }
        match entry_term(&entry) {
            Term::Unknown => return Term::Unknown,
            other => term = term.joined(other),
        }
    }
    term
}

/// The bound term contributed by one painting entry in `drawn_run`, decided per
/// bound source:
/// - `ArtboardComponentList`: `Unknown` (`is_list`; its painted bound omits its
///   rows).
/// - `NestedArtboard` / `NestedArtboardLeaf` / `NestedArtboardLayout`:
///   `hosted_bound` returns `Empty`, `Area`, or `Unknown` directly.
/// - `Text`: `Text::ink_world_bounds` already includes all paint outsets, so an
///   empty `Exact` means the text draws nothing (`Term::Empty`).
/// - `Image` (non-`Video`): `Image::painted_world_bounds` passes `paints = None`
///   to `Drawable::painted_bounds_from_local`, so an empty `Exact` happens only
///   under a zero-scale transform where the image draws zero pixels
///   (`Term::Empty`); meshes and empty `local_bounds()` answer `None` ->
///   `Term::Unknown`.
/// - All other entries (`Shape`, `LayoutComponent` proxy,
///   `ForegroundLayoutDrawable`, `TextInput`, `TextInput*` helpers, `Video`,
///   `Scripted*`, `LiftEntry`, `Artboard`): `painted_world_bounds` either
///   returns empty `Exact` before adding paint outsets when geometry collapses
///   to zero width or height, or answers `Approximate`/`None`. Only a non-empty
///   `Exact` box counts; empty `Exact`, `Approximate`, and `None` are
///   `Term::Unknown`.
fn entry_term(entry: &RuntimeDrawableOccurrence) -> Term {
    if is_list(entry) {
        return Term::Unknown;
    }
    if let Some(handle) = entry.authored_handle() {
        if let Some(hosted) = hosted_bound(&handle) {
            return hosted;
        }
        let mut painted = Aabb::default();
        if let Some(fidelity) =
            handle.with_downcast_mut::<crate::source::text::text::Text, _>(|text| {
                text.ink_world_bounds(&mut painted)
            })
        {
            return match fidelity {
                BoundsFidelity::Exact => Term::of(painted),
                BoundsFidelity::Approximate | BoundsFidelity::None => Term::Unknown,
            };
        }
        if let Some(fidelity) =
            handle.with_downcast_mut::<crate::source::shapes::image::Image, _>(|image| {
                image.painted_world_bounds(&mut painted)
            })
        {
            return match fidelity {
                BoundsFidelity::Exact => Term::of(painted),
                BoundsFidelity::Approximate | BoundsFidelity::None => Term::Unknown,
            };
        }
    }
    let mut painted = Aabb::default();
    match entry.painted_world_bounds(&mut painted) {
        BoundsFidelity::Exact if !painted.is_empty_or_nan() => Term::Area(painted),
        BoundsFidelity::Exact | BoundsFidelity::Approximate | BoundsFidelity::None => Term::Unknown,
    }
}

/// Whether `entry` is a list. A list's entry draws its rows, but its painted
/// bound is its own box's, as upstream's (a list keeps
/// `LayoutComponent::paintedWorldBounds`, layout_component.cpp:2302): none
/// while its box is empty, and otherwise exact for a box that misses a row
/// drawn past it.
fn is_list(entry: &RuntimeDrawableOccurrence) -> bool {
    match entry {
        RuntimeDrawableOccurrence::Authored(handle) => handle
            .with_downcast::<ArtboardComponentList, _>(|_| ())
            .is_some(),
        RuntimeDrawableOccurrence::RuntimeProxy(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shrink_needs_every_smaller_draw_in_a_row() {
        let mut smaller = 0;
        for _ in 1..K_SHRINK_DRAWS {
            let size = next_canvas_size((100, 100), (512, 192), &mut smaller, 8192);
            assert_eq!(size, (512, 192));
        }
        // A draw that fits the canvas exactly starts the count again.
        assert_eq!(
            next_canvas_size((500, 190), (512, 192), &mut smaller, 8192),
            (512, 192)
        );
        assert_eq!(smaller, 0);
    }

    #[test]
    fn growth_stops_at_the_limit_and_never_shrinks_an_axis() {
        let mut smaller = 0;
        assert_eq!(
            next_canvas_size((2100, 100), (2048, 512), &mut smaller, 2660),
            (2660, 512)
        );
    }

    /// A Screen at 0.5 holds its fade out of its boxes' render opacity. A
    /// box "A" in its picture shows at the Screen's 0.5; a box "B" marked
    /// 2 draws outside the picture at its own strength, 1. A box "C" at 0.5
    /// that clips both axes holds its own fade: "E" under it shows at
    /// 0.5 * 0.5, and "D" under it, marked 3, draws in the `Above` pass,
    /// which leaves C out, at 1. Nothing else on the page fades.
    #[test]
    fn a_screen_s_fade_is_held_out_of_all_but_what_draws_at_its_own_strength() {
        use crate::group_opacity_fixture::{
            Block, Item, MARKS, Overflow, Page, Unit, bind_page, box_record, screen_row,
            set_row_opacity,
        };
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let block = |name, at, mark| Block {
            name: Some(name),
            at,
            size: (60.0, 60.0),
            color: Some(0xffc8_c8c8),
            mark,
            ..Block::default()
        };
        let clipping = Block {
            size: (120.0, 60.0),
            opacity: Some(0.5),
            overflow: Overflow::Hidden,
            items: vec![
                Item::Block(block("D", (0.0, 0.0), Some(3.0))),
                Item::Block(block("E", (60.0, 0.0), None)),
            ],
            ..block("C", (40.0, 200.0), None)
        };
        let file = File::import(
            &Page::one(
                (300.0, 300.0),
                Unit {
                    items: vec![
                        Item::Block(block("A", (40.0, 40.0), None)),
                        Item::Block(block("B", (40.0, 120.0), Some(2.0))),
                        Item::Block(clipping),
                    ],
                    ..Unit::css(300.0, 300.0)
                },
            )
            .bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let page = file.with_file(File::artboard_default).unwrap();
        bind_page(&file, &page);
        let screen = screen_row(&page, "Screen");
        set_row_opacity(&screen, 0.5);
        screen
            .animation_named(MARKS)
            .expect("the Screen's marks")
            .apply(1.0);
        page.advance_default(1.0 / 60.0);
        let held = |name| {
            let element = box_record(&screen, name)
                .with(|record| record.component_parent_handle())
                .flatten()
                .expect("the box");
            held_out_of(&element)
        };
        assert_eq!(held("A"), 0.5, "in the Screen's picture");
        assert_eq!(held("B"), 1.0, "outside it, at its own strength");
        assert_eq!(held("E"), 0.25, "under C, in the Screen's picture");
        assert_eq!(held("D"), 1.0, "lifted above every row, past C");
    }

    /// UNIV-7958: a CSS box that doesn't clip holds its own fade out of what
    /// its children render at, as a box that clips does, so its draw applies
    /// it once, to its picture. A box "inner" under a box "outer" at 0.5,
    /// neither clipping, renders at 1 and shows at 0.5. Main hands the outer
    /// box's fade down to each paint, so "inner" renders at 0.5 and nothing
    /// is held.
    #[test]
    fn a_box_that_does_not_clip_holds_its_fade() {
        use crate::group_opacity_fixture::{Block, Item, Scene, Unit, box_record};
        use crate::source::transform_component::TransformComponent;
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let scene = Scene {
            root: Unit {
                items: vec![Item::Block(Block {
                    name: Some("outer"),
                    at: (40.0, 40.0),
                    size: (160.0, 160.0),
                    opacity: Some(0.5),
                    items: vec![Item::Block(Block {
                        name: Some("inner"),
                        size: (60.0, 60.0),
                        color: Some(0xffc8_c8c8),
                        ..Block::default()
                    })],
                    ..Block::default()
                })],
                ..Unit::css(300.0, 300.0)
            },
            units: Vec::new(),
            photo: None,
        };
        let file = File::import(
            &scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let artboard = file.with_file(File::artboard_default).unwrap();
        artboard.advance_default(1.0 / 60.0);
        let inner = box_record(&artboard, "inner")
            .with(|record| record.component_parent_handle())
            .flatten()
            .expect("the box");
        let renders_at = inner
            .with(|object| {
                use crate::mechanical_port::source::generated::core_registry::CoreCapabilities;
                object
                    .as_transform_component()
                    .map(TransformComponent::render_opacity)
            })
            .flatten();
        assert_eq!(renders_at, Some(1.0), "inner renders at 1");
        assert_eq!(held_out_of(&inner), 0.5, "and shows at outer's 0.5");
    }

    /// Ruling U13's check: in a test build, a Screen's draw fails when where
    /// its entries draw changed and nothing reported the change. A Screen
    /// held at 0.5 draws three times with nothing changed, which the check
    /// passes however the draw happens to read its list. Then its box's mark
    /// is written to 2 through the record's import read, which reports
    /// nothing, as an input that forgets to announce its change would: the
    /// box now draws outside the picture at its own strength, and the
    /// Screen's change serial, which moves with its content revision, hasn't
    /// moved. The next draw panics, saying the split changed "with no
    /// report". A build without the check draws it.
    #[test]
    fn a_split_change_with_no_report_fails_the_draw() {
        use crate::group_opacity_fixture::{
            Block, Item, Page, Unit, bind_page, box_record, screen_row, set_row_opacity,
        };
        use crate::source::{
            core::binary_reader::BinaryReader, generated::core_registry::CoreRegistry,
        };
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{NullRenderer, PersistentFactory, RecordingFactory};
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &Page::one(
                (300.0, 300.0),
                Unit {
                    background: Some(0xff3c_3c3c),
                    items: vec![Item::Block(Block {
                        name: Some("A"),
                        at: (40.0, 40.0),
                        size: (160.0, 160.0),
                        color: Some(0xffc8_c8c8),
                        ..Block::default()
                    })],
                    ..Unit::css(300.0, 300.0)
                },
            )
            .bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let page = file.with_file(File::artboard_default).unwrap();
        bind_page(&file, &page);
        let screen = screen_row(&page, "Screen");
        set_row_opacity(&screen, 0.5);
        for _ in 0..3 {
            page.advance_default(1.0 / 60.0);
        }
        let draw = || page.draw(&mut NullRenderer);
        for _ in 0..3 {
            draw();
        }
        let record = box_record(&screen, "A");
        let serial = || screen.with_artboard(|artboard| artboard.change_serial());
        let before = serial();
        let bytes = 2.0f32.to_le_bytes();
        assert_eq!(
            record.with_mut(|object| object.deserialize(FADE_OUTSIDE, &mut BinaryReader::new(&bytes))),
            Some(true),
            "the record reads the mark"
        );
        assert_eq!(
            CoreRegistry::get_double_handle(&record, i32::from(FADE_OUTSIDE)),
            Some(2.0),
            "the record holds the mark"
        );
        assert_eq!(serial(), before, "the import read reports nothing");
        let drawn = catch_unwind(AssertUnwindSafe(draw));
        let Err(panic) = drawn else {
            panic!("the draw after a split change with no report passed the check");
        };
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        assert!(
            message.contains("with no report"),
            "the check fails the draw, not something else: {message:?}"
        );
    }

    /// UNIV-7958, round 1 finding 1: a visible Rive ClippingShape covering a
    /// non-clipping fading CSS box must stay outside the box's bracket in the
    /// sorted draw list even when a translated (non-CSS) LayoutComponent child
    /// has an empty clipping_shapes list on its proxy.
    #[test]
    fn a_clipping_shape_stays_outside_a_fading_non_clipping_box_bracket() {
        use crate::group_opacity_fixture::{Block, Item, Scene, Unit};
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let scene = Scene {
            root: Unit {
                items: vec![Item::Clipped {
                    at: (0.0, 0.0),
                    size: (250.0, 250.0),
                    items: vec![Item::Block(Block {
                        name: Some("fading"),
                        at: (20.0, 20.0),
                        size: (160.0, 160.0),
                        opacity: Some(0.5),
                        items: vec![Item::TranslatedBox {
                            at: (10.0, 10.0),
                            size: (80.0, 80.0),
                            clip: true,
                            items: vec![Item::Shape {
                                at: (0.0, 0.0),
                                size: (60.0, 60.0),
                                color: 0xffff_0000,
                            }],
                        }],
                        ..Block::default()
                    })],
                }],
                ..Unit::css(300.0, 300.0)
            },
            units: Vec::new(),
            photo: None,
        };
        let file = File::import(
            &scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let root = file.with_file(File::artboard_default).unwrap();
        for _ in 0..3 {
            root.advance_default(1.0 / 60.0);
        }
        let fading = root
            .with_artboard(|artboard| artboard.find_handle::<LayoutComponent>("fading"))
            .expect("fading box");
        let mut current = root.with_artboard(|artboard| artboard.first_drawable());
        let mut inside_fading = false;
        let mut saw_bracket = false;
        while let Some(entry) = current {
            let is_start = box_of(&entry).as_ref() == Some(&fading);
            let is_end = entry.authored_handle().as_ref() == Some(&fading);
            if is_start {
                inside_fading = true;
            } else if is_end {
                assert!(inside_fading, "Authored(fading) closes Proxy(fading)");
                inside_fading = false;
                saw_bracket = true;
            } else if inside_fading {
                assert!(
                    !entry.is_clip_start() && !entry.is_clip_end(),
                    "clipping shape marker spliced inside fading box's bracket"
                );
            }
            current = entry.with(Drawable::prev_drawable).flatten();
        }
        assert!(saw_bracket, "found fading box bracket in sorted draw list");
    }

    /// UNIV-7958, narrowed rule (`flight` x `LayerMask`): inside a kept raster
    /// entered during a flight, a non-clipping fading box takes no crop from
    /// above, so an unknown-bound box (hosting an unclipped CSS unit) falls
    /// back (`None`), while an exact-bound box and a box holding exact-ink
    /// Text both take their tight pictures.
    #[test]
    fn a_layer_mask_inside_a_flight_takes_no_borrowed_crop() {
        use crate::group_opacity_fixture::{Block, Host, Item, Overflow, Scene, Unit};
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let unknown_unit = Unit {
            items: vec![
                Item::Block(Block {
                    at: (0.0, 0.0),
                    size: (40.0, 40.0),
                    color: Some(0xff_22_22_cc),
                    ..Block::default()
                }),
                Item::Block(Block {
                    at: (20.0, 20.0),
                    size: (40.0, 40.0),
                    color: Some(0xff_cc_22_22),
                    ..Block::default()
                }),
            ],
            ..Unit::css(80.0, 80.0)
        };
        let scene = Scene {
            root: Unit {
                items: vec![
                    Item::Block(Block {
                        name: Some("fading_unknown"),
                        at: (20.0, 20.0),
                        size: (120.0, 120.0),
                        opacity: Some(0.5),
                        overflow: Overflow::Visible,
                        items: vec![Item::Host(Host::plain("unclipped", 0, (0.0, 0.0), 1.0))],
                        ..Block::default()
                    }),
                    Item::Block(Block {
                        name: Some("fading_text"),
                        at: (20.0, 20.0),
                        size: (120.0, 120.0),
                        opacity: Some(0.5),
                        overflow: Overflow::Visible,
                        items: vec![Item::Title {
                            at: (10.0, 10.0),
                            size: (100.0, 40.0),
                            text: "Hello",
                            color: 0xff_11_11_11,
                        }],
                        ..Block::default()
                    }),
                    Item::Block(Block {
                        name: Some("fading_exact"),
                        at: (160.0, 20.0),
                        size: (60.0, 60.0),
                        color: Some(0xff_cc_22_22),
                        opacity: Some(0.5),
                        overflow: Overflow::Visible,
                        ..Block::default()
                    }),
                ],
                ..Unit::css(300.0, 300.0)
            },
            units: vec![unknown_unit],
            photo: None,
        };
        let file = File::import(
            &scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let root = file.with_file(File::artboard_default).unwrap();
        for _ in 0..3 {
            root.advance_default(1.0 / 60.0);
        }
        let board = root.core_handle();
        let find = |name: &str| {
            root.with_artboard(|artboard| artboard.find_handle::<LayoutComponent>(name))
                .expect(name)
        };
        let proxy_of = |handle: &CoreHandle| {
            handle
                .with(|object| {
                    object
                        .as_layout_component()
                        .and_then(LayoutComponent::existing_proxy)
                        .cloned()
                        .map(RuntimeDrawableOccurrence::runtime_proxy)
                })
                .flatten()
                .expect("proxy")
        };
        let fading_unknown = find("fading_unknown");
        let proxy_unknown = proxy_of(&fading_unknown);
        let fading_text = find("fading_text");
        let proxy_text = proxy_of(&fading_text);
        let fading_exact = find("fading_exact");
        let proxy_exact = proxy_of(&fading_exact);
        let mut unknown_area = None;
        let mut text_area = None;
        let mut exact_area = None;
        crate::css_layout::lift::drawing_lift(&board, None, || {
            let _raster = Artboard::enter_raster(&board);
            unknown_area = box_picture(&board, &proxy_unknown, &fading_unknown).map(|(_, a)| a);
            text_area = box_picture(&board, &proxy_text, &fading_text).map(|(_, aabb)| aabb);
            exact_area = box_picture(&board, &proxy_exact, &fading_exact).map(|(_, aabb)| aabb);
        });
        assert_eq!(
            unknown_area, None,
            "unknown-bound box inside a mask raster in a flight must not borrow a crop"
        );
        assert!(
            text_area.is_some(),
            "exact-ink text box inside a mask raster in a flight takes its tight picture"
        );
        assert_eq!(
            exact_area,
            Some(Aabb::from_ltwh(160.0, 20.0, 60.0, 60.0)),
            "exact-bound box inside a mask raster in a flight still takes its tight picture"
        );
    }

    /// UNIV-7958, narrowed rule (`flight`): inside a flight, a non-clipping
    /// fading box takes no crop from above even when a clipping box sits
    /// inside the flying copy, so an unknown-bound box (hosting an unclipped
    /// CSS unit) takes no picture (`None`) while an exact-bound box and a box
    /// holding exact-ink Text still take their tight pictures.
    #[test]
    fn a_flight_takes_no_borrowed_crop_from_above() {
        use crate::group_opacity_fixture::{Block, Host, Item, Overflow, Scene, Unit};
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let unknown_unit = Unit {
            items: vec![
                Item::Block(Block {
                    at: (0.0, 0.0),
                    size: (40.0, 40.0),
                    color: Some(0xff_22_22_cc),
                    ..Block::default()
                }),
                Item::Block(Block {
                    at: (20.0, 20.0),
                    size: (40.0, 40.0),
                    color: Some(0xff_cc_22_22),
                    ..Block::default()
                }),
            ],
            ..Unit::css(80.0, 80.0)
        };
        let scene = Scene {
            root: Unit {
                items: vec![
                    Item::Block(Block {
                        name: Some("outer_clip"),
                        at: (0.0, 0.0),
                        size: (40.0, 40.0),
                        overflow: Overflow::Hidden,
                        items: vec![Item::Block(Block {
                            name: Some("copy_clip"),
                            at: (10.0, 10.0),
                            size: (120.0, 120.0),
                            overflow: Overflow::Hidden,
                            items: vec![
                                Item::Block(Block {
                                    name: Some("inner_unknown"),
                                    at: (0.0, 0.0),
                                    size: (120.0, 120.0),
                                    opacity: Some(0.5),
                                    overflow: Overflow::Visible,
                                    items: vec![Item::Host(Host::plain(
                                        "unclipped_a",
                                        0,
                                        (0.0, 0.0),
                                        1.0,
                                    ))],
                                    ..Block::default()
                                }),
                                Item::Block(Block {
                                    name: Some("inner_text"),
                                    at: (0.0, 0.0),
                                    size: (120.0, 120.0),
                                    opacity: Some(0.5),
                                    overflow: Overflow::Visible,
                                    items: vec![Item::Title {
                                        at: (10.0, 10.0),
                                        size: (80.0, 40.0),
                                        text: "Clipped",
                                        color: 0xff_11_11_11,
                                    }],
                                    ..Block::default()
                                }),
                                Item::Block(Block {
                                    name: Some("inner_exact"),
                                    at: (5.0, 5.0),
                                    size: (60.0, 60.0),
                                    color: Some(0xff_22_aa_44),
                                    opacity: Some(0.5),
                                    overflow: Overflow::Visible,
                                    ..Block::default()
                                }),
                            ],
                            ..Block::default()
                        })],
                        ..Block::default()
                    }),
                    Item::Block(Block {
                        name: Some("outer_skipped"),
                        at: (0.0, 0.0),
                        size: (40.0, 40.0),
                        overflow: Overflow::Hidden,
                        items: vec![Item::Block(Block {
                            name: Some("copy_open"),
                            at: (10.0, 10.0),
                            size: (120.0, 120.0),
                            overflow: Overflow::Visible,
                            items: vec![Item::Block(Block {
                                name: Some("inner_open"),
                                at: (0.0, 0.0),
                                size: (120.0, 120.0),
                                opacity: Some(0.5),
                                overflow: Overflow::Visible,
                                items: vec![Item::Host(Host::plain(
                                    "unclipped_b",
                                    0,
                                    (0.0, 0.0),
                                    1.0,
                                ))],
                                ..Block::default()
                            })],
                            ..Block::default()
                        })],
                        ..Block::default()
                    }),
                ],
                ..Unit::css(300.0, 300.0)
            },
            units: vec![unknown_unit],
            photo: None,
        };
        let file = File::import(
            &scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let root = file.with_file(File::artboard_default).unwrap();
        for _ in 0..3 {
            root.advance_default(1.0 / 60.0);
        }
        let board = root.core_handle();
        let find = |name: &str| {
            root.with_artboard(|artboard| artboard.find_handle::<LayoutComponent>(name))
                .expect(name)
        };
        let proxy_of = |handle: &CoreHandle| {
            handle
                .with(|object| {
                    object
                        .as_layout_component()
                        .and_then(LayoutComponent::existing_proxy)
                        .cloned()
                        .map(RuntimeDrawableOccurrence::runtime_proxy)
                })
                .flatten()
                .expect("proxy")
        };
        let inner_unknown = find("inner_unknown");
        let proxy_unknown = proxy_of(&inner_unknown);
        let inner_text = find("inner_text");
        let proxy_text = proxy_of(&inner_text);
        let inner_exact = find("inner_exact");
        let proxy_exact = proxy_of(&inner_exact);
        let inner_open = find("inner_open");
        let proxy_open = proxy_of(&inner_open);
        let mut clipped_unknown_area = None;
        let mut clipped_text_area = None;
        let mut clipped_exact_area = None;
        let mut open_unknown_area = None;
        crate::css_layout::lift::drawing_lift(&board, None, || {
            clipped_unknown_area =
                box_picture(&board, &proxy_unknown, &inner_unknown).map(|(_, a)| a);
            clipped_text_area = box_picture(&board, &proxy_text, &inner_text).map(|(_, a)| a);
            clipped_exact_area = box_picture(&board, &proxy_exact, &inner_exact).map(|(_, a)| a);
            open_unknown_area = box_picture(&board, &proxy_open, &inner_open).map(|(_, a)| a);
        });
        assert_eq!(
            clipped_unknown_area, None,
            "unknown-bound box inside a flight must not borrow a crop from copy_clip"
        );
        assert!(
            clipped_text_area.is_some(),
            "exact-ink text box inside a flight takes its tight uncropped picture"
        );
        assert_eq!(
            clipped_exact_area,
            Some(Aabb::from_ltwh(15.0, 15.0, 60.0, 60.0)),
            "exact-bound box inside a flight still takes its tight uncropped picture"
        );
        assert_eq!(
            open_unknown_area, None,
            "unknown-bound box inside a flight must not borrow a crop from outer_skipped"
        );
    }

    /// UNIV-8032 table row 15: a `LiftEntry` spliced into a fading box's draw
    /// run makes `box_run` return `None`, so the box takes no picture.
    #[test]
    fn drawn_run_table_row_15_lift_entry_excludes_box_picture() {
        use crate::css_layout::lift::Lift;
        use crate::group_opacity_fixture::{Block, Item, Overflow, Scene, Unit};
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let scene = Scene {
            root: Unit {
                frame_clip: false,
                overflow: Overflow::Visible,
                items: vec![Item::Block(Block {
                    name: Some("fading"),
                    at: (20.0, 20.0),
                    size: (120.0, 120.0),
                    opacity: Some(0.5),
                    items: vec![Item::Block(Block {
                        name: Some("inner"),
                        at: (10.0, 10.0),
                        size: (60.0, 60.0),
                        color: Some(0xffff_0000),
                        ..Block::default()
                    })],
                    ..Block::default()
                })],
                ..Unit::css(300.0, 300.0)
            },
            units: Vec::new(),
            photo: None,
        };
        let file = File::import(
            &scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let root = file.with_file(File::artboard_default).unwrap();
        for _ in 0..3 {
            root.advance_default(1.0 / 60.0);
        }
        let board = root.core_handle();
        let fading = root
            .with_artboard(|artboard| artboard.find_handle::<LayoutComponent>("fading"))
            .expect("fading box");
        let inner = root
            .with_artboard(|artboard| artboard.find_handle::<LayoutComponent>("inner"))
            .expect("inner box");
        let proxy = fading
            .with(|object| {
                object
                    .as_layout_component()
                    .and_then(LayoutComponent::existing_proxy)
                    .cloned()
                    .map(RuntimeDrawableOccurrence::runtime_proxy)
            })
            .flatten()
            .expect("fading proxy");

        assert!(
            box_run(&proxy, &fading).is_some(),
            "before splicing LiftEntry, box_run succeeds"
        );
        assert!(
            box_picture(&board, &proxy, &fading).is_some(),
            "before splicing LiftEntry, fading box takes a picture"
        );

        let lift = Lift::new(board.clone(), inner, fading.clone());
        let lift_entry = lift.entry();
        let next = proxy.with(Drawable::prev_drawable).flatten();
        lift_entry.with_mut(|d| {
            d.prev = next.as_ref().map(RuntimeDrawableOccurrence::downgrade);
        });
        proxy.with_mut(|d| {
            d.prev = Some(lift_entry.downgrade());
        });

        assert!(
            box_run(&proxy, &fading).is_none(),
            "with LiftEntry in the run, box_run returns None"
        );
        assert!(
            box_picture(&board, &proxy, &fading).is_none(),
            "with LiftEntry in the run, box_picture returns None"
        );
    }

    /// UNIV-8032 table rows pinned directly on `entry_term`:
    /// - Row 1: empty and whitespace-only `Text` -> `Term::Empty`
    /// - Row 2: zero-scaled loaded `Image` -> `Term::Empty`
    /// - Row 9: `TextInputText` helper drawable alone -> `Term::Unknown`
    /// - Row 11: `ScriptedDrawable` directly -> `Term::Unknown`
    /// - Row 15: `LiftEntry` directly -> `Term::Unknown`
    /// - Row 17: `Artboard` (non-empty -> `Term::Area`; zero-sized CSS and
    ///   non-CSS -> `Term::Unknown`)
    #[test]
    fn drawn_run_table_entry_term_direct_rows() {
        use crate::css_layout::lift::Lift;
        use crate::group_opacity_fixture::{Block, Item, Overflow, Scene, Unit};
        use crate::source::{
            scripted::scripted_drawable::ScriptedDrawable, shapes::image::Image, text::text::Text,
            text::text_input_text::TextInputText,
        };
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        let one_by_one_png = vec![
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 11, 73, 68, 65, 84, 120, 156, 99, 248, 15, 4,
            0, 9, 251, 3, 253, 251, 94, 107, 43, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let scene = Scene {
            root: Unit {
                frame_clip: false,
                overflow: Overflow::Visible,
                items: vec![Item::Block(Block {
                    name: Some("holder"),
                    at: (10.0, 10.0),
                    size: (120.0, 120.0),
                    items: vec![
                        Item::Title {
                            at: (0.0, 0.0),
                            size: (80.0, 30.0),
                            text: "",
                            color: 0xff00_0000,
                        },
                        Item::Title {
                            at: (0.0, 30.0),
                            size: (80.0, 30.0),
                            text: "   ",
                            color: 0xff00_0000,
                        },
                        Item::ScaledPhoto {
                            at: (0.0, 60.0),
                            scale: (1.0, 0.0),
                        },
                        Item::TextInput {
                            at: (0.0, 70.0),
                            with_text_drawable: true,
                        },
                        Item::ScriptedDrawable,
                    ],
                    ..Block::default()
                })],
                ..Unit::css(300.0, 300.0)
            },
            units: Vec::new(),
            photo: Some(one_by_one_png),
        };
        let file = File::import(
            &scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let root = file.with_file(File::artboard_default).unwrap();
        for _ in 0..3 {
            root.advance_default(1.0 / 60.0);
        }
        let handles_of = |pred: fn(&CoreHandle) -> bool| -> Vec<CoreHandle> {
            root.with_artboard(|a| {
                a.objects()
                    .iter()
                    .flatten()
                    .filter(|h| pred(h))
                    .cloned()
                    .collect()
            })
        };
        let texts = handles_of(|h| h.with_downcast::<Text, _>(|_| ()).is_some());
        assert_eq!(texts.len(), 2, "two Text entries (empty and whitespace)");
        for text in texts {
            assert!(
                matches!(
                    entry_term(&RuntimeDrawableOccurrence::Authored(text)),
                    Term::Empty
                ),
                "row 1: empty/whitespace Text must answer Term::Empty"
            );
        }
        let images = handles_of(|h| h.with_downcast::<Image, _>(|_| ()).is_some());
        assert_eq!(images.len(), 1, "one zero-scaled Image");
        assert!(
            matches!(
                entry_term(&RuntimeDrawableOccurrence::Authored(images[0].clone())),
                Term::Empty
            ),
            "row 2: zero-scaled loaded Image must answer Term::Empty"
        );
        let text_input_texts =
            handles_of(|h| h.with_downcast::<TextInputText, _>(|_| ()).is_some());
        assert_eq!(text_input_texts.len(), 1, "one TextInputText helper");
        assert!(
            matches!(
                entry_term(&RuntimeDrawableOccurrence::Authored(
                    text_input_texts[0].clone()
                )),
                Term::Unknown
            ),
            "row 9: TextInputText alone must answer Term::Unknown"
        );
        let scripted = handles_of(|h| h.with_downcast::<ScriptedDrawable, _>(|_| ()).is_some());
        assert_eq!(scripted.len(), 1, "one ScriptedDrawable");
        assert!(
            matches!(
                entry_term(&RuntimeDrawableOccurrence::Authored(scripted[0].clone())),
                Term::Unknown
            ),
            "row 11: ScriptedDrawable must answer Term::Unknown"
        );
        let board = root.core_handle();
        let holder = root
            .with_artboard(|a| a.find_handle::<LayoutComponent>("holder"))
            .expect("holder box");
        let lift = Lift::new(board.clone(), holder.clone(), holder);
        let lift_entry = lift.entry();
        assert!(
            matches!(entry_term(&lift_entry), Term::Unknown),
            "row 15: LiftEntry directly must answer Term::Unknown"
        );
        assert!(
            matches!(
                entry_term(&RuntimeDrawableOccurrence::Authored(board)),
                Term::Area(_)
            ),
            "row 17: non-empty CSS Artboard directly answers Term::Area"
        );

        let collapsed_css = Scene {
            root: Unit::css(0.0, 0.0),
            units: Vec::new(),
            photo: None,
        };
        let css_file = File::import(
            &collapsed_css.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let css_root = css_file.with_file(File::artboard_default).unwrap();
        css_root.advance_default(1.0 / 60.0);
        assert!(
            matches!(
                entry_term(&RuntimeDrawableOccurrence::Authored(css_root.core_handle())),
                Term::Unknown
            ),
            "row 17: zero-sized CSS Artboard directly must answer Term::Unknown"
        );

        let collapsed_rive = Scene {
            root: Unit::rive(0.0, 0.0),
            units: Vec::new(),
            photo: None,
        };
        let rive_file = File::import(
            &collapsed_rive.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let rive_root = rive_file.with_file(File::artboard_default).unwrap();
        rive_root.advance_default(1.0 / 60.0);
        assert!(
            matches!(
                entry_term(&RuntimeDrawableOccurrence::Authored(
                    rive_root.core_handle()
                )),
                Term::Unknown
            ),
            "row 17: zero-sized non-CSS Artboard directly must answer Term::Unknown"
        );
    }

    /// UNIV-8133 record: on `RecordingFactory` (which has no
    /// `canvas_content_host`, matching browser-host's `RecordingSurface`),
    /// an unclipped CSS box with `0 < opacity < 1` holds its fade out of
    /// `render_opacity` (`box_holds_fade`, UNIV-7958) and draws its full
    /// paint color inside a `save` / `modulateOpacity opacity=<v>` / `restore`
    /// scope (`LayoutComponent::draw_proxy_scoped`), while taking a group
    /// picture (`box_picture`) on a canvas host.
    ///
    /// Pins both scene shapes from browser-host's three tests:
    /// 1. `visual_snapshot(0.25)` -> `0.75` draft -> `0.25` cancel
    ///    (`#112233` card over white artboard background).
    /// 2. `agent_cursor_places_streamed_rows_then_leaves_and_the_canvas_idles`
    ///    (`#445566` card holding `#778899` title at `PLACING_HIDDEN_OPACITY`
    ///    `0.001`, then revealed at `1.0`).
    #[test]
    fn unclipped_fading_css_box_records_full_color_under_modulate_opacity_scope() {
        use crate::group_opacity_fixture::{Block, Item, Overflow, Scene, Unit};
        use crate::source::generated::core_registry::CoreRegistry;
        use crate::source::generated::world_transform_component_base::WorldTransformComponentBase;
        use crate::{File, RuntimeFactoryHandle};
        use nuxie_render_api::{PersistentFactory, RecordingFactory};

        // Effective opacity at each `drawPath` matching `color_hex` (as
        // `browser-host`'s `placed_draws` computes it from `save`, `restore`,
        // and `modulateOpacity opacity=...`).
        let draw_opacities_for = |stream: &str, color_needle: &str| -> Vec<(usize, f32)> {
            let mut scopes = vec![1.0_f32];
            let mut out = Vec::new();
            for (line_no, line) in stream.lines().enumerate() {
                if line == "save" {
                    scopes.push(*scopes.last().expect("scope"));
                } else if line == "restore" {
                    scopes.pop().expect("balanced restore");
                } else if let Some(val) = line.strip_prefix("modulateOpacity opacity=") {
                    *scopes.last_mut().expect("scope") *= val.parse::<f32>().expect("opacity");
                } else if line.starts_with("drawPath ") && line.contains(color_needle) {
                    out.push((line_no, *scopes.last().expect("scope")));
                }
            }
            out
        };

        let draw_stream = |factory: &mut PersistentFactory<RecordingFactory>,
                           root: &crate::RuntimeArtboardInstanceHandle|
         -> String {
            factory.borrow_mut().clear();
            let mut renderer = factory.borrow_mut().make_renderer();
            root.draw(&mut renderer);
            factory.borrow().stream()
        };

        let proxy_of = |handle: &CoreHandle| {
            handle
                .with(|object| {
                    object
                        .as_layout_component()
                        .and_then(LayoutComponent::existing_proxy)
                        .cloned()
                        .map(RuntimeDrawableOccurrence::runtime_proxy)
                })
                .flatten()
                .expect("box proxy")
        };

        // Scene 1: quarter-opacity card (`0xff112233` at 0.25) -> 0.75 draft -> 0.25 cancel.
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let card_scene = Scene {
            root: Unit {
                background: Some(0xffff_ffff),
                overflow: Overflow::Visible,
                items: vec![Item::Block(Block {
                    name: Some("view_a"),
                    at: (10.0, 20.0),
                    size: (80.0, 40.0),
                    color: Some(0xff11_2233),
                    opacity: Some(0.25),
                    overflow: Overflow::Visible,
                    ..Block::default()
                })],
                ..Unit::css(320.0, 640.0)
            },
            units: Vec::new(),
            photo: None,
        };
        let file = File::import(
            &card_scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let root = file.with_file(File::artboard_default).unwrap();
        root.advance_default(1.0 / 60.0);

        let board = root.core_handle();
        let view_a = root
            .with_artboard(|ab| ab.find_handle::<LayoutComponent>("view_a"))
            .expect("view_a");
        let view_a_proxy = proxy_of(&view_a);
        assert!(
            box_picture(&board, &view_a_proxy, &view_a).is_some(),
            "on a canvas host, view_a at 0.25 takes a group picture"
        );

        let base_stream = draw_stream(&mut factory, &root);
        let base_hash = factory.borrow().canonical_recording().fnv1a64();
        assert!(
            !base_stream.contains("color=0x40112233"),
            "alpha is held out of the paint color:\n{base_stream}"
        );
        let bg_draws = draw_opacities_for(&base_stream, "color=0xffffffff");
        let card_draws = draw_opacities_for(&base_stream, "color=0xff112233");
        assert_eq!(bg_draws.len(), 1);
        assert_eq!(bg_draws[0].1, 1.0);
        assert_eq!(card_draws.len(), 1);
        assert_eq!(card_draws[0].1, 0.25);
        assert!(
            bg_draws[0].0 < card_draws[0].0,
            "artboard background draws before card"
        );
        assert!(base_stream.contains("modulateOpacity opacity=0.25"));

        // Draft: opacity 0.25 -> 0.75.
        let opacity_key = i32::from(WorldTransformComponentBase::OPACITY_PROPERTY_KEY);
        view_a.with_mut(|o| CoreRegistry::set_double(o, opacity_key, 0.75));
        root.advance_default(1.0 / 60.0);
        let draft_stream = draw_stream(&mut factory, &root);
        let draft_hash = factory.borrow().canonical_recording().fnv1a64();
        assert_ne!(draft_hash, base_hash);
        assert!(
            !draft_stream.contains("color=0xbf112233"),
            "draft alpha is held out of the paint color:\n{draft_stream}"
        );
        let draft_draws = draw_opacities_for(&draft_stream, "color=0xff112233");
        assert_eq!(draft_draws.len(), 1);
        assert_eq!(draft_draws[0].1, 0.75);
        assert!(draft_stream.contains("modulateOpacity opacity=0.75"));

        // Cancel: opacity 0.75 -> 0.25 restores baseline stream and hash.
        view_a.with_mut(|o| CoreRegistry::set_double(o, opacity_key, 0.25));
        root.advance_default(1.0 / 60.0);
        let cancel_stream = draw_stream(&mut factory, &root);
        let cancel_hash = factory.borrow().canonical_recording().fnv1a64();
        assert_eq!(cancel_hash, base_hash);
        let cancel_draws = draw_opacities_for(&cancel_stream, "color=0xff112233");
        assert_eq!(cancel_draws.len(), 1);
        assert_eq!(cancel_draws[0].1, 0.25);
        assert!(!cancel_stream.contains("modulateOpacity opacity=0.75"));

        // Scene 2: streamed card (`0xff445566`) holding streamed title (`0xff778899`),
        // both held at `PLACING_HIDDEN_OPACITY = 0.001`, then revealed at `1.0`.
        let mut stream_factory = PersistentFactory::new(RecordingFactory::new());
        let streamed_scene = Scene {
            root: Unit {
                background: Some(0xffff_ffff),
                overflow: Overflow::Visible,
                items: vec![Item::Block(Block {
                    name: Some("streamed_card"),
                    at: (0.0, 0.0),
                    size: (60.0, 20.0),
                    color: Some(0xff44_5566),
                    opacity: Some(0.001),
                    overflow: Overflow::Visible,
                    items: vec![Item::Block(Block {
                        name: Some("streamed_title"),
                        at: (0.0, 0.0),
                        size: (60.0, 20.0),
                        color: Some(0xff77_8899),
                        opacity: Some(0.001),
                        overflow: Overflow::Visible,
                        ..Block::default()
                    })],
                    ..Block::default()
                })],
                ..Unit::css(320.0, 640.0)
            },
            units: Vec::new(),
            photo: None,
        };
        let streamed_file = File::import(
            &streamed_scene.bytes(),
            RuntimeFactoryHandle::from_factory(&mut stream_factory).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        let streamed_root = streamed_file.with_file(File::artboard_default).unwrap();
        streamed_root.advance_default(1.0 / 60.0);

        let streamed_board = streamed_root.core_handle();
        let streamed_card = streamed_root
            .with_artboard(|ab| ab.find_handle::<LayoutComponent>("streamed_card"))
            .expect("streamed_card");
        let streamed_title = streamed_root
            .with_artboard(|ab| ab.find_handle::<LayoutComponent>("streamed_title"))
            .expect("streamed_title");
        let card_proxy = proxy_of(&streamed_card);
        assert!(
            box_picture(&streamed_board, &card_proxy, &streamed_card).is_some(),
            "on a canvas host, streamed_card at 0.001 takes a group picture"
        );

        let hidden_stream = draw_stream(&mut stream_factory, &streamed_root);
        assert!(
            !hidden_stream.contains("color=0x00445566"),
            "0.001 fade is held out of the paint color:\n{hidden_stream}"
        );
        let hidden_card = draw_opacities_for(&hidden_stream, "color=0xff445566");
        let hidden_title = draw_opacities_for(&hidden_stream, "color=0xff778899");
        assert_eq!(hidden_card.len(), 1);
        assert!((hidden_card[0].1 - 0.001).abs() < 1e-6);
        assert_eq!(hidden_title.len(), 1);
        assert!((hidden_title[0].1 - 1e-6).abs() < 1e-9);
        assert!(hidden_stream.contains("modulateOpacity opacity=0.001"));

        // Revealed at opacity 1.0: both draw at full strength with no modulateOpacity.
        streamed_card.with_mut(|o| CoreRegistry::set_double(o, opacity_key, 1.0));
        streamed_title.with_mut(|o| CoreRegistry::set_double(o, opacity_key, 1.0));
        streamed_root.advance_default(1.0 / 60.0);
        let shown_stream = draw_stream(&mut stream_factory, &streamed_root);
        let shown_card = draw_opacities_for(&shown_stream, "color=0xff445566");
        let shown_title = draw_opacities_for(&shown_stream, "color=0xff778899");
        assert_eq!(shown_card.len(), 1);
        assert_eq!(shown_card[0].1, 1.0);
        assert_eq!(shown_title.len(), 1);
        assert_eq!(shown_title[0].1, 1.0);
        assert!(!shown_stream.contains("modulateOpacity"));
    }
}
