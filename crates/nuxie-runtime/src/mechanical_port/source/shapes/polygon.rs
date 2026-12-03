use crate::mechanical_port::source::{
    component::{ComponentDirt, has_dirt},
    generated::shapes::polygon_base::PolygonBase,
    math::math_types,
    shapes::straight_vertex::StraightVertex,
};
#[derive(Default)]
pub struct PolygonState {
    pub vertices: Vec<Rc<RefCell<StraightVertex>>>,
}
impl std::ops::Deref for Polygon {
    type Target = PolygonBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for Polygon {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

crate::mechanical_port::source::transform_component::impl_transform_update!(
    Polygon,
    |owner, dirt| {
        if dirt.contains(ComponentDirt::PATH) {
            owner.with_downcast_mut::<Self, _>(|object| object.update_before_path_super(dirt));
        }
        crate::mechanical_port::source::shapes::path::Path::update_occurrence::<Self>(owner, dirt);
    },
    crate::mechanical_port::source::transform_component::update_local_transform::<Self>,
    crate::mechanical_port::source::node::Node::update_world_transform_occurrence::<Self>,
    crate::mechanical_port::source::transform_component::compose_world_transform::<Self>,
    crate::mechanical_port::source::transform_component::update_constraints_super::<Self>
);

impl Polygon {
    pub const TYPE_KEY: u16 = PolygonBase::TYPE_KEY;
}

/// Our layer (UNIV-7740): the most points a polygon or a star is built with.
/// A count past it, from a file or a command alike, is held at it; upstream
/// builds whatever count it is given.
///
/// What reads the count: each path build makes one shared vertex per point
/// (two per point for a star), keeps them in the path's vertex list, and
/// writes a line per vertex (and a cubic per vertex with a corner radius)
/// into the raw path, which the renderer copies and tessellates. So memory
/// and work per build grow with the count and nothing else bounds it:
/// `u32::MAX` points ran a test process past 8 GB before it drew. The GPU
/// renderer also drops a single path whose tessellation needs more than
/// 2048 x 2048 vertices in one flush (`clipAndPushDraw`, "too complex"),
/// which a thick round-joined star reaches at a few tens of thousands of
/// points.
///
/// Why 4096: past it, more points no longer change a drawn pixel. A regular
/// polygon with n points strays from its ellipse by at most
/// r * (1 - cos(pi / n)); at n = 4096 that is under 0.005 px for a radius
/// of 16384 px, the largest texture a GPU renderer draws into. 4096 is the
/// smallest power of two under 0.01 px there (2843 points would do). A
/// star at the limit is 8192 vertices, a few hundred KB and well inside one
/// flush's tessellation.
pub const MAX_POINTS: u32 = 4096;

/// The point count a polygon or a star is built with: `points`, held at
/// `MAX_POINTS`.
pub fn held_points(points: u32) -> u32 {
    points.min(MAX_POINTS)
}

pub struct Polygon {
    pub base: PolygonBase,
    pub polygon: PolygonState,
}
impl Polygon {
    pub fn new(base: PolygonBase) -> Self {
        Self {
            base,
            polygon: PolygonState::default(),
        }
    }
    pub fn corner_radius_changed(&mut self) {
        self.base.mark_path_dirty(true);
    }
    pub fn points_changed(&mut self) {
        self.base.mark_path_dirty(true);
    }
    pub fn vertex_count(&self) -> usize {
        held_points(self.base.points()) as usize
    }
    pub fn build_polygon(&mut self) {
        let half_width = self.base.width() / 2.0;
        let half_height = self.base.height() / 2.0;
        let ox = -self.base.origin_x() * self.base.width() + half_width;
        let oy = -self.base.origin_y() * self.base.height() + half_height;
        let mut angle = -math_types::PI / 2.0;
        let increment = 2.0 * math_types::PI / held_points(self.base.points()) as f32;
        for vertex in &self.polygon.vertices {
            let mut vertex = vertex.borrow_mut();
            vertex.set_x(ox + angle.cos() * half_width);
            vertex.set_y(oy + angle.sin() * half_height);
            vertex.set_radius(self.base.corner_radius());
            angle += increment;
        }
    }
    pub(crate) fn update_before_path_super(&mut self, value: ComponentDirt) {
        if has_dirt(value, ComponentDirt::PATH) {
            let count = self.vertex_count();
            if self.polygon.vertices.len() != count {
                self.polygon
                    .vertices
                    .resize_with(count, || Rc::new(RefCell::new(StraightVertex::default())));
                self.base.clear_vertices();
                for vertex in &self.polygon.vertices {
                    self.base.add_runtime_straight_vertex(vertex.clone());
                }
            }
            self.build_polygon();
        }
    }
}
use std::{cell::RefCell, rc::Rc};

impl Default for Polygon {
    fn default() -> Self {
        Self::new(PolygonBase::default())
    }
}
