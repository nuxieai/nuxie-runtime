use crate::mechanical_port::source::{
    assets::{file_asset_referencer::FileAssetReferencer, image_asset::ImageAsset},
    core::{Core, CoreHandle},
    generated::shapes::image_base::ImageBase,
    hit_info::HitInfo,
    importers::import_stack::ImportStack,
    layout::{
        Alignment,
        layout_enums::{LayoutDirection, LayoutScaleType},
        layout_measure_mode::LayoutMeasureMode,
        layout_participant::LayoutParticipant,
    },
    math::{aabb::Aabb, hit_test::HitTester, mat2d::Mat2D, vec2d::Vec2D},
    renderer::Renderer,
    shapes::paint::image_sampler::{ImageFilter, ImageSampler, ImageWrap},
    status_code::StatusCode,
};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ImageFit {
    Resize,
    Contain,
    Cover,
    FitWidth,
    FitHeight,
    None,
    ScaleDown,
    Fill,
}

impl From<u32> for ImageFit {
    fn from(value: u32) -> Self {
        match value as u8 {
            0 => Self::Resize,
            1 => Self::Contain,
            2 => Self::Cover,
            3 => Self::FitWidth,
            4 => Self::FitHeight,
            5 => Self::None,
            6 => Self::ScaleDown,
            // Upstream's switch shares its default with fill, not resize.
            _ => Self::Fill,
        }
    }
}

impl std::ops::Deref for Image {
    type Target = ImageBase;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for Image {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}

crate::mechanical_port::source::transform_component::impl_transform_update!(
    Image,
    crate::mechanical_port::source::transform_component::update_transform_super::<Self>,
    |object: &mut Self| {
        crate::mechanical_port::source::transform_component::update_local_transform(object);
        object.update_transform_after_super();
    },
    crate::mechanical_port::source::node::Node::update_world_transform_occurrence::<Self>,
    |object: &mut Self| {
        if !object.try_compose_world_transform_override() {
            crate::mechanical_port::source::transform_component::compose_world_transform(object);
        }
    },
    crate::mechanical_port::source::transform_component::update_participant_constraints::<Self>
);

impl Image {
    pub fn painted_world_bounds(
        &mut self,
        out: &mut crate::mechanical_port::source::math::aabb::Aabb,
    ) -> crate::mechanical_port::source::drawable::BoundsFidelity {
        if self.mesh.is_some() {
            return crate::mechanical_port::source::drawable::BoundsFidelity::None;
        }
        crate::mechanical_port::source::drawable::Drawable::painted_bounds_from_local(
            &self.local_bounds(),
            &self.base.world_transform(),
            None,
            out,
        )
    }
    pub const TYPE_KEY: u16 = ImageBase::TYPE_KEY;
}

pub struct Image {
    pub base: ImageBase,
    pub file_asset_referencer: FileAssetReferencer,
    mesh: Option<CoreHandle>,
    runtime_frame: Option<crate::source::renderer::RenderImageRef>,
    runtime_size: Option<(f32, f32)>,
    layout_width: f32,
    layout_height: f32,
    layout_offset_x: f32,
    layout_offset_y: f32,
    layout_scale_x: f32,
    layout_scale_y: f32,
    layout_scale_separate: bool,
    is_pointer_target: bool,
}

impl Default for Image {
    fn default() -> Self {
        Self {
            base: ImageBase::default(),
            file_asset_referencer: FileAssetReferencer::default(),
            mesh: None,
            runtime_frame: None,
            runtime_size: None,
            layout_width: f32::NAN,
            layout_height: f32::NAN,
            layout_offset_x: 0.0,
            layout_offset_y: 0.0,
            layout_scale_x: 1.0,
            layout_scale_y: 1.0,
            layout_scale_separate: true,
            is_pointer_target: true,
        }
    }
}

impl Image {
    pub fn draw_occurrence(owner: &CoreHandle, renderer: &mut Renderer) {
        let Some((
            image,
            mesh,
            sampler,
            save,
            world,
            size,
            origin_x,
            origin_y,
            blend_mode,
            opacity,
            additiveness,
        )) = owner
            .with(|owner| {
                let owner = owner.as_any().downcast_ref::<Self>().or_else(|| {
                    owner
                        .as_any()
                        .downcast_ref::<crate::video::Video>()
                        .map(|video| video.image())
                })?;
                Some((
                    owner.render_image()?,
                    owner.mesh.clone(),
                    owner.image_sampler(),
                    owner.base.needs_save_operation(),
                    owner.base.world_transform(),
                    owner.geometry_size(),
                    owner.base.origin_x(),
                    owner.base.origin_y(),
                    owner.base.blend_mode(),
                    owner.base.render_opacity(),
                    owner.base.additiveness(),
                ))
            })
            .flatten()
        else {
            return;
        };
        if save {
            renderer.save();
        }
        if let Some(mesh) = mesh {
            mesh.with_mut(|mesh| {
                mesh.mesh_drawable_draw(
                    renderer,
                    image.as_ref(),
                    sampler.into(),
                    blend_mode.into(),
                    opacity,
                    additiveness,
                )
            });
        } else {
            Self::transform_raster(
                renderer,
                world,
                size,
                Vec2D::new(origin_x, origin_y),
                image.as_ref(),
            );
            renderer.draw_image_with_additiveness(
                Some(image.as_ref()),
                sampler.into(),
                blend_mode.into(),
                opacity,
                additiveness,
            );
        }
        if save {
            renderer.restore();
        }
    }

    pub fn set_asset_occurrence(owner: &CoreHandle, asset: Option<CoreHandle>) {
        let asset = match asset {
            Some(asset)
                if asset.is_type_of(
                    crate::mechanical_port::source::generated::assets::image_asset_base::ImageAssetBase::TYPE_KEY,
                ) =>
            {
                Some(asset)
            }
            Some(_) => return,
            None => None,
        };
        let (mesh, image, is_instance) = owner
            .with_downcast_mut::<Self, _>(|image| {
                image.file_asset_referencer.set_asset(owner.clone(), asset);
                let is_instance = image.mesh.is_some()
                    && image
                        .base
                        .artboard_handle()
                        .and_then(|artboard| {
                            artboard.with(|artboard| {
                                artboard
                                    .as_artboard()
                                    .map(|artboard| artboard.is_instance())
                            })
                        })
                        .flatten()
                        .unwrap_or(false);
                (image.mesh.clone(), image.render_image(), is_instance)
            })
            .expect("retained Image");
        if !is_instance && let (Some(mesh), Some(image)) = (mesh, image) {
            mesh.with_mut(|mesh| mesh.mesh_drawable_on_asset_loaded(image.as_ref()));
        }
        owner.with_downcast_mut::<Self, _>(Self::asset_updated);
    }

    fn keyed_image_asset(&self) -> Option<CoreHandle> {
        let asset_id = self.base.asset_id();
        if asset_id == u32::MAX {
            return None;
        }
        let file = self.base.artboard_handle().and_then(|artboard| {
            artboard.with_downcast::<crate::mechanical_port::source::artboard::Artboard, _>(
                crate::mechanical_port::source::artboard::Artboard::file,
            )
        })?;
        file.with_file(|file| file.asset(asset_id as usize))
            .flatten()
            .filter(|asset| {
                asset.is_type_of(
                    crate::mechanical_port::source::generated::assets::image_asset_base::ImageAssetBase::TYPE_KEY,
                )
            })
    }

    pub(crate) fn asset_id_changed_occurrence(owner: &CoreHandle) {
        let resolved = owner
            .with_downcast::<Self, _>(|image| {
                if image.base.asset_id() == u32::MAX {
                    Some(None)
                } else {
                    image.keyed_image_asset().map(Some)
                }
            })
            .flatten();
        if let Some(asset) = resolved {
            Self::set_asset_occurrence(owner, asset);
        }
    }

    pub fn asset_id_changed(&mut self) {
        let asset = if self.base.asset_id() == u32::MAX {
            None
        } else {
            let Some(asset) = self.keyed_image_asset() else {
                return;
            };
            Some(asset)
        };
        if let Some(owner) = self.base.handle() {
            self.file_asset_referencer.set_asset(owner, asset);
        } else {
            self.file_asset_referencer.set_asset_unattached(asset);
        }
        self.asset_updated();
    }

    pub fn draw(&mut self, renderer: &mut Renderer) {
        let Some(render_image) = self.render_image() else {
            return;
        };
        let sampler = self.image_sampler();
        if self.base.needs_save_operation() {
            renderer.save();
        }
        if let Some(mesh) = self.mesh.clone() {
            mesh.with_mut(|mesh| {
                mesh.mesh_drawable_draw(
                    renderer,
                    render_image.as_ref(),
                    sampler.into(),
                    self.base.blend_mode().into(),
                    self.base.render_opacity(),
                    self.base.additiveness(),
                );
            });
        } else {
            Self::transform_raster(
                renderer,
                self.base.world_transform(),
                self.geometry_size(),
                Vec2D::new(self.base.origin_x(), self.base.origin_y()),
                render_image.as_ref(),
            );
            renderer.draw_image_with_additiveness(
                Some(render_image.as_ref()),
                sampler.into(),
                self.base.blend_mode().into(),
                self.base.render_opacity(),
                self.base.additiveness(),
            );
        }
        if self.base.needs_save_operation() {
            renderer.restore();
        }
    }

    pub fn will_draw(&self) -> bool {
        self.base.will_draw()
            && self.base.render_opacity() != 0.0
            && self.file_asset_referencer.has_asset()
    }

    fn transform_raster(
        renderer: &mut Renderer,
        world: Mat2D,
        size: Vec2D,
        origin: Vec2D,
        pixels: &dyn nuxie_render_api::RenderImage,
    ) {
        renderer.transform(nuxie_render_api::Mat2D(*world.values()));
        renderer.translate(-size.x * origin.x, -size.y * origin.y);
        let width = pixels.width() as f32;
        let height = pixels.height() as f32;
        // Mesh vertices already use authored coordinates. Only raster draws
        // map decoded pixels into the picture's logical dimensions.
        if width > 0.0 && height > 0.0 && (size.x != width || size.y != height) {
            renderer.scale(size.x / width, size.y / height);
        }
    }

    pub fn hit_test<'a>(&'a self, hinfo: &HitInfo, xform: Mat2D) -> Option<&'a Core> {
        self.render_image()?;
        let size = self.geometry_size();
        let (width, height) = (size.x, size.y);
        if self.mesh.is_some() {
            println!("Missing mesh");
        } else {
            let matrix = xform
                * self.base.world_transform()
                * Mat2D::from_translate(
                    -width * self.base.origin_x(),
                    -height * self.base.origin_y(),
                );
            let mut tester = HitTester::from_area(hinfo.area);
            tester.add_rect(
                Aabb::new(0.0, 0.0, width, height),
                matrix,
                crate::mechanical_port::source::math::path_types::PathDirection::Counterclockwise,
            );
            if tester.test(crate::mechanical_port::source::math::path_types::FillRule::NonZero) {
                return Some(self);
            }
        }
        None
    }

    pub fn is_pointer_target(&self) -> bool {
        self.is_pointer_target
    }

    pub fn hit_test_point(
        &mut self,
        position: &Vec2D,
        skip_on_unclipped: bool,
        is_primary_hit: bool,
    ) -> bool {
        if is_primary_hit {
            if self.render_image().is_none() {
                return false;
            }
            let world = self.world_transform();
            if let Some(mesh) = &self.mesh {
                if !mesh
                    .with(|mesh| {
                        let transform = if mesh.mesh_drawable_type()
                            == Some(crate::source::shapes::mesh_drawable::MeshType::NSlice)
                        {
                            let size = self.geometry_size();
                            world
                                * Mat2D::from_translate(
                                    -size.x * self.base.origin_x(),
                                    -size.y * self.base.origin_y(),
                                )
                        } else {
                            world
                        };
                        mesh.mesh_drawable_hit_test_with_host_transform(*position, transform)
                    })
                    .unwrap_or(false)
                {
                    return false;
                }
            } else {
                let mut inverse = Mat2D::default();
                if !world.invert(&mut inverse) || !self.local_bounds().contains(inverse * *position)
                {
                    return false;
                }
            }
        }
        self.base
            .base
            .hit_test_point(position, skip_on_unclipped, is_primary_hit)
    }

    /// Geometry reads release the Image before a mesh reads its host transform.
    pub fn hit_test_point_handle(
        owner: &CoreHandle,
        position: &Vec2D,
        skip_on_unclipped: bool,
        is_primary_hit: bool,
    ) -> bool {
        if is_primary_hit {
            let Some((decoded, mesh, world, bounds)) = owner.with_downcast::<Self, _>(|image| {
                (
                    image.render_image().is_some(),
                    image.mesh.clone(),
                    image.world_transform(),
                    image.local_bounds(),
                )
            }) else {
                return false;
            };
            if !decoded {
                return false;
            }
            if let Some(mesh) = mesh {
                if !mesh
                    .with(|mesh| mesh.mesh_drawable_hit_test(*position))
                    .unwrap_or(false)
                {
                    return false;
                }
            } else {
                let mut inverse = Mat2D::default();
                if !world.invert(&mut inverse) || !bounds.contains(inverse * *position) {
                    return false;
                }
            }
        }
        owner
            .with_downcast_mut::<Self, _>(|image| {
                image
                    .base
                    .base
                    .hit_test_point(position, skip_on_unclipped, is_primary_hit)
            })
            .unwrap_or(false)
    }

    pub fn import(&mut self, stack: &mut ImportStack) -> StatusCode {
        let Some(this) = self.base.handle() else {
            return StatusCode::MissingObject;
        };
        let result = self.file_asset_referencer.register_referencer(this, stack);
        if result != StatusCode::Ok {
            return result;
        }
        self.read_format_version(stack.major_version(), stack.minor_version());
        self.base.import(stack)
    }

    /// What a file of this format version means for an image. Import reads
    /// it from the file's header; an image created by command (UNIV-7604)
    /// reads it for the current version.
    pub(crate) fn read_format_version(&mut self, major: i32, minor: i32) {
        self.layout_scale_separate = major > 7 || (major == 7 && minor >= 2);
        self.is_pointer_target = major > 7 || (major == 7 && minor >= 5);
    }

    pub fn asset_id(&self) -> u32 {
        self.base.asset_id()
    }

    pub fn set_asset(&mut self, asset: Option<CoreHandle>) {
        if let Some(asset) =
            asset.filter(|asset| asset.is_type_of(crate::mechanical_port::source::generated::assets::image_asset_base::ImageAssetBase::TYPE_KEY))
        {
            let this = self.base.handle().expect("live Image owner");
            self.file_asset_referencer.set_asset(this, Some(asset));
            if let Some(mesh) = self.mesh.clone() {
                let is_instance = self
                    .base
                    .artboard_handle()
                    .and_then(|artboard| {
                        artboard.with(|artboard| {
                            artboard
                                .as_artboard()
                                .map(|artboard| artboard.is_instance())
                        })
                    })
                    .flatten()
                    .expect("Image artboard");
                if !is_instance && let Some(render_image) = self.render_image() {
                    mesh.with_mut(|mesh| {
                        mesh.mesh_drawable_on_asset_loaded(render_image.as_ref());
                    });
                }
            }
            self.update_image_scale();
        }
    }

    pub fn asset_updated(&mut self) {
        self.update_image_scale();
        self.base.mark_world_transform_dirty();
        // A decoded or rebound image changes both participant and enclosing leaf measurements.
        self.base.mark_layout_node_dirty();
        if self.picture_uses_css_layout() {
            for child in self.base.children().to_vec() {
                child.with_downcast_mut::<LayoutParticipant, _>(|participant| {
                    participant.mark_layout_node_dirty_from_host(self, false);
                });
            }
        }
        self.measured_geometry_changed();
    }

    pub fn clone_definition(&self) -> Self {
        let mut twin = Self::default();
        let mut base = std::mem::take(&mut twin.base);
        base.copy(&self.base, &mut twin);
        twin.base = base;
        twin.layout_scale_separate = self.layout_scale_separate;
        twin.is_pointer_target = self.is_pointer_target;
        twin.runtime_size = self.runtime_size;
        if let Some(asset) = self.file_asset_referencer.asset() {
            twin.file_asset_referencer.set_asset_unattached(Some(asset));
            twin.update_image_scale();
        }
        twin
    }

    pub fn set_mesh(&mut self, mesh: Option<CoreHandle>) {
        if self.mesh == mesh {
            return;
        }
        self.mesh = mesh;
        self.update_image_scale();
    }

    pub fn mesh_host_uv_transform(&self) -> nuxie_render_api::Mat2D {
        self.render_image()
            .map(|image| image.uv_transform())
            .unwrap_or(nuxie_render_api::Mat2D::IDENTITY)
    }

    pub fn width(&self) -> f32 {
        if let Some((width, _)) = self.runtime_size {
            return width;
        }
        self.image_asset()
            .and_then(|asset| {
                asset.with_downcast::<ImageAsset, _>(|asset| {
                    asset
                        .render_image()
                        .map(|image| image.width() as f32)
                        .unwrap_or_else(|| asset.base.width())
                })
            })
            .unwrap_or(0.0)
    }

    pub fn height(&self) -> f32 {
        if let Some((_, height)) = self.runtime_size {
            return height;
        }
        self.image_asset()
            .and_then(|asset| {
                asset.with_downcast::<ImageAsset, _>(|asset| {
                    asset
                        .render_image()
                        .map(|image| image.height() as f32)
                        .unwrap_or_else(|| asset.base.height())
                })
            })
            .unwrap_or(0.0)
    }

    /// CSS images keep their declared upright size across decode variants.
    /// VideoAsset does not project to ImageAsset and retains its frame sizing.
    pub(crate) fn natural_size_for_layout(&self) -> Vec2D {
        if self.picture_uses_css_layout()
            && let Some(size) = self.declared_size()
        {
            return size;
        }
        Vec2D::new(self.width(), self.height())
    }

    fn declared_size(&self) -> Option<Vec2D> {
        self.image_asset()
            .and_then(|asset| {
                asset.with_downcast::<ImageAsset, _>(|asset| {
                    Vec2D::new(asset.base.width(), asset.base.height())
                })
            })
            .filter(|size| size.x > 0.0 && size.y > 0.0)
    }

    pub(crate) fn geometry_size(&self) -> Vec2D {
        self.natural_size_for_layout()
    }

    pub fn measure_layout(
        &self,
        width: f32,
        width_mode: LayoutMeasureMode,
        height: f32,
        height_mode: LayoutMeasureMode,
    ) -> Vec2D {
        let size = self.geometry_size();
        Vec2D::new(
            if width_mode == LayoutMeasureMode::Exactly {
                width
            } else {
                size.x
            },
            if height_mode == LayoutMeasureMode::Exactly {
                height
            } else {
                size.y
            },
        )
    }

    pub fn control_size(
        &mut self,
        size: Vec2D,
        _width: LayoutScaleType,
        _height: LayoutScaleType,
        _direction: LayoutDirection,
    ) {
        if self.layout_width != size.x || self.layout_height != size.y {
            self.layout_width = size.x;
            self.layout_height = size.y;
            self.update_image_scale();
        }
    }

    pub fn layout_base_translation(&self, participant: &LayoutParticipant) -> Vec2D {
        let content = participant.resolved_host_layout();
        Vec2D::new(content.left(), content.top())
    }

    pub(crate) fn try_compose_world_transform_override(&mut self) -> bool {
        let participant = self.base.children().iter().find_map(|child| {
            child
                .with(|child| {
                    child
                        .as_any()
                        .downcast_ref::<LayoutParticipant>()
                        .map(|participant| self.layout_base_translation(participant))
                })
                .flatten()
        });
        let parent_world = self.base.parent_transform_component().and_then(|parent| {
            parent
                .with(|parent| {
                    parent
                        .as_world_transform_component()
                        .map(|parent| parent.world_transform())
                })
                .flatten()
        });
        if let (Some(translation), Some(parent_world)) = (participant, parent_world) {
            let base = Mat2D::from_translation(translation);
            let transform = self.base.transform();
            self.base
                .set_world_transform(parent_world * base * transform);
            return true;
        }
        false
    }

    pub fn layout_participant(&self) -> Option<CoreHandle> {
        self.base
            .children()
            .iter()
            .find(|child| {
                child
                    .is_type_of(crate::mechanical_port::source::generated::layout::layout_participant_base::LayoutParticipantBase::TYPE_KEY)
            })
            .cloned()
    }

    pub fn is_participating_in_layout(&self) -> bool {
        self.layout_participant().is_some()
    }

    pub fn render_scale_x(&self) -> f32 {
        self.base.scale_x() * self.layout_scale_x
    }
    pub fn render_scale_y(&self) -> f32 {
        self.base.scale_y() * self.layout_scale_y
    }
    pub fn computed_width(&self) -> f32 {
        self.geometry_size().x * self.render_scale_x()
    }
    pub fn computed_height(&self) -> f32 {
        self.geometry_size().y * self.render_scale_y()
    }

    pub(crate) fn update_transform_after_super(&mut self) {
        let (scale_x, scale_y) = (self.layout_scale_x, self.layout_scale_y);
        let (offset_x, offset_y) = (self.layout_offset_x, self.layout_offset_y);
        self.base.with_transform_mut(|transform| {
            transform.scale_by_values(scale_x, scale_y);
            transform[4] += offset_x;
            transform[5] += offset_y;
        });
    }

    pub(crate) fn update_image_scale(&mut self) {
        let css = self.picture_uses_css_layout();
        if self.image_asset().is_none() && self.runtime_size.is_none() {
            if self.layout_offset_x != 0.0
                || self.layout_offset_y != 0.0
                || self.layout_scale_x != 1.0
                || self.layout_scale_y != 1.0
            {
                self.layout_offset_x = 0.0;
                self.layout_offset_y = 0.0;
                self.layout_scale_x = 1.0;
                self.layout_scale_y = 1.0;
                self.base.mark_transform_dirty();
            }
            return;
        }
        let mut new_offset_x = 0.0;
        let mut new_offset_y = 0.0;
        // Video admission needs fitted geometry before opening a decoder. Use
        // its retained intrinsic dimensions until the first frame is available.
        let image_size = self
            .declared_size()
            .filter(|_| css)
            .map(|size| (size.x, size.y))
            .or_else(|| {
                self.render_image()
                    .map(|image| (image.width() as f32, image.height() as f32))
                    .or(self.runtime_size)
            });
        if let Some((image_width, image_height)) = image_size.filter(|(width, height)| {
            width.is_finite()
                && *width > 0.0
                && height.is_finite()
                && *height > 0.0
                && self.layout_width.is_finite()
                && self.layout_height.is_finite()
        }) {
            let fit = ImageFit::from(self.base.fit());
            let (new_scale_x, new_scale_y) = match fit {
                ImageFit::Contain => {
                    let scale =
                        (self.layout_width / image_width).min(self.layout_height / image_height);
                    (scale, scale)
                }
                ImageFit::Cover => {
                    let scale =
                        (self.layout_width / image_width).max(self.layout_height / image_height);
                    (scale, scale)
                }
                ImageFit::FitWidth => {
                    let scale = self.layout_width / image_width;
                    (scale, scale)
                }
                ImageFit::FitHeight => {
                    let scale = self.layout_height / image_height;
                    (scale, scale)
                }
                ImageFit::None => (1.0, 1.0),
                ImageFit::ScaleDown => {
                    let scale = (self.layout_width / image_width)
                        .min(self.layout_height / image_height)
                        .min(1.0);
                    (scale, scale)
                }
                ImageFit::Fill | ImageFit::Resize => (
                    self.layout_width / image_width,
                    self.layout_height / image_height,
                ),
            };
            if fit != ImageFit::Resize || self.is_participating_in_layout() {
                let mut bounds_left = -image_width * self.base.origin_x();
                let mut bounds_top = -image_height * self.base.origin_y();
                if self.mesh.as_ref().is_some_and(|mesh| {
                    mesh.core_type() == Some(crate::mechanical_port::source::generated::shapes::mesh_base::MeshBase::TYPE_KEY)
                }) {
                    bounds_left = -image_width * 0.5;
                    bounds_top = -image_height * 0.5;
                }
                let alignment = Alignment::new(self.base.alignment_x(), self.base.alignment_y());
                let x_align = (alignment.x() + 1.0) * 0.5;
                let y_align = (alignment.y() + 1.0) * 0.5;
                new_offset_x = -(bounds_left * new_scale_x)
                    + (self.layout_width - image_width * new_scale_x) * x_align;
                new_offset_y = -(bounds_top * new_scale_y)
                    + (self.layout_height - image_height * new_scale_y) * y_align;
            }
            if self.layout_scale_separate {
                if new_scale_x != self.layout_scale_x || new_scale_y != self.layout_scale_y {
                    self.layout_scale_x = new_scale_x;
                    self.layout_scale_y = new_scale_y;
                    self.base.mark_transform_dirty();
                }
            } else if new_scale_x != self.base.scale_x() || new_scale_y != self.base.scale_y() {
                self.base.set_scale_x(new_scale_x);
                self.base.set_scale_y(new_scale_y);
            }
        }
        if new_offset_x != self.layout_offset_x || new_offset_y != self.layout_offset_y {
            self.layout_offset_x = new_offset_x;
            self.layout_offset_y = new_offset_y;
            self.base.mark_transform_dirty();
        }
    }

    /// An image's origin and its decoded size place its natural bounds inside
    /// a drawing group (UNIV-4844), and neither sets dirt the update pass
    /// recomputes from, so the pass would not see the change: hand the image
    /// to that pass's measured-content check and ask for the pass.
    pub(crate) fn measured_geometry_changed(&mut self) {
        let Some(this) = crate::mechanical_port::source::core::CoreObject::core(self).handle()
        else {
            return;
        };
        if let Some(artboard) = self.base.artboard_handle() {
            artboard.with_downcast_mut::<crate::mechanical_port::source::artboard::Artboard, _>(
                |artboard| {
                    artboard.queue_measured_content(this);
                    artboard.add_dirt(
                        crate::mechanical_port::source::component_dirt::ComponentDirt::COMPONENTS,
                        false,
                    );
                },
            );
        }
    }

    pub fn local_bounds(&self) -> Aabb {
        if self.image_asset().is_none() {
            return Aabb::default();
        }
        let size = self.geometry_size();
        Aabb::from_ltwh(
            -size.x * self.base.origin_x(),
            -size.y * self.base.origin_y(),
            size.x,
            size.y,
        )
    }

    pub fn image_asset(&self) -> Option<CoreHandle> {
        // Pinned Image::imageAsset is a static cast. Both public assignment
        // paths validate ImageAsset before FileAssetReferencer retains it.
        self.file_asset_referencer.asset()
    }

    pub fn image_sampler(&self) -> ImageSampler {
        fn filter_value(value: u8) -> ImageFilter {
            match value {
                0 => ImageFilter::Bilinear,
                1 => ImageFilter::Nearest,
                _ => ImageFilter::Bilinear,
            }
        }

        fn wrap_value(value: u8) -> ImageWrap {
            match value {
                0 => ImageWrap::Clamp,
                1 => ImageWrap::Repeat,
                2 => ImageWrap::Mirror,
                _ => ImageWrap::Clamp,
            }
        }

        let mut sampler = ImageSampler::linear_clamp();
        if let Some(asset) = self.image_asset()
            && let Some((filter, wrap_x, wrap_y)) = asset.with_downcast::<ImageAsset, _>(|asset| {
                (
                    asset.base.sampler_filter(),
                    asset.base.sampler_wrap_x(),
                    asset.base.sampler_wrap_y(),
                )
            })
        {
            sampler.filter = filter_value(filter);
            sampler.wrap_x = wrap_value(wrap_x);
            sampler.wrap_y = wrap_value(wrap_y);
        }

        // Node values are offset by one, zero means inherit from the asset.
        if self.base.sampler_filter() != 0 {
            sampler.filter = filter_value(self.base.sampler_filter() - 1);
        }
        if self.base.sampler_wrap_x() != 0 {
            sampler.wrap_x = wrap_value(self.base.sampler_wrap_x() - 1);
        }
        if self.base.sampler_wrap_y() != 0 {
            sampler.wrap_y = wrap_value(self.base.sampler_wrap_y() - 1);
        }
        sampler
    }

    /// Nuxie video occurrences supply a retained frame while reusing Image's
    /// upstream fit, layout, hit-testing, mesh and sampling behavior. Ordinary
    /// images never install this override. Instances never clone its frames.
    pub(crate) fn set_runtime_frame(
        &mut self,
        frame: Option<crate::source::renderer::RenderImageRef>,
    ) {
        let size = frame
            .as_ref()
            .map(|f| (f.width() as f32, f.height() as f32));
        let changed = size.is_some() && (size != self.runtime_size || self.runtime_frame.is_none());
        let mesh_changed = changed
            || frame.as_ref().map(|frame| frame.uv_transform())
                != self
                    .runtime_frame
                    .as_ref()
                    .map(|frame| frame.uv_transform());
        self.runtime_frame = frame;
        if let Some(size) = size {
            self.runtime_size = Some(size);
        }
        if mesh_changed {
            if let (Some(mesh), Some(frame)) = (&self.mesh, &self.runtime_frame) {
                mesh.with_mut(|mesh| mesh.mesh_drawable_on_asset_loaded(frame.as_ref()));
            }
        }
        if changed {
            self.update_image_scale();
            self.base.mark_world_transform_dirty();
            // Wrappers have layout children, so their measured-content check
            // cannot notice a new frame size. Invalidate the participant and
            // its owning box directly, without borrowing this active host again.
            if self.picture_uses_css_layout() {
                for child in self.base.children().to_vec() {
                    child.with_downcast_mut::<LayoutParticipant, _>(|participant| {
                        participant.mark_layout_node_dirty_from_host(self, false);
                    });
                }
            }
            self.measured_geometry_changed();
        }
    }
    pub(crate) fn set_runtime_size(&mut self, width: f32, height: f32) {
        self.runtime_size = Some((width, height));
    }

    pub fn render_image(&self) -> Option<crate::mechanical_port::source::renderer::RenderImageRef> {
        if let Some(frame) = &self.runtime_frame {
            return Some(frame.clone());
        }
        self.image_asset()?
            .with_downcast::<ImageAsset, _>(|asset| asset.render_image().cloned())
            .flatten()
    }
    pub fn mesh(&self) -> Option<CoreHandle> {
        self.mesh.clone()
    }
}
