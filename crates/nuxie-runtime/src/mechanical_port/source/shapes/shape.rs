use crate::mechanical_port::source::{
    artboard::Artboard,
    bones::skinnable::SkinnableBehavior,
    component::{Component, ComponentDirt, ComponentOccurrenceHandle, has_dirt},
    core::{Core, CoreHandle},
    core_context::CoreContext,
    drawable_flag::DrawableFlag,
    generated::{core_registry::CoreCapabilities, shapes::shape_base::ShapeBase},
    hit_info::HitInfo,
    hittest_command_path::HitTestCommandPath,
    layout::{
        layout_enums::{LayoutDirection, LayoutScaleType},
        layout_measure_mode::LayoutMeasureMode,
        layout_participant::LayoutParticipant,
    },
    math::{
        aabb::Aabb, contour_measure::ContourMeasureIter, mat2d::Mat2D, raw_path::RawPath,
        vec2d::Vec2D,
    },
    renderer::{RenderPath, Renderer},
    shapes::{
        deformer::render_path_deformer_from,
        paint::{shape_paint::ShapePaintPathKind, shape_paint_path::ShapePaintPath},
        parametric_path::ParametricPath,
        path::Path,
        path_composer::RuntimePathComposerHandle,
        path_flags::PathFlags,
        shape_cells::ShapeCells,
        shape_paint_container::ShapePaintContainer,
    },
    status_code::StatusCode,
};
use std::rc::Rc;

pub struct Shape {
    pub base: ShapeBase,
    pub paint_container: ShapePaintContainer,
    path_composer: RuntimePathComposerHandle,
    // Shared with the composer and the paths (see ShapeCells): the length and
    // local-bounds caches, the deformer and whether a layout participant
    // exists live there.
    cells: Rc<ShapeCells>,
    // Replaced, never edited, when a path is added: callers iterate a cheap
    // clone across path callbacks.
    paths: Rc<[CoreHandle]>,
    world_bounds: Aabb,
    local_bounds: std::cell::Cell<Aabb>,
    want_difference_path: bool,
}

crate::mechanical_port::source::transform_component::impl_transform_update!(
    Shape,
    |owner, dirt| {
        crate::mechanical_port::source::transform_component::update_transform_super::<Self>(
            owner, dirt,
        );
        if dirt.contains(ComponentDirt::RENDER_OPACITY) {
            owner.with_downcast_mut::<Self, _>(|object| object.update_after_transform_super(dirt));
        }
    },
    crate::mechanical_port::source::transform_component::update_local_transform::<Self>,
    crate::mechanical_port::source::node::Node::update_world_transform_occurrence::<Self>,
    |object: &mut Self| {
        if !object.try_compose_world_transform_override() {
            crate::mechanical_port::source::transform_component::compose_world_transform(object);
        }
    },
    crate::mechanical_port::source::transform_component::update_participant_constraints::<Self>
);

impl Shape {
    pub fn painted_world_bounds(
        &mut self,
        out: &mut crate::mechanical_port::source::math::aabb::Aabb,
    ) -> crate::mechanical_port::source::drawable::BoundsFidelity {
        let mut bounds = self.world_bounds();
        if bounds.is_empty_or_nan() {
            *out = Default::default();
            return crate::mechanical_port::source::drawable::BoundsFidelity::Exact;
        }
        let reach =
            crate::mechanical_port::source::shapes::paint::paint_outset::shape_paints_world_reach(
                Some(&self.paint_container),
                &self.base.world_transform(),
            );
        if reach.world_outset > 0.0 {
            bounds = bounds.outset(reach.world_outset, reach.world_outset);
        }
        *out = bounds;
        if reach.trustworthy {
            crate::mechanical_port::source::drawable::BoundsFidelity::Exact
        } else {
            crate::mechanical_port::source::drawable::BoundsFidelity::Approximate
        }
    }
    pub fn shape_world_transform(&self) -> Mat2D {
        self.base.world_transform()
    }
    pub fn new() -> Self {
        let base = ShapeBase::default();
        let paint_container = ShapePaintContainer::default();
        let path_composer = RuntimePathComposerHandle::for_shape(
            Rc::clone(base.cells()),
            Rc::clone(paint_container.cells()),
        );
        let cells = path_composer.cells();
        Self {
            base,
            paint_container,
            path_composer,
            cells,
            paths: Rc::new([]),
            world_bounds: Aabb::default(),
            local_bounds: std::cell::Cell::new(Aabb::default()),
            want_difference_path: false,
        }
    }

    pub(crate) fn cells(&self) -> &Rc<ShapeCells> {
        &self.cells
    }

    pub fn add_path(&mut self, path: CoreHandle) {
        let (has_skin, cells) = path
            .with(|object| {
                let has_skin = object
                    .as_points_path()
                    .is_some_and(|points| points.skin().is_some());
                (
                    has_skin,
                    object.as_path().map(|path| Rc::clone(path.cells())),
                )
            })
            .expect("live Path");
        self.add_path_with_skin(path, has_skin, cells.expect("Shape paths are Paths"));
    }
    /// Registration can run while the path's arena slot is already borrowed.
    /// The caller supplies its current skin state and cells before entering
    /// this Shape.
    pub(crate) fn add_path_with_skin(
        &mut self,
        path: CoreHandle,
        has_skin: bool,
        cells: Rc<crate::mechanical_port::source::shapes::path_cells::PathCells>,
    ) {
        assert!(!self.paths.contains(&path));
        self.cells.add_path(path.clone(), cells);
        self.paths = self
            .paths
            .iter()
            .cloned()
            .chain(std::iter::once(path))
            .collect();
        if has_skin {
            self.add_flags(PathFlags::NEVER_DEFER_UPDATE);
        }
        self.invalidate_intrinsic_bounds();
    }
    pub fn paths(&self) -> Rc<[CoreHandle]> {
        Rc::clone(&self.paths)
    }
    pub fn add_flags(&mut self, flags: PathFlags) {
        self.paint_container.add_path_flags(flags);
    }
    pub fn is_flagged(&self, flags: PathFlags) -> bool {
        !(self.paint_container.path_flags() & flags).is_empty()
    }
    /// Our layer (UNIV-7604): the flags set on this shape itself, apart
    /// from its paints', and putting them back after a failed batch.
    pub(crate) fn own_flags(&self) -> PathFlags {
        self.paint_container.own_path_flags()
    }
    pub(crate) fn restore_own_flags(&self, flags: PathFlags) {
        self.paint_container.restore_own_path_flags(flags);
    }
    pub fn want_difference_path(&self) -> bool {
        self.want_difference_path
    }
    pub fn deformer(&self) -> Option<CoreHandle> {
        self.cells.deformer()
    }

    pub fn can_defer_path_update(&self) -> bool {
        self.cells.can_defer_path_update()
    }
    pub(crate) fn can_defer_path_update_with_active_path(
        &self,
        _active_points_path: Option<(&CoreHandle, bool)>,
    ) -> bool {
        self.can_defer_path_update()
    }

    pub(crate) fn update_after_transform_super(&mut self, value: ComponentDirt) {
        if has_dirt(value, ComponentDirt::RENDER_OPACITY) {
            self.paint_container
                .propagate_opacity(self.base.render_opacity());
        }
    }
    pub fn collapse(&mut self, value: bool) -> bool {
        if !self.base.collapse(value) {
            return false;
        }
        self.collapse_after_super(value);
        true
    }

    pub(crate) fn collapse_after_super(&mut self, value: bool) {
        self.path_composer.clone().collapse_from_shape(self, value);
        self.invalidate_intrinsic_bounds();
    }

    pub(crate) fn collapse_after_super_occurrence(owner: &CoreHandle, value: bool) {
        Self::collapse_after_super_with(owner, |composer| {
            composer.collapse(value);
        });
    }

    pub(crate) fn collapse_after_super_from_layout_occurrence(
        owner: &CoreHandle,
        value: bool,
        active: &mut crate::mechanical_port::source::component::ActiveLayoutOwner<'_>,
        active_handle: &CoreHandle,
    ) {
        Self::collapse_after_super_with(owner, |composer| {
            composer.collapse_from_layout(value, active, active_handle);
        });
    }

    fn collapse_after_super_with(
        owner: &CoreHandle,
        collapse: impl FnOnce(&ComponentOccurrenceHandle),
    ) {
        let composer = owner.with_downcast::<Self, _>(|shape| shape.path_composer.occurrence());
        if let Some(composer) = composer {
            collapse(&composer);
            owner.with_downcast_mut::<Self, _>(Self::invalidate_intrinsic_bounds);
        }
    }

    pub fn length(&mut self) -> f32 {
        if self.cells.world_length() < 0.0 {
            let mut length = 0.0;
            for path in self.paths().iter() {
                path.with(|object| {
                    let Some(path) = object.as_path() else {
                        return;
                    };
                    let dirty = path.base.has_dirt(
                        ComponentDirt::PATH
                            | ComponentDirt::WORLD_TRANSFORM
                            | ComponentDirt::N_SLICER,
                    );
                    let mut temporary = RawPath::default();
                    let built;
                    let base: &RawPath = if dirty {
                        path.build_path_from_shape(
                            &mut temporary,
                            Path::is_path_closed_for(object),
                            object.as_points_path().is_some_and(|points| crate::mechanical_port::source::bones::skinnable::SkinnableBehavior::skin(points).is_some()),
                            self,
                        );
                        &temporary
                    } else {
                        built = path.raw_path();
                        &built
                    };
                    let source = base.transform(Path::path_transform_for(object));
                    let mut iter = ContourMeasureIter::new(&source, 0.5);
                    while let Some(contour) = iter.next() {
                        length += contour.length();
                    }
                });
            }
            self.cells.set_world_length(length);
        }
        self.cells.world_length()
    }

    pub fn set_length(&mut self, _value: f32) {}

    pub fn path_changed(&mut self) {
        self.path_composer
            .clone()
            .add_dirt_from_shape(self, ComponentDirt::PATH, true);
        self.cells.set_world_length(-1.0);
        // Geometry and path transforms invalidate this even when a transparent
        // shape defers the composer update and therefore mark_bounds_dirty.
        self.cells.set_local_bounds_clean(false);
        self.invalidate_intrinsic_bounds();
        for constraint in self.base.constraints().to_vec() {
            crate::mechanical_port::source::component::ComponentOccurrenceHandle::Authored(
                constraint,
            )
            .add_dirt_from_shape(self, ComponentDirt::PATH, false);
        }
        self.paint_container.invalidate_stroke_effects();
    }

    /// Our layer (UNIV-7604): give this shape's path composer path dirt, so
    /// it builds every path its flags ask for. A clip created on a shape
    /// that existed flags it for a world path its composer never built.
    pub(crate) fn compose_paths_again_occurrence(owner: &CoreHandle) {
        if let Some(composer) =
            owner.with_downcast::<Self, _>(|shape| shape.path_composer.occurrence())
        {
            composer.add_dirt(ComponentDirt::PATH, false);
        }
    }

    /// Our layer (UNIV-7604): this shape's path composer, when the composer
    /// put off its update while it could and now cannot, so it owes that
    /// update.
    pub(crate) fn composer_owing_build_occurrence(
        owner: &CoreHandle,
    ) -> Option<ComponentOccurrenceHandle> {
        owner
            .with_downcast::<Self, _>(|shape| {
                (shape.cells.composer_deferred() && !shape.cells.can_defer_path_update())
                    .then(|| shape.path_composer.occurrence())
            })
            .flatten()
    }

    pub(crate) fn path_changed_occurrence(owner: &CoreHandle) {
        if let Some(cells) = owner.with_downcast::<Self, _>(|shape| Rc::clone(&shape.cells)) {
            cells.path_changed(owner);
        }
    }

    pub(crate) fn path_changed_from_layout_occurrence(
        owner: &CoreHandle,
        active: &mut crate::mechanical_port::source::component::ActiveLayoutOwner<'_>,
        active_handle: &CoreHandle,
    ) {
        Self::path_changed_with(owner, |occurrence, dirt, recurse| {
            occurrence.add_dirt_from_layout(active, active_handle, dirt, recurse);
        });
    }

    fn path_changed_with(
        owner: &CoreHandle,
        mut add_dirt: impl FnMut(&ComponentOccurrenceHandle, ComponentDirt, bool),
    ) {
        let Some(composer) =
            owner.with_downcast::<Self, _>(|shape| shape.path_composer.occurrence())
        else {
            return;
        };
        add_dirt(&composer, ComponentDirt::PATH, true);
        if owner
            .with_downcast_mut::<Self, _>(|shape| {
                shape.cells.set_world_length(-1.0);
                shape.cells.set_local_bounds_clean(false);
                shape.invalidate_intrinsic_bounds();
            })
            .is_none()
        {
            return;
        }
        let mut index = 0;
        while let Some(constraint) = owner
            .with_downcast::<Self, _>(|shape| shape.base.constraints().get(index).cloned())
            .flatten()
        {
            add_dirt(
                &ComponentOccurrenceHandle::Authored(constraint),
                ComponentDirt::PATH,
                false,
            );
            index += 1;
        }
        ShapePaintContainer::invalidate_stroke_effects_occurrence(owner);
    }

    pub fn add_to_render_path(&mut self, path: &mut RenderPath, transform: Mat2D) {
        let factory = self
            .base
            .with_artboard(Artboard::factory)
            .flatten()
            .expect("Shape renderer factory");
        if self.is_flagged(PathFlags::LOCAL) {
            let transform = transform * self.base.world_transform();
            self.with_path_mut(ShapePaintPathKind::Local, |source| {
                path.add_render_path(
                    source.render_path(&factory),
                    nuxie_render_api::Mat2D(*transform.values()),
                );
            });
        } else {
            self.with_path_mut(ShapePaintPathKind::World, |source| {
                path.add_render_path(
                    source.render_path(&factory),
                    nuxie_render_api::Mat2D(*transform.values()),
                );
            });
        }
    }

    pub fn add_to_raw_path(&mut self, path: &mut RawPath, transform: Option<Mat2D>) {
        if self.is_flagged(PathFlags::LOCAL) {
            let matrix = transform
                .map(|v| v * self.base.world_transform())
                .unwrap_or_else(|| self.base.world_transform());
            self.with_path_mut(ShapePaintPathKind::Local, |source| {
                path.add_path(source.raw_path(), Some(&matrix));
            });
        } else {
            self.with_path_mut(ShapePaintPathKind::World, |source| {
                path.add_path(source.raw_path(), transform.as_ref());
            });
        }
    }

    pub fn draw(&mut self, renderer: &mut Renderer) {
        let cells = Rc::clone(&self.cells);
        cells.draw(self.base.needs_save_operation(), renderer, &|| {
            self.base
                .with_artboard(|artboard| artboard.factory())
                .flatten()
                .expect("a drawing ShapePaint has its imported Artboard factory")
        });
    }

    pub fn hit_test_aabb(&mut self, position: Vec2D) -> bool {
        self.world_bounds().contains(position)
    }
    pub fn hit_test_hi_fi(&self, position: Vec2D, radius: f32) -> bool {
        let area = Aabb::new(
            position.x - radius,
            position.y - radius,
            position.x + radius,
            position.y + radius,
        )
        .round();
        let mut tester = HitTestCommandPath::new(area);
        for path in self.paths().iter() {
            path.with(|object| {
                if let Some(path) = object.as_path()
                    && !path.base.is_collapsed()
                {
                    tester.set_xform(Path::path_transform_for(object));
                    path.raw_path().add_to(&mut tester);
                }
            });
        }
        tester.was_hit()
    }

    pub fn hit_test<'a>(&'a self, hinfo: &HitInfo, xform: Mat2D) -> Option<&'a Core> {
        if self.base.render_opacity() == 0.0 {
            return None;
        }
        let shape_local = self.is_flagged(PathFlags::LOCAL | PathFlags::LOCAL_CLOCKWISE);
        for paint in self.paint_container.shape_paints().iter().rev() {
            let Some(flags) = paint
                .with_mut(|object| {
                    let paint = object.as_shape_paint_behavior_mut()?;
                    if paint.is_translucent() {
                        return None;
                    }
                    if !paint.is_visible() {
                        return None;
                    }
                    Some(paint.path_flags())
                })
                .flatten()
            else {
                continue;
            };
            let paint_local = !(flags & (PathFlags::LOCAL | PathFlags::LOCAL_CLOCKWISE)).is_empty();
            let matrix = if paint_local {
                xform * self.base.world_transform()
            } else {
                xform
            };
            let mut tester = HitTestCommandPath::new(hinfo.area);
            for path in self.paths().iter() {
                path.with(|object| {
                    let Some(path) = object.as_path() else {
                        return;
                    };
                    let path_transform = Path::path_transform_for(object);
                    tester.set_xform(if shape_local {
                        xform * path_transform
                    } else {
                        matrix * path_transform
                    });
                    path.raw_path().add_to(&mut tester);
                });
            }
            if tester.was_hit() {
                return Some(self);
            }
        }
        None
    }

    pub fn hit_test_point(
        &mut self,
        position: Vec2D,
        skip_on_unclipped: bool,
        primary: bool,
    ) -> bool {
        if !primary {
            return crate::mechanical_port::source::component::Component::hit_test_point(
                &self.base.base.base.base.base.base,
                &position,
                skip_on_unclipped,
                primary,
            );
        }
        self.hit_test_aabb(position)
            && crate::mechanical_port::source::component::Component::hit_test_point(
                &self.base.base.base.base.base.base,
                &position,
                skip_on_unclipped,
                primary,
            )
            && self.hit_test_hi_fi(position, 2.0)
    }

    pub fn build_dependencies(&mut self) {
        let helper = self.path_composer.occurrence();
        self.base.add_dependent(helper);
        let paths = self.paths();
        self.path_composer
            .with_mut(|helper| helper.build_path_dependencies(&paths));
        self.base.build_dependencies();
        self.sync_shape_paint_blend_modes();
    }
    pub fn additive_amount_changed(&mut self) {
        self.sync_shape_paint_blend_modes();
    }
    /// Our layer (UNIV-7695): the pin syncs the blend into the paints only
    /// in buildDependencies, since "blendModeValue itself never animates"
    /// there (src/shapes/shape.cpp:343-345). A batch, a driver and an
    /// animation write it here, so it syncs as `additiveAmount` does. A
    /// value that names no blend mode is left to `on_added_dirty` to refuse.
    pub fn blend_mode_value_changed(&mut self) {
        if self.base.has_blend_mode() {
            self.sync_shape_paint_blend_modes();
            self.base.mark_layer_masks_dirty();
        }
    }
    pub fn sync_shape_paint_blend_modes(&mut self) {
        let blend = self.base.blend_mode();
        let amount = self.base.additive_amount();
        for paint in self.paint_container.shape_paints() {
            paint.with_mut(|paint| {
                paint
                    .as_shape_paint_mut()
                    .map(|paint| paint.blend_mode(blend.into(), amount))
            });
        }
    }
    pub fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_dirty(context);
        if code != StatusCode::Ok {
            return code;
        }
        let Some(this) = self.base.handle() else {
            return StatusCode::MissingObject;
        };
        self.path_composer.bind_shape(this);
        self.path_composer
            .cells()
            .bind_drawable_flags(self.base.share_drawable_flags());
        self.path_composer
            .with_mut(|helper| helper.component.on_added_dirty_runtime(context))
    }
    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let code = self.base.on_added_clean(context);
        if code != StatusCode::Ok {
            return code;
        }
        self.derive_from_ancestors();
        StatusCode::Ok
    }
    /// Our layer (UNIV-7604): what a shape keeps about its ancestors, read
    /// from the tree as it stands: the nearest sliced node above it, which
    /// deforms its paths (none when there is none). Answers whether that
    /// changed. Attach reads it here, after the transform component's own
    /// part, and a move reads it again for every shape in the moved box
    /// (`Artboard::derive_from_ancestors_within`).
    pub(crate) fn derive_from_ancestors(&self) -> bool {
        let mut deformer = None;
        let mut parent = self.base.parent_handle();
        while let Some(current) = parent {
            if current
                .with(|current| render_path_deformer_from(current).is_some())
                .unwrap_or(false)
            {
                deformer = Some(current);
                break;
            }
            parent = current
                .with(|current| current.component_parent_handle())
                .flatten();
        }
        let changed = self.cells.deformer() != deformer;
        self.cells.set_deformer(deformer);
        changed
    }
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
    pub fn will_draw(&self) -> bool {
        self.base.will_draw() && self.base.render_opacity() != 0.0
    }
    pub fn path_collapse_changed(&mut self) {
        self.cells.set_local_bounds_clean(false);
        let helper = self.path_composer.occurrence();
        self.path_composer
            .clone()
            .add_dirt_from_shape(self, ComponentDirt::PATH, false);
        for dependent in helper
            .with_component(Component::dependents_snapshot)
            .unwrap_or_default()
        {
            dependent.add_dirt(ComponentDirt::PATH, true);
        }
    }

    pub(crate) fn path_collapse_changed_occurrence(owner: &CoreHandle) {
        Self::path_collapse_changed_with(owner, |occurrence, dirt, recurse| {
            occurrence.add_dirt(dirt, recurse);
        });
    }

    pub(crate) fn path_collapse_changed_from_layout_occurrence(
        owner: &CoreHandle,
        active: &mut crate::mechanical_port::source::component::ActiveLayoutOwner<'_>,
        active_handle: &CoreHandle,
    ) {
        Self::path_collapse_changed_with(owner, |occurrence, dirt, recurse| {
            occurrence.add_dirt_from_layout(active, active_handle, dirt, recurse);
        });
    }

    fn path_collapse_changed_with(
        owner: &CoreHandle,
        mut add_dirt: impl FnMut(&ComponentOccurrenceHandle, ComponentDirt, bool),
    ) {
        let composer = owner.with_downcast_mut::<Self, _>(|shape| {
            shape.cells.set_local_bounds_clean(false);
            shape.path_composer.occurrence()
        });
        if let Some(composer) = composer {
            // PathComposer::pathCollapseChanged visits dependents even when
            // its Path bit was already set while the Shape was collapsed.
            add_dirt(&composer, ComponentDirt::PATH, false);
            let dependents = composer
                .with_component(Component::dependents_snapshot)
                .unwrap_or_default();
            for dependent in dependents.iter() {
                add_dirt(dependent, ComponentDirt::PATH, true);
            }
        }
    }

    pub fn world_bounds(&mut self) -> Aabb {
        if self.base.drawable_flags() & DrawableFlag::WORLD_BOUNDS_CLEAN.0 == 0 {
            self.set_drawable_flags(
                self.base.drawable_flags() | DrawableFlag::WORLD_BOUNDS_CLEAN.0,
            );
            self.world_bounds = self.compute_world_bounds(None);
        }
        self.world_bounds
    }
    pub fn mark_bounds_dirty(&mut self) {
        self.mark_world_bounds_dirty();
        self.cells.set_local_bounds_clean(false);
        if let Some(participant) = self.layout_participant() {
            participant.with_downcast_mut::<LayoutParticipant, _>(|participant| {
                participant.mark_layout_node_dirty_from_host(self, false)
            });
        }
    }
    /// Rigid movement changes world bounds without changing the intrinsic
    /// geometry measured by a layout participant's slot.
    pub fn mark_world_bounds_dirty(&mut self) {
        self.set_drawable_flags(self.base.drawable_flags() & !DrawableFlag::WORLD_BOUNDS_CLEAN.0);
        self.cells.set_world_length(-1.0);
    }

    /// Combined path control-point hulls in world space. The optional transform
    /// is applied after each path's world transform.
    pub fn compute_world_bounds(&self, xform: Option<Mat2D>) -> Aabb {
        let mut result = Aabb::for_expansion();
        let mut first = true;
        for path in self.paths().iter() {
            path.with(|object| {
                let Some(path) = object.as_path() else {
                    return;
                };
                if path.base.is_collapsed() {
                    return;
                }
                let path_transform = Path::path_transform_for(object);
                let matrix = xform.map(|x| x * path_transform).unwrap_or(path_transform);
                let bounds = matrix.map_bounding_box_points(path.raw_path().points());
                if first {
                    first = false;
                    result = bounds;
                } else {
                    result.expand(bounds);
                }
            });
        }
        result
    }
    pub fn compute_local_bounds(&self) -> Aabb {
        self.compute_world_bounds(Some(self.base.world_transform().invert_or_identity()))
    }
    pub fn local_bounds(&self) -> Aabb {
        if !self.cells.local_bounds_clean() {
            self.cells.set_local_bounds_clean(true);
            self.local_bounds.set(self.compute_local_bounds());
        }
        self.local_bounds.get()
    }

    pub fn compute_intrinsic_bounds(&self) -> Aabb {
        self.compute_intrinsic_bounds_with_participant(None)
    }

    fn compute_intrinsic_bounds_with_participant(
        &self,
        active: Option<&mut LayoutParticipant>,
    ) -> Aabb {
        let participant = if active.is_none() {
            self.layout_participant()
        } else {
            None
        };
        if let Some(bounds) = active
            .as_ref()
            .and_then(|participant| {
                participant
                    .host_bounds_valid()
                    .then(|| *participant.host_bounds())
            })
            .or_else(|| {
                participant.as_ref().and_then(|participant| {
                    participant
                        .with_downcast::<LayoutParticipant, _>(|participant| {
                            participant
                                .host_bounds_valid()
                                .then(|| *participant.host_bounds())
                        })
                        .flatten()
                })
            })
        {
            return bounds;
        }
        let mut first = true;
        let mut result = Aabb::for_expansion();
        let mut pending = RawPath::default();
        let mut used_pending = false;
        for path in self.paths().iter() {
            path.with(|object| {
                let Some(path) = object.as_path() else {
                    return;
                };
                if path.base.is_collapsed() {
                    return;
                }
                let bounds = if !path.needs_path_build() {
                    path.raw_path()
                        .precise_bounds_with_transform(path.base.transform())
                } else {
                    let mut property = Aabb::default();
                    used_pending = true;
                    let has_property_bounds = if let Some(parametric) = object.as_parametric_path()
                    {
                        parametric.try_property_bounds(&mut property)
                    } else {
                        path.try_property_bounds(&mut property)
                    };
                    if has_property_bounds {
                        path.base.transform().map_bounding_box(property)
                    } else {
                        pending.rewind();
                        path.build_path_from_shape(
                            &mut pending,
                            Path::is_path_closed_for(object),
                            object.as_points_path().is_some_and(|points| crate::mechanical_port::source::bones::skinnable::SkinnableBehavior::skin(points).is_some()),
                            self,
                        );
                        pending.precise_bounds_with_transform(path.base.transform())
                    }
                };
                if !(bounds.width() >= 0.0 && bounds.height() >= 0.0) {
                    return;
                }
                if first {
                    first = false;
                    result = bounds;
                } else {
                    result.expand(bounds);
                }
            });
        }
        let bounds = if first { Aabb::default() } else { result };
        if let Some(participant) = active {
            participant.set_host_bounds(bounds, !used_pending);
        } else if let Some(participant) = participant {
            participant.with_downcast_mut::<LayoutParticipant, _>(|participant| {
                participant.set_host_bounds(bounds, !used_pending)
            });
        }
        bounds
    }

    /// UNIV-4844: a shape's natural size from authored geometry, never from
    /// a size layout wrote back. Measured directly by a translated box
    /// without participating, a parametric path answers as upstream's
    /// measure does, with its authored width and height. Other paths,
    /// participants, shapes inside drawing groups and shapes in a CSS box
    /// (`css`, docs/CSS_LAYOUT.md, 5) answer with the precise bounds of their
    /// geometry at the authored size, through their paths' transforms and
    /// mapped by `transform` into the measured box's space. None when no
    /// path has geometry, so a group does not union a point.
    pub(crate) fn natural_bounds_for_layout(
        &self,
        transform: Option<Mat2D>,
        css: bool,
    ) -> Option<Aabb> {
        // Upstream's measure answers a translated box with the largest path
        // size; a CSS box measures the paths' union, as an `<svg>` bounds
        // its content.
        let participant = transform.is_none() && self.is_participating_in_layout();
        let measured_directly = transform.is_none() && !participant && !css;
        let outer = transform.unwrap_or_else(Mat2D::identity);
        let shape = crate::mechanical_port::source::core::CoreObject::core(self).handle();
        let mut size = Vec2D::default();
        let mut result: Option<Aabb> = None;
        let mut pending = RawPath::default();
        for path in self.paths().iter() {
            path.with(|object| {
                let Some(path) = object.as_path() else {
                    return;
                };
                if path.base.is_collapsed() {
                    return;
                }
                // A participant keeps upstream's path transform, as
                // compute_intrinsic_bounds does; otherwise the path draws
                // through any nodes between it and this shape.
                let matrix = outer
                    * if participant {
                        path.base.transform()
                    } else {
                        Self::path_to_shape_transform(path, shape.as_ref())
                    };
                if object.as_parametric_path().is_some() {
                    let natural = object.as_parametric_path().unwrap().natural_size_for_layout();
                    if measured_directly {
                        size = Vec2D::new(size.x.max(natural.x), size.y.max(natural.y));
                        return;
                    }
                    if !Self::build_natural_parametric_path(object, natural, self, &mut pending) {
                        return;
                    }
                } else if path.needs_path_build() || path.raw_path().verbs().is_empty() {
                    pending.rewind();
                    path.build_path_from_shape(
                        &mut pending,
                        Path::is_path_closed_for(object),
                        object.as_points_path().is_some_and(|points| crate::mechanical_port::source::bones::skinnable::SkinnableBehavior::skin(points).is_some()),
                        self,
                    );
                } else {
                    pending.rewind();
                    pending.add_path(&path.raw_path(), None);
                }
                let bounds = pending.precise_bounds_with_transform(matrix);
                if !(bounds.width() >= 0.0 && bounds.height() >= 0.0) {
                    return;
                }
                if measured_directly {
                    size = Vec2D::new(size.x.max(bounds.width()), size.y.max(bounds.height()));
                } else if let Some(result) = &mut result {
                    result.expand(bounds);
                } else {
                    result = Some(bounds);
                }
            });
        }
        if measured_directly {
            Some(Aabb::from_ltwh(0.0, 0.0, size.x, size.y))
        } else {
            result
        }
    }

    /// A path's transform into this shape's space, composed through the nodes
    /// between them; a path may sit below a node inside its shape.
    fn path_to_shape_transform(path: &Path, shape: Option<&CoreHandle>) -> Mat2D {
        let mut matrix = path.base.transform();
        let Some(shape) = shape else {
            return matrix;
        };
        let mut parent = path.base.parent_handle();
        while let Some(current) = parent {
            if &current == shape {
                break;
            }
            let Some((local, next)) = current.with(|object| {
                (
                    object
                        .as_transform_component()
                        .map_or_else(Mat2D::identity, |component| component.transform()),
                    object.component_parent_handle(),
                )
            }) else {
                break;
            };
            matrix = local * matrix;
            parent = next;
        }
        matrix
    }

    /// The geometry Rive builds for a parametric path at its authored size,
    /// from a detached copy, so neither the live path nor its build state is
    /// involved. Returns false for a parametric type it does not know.
    fn build_natural_parametric_path(
        object: &dyn crate::mechanical_port::source::core::CoreObject,
        natural: Vec2D,
        shape: &Shape,
        raw: &mut RawPath,
    ) -> bool {
        use crate::mechanical_port::source::shapes::{
            ellipse::Ellipse, polygon::Polygon, rectangle::Rectangle, star::Star,
            triangle::Triangle,
        };
        let Some(mut copy) = object.clone_boxed() else {
            return false;
        };
        let Some(parametric) = copy.as_parametric_path_mut() else {
            return false;
        };
        parametric.base.set_width_value(natural.x);
        parametric.base.set_height_value(natural.y);
        let any = copy.as_any_mut();
        if let Some(path) = any.downcast_mut::<Ellipse>() {
            path.update_before_path_super(ComponentDirt::PATH);
        } else if let Some(path) = any.downcast_mut::<Rectangle>() {
            path.update_before_path_super(ComponentDirt::PATH);
        } else if let Some(path) = any.downcast_mut::<Triangle>() {
            path.update_before_path_super(ComponentDirt::PATH);
        } else if let Some(path) = any.downcast_mut::<Star>() {
            path.update_before_path_super(ComponentDirt::PATH);
        } else if let Some(path) = any.downcast_mut::<Polygon>() {
            path.update_before_path_super(ComponentDirt::PATH);
        } else {
            return false;
        }
        let Some(path) = copy.as_path() else {
            return false;
        };
        raw.rewind();
        path.build_path_from_shape(raw, Path::is_path_closed_for(&*copy), false, shape);
        true
    }

    pub(crate) fn natural_size_for_layout(&self) -> Vec2D {
        self.natural_bounds_for_layout(None, false)
            .map_or(Vec2D::default(), |bounds| {
                Vec2D::new(bounds.width(), bounds.height())
            })
    }

    pub(crate) fn invalidate_intrinsic_bounds(&mut self) {
        if let Some(participant) = self.layout_participant() {
            participant.with_downcast_mut::<LayoutParticipant, _>(
                LayoutParticipant::invalidate_host_bounds,
            );
        }
    }
    pub fn measure_layout(
        &self,
        width: f32,
        width_mode: LayoutMeasureMode,
        height: f32,
        height_mode: LayoutMeasureMode,
    ) -> Vec2D {
        if self.is_participating_in_layout() {
            let bounds = self.compute_intrinsic_bounds();
            let available_width = if width_mode == LayoutMeasureMode::Undefined {
                f32::MAX
            } else {
                width
            };
            let available_height = if height_mode == LayoutMeasureMode::Undefined {
                f32::MAX
            } else {
                height
            };
            // std::min keeps its first operand when the comparison is false,
            // including NaN; f32::min does not have that selection behavior.
            return Vec2D::new(
                if bounds.width() < available_width {
                    bounds.width()
                } else {
                    available_width
                },
                if bounds.height() < available_height {
                    bounds.height()
                } else {
                    available_height
                },
            );
        }
        self.paths().iter().fold(Vec2D::default(), |size, path| {
            let measured = path
                .with_mut(|path| {
                    path.as_intrinsically_sizeable_mut()
                        .map(|path| path.measure_layout(width, width_mode, height, height_mode))
                })
                .flatten()
                .unwrap_or_default();
            Vec2D::new(
                if size.x < measured.x {
                    measured.x
                } else {
                    size.x
                },
                if size.y < measured.y {
                    measured.y
                } else {
                    size.y
                },
            )
        })
    }
    pub fn control_size(
        &mut self,
        size: Vec2D,
        width: LayoutScaleType,
        height: LayoutScaleType,
        direction: LayoutDirection,
    ) {
        if let Some(path) = self.prepare_control_size(size) {
            path.with_mut(|path| {
                path.as_intrinsically_sizeable_mut()
                    .expect("firstParametricPath selects a ParametricPath")
                    .control_size(size, width, height, direction);
            });
        }
    }
    pub fn control_size_occurrence(
        owner: &CoreHandle,
        size: Vec2D,
        width: LayoutScaleType,
        height: LayoutScaleType,
        direction: LayoutDirection,
    ) {
        let path = owner
            .with_downcast_mut::<Shape, _>(|shape| shape.prepare_control_size(size))
            .flatten();
        // ParametricPath's width/height callbacks synchronously call back into
        // this Shape. Its owning arena borrow must end before that virtual call.
        if let Some(path) = path {
            path.with_mut(|path| {
                path.as_intrinsically_sizeable_mut()
                    .expect("firstParametricPath selects a ParametricPath")
                    .control_size(size, width, height, direction);
            });
        }
    }
    /// Whether a layout box that reaches this shape resizes it: it has a
    /// parametric path and is not a participant (prepare_control_size).
    pub(crate) fn is_resized_by_layout(&self) -> bool {
        !self.is_participating_in_layout()
            && self.paths().iter().any(|path| path.is_type_of(crate::mechanical_port::source::generated::shapes::parametric_path_base::ParametricPathBase::TYPE_KEY))
    }
    fn prepare_control_size(&mut self, size: Vec2D) -> Option<CoreHandle> {
        if self.is_participating_in_layout() {
            self.update_layout_scale(size);
            return None;
        }
        self.paths()
            .iter()
            .find(|path| path.is_type_of(crate::mechanical_port::source::generated::shapes::parametric_path_base::ParametricPathBase::TYPE_KEY))
            .cloned()
    }
    pub(crate) fn control_size_with_participant(
        &mut self,
        size: Vec2D,
        participant: &mut LayoutParticipant,
    ) {
        let bounds = self.compute_intrinsic_bounds_with_participant(Some(&mut *participant));
        Self::set_participant_scale(bounds, size, participant);
        // The receiver that controls the size dirties the host transform.
    }

    fn set_participant_scale(
        bounds: Aabb,
        size: Vec2D,
        participant: &mut LayoutParticipant,
    ) -> bool {
        let (width, height) = (bounds.width(), bounds.height());
        let (sx, sy) = (
            if width > 0.0 { size.x / width } else { 1.0 },
            if height > 0.0 { size.y / height } else { 1.0 },
        );
        if sx != participant.host_scale_x() || sy != participant.host_scale_y() {
            participant.set_host_scale(sx, sy);
            true
        } else {
            false
        }
    }

    fn update_layout_scale(&mut self, size: Vec2D) {
        let Some(participant) = self.layout_participant() else {
            return;
        };
        let bounds = self.compute_intrinsic_bounds();
        let changed = participant
            .with_downcast_mut::<LayoutParticipant, _>(|participant| {
                Self::set_participant_scale(bounds, size, participant)
            })
            .unwrap_or(false);
        if changed {
            CoreCapabilities::world_transform_mark_dirty(self);
        }
    }
    pub fn add_child(&mut self, child: CoreHandle) {
        self.base.add_child(child.clone());
        if child.is_type_of(LayoutParticipant::TYPE_KEY) {
            self.cells.set_has_layout_participant();
        }
    }
    pub fn layout_participant(&self) -> Option<CoreHandle> {
        // Runtime children are fixed; WITH_RIVE_EDITOR's rescan is not a
        // tools-build behavior.
        if !self.cells.has_layout_participant() {
            return None;
        }
        self.base
            .children()
            .iter()
            .find(|child| {
                child.is_type_of(crate::mechanical_port::source::generated::layout::layout_participant_base::LayoutParticipantBase::TYPE_KEY)
            })
            .cloned()
    }
    fn set_drawable_flags(&mut self, value: u16) {
        if self.base.set_drawable_flags_value(value) {
            use crate::mechanical_port::source::generated::drawable_base::{
                DrawableBase, DrawableBaseCallbacks,
            };
            DrawableBaseCallbacks::notify_property_changed(
                self,
                DrawableBase::DRAWABLE_FLAGS_PROPERTY_KEY,
            );
        }
    }
    pub fn is_participating_in_layout(&self) -> bool {
        self.layout_participant().is_some()
    }
    pub fn has_layout_participant(&self) -> bool {
        // Runtime children are fixed; the upstream editor-only rescan is not
        // enabled by this runtime's tools configuration.
        self.cells.has_layout_participant()
    }
    pub fn layout_base_translation(&self, participant: &CoreHandle) -> Option<Vec2D> {
        // Intrinsic measurement may update this participant's cached bounds;
        // acquire its shared loan only after that measurement has completed.
        let intrinsic = self.compute_intrinsic_bounds();
        participant.with_downcast::<LayoutParticipant, _>(|participant| {
            Vec2D::new(
                participant.resolved_left() - intrinsic.left() * participant.host_scale_x(),
                participant.resolved_top() - intrinsic.top() * participant.host_scale_y(),
            )
        })
    }
    pub(crate) fn try_compose_world_transform_override(&mut self) -> bool {
        let Some(participant) = self.layout_participant() else {
            return false;
        };
        let Some(parent) = self.base.parent_transform_component() else {
            return false;
        };
        let Some((sx, sy)) = participant.with_downcast::<LayoutParticipant, _>(|participant| {
            (participant.host_scale_x(), participant.host_scale_y())
        }) else {
            return false;
        };
        let Some(translation) = self.layout_base_translation(&participant) else {
            return false;
        };
        let base = Mat2D::from_translation(translation);
        let Some(parent_world) = parent
            .with(|parent| {
                parent
                    .as_world_transform_component()
                    .map(|parent| parent.world_transform())
            })
            .flatten()
        else {
            return false;
        };
        let transform = self.base.transform();
        self.base
            .set_world_transform(parent_world * base * transform * Mat2D::from_scale(sx, sy));
        true
    }

    pub fn with_path_mut<R>(
        &self,
        kind: ShapePaintPathKind,
        f: impl FnOnce(&mut ShapePaintPath) -> R,
    ) -> R {
        self.path_composer.with_mut(|helper| {
            f(match kind {
                ShapePaintPathKind::Local => helper.local_path(),
                ShapePaintPathKind::LocalClockwise => helper.local_clockwise_path(),
                ShapePaintPathKind::World => helper.world_path(),
            })
        })
    }
    pub fn path_builder(&self) -> ComponentOccurrenceHandle {
        self.path_composer.occurrence()
    }
    pub fn path_composer_mut(&mut self) -> &RuntimePathComposerHandle {
        &self.path_composer
    }
}

impl Default for Shape {
    fn default() -> Self {
        Self::new()
    }
}
impl std::ops::Deref for Shape {
    type Target = ShapeBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl std::ops::DerefMut for Shape {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

#[cfg(test)]
mod path_deformer_virtual_tests {
    use super::*;
    use crate::mechanical_port::source::{
        bones::{skin::Skin, skinnable::SkinnableBehavior},
        core::CoreArena,
        generated::core_registry::CoreCapabilities,
        layout::n_sliced_node::NSlicedNode,
        math::mat2d::Mat2D,
        shapes::{
            points_path::PointsPath, straight_vertex::StraightVertex, vertex::VertexBehavior,
        },
    };
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn shape_measurement_dispatches_skinned_path_identity_to_real_deformer() {
        // The vertices represent already-skinned world coordinates. Upstream
        // PointsPath::pathTransform returns identity, even when the inherited
        // world transform is nonidentity. Exercise Shape's real pending-path
        // measurement caller and concrete NSlicedNode deformation machinery.
        for skinned in [false, true] {
            let arena = CoreArena::default();
            let seen = Rc::new(RefCell::new(Vec::new()));
            let capture = seen.clone();
            let mut deformer = NSlicedNode::new(Default::default());
            deformer.map_world_point = Box::new(move |point| {
                capture.borrow_mut().push(*point);
                point.x *= point.x;
            });
            let deformer = arena.insert(deformer);
            let mut path = PointsPath::default();
            if skinned {
                path.set_skin(arena.insert(Skin::default()));
            }
            path.as_world_transform_component_mut()
                .unwrap()
                .set_world_transform(Mat2D::new(1.0, 0.0, 0.0, 1.0, 10.0, 0.0));
            path.as_component_mut()
                .unwrap()
                // Shape::length uses Component::hasDirt's all-bits check.
                // Exercise the pending-build branch, not the cached raw path.
                .set_dirt(
                    ComponentDirt::PATH | ComponentDirt::WORLD_TRANSFORM | ComponentDirt::N_SLICER,
                );
            for x in [1.0, 3.0] {
                let mut vertex = StraightVertex::default();
                vertex.vertex_mut().base.set_x_value(x);
                path.add_runtime_straight_vertex(Rc::new(RefCell::new(vertex)));
            }
            assert!(!path.is_path_closed());
            let path = arena.insert(path);
            let mut shape = Shape::new();
            shape.cells.set_deformer(Some(deformer));
            shape.add_path(path);
            let length = shape.length();
            let expected_points = if skinned {
                [Vec2D::new(1.0, 0.0), Vec2D::new(3.0, 0.0)]
            } else {
                [Vec2D::new(11.0, 0.0), Vec2D::new(13.0, 0.0)]
            };
            assert_eq!(seen.borrow().as_slice(), expected_points.as_slice());
            assert_eq!(length, if skinned { 8.0 } else { 48.0 });
        }
    }
}
