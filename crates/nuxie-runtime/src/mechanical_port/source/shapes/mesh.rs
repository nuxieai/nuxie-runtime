use crate::mechanical_port::source::{
    bones::{
        skin::Skin,
        skinnable::{Skinnable, SkinnableBehavior},
    },
    component::{ComponentDirt, has_dirt},
    core::CoreHandle,
    core::binary_reader::BinaryReader,
    core_context::CoreContext,
    generated::shapes::mesh_base::MeshBase,
    math::{hit_test::HitTester, mat2d::Mat2D, vec2d::Vec2D},
    shapes::{
        image::Image,
        mesh_drawable::{MeshDrawable, MeshDrawableState, RuntimeRenderBufferHandle},
        mesh_host::MeshHost,
        mesh_vertex::MeshVertex,
        vertex::VertexBehavior,
    },
    status_code::StatusCode,
};
use nuxie_render_api::{
    BlendMode, ImageSampler, RenderBufferFlags, RenderBufferType, RenderImage, Renderer,
};
use std::{cell::RefCell, rc::Rc, sync::Arc};

#[derive(Default)]
pub struct IndexBuffer(pub Vec<u16>);

impl std::ops::Deref for Mesh {
    type Target = MeshBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for Mesh {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

impl Mesh {
    pub const TYPE_KEY: u16 = MeshBase::TYPE_KEY;
}

pub struct Mesh {
    pub base: MeshBase,
    pub skinnable: Skinnable,
    vertex_render_buffer_dirty: bool,
    index_buffer: Option<Arc<IndexBuffer>>,
    vertices: Vec<CoreHandle>,
    mesh: MeshDrawableState,
}

impl Default for Mesh {
    fn default() -> Self {
        Self {
            base: MeshBase::default(),
            skinnable: Skinnable::default(),
            vertex_render_buffer_dirty: true,
            index_buffer: None,
            vertices: Vec::new(),
            mesh: MeshDrawableState::default(),
        }
    }
}

impl SkinnableBehavior for Mesh {
    fn skinnable(&self) -> &Skinnable {
        &self.skinnable
    }

    fn skinnable_mut(&mut self) -> &mut Skinnable {
        &mut self.skinnable
    }

    fn mark_skin_dirty(&mut self) {
        Mesh::mark_skin_dirty(self);
    }
}

impl Mesh {
    /// The CPU positions and topology consumed by draw(), in artboard space.
    /// Skinned positions already contain their world deformation.
    pub(crate) fn rendered_triangles(&self) -> Option<Vec<[Vec2D; 3]>> {
        let transform = if self.skin().is_none() {
            let parent = self.base.parent_handle()?;
            MeshHost::from_handle(Some(parent.clone()))
                .map(|host| host.world_transform())
                .or_else(|| {
                    parent
                        .with(|parent| {
                            parent
                                .as_world_transform_component()
                                .map(|parent| parent.world_transform())
                        })
                        .flatten()
                })?
        } else {
            Mat2D::identity()
        };
        let positions = self
            .vertices
            .iter()
            .map(|vertex| {
                vertex
                    .with(|vertex| {
                        vertex
                            .as_vertex_behavior()
                            .map(VertexBehavior::render_translation)
                    })
                    .flatten()
                    .map(|point| transform * point)
            })
            .collect::<Option<Vec<_>>>()?;
        let indices = self.index_buffer.as_ref()?;
        if indices.0.len() % 3 != 0 {
            return None;
        }
        indices
            .0
            .chunks_exact(3)
            .map(|triangle| {
                Some([
                    *positions.get(usize::from(triangle[0]))?,
                    *positions.get(usize::from(triangle[1]))?,
                    *positions.get(usize::from(triangle[2]))?,
                ])
            })
            .collect()
    }

    fn has_triangles(&self) -> bool {
        let Some(indices) = self.index_buffer.as_ref() else {
            return false;
        };
        if indices.0.len() % 3 != 0 {
            return false;
        }
        // Editor meshes can skip on_added_clean's index validation.
        #[cfg(feature = "editor")]
        if indices
            .0
            .iter()
            .any(|&index| usize::from(index) >= self.vertices.len())
        {
            return false;
        }
        true
    }

    fn draw_transform(&self) -> Option<Mat2D> {
        if self.skin().is_some() {
            return Some(Mat2D::identity());
        }
        let parent = self.base.parent_handle()?;
        MeshHost::from_handle(Some(parent.clone()))
            .map(|host| host.world_transform())
            .or_else(|| {
                parent
                    .with(|parent| {
                        parent
                            .as_world_transform_component()
                            .map(|parent| parent.world_transform())
                    })
                    .flatten()
            })
    }

    fn render_positions(&self) -> Vec<Vec2D> {
        self.vertices
            .iter()
            .map(|vertex| {
                vertex
                    .with(|vertex| {
                        vertex
                            .as_vertex_behavior()
                            .map(VertexBehavior::render_translation)
                    })
                    .flatten()
                    .expect("live mesh vertex")
            })
            .collect()
    }

    fn uvs(&self) -> Vec<Vec2D> {
        self.vertices
            .iter()
            .map(|vertex| {
                vertex
                    .with(|vertex| {
                        vertex
                            .as_mesh_vertex()
                            .map(|vertex| Vec2D::new(vertex.base.u(), vertex.base.v()))
                    })
                    .flatten()
                    .expect("live mesh vertex")
            })
            .collect()
    }

    pub fn hit_test(&self, position: Vec2D) -> bool {
        if !self.has_triangles() {
            return false;
        }
        let Some(world) = self.draw_transform() else {
            return false;
        };
        self.hit_test_with_host_transform(position, world)
    }

    /// Query under a host borrow using its snapshotted draw transform.
    /// Skinned vertices already contain their world deformation.
    pub fn hit_test_with_host_transform(&self, position: Vec2D, world: Mat2D) -> bool {
        let world = if self.skin().is_some() {
            Mat2D::identity()
        } else {
            world
        };
        let mut inverse_world = Mat2D::identity();
        if !self.has_triangles() || !world.invert(&mut inverse_world) {
            return false;
        }
        HitTester::test_mesh_point(
            inverse_world * position,
            &self.render_positions(),
            &self.index_buffer.as_ref().unwrap().0,
        )
    }

    pub fn uv_at(
        &self,
        position: Vec2D,
        uv: &mut Vec2D,
        inside: &mut bool,
        mut to_uv: Option<&mut Mat2D>,
    ) -> bool {
        let mut inverse_world = Mat2D::identity();
        if !self.has_triangles()
            || !self
                .draw_transform()
                .is_some_and(|world| world.invert(&mut inverse_world))
        {
            return false;
        }
        if !HitTester::map_mesh(
            inverse_world * position,
            &self.render_positions(),
            &self.uvs(),
            &self.index_buffer.as_ref().unwrap().0,
            uv,
            inside,
            to_uv.as_deref_mut(),
        ) {
            return false;
        }
        if let Some(to_uv) = to_uv {
            *to_uv = *to_uv * inverse_world;
        }
        true
    }

    fn local_position_at_uv(&self, uv: Vec2D, local: &mut Vec2D) -> bool {
        if !self.has_triangles() {
            return false;
        }
        let mut inside = false;
        HitTester::map_mesh(
            uv,
            &self.uvs(),
            &self.render_positions(),
            &self.index_buffer.as_ref().unwrap().0,
            local,
            &mut inside,
            None,
        )
    }

    pub fn position_at_uv(&self, uv: Vec2D, position: &mut Vec2D) -> bool {
        let mut local = Vec2D::default();
        if !self.local_position_at_uv(uv, &mut local) {
            return false;
        }
        let Some(world) = self.draw_transform() else {
            return false;
        };
        *position = world * local;
        true
    }

    /// The supplied matrix is the host's draw transform. Skinned vertices
    /// are already in world space and therefore use the identity instead.
    pub fn position_at_uv_with_host_transform(
        &self,
        uv: Vec2D,
        position: &mut Vec2D,
        world: Mat2D,
    ) -> bool {
        let mut local = Vec2D::default();
        if !self.local_position_at_uv(uv, &mut local) {
            return false;
        }
        let world = if self.skin().is_some() {
            Mat2D::identity()
        } else {
            world
        };
        *position = world * local;
        true
    }

    pub fn clone_definition(&self) -> Self {
        let mut twin = Self::default();
        let mut base = std::mem::take(&mut twin.base.base);
        base.copy(&self.base.base, &mut twin);
        twin.base.base = base;
        twin.index_buffer = self.index_buffer.clone();
        twin.vertex_render_buffer_dirty = true;
        twin.mesh.uv_render_buffer = self.mesh.uv_render_buffer.clone();
        twin.mesh.index_render_buffer = self.mesh.index_render_buffer.clone();
        twin
    }
    pub fn mark_drawable_dirty(&mut self) {
        if let Some(skin) = self.skin() {
            skin.with_mut(|object| {
                if std::any::Any::type_id(&*object) == std::any::TypeId::of::<Skin>() {
                    object
                        .as_any_mut()
                        .downcast_mut::<Skin>()
                        .expect("Skin")
                        .add_dirt_from_mesh(self);
                } else if let Some(component) = object.as_component_mut() {
                    // Retain the established custom projection contract.
                    component.add_dirt(ComponentDirt::SKIN, false);
                }
            });
        }
        self.base.add_dirt(ComponentDirt::VERTICES, false);
    }
    pub fn add_vertex(&mut self, vertex: CoreHandle) {
        self.vertices.push(vertex);
    }

    pub fn on_added_dirty(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let result = self.base.on_added_dirty(context);
        if result != StatusCode::Ok {
            return result;
        }
        let (Some(image), Some(this)) = (self.base.parent_handle(), self.base.handle()) else {
            return StatusCode::MissingObject;
        };
        let Some(host) = MeshHost::from_handle(Some(image)) else {
            return StatusCode::MissingObject;
        };
        host.set_mesh(Some(this));
        StatusCode::Ok
    }

    pub fn on_added_clean(&mut self, context: &mut dyn CoreContext) -> StatusCode {
        let Some(indices) = self.index_buffer.as_ref() else {
            return StatusCode::InvalidObject;
        };
        if indices
            .0
            .iter()
            .any(|index| *index as usize >= self.vertices.len())
        {
            return StatusCode::InvalidObject;
        }
        self.base.on_added_clean(context)
    }

    pub fn decode_triangle_index_bytes(&mut self, value: &[u8]) {
        let mut indices = Vec::new();
        let mut reader = BinaryReader::new(value);
        while !reader.reached_end() {
            indices.push(reader.read_var_uint_as::<u16>());
        }
        self.index_buffer = Some(Arc::new(IndexBuffer(indices)));
    }

    pub fn copy_triangle_index_bytes(&mut self, object: &MeshBase) {
        self.index_buffer = object
            .handle()
            .and_then(|owner| owner.with_downcast::<Mesh, _>(|owner| owner.index_buffer.clone()))
            .flatten();
    }

    pub fn mark_skin_dirty(&mut self) {
        self.base.add_dirt(ComponentDirt::VERTICES, false);
    }

    pub fn on_asset_loaded(&mut self, render_image: Option<&dyn RenderImage>) {
        let uv_transform = render_image
            .map(RenderImage::uv_transform)
            .unwrap_or(nuxie_render_api::Mat2D::IDENTITY);
        let Some(factory) = self
            .base
            .with_artboard(|artboard| artboard.factory())
            .flatten()
        else {
            return;
        };
        self.vertex_render_buffer_dirty = true;
        self.mesh.vertex_render_buffer =
            Some(Rc::new(RefCell::new(factory.with_factory_mut(|factory| {
                factory.make_render_buffer(
                    RenderBufferType::Vertex,
                    RenderBufferFlags::None,
                    self.vertices.len() * std::mem::size_of::<Vec2D>(),
                )
            }))));
        self.build_uv_and_index_buffers(uv_transform);
    }

    pub fn uv_transform_changed(&mut self, transform: nuxie_render_api::Mat2D) {
        self.build_uv_and_index_buffers(transform);
    }

    fn build_uv_and_index_buffers(&mut self, uv_transform: nuxie_render_api::Mat2D) {
        let Some(factory) = self.base.with_artboard(|a| a.factory()).flatten() else {
            return;
        };
        self.mesh.uv_render_buffer =
            Some(Rc::new(RefCell::new(factory.with_factory_mut(|factory| {
                factory.make_render_buffer(
                    RenderBufferType::Vertex,
                    RenderBufferFlags::MappedOnceAtInitialization,
                    self.vertices.len() * std::mem::size_of::<Vec2D>(),
                )
            }))));
        if let Some(buffer) = self.mesh.uv_render_buffer.as_ref() {
            let mut buffer = buffer.borrow_mut();
            {
                let mapped = buffer.map_mut();
                for (output, vertex) in mapped.chunks_exact_mut(8).zip(&self.vertices) {
                    if let Some(uv) = vertex
                        .with(|vertex| {
                            vertex.as_mesh_vertex().map(|vertex| {
                                let uv = uv_transform.transform_point(
                                    nuxie_render_api::Vec2D::new(vertex.base.u(), vertex.base.v()),
                                );
                                Vec2D::new(uv.x, uv.y)
                            })
                        })
                        .flatten()
                    {
                        output[..4].copy_from_slice(&uv.x.to_ne_bytes());
                        output[4..].copy_from_slice(&uv.y.to_ne_bytes());
                    }
                }
            }
            buffer.unmap();
        }
        if let Some(indices) = self.index_buffer.as_ref() {
            self.mesh.index_render_buffer =
                Some(Rc::new(RefCell::new(factory.with_factory_mut(|factory| {
                    factory.make_render_buffer(
                        RenderBufferType::Index,
                        RenderBufferFlags::MappedOnceAtInitialization,
                        indices.0.len() * std::mem::size_of::<u16>(),
                    )
                }))));
            if let Some(buffer) = self.mesh.index_render_buffer.as_ref() {
                let mut buffer = buffer.borrow_mut();
                {
                    let mapped = buffer.map_mut();
                    for (output, index) in mapped.chunks_exact_mut(2).zip(&indices.0) {
                        output.copy_from_slice(&index.to_ne_bytes());
                    }
                }
                buffer.unmap();
            }
        }
    }

    pub fn build_dependencies(&mut self) {
        self.base.build_dependencies();
        let Some(this) = self.base.handle() else {
            return;
        };
        if let Some(skin) = self.skin() {
            skin.with_mut(|skin| {
                if let Some(skin) = skin.as_component_mut() {
                    skin.add_dependent(this.clone());
                }
            });
        }
        if let Some(parent) = self.base.parent_handle() {
            parent.with_mut(|parent| {
                if let Some(parent) = parent.as_component_mut() {
                    parent.add_dependent(this);
                }
            });
        }
    }

    pub fn update(&mut self, value: ComponentDirt) {
        if has_dirt(value, ComponentDirt::VERTICES) {
            if let Some(skin) = self.skin() {
                skin.with_downcast::<Skin, _>(|skin| skin.deform(&self.vertices));
            }
            self.vertex_render_buffer_dirty = true;
        }
        self.base.update(value);
    }

    pub fn draw(
        &mut self,
        renderer: &mut dyn Renderer,
        image: &dyn RenderImage,
        sampler: ImageSampler,
        blend_mode: BlendMode,
        opacity: f32,
        additiveness: f32,
    ) {
        if self.vertex_render_buffer_dirty
            && self.mesh.vertex_render_buffer.is_none()
            && !self.vertices.is_empty()
        {
            let factory = self
                .base
                .with_artboard(|artboard| artboard.factory())
                .flatten()
                .expect("Mesh renderer factory");
            self.mesh.vertex_render_buffer =
                Some(Rc::new(RefCell::new(factory.with_factory_mut(|factory| {
                    factory.make_render_buffer(
                        RenderBufferType::Vertex,
                        RenderBufferFlags::None,
                        self.vertices.len() * std::mem::size_of::<Vec2D>(),
                    )
                }))));
        }
        if self.vertex_render_buffer_dirty {
            if let Some(buffer) = self.mesh.vertex_render_buffer.as_ref() {
                let mut buffer = buffer.borrow_mut();
                {
                    let mapped = buffer.map_mut();
                    for (output, vertex) in mapped.chunks_exact_mut(8).zip(&self.vertices) {
                        if let Some(position) = vertex
                            .with(|vertex| {
                                vertex
                                    .as_vertex_behavior()
                                    .map(VertexBehavior::render_translation)
                            })
                            .flatten()
                        {
                            output[..4].copy_from_slice(&position.x.to_ne_bytes());
                            output[4..].copy_from_slice(&position.y.to_ne_bytes());
                        }
                    }
                }
                buffer.unmap();
                self.vertex_render_buffer_dirty = false;
            }
        }
        if self.skin().is_none() {
            if let Some(parent) = self.base.parent_handle() {
                let transform = MeshHost::from_handle(Some(parent.clone()))
                    .map(|host| nuxie_render_api::Mat2D(*host.world_transform().values()))
                    .or_else(|| {
                        parent
                            .with(|parent| {
                                parent.as_world_transform_component().map(|parent| {
                                    nuxie_render_api::Mat2D(*parent.world_transform().values())
                                })
                            })
                            .flatten()
                    });
                if let Some(transform) = transform {
                    renderer.transform(transform);
                }
            }
        }
        let vertex = self
            .mesh
            .vertex_render_buffer
            .as_ref()
            .map(|buffer| buffer.borrow());
        let uv = self
            .mesh
            .uv_render_buffer
            .as_ref()
            .map(|buffer| buffer.borrow());
        let index = self
            .mesh
            .index_render_buffer
            .as_ref()
            .map(|buffer| buffer.borrow());
        renderer.draw_image_mesh_with_additiveness(
            Some(image),
            sampler,
            vertex.as_deref().map(Box::as_ref),
            uv.as_deref().map(Box::as_ref),
            index.as_deref().map(Box::as_ref),
            self.vertices.len() as u32,
            self.index_buffer.as_ref().unwrap().0.len() as u32,
            blend_mode,
            opacity,
            additiveness,
        );
    }
}

impl MeshDrawable for Mesh {
    fn hit_test(&self, position: Vec2D) -> bool {
        Self::hit_test(self, position)
    }
    fn uv_at(
        &self,
        position: Vec2D,
        uv: &mut Vec2D,
        inside: &mut bool,
        to_uv: Option<&mut Mat2D>,
    ) -> bool {
        Self::uv_at(self, position, uv, inside, to_uv)
    }
    fn position_at_uv(&self, uv: Vec2D, position: &mut Vec2D) -> bool {
        Self::position_at_uv(self, uv, position)
    }
    fn uv_transform_changed(&mut self, transform: nuxie_render_api::Mat2D) {
        Mesh::uv_transform_changed(self, transform);
    }
    fn mesh_state(&mut self) -> &mut MeshDrawableState {
        &mut self.mesh
    }

    fn on_asset_loaded(&mut self, image: &dyn RenderImage) {
        Mesh::on_asset_loaded(self, Some(image));
    }

    fn draw(
        &mut self,
        renderer: &mut dyn Renderer,
        image: &dyn RenderImage,
        sampler: ImageSampler,
        blend_mode: BlendMode,
        opacity: f32,
        additiveness: f32,
    ) {
        Mesh::draw(
            self,
            renderer,
            image,
            sampler,
            blend_mode,
            opacity,
            additiveness,
        );
    }
}

#[cfg(test)]
mod source_owner_tests {
    use super::*;
    use crate::source::{core::CoreArena, node::Node};
    use nuxie_render_api::{Factory, NullFactory, NullRenderer};

    #[derive(Clone)]
    struct TestImage(Rc<()>, nuxie_render_api::RenderImageSizeState);
    impl RenderImage for TestImage {
        fn image_size_state(&self) -> &nuxie_render_api::RenderImageSizeState {
            &self.1
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn retain_image(&self) -> Rc<dyn RenderImage> {
            Rc::new(self.clone())
        }
        fn image_identity(&self) -> usize {
            Rc::as_ptr(&self.0) as usize
        }
        fn width(&self) -> u32 {
            self.1.visible_width(1)
        }
        fn height(&self) -> u32 {
            self.1.visible_height(1)
        }
    }

    #[test]
    fn empty_mesh_keeps_pending_vertex_upload_until_a_buffer_exists() {
        let arena = CoreArena::default();
        let mut mesh = Mesh::default();
        mesh.skinnable.set_skin(arena.insert(Skin::default()));
        mesh.decode_triangle_index_bytes(&[]);
        let image = TestImage(Rc::new(()), Default::default());
        let mut renderer = NullRenderer::new();
        mesh.draw(
            &mut renderer,
            &image,
            ImageSampler::LINEAR_CLAMP,
            BlendMode::SrcOver,
            1.0,
            0.0,
        );
        assert!(mesh.vertex_render_buffer_dirty);
        let buffer = NullFactory::new().make_render_buffer(
            RenderBufferType::Vertex,
            RenderBufferFlags::None,
            0,
        );
        mesh.mesh.vertex_render_buffer = Some(Rc::new(RefCell::new(buffer)));
        mesh.draw(
            &mut renderer,
            &image,
            ImageSampler::LINEAR_CLAMP,
            BlendMode::SrcOver,
            1.0,
            0.0,
        );
        assert!(!mesh.vertex_render_buffer_dirty);
    }

    #[test]
    fn vertex_movement_marks_mesh_and_skin_without_recursing_into_dependents() {
        let arena = CoreArena::default();
        let mesh = arena.insert(Mesh::default());
        let skin = arena.insert(Skin::default());
        let dependent = arena.insert(Node::default());
        for owner in [&mesh, &skin, &dependent] {
            owner.with_mut(|object| {
                object
                    .as_component_mut()
                    .unwrap()
                    .set_dirt(ComponentDirt::NONE)
            });
        }
        skin.with_mut(|object| {
            object
                .as_component_mut()
                .unwrap()
                .add_dependent(dependent.clone())
        });
        mesh.with_downcast_mut::<Mesh, _>(|mesh| {
            mesh.skinnable.set_skin(skin.clone());
            mesh.base.add_dependent(dependent.clone());
            mesh.mark_drawable_dirty();
        })
        .unwrap();
        assert_eq!(
            mesh.with(|object| object.as_component().unwrap().dirt()),
            Some(ComponentDirt::VERTICES)
        );
        assert_eq!(
            skin.with(|object| object.as_component().unwrap().dirt()),
            Some(ComponentDirt::SKIN)
        );
        assert_eq!(
            dependent.with(|object| object.as_component().unwrap().dirt()),
            Some(ComponentDirt::NONE)
        );
    }

    #[derive(Clone)]
    struct FlippableTestImage {
        id: Rc<()>,
        size: nuxie_render_api::RenderImageSizeState,
        uv: nuxie_render_api::Mat2D,
    }
    impl RenderImage for FlippableTestImage {
        fn image_size_state(&self) -> &nuxie_render_api::RenderImageSizeState {
            &self.size
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn retain_image(&self) -> Rc<dyn RenderImage> {
            Rc::new(self.clone())
        }
        fn image_identity(&self) -> usize {
            Rc::as_ptr(&self.id) as usize
        }
        fn width(&self) -> u32 {
            self.size.visible_width(64)
        }
        fn height(&self) -> u32 {
            self.size.visible_height(64)
        }
        fn uv_transform(&self) -> nuxie_render_api::Mat2D {
            self.uv
        }
    }

    #[test]
    fn image_asset_id_rebind_on_instance_refreshes_mesh_uv_buffer() {
        use crate::mechanical_port::source::{
            artboard::Artboard, assets::image_asset::ImageAsset, factory::RuntimeFactoryHandle,
            shapes::mesh_vertex::MeshVertex,
        };
        use nuxie_render_api::PersistentFactory;

        let mut factory = PersistentFactory::new(NullFactory::new());
        let factory_handle =
            RuntimeFactoryHandle::from_factory(&mut factory).expect("retained factory");
        let arena = CoreArena::default();

        // Build a source artboard containing an Image (id 1), Mesh (id 2), and
        // three MeshVertex children (ids 3..=5).
        let mut board = Artboard::default();
        board.set_core_arena(arena.clone());
        board.set_factory(factory_handle.clone());
        let source_board = arena.insert(board);

        let mut image_obj = Image::default();
        image_obj.base.set_name_value("hero".to_string());
        image_obj.base.set_parent_id_value(0);
        let source_image = arena.insert(image_obj);

        let mut mesh_obj = Mesh::default();
        mesh_obj.base.set_name_value("hero_mesh".to_string());
        mesh_obj.base.set_parent_id_value(1);
        mesh_obj.decode_triangle_index_bytes(&[0, 1, 2]);
        let source_mesh = arena.insert(mesh_obj);

        let make_vertex = |u: f32, v: f32| {
            let mut vtx = MeshVertex::default();
            vtx.base.set_parent_id_value(2);
            vtx.base.set_u_value(u);
            vtx.base.set_v_value(v);
            arena.insert(vtx)
        };
        let v0 = make_vertex(0.0, 0.25);
        let v1 = make_vertex(1.0, 0.25);
        let v2 = make_vertex(0.5, 0.75);

        source_board
            .with_downcast_mut::<Artboard, _>(|b| {
                b.add_object(Some(source_board.clone()));
                b.add_object(Some(source_image.clone()));
                b.add_object(Some(source_mesh.clone()));
                b.add_object(Some(v0));
                b.add_object(Some(v1));
                b.add_object(Some(v2));
            })
            .unwrap();
        assert_eq!(Artboard::initialize_handle(&source_board), StatusCode::Ok);

        let make_image_asset = |uv: nuxie_render_api::Mat2D| {
            let asset_handle = arena.insert(ImageAsset::default());
            let render_img: Rc<dyn RenderImage> = Rc::new(FlippableTestImage {
                id: Rc::new(()),
                size: Default::default(),
                uv,
            });
            ImageAsset::set_render_image_occurrence(&asset_handle, Some(render_img));
            asset_handle
        };
        let asset_identity = make_image_asset(nuxie_render_api::Mat2D::IDENTITY);
        let asset_flipped =
            make_image_asset(nuxie_render_api::Mat2D([1.0, 0.0, 0.0, -1.0, 0.0, 1.0]));

        let read_uvs = |mesh_handle: &CoreHandle| -> (usize, Vec<(f32, f32)>) {
            mesh_handle
                .with_downcast::<Mesh, _>(|m| {
                    let buf = m
                        .mesh
                        .uv_render_buffer
                        .as_ref()
                        .expect("uv_render_buffer populated");
                    let ptr = Rc::as_ptr(buf) as usize;
                    let mut guard = buf.borrow_mut();
                    let pairs = guard
                        .map_mut()
                        .chunks_exact(8)
                        .map(|chunk| {
                            let u = f32::from_ne_bytes(chunk[..4].try_into().unwrap());
                            let v = f32::from_ne_bytes(chunk[4..].try_into().unwrap());
                            (u, v)
                        })
                        .collect();
                    guard.unmap();
                    (ptr, pairs)
                })
                .unwrap()
        };

        // 1. Bind identity UV image on the source artboard and instantiate it.
        Image::set_asset_occurrence(&source_image, Some(asset_identity));
        let (source_ptr_before, source_uvs_before) = read_uvs(&source_mesh);
        assert_eq!(
            source_uvs_before,
            vec![(0.0, 0.25), (1.0, 0.25), (0.5, 0.75)]
        );

        let instance =
            Artboard::instance_from_handle_with_factory(&source_board, Some(factory_handle))
                .expect("artboard instance");
        assert!(instance.with_artboard(|b| b.is_instance()));
        let instance_image = instance
            .with_artboard(|b| b.find_handle::<Image>("hero"))
            .expect("instance image");
        let instance_mesh = instance
            .with_artboard(|b| b.find_handle::<Mesh>("hero_mesh"))
            .expect("instance mesh");

        // Cloned instance initially shares the source Mesh's UV buffer.
        let (inst_ptr_before, inst_uvs_before) = read_uvs(&instance_mesh);
        assert_eq!(inst_ptr_before, source_ptr_before);
        assert_eq!(inst_uvs_before, source_uvs_before);

        // 2. Rebind to flipped-V UV image on the live instance Image: instance
        //    Mesh must allocate a fresh UV buffer with transformed UVs while
        //    leaving the source Mesh's shared UV buffer untouched.
        Image::set_asset_occurrence(&instance_image, Some(asset_flipped));
        let (inst_ptr_after, inst_uvs_after) = read_uvs(&instance_mesh);
        assert_ne!(
            inst_ptr_after, source_ptr_before,
            "rebind must allocate a fresh UV buffer rather than mutating the shared source buffer"
        );
        assert_eq!(
            inst_uvs_after,
            vec![(0.0, 0.75), (1.0, 0.75), (0.5, 0.25)],
            "instance Image rebind must refresh Mesh UV buffer for flipped uv_transform()"
        );

        let (source_ptr_after, source_uvs_after) = read_uvs(&source_mesh);
        assert_eq!(source_ptr_after, source_ptr_before);
        assert_eq!(source_uvs_after, source_uvs_before);
    }
    struct MeshContext<'a> {
        arena: &'a CoreArena,
        image: CoreHandle,
    }
    impl CoreContext for MeshContext<'_> {
        fn core_arena(&self) -> &CoreArena {
            self.arena
        }
        fn resolve_handle(&self, id: u32) -> Option<CoreHandle> {
            (id == 1).then(|| self.image.clone())
        }
    }

    struct MutatesParent {
        parent: CoreHandle,
        transformed: bool,
        drew_mesh: bool,
    }
    impl Renderer for MutatesParent {
        fn save(&mut self) {}
        fn restore(&mut self) {}
        fn transform(&mut self, matrix: nuxie_render_api::Mat2D) {
            assert_eq!(matrix, nuxie_render_api::Mat2D::IDENTITY);
            self.parent
                .with_downcast_mut::<Image, _>(|image| {
                    image.base.set_origin_x_value(0.25);
                })
                .expect("Image parent must be available during renderer callback");
            self.transformed = true;
        }
        fn draw_path(
            &mut self,
            _: &dyn nuxie_render_api::RenderPath,
            _: &dyn nuxie_render_api::RenderPaint,
        ) {
        }
        fn clip_path(&mut self, _: &dyn nuxie_render_api::RenderPath) {}
        fn draw_image(
            &mut self,
            _: Option<&dyn RenderImage>,
            _: ImageSampler,
            _: BlendMode,
            _: f32,
        ) {
        }
        fn draw_image_mesh(
            &mut self,
            _: Option<&dyn RenderImage>,
            _: ImageSampler,
            _: Option<&dyn nuxie_render_api::RenderBuffer>,
            _: Option<&dyn nuxie_render_api::RenderBuffer>,
            _: Option<&dyn nuxie_render_api::RenderBuffer>,
            vertices: u32,
            indices: u32,
            _: BlendMode,
            _: f32,
        ) {
            assert!(self.transformed);
            assert_eq!((vertices, indices), (0, 0));
            self.drew_mesh = true;
        }
        fn modulate_opacity(&mut self, _: f32) {}
    }

    #[test]
    fn mesh_transform_releases_image_parent_before_renderer_callback() {
        let arena = CoreArena::default();
        let parent = arena.insert(Image::default());
        let mesh = arena.insert(Mesh::default());
        let mut context = MeshContext {
            arena: &arena,
            image: parent.clone(),
        };
        mesh.with_downcast_mut::<Mesh, _>(|mesh| {
            mesh.base.set_parent_id_value(1);
            assert_eq!(mesh.on_added_dirty(&mut context), StatusCode::Ok);
            mesh.decode_triangle_index_bytes(&[]);
        })
        .unwrap();
        let mut renderer = MutatesParent {
            parent: parent.clone(),
            transformed: false,
            drew_mesh: false,
        };
        mesh.with_downcast_mut::<Mesh, _>(|mesh| {
            mesh.draw(
                &mut renderer,
                &TestImage(Rc::new(()), Default::default()),
                ImageSampler::LINEAR_CLAMP,
                BlendMode::SrcOver,
                1.0,
                0.0,
            );
        })
        .unwrap();
        assert!(renderer.drew_mesh);
        assert_eq!(
            parent.with_downcast::<Image, _>(|image| image.base.origin_x()),
            Some(0.25)
        );
    }
}
