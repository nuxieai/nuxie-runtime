use crate::mechanical_port::source::{
    core::CoreHandle,
    core_context::CoreContext,
    generated::bones::weight_base::WeightBase,
    math::{mat2d::Mat2D, vec2d::Vec2D},
    status_code::StatusCode,
};

pub struct Weight {
    pub base: WeightBase,
}

impl Default for Weight {
    fn default() -> Self {
        // Valid source lifecycle writes the deformation cache before it is
        // read; its cells initialize the storage eagerly.
        Self {
            base: WeightBase::default(),
        }
    }
}

impl Weight {
    pub(crate) fn core_mut(&mut self) -> &mut crate::mechanical_port::source::core::Core {
        &mut self.base.base.base.base
    }

    pub fn values(&self) -> u32 {
        self.base.values()
    }

    pub fn set_values(&mut self, value: u32) {
        if self.base.set_values_value(value) {
            self.core_mut()
                .notify_property_changed(WeightBase::VALUES_PROPERTY_KEY);
        }
    }

    pub fn indices(&self) -> u32 {
        self.base.indices()
    }

    pub fn set_indices(&mut self, value: u32) {
        if self.base.set_indices_value(value) {
            self.core_mut()
                .notify_property_changed(WeightBase::INDICES_PROPERTY_KEY);
        }
    }

    pub(crate) fn cells(
        &self,
    ) -> &std::rc::Rc<crate::mechanical_port::source::shapes::vertex_cells::WeightCells> {
        self.base.cells()
    }

    pub fn translation(&self) -> Vec2D {
        self.cells().translation()
    }

    pub fn set_translation(&self, value: Vec2D) {
        self.cells().set_translation(value);
    }

    /// A cubic vertex reads its weight as a CubicWeight, so a base Weight
    /// cannot be used to deform it.
    pub fn fits_vertex(
        &self,
        vertex: &dyn crate::mechanical_port::source::core::CoreObject,
    ) -> bool {
        !crate::mechanical_port::source::core::CoreObject::is_type_of(
            vertex,
            crate::mechanical_port::source::generated::shapes::cubic_vertex_base::CubicVertexBase::TYPE_KEY,
        ) || self.base.base.base.base.is_type_of(
            crate::mechanical_port::source::generated::bones::cubic_weight_base::CubicWeightBase::TYPE_KEY,
        )
    }

    pub fn on_added_dirty(
        &mut self,
        this: CoreHandle,
        context: &mut dyn CoreContext,
    ) -> StatusCode {
        let code = self.base.on_added_dirty(context);
        if code != StatusCode::Ok {
            return code;
        }
        let Some(parent) = self.base.parent_handle() else {
            return StatusCode::MissingObject;
        };
        parent
            .with_mut(|parent| {
                if !crate::mechanical_port::source::core::CoreObject::is_type_of(
                    parent,
                    crate::mechanical_port::source::generated::shapes::vertex_base::VertexBase::TYPE_KEY,
                ) || !self.fits_vertex(parent) {
                    return StatusCode::MissingObject;
                }
                let Some(vertex) = parent.as_vertex_behavior_mut() else {
                    return StatusCode::MissingObject;
                };
                // Vertex::weight(Weight*) is a nonvirtual private source setter.
                // Install on the concrete base rather than an open trait override.
                crate::mechanical_port::source::shapes::vertex::VertexBehavior::set_weight(
                    vertex.vertex_mut(),
                    this,
                    std::rc::Rc::clone(self.cells()),
                );
                StatusCode::Ok
            })
            .unwrap_or(StatusCode::MissingObject)
    }

    fn encoded_weight_value(index: u32, data: u32) -> usize {
        ((data >> (index * 8)) & 0xff) as usize
    }

    pub fn deform(
        in_point: Vec2D,
        indices: u32,
        weights: u32,
        world: &Mat2D,
        bone_transforms: &[f32],
    ) -> Vec2D {
        // The six affine components accumulate lane by lane: each lane is the
        // same fused multiply-add, in the same weight order, as source's
        // scalar sums, so the compiler may run them as vector lanes.
        let mut sum = [0.0_f32; 6];
        // Each bone's transform is six contiguous values; a trailing partial
        // transform is not a bone.
        let (transforms, _) = bone_transforms.as_chunks::<6>();
        for index_in_packed_values in 0..4 {
            let weight = Self::encoded_weight_value(index_in_packed_values, weights);
            if weight == 0 {
                continue;
            }

            let normalized_weight = weight as f32 / 255.0;
            let bone_index = Self::encoded_weight_value(index_in_packed_values, indices);
            // Source reads one contiguous affine transform. Check its complete
            // extent once, after the zero-weight gate.
            //
            // Our layer (UNIV-7604): an index past the skin's bones names no
            // bone. Upstream reads past the end of its transforms there
            // (src/bones/weight.cpp:46 at the pin), which is undefined; here
            // such a lane adds nothing, as a zero weight does. A file and a
            // batch reach this alike.
            let Some(transform) = transforms.get(bone_index) else {
                continue;
            };
            for (sum, &value) in sum.iter_mut().zip(transform) {
                *sum = value.mul_add(normalized_weight, *sum);
            }
        }

        let [xx, xy, yx, yy, tx, ty] = sum;
        Mat2D::new(xx, xy, yx, yy, tx, ty) * (*world * in_point)
    }
}
impl crate::mechanical_port::source::generated::component_base::ComponentBaseCallbacks for Weight {
    fn notify_property_changed(&mut self, key: u16) {
        self.base.notify_property_changed(key);
    }
}
impl crate::mechanical_port::source::generated::bones::weight_base::WeightBaseCallbacks for Weight {
    fn notify_property_changed(&mut self, key: u16) {
        self.base.notify_property_changed(key);
    }
}

#[cfg(test)]
#[path = "weight_contract_tests.rs"]
mod contract_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_weights_do_not_resolve_packed_bone_indices() {
        assert_eq!(
            Weight::deform(Vec2D::new(2.0, 3.0), u32::MAX, 0, &Mat2D::default(), &[]),
            Vec2D::new(0.0, 0.0),
        );
    }

    /// A nonzero weight reads only a complete transform, the last bone's
    /// included: a trailing partial transform is no bone, so the lane adds
    /// nothing (it panicked before UNIV-7604; a file reaches it too).
    #[test]
    fn nonzero_weight_reads_only_a_complete_transform_including_the_last_bone() {
        for length in 0..6 {
            assert_eq!(
                Weight::deform(
                    Vec2D::new(2.0, 3.0),
                    0,
                    255,
                    &Mat2D::default(),
                    &vec![1.0; length],
                ),
                Vec2D::new(0.0, 0.0),
                "{length} values are no transform"
            );
        }
        let mut transforms = vec![0.0; 256 * 6];
        transforms[255 * 6..].copy_from_slice(&[1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
        assert_eq!(
            Weight::deform(
                Vec2D::new(2.0, 3.0),
                u32::MAX,
                255,
                &Mat2D::default(),
                &transforms
            ),
            Vec2D::new(12.0, 23.0),
        );
    }

    /// A lane whose index is past the skin's bones adds nothing, as a zero
    /// weight does; the other lanes deform as before.
    #[test]
    fn a_lane_past_the_skins_bones_adds_nothing() {
        // Two transforms: the skin's own (identity) and one bone.
        let transforms = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 10.0, 20.0];
        let point = Vec2D::new(2.0, 3.0);
        // Lane 0 names bone 1 at full weight; lane 1 names bone 9, which the
        // skin does not have.
        let indices = 1 | (9 << 8);
        let alone = Weight::deform(point, 1, 255, &Mat2D::default(), &transforms);
        let with_missing = Weight::deform(
            point,
            indices,
            255 | (255 << 8),
            &Mat2D::default(),
            &transforms,
        );
        assert_eq!(alone, Vec2D::new(12.0, 23.0));
        assert_eq!(with_missing, alone);
    }

    #[test]
    fn deform_matches_pinned_fused_weight_accumulation() {
        let bone_transforms = [
            1.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.797685921,
            -0.00870515127,
            0.00870512333,
            0.797685862,
            1.2355957,
            100.055695,
            -0.187692404,
            -0.775338828,
            0.771069884,
            -0.205327198,
            284.760468,
            272.738983,
            -0.246825233,
            0.974436581,
            -0.969326734,
            -0.224662051,
            300.711243,
            -294.504639,
        ];
        let world = Mat2D::new(
            0.835797548,
            -0.167389423,
            0.159021586,
            0.884335815,
            352.651398,
            220.692368,
        );
        let indices = 1 | (2 << 8) | (3 << 16);
        let weights = 100 | (100 << 8) | (55 << 16);

        let result = Weight::deform(
            Vec2D::new(12.345678, -27.3720322),
            indices,
            weights,
            &world,
            &bone_transforms,
        );
        assert_eq!(result.x.to_bits(), 0x4383_41c7);
        assert_eq!(result.y.to_bits(), 0x42a7_0c34);
    }
}
