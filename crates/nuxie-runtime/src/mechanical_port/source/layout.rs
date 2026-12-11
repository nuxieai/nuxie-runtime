#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Fit {
    Fill,
    Contain,
    Cover,
    FitWidth,
    FitHeight,
    None,
    ScaleDown,
    Layout,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alignment {
    x: f32,
    y: f32,
}

impl Alignment {
    pub const TOP_LEFT: Self = Self::new(-1.0, -1.0);
    pub const TOP_CENTER: Self = Self::new(0.0, -1.0);
    pub const TOP_RIGHT: Self = Self::new(1.0, -1.0);
    pub const CENTER_LEFT: Self = Self::new(-1.0, 0.0);
    pub const CENTER: Self = Self::new(0.0, 0.0);
    pub const CENTER_RIGHT: Self = Self::new(1.0, 0.0);
    pub const BOTTOM_LEFT: Self = Self::new(-1.0, 1.0);
    pub const BOTTOM_CENTER: Self = Self::new(0.0, 1.0);
    pub const BOTTOM_RIGHT: Self = Self::new(1.0, 1.0);

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub const fn x(&self) -> f32 {
        self.x
    }

    pub const fn y(&self) -> f32 {
        self.y
    }
}

impl Default for Alignment {
    fn default() -> Self {
        Self::new(0.0, 0.0)
    }
}

#[cfg(feature = "legacy-runtime")]
pub mod artboard_component_list_override;
#[cfg(feature = "legacy-runtime")]
pub mod axis;
#[cfg(feature = "legacy-runtime")]
pub mod axis_x;
#[cfg(feature = "legacy-runtime")]
pub mod axis_y;
#[cfg(feature = "legacy-runtime")]
pub mod grid_item_placement;
#[cfg(feature = "legacy-runtime")]
pub mod grid_track;
#[cfg(feature = "legacy-runtime")]
pub mod layout_component_style;
#[cfg(feature = "legacy-runtime")]
pub mod layout_data;
#[cfg(feature = "legacy-runtime")]
pub mod layout_enums;
#[cfg(feature = "legacy-runtime")]
pub mod layout_measure_mode;
#[cfg(feature = "legacy-runtime")]
pub mod layout_node_provider;
#[cfg(feature = "legacy-runtime")]
pub mod layout_node_style;
#[cfg(feature = "legacy-runtime")]
pub mod layout_participant;
#[cfg(feature = "legacy-runtime")]
pub mod layout_sizing_style;
#[cfg(feature = "legacy-runtime")]
pub mod layout_style_applier;
#[cfg(feature = "legacy-runtime")]
pub mod layout_tree;
#[cfg(feature = "legacy-runtime")]
pub mod n_sliced_node;
#[cfg(feature = "legacy-runtime")]
pub mod n_slicer;
#[cfg(feature = "legacy-runtime")]
pub mod n_slicer_details;
#[cfg(feature = "legacy-runtime")]
pub mod n_slicer_tile_mode;
#[cfg(feature = "legacy-runtime")]
pub mod style_overrider;

#[cfg(feature = "legacy-runtime")]
pub(crate) mod picture_layout_mode;
