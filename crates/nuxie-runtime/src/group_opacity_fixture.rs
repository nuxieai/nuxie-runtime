//! Hand-built files for an element that fades as one picture, shared by the
//! renderer's pixel and canvas tests and the runtime's hit tests. A scene is a
//! root artboard and the unit artboards its hosts name, each written in the
//! shape a test names: the compiler's shape for a box root, an empty record,
//! or no CSS record at all. A page is a published page's shape: a root that
//! holds its Screens as the rows of a list.
#![allow(dead_code)]
use crate::{
    CoreHandle, RuntimeArtboardInstanceHandle, RuntimeFileHandle,
    css_layout::{
        keys::{FADE_OUTSIDE, OVERFLOW_X, OVERFLOW_Y},
        record,
    },
    live_move_fixture::{V, bind, css_at, css_size, obj, paint_header},
    source::{
        generated::{
            core_registry::CoreRegistry, layout_component_base::LayoutComponentBase,
            world_transform_component_base::WorldTransformComponentBase,
        },
        layout_component::LayoutComponent,
    },
};

const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/roboto-input.ttf");

/// What a record says about overflow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overflow {
    #[default]
    Visible,
    Hidden,
    /// Hidden on the x axis alone. Computed, the y axis clips too.
    HiddenXOnly,
    /// `clip` on the x axis alone, which leaves the y axis visible.
    ClipXOnly,
}

/// An outer `box-shadow`, reaching `blur + spread` points past its box.
#[derive(Clone, Copy, Debug)]
pub struct BoxShadow {
    pub color: u32,
    pub blur: f32,
    pub spread: f32,
}

/// A CSS box placed with absolute insets.
#[derive(Clone, Debug, Default)]
pub struct Block {
    /// Its component's name, "box" when none is given.
    pub name: Option<&'static str>,
    pub at: (f32, f32),
    pub size: (f32, f32),
    pub color: Option<u32>,
    /// Its own `opacity`, 1 when none is given.
    pub opacity: Option<f32>,
    pub rotation: f32,
    pub scale: Option<(f32, f32)>,
    pub stroke: Option<(f32, u32)>,
    /// `Stroke.transformAffectsStroke`, omitted (default true) when `None`.
    pub stroke_transform_affects: Option<bool>,
    pub scroll: bool,
    pub overflow: Overflow,
    /// Its style's corner radius in points, linked on every corner.
    pub radius: Option<f32>,
    /// `display: none` in its record.
    pub display_none: bool,
    /// Its record's `visibility`: hidden for true, visible for false, and
    /// nothing written, so it inherits, for None.
    pub visibility_hidden: Option<bool>,
    pub shadow: Option<BoxShadow>,
    pub items: Vec<Item>,
    /// Its `fadeOutside`, which a Screen's `MARKS` animation keys on its
    /// record. None keys nothing, so it reads the default, 0.
    pub mark: Option<f32>,
}

/// A host of a unit. With `layout` it is a layout-sized host whose item record
/// carries `overflow`. Without it, a plain host at `at`.
#[derive(Clone, Debug)]
pub struct Host {
    pub name: &'static str,
    pub unit: usize,
    pub at: (f32, f32),
    pub opacity: f32,
    pub layout: Option<(f32, f32)>,
    pub overflow: Overflow,
}

impl Host {
    pub fn plain(name: &'static str, unit: usize, at: (f32, f32), opacity: f32) -> Self {
        Self {
            name,
            unit,
            at,
            opacity,
            layout: None,
            overflow: Overflow::Visible,
        }
    }
}

/// A styled text title in the file's font, for tests exercising stroke,
/// feather, overflow, alignment, and glyph overshoot past the line box.
#[derive(Clone, Debug)]
pub struct StyledTitle {
    pub at: (f32, f32),
    pub size: (f32, f32),
    pub text: &'static str,
    pub color: u32,
    pub font_size: f32,
    pub line_height: f32,
    /// Optional stroke on the TextStylePaint: `(thickness, color, join)`.
    /// Join: 0 = miter, 1 = round, 2 = bevel.
    pub stroke: Option<(f32, u32, u64)>,
    /// Optional outer feather on the fill: `(strength, offset_x, offset_y)`.
    pub feather: Option<(f32, f32, f32)>,
    /// Optional feather on the stroke: `(strength, offset_x, offset_y, inner)`.
    pub stroke_feather: Option<(f32, f32, f32, bool)>,
    /// `TextOverflow` raw enum value: 0 = visible, 1 = hidden, 2 = clipped,
    /// 3 = ellipsis, 4 = fit.
    pub overflow: u64,
    /// `TextAlign` raw enum value: 0 = left, 1 = right, 2 = center.
    pub align: u64,
    /// Optional `TextSizing` raw enum value: 0 = autoWidth, 1 = autoHeight, 2 = fixed.
    pub sizing: u64,
}

/// One entry of a draw list, in file order.
#[derive(Clone, Debug)]
pub enum Item {
    Block(Block),
    /// The file's picture at its natural size, its top left at `at`.
    Photo {
        at: (f32, f32),
    },
    /// The file's picture scaled by `scale`, its top left at `at`.
    ScaledPhoto {
        at: (f32, f32),
        scale: (f32, f32),
    },
    /// A text title in the file's font, its top left at `at`.
    Title {
        at: (f32, f32),
        size: (f32, f32),
        text: &'static str,
        color: u32,
    },
    /// A text title with configurable size, stroke, feather, overflow and alignment.
    StyledTitle(StyledTitle),
    Host(Host),
    /// A Rive rectangle, with no CSS of its own. In a Rive artboard the first
    /// one written draws on top.
    Shape {
        at: (f32, f32),
        size: (f32, f32),
        color: u32,
    },
    /// The Shape the compiler writes to root a picture in a CSS box, "Image
    /// View", which draws before the image and beside it: centered at `at`,
    /// with no path and no paints.
    PaintlessShape {
        at: (f32, f32),
    },
    /// A Rive Shape with an open `PointsPath` through straight vertices in its
    /// parent's space and one `Stroke`.
    StrokedPath {
        points: Vec<(f32, f32)>,
        thickness: f32,
        color: u32,
        /// `StrokeCap`: 0 = butt, 1 = round, 2 = square.
        cap: u64,
        transform_affects_stroke: bool,
    },
    /// A non-CSS `LayoutComponent` with `scale` and one `Stroke`, placed either
    /// directly on the box or on a child `ForegroundLayoutDrawable`.
    StrokedLayoutBox {
        at: (f32, f32),
        size: (f32, f32),
        scale: (f32, f32),
        thickness: f32,
        color: u32,
        transform_affects_stroke: bool,
        foreground: bool,
    },
    /// A non-CSS `LayoutComponent` holding a paintless `ForegroundLayoutDrawable`.
    PaintlessForeground {
        at: (f32, f32),
        size: (f32, f32),
    },
    /// An empty `ArtboardComponentList`.
    EmptyList,
    /// A `TextInput`, optionally holding a child `TextInputText` helper drawable.
    TextInput {
        at: (f32, f32),
        with_text_drawable: bool,
    },
    /// A `ScriptedDrawable` with no bound override.
    ScriptedDrawable,
    /// A video at its poster's natural size, its top left at `at`. It plays
    /// nothing, and its poster is the file's picture.
    Video {
        at: (f32, f32),
    },
    /// A Rive node, with no CSS of its own, at `opacity`, holding `items`.
    Group {
        opacity: f32,
        items: Vec<Item>,
    },
    /// A translated (non-CSS) LayoutComponent holding `items`.
    TranslatedBox {
        at: (f32, f32),
        size: (f32, f32),
        clip: bool,
        items: Vec<Item>,
    },
    /// A Rive Node with a visible ClippingShape over `at`/`size` (in artboard
    /// space) covering `items`.
    Clipped {
        at: (f32, f32),
        size: (f32, f32),
        items: Vec<Item>,
    },
    /// A Rive Node with a visible alpha LayerMask whose source is a white
    /// rectangle at `at`/`size` (in artboard space) covering `items`.
    Masked {
        at: (f32, f32),
        size: (f32, f32),
        items: Vec<Item>,
    },
    /// A Rive Node with a visible alpha LayerMask whose source node holds
    /// `source_items` and whose masked node holds `items`, plus a visible
    /// `ClippingShape` over `clip_at`/`clip_size` attached to the source node
    /// (`clip_on_source: true`) or to the masked node (`false`).
    MaskedClipped {
        clip_at: (f32, f32),
        clip_size: (f32, f32),
        clip_on_source: bool,
        source_items: Vec<Item>,
        items: Vec<Item>,
    },
}

/// An artboard: the root, or a unit a host names.
#[derive(Clone, Debug)]
pub struct Unit {
    pub size: (f32, f32),
    /// Writes a `LayoutCssStyle` record. Without one the artboard is Rive-made.
    pub css: bool,
    pub overflow: Overflow,
    pub frame_clip: bool,
    pub background: Option<u32>,
    pub radius: f32,
    /// A solid border on every side: its width and color.
    pub border: Option<(f32, u32)>,
    pub shadow: Option<BoxShadow>,
    /// Carries an enabled `BitmapCache`.
    pub cached: bool,
    pub offset: (f32, f32),
    pub rotation: f32,
    pub scale: (f32, f32),
    pub items: Vec<Item>,
}

impl Unit {
    /// A CSS artboard with an empty record and no frame clip.
    pub fn css(width: f32, height: f32) -> Self {
        Self {
            size: (width, height),
            css: true,
            overflow: Overflow::Visible,
            frame_clip: false,
            background: None,
            radius: 0.0,
            border: None,
            shadow: None,
            cached: false,
            offset: (0.0, 0.0),
            rotation: 0.0,
            scale: (1.0, 1.0),
            items: Vec::new(),
        }
    }
    /// The compiler's shape for a box root: `clip: false` and a record whose
    /// overflow is hidden on both axes.
    pub fn compiled(width: f32, height: f32) -> Self {
        Self {
            overflow: Overflow::Hidden,
            ..Self::css(width, height)
        }
    }
    /// A Rive-made artboard: no CSS record, and a frame clip as Rive writes.
    pub fn rive(width: f32, height: f32) -> Self {
        Self {
            css: false,
            frame_clip: true,
            ..Self::css(width, height)
        }
    }
}

/// A file: `root` is its default artboard, and a host's `unit` indexes `units`.
#[derive(Clone, Debug)]
pub struct Scene {
    pub root: Unit,
    pub units: Vec<Unit>,
    /// PNG bytes for `Item::Photo`.
    pub photo: Option<Vec<u8>>,
}

impl Scene {
    /// A CSS root of `size` with one plain host of `unit` at `at`.
    pub fn hosted(size: (f32, f32), unit: Unit, at: (f32, f32), opacity: f32) -> Self {
        Self {
            root: Unit {
                items: vec![Item::Host(Host::plain("host", 0, at, opacity))],
                ..Unit::css(size.0, size.1)
            },
            units: vec![unit],
            photo: None,
        }
    }
    fn holds(&self, wanted: fn(&Item) -> bool) -> bool {
        fn within(items: &[Item], wanted: fn(&Item) -> bool) -> bool {
            items.iter().any(|item| match item {
                Item::Block(block) => within(&block.items, wanted),
                Item::Group { items, .. }
                | Item::TranslatedBox { items, .. }
                | Item::Clipped { items, .. }
                | Item::Masked { items, .. } => within(items, wanted),
                Item::MaskedClipped {
                    source_items,
                    items,
                    ..
                } => within(source_items, wanted) || within(items, wanted),
                item => wanted(item),
            })
        }
        std::iter::once(&self.root)
            .chain(&self.units)
            .any(|unit| within(&unit.items, wanted))
    }
    pub fn bytes(&self) -> Vec<u8> {
        use V::*;
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        let mut assets = Assets::default();
        let mut next = 0;
        if let Some(photo) = &self.photo {
            obj(&mut b, "ImageAsset", &[("assetId", U(next))]);
            obj(&mut b, "FileAssetContents", &[("bytes", Bytes(photo))]);
            assets.photo = next;
            next += 1;
        }
        if self.holds(|item| matches!(item, Item::Title { .. } | Item::StyledTitle(_))) {
            obj(&mut b, "FontAsset", &[("assetId", U(next))]);
            obj(&mut b, "FileAssetContents", &[("bytes", Bytes(FONT))]);
            assets.font = next;
            next += 1;
        }
        if self.holds(|item| matches!(item, Item::Video { .. })) {
            obj(
                &mut b,
                "VideoAsset",
                &[
                    ("sourceKey", S("asset:clip")),
                    ("contentType", S("video/mp4")),
                ],
            );
            assets.video = next;
        }
        for (index, unit) in std::iter::once(&self.root).chain(&self.units).enumerate() {
            let marks = write_artboard(&mut b, &format!("artboard {index}"), unit, assets, None);
            assert!(marks.is_empty(), "a mark is read on a Screen");
        }
        b
    }
}

/// A published page's shape: a root named "Page", with no CSS record, that
/// holds the list "screens". The compiler writes the root to clip by its
/// frame, and `clips` says whether it does. With `bound` the list is bound to
/// the page's model, whose items name each Screen in order, so binding the
/// model mounts one row per Screen. Without it the list starts empty. Each
/// Screen is a `Unit` with a view model of its own, artboard 1 onward, and its
/// record sizes it to its artboard, so it fills the page. A Screen here holds
/// no host, photo or title.
///
/// With `keyed` each Screen also carries the animations `KEYED_SCREEN`
/// names, which play only when a test applies one to a row. A Screen with a
/// marked box carries `MARKS` too.
///
/// With `fade` the list sits in "Fade", a CSS box at (0, 0) at that opacity,
/// of `fade_size`, the page's size unless a test says otherwise, with
/// `fade_overflow` its overflow, hidden on both axes unless a test says
/// otherwise, so it holds its fade and draws the Screens as one picture. With
/// `fade_color` too, Fade paints that background under the list. With `virtualized` too, Fade carries a
/// `ScrollConstraint` that virtualizes, so the list draws only the rows in
/// its window.
#[derive(Clone, Debug)]
pub struct Page {
    pub size: (f32, f32),
    pub clips: bool,
    pub bound: bool,
    pub keyed: bool,
    pub fade: Option<f32>,
    pub fade_overflow: Overflow,
    pub fade_size: (f32, f32),
    pub fade_color: Option<u32>,
    pub virtualized: bool,
    /// When set, wraps "screens" in a Node with an alpha LayerMask whose source
    /// is a white rectangle at `(at, size)`.
    pub mask: Option<((f32, f32), (f32, f32))>,
    pub screens: Vec<(&'static str, Unit)>,
    /// Extra unit artboards written after `screens`, addressable by `Item::Host`
    /// with `unit = screens.len() + index`.
    pub units: Vec<Unit>,
}

/// A keyed Screen's animations, each a single key at frame 0: its `clip` on
/// and off, and its record's overflow hidden and visible on both axes.
pub const KEYED_SCREEN: [&str; 4] = ["clip on", "clip off", "overflow hidden", "overflow visible"];

/// A Screen's animation that keys each marked box's `fadeOutside` to its
/// mark, held from frame 0, as a step's timeline writes one. It plays only
/// when a test applies it to a row.
pub const MARKS: &str = "marks";

impl Page {
    /// A bound page of `size` whose root clips, as the compiler writes one,
    /// holding one Screen named "Screen".
    pub fn one(size: (f32, f32), screen: Unit) -> Self {
        Self {
            size,
            clips: true,
            bound: true,
            keyed: false,
            fade: None,
            fade_overflow: Overflow::Hidden,
            fade_size: size,
            fade_color: None,
            virtualized: false,
            mask: None,
            screens: vec![("Screen", screen)],
            units: Vec::new(),
        }
    }
    fn holds_title(&self) -> bool {
        fn within(items: &[Item]) -> bool {
            items.iter().any(|item| match item {
                Item::Block(block) => within(&block.items),
                Item::Group { items, .. }
                | Item::TranslatedBox { items, .. }
                | Item::Clipped { items, .. }
                | Item::Masked { items, .. } => within(items),
                Item::MaskedClipped {
                    source_items,
                    items,
                    ..
                } => within(source_items) || within(items),
                Item::Title { .. } | Item::StyledTitle(_) => true,
                _ => false,
            })
        }
        self.screens
            .iter()
            .map(|(_, unit)| unit)
            .chain(&self.units)
            .any(|unit| within(&unit.items))
    }
    pub fn bytes(&self) -> Vec<u8> {
        use V::*;
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        let mut assets = Assets::default();
        if self.holds_title() {
            obj(&mut b, "FontAsset", &[("assetId", U(0))]);
            obj(&mut b, "FileAssetContents", &[("bytes", Bytes(FONT))]);
            assets.font = 0;
        }
        let page_model = self.screens.len() as u64;
        for (index, (name, _)) in self.screens.iter().enumerate() {
            obj(&mut b, "ViewModel", &[("name", S(name))]);
            obj(
                &mut b,
                "ViewModelInstance",
                &[("viewModelId", U(index as u64))],
            );
        }
        obj(&mut b, "ViewModel", &[("name", S("Page"))]);
        obj(&mut b, "ViewModelPropertyList", &[("name", S("screens"))]);
        obj(
            &mut b,
            "ViewModelInstance",
            &[("viewModelId", U(page_model))],
        );
        obj(
            &mut b,
            "ViewModelInstanceList",
            &[("viewModelPropertyId", U(0))],
        );
        for index in 0..page_model {
            obj(
                &mut b,
                "ViewModelInstanceListItem",
                &[("viewModelId", U(index)), ("viewModelInstanceId", U(0))],
            );
        }
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("Page")),
                ("viewModelId", U(page_model)),
                ("width", F(self.size.0)),
                ("height", F(self.size.1)),
                ("clip", B(self.clips)),
            ],
        );
        let mut next = 1u64;
        let mut list_parent = 0;
        if let Some(fade) = self.fade {
            let fade_id = next;
            next += 1;
            obj(
                &mut b,
                "LayoutComponent",
                &[
                    ("name", S("Fade")),
                    ("parentId", U(0)),
                    ("styleId", U(next)),
                    ("opacity", F(fade)),
                ],
            );
            obj(&mut b, "LayoutComponentStyle", &[("parentId", U(fade_id))]);
            next += 1;
            let mut record = vec![("parentId", U(fade_id))];
            record.extend(css_at(0.0, 0.0, self.fade_size.0, self.fade_size.1));
            record.extend(overflow(self.fade_overflow));
            obj(&mut b, "LayoutCssStyle", &record);
            next += 1;
            if self.virtualized {
                obj(
                    &mut b,
                    "ScrollConstraint",
                    &[("parentId", U(fade_id)), ("virtualize", B(true))],
                );
                next += 1;
            }
            if let Some(color) = self.fade_color {
                let fill = next;
                next += 1;
                obj(&mut b, "Fill", &[("parentId", U(fade_id))]);
                obj(
                    &mut b,
                    "SolidColor",
                    &[("parentId", U(fill)), ("colorValue", Color(color))],
                );
                next += 1;
            }
            list_parent = fade_id;
        }
        if let Some((at, size)) = self.mask {
            let source = next;
            next += 1;
            obj(
                &mut b,
                "Node",
                &[("name", S("mask source")), ("parentId", U(0))],
            );
            let shape = next;
            next += 1;
            obj(
                &mut b,
                "Shape",
                &[
                    ("parentId", U(source)),
                    ("x", F(at.0 + size.0 / 2.0)),
                    ("y", F(at.1 + size.1 / 2.0)),
                ],
            );
            obj(
                &mut b,
                "Rectangle",
                &[
                    ("parentId", U(shape)),
                    ("width", F(size.0)),
                    ("height", F(size.1)),
                ],
            );
            next += 1;
            let fill = next;
            next += 1;
            obj(&mut b, "Fill", &[("parentId", U(shape))]);
            obj(
                &mut b,
                "SolidColor",
                &[("parentId", U(fill)), ("colorValue", Color(0xffff_ffff))],
            );
            next += 1;
            let content = next;
            next += 1;
            obj(
                &mut b,
                "Node",
                &[("name", S("masked")), ("parentId", U(list_parent))],
            );
            obj(
                &mut b,
                "LayerMask",
                &[("parentId", U(content)), ("sourceId", U(source))],
            );
            let _ = next;
            list_parent = content;
        }
        obj(
            &mut b,
            "ArtboardComponentList",
            &[("name", S("screens")), ("parentId", U(list_parent))],
        );
        if self.bound {
            bind(&mut b, 800, &[page_model as u8, 0]);
        }
        for (index, (name, screen)) in self.screens.iter().enumerate() {
            let marks = write_artboard(&mut b, name, screen, assets, Some(index as u64));
            if !marks.is_empty() {
                write_marks(&mut b, &marks);
            }
            if self.keyed {
                write_screen_keys(&mut b);
            }
        }
        for (index, unit) in self.units.iter().enumerate() {
            let marks = write_artboard(&mut b, &format!("unit {index}"), unit, assets, None);
            assert!(marks.is_empty(), "a mark is read on a Screen");
        }
        b
    }
}

/// Writes `KEYED_SCREEN`'s animations for the Screen just written: the root is
/// its object 0 and its record its object 1.
fn write_screen_keys(b: &mut Vec<u8>) {
    use V::*;
    let [clip_on, clip_off, hidden, visible] = KEYED_SCREEN;
    let clip = u64::from(LayoutComponentBase::CLIP_PROPERTY_KEY);
    for (name, value) in [(clip_on, true), (clip_off, false)] {
        animation(b, name);
        obj(b, "KeyedObject", &[("objectId", U(0))]);
        obj(b, "KeyedProperty", &[("propertyKey", U(clip))]);
        obj(b, "KeyFrameBool", &[("frame", U(0)), ("value", B(value))]);
    }
    for (name, value) in [(hidden, 2), (visible, 0)] {
        animation(b, name);
        obj(b, "KeyedObject", &[("objectId", U(1))]);
        for key in [OVERFLOW_X, OVERFLOW_Y] {
            obj(b, "KeyedProperty", &[("propertyKey", U(u64::from(key)))]);
            obj(b, "KeyFrameUint", &[("frame", U(0)), ("value", U(value))]);
        }
    }
}

/// Writes `MARKS` for the Screen just written: each marked record, by its
/// object number, held at its mark.
fn write_marks(b: &mut Vec<u8>, marks: &[(u64, f32)]) {
    use V::*;
    animation(b, MARKS);
    for &(record, mark) in marks {
        obj(b, "KeyedObject", &[("objectId", U(record))]);
        obj(
            b,
            "KeyedProperty",
            &[("propertyKey", U(u64::from(FADE_OUTSIDE)))],
        );
        obj(
            b,
            "KeyFrameDouble",
            &[
                ("frame", U(0)),
                ("value", F(mark)),
                ("interpolationType", U(0)),
            ],
        );
    }
}

fn animation(b: &mut Vec<u8>, name: &str) {
    use V::*;
    obj(
        b,
        "LinearAnimation",
        &[
            ("name", S(name)),
            ("fps", U(60)),
            ("duration", U(60)),
            ("loopValue", U(0)),
        ],
    );
}

/// Binds `root`'s default model and settles it, as a host does, so a bound
/// page mounts its rows.
pub fn bind_page(file: &RuntimeFileHandle, root: &RuntimeArtboardInstanceHandle) {
    let model = file
        .with_file(|file| file.create_default_view_model_instance_for_artboard(root.core_handle()))
        .expect("the page's model");
    root.bind_view_model_instance(Some(model));
    root.advance_default(0.0);
}

/// The row of the Screen named `name` on the page `root`.
pub fn screen_row(
    root: &RuntimeArtboardInstanceHandle,
    name: &str,
) -> RuntimeArtboardInstanceHandle {
    crate::live_move::screens(root)
        .expect("the page's screens")
        .remove(name)
        .unwrap_or_else(|| panic!("a Screen row named {name}"))
}

/// Writes `value` to a row's own `opacity`, as a keyed `ScreenOpacity` does.
pub fn set_row_opacity(row: &RuntimeArtboardInstanceHandle, value: f32) {
    assert!(CoreRegistry::set_double_handle(
        &row.core_handle(),
        i32::from(WorldTransformComponentBase::OPACITY_PROPERTY_KEY),
        value
    ));
}

/// A row's own `opacity`.
pub fn row_opacity(row: &RuntimeArtboardInstanceHandle) -> f32 {
    CoreRegistry::get_double_handle(
        &row.core_handle(),
        i32::from(WorldTransformComponentBase::OPACITY_PROPERTY_KEY),
    )
    .expect("a row's opacity")
}

/// The `LayoutCssStyle` record of a CSS artboard.
pub fn artboard_record(artboard: &RuntimeArtboardInstanceHandle) -> CoreHandle {
    artboard
        .with_artboard(|artboard| artboard.css_record())
        .expect("an artboard with a record")
}

#[derive(Clone, Copy, Default)]
struct Assets {
    photo: u64,
    font: u64,
    video: u64,
}

/// Writes one artboard's objects, numbering them as the file does.
struct Board<'a> {
    b: &'a mut Vec<u8>,
    next: u64,
    assets: Assets,
    /// Each marked box's record, by its object number, and its mark.
    marks: Vec<(u64, f32)>,
}

impl Board<'_> {
    fn add(&mut self, kind: &str, props: &[(&str, V<'_>)]) -> u64 {
        obj(self.b, kind, props);
        self.next += 1;
        self.next - 1
    }
    /// Paints in the order CSS stacks them: shadow, background, border.
    fn paints(
        &mut self,
        parent: u64,
        shadow: Option<BoxShadow>,
        color: Option<u32>,
        border: Option<u32>,
    ) {
        use V::*;
        if let Some(shadow) = shadow {
            let fill = self.add("Fill", &[("parentId", U(parent))]);
            self.add(
                "SolidColor",
                &[("parentId", U(fill)), ("colorValue", Color(shadow.color))],
            );
            let feather = self.add(
                "Feather",
                &[
                    ("parentId", U(fill)),
                    ("spaceValue", U(1)),
                    ("strength", F(shadow.blur)),
                ],
            );
            self.add(
                "BoxShadow",
                &[("parentId", U(feather)), ("spread", F(shadow.spread))],
            );
        }
        if let Some(color) = color {
            let fill = self.add("Fill", &[("parentId", U(parent))]);
            self.add(
                "SolidColor",
                &[("parentId", U(fill)), ("colorValue", Color(color))],
            );
        }
        if let Some(color) = border {
            let stroke = self.add("Stroke", &[("parentId", U(parent))]);
            self.add(
                "SolidColor",
                &[("parentId", U(stroke)), ("colorValue", Color(color))],
            );
            self.add("BoxBorder", &[("parentId", U(stroke))]);
        }
    }
    fn item(&mut self, parent: u64, css_parent: bool, item: &Item) {
        use V::*;
        match item {
            Item::Block(block) => {
                let style = self.next + 1;
                let mut props = vec![
                    ("name", S(block.name.unwrap_or("box"))),
                    ("parentId", U(parent)),
                    ("styleId", U(style)),
                ];
                if let Some(opacity) = block.opacity {
                    props.push(("opacity", F(opacity)));
                }
                if block.rotation != 0.0 {
                    props.push(("rotation", F(block.rotation)));
                }
                if let Some((sx, sy)) = block.scale {
                    props.push(("scaleX", F(sx)));
                    props.push(("scaleY", F(sy)));
                }
                let id = self.add("LayoutComponent", &props);
                let mut style = vec![("parentId", U(id))];
                if let Some(radius) = block.radius {
                    style.push(("cornerRadiusTL", F(radius)));
                }
                self.add("LayoutComponentStyle", &style);
                let mut record = vec![("parentId", U(id))];
                record.extend(css_at(block.at.0, block.at.1, block.size.0, block.size.1));
                record.extend(overflow(block.overflow));
                if block.display_none {
                    record.push(("display", U(3)));
                }
                if let Some(hidden) = block.visibility_hidden {
                    record.push(("visibility", U(u64::from(hidden))));
                }
                let record = self.add("LayoutCssStyle", &record);
                if let Some(mark) = block.mark {
                    self.marks.push((record, mark));
                }
                if block.scroll {
                    self.add(
                        "ScrollConstraint",
                        &[
                            ("parentId", U(id)),
                            ("directionValue", U(2)),
                            ("infinite", B(true)),
                        ],
                    );
                }
                self.paints(id, block.shadow, block.color, None);
                if let Some((thickness, color)) = block.stroke {
                    let mut stroke_props = vec![("parentId", U(id)), ("thickness", F(thickness))];
                    if let Some(affects) = block.stroke_transform_affects {
                        stroke_props.push(("transformAffectsStroke", B(affects)));
                    }
                    let stroke = self.add("Stroke", &stroke_props);
                    self.add(
                        "SolidColor",
                        &[("parentId", U(stroke)), ("colorValue", Color(color))],
                    );
                }
                for child in &block.items {
                    self.item(id, true, child);
                }
            }
            Item::Photo { at } => {
                let asset = self.assets.photo;
                self.add(
                    "Image",
                    &[
                        ("parentId", U(parent)),
                        ("assetId", U(asset)),
                        ("x", F(at.0)),
                        ("y", F(at.1)),
                        ("originX", F(0.0)),
                        ("originY", F(0.0)),
                    ],
                );
            }
            Item::ScaledPhoto { at, scale } => {
                let asset = self.assets.photo;
                self.add(
                    "Image",
                    &[
                        ("parentId", U(parent)),
                        ("assetId", U(asset)),
                        ("x", F(at.0)),
                        ("y", F(at.1)),
                        ("scaleX", F(scale.0)),
                        ("scaleY", F(scale.1)),
                        ("originX", F(0.0)),
                        ("originY", F(0.0)),
                    ],
                );
            }
            Item::Title {
                at,
                size,
                text,
                color,
            } => {
                let font = self.assets.font;
                let id = self.add(
                    "Text",
                    &[
                        ("parentId", U(parent)),
                        ("x", F(at.0)),
                        ("y", F(at.1)),
                        ("sizingValue", U(2)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                        ("wrapValue", U(1)),
                    ],
                );
                let style = self.add(
                    "TextStylePaint",
                    &[
                        ("parentId", U(id)),
                        ("fontSize", F(32.0)),
                        ("fontAssetId", U(font)),
                        ("lineHeight", F(36.0)),
                    ],
                );
                let fill = self.add("Fill", &[("parentId", U(style))]);
                self.add(
                    "SolidColor",
                    &[("parentId", U(fill)), ("colorValue", Color(*color))],
                );
                self.add(
                    "TextValueRun",
                    &[
                        ("parentId", U(id)),
                        ("styleId", U(style)),
                        ("text", S(text)),
                    ],
                );
            }
            Item::StyledTitle(spec) => {
                let font = self.assets.font;
                let id = self.add(
                    "Text",
                    &[
                        ("parentId", U(parent)),
                        ("x", F(spec.at.0)),
                        ("y", F(spec.at.1)),
                        ("sizingValue", U(spec.sizing)),
                        ("width", F(spec.size.0)),
                        ("height", F(spec.size.1)),
                        ("overflowValue", U(spec.overflow)),
                        ("alignValue", U(spec.align)),
                        ("wrapValue", U(1)),
                    ],
                );
                let style = self.add(
                    "TextStylePaint",
                    &[
                        ("parentId", U(id)),
                        ("fontSize", F(spec.font_size)),
                        ("fontAssetId", U(font)),
                        ("lineHeight", F(spec.line_height)),
                    ],
                );
                let fill = self.add("Fill", &[("parentId", U(style))]);
                self.add(
                    "SolidColor",
                    &[("parentId", U(fill)), ("colorValue", Color(spec.color))],
                );
                if let Some((strength, ox, oy)) = spec.feather {
                    self.add(
                        "Feather",
                        &[
                            ("parentId", U(fill)),
                            ("spaceValue", U(1)),
                            ("strength", F(strength)),
                            ("offsetX", F(ox)),
                            ("offsetY", F(oy)),
                        ],
                    );
                }
                if let Some((thickness, stroke_color, join)) = spec.stroke {
                    let stroke = self.add(
                        "Stroke",
                        &[
                            ("parentId", U(style)),
                            ("thickness", F(thickness)),
                            ("join", U(join)),
                            ("cap", U(1)),
                        ],
                    );
                    self.add(
                        "SolidColor",
                        &[("parentId", U(stroke)), ("colorValue", Color(stroke_color))],
                    );
                    if let Some((strength, ox, oy, inner)) = spec.stroke_feather {
                        self.add(
                            "Feather",
                            &[
                                ("parentId", U(stroke)),
                                ("spaceValue", U(1)),
                                ("strength", F(strength)),
                                ("offsetX", F(ox)),
                                ("offsetY", F(oy)),
                                ("inner", B(inner)),
                            ],
                        );
                    }
                }
                self.add(
                    "TextValueRun",
                    &[
                        ("parentId", U(id)),
                        ("styleId", U(style)),
                        ("text", S(spec.text)),
                    ],
                );
            }
            Item::Host(host) => {
                let mut props = vec![
                    ("name", S(host.name)),
                    ("parentId", U(parent)),
                    // The root is artboard 0, so unit n is artboard n + 1.
                    ("artboardId", U(host.unit as u64 + 1)),
                ];
                if host.opacity != 1.0 {
                    props.push(("opacity", F(host.opacity)));
                }
                match host.layout {
                    None => {
                        props.extend([("x", F(host.at.0)), ("y", F(host.at.1))]);
                        let id = self.add("NestedArtboard", &props);
                        if css_parent {
                            self.add("LayoutCssStyle", &[("parentId", U(id))]);
                        }
                    }
                    Some((width, height)) => {
                        let id = self.add("NestedArtboardLayout", &props);
                        let mut record = vec![("parentId", U(id))];
                        record.extend(css_size(width, height));
                        record.extend(overflow(host.overflow));
                        self.add("LayoutCssStyle", &record);
                    }
                }
            }
            Item::Shape { at, size, color } => {
                let id = self.add(
                    "Shape",
                    &[
                        ("parentId", U(parent)),
                        ("x", F(at.0 + size.0 / 2.0)),
                        ("y", F(at.1 + size.1 / 2.0)),
                    ],
                );
                self.add(
                    "Rectangle",
                    &[
                        ("parentId", U(id)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                    ],
                );
                let fill = self.add("Fill", &[("parentId", U(id))]);
                self.add(
                    "SolidColor",
                    &[("parentId", U(fill)), ("colorValue", Color(*color))],
                );
            }
            Item::PaintlessShape { at } => {
                self.add(
                    "Shape",
                    &[("parentId", U(parent)), ("x", F(at.0)), ("y", F(at.1))],
                );
            }
            Item::StrokedPath {
                points,
                thickness,
                color,
                cap,
                transform_affects_stroke,
            } => {
                let shape = self.add("Shape", &[("parentId", U(parent))]);
                let path = self.add(
                    "PointsPath",
                    &[("parentId", U(shape)), ("isClosed", B(false))],
                );
                for &(x, y) in points {
                    self.add(
                        "StraightVertex",
                        &[("parentId", U(path)), ("x", F(x)), ("y", F(y))],
                    );
                }
                let stroke = self.add(
                    "Stroke",
                    &[
                        ("parentId", U(shape)),
                        ("thickness", F(*thickness)),
                        ("cap", U(*cap)),
                        ("transformAffectsStroke", B(*transform_affects_stroke)),
                    ],
                );
                self.add(
                    "SolidColor",
                    &[("parentId", U(stroke)), ("colorValue", Color(*color))],
                );
            }
            Item::PaintlessForeground { at, size } => {
                let style = self.next + 1;
                let id = self.add(
                    "LayoutComponent",
                    &[
                        ("name", S("paintless_fg_host")),
                        ("parentId", U(parent)),
                        ("styleId", U(style)),
                        ("x", F(at.0)),
                        ("y", F(at.1)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                    ],
                );
                self.add("LayoutComponentStyle", &[("parentId", U(id))]);
                self.add("ForegroundLayoutDrawable", &[("parentId", U(id))]);
            }
            Item::EmptyList => {
                self.add(
                    "ArtboardComponentList",
                    &[("name", S("empty_list")), ("parentId", U(parent))],
                );
            }
            Item::TextInput {
                at,
                with_text_drawable,
            } => {
                let input = self.add(
                    "TextInput",
                    &[("parentId", U(parent)), ("x", F(at.0)), ("y", F(at.1))],
                );
                if *with_text_drawable {
                    self.add("TextInputText", &[("parentId", U(input))]);
                }
            }
            Item::ScriptedDrawable => {
                self.add("ScriptedDrawable", &[("parentId", U(parent))]);
            }
            Item::StrokedLayoutBox {
                at,
                size,
                scale,
                thickness,
                color,
                transform_affects_stroke,
                foreground,
            } => {
                let style = self.next + 1;
                let id = self.add(
                    "LayoutComponent",
                    &[
                        ("name", S("stroked_layout")),
                        ("parentId", U(parent)),
                        ("styleId", U(style)),
                        ("x", F(at.0)),
                        ("y", F(at.1)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                        ("scaleX", F(scale.0)),
                        ("scaleY", F(scale.1)),
                    ],
                );
                self.add("LayoutComponentStyle", &[("parentId", U(id))]);
                let paint_parent = if *foreground {
                    self.add("ForegroundLayoutDrawable", &[("parentId", U(id))])
                } else {
                    id
                };
                let stroke = self.add(
                    "Stroke",
                    &[
                        ("parentId", U(paint_parent)),
                        ("thickness", F(*thickness)),
                        ("transformAffectsStroke", B(*transform_affects_stroke)),
                    ],
                );
                self.add(
                    "SolidColor",
                    &[("parentId", U(stroke)), ("colorValue", Color(*color))],
                );
            }
            Item::Group { opacity, items } => {
                let id = self.add("Node", &[("parentId", U(parent)), ("opacity", F(*opacity))]);
                for child in items {
                    self.item(id, false, child);
                }
            }
            Item::TranslatedBox {
                at,
                size,
                clip,
                items,
            } => {
                let style = self.next + 1;
                let id = self.add(
                    "LayoutComponent",
                    &[
                        ("name", S("translated")),
                        ("parentId", U(parent)),
                        ("styleId", U(style)),
                        ("x", F(at.0)),
                        ("y", F(at.1)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                        ("clip", B(*clip)),
                    ],
                );
                self.add("LayoutComponentStyle", &[("parentId", U(id))]);
                for child in items {
                    self.item(id, false, child);
                }
            }
            Item::Clipped { at, size, items } => {
                let source = self.add("Node", &[("name", S("clip source")), ("parentId", U(0))]);
                let shape = self.add(
                    "Shape",
                    &[
                        ("parentId", U(source)),
                        ("x", F(at.0 + size.0 / 2.0)),
                        ("y", F(at.1 + size.1 / 2.0)),
                    ],
                );
                self.add(
                    "Rectangle",
                    &[
                        ("parentId", U(shape)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                    ],
                );
                let content = self.add("Node", &[("name", S("clipped")), ("parentId", U(parent))]);
                self.add(
                    "ClippingShape",
                    &[("parentId", U(content)), ("sourceId", U(source))],
                );
                for child in items {
                    self.item(content, css_parent, child);
                }
            }
            Item::Masked { at, size, items } => {
                let source = self.add("Node", &[("name", S("mask source")), ("parentId", U(0))]);
                let shape = self.add(
                    "Shape",
                    &[
                        ("parentId", U(source)),
                        ("x", F(at.0 + size.0 / 2.0)),
                        ("y", F(at.1 + size.1 / 2.0)),
                    ],
                );
                self.add(
                    "Rectangle",
                    &[
                        ("parentId", U(shape)),
                        ("width", F(size.0)),
                        ("height", F(size.1)),
                    ],
                );
                let fill = self.add("Fill", &[("parentId", U(shape))]);
                self.add(
                    "SolidColor",
                    &[("parentId", U(fill)), ("colorValue", Color(0xffff_ffff))],
                );
                let content = self.add("Node", &[("name", S("masked")), ("parentId", U(parent))]);
                self.add(
                    "LayerMask",
                    &[("parentId", U(content)), ("sourceId", U(source))],
                );
                for child in items {
                    self.item(content, css_parent, child);
                }
            }
            Item::MaskedClipped {
                clip_at,
                clip_size,
                clip_on_source,
                source_items,
                items,
            } => {
                let clip_source =
                    self.add("Node", &[("name", S("clip source")), ("parentId", U(0))]);
                let clip_rect = self.add(
                    "Shape",
                    &[
                        ("parentId", U(clip_source)),
                        ("x", F(clip_at.0 + clip_size.0 / 2.0)),
                        ("y", F(clip_at.1 + clip_size.1 / 2.0)),
                    ],
                );
                self.add(
                    "Rectangle",
                    &[
                        ("parentId", U(clip_rect)),
                        ("width", F(clip_size.0)),
                        ("height", F(clip_size.1)),
                    ],
                );
                let mask_source =
                    self.add("Node", &[("name", S("mask source")), ("parentId", U(0))]);
                let content = self.add("Node", &[("name", S("masked")), ("parentId", U(parent))]);
                let clip_parent = if *clip_on_source {
                    mask_source
                } else {
                    content
                };
                self.add(
                    "ClippingShape",
                    &[("parentId", U(clip_parent)), ("sourceId", U(clip_source))],
                );
                self.add(
                    "LayerMask",
                    &[("parentId", U(content)), ("sourceId", U(mask_source))],
                );
                for child in source_items {
                    self.item(mask_source, css_parent, child);
                }
                for child in items {
                    self.item(content, css_parent, child);
                }
            }
            Item::Video { at } => {
                let (asset, poster) = (self.assets.video, self.assets.photo);
                self.add(
                    "Video",
                    &[
                        ("parentId", U(parent)),
                        ("assetId", U(asset)),
                        ("posterAssetId", U(poster)),
                        ("x", F(at.0)),
                        ("y", F(at.1)),
                        ("originX", F(0.0)),
                        ("originY", F(0.0)),
                    ],
                );
            }
        }
    }
}

fn overflow(value: Overflow) -> Vec<(&'static str, V<'static>)> {
    match value {
        Overflow::Visible => Vec::new(),
        Overflow::Hidden => vec![("overflowX", V::U(2)), ("overflowY", V::U(2))],
        Overflow::HiddenXOnly => vec![("overflowX", V::U(2))],
        Overflow::ClipXOnly => vec![("overflowX", V::U(1))],
    }
}

/// The `LayoutCssStyle` record of the box named `name` in `artboard`, for a
/// test that writes to it while the file plays.
pub fn box_record(artboard: &RuntimeArtboardInstanceHandle, name: &str) -> CoreHandle {
    artboard
        .with_artboard(|artboard| artboard.find_handle::<LayoutComponent>(name))
        .and_then(|owner| {
            owner
                .with(|object| {
                    object
                        .as_container_component()
                        .and_then(|container| record::find_in(container.children()))
                })
                .flatten()
        })
        .unwrap_or_else(|| panic!("a box named {name} with a record"))
}

/// Writes one artboard, with `view_model` as its view model when one is given.
/// An artboard with a view model is a Screen, whose record sizes it to the
/// artboard. Answers its marked boxes' records and marks.
fn write_artboard(
    b: &mut Vec<u8>,
    name: &str,
    unit: &Unit,
    assets: Assets,
    view_model: Option<u64>,
) -> Vec<(u64, f32)> {
    use V::*;
    let mut board = Board {
        b,
        next: 0,
        assets,
        marks: Vec::new(),
    };
    let mut props = vec![
        ("name", S(name)),
        ("width", F(unit.size.0)),
        ("height", F(unit.size.1)),
        ("clip", B(unit.frame_clip)),
    ];
    if let Some(view_model) = view_model {
        props.push(("viewModelId", U(view_model)));
    }
    if unit.css {
        props.push(("styleId", U(2)));
    }
    if unit.offset.0 != 0.0 {
        props.push(("x", F(unit.offset.0)));
    }
    if unit.offset.1 != 0.0 {
        props.push(("y", F(unit.offset.1)));
    }
    if unit.rotation != 0.0 {
        props.push(("rotation", F(unit.rotation)));
    }
    if unit.scale.0 != 1.0 {
        props.push(("scaleX", F(unit.scale.0)));
    }
    if unit.scale.1 != 1.0 {
        props.push(("scaleY", F(unit.scale.1)));
    }
    board.add("Artboard", &props);
    if unit.css {
        let mut record = vec![("parentId", U(0))];
        if view_model.is_some() {
            record.extend(css_size(unit.size.0, unit.size.1));
        }
        record.extend(overflow(unit.overflow));
        if let Some((width, _)) = unit.border {
            record.extend([
                ("borderTop", F(width)),
                ("borderRight", F(width)),
                ("borderBottom", F(width)),
                ("borderLeft", F(width)),
            ]);
        }
        board.add("LayoutCssStyle", &record);
        let mut style = vec![("parentId", U(0))];
        if unit.radius > 0.0 {
            style.push(("cornerRadiusTL", F(unit.radius)));
        }
        board.add("LayoutComponentStyle", &style);
    }
    board.paints(
        0,
        unit.shadow,
        unit.background,
        unit.border.map(|(_, color)| color),
    );
    if unit.cached {
        board.add("BitmapCache", &[("parentId", U(0))]);
    }
    for item in &unit.items {
        board.item(0, unit.css, item);
    }
    board.marks
}
