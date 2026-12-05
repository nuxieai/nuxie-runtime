use crate::mechanical_port::source::{
    component::{Component, ComponentOccurrenceHandle},
    component_dirt::ComponentDirt,
    core::CoreHandle,
    layout::layout_participant::LayoutParticipant,
    math::{aabb::Aabb, mat2d::Mat2D},
    shapes::{
        paint::shape_paint_path::ShapePaintPath, path_flags::PathFlags, shape_cells::ShapeCells,
        shape_paint_container::ContainerCells,
    },
    world_transform_component::TransformCells,
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
pub struct RuntimePathComposerHandle(Rc<RefCell<PathComposer>>);

impl RuntimePathComposerHandle {
    pub fn new() -> Self {
        Self::for_shape(Rc::default(), Rc::default())
    }

    /// The composer of a Shape whose transform and paint container own these
    /// cells; the composer creates the ShapeCells they share.
    pub(crate) fn for_shape(transform: Rc<TransformCells>, paints: Rc<ContainerCells>) -> Self {
        Self(Rc::new_cyclic(|weak| {
            let occurrence = ComponentOccurrenceHandle::PathComposer(weak.clone());
            let mut component = Component::default();
            component.bind_runtime_occurrence(occurrence.clone());
            let cells = Rc::new(ShapeCells::new(
                transform,
                paints,
                component.share_dirt(),
                occurrence,
            ));
            RefCell::new(PathComposer {
                component,
                cells,
                local_path: ShapePaintPath::new(true),
                world_path: ShapePaintPath::new(false),
                local_clockwise_path: ShapePaintPath::new(true),
                local_inputs: Vec::new(),
                scratch_inputs: Vec::new(),
                reported_intrinsic_bounds: Aabb::default(),
                has_reported_intrinsic_bounds: false,
                built_local_flags: PathFlags::NONE,
                has_local_inputs: false,
            })
        }))
    }
    pub fn occurrence(&self) -> ComponentOccurrenceHandle {
        ComponentOccurrenceHandle::PathComposer(Rc::downgrade(&self.0))
    }
    pub fn with<R>(&self, f: impl FnOnce(&PathComposer) -> R) -> R {
        f(&self.0.borrow())
    }
    pub fn with_mut<R>(&self, f: impl FnOnce(&mut PathComposer) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
    pub fn bind_shape(&self, shape: CoreHandle) {
        self.0.borrow().cells.bind_shape(shape);
    }
    pub(crate) fn cells(&self) -> Rc<ShapeCells> {
        Rc::clone(&self.0.borrow().cells)
    }
    pub fn add_dependent(&self, dependent: impl Into<ComponentOccurrenceHandle>) {
        self.0.borrow_mut().component.add_dependent(dependent);
    }
    pub fn add_dirt_from_shape(
        &self,
        shape: &mut crate::mechanical_port::source::shapes::shape::Shape,
        value: ComponentDirt,
        recurse: bool,
    ) -> bool {
        let dirty = self.with_mut(|helper| helper.component.add_dirt_state(value));
        let Some(_) = dirty else {
            return false;
        };
        if self.with_mut(|helper| helper.dirty_shape()).is_some() {
            shape.path_changed();
        }
        let occurrence = self.occurrence();
        occurrence.notify_artboard();
        if recurse {
            for dependent in occurrence
                .with_component(Component::dependents_snapshot)
                .unwrap_or_default()
            {
                dependent.add_dirt_from_shape(shape, value, true);
            }
        }
        true
    }
    pub fn collapse_from_shape(
        &self,
        shape: &mut crate::mechanical_port::source::shapes::shape::Shape,
        value: bool,
    ) -> bool {
        if self
            .with_mut(|helper| helper.component.collapse_state(value))
            .is_none()
        {
            return false;
        }
        if self.with_mut(|helper| helper.dirty_shape()).is_some() {
            shape.path_changed();
        }
        self.occurrence().notify_artboard();
        self.with_mut(|helper| {
            helper.component.notify_collapse_changed();
            helper.component.update_collapsables();
        });
        true
    }
}
impl Default for RuntimePathComposerHandle {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct LocalPathInput {
    pub transform: Mat2D,
    pub geometry_version: u32,
    pub skipped: bool,
    pub linear_tolerance: f32,
    pub translation_tolerance: f32,
}

impl LocalPathInput {
    pub fn matches(&self, other: &Self) -> bool {
        if self.geometry_version != other.geometry_version || self.skipped != other.skipped {
            return false;
        }
        for i in 0..4 {
            if (self.transform[i] - other.transform[i]).abs() > other.linear_tolerance {
                return false;
            }
        }
        (self.transform[4] - other.transform[4]).abs() <= other.translation_tolerance
            && (self.transform[5] - other.transform[5]).abs() <= other.translation_tolerance
    }
}

/// The composer's judgment that local paths built from `built` still stand for
/// the inputs `now`: one input per path, each within the tolerance `now`
/// carries. The only place that judgment is written; the composer's skip and
/// the set-later oracle both ask it.
pub(crate) fn local_inputs_unchanged(built: &[LocalPathInput], now: &[LocalPathInput]) -> bool {
    built.len() == now.len() && built.iter().zip(now).all(|(built, now)| built.matches(now))
}

/// A composer's local paths as the set-later oracle sees them
/// (`PathComposer::local_build`).
#[cfg(test)]
pub(crate) struct LocalBuild {
    /// The inputs the local paths were last built from, if ever built.
    pub(crate) built: Option<Vec<LocalPathInput>>,
    /// The inputs they would be built from now.
    pub(crate) now: Vec<LocalPathInput>,
    pub(crate) local: Vec<crate::mechanical_port::source::math::vec2d::Vec2D>,
    pub(crate) local_verbs: Vec<crate::mechanical_port::source::math::path_types::PathVerb>,
    pub(crate) clockwise: Vec<crate::mechanical_port::source::math::vec2d::Vec2D>,
    pub(crate) clockwise_verbs: Vec<crate::mechanical_port::source::math::path_types::PathVerb>,
}

pub struct PathComposer {
    pub component: Component,
    // Shared with its Shape and the paths: the shape link and this
    // composer's deferred/notified gates.
    cells: Rc<ShapeCells>,
    local_path: ShapePaintPath,
    world_path: ShapePaintPath,
    local_clockwise_path: ShapePaintPath,
    local_inputs: Vec<LocalPathInput>,
    scratch_inputs: Vec<LocalPathInput>,
    reported_intrinsic_bounds: Aabb,
    has_reported_intrinsic_bounds: bool,
    built_local_flags: PathFlags,
    has_local_inputs: bool,
}

impl PathComposer {
    /// Compare to the bounds last reported to layout, not the previous frame,
    /// so tolerated round-trip drift cannot accumulate.
    pub fn intrinsic_bounds_changed(&mut self) -> bool {
        fn moved_past_ulps(a: f32, b: f32) -> bool {
            // std::max retains its first operand for unordered comparisons.
            let mut magnitude = 1.0_f32;
            if magnitude < a.abs() {
                magnitude = a.abs();
            }
            if magnitude < b.abs() {
                magnitude = b.abs();
            }
            (a - b).abs() > (16.0 * f32::EPSILON) * magnitude
        }
        let bounds = self
            .shape()
            .with(|object| {
                let shape = object.as_shape().expect("PathComposer Shape");
                // Collapsing a path can change measured bounds without dropping
                // the participant's memoized host bounds. Always measure fresh.
                if let Some(participant) = shape.layout_participant() {
                    participant.with_downcast_mut::<LayoutParticipant, _>(
                        LayoutParticipant::invalidate_host_bounds,
                    );
                }
                shape.compute_intrinsic_bounds()
            })
            .expect("live PathComposer Shape");
        let last = self.reported_intrinsic_bounds;
        let changed = !self.has_reported_intrinsic_bounds
            || moved_past_ulps(bounds.min_x, last.min_x)
            || moved_past_ulps(bounds.min_y, last.min_y)
            || moved_past_ulps(bounds.max_x, last.max_x)
            || moved_past_ulps(bounds.max_y, last.max_y);
        if changed {
            self.reported_intrinsic_bounds = bounds;
            self.has_reported_intrinsic_bounds = true;
        }
        changed
    }
    pub fn local_inputs_changed(&mut self) -> bool {
        let local_flags = self.cells.path_flags() & (PathFlags::LOCAL | PathFlags::LOCAL_CLOCKWISE);
        let mut now = std::mem::take(&mut self.scratch_inputs);
        self.current_local_inputs(&mut now);
        let changed = !self.has_local_inputs
            || !(local_flags & !self.built_local_flags).is_empty()
            || !local_inputs_unchanged(&self.local_inputs, &now);
        if changed {
            // Compare future frames to the inputs actually used for the build,
            // never to a running snapshot that would accumulate tolerated drift.
            self.local_inputs.clone_from(&now);
            self.has_local_inputs = true;
            self.built_local_flags = local_flags;
        }
        self.scratch_inputs = now;
        changed
    }

    /// The inputs the local paths would be built from now, one per path, into
    /// `out` (PathComposer::localInputsChanged, src/shapes/path_composer.cpp:50-91).
    fn current_local_inputs(&self, out: &mut Vec<LocalPathInput>) {
        // Preserve std::max's operand selection, including unordered values.
        fn source_max(a: f32, b: f32) -> f32 {
            if a < b { b } else { a }
        }
        fn linear_magnitude(transform: Mat2D) -> f32 {
            source_max(
                source_max(
                    source_max(transform[0].abs(), transform[1].abs()),
                    transform[2].abs(),
                ),
                transform[3].abs(),
            )
        }
        assert!(self.shape().is_occupied(), "live PathComposer Shape");
        let paths = self.cells.paths();
        let world = self.cells.world();
        let inverse = world.invert_or_identity();
        const ULPS: f32 = 16.0 * f32::EPSILON;
        let inverse_linear = linear_magnitude(inverse);
        let inverse_translation = source_max(inverse[4].abs(), inverse[5].abs());
        out.clear();
        out.reserve(paths.len());
        for path in paths.iter() {
            let path = &path.cells;
            let path_world = path.path_transform();
            let path_linear = linear_magnitude(path_world);
            let path_translation = source_max(path_world[4].abs(), path_world[5].abs());
            out.push(LocalPathInput {
                transform: inverse * path_world,
                geometry_version: path.geometry_version(),
                skipped: path.is_hidden() || path.is_collapsed(),
                linear_tolerance: ULPS * source_max(1.0, inverse_linear * path_linear),
                translation_tolerance: ULPS
                    * source_max(1.0, inverse_linear * path_translation + inverse_translation),
            });
        }
    }

    /// What the local paths were built from, what they would be built from
    /// now, and their points, for the set-later oracle (UNIV-7695).
    #[cfg(test)]
    pub(crate) fn local_build(&self) -> LocalBuild {
        let mut now = Vec::new();
        self.current_local_inputs(&mut now);
        LocalBuild {
            built: self.has_local_inputs.then(|| self.local_inputs.clone()),
            now,
            local: self.local_path.raw_path().points().to_vec(),
            local_verbs: self.local_path.raw_path().verbs().to_vec(),
            clockwise: self.local_clockwise_path.raw_path().points().to_vec(),
            clockwise_verbs: self.local_clockwise_path.raw_path().verbs().to_vec(),
        }
    }
    pub fn shape(&self) -> CoreHandle {
        self.cells.shape().expect("arena-installed Shape")
    }
    pub(crate) fn cells_ref(&self) -> &Rc<ShapeCells> {
        &self.cells
    }

    pub(crate) fn dirty_shape(&mut self) -> Option<CoreHandle> {
        if !self.cells.composer_deferred() || self.cells.composer_notified() {
            return None;
        }
        self.cells.set_composer_notified(true);
        Some(self.shape())
    }

    /// Shape adds itself before this tail, while it already has its own mutable
    /// borrow. The remaining path edges require no reborrow of that Shape slot.
    pub(crate) fn build_path_dependencies(&mut self, paths: &[CoreHandle]) {
        let dependent = self
            .component
            .occurrence_handle()
            .expect("PathComposer occurrence");
        for path in paths {
            path.with_mut(|path| {
                path.as_component_mut()
                    .expect("Shape path Component")
                    .add_dependent(dependent.clone());
            });
        }
    }

    pub fn update(&mut self, value: ComponentDirt) -> Option<(CoreHandle, bool)> {
        self.cells.set_composer_notified(false);
        if !value.intersects(ComponentDirt::PATH | ComponentDirt::N_SLICER) {
            return None;
        }
        let shape_handle = self.shape();
        assert!(shape_handle.is_occupied(), "live PathComposer Shape");
        if self.cells.can_defer_path_update() {
            self.cells.set_composer_deferred(true);
            return None;
        }
        // Shape::isFlagged three times over the same paint aggregate.
        let flags = self.cells.path_flags();
        let local = !(flags & PathFlags::LOCAL).is_empty();
        let clockwise = !(flags & PathFlags::LOCAL_CLOCKWISE).is_empty();
        let world = !(flags & PathFlags::WORLD).is_empty();
        let transform = self.cells.world();
        let paths = self.cells.paths();
        self.cells.set_composer_deferred(false);
        let rebuild_local = (local || clockwise) && self.local_inputs_changed();
        if local && rebuild_local {
            self.local_path.rewind();
            let inverse = transform.invert_or_identity();
            for path in paths.iter() {
                let cells = &path.cells;
                if path.handle.is_occupied() && !cells.is_hidden() && !cells.is_collapsed() {
                    self.local_path
                        .add_path(&cells.raw_path(), Some(&(inverse * cells.path_transform())));
                }
            }
        }
        if clockwise && rebuild_local {
            self.local_clockwise_path.rewind();
            let inverse = transform.invert_or_identity();
            for path in paths.iter() {
                path.handle.with_mut(|object| {
                    let path = object.as_path().expect("Shape path");
                    if path.is_hidden() || path.is_collapsed() {
                        return;
                    }
                    let path_transform = object
                        .as_points_path()
                        .map(|points| points.path_transform())
                        .unwrap_or_else(|| path.path_transform());
                    let local_transform = inverse * path_transform;
                    let not_clockwise = object.as_points_path_mut().is_some_and(|points| {
                        local_transform.determinant() * (points.winding() as f32) < 0.0
                    });
                    let path = object.as_path().expect("Shape path");
                    if not_clockwise != path.is_hole() {
                        self.local_clockwise_path
                            .add_path_backwards(&path.raw_path(), Some(&local_transform));
                    } else {
                        self.local_clockwise_path
                            .add_path(&path.raw_path(), Some(&local_transform));
                    }
                });
            }
        }
        if world {
            self.world_path.rewind();
            for path in paths.iter() {
                let cells = &path.cells;
                if path.handle.is_occupied() && !cells.is_hidden() && !cells.is_collapsed() {
                    self.world_path
                        .add_path(&cells.raw_path(), Some(&cells.path_transform()));
                }
            }
        }
        let has_participant = self.cells.has_layout_participant();
        let measured_geometry_changed = !has_participant || self.intrinsic_bounds_changed();
        // Carry the source's bounds-dirt choice across the existing Rust
        // borrow handoff; notifying layout can recursively touch the composer.
        Some((shape_handle, measured_geometry_changed))
    }

    pub fn local_path(&mut self) -> &mut ShapePaintPath {
        &mut self.local_path
    }
    pub fn world_path(&mut self) -> &mut ShapePaintPath {
        &mut self.world_path
    }
    pub fn local_clockwise_path(&mut self) -> &mut ShapePaintPath {
        &mut self.local_clockwise_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mechanical_port::source::{core::CoreArena, shapes::shape::Shape};

    #[test]
    fn deferred_update_preserves_one_notification_per_update() {
        let arena = CoreArena::default();
        let shape = arena.insert(Shape::default());
        assert!(
            shape
                .with_downcast::<Shape, _>(Shape::can_defer_path_update)
                .unwrap()
        );
        let composer = RuntimePathComposerHandle::new();
        composer.bind_shape(shape.clone());
        composer.with_mut(|composer| {
            assert!(composer.update(ComponentDirt::PATH).is_none());
            assert!(composer.cells.composer_deferred());
            assert!(!composer.cells.composer_notified());
            assert_eq!(composer.dirty_shape(), Some(shape.clone()));
            assert!(composer.dirty_shape().is_none());
            assert!(composer.update(ComponentDirt::N_SLICER).is_none());
            assert!(composer.cells.composer_deferred());
            assert!(!composer.cells.composer_notified());
            assert_eq!(composer.dirty_shape(), Some(shape));
            assert!(composer.dirty_shape().is_none());
        });
    }
}
