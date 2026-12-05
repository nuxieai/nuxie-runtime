//! Island frames through the C edge, on CSS pages written by hand here.
//!
//! Oracle: each fixture's CSS. Every expected number below is worked out
//! from the boxes' sizes, insets, borders, paddings, opacities, transforms
//! and scroll offsets as the fixture writes them.
use super::*;
use nuxie_schema::definition_by_name;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;

/// One property value as the file writes it.
#[derive(Clone, Copy)]
enum V {
    U(u64),
    F(f32),
    S(&'static str),
}

type Props = Vec<(&'static str, V)>;

fn var(b: &mut Vec<u8>, mut n: u64) {
    while n >= 128 {
        b.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    b.push(n as u8);
}

/// The key of `kind`'s property `name`, its own or an ancestor's.
fn key(kind: &str, name: &str) -> u16 {
    let definition = definition_by_name(kind).unwrap_or_else(|| panic!("type {kind}"));
    std::iter::once(definition.name)
        .chain(definition.ancestors.iter().copied())
        .filter_map(definition_by_name)
        .flat_map(|definition| definition.properties)
        .find(|property| property.name == name)
        .unwrap_or_else(|| panic!("{kind}.{name}"))
        .key
        .int
}

/// One object of `kind` with `props`, then its terminator.
fn obj(b: &mut Vec<u8>, kind: &str, props: &[(&str, V)]) {
    let kind_key = definition_by_name(kind)
        .unwrap_or_else(|| panic!("type {kind}"))
        .type_key
        .int;
    var(b, kind_key.into());
    for (name, value) in props {
        var(b, key(kind, name).into());
        match value {
            V::U(n) => var(b, *n),
            V::F(v) => b.extend(v.to_le_bytes()),
            V::S(s) => {
                var(b, s.len() as u64);
                b.extend(s.as_bytes());
            }
        }
    }
    var(b, 0);
}

/// What an item is.
enum Kind {
    /// A CSS box: a `LayoutComponent` and its record.
    Box,
    /// A used component of the artboard at this index, sized by its record.
    Used(u64),
    /// A keyed list whose rows are the artboard at this index.
    Rows(u64),
    /// A text, which is not a box.
    Text,
    /// A text input with this text, named "editable".
    Input(&'static str),
    /// A closed path shape with these corners and a clipping shape on the
    /// parent that clips with it.
    Clip([(f32, f32); 4]),
    /// An ellipse shape centred at this point with this size, and a
    /// clipping shape on the parent that clips with it.
    Ellipse((f32, f32), (f32, f32)),
    /// A shape with no path, and a clipping shape on the parent that clips
    /// with it: it has nothing to clip with, so nothing it covers draws.
    EmptyClip,
    /// A BoxPaint on the parent, this percentage of its border box on each
    /// axis.
    BoxPaint(f32),
}

/// One item of an artboard.
struct Item {
    name: &'static str,
    kind: Kind,
    /// Its CSS record.
    css: Props,
    /// Its own properties: opacity, rotation, scale.
    own: Props,
    /// Its `LayoutComponentStyle`'s properties: corner radii.
    style: Props,
    /// The direction of the scroll constraint on it: 1 vertical.
    scroll: Option<(u64, f32)>,
    /// The role of the semantic data on it.
    role: Option<u64>,
    children: Vec<Item>,
}

fn item(name: &'static str, kind: Kind, css: Props, children: Vec<Item>) -> Item {
    Item {
        name,
        kind,
        css,
        own: Vec::new(),
        style: Vec::new(),
        scroll: None,
        role: None,
        children,
    }
}

fn boxed(name: &'static str, css: Props, children: Vec<Item>) -> Item {
    item(name, Kind::Box, css, children)
}

impl Item {
    fn own(mut self, own: Props) -> Self {
        self.own = own;
        self
    }

    /// Its style's corner radius in points, linked on every corner.
    fn radius(mut self, radius: f32) -> Self {
        self.style = vec![("cornerRadiusTL", V::F(radius))];
        self
    }
}

fn size(width: f32, height: f32) -> Props {
    use V::*;
    vec![
        ("widthKind", U(1)),
        ("width", F(width)),
        ("heightKind", U(1)),
        ("height", F(height)),
    ]
}

/// Absolute, at (`left`, `top`) in its containing block.
fn at(left: f32, top: f32, width: f32, height: f32) -> Props {
    use V::*;
    let mut css = vec![
        ("position", U(2)),
        ("insetLeftKind", U(1)),
        ("insetLeft", F(left)),
        ("insetTopKind", U(1)),
        ("insetTop", F(top)),
    ];
    css.extend(size(width, height));
    css
}

/// Relative, filling a 400 by 600 page from its top left.
fn wrapper(more: Props) -> Props {
    let mut css = vec![("position", V::U(1))];
    css.extend(size(400.0, 600.0));
    css.extend(more);
    css
}

/// The field: `css`, then `box-sizing: border-box`, a 1 point border, and
/// padding 8 above and below and 12 at each side.
fn field_box(css: Props, children: Vec<Item>) -> Item {
    use V::*;
    let mut css = css;
    css.extend([
        ("boxSizing", U(1)),
        ("borderTop", F(1.0)),
        ("borderRight", F(1.0)),
        ("borderBottom", F(1.0)),
        ("borderLeft", F(1.0)),
        ("paddingTop", F(8.0)),
        ("paddingRight", F(12.0)),
        ("paddingBottom", F(8.0)),
        ("paddingLeft", F(12.0)),
    ]);
    boxed(FIELD, css, children)
}

/// The field at rest: 200 by 44 at (16, 100) in its containing block.
fn field() -> Item {
    field_box(at(16.0, 100.0, 200.0, 44.0), Vec::new())
}

const FIELD: &str = "Field";

/// One artboard: its size, its own properties, its root record and items.
struct Artboard {
    name: &'static str,
    size: (f32, f32),
    own: Props,
    /// Rive-made: no CSS record and no style.
    rive: bool,
    /// Its root record's properties.
    css: Props,
    /// Its style's properties.
    style: Props,
    items: Vec<Item>,
}

fn artboard(name: &'static str, size: (f32, f32), items: Vec<Item>) -> Artboard {
    Artboard {
        name,
        size,
        own: Vec::new(),
        rive: false,
        css: Vec::new(),
        style: Vec::new(),
        items,
    }
}

/// One artboard's objects, its local ids counted as they are written.
struct Board {
    b: Vec<u8>,
    count: usize,
    style_base: usize,
    styled: Vec<(usize, Props)>,
    ids: Vec<(&'static str, usize)>,
}

impl Board {
    fn add(&mut self, kind: &str, props: &[(&str, V)]) -> usize {
        obj(&mut self.b, kind, props);
        self.count += 1;
        self.count - 1
    }

    fn next_style(&mut self, owner: usize, style: &Props) -> u64 {
        self.styled.push((owner, style.clone()));
        (self.style_base + self.styled.len() - 1) as u64
    }

    fn item(&mut self, parent: usize, item: &Item) {
        use V::*;
        let id = self.count;
        self.ids.push((item.name, id));
        let named = [("name", S(item.name)), ("parentId", U(parent as u64))];
        match item.kind {
            Kind::Box => {
                let style = self.next_style(id, &item.style);
                let mut props = named.to_vec();
                props.push(("styleId", U(style)));
                props.extend(item.own.iter().copied());
                self.add("LayoutComponent", &props);
                self.record(id, &item.css);
            }
            Kind::Used(artboard) => {
                let mut props = named.to_vec();
                props.push(("artboardId", U(artboard)));
                props.extend(item.own.iter().copied());
                self.add("NestedArtboardLayout", &props);
                self.record(id, &item.css);
            }
            Kind::Rows(artboard) => {
                let mut props = named.to_vec();
                props.push(("rowArtboardId", U(artboard)));
                self.add("ArtboardComponentList", &props);
            }
            Kind::Text => {
                self.add("Text", &named);
            }
            Kind::Input(text) => {
                let mut props = vec![
                    ("name", S("editable")),
                    ("parentId", U(parent as u64)),
                    ("text", S(text)),
                ];
                if !item.css.is_empty() {
                    props.push(("multiline", U(0)));
                }
                self.add("TextInput", &props);
                self.add(
                    "TextStylePaint",
                    &[("parentId", U(id as u64)), ("fontSize", F(16.0))],
                );
                if !item.css.is_empty() {
                    self.add(
                        "FocusData",
                        &[("parentId", U(id as u64)), ("focusFlags", U(7))],
                    );
                    self.record(id, &item.css);
                }
            }
            Kind::Clip(corners) => {
                self.add("Shape", &named);
                let path = self.add(
                    "PointsPath",
                    &[("parentId", U(id as u64)), ("isClosed", U(1))],
                );
                for (x, y) in corners {
                    self.add(
                        "StraightVertex",
                        &[("parentId", U(path as u64)), ("x", F(x)), ("y", F(y))],
                    );
                }
                self.add(
                    "ClippingShape",
                    &[("parentId", U(parent as u64)), ("sourceId", U(id as u64))],
                );
            }
            Kind::Ellipse((x, y), (width, height)) => {
                let mut props = named.to_vec();
                props.extend([("x", F(x)), ("y", F(y))]);
                self.add("Shape", &props);
                self.add(
                    "Ellipse",
                    &[
                        ("parentId", U(id as u64)),
                        ("width", F(width)),
                        ("height", F(height)),
                    ],
                );
                self.add(
                    "ClippingShape",
                    &[("parentId", U(parent as u64)), ("sourceId", U(id as u64))],
                );
            }
            Kind::EmptyClip => {
                self.add("Shape", &named);
                self.add(
                    "ClippingShape",
                    &[("parentId", U(parent as u64)), ("sourceId", U(id as u64))],
                );
            }
            Kind::BoxPaint(percent) => {
                self.add(
                    "BoxPaint",
                    &[
                        ("parentId", U(parent as u64)),
                        ("widthPercent", F(percent)),
                        ("heightPercent", F(percent)),
                    ],
                );
            }
        }
        if let Some((direction, offset)) = item.scroll {
            self.add(
                "ScrollConstraint",
                &[
                    ("parentId", U(id as u64)),
                    ("directionValue", U(direction)),
                    ("scrollOffsetY", F(offset)),
                ],
            );
        }
        if let Some(role) = item.role {
            self.add(
                "SemanticData",
                &[("parentId", U(id as u64)), ("role", U(role))],
            );
        }
        for child in &item.children {
            self.item(id, child);
        }
    }

    fn record(&mut self, owner: usize, css: &Props) {
        let mut record = vec![("parentId", V::U(owner as u64))];
        record.extend(css.iter().copied());
        self.add("LayoutCssStyle", &record);
    }
}

fn board(artboard: &Artboard, style_base: usize) -> Board {
    use V::*;
    let mut board = Board {
        b: Vec::new(),
        count: 0,
        style_base,
        styled: Vec::new(),
        ids: Vec::new(),
    };
    let mut props = vec![
        ("name", S(artboard.name)),
        ("width", F(artboard.size.0)),
        ("height", F(artboard.size.1)),
        ("clip", U(0)),
    ];
    if !artboard.rive {
        props.push(("styleId", U(board.next_style(0, &artboard.style))));
    }
    props.extend(artboard.own.iter().copied());
    board.add("Artboard", &props);
    if !artboard.rive {
        board.record(0, &artboard.css);
    }
    for item in &artboard.items {
        board.item(0, item);
    }
    board
}

/// A file of `artboards`, and the local ids of each one's items by name.
fn file(artboards: &[Artboard]) -> (Vec<u8>, Vec<Vec<(&'static str, usize)>>) {
    let mut b = b"RIVE".to_vec();
    // 7.3: a box composes its own rotation and scale with its layout.
    for n in [7, 3, 0, 0] {
        var(&mut b, n);
    }
    obj(&mut b, "Backboard", &[]);
    let mut ids = Vec::new();
    for artboard in artboards {
        // The styles follow every other object; count those first.
        let objects = board(artboard, 0).count;
        let mut written = board(artboard, objects);
        for (owner, style) in written.styled.clone() {
            let mut props = vec![("parentId", V::U(owner as u64))];
            props.extend(style);
            written.add("LayoutComponentStyle", &props);
        }
        b.extend(written.b);
        ids.push(written.ids);
    }
    (b, ids)
}

fn id_of(ids: &[(&'static str, usize)], name: &str) -> usize {
    ids.iter()
        .find(|(item, _)| *item == name)
        .unwrap_or_else(|| panic!("no item {name}"))
        .1
}

fn sized<T>() -> u32 {
    std::mem::size_of::<T>() as u32
}

/// A root object by its local id.
fn root_object(local_id: usize) -> NuxSceneObject {
    NuxSceneObject {
        struct_size: sized::<NuxSceneObject>(),
        local_id,
        path: ptr::null(),
        path_len: 0,
        row_keys: ptr::null(),
        row_key_count: 0,
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        created_id: 0,
    }
}

/// Row operations a driver makes in the next step's first round.
#[derive(Default)]
struct Rows {
    list: Cell<usize>,
    mount: RefCell<Vec<&'static str>>,
    remove: RefCell<Vec<&'static str>>,
}

fn bytes(key: &'static str) -> NuxByteView {
    NuxByteView {
        data: key.as_ptr(),
        len: key.len(),
    }
}

unsafe extern "C" fn drive_rows(
    context: *mut c_void,
    round: *const NuxPlayerDriverRound,
    writer: *mut NuxSceneWriter,
) -> NuxStatus {
    let rows = unsafe { &*context.cast::<Rows>() };
    if unsafe { (*round).index } != 0 {
        return NuxStatus::Ok;
    }
    let list = root_object(rows.list.get());
    for key in rows.mount.take() {
        let status =
            unsafe { nux_scene_writer_mount_row(writer, &list, bytes(key), ptr::null_mut()) };
        if status != NuxStatus::Ok {
            return status;
        }
    }
    for key in rows.remove.take() {
        let status =
            unsafe { nux_scene_writer_remove_row(writer, &list, bytes(key), ptr::null_mut()) };
        if status != NuxStatus::Ok {
            return status;
        }
    }
    NuxStatus::Ok
}

/// A static player on artboard 0 of a file, with a row driver.
struct Played {
    file: *mut NuxFile,
    instance: *mut NuxArtboardInstance,
    player: *mut NuxPlayer,
    rows: Box<Rows>,
    ids: Vec<Vec<(&'static str, usize)>>,
}

impl Played {
    fn new(artboards: &[Artboard]) -> Self {
        let (bytes, ids) = file(artboards);
        let mut file = ptr::null_mut();
        let mut instance = ptr::null_mut();
        let mut player = ptr::null_mut();
        let rows = Box::new(Rows::default());
        unsafe {
            assert_eq!(
                nux_file_import(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut instance),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(instance, &mut player), NuxStatus::Ok);
            assert_eq!(nux_player_enable_semantics(player), NuxStatus::Ok);
            let driver = NuxPlayerDriver {
                struct_size: sized::<NuxPlayerDriver>(),
                context: (&raw const *rows).cast_mut().cast(),
                drive: Some(drive_rows),
                release: None,
            };
            assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
        }
        Self {
            file,
            instance,
            player,
            rows,
            ids,
        }
    }

    /// The local id of the item `name` in artboard `index`.
    fn id(&self, index: usize, name: &str) -> usize {
        id_of(&self.ids[index], name)
    }

    /// Steps until the scene settles, presenting each, and returns the last.
    fn settle(&self) -> Step {
        for _ in 0..4 {
            self.step().present(self.player);
        }
        self.step()
    }

    fn step(&self) -> Step {
        let step = NuxPlayerStep {
            elapsed_seconds: 1.0 / 60.0,
            ..NuxPlayerStep::default()
        };
        let mut result = ptr::null_mut();
        assert_eq!(
            unsafe { nux_player_step(self.player, &step, &mut result) },
            NuxStatus::Ok
        );
        Step(result)
    }

    /// One call of `nux_player_island_frames`: the frames, the clip total
    /// and the status, with `clips` as the clip buffer.
    fn call(
        &self,
        step: &Step,
        boxes: &[NuxSceneObject],
        clips: &mut [NuxIslandClip],
    ) -> (NuxStatus, Vec<NuxIslandFrame>, usize) {
        let mut out = vec![
            NuxIslandFrame {
                struct_size: sized::<NuxIslandFrame>(),
                ..Default::default()
            };
            boxes.len()
        ];
        let mut total = usize::MAX;
        let status = unsafe {
            nux_player_island_frames(
                self.player,
                step.0,
                boxes.as_ptr(),
                boxes.len(),
                out.as_mut_ptr(),
                if clips.is_empty() {
                    ptr::null_mut()
                } else {
                    clips.as_mut_ptr()
                },
                clips.len(),
                &mut total,
            )
        };
        (status, out, total)
    }

    /// The frames of `boxes`, read with no clip buffer.
    fn read(
        &self,
        step: &Step,
        boxes: &[NuxSceneObject],
    ) -> Result<Vec<NuxIslandFrame>, NuxStatus> {
        match self.call(step, boxes, &mut []) {
            (NuxStatus::Ok, frames, _) => Ok(frames),
            (status, _, total) => {
                assert_eq!(total, 0, "a refused read gives no clips");
                Err(status)
            }
        }
    }

    /// The frames and clips of `boxes`: a first call with no buffer gives
    /// the total, and a second fills a buffer of that size with the same
    /// frames.
    fn read_with_clips(
        &self,
        step: &Step,
        boxes: &[NuxSceneObject],
    ) -> (Vec<NuxIslandFrame>, Vec<NuxIslandClip>) {
        let (status, frames, total) = self.call(step, boxes, &mut []);
        assert_eq!(status, NuxStatus::Ok);
        let mut clips = vec![blank_clip(); total];
        let (status, filled, again) = self.call(step, boxes, &mut clips);
        assert_eq!(status, NuxStatus::Ok);
        assert_eq!(again, total);
        assert_eq!(filled, frames, "the frames don't depend on the buffer");
        (frames, clips)
    }

    /// The island frame of the item `name` of the page.
    fn frame(&self, step: &Step, name: &str) -> NuxIslandFrame {
        self.read(step, &[root_object(self.id(0, name))])
            .unwrap_or_else(|status| panic!("{name}: {status:?}"))[0]
    }

    /// The clips `object` draws under, which start at 0 and number its
    /// `clip_count`.
    fn clips_of(&self, step: &Step, object: &NuxSceneObject) -> Vec<NuxIslandClip> {
        let (frames, clips) = self.read_with_clips(step, std::slice::from_ref(object));
        assert_eq!(frames[0].clip_first, 0);
        assert_eq!(frames[0].clip_count as usize, clips.len());
        clips
    }

    /// The island frame of the page's item `name`, and its clips.
    fn island(&self, step: &Step, name: &str) -> (NuxIslandFrame, Vec<NuxIslandClip>) {
        let field = root_object(self.id(0, name));
        let clips = self.clips_of(step, &field);
        (self.frame(step, name), clips)
    }

    /// The clips `object` draws under as the draw draws them (the island
    /// read's test support).
    fn drawn(
        &self,
        object: &NuxSceneObject,
    ) -> Vec<nuxie_runtime::source::semantic::semantic_provider::DrawnClip> {
        let player = unsafe { &*self.player };
        let object = unsafe { read_scene_object(object) }.expect("a scene object");
        let artboard = player.artboard.instance.borrow();
        nuxie_runtime::page_player::island_drawn_clips(&artboard, &object).expect("drawn clips")
    }
}

/// An island clip with only its size set, for a call to fill.
fn blank_clip() -> NuxIslandClip {
    NuxIslandClip {
        struct_size: sized::<NuxIslandClip>(),
        ..Default::default()
    }
}

/// An island clip as the read writes one: under `transform`, `rect` on its
/// bounded axes (0 on one that is not), radii `(x, y)` at every corner.
fn clip(
    transform: [f32; 6],
    rect: (f32, f32, f32, f32),
    bounded: (u32, u32),
    radii: (f32, f32),
) -> NuxIslandClip {
    NuxIslandClip {
        struct_size: sized::<NuxIslandClip>(),
        transform,
        bounded_x: bounded.0,
        bounded_y: bounded.1,
        min_x: rect.0,
        min_y: rect.1,
        max_x: rect.2,
        max_y: rect.3,
        radii: [
            radii.0, radii.1, radii.0, radii.1, radii.0, radii.1, radii.0, radii.1,
        ],
    }
}

/// `clips` are `expected`, each number within 1e-4.
fn assert_clips(clips: &[NuxIslandClip], expected: &[NuxIslandClip]) {
    let numbers = |clip: &NuxIslandClip| {
        clip.transform
            .iter()
            .copied()
            .chain([clip.min_x, clip.min_y, clip.max_x, clip.max_y])
            .chain(clip.radii)
            .collect::<Vec<_>>()
    };
    let same = |a: &NuxIslandClip, b: &NuxIslandClip| {
        a.struct_size == b.struct_size
            && (a.bounded_x, a.bounded_y) == (b.bounded_x, b.bounded_y)
            && numbers(a).iter().zip(numbers(b)).all(|(p, q)| close(*p, q))
    };
    assert!(
        clips.len() == expected.len() && clips.iter().zip(expected).all(|(a, b)| same(a, b)),
        "clips {clips:#?}\nexpected {expected:#?}"
    );
}

const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

const fn moved(x: f32, y: f32) -> [f32; 6] {
    [1.0, 0.0, 0.0, 1.0, x, y]
}

/// cos and sin of 10 degrees.
const COS_10: f32 = 0.9848078;
const SIN_10: f32 = 0.1736482;

/// A turn of 10 degrees, then a move to (`x`, `y`).
const fn turned(x: f32, y: f32) -> [f32; 6] {
    [COS_10, SIN_10, -SIN_10, COS_10, x, y]
}

fn ten_degrees() -> Props {
    vec![("rotation", V::F(10f32.to_radians()))]
}

fn assert_world(frame: &NuxIslandFrame, expected: [f32; 6]) {
    assert!(
        frame
            .world_transform
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1.0e-3),
        "world {:?}, expected {expected:?}",
        frame.world_transform
    );
}

impl Drop for Played {
    fn drop(&mut self) {
        unsafe {
            assert_eq!(nux_player_free(self.player), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(self.instance), NuxStatus::Ok);
            assert_eq!(nux_file_free(self.file), NuxStatus::Ok);
        }
    }
}

struct Step(*mut NuxPlayerStepResult);

impl Step {
    fn present(&self, player: *mut NuxPlayer) {
        let mut scheduling = NuxPlayerSchedulingInfo {
            struct_size: sized::<NuxPlayerSchedulingInfo>(),
            ..Default::default()
        };
        unsafe {
            assert_eq!(
                nux_player_step_result_scheduling(self.0, &mut scheduling),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_acknowledge_presented(player, scheduling.render_revision),
                NuxStatus::Ok
            );
        }
    }

    fn revision(&self) -> u64 {
        let mut scheduling = NuxPlayerSchedulingInfo {
            struct_size: sized::<NuxPlayerSchedulingInfo>(),
            ..Default::default()
        };
        assert_eq!(
            unsafe { nux_player_step_result_scheduling(self.0, &mut scheduling) },
            NuxStatus::Ok
        );
        scheduling.render_revision
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        assert_eq!(
            unsafe { nux_player_step_result_free(self.0) },
            NuxStatus::Ok
        );
    }
}

fn page(items: Vec<Item>) -> Artboard {
    artboard("Page", (400.0, 600.0), items)
}

fn translation(frame: &NuxIslandFrame) -> (f32, f32) {
    (frame.world_transform[4], frame.world_transform[5])
}

fn close(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 1.0e-4
}

/// A 200 by 44 box at (16, 100) with a 1 point border and padding 8 by
/// 12: its frame is its border box, (0, 0) to (200, 44), placed at
/// (16, 100); its content box is 1 + 12 = 13 in from each side and
/// 1 + 8 = 9 in from top and bottom: (13, 9) to (187, 35).
#[test]
fn a_box_at_rest_reads_its_frame_and_content_box() {
    let scene = Played::new(&[page(vec![field()])]);
    let step = scene.settle();
    let frame = scene.frame(&step, FIELD);
    assert_eq!(frame.struct_size, sized::<NuxIslandFrame>());
    assert_eq!(frame.render_revision, step.revision());
    assert_eq!(frame.world_transform, [1.0, 0.0, 0.0, 1.0, 16.0, 100.0]);
    assert_eq!(
        [
            frame.frame_min_x,
            frame.frame_min_y,
            frame.frame_max_x,
            frame.frame_max_y
        ],
        [0.0, 0.0, 200.0, 44.0]
    );
    assert_eq!(
        [
            frame.content_min_x,
            frame.content_min_y,
            frame.content_max_x,
            frame.content_max_y
        ],
        [13.0, 9.0, 187.0, 35.0]
    );
    assert_eq!(frame.visible, 1);
    assert_eq!(frame.opacity, 1.0);
    assert_eq!(frame.clip_count, 0);
    assert_eq!(frame.placeable, 1);
}

/// A "Fade" box at 0.5 that clips both axes holds its fade as a picture;
/// a "Parent" at 0.5 inside it hands its own down. The field reads
/// 0.5 * 0.5 = 0.25.
fn faded(field_opacity: f32, inner_opacity: f32) -> Played {
    use V::*;
    let mut field = field();
    field.own = vec![("opacity", F(field_opacity))];
    field.children =
        vec![boxed("Words", size(10.0, 10.0), Vec::new()).own(vec![("opacity", F(inner_opacity))])];
    Played::new(&[page(vec![
        boxed(
            "Fade",
            wrapper(vec![("overflowX", U(2)), ("overflowY", U(2))]),
            vec![boxed("Parent", wrapper(Vec::new()), vec![field]).own(vec![("opacity", F(0.5))])],
        )
        .own(vec![("opacity", F(0.5))]),
    ])])
}

#[test]
fn opacity_is_the_render_opacity_times_each_held_fade_above() {
    let scene = faded(1.0, 1.0);
    let frame = scene.frame(&scene.settle(), FIELD);
    assert_eq!(frame.opacity, 0.25);
    assert_eq!(frame.visible, 1);

    let scene = faded(1.0, 0.0);
    let frame = scene.frame(&scene.settle(), FIELD);
    assert_eq!(frame.opacity, 0.25, "a child at 0 leaves the box as it is");
    assert_eq!(frame.visible, 1);

    let scene = faded(0.0, 1.0);
    let frame = scene.frame(&scene.settle(), FIELD);
    assert_eq!(frame.visible, 0, "the box's own opacity 0");
}

/// A field that clips both axes at 0.5 holds its own fade: its render
/// opacity is 1 and its draw applies the 0.5.
#[test]
fn a_box_that_holds_its_own_fade_reads_it() {
    use V::*;
    let mut field = field();
    field.css.extend([("overflowX", U(2)), ("overflowY", U(2))]);
    field.own = vec![("opacity", F(0.5))];
    let scene = Played::new(&[page(vec![field])]);
    let frame = scene.frame(&scene.settle(), FIELD);
    assert_eq!(frame.opacity, 0.5);
    assert_eq!(frame.visible, 1);
}

/// A used "Card" at 0.5 holds the field. The card is a CSS artboard, so it
/// holds its host's fade for its picture: 0.5. Under a "Fade" box at 0.5
/// that clips both axes and holds its own, the field reads 0.5 * 0.5.
#[test]
fn a_fade_held_past_the_box_s_artboard_is_read() {
    use V::*;
    let card = || {
        artboard(
            "Card",
            (200.0, 60.0),
            vec![field_box(size(100.0, 44.0), Vec::new())],
        )
    };
    let used = || {
        item("Used", Kind::Used(1), size(200.0, 60.0), Vec::new()).own(vec![("opacity", F(0.5))])
    };
    let read = |scene: &Played| {
        let path = [NuxScenePathSegment {
            artboard_global_id: PAGE_GLOBAL_ID,
            local_id: scene.id(0, "Used"),
        }];
        let field = NuxSceneObject {
            struct_size: sized::<NuxSceneObject>(),
            local_id: scene.id(1, FIELD),
            path: path.as_ptr(),
            path_len: path.len(),
            row_keys: std::ptr::null(),
            row_key_count: 0,
            object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
            created_id: 0,
        };
        scene.read(&scene.settle(), &[field]).expect("read")[0]
    };

    let scene = Played::new(&[page(vec![used()]), card()]);
    let frame = read(&scene);
    assert_eq!(frame.opacity, 0.5);
    assert_eq!(frame.visible, 1);

    let scene = Played::new(&[
        page(vec![
            boxed(
                "Fade",
                wrapper(vec![("overflowX", U(2)), ("overflowY", U(2))]),
                vec![used()],
            )
            .own(vec![("opacity", F(0.5))]),
        ]),
        card(),
    ]);
    assert_eq!(read(&scene).opacity, 0.25);
}

/// A "View" 300 by 100 at the page's corner clips both axes. The field,
/// which clips its own overflow, sits at (16, 99): its 1 point top border,
/// y 99 to 100, is inside the view, and its padding box, from y 100, is
/// not. Its own clip cuts what is inside it, not the field, so the field
/// shows, clipped to the view's (0, 0) to (300, 100).
#[test]
fn a_box_s_own_clip_does_not_hide_it() {
    use V::*;
    let mut field = field_box(at(16.0, 99.0, 200.0, 44.0), Vec::new());
    field.css.extend([("overflowX", U(2)), ("overflowY", U(2))]);
    let mut view = vec![("position", U(1))];
    view.extend(size(300.0, 100.0));
    view.extend([("overflowX", U(2)), ("overflowY", U(2))]);
    let scene = Played::new(&[page(vec![boxed("View", view, vec![field])])]);
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_eq!(frame.visible, 1);
    assert_clips(
        &clips,
        &[clip(IDENTITY, (0.0, 0.0, 300.0, 100.0), (1, 1), (0.0, 0.0))],
    );
}

#[test]
fn display_none_on_the_box_or_an_ancestor_hides_it() {
    use V::*;
    let mut hidden = field();
    hidden.css.push(("display", U(3)));
    let scene = Played::new(&[page(vec![hidden])]);
    assert_eq!(scene.frame(&scene.settle(), FIELD).visible, 0);

    let scene = Played::new(&[page(vec![boxed(
        "Parent",
        wrapper(vec![("display", U(3))]),
        vec![field()],
    )])]);
    assert_eq!(scene.frame(&scene.settle(), FIELD).visible, 0);
}

/// A clip whose path the read cannot work out, here a corner at infinity,
/// fails the read with `RuntimeError` and writes nothing, as the semantic
/// snapshot fails on it.
#[test]
fn a_clip_path_that_cannot_be_worked_out_fails_the_read() {
    let corners = [
        (0.0, 0.0),
        (f32::INFINITY, 0.0),
        (300.0, 300.0),
        (0.0, 300.0),
    ];
    let scene = Played::new(&[page(vec![boxed(
        "Parent",
        wrapper(Vec::new()),
        vec![
            item("Clipper", Kind::Clip(corners), Vec::new(), Vec::new()),
            field(),
        ],
    )])]);
    let step = scene.settle();
    assert_eq!(
        scene.read(&step, &[root_object(scene.id(0, FIELD))]),
        Err(NuxStatus::RuntimeError)
    );
}

/// The field inside a "Parent" box with these own transform properties.
fn transformed(own: Props) -> NuxIslandFrame {
    let scene = Played::new(&[page(vec![
        boxed("Parent", wrapper(Vec::new()), vec![field()]).own(own),
    ])]);
    scene.frame(&scene.settle(), FIELD)
}

/// Parent sits at the page's origin and turns about its own top left.
#[test]
fn scale_turn_and_mirror_are_placed() {
    use V::*;
    let frame = transformed(vec![("scaleX", F(2.0))]);
    assert_eq!(frame.world_transform[..4], [2.0, 0.0, 0.0, 1.0]);
    assert_eq!(frame.placeable, 1);

    let frame = transformed(vec![("rotation", F(std::f32::consts::FRAC_PI_6))]);
    assert!(
        frame.world_transform[..4]
            .iter()
            .zip([0.8660254, 0.5, -0.5, 0.8660254])
            .all(|(a, b)| close(*a, b)),
        "a 30 degree turn: {:?}",
        frame.world_transform
    );
    assert_eq!(frame.placeable, 1);

    let frame = transformed(vec![("scaleX", F(-1.0))]);
    assert_eq!(frame.world_transform[0], -1.0, "a mirror");
    assert_eq!(frame.placeable, 1);

    let frame = transformed(vec![("scaleX", F(0.0))]);
    assert_eq!(frame.world_transform[0], 0.0);
    assert_eq!(frame.placeable, 1, "the host hides a frame at zero scale");
}

/// A 300 by 200 viewport at (0, 50) that scrolls (`overflow-y: scroll`,
/// which clips both axes) a column: a 100 point gap, then `inner`, then
/// 500 points more. Its content is scrolled down by `scrolled`.
fn scrolling(scrolled: f32, viewport: Props, inner: Item) -> Played {
    Played::new(&[scrolling_page(scrolled, viewport, inner)])
}

/// The page of `scrolling`.
fn scrolling_page(scrolled: f32, viewport: Props, inner: Item) -> Artboard {
    use V::*;
    let mut css = at(0.0, 50.0, 300.0, 200.0);
    css.push(("overflowY", U(3)));
    css.extend(viewport);
    let mut content = boxed(
        "Content",
        Vec::new(),
        vec![
            boxed("Gap", size(300.0, 100.0), Vec::new()),
            inner,
            boxed("Tail", size(300.0, 500.0), Vec::new()),
        ],
    );
    content.scroll = Some((1, -scrolled));
    page(vec![boxed("Viewport", css, vec![content])])
}

/// The field in the flow: 200 by 44.
fn flow_field() -> Item {
    field_box(size(200.0, 44.0), Vec::new())
}

/// The viewport's percent radii, 10 percent on each corner: 30 by 20 on a
/// 300 by 200 viewport.
fn rounded() -> Props {
    use V::*;
    vec![
        ("radiusTopLeftPercent", F(10.0)),
        ("radiusTopRightPercent", F(10.0)),
        ("radiusBottomRightPercent", F(10.0)),
        ("radiusBottomLeftPercent", F(10.0)),
    ]
}

/// The viewport's clip in its own space, placed at (0, 50).
fn viewport_clip(radii: (f32, f32)) -> NuxIslandClip {
    clip(moved(0.0, 50.0), (0.0, 0.0, 300.0, 200.0), (1, 1), radii)
}

#[test]
fn a_scroll_viewport_moves_and_clips_the_box() {
    use V::*;
    // At rest the field sits under the gap: 50 + 100 = 150.
    let scene = scrolling(0.0, Vec::new(), flow_field());
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_eq!(translation(&frame), (0.0, 150.0));
    assert_clips(&clips, &[viewport_clip((0.0, 0.0))]);
    assert_eq!(frame.visible, 1);
    assert_eq!(frame.placeable, 1);

    let scene = scrolling(40.0, Vec::new(), flow_field());
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_eq!(translation(&frame), (0.0, 110.0), "150 - 40");
    assert_clips(&clips, &[viewport_clip((0.0, 0.0))]);
    assert_eq!(frame.visible, 1);

    // Scrolled by 200, the field spans -50 to -6, above the viewport's top.
    let scene = scrolling(200.0, Vec::new(), flow_field());
    let frame = scene.frame(&scene.settle(), FIELD);
    assert_eq!(translation(&frame), (0.0, -50.0));
    assert_eq!(frame.visible, 0);

    let scene = scrolling(0.0, rounded(), flow_field());
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(&clips, &[viewport_clip((30.0, 20.0))]);
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);

    // An "Inner" box 150 by 100 under the gap clips too: (0, 150) to
    // (150, 250) in the root's space. The viewport holds it, so Inner is
    // the one layer, in its own space.
    let mut inner = size(150.0, 100.0);
    inner.extend([("overflowX", U(2)), ("overflowY", U(2))]);
    let scene = scrolling(0.0, Vec::new(), boxed("Inner", inner, vec![flow_field()]));
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(
            moved(0.0, 150.0),
            (0.0, 0.0, 150.0, 100.0),
            (1, 1),
            (0.0, 0.0),
        )],
    );
    assert_eq!(frame.placeable, 1);
}

/// A "Card" 200 by 100 at (50, 100) that clips both axes with radius 12,
/// turned 10 degrees about its own top left, holding the field at
/// (20, 30), 120 by 44.
fn turned_card() -> Played {
    use V::*;
    let mut card = at(50.0, 100.0, 200.0, 100.0);
    card.extend([("overflowX", U(2)), ("overflowY", U(2))]);
    Played::new(&[page(vec![
        boxed(
            "Card",
            card,
            vec![field_box(at(20.0, 30.0, 120.0, 44.0), Vec::new())],
        )
        .own(ten_degrees())
        .radius(12.0),
    ])])
}

/// The card's clip turns with it: one layer in the card's own space,
/// rounded at 12, under the card's turn and its top left (50, 100). The
/// field turns with it: (20, 30) in the card is (50 + 20 cos 10 - 30 sin
/// 10, 100 + 20 sin 10 + 30 cos 10).
#[test]
fn a_turned_card_s_round_clip_turns_with_it() {
    let scene = turned_card();
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(
            turned(50.0, 100.0),
            (0.0, 0.0, 200.0, 100.0),
            (1, 1),
            (12.0, 12.0),
        )],
    );
    assert_world(&frame, turned(64.4865, 133.0173));
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);
}

/// The rounded viewport over a field turned 10 degrees: the clip stays in
/// the viewport's space, which no rectangle in the field's turned space
/// could carry.
fn turned_in_round_scroll() -> Played {
    scrolling(0.0, rounded(), flow_field().own(ten_degrees()))
}

#[test]
fn a_field_turned_inside_a_round_scroll_keeps_the_scroll_s_space() {
    let scene = turned_in_round_scroll();
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(&clips, &[viewport_clip((30.0, 20.0))]);
    assert_world(&frame, turned(0.0, 150.0));
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);
}

/// A Rive clipping shape that is an ellipse, 300 by 200 around the
/// field's centre, is no rectangle with rounded corners.
#[test]
fn a_curved_clipping_shape_leaves_the_field_unplaceable() {
    let scene = Played::new(&[page(vec![boxed(
        "Parent",
        wrapper(Vec::new()),
        vec![
            item(
                "Oval",
                Kind::Ellipse((116.0, 122.0), (300.0, 200.0)),
                Vec::new(),
                Vec::new(),
            ),
            field(),
        ],
    )])]);
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_eq!(frame.placeable, 0);
    assert_eq!(frame.clip_count, 0);
    assert!(clips.is_empty());
    assert_eq!(frame.visible, 1);
}

/// The field under a Rive clipping shape of four straight corners, on a
/// "Parent" at the page's origin.
fn clipped_by(corners: [(f32, f32); 4]) -> Played {
    Played::new(&[page(vec![boxed(
        "Parent",
        wrapper(Vec::new()),
        vec![
            item("Clipper", Kind::Clip(corners), Vec::new(), Vec::new()),
            field(),
        ],
    )])])
}

/// An upright rectangle, which holds the field (x 16 to 216, y 100 to
/// 144).
fn upright_clipper() -> Played {
    clipped_by([(0.0, 80.0), (300.0, 80.0), (300.0, 200.0), (0.0, 200.0)])
}

/// A 200 by 100 rectangle turned 10 degrees about its first corner,
/// (50, 100): (246.96, 134.73), (229.60, 233.21), (32.64, 198.48) next.
/// The field's top left, (16, 100), is outside it; root (100, 120) is
/// (52.71, 11.02) in the rectangle's own space, inside.
fn turned_clipper() -> Played {
    let (x, y) = (200.0, 100.0);
    let along = (50.0 + x * COS_10, 100.0 + x * SIN_10);
    clipped_by([
        (50.0, 100.0),
        along,
        (along.0 - y * SIN_10, along.1 + y * COS_10),
        (50.0 - y * SIN_10, 100.0 + y * COS_10),
    ])
}

#[test]
fn an_upright_rectangular_clipping_shape_is_a_layer() {
    let scene = upright_clipper();
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(
            IDENTITY,
            (0.0, 80.0, 300.0, 200.0),
            (1, 1),
            (0.0, 0.0),
        )],
    );
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);
    assert_world(&frame, moved(16.0, 100.0));
}

/// The layer's space runs along the rectangle's edges from its first
/// corner.
#[test]
fn a_turned_rectangular_clipping_shape_is_a_layer_along_its_edges() {
    let scene = turned_clipper();
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(
            turned(50.0, 100.0),
            (0.0, 0.0, 200.0, 100.0),
            (1, 1),
            (0.0, 0.0),
        )],
    );
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);
    assert_world(&frame, moved(16.0, 100.0));
}

/// The turned rectangle's corners the other way round: the layer's axes
/// run along its first and last edges, so its space mirrors, with a
/// determinant of -1, and its rect is (0, 0, 100, 200).
fn reversed_clipper() -> Played {
    let (x, y) = (200.0, 100.0);
    let along = (50.0 + x * COS_10, 100.0 + x * SIN_10);
    clipped_by([
        (50.0, 100.0),
        (50.0 - y * SIN_10, 100.0 + y * COS_10),
        (along.0 - y * SIN_10, along.1 + y * COS_10),
        along,
    ])
}

#[test]
fn a_rectangular_clipping_shape_wound_the_other_way_is_a_mirrored_layer() {
    let scene = reversed_clipper();
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(
            [-SIN_10, COS_10, COS_10, SIN_10, 50.0, 100.0],
            (0.0, 0.0, 100.0, 200.0),
            (1, 1),
            (0.0, 0.0),
        )],
    );
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);
}

/// Four straight corners that form no parallelogram are no rectangle with
/// rounded corners.
#[test]
fn a_straight_clipping_shape_that_is_no_parallelogram_leaves_the_field_unplaceable() {
    let scene = clipped_by([(0.0, 80.0), (300.0, 80.0), (250.0, 200.0), (50.0, 200.0)]);
    let step = scene.settle();
    let (status, frames, total) = scene.call(&step, &[root_object(scene.id(0, FIELD))], &mut []);
    assert_eq!((status, total), (NuxStatus::Ok, 0));
    assert_eq!(frames[0].placeable, 0);
    assert_eq!(frames[0].clip_count, 0);
    assert_eq!(frames[0].visible, 1);
}

/// A clipping shape with no path has nothing to clip with, so nothing it
/// covers draws: the field is hidden, with no clips, and placeable.
#[test]
fn a_clip_that_draws_nothing_hides_the_box_with_no_clips() {
    let scene = Played::new(&[page(vec![boxed(
        "Parent",
        wrapper(Vec::new()),
        vec![
            item("Nothing", Kind::EmptyClip, Vec::new(), Vec::new()),
            field(),
        ],
    )])]);
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_world(&frame, moved(16.0, 100.0));
    assert_eq!(frame.visible, 0);
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.clip_count, 0);
    assert!(clips.is_empty());
}

/// Relative at (`left`, `top`) from where it would sit, so it is the
/// containing block of what it holds.
fn relative(left: f32, top: f32, width: f32, height: f32) -> Props {
    use V::*;
    let mut css = vec![
        ("position", U(1)),
        ("insetLeftKind", U(1)),
        ("insetLeft", F(left)),
        ("insetTopKind", U(1)),
        ("insetTop", F(top)),
    ];
    css.extend(size(width, height));
    css
}

/// `relative`, clipping both axes.
fn clipping(left: f32, top: f32, width: f32, height: f32) -> Props {
    let mut css = relative(left, top, width, height);
    css.extend([("overflowX", V::U(2)), ("overflowY", V::U(2))]);
    css
}

/// Five boxes A to E, each 300 by 200, clipping both axes with radius 10,
/// each at (20, -20) in the one above it and A at (0, 100) on the page. In
/// the root's space A spans (0, 100) to (300, 300), B (20, 80) to
/// (320, 280), C (40, 60) to (340, 260), D (60, 40) to (360, 240) and E
/// (80, 20) to (380, 220): none holds another, and rounded clips never
/// meet. The field sits at (40, 120) in E.
fn five_clips() -> Played {
    let field = field_box(at(40.0, 120.0, 120.0, 44.0), Vec::new());
    let nest = |name, at: (f32, f32), inside: Item| {
        boxed(name, clipping(at.0, at.1, 300.0, 200.0), vec![inside]).radius(10.0)
    };
    let e = nest("E", (20.0, -20.0), field);
    let d = nest("D", (20.0, -20.0), e);
    let c = nest("C", (20.0, -20.0), d);
    let b = nest("B", (20.0, -20.0), c);
    Played::new(&[page(vec![nest("A", (0.0, 100.0), b)])])
}

fn five_expected() -> Vec<NuxIslandClip> {
    [
        (0.0, 100.0),
        (20.0, 80.0),
        (40.0, 60.0),
        (60.0, 40.0),
        (80.0, 20.0),
    ]
    .into_iter()
    .map(|(x, y)| clip(moved(x, y), (0.0, 0.0, 300.0, 200.0), (1, 1), (10.0, 10.0)))
    .collect()
}

#[test]
fn five_clips_that_hold_none_of_each_other_are_reported() {
    let scene = five_clips();
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_eq!(frame.clip_count, 5);
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);
    assert_world(&frame, moved(120.0, 140.0));
    assert_clips(&clips, &five_expected());
}

/// An island clip no call writes.
fn marker() -> NuxIslandClip {
    NuxIslandClip {
        struct_size: sized::<NuxIslandClip>(),
        transform: [7.0; 6],
        bounded_x: 7,
        bounded_y: 7,
        min_x: 7.0,
        min_y: 7.0,
        max_x: 7.0,
        max_y: 7.0,
        radii: [7.0; 8],
    }
}

#[test]
fn a_short_clip_buffer_writes_the_frames_and_the_true_counts() {
    let scene = five_clips();
    let step = scene.settle();
    let field = [root_object(scene.id(0, FIELD))];
    let counted = |frames: &[NuxIslandFrame]| {
        assert_eq!((frames[0].clip_first, frames[0].clip_count), (0, 5));
        assert_eq!(frames[0].placeable, 1);
        assert_world(&frames[0], moved(120.0, 140.0));
    };

    let (status, frames, total) = scene.call(&step, &field, &mut []);
    assert_eq!((status, total), (NuxStatus::Ok, 5));
    counted(&frames);
    let asked = frames[0];

    let mut short = [marker(); 2];
    let (status, frames, total) = scene.call(&step, &field, &mut short);
    assert_eq!((status, total), (NuxStatus::Ok, 5));
    assert!(total > short.len(), "the clips were not written");
    assert_eq!(frames[0], asked);
    assert_eq!(short, [marker(); 2], "a short buffer is not written");

    let mut exact = [marker(); 5];
    let (status, frames, total) = scene.call(&step, &field, &mut exact);
    assert_eq!((status, total), (NuxStatus::Ok, 5));
    assert!(total <= exact.len(), "the clips were written");
    assert_eq!(frames[0], asked);
    assert_clips(&exact, &five_expected());

    let mut long = [marker(); 8];
    let (status, _, total) = scene.call(&step, &field, &mut long);
    assert_eq!((status, total), (NuxStatus::Ok, 5));
    assert_clips(&long[..5], &five_expected());
    assert_eq!(long[5..], [marker(); 3]);
}

#[test]
fn a_clip_with_the_wrong_size_is_refused() {
    let scene = five_clips();
    let step = scene.settle();
    let field = [root_object(scene.id(0, FIELD))];
    let mut clips = [marker(); 5];
    clips[3].struct_size -= 1;
    let before = clips;
    let sentinel = NuxIslandFrame {
        struct_size: sized::<NuxIslandFrame>(),
        opacity: 7.0,
        ..Default::default()
    };
    let mut out = [sentinel];
    let mut total = 0;
    assert_eq!(
        unsafe {
            nux_player_island_frames(
                scene.player,
                step.0,
                field.as_ptr(),
                1,
                out.as_mut_ptr(),
                clips.as_mut_ptr(),
                clips.len(),
                &mut total,
            )
        },
        NuxStatus::InvalidStructSize
    );
    assert_eq!(clips, before, "no clip is written");
    assert_eq!(out, [sentinel], "no frame is written");
}

/// Three boxes take the one clip buffer in order. E's own clip cuts what
/// is inside E, not E, so E draws under A to D.
#[test]
fn boxes_share_the_clip_buffer_in_order() {
    let scene = five_clips();
    let step = scene.settle();
    let field = root_object(scene.id(0, FIELD));
    let e = root_object(scene.id(0, "E"));
    let (frames, clips) = scene.read_with_clips(&step, &[field, e, field]);
    let spans = frames
        .iter()
        .map(|frame| (frame.clip_first, frame.clip_count))
        .collect::<Vec<_>>();
    assert_eq!(spans, [(0, 5), (5, 4), (9, 5)]);
    assert_eq!(clips.len(), 14);
    let five = five_expected();
    assert_clips(&clips, &[&five[..], &five[..4], &five[..]].concat());
}

/// A box 300 by 200 at (50, 100) that clips only its y axis
/// (`overflow-y: clip`, which leaves `overflow-x: visible` as it is),
/// turned 10 degrees, holding the field, on a page that clips its overflow.
fn one_axis_box() -> Played {
    use V::*;
    let mut held = at(50.0, 100.0, 300.0, 200.0);
    held.push(("overflowY", U(1)));
    let mut page = page(vec![
        boxed(
            "Band",
            held,
            vec![field_box(at(20.0, 30.0, 120.0, 44.0), Vec::new())],
        )
        .own(ten_degrees()),
    ]);
    page.css = vec![("overflowX", U(2)), ("overflowY", U(2))];
    Played::new(&[page])
}

/// The page can't hold a layer unbounded on an axis in another
/// orientation, so merging keeps both; the page's, from its record, holds
/// the whole surface and is not listed, which leaves the box, its x
/// unbounded.
#[test]
fn a_turned_box_clipping_one_axis_is_unbounded_on_the_other() {
    let scene = one_axis_box();
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(
            turned(50.0, 100.0),
            (0.0, 0.0, 0.0, 200.0),
            (0, 1),
            (0.0, 0.0),
        )],
    );
    assert_eq!(frame.placeable, 1);
    for clip in &clips {
        let numbers = clip
            .transform
            .iter()
            .chain([&clip.min_x, &clip.min_y, &clip.max_x, &clip.max_y])
            .chain(&clip.radii);
        for number in numbers {
            assert!(number.is_finite() && number.abs() < 1.0e7, "{clip:?}");
        }
    }
}

/// A clip inside a round clip meets the square clip above both. In the
/// root's space, not the relative offsets the fixture writes (A (0, 100),
/// B (200, -50), C (20, 20)): A covers x 0 to 300, y 100 to 300, square;
/// B covers x 200 to 380, y 50 to 200, with radius 10; C covers x 220 to
/// 320, y 70 to 170, square. Neither A nor B holds the other, and B is
/// round, so they don't meet. B holds C, so B is dropped, and C goes on to
/// meet A, in A's space: x 220 to 300, y 0 to 70.
#[test]
fn a_clip_inside_a_round_clip_meets_the_square_clip_above_both() {
    // The field covers root x 230 to 290 and y 80 to 124; only y 100 to
    // 124 shows inside the merged clip.
    let field = field_box(at(10.0, 10.0, 60.0, 44.0), Vec::new());
    let c = boxed("C", clipping(20.0, 20.0, 100.0, 100.0), vec![field]);
    let b = boxed("B", clipping(200.0, -50.0, 180.0, 150.0), vec![c]).radius(10.0);
    let a = boxed("A", clipping(0.0, 100.0, 300.0, 200.0), vec![b]);
    let scene = Played::new(&[page(vec![a])]);
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(
            moved(0.0, 100.0),
            (220.0, 0.0, 300.0, 70.0),
            (1, 1),
            (0.0, 0.0),
        )],
    );
    assert_eq!(frame.placeable, 1);
    assert_eq!(frame.visible, 1);
    assert_world(&frame, moved(230.0, 80.0));
}

/// A used "Card", 200 by 60 at (50, 100), clipping its frame and its
/// content: CSS with radius 12, with or without a BoxPaint at half its
/// size; or Rive-made, with its origin at its centre. The field sits in it.
fn used_card(card: Artboard) -> Played {
    Played::new(&[
        page(vec![item(
            "Used",
            Kind::Used(1),
            at(50.0, 100.0, 200.0, 60.0),
            Vec::new(),
        )]),
        card,
    ])
}

fn card(rive: bool, box_paint: bool) -> Artboard {
    use V::*;
    let mut items = vec![field_box(size(100.0, 44.0), Vec::new())];
    if box_paint {
        items.push(item("Paint", Kind::BoxPaint(50.0), Vec::new(), Vec::new()));
    }
    let mut card = artboard("Card", (200.0, 60.0), items);
    card.own = vec![("clip", U(1))];
    if rive {
        card.rive = true;
        card.own.extend([("originX", F(0.5)), ("originY", F(0.5))]);
    } else {
        card.css = vec![("overflowX", U(2)), ("overflowY", U(2))];
        card.style = vec![("cornerRadiusTL", F(12.0))];
    }
    card
}

/// The field in the used card.
fn card_field(scene: &Played) -> NuxSceneObject {
    let path = Box::leak(Box::new([NuxScenePathSegment {
        artboard_global_id: PAGE_GLOBAL_ID,
        local_id: scene.id(0, "Used"),
    }]));
    NuxSceneObject {
        struct_size: sized::<NuxSceneObject>(),
        local_id: scene.id(1, FIELD),
        path: path.as_ptr(),
        path_len: path.len(),
        row_keys: ptr::null(),
        row_key_count: 0,
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        created_id: 0,
    }
}

/// A Rive-made page, 400 by 600, that clips at its frame with its origin
/// at its centre, so its frame draws at its origin, holding the field, and
/// drawn at `scale`.
fn rive_page(scale: f32) -> Played {
    use V::*;
    let mut page = page(vec![field()]);
    page.rive = true;
    page.own = vec![
        ("clip", U(1)),
        ("originX", F(0.5)),
        ("originY", F(0.5)),
        ("scaleX", F(scale)),
        ("scaleY", F(scale)),
    ];
    Played::new(&[page])
}

/// Every fixture whose clips the draw is held to: the scene and the field.
fn drawn_fixtures() -> Vec<(&'static str, Played, Option<fn(&Played) -> NuxSceneObject>)> {
    vec![
        (
            "round viewport",
            scrolling(0.0, rounded(), flow_field()),
            None,
        ),
        (
            "turned field in a round viewport",
            turned_in_round_scroll(),
            None,
        ),
        ("turned card", turned_card(), None),
        ("CSS card", used_card(card(false, false)), Some(card_field)),
        (
            "CSS card with a BoxPaint",
            used_card(card(false, true)),
            Some(card_field),
        ),
        (
            "Rive card, frame origin off",
            used_card(card(true, false)),
            Some(card_field),
        ),
        // At full size its clip holds the whole surface and is not listed;
        // at half size it draws (100, 150) to (300, 450).
        (
            "Rive page at half size, frame origin on",
            rive_page(0.5),
            None,
        ),
        ("five clips", five_clips(), None),
        ("upright Rive clipping shape", upright_clipper(), None),
        ("turned Rive clipping shape", turned_clipper(), None),
        ("mirrored Rive clipping shape", reversed_clipper(), None),
    ]
}

/// The points of an outline, each repeated point once and the closing one
/// dropped.
fn outline_points(points: Vec<nuxie_runtime::source::math::vec2d::Vec2D>) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    for point in points {
        let point = (point.x, point.y);
        if out
            .last()
            .is_none_or(|last| !(close(last.0, point.0) && close(last.1, point.1)))
        {
            out.push(point);
        }
    }
    if out.len() > 1 {
        let (first, last) = (out[0], out[out.len() - 1]);
        if close(first.0, last.0) && close(first.1, last.1) {
            out.pop();
        }
    }
    out
}

/// The outline a layer draws: `add_rounded_rect` of its rectangle and radii
/// under its transform.
fn layer_outline(clip: &NuxIslandClip) -> Vec<(f32, f32)> {
    use nuxie_runtime::source::math::{aabb::Aabb, raw_path::RawPath, vec2d::Vec2D};
    let mut path = RawPath::default();
    let radii = std::array::from_fn(|corner| {
        Vec2D::new(clip.radii[corner * 2], clip.radii[corner * 2 + 1])
    });
    nuxie_runtime::css_layout::paint::add_rounded_rect(
        &mut path,
        Aabb::new(clip.min_x, clip.min_y, clip.max_x, clip.max_y),
        radii,
    );
    let m = clip.transform;
    outline_points(
        path.points()
            .iter()
            .map(|p| {
                Vec2D::new(
                    m[0] * p.x + m[2] * p.y + m[4],
                    m[1] * p.x + m[3] * p.y + m[5],
                )
            })
            .collect(),
    )
}

/// Whether two outlines are the same points in the same turn, from any
/// start.
fn same_outline(a: &[(f32, f32)], b: &[(f32, f32)]) -> bool {
    a.len() == b.len()
        && (0..a.len().max(1)).any(|start| {
            a.iter().enumerate().all(|(index, p)| {
                let q = b[(start + index) % b.len()];
                (p.0 - q.0).abs() < 1.0e-4 && (p.1 - q.1).abs() < 1.0e-4
            })
        })
}

/// Each layer the read reports, drawn as a rounded rectangle under its
/// transform, is a path the draw clips the field with (the oracle that keeps
/// the read from restating the draw).
#[test]
fn each_clip_layer_outlines_the_path_the_draw_clips_with() {
    for (name, scene, object) in drawn_fixtures() {
        let step = scene.settle();
        let field = object.map_or_else(|| root_object(scene.id(0, FIELD)), |of| of(&scene));
        let clips = scene.clips_of(&step, &field);
        assert!(!clips.is_empty(), "{name}: clips");
        let drawn = scene
            .drawn(&field)
            .iter()
            .map(|clip| outline_points(clip.points()))
            .collect::<Vec<_>>();
        for clip in &clips {
            let outline = layer_outline(clip);
            assert!(
                drawn.iter().any(|path| same_outline(path, &outline)),
                "{name}: layer {outline:?} is none of the drawn paths {drawn:?}"
            );
        }
    }
}

/// Whether `point`, in the root's space, is inside `clip`, as its layer
/// draws: its rectangle on its bounded axes, inside its rounded corners.
fn inside_layer(clip: &NuxIslandClip, point: (f32, f32)) -> bool {
    use nuxie_runtime::source::math::{aabb::Aabb, vec2d::Vec2D};
    let m = clip.transform;
    let det = m[0] * m[3] - m[1] * m[2];
    let (x, y) = (point.0 - m[4], point.1 - m[5]);
    let local = Vec2D::new((m[3] * x - m[2] * y) / det, (m[0] * y - m[1] * x) / det);
    let radii = std::array::from_fn(|corner| {
        Vec2D::new(clip.radii[corner * 2], clip.radii[corner * 2 + 1])
    });
    nuxie_runtime::css_layout::paint::overflow_clip_contains(
        local,
        Aabb::new(clip.min_x, clip.min_y, clip.max_x, clip.max_y),
        radii,
        (clip.bounded_x == 1, clip.bounded_y == 1),
    )
}

/// The surface every fixture's page draws onto: its frame, (0, 0) to
/// (400, 600) in the root's space.
const SURFACE: (f32, f32) = (400.0, 600.0);

/// A 9 by 9 grid over the field's content box, cell centres, in the root's
/// space, is inside the surface and every reported layer exactly when it is
/// inside every drawn clip path: merging dropped or met only what changes
/// nothing drawn, and a layer that holds the whole surface was dropped. A
/// point within a quarter point of a layer's or the surface's edge is left
/// out, where the drawn path's flattened curves and the exact corner may
/// differ.
#[test]
fn merging_clip_layers_changes_nothing_drawn() {
    let mut fixtures = drawn_fixtures();
    fixtures.push(("one-axis box", one_axis_box(), None));
    for (name, scene, object) in fixtures {
        let step = scene.settle();
        let field = object.map_or_else(|| root_object(scene.id(0, FIELD)), |of| of(&scene));
        let frame = scene
            .read(&step, &[field])
            .unwrap_or_else(|status| panic!("{name}: {status:?}"))[0];
        let clips = scene.clips_of(&step, &field);
        let drawn = scene.drawn(&field);
        let m = frame.world_transform;
        let (mut checked, mut inside) = (0, 0);
        for i in 0..9 {
            for j in 0..9 {
                let fx = (i as f32 + 0.5) / 9.0;
                let fy = (j as f32 + 0.5) / 9.0;
                let x = frame.content_min_x + fx * (frame.content_max_x - frame.content_min_x);
                let y = frame.content_min_y + fy * (frame.content_max_y - frame.content_min_y);
                let point = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
                let on_surface = |(x, y): (f32, f32)| {
                    (0.0..=SURFACE.0).contains(&x) && (0.0..=SURFACE.1).contains(&y)
                };
                let near_surface = [(0.25, 0.0), (-0.25, 0.0), (0.0, 0.25), (0.0, -0.25)]
                    .iter()
                    .any(|(dx, dy)| on_surface((point.0 + dx, point.1 + dy)) != on_surface(point));
                let near = clips.iter().any(|clip| {
                    let here = inside_layer(clip, point);
                    [(0.25, 0.0), (-0.25, 0.0), (0.0, 0.25), (0.0, -0.25)]
                        .iter()
                        .any(|(dx, dy)| inside_layer(clip, (point.0 + dx, point.1 + dy)) != here)
                });
                if near || near_surface {
                    continue;
                }
                let by_layers =
                    on_surface(point) && clips.iter().all(|clip| inside_layer(clip, point));
                let by_draw = drawn.iter().all(|clip| {
                    clip.contains(nuxie_runtime::source::math::vec2d::Vec2D::new(
                        point.0, point.1,
                    ))
                });
                assert_eq!(by_layers, by_draw, "{name}: at {point:?}");
                checked += 1;
                inside += usize::from(by_layers);
            }
        }
        assert!(checked > 40, "{name}: {checked} points checked");
        assert!(inside > 0, "{name}: no point inside");
    }
}

/// The page with `items`, clipping at its frame: `clip` on, the flag a Nux
/// page carries, since the compiler writes none and an artboard clips by
/// default.
fn clipping_page(items: Vec<Item>) -> Artboard {
    let mut page = page(items);
    page.own = vec![("clip", V::U(1))];
    page
}

/// "View", a box 400 by 600 at the page's top left that clips both axes,
/// holding `inner`: its clip is the whole surface.
fn surface_view(inner: Item) -> Item {
    use V::*;
    boxed(
        "View",
        wrapper(vec![("overflowX", U(2)), ("overflowY", U(2))]),
        vec![inner],
    )
}

/// A layer that holds the whole surface cuts nothing and is not listed,
/// whatever draws it. The surface is the page's frame, (0, 0) to
/// (400, 600) in the root's space. Three layers hold it here. First the
/// case a Nux page gives: its artboard's own `clip` flag. Then a Rive-made
/// page's frame clip, with its origin at its centre and its frame drawn at
/// its origin; and "View", a box at the surface's size. Each field shows,
/// at (16, 100) on the CSS pages, with no clips.
#[test]
fn a_layer_that_holds_the_whole_surface_cuts_nothing_and_is_not_listed() {
    for (name, scene, at) in [
        (
            "a Nux page's artboard clip",
            Played::new(&[clipping_page(vec![field()])]),
            Some((16.0, 100.0)),
        ),
        ("a Rive page's frame clip", rive_page(1.0), None),
        (
            "a box at the surface's size",
            Played::new(&[page(vec![surface_view(field())])]),
            Some((16.0, 100.0)),
        ),
    ] {
        let (frame, clips) = scene.island(&scene.settle(), FIELD);
        assert_eq!(
            (frame.clip_count, frame.visible, frame.placeable),
            (0, 1, 1),
            "{name}"
        );
        assert!(clips.is_empty(), "{name}");
        if let Some(at) = at {
            assert_eq!(translation(&frame), at, "{name}");
        }
    }
}

/// The scroll viewport of `a_scroll_viewport_moves_and_clips_the_box` on a
/// page that clips: the page holds the viewport, so the viewport's
/// (0, 50) to (300, 250) is the one layer, as on a page that does not
/// clip.
#[test]
fn a_scroll_on_a_clipping_page_keeps_only_the_scroll_s_layer() {
    let mut page = scrolling_page(0.0, Vec::new(), flow_field());
    page.own = vec![("clip", V::U(1))];
    let scene = Played::new(&[page]);
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_eq!(translation(&frame), (0.0, 150.0));
    assert_clips(&clips, &[viewport_clip((0.0, 0.0))]);
    assert_eq!((frame.visible, frame.placeable), (1, 1));
}

/// A clip smaller than the surface is kept, on a page that clips. "View",
/// 300 by 100 at the page's corner and clipping both axes, holds the field
/// at (16, 50): the view is the one layer, (0, 0) to (300, 100). The used
/// CSS "Card", 200 by 60 at (50, 100) with radius 12, clips the field in
/// it: its frame clip and its record's clip tie, and the card is the one
/// layer, in its own space.
#[test]
fn a_clip_smaller_than_the_surface_is_kept() {
    use V::*;
    let mut view = vec![("position", U(1))];
    view.extend(size(300.0, 100.0));
    view.extend([("overflowX", U(2)), ("overflowY", U(2))]);
    let field = field_box(at(16.0, 50.0, 200.0, 44.0), Vec::new());
    let scene = Played::new(&[clipping_page(vec![boxed("View", view, vec![field])])]);
    let (frame, clips) = scene.island(&scene.settle(), FIELD);
    assert_clips(
        &clips,
        &[clip(IDENTITY, (0.0, 0.0, 300.0, 100.0), (1, 1), (0.0, 0.0))],
    );
    assert_eq!((frame.visible, frame.placeable), (1, 1));

    let scene = Played::new(&[
        clipping_page(vec![item(
            "Used",
            Kind::Used(1),
            at(50.0, 100.0, 200.0, 60.0),
            Vec::new(),
        )]),
        card(false, false),
    ]);
    let step = scene.settle();
    let field = card_field(&scene);
    assert_clips(
        &scene.clips_of(&step, &field),
        &[clip(
            moved(50.0, 100.0),
            (0.0, 0.0, 200.0, 60.0),
            (1, 1),
            (12.0, 12.0),
        )],
    );
    let frame = scene.read(&step, &[field]).expect("the card's field")[0];
    assert_eq!((frame.visible, frame.placeable), (1, 1));
}

/// A field wholly off the surface, at (16, 700) on a 400 by 600 page, is
/// cut away and reads hidden, though the layer that cuts it holds the
/// whole surface and is not listed: the page's own clip, or "View", the
/// box at the surface's size.
#[test]
fn a_field_wholly_off_the_surface_still_reads_hidden() {
    let below = || field_box(at(16.0, 700.0, 200.0, 44.0), Vec::new());
    for (name, scene) in [
        (
            "the page's clip",
            Played::new(&[clipping_page(vec![below()])]),
        ),
        (
            "a box at the surface's size",
            Played::new(&[page(vec![surface_view(below())])]),
        ),
    ] {
        let (frame, clips) = scene.island(&scene.settle(), FIELD);
        assert_eq!(translation(&frame), (16.0, 700.0), "{name}");
        assert_eq!(
            (frame.visible, frame.clip_count, frame.placeable),
            (0, 0, 1),
            "{name}"
        );
        assert!(clips.is_empty(), "{name}");
    }
}

/// The page's file-global artboard id: the Backboard is object 0.
const PAGE_GLOBAL_ID: u32 = 1;

/// A page whose column holds a used "Card" (200 by 60), then a keyed list
/// of cards. A card holds an "Inset" box 200 by 60 (border-box) padded 8
/// from the top and 16 from the left, and in it the field, 100 by 44, so
/// the field sits at (16, 8) in the card.
///
/// The field is in normal flow on purpose. Nothing in the card is
/// positioned, so an absolute field would be placed against the initial
/// containing block, as in a browser, and every card's field would land in
/// the same place.
fn addressed() -> Played {
    addressed_with(None)
}

/// `addressed`, with a semantic record of `role` on the card's field.
fn addressed_with(role: Option<u64>) -> Played {
    let mut field = field_box(size(100.0, 44.0), Vec::new());
    field.role = role;
    let card = artboard(
        "Card",
        (200.0, 60.0),
        vec![boxed(
            "Inset",
            [
                size(200.0, 60.0),
                vec![
                    ("boxSizing", V::U(1)),
                    ("paddingTop", V::F(8.0)),
                    ("paddingLeft", V::F(16.0)),
                ],
            ]
            .concat(),
            vec![field],
        )],
    );
    let scene = Played::new(&[
        page(vec![
            item("Used", Kind::Used(1), size(200.0, 60.0), Vec::new()),
            item("Cards", Kind::Rows(1), Vec::new(), Vec::new()),
        ]),
        card,
    ]);
    scene.rows.list.set(scene.id(0, "Cards"));
    scene.rows.mount.replace(vec!["a", "b"]);
    scene
}

#[test]
fn each_occurrence_of_a_box_reads_its_own_frame() {
    let scene = addressed();
    let step = scene.settle();
    let field = scene.id(1, FIELD);
    let used = [NuxScenePathSegment {
        artboard_global_id: PAGE_GLOBAL_ID,
        local_id: scene.id(0, "Used"),
    }];
    let list = [NuxScenePathSegment {
        artboard_global_id: PAGE_GLOBAL_ID,
        local_id: scene.id(0, "Cards"),
    }];
    let row = |key| {
        [NuxSceneRowKey {
            artboard_global_id: PAGE_GLOBAL_ID,
            host_local_id: scene.id(0, "Cards"),
            key: bytes(key),
        }]
    };
    let (row_a, row_b) = (row("a"), row("b"));
    let inside = |path: &[NuxScenePathSegment], rows: &[NuxSceneRowKey]| NuxSceneObject {
        struct_size: sized::<NuxSceneObject>(),
        local_id: field,
        path: path.as_ptr(),
        path_len: path.len(),
        row_keys: rows.as_ptr(),
        row_key_count: rows.len(),
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        created_id: 0,
    };
    let frames = scene
        .read(
            &step,
            &[
                inside(&used, &[]),
                inside(&list, &row_a),
                inside(&list, &row_b),
            ],
        )
        .expect("three occurrences");
    // The used card fills the column's first 60 points, and each row
    // follows: the field is 16 in and 8 down in each.
    assert_eq!(translation(&frames[0]), (16.0, 8.0));
    assert_eq!(translation(&frames[1]), (16.0, 68.0));
    assert_eq!(translation(&frames[2]), (16.0, 128.0));
    for frame in &frames {
        assert_eq!(
            [
                frame.frame_min_x,
                frame.frame_min_y,
                frame.frame_max_x,
                frame.frame_max_y
            ],
            [0.0, 0.0, 100.0, 44.0]
        );
        assert_eq!(frame.visible, 1);
    }

    // Removing a row changes the scene: the step before it is stale.
    scene.rows.remove.replace(vec!["a"]);
    let before = step;
    let step = scene.settle();
    assert_eq!(
        scene.read(&before, &[inside(&list, &row_b)]),
        Err(NuxStatus::HandleMismatch)
    );
    assert_eq!(
        translation(&scene.read(&step, &[inside(&list, &row_b)]).expect("row b")[0]),
        (16.0, 68.0),
        "row b moves up into row a's place"
    );
    let sentinel = NuxIslandFrame {
        struct_size: sized::<NuxIslandFrame>(),
        opacity: 7.0,
        ..Default::default()
    };
    let mut out = [sentinel];
    let gone = [inside(&list, &row_a)];
    let mut total = 7;
    assert_eq!(
        unsafe {
            nux_player_island_frames(
                scene.player,
                step.0,
                gone.as_ptr(),
                1,
                out.as_mut_ptr(),
                ptr::null_mut(),
                0,
                &mut total,
            )
        },
        NuxStatus::NotFound
    );
    assert_eq!(out, [sentinel], "a failed read writes nothing");
    assert_eq!(total, 0);
}

/// `NuxSceneObject` as a host built before it could name a created object
/// lays it out: it ends after `row_key_count`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RowsSceneObject {
    struct_size: u32,
    local_id: usize,
    path: *const NuxScenePathSegment,
    path_len: usize,
    row_keys: *const NuxSceneRowKey,
    row_key_count: usize,
}

/// A host built before `NuxSceneObject` could name a created object hands
/// its boxes as an array of the struct it knew, which steps by that
/// struct's size. The read steps by it too and reads the same frames as
/// from the current struct, a path and row keys included. Every box must
/// carry the first box's size.
#[test]
fn a_host_built_before_created_ids_reads_boxes_by_its_own_size() {
    let scene = addressed();
    let step = scene.settle();
    let field = scene.id(1, FIELD);
    let used = [NuxScenePathSegment {
        artboard_global_id: PAGE_GLOBAL_ID,
        local_id: scene.id(0, "Used"),
    }];
    let list = [NuxScenePathSegment {
        artboard_global_id: PAGE_GLOBAL_ID,
        local_id: scene.id(0, "Cards"),
    }];
    let row = [NuxSceneRowKey {
        artboard_global_id: PAGE_GLOBAL_ID,
        host_local_id: scene.id(0, "Cards"),
        key: bytes("b"),
    }];
    let inside = |path: &[NuxScenePathSegment], rows: &[NuxSceneRowKey]| RowsSceneObject {
        struct_size: sized::<RowsSceneObject>(),
        local_id: field,
        path: path.as_ptr(),
        path_len: path.len(),
        row_keys: rows.as_ptr(),
        row_key_count: rows.len(),
    };
    let older = [inside(&used, &[]), inside(&list, &row)];
    let current = older.map(|object| NuxSceneObject {
        struct_size: sized::<NuxSceneObject>(),
        local_id: object.local_id,
        path: object.path,
        path_len: object.path_len,
        row_keys: object.row_keys,
        row_key_count: object.row_key_count,
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        created_id: 0,
    });
    let read_older = |boxes: &[RowsSceneObject]| {
        let mut out = vec![
            NuxIslandFrame {
                struct_size: sized::<NuxIslandFrame>(),
                ..Default::default()
            };
            boxes.len()
        ];
        let mut total = usize::MAX;
        let status = unsafe {
            nux_player_island_frames(
                scene.player,
                step.0,
                boxes.as_ptr().cast(),
                boxes.len(),
                out.as_mut_ptr(),
                ptr::null_mut(),
                0,
                &mut total,
            )
        };
        (status, out)
    };

    let (status, frames) = read_older(&older);
    assert_eq!(status, NuxStatus::Ok);
    assert_eq!(
        frames,
        scene.read(&step, &current).expect("the current struct")
    );
    assert_eq!(translation(&frames[1]), (16.0, 128.0), "row b");

    let mut mixed = older;
    mixed[1].struct_size = sized::<NuxSceneObject>();
    assert_eq!(read_older(&mixed).0, NuxStatus::InvalidStructSize);
    let mut short = older;
    for object in &mut short {
        object.struct_size = 8;
    }
    assert_eq!(
        read_older(&short).0,
        NuxStatus::InvalidStructSize,
        "below the first size a scene object had"
    );

    // A host built after a field is appended steps by its longer struct:
    // the read steps by it too and ignores the tail, in and out alike.
    let later = current.map(|object| LaterSceneObject {
        object: NuxSceneObject {
            struct_size: sized::<LaterSceneObject>(),
            ..object
        },
        appended: u64::MAX,
    });
    let mut out = [LaterFrame {
        frame: NuxIslandFrame {
            struct_size: sized::<LaterFrame>(),
            ..Default::default()
        },
        appended: u64::MAX,
    }; 2];
    let mut total = usize::MAX;
    let status = unsafe {
        nux_player_island_frames(
            scene.player,
            step.0,
            later.as_ptr().cast(),
            later.len(),
            out.as_mut_ptr().cast(),
            ptr::null_mut(),
            0,
            &mut total,
        )
    };
    assert_eq!(status, NuxStatus::Ok);
    for (later, frame) in out.iter().zip(&frames) {
        assert_eq!(
            NuxIslandFrame {
                struct_size: frame.struct_size,
                ..later.frame
            },
            *frame
        );
        assert_eq!(later.appended, u64::MAX, "the tail is the host's");
    }
    // The read wrote this runtime's size into each frame.
    out[0].frame.struct_size = sized::<LaterFrame>();
    out[1].frame.struct_size = sized::<NuxIslandFrame>();
    let status = unsafe {
        nux_player_island_frames(
            scene.player,
            step.0,
            later.as_ptr().cast(),
            later.len(),
            out.as_mut_ptr().cast(),
            ptr::null_mut(),
            0,
            &mut total,
        )
    };
    assert_eq!(status, NuxStatus::InvalidStructSize, "mixed out sizes");
}

/// `NuxSceneObject` as a host built after a field is appended lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct LaterSceneObject {
    object: NuxSceneObject,
    appended: u64,
}

/// `NuxIslandFrame` as a host built after a field is appended lays it out.
#[repr(C)]
#[derive(Clone, Copy)]
struct LaterFrame {
    frame: NuxIslandFrame,
    appended: u64,
}

#[test]
fn the_read_keeps_its_contract() {
    let scene = Played::new(&[page(vec![
        field(),
        item("Words", Kind::Text, Vec::new(), Vec::new()),
    ])]);
    let step = scene.settle();
    let field = root_object(scene.id(0, FIELD));
    let words = root_object(scene.id(0, "Words"));
    let missing = root_object(9_999);
    let sentinel = NuxIslandFrame {
        struct_size: sized::<NuxIslandFrame>(),
        opacity: 7.0,
        ..Default::default()
    };
    let read = |step: &Step, boxes: &[NuxSceneObject], out: &mut [NuxIslandFrame]| {
        let mut total = 7;
        let status = unsafe {
            nux_player_island_frames(
                scene.player,
                step.0,
                boxes.as_ptr(),
                boxes.len(),
                out.as_mut_ptr(),
                ptr::null_mut(),
                0,
                &mut total,
            )
        };
        if status != NuxStatus::Ok {
            assert_eq!(total, 0, "a refused read gives no clips");
        }
        status
    };

    assert_eq!(read(&step, &[], &mut []), NuxStatus::Ok, "count 0");
    let mut total = 7;
    assert_eq!(
        unsafe {
            nux_player_island_frames(
                scene.player,
                step.0,
                ptr::null(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                &mut total,
            )
        },
        NuxStatus::Ok
    );
    assert_eq!(total, 0, "count 0 has no clips");
    let mut out = [sentinel];
    let mut clips = [marker()];
    total = 7;
    assert_eq!(
        unsafe {
            nux_player_island_frames(
                scene.player,
                step.0,
                &field,
                1,
                out.as_mut_ptr(),
                ptr::null_mut(),
                3,
                &mut total,
            )
        },
        NuxStatus::NullArgument,
        "a NULL clip buffer with room"
    );
    assert_eq!(total, 0, "the total is set on every return");
    assert_eq!(
        unsafe {
            nux_player_island_frames(
                scene.player,
                step.0,
                &field,
                1,
                out.as_mut_ptr(),
                clips.as_mut_ptr(),
                clips.len(),
                ptr::null_mut(),
            )
        },
        NuxStatus::NullArgument,
        "no total"
    );
    assert_eq!(out, [sentinel]);
    assert_eq!(clips, [marker()]);
    let mut out = [sentinel];
    assert_eq!(read(&step, &[words], &mut out), NuxStatus::InvalidArgument);
    assert_eq!(read(&step, &[missing], &mut out), NuxStatus::NotFound);
    assert_eq!(out, [sentinel]);

    // Shorter than the frame's first size, which ends with `placeable`.
    let mut short = [NuxIslandFrame {
        struct_size: sized::<NuxIslandFrame>() - 8,
        ..sentinel
    }];
    assert_eq!(
        read(&step, &[field], &mut short),
        NuxStatus::InvalidStructSize
    );
    assert_eq!(short[0].opacity, 7.0);

    // A size that ends inside the frame's trailing padding is a size no
    // header gave, and a stride the frame's alignment does not divide.
    let last_field_end =
        std::mem::offset_of!(NuxIslandFrame, placeable) + std::mem::size_of::<u32>();
    assert!(
        last_field_end < std::mem::size_of::<NuxIslandFrame>(),
        "the frame has trailing padding on this target"
    );
    let mut padded = [NuxIslandFrame {
        struct_size: u32::try_from(last_field_end).unwrap(),
        ..sentinel
    }];
    assert_eq!(
        read(&step, &[field], &mut padded),
        NuxStatus::InvalidStructSize
    );
    assert_eq!(padded[0].opacity, 7.0);

    // Each array steps by its first element's size, so boxes of two sizes
    // in one array are refused.
    let mut out = [sentinel; 2];
    let older = NuxSceneObject {
        struct_size: 16,
        ..field
    };
    assert_eq!(
        read(&step, &[older, field], &mut out),
        NuxStatus::InvalidStructSize
    );
    assert_eq!(out, [sentinel; 2]);

    let mut out = [sentinel; 3];
    assert_eq!(
        read(&step, &[field, words, field], &mut out),
        NuxStatus::InvalidArgument
    );
    assert_eq!(out, [sentinel; 3], "one bad box writes nothing");
    assert_eq!(
        read(&step, &[field, field, missing], &mut out),
        NuxStatus::NotFound
    );
    assert_eq!(out, [sentinel; 3]);
    assert_eq!(read(&step, &[field, field], &mut out[..2]), NuxStatus::Ok);
    assert_eq!(out[0], out[1]);
}

/// A page drawn at half size: `world_transform` maps the field's frame to
/// the points `nux_player_text_input_geometry` gives for the layout box
/// around a text input in it.
#[test]
fn world_maps_the_frame_where_text_input_geometry_does() {
    use V::*;
    let mut field = field_box(
        at(16.0, 100.0, 200.0, 44.0),
        vec![item("Input", Kind::Input("hello"), Vec::new(), Vec::new())],
    );
    field.role = Some(u64::from(NUX_SEMANTIC_ROLE_TEXT_FIELD));
    let mut half = page(vec![field]);
    half.own = vec![("scaleX", F(0.5)), ("scaleY", F(0.5))];
    let scene = Played::new(&[half]);
    let step = scene.settle();
    step.present(scene.player);
    let frame = scene.frame(&step, FIELD);
    assert_eq!(frame.world_transform, [0.5, 0.0, 0.0, 0.5, 8.0, 50.0]);
    let mut geometry = NuxTextInputGeometry {
        struct_size: sized::<NuxTextInputGeometry>(),
        ..Default::default()
    };
    unsafe {
        let mut snapshot = ptr::null_mut();
        assert_eq!(
            nux_player_semantic_snapshot(scene.player, &mut snapshot),
            NuxStatus::Ok
        );
        let mut info = NuxSemanticSnapshotInfo {
            struct_size: sized::<NuxSemanticSnapshotInfo>(),
            ..Default::default()
        };
        assert_eq!(
            nux_semantic_snapshot_info(snapshot, &mut info),
            NuxStatus::Ok
        );
        let mut node = NuxSemanticNodeView {
            struct_size: sized::<NuxSemanticNodeView>(),
            ..Default::default()
        };
        for index in 0..info.node_count {
            assert_eq!(
                nux_semantic_snapshot_node(snapshot, index, &mut node),
                NuxStatus::Ok
            );
            if node.role == NUX_SEMANTIC_ROLE_TEXT_FIELD {
                break;
            }
        }
        assert_eq!(node.role, NUX_SEMANTIC_ROLE_TEXT_FIELD);
        let name = "editable";
        assert_eq!(
            nux_player_text_input_geometry(
                scene.player,
                snapshot,
                node.id,
                NuxStringView {
                    data: name.as_ptr().cast(),
                    len: name.len(),
                },
                &mut geometry,
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_semantic_snapshot_free(snapshot), NuxStatus::Ok);
    }
    assert_eq!(geometry.has_layout_ancestor, 1);
    assert_eq!(
        [
            geometry.layout_ancestor_min_x,
            geometry.layout_ancestor_min_y,
            geometry.layout_ancestor_max_x,
            geometry.layout_ancestor_max_y
        ],
        [
            frame.frame_min_x,
            frame.frame_min_y,
            frame.frame_max_x,
            frame.frame_max_y
        ]
    );
    let map =
        |m: [f32; 6], (x, y): (f32, f32)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    for corner in [(0.0, 0.0), (200.0, 0.0), (0.0, 44.0), (200.0, 44.0)] {
        let island = map(frame.world_transform, corner);
        let input = map(geometry.layout_ancestor_transform, corner);
        assert!(
            close(island.0, input.0) && close(island.1, input.1),
            "{corner:?}: {island:?} != {input:?}"
        );
    }
}

// The semantic node a scene object owns (`nux_player_semantic_node_for_object`).
//
// Oracle: the fixture's records. The root artboard has no boundary node,
// so its records' nodes take ids 1, 2, ... in the order the file writes
// them; each node's bounds are its box's, worked out from the CSS.

/// A capture of what the player last presented, freed on drop.
struct Capture(*mut NuxSemanticSnapshot);

impl Drop for Capture {
    fn drop(&mut self) {
        assert_eq!(unsafe { nux_semantic_snapshot_free(self.0) }, NuxStatus::Ok);
    }
}

impl Played {
    /// Settles, presents the last step and captures it.
    fn captured(&self) -> Capture {
        self.settle().present(self.player);
        self.capture()
    }

    fn capture(&self) -> Capture {
        let mut snapshot = ptr::null_mut();
        assert_eq!(
            unsafe { nux_player_semantic_snapshot(self.player, &mut snapshot) },
            NuxStatus::Ok
        );
        Capture(snapshot)
    }

    /// The node `object` owns in `capture`, and the status.
    fn node_of(&self, capture: &Capture, object: &NuxSceneObject) -> (NuxStatus, u32) {
        let mut id = u32::MAX;
        let status =
            unsafe { nux_player_semantic_node_for_object(self.player, capture.0, object, &mut id) };
        (status, id)
    }
}

/// Every node `capture` carries, in its order.
fn nodes(capture: &Capture) -> Vec<NuxSemanticNodeView> {
    let mut info = NuxSemanticSnapshotInfo {
        struct_size: sized::<NuxSemanticSnapshotInfo>(),
        ..Default::default()
    };
    assert_eq!(
        unsafe { nux_semantic_snapshot_info(capture.0, &mut info) },
        NuxStatus::Ok
    );
    (0..info.node_count)
        .map(|index| {
            let mut node = NuxSemanticNodeView {
                struct_size: sized::<NuxSemanticNodeView>(),
                ..Default::default()
            };
            assert_eq!(
                unsafe { nux_semantic_snapshot_node(capture.0, index, &mut node) },
                NuxStatus::Ok
            );
            node
        })
        .collect()
}

/// The field with a text field record on it.
fn field_with_node() -> Item {
    let mut field = field();
    field.role = Some(u64::from(NUX_SEMANTIC_ROLE_TEXT_FIELD));
    field
}

/// The field holds a text field record and a "Button" box below it a
/// button record: ids 1 and 2, the field above the button.
#[test]
fn a_box_s_node_is_the_one_its_semantic_data_makes() {
    let mut button = boxed("Button", at(16.0, 200.0, 100.0, 44.0), Vec::new());
    button.role = Some(u64::from(NUX_SEMANTIC_ROLE_BUTTON));
    let scene = Played::new(&[page(vec![field_with_node(), button])]);
    let capture = scene.captured();
    assert_eq!(
        nodes(&capture)
            .iter()
            .map(|node| (node.id, node.role))
            .collect::<Vec<_>>(),
        [
            (1, NUX_SEMANTIC_ROLE_TEXT_FIELD),
            (2, NUX_SEMANTIC_ROLE_BUTTON)
        ]
    );
    assert_eq!(
        scene.node_of(&capture, &root_object(scene.id(0, FIELD))),
        (NuxStatus::Ok, 1)
    );
    assert_eq!(
        scene.node_of(&capture, &root_object(scene.id(0, "Button"))),
        (NuxStatus::Ok, 2)
    );
}

/// A field under `display: none` is not read, a box with no record and a
/// text own no node, and a local id past the page's objects names nothing.
#[test]
fn an_object_with_no_node_in_the_capture_is_not_found() {
    use V::*;
    let mut hidden = field_with_node();
    hidden.css.push(("display", U(3)));
    let scene = Played::new(&[page(vec![
        hidden,
        boxed("Plain", at(16.0, 200.0, 100.0, 44.0), Vec::new()),
        item("Words", Kind::Text, Vec::new(), Vec::new()),
    ])]);
    let capture = scene.captured();
    assert!(
        nodes(&capture).is_empty(),
        "a record under display: none is not read"
    );
    let objects = [FIELD, "Plain", "Words"]
        .map(|name| root_object(scene.id(0, name)))
        .into_iter()
        .chain([root_object(999)]);
    for object in objects {
        assert_eq!(
            scene.node_of(&capture, &object),
            (NuxStatus::NotFound, 0),
            "{}",
            object.local_id
        );
    }
}

/// Each occurrence of the card's field holds its own record, found by its
/// occurrence. Each node sits where that occurrence's field is drawn
/// (`each_occurrence_of_a_box_reads_its_own_frame`): 100 by 44, 16 in and
/// 8 down in a card, the used card first and the rows after it.
#[test]
fn each_occurrence_of_a_field_finds_its_own_node() {
    let scene = addressed_with(Some(u64::from(NUX_SEMANTIC_ROLE_TEXT_FIELD)));
    let capture = scene.captured();
    let field = scene.id(1, FIELD);
    let used = [NuxScenePathSegment {
        artboard_global_id: PAGE_GLOBAL_ID,
        local_id: scene.id(0, "Used"),
    }];
    let list = [NuxScenePathSegment {
        artboard_global_id: PAGE_GLOBAL_ID,
        local_id: scene.id(0, "Cards"),
    }];
    let row = |key| {
        [NuxSceneRowKey {
            artboard_global_id: PAGE_GLOBAL_ID,
            host_local_id: scene.id(0, "Cards"),
            key: bytes(key),
        }]
    };
    let (row_a, row_b) = (row("a"), row("b"));
    let inside = |path: &[NuxScenePathSegment], rows: &[NuxSceneRowKey]| NuxSceneObject {
        struct_size: sized::<NuxSceneObject>(),
        local_id: field,
        path: path.as_ptr(),
        path_len: path.len(),
        row_keys: rows.as_ptr(),
        row_key_count: rows.len(),
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
        created_id: 0,
    };
    let sits_at = |capture: &Capture, object: &NuxSceneObject, top: f32| {
        let (status, id) = scene.node_of(capture, object);
        assert_eq!(status, NuxStatus::Ok, "top {top}");
        let node = nodes(capture)
            .into_iter()
            .find(|node| node.id == id)
            .expect("its node is in the capture");
        assert_eq!(node.role, NUX_SEMANTIC_ROLE_TEXT_FIELD);
        let bounds = [node.min_x, node.min_y, node.max_x, node.max_y];
        let expected = [16.0, top, 116.0, top + 44.0];
        assert!(
            bounds.iter().zip(expected).all(|(a, b)| close(*a, b)),
            "bounds {bounds:?}, expected {expected:?}"
        );
    };
    assert_eq!(nodes(&capture).len(), 3);
    sits_at(&capture, &inside(&used, &[]), 8.0);
    sits_at(&capture, &inside(&list, &row_a), 68.0);
    sits_at(&capture, &inside(&list, &row_b), 128.0);

    // Removing a row changes the scene: the capture before it is stale,
    // and in the new one the row that is gone names nothing.
    scene.rows.remove.replace(vec!["a"]);
    let after = scene.captured();
    assert_eq!(
        scene.node_of(&capture, &inside(&list, &row_b)),
        (NuxStatus::HandleMismatch, 0)
    );
    assert_eq!(
        scene.node_of(&after, &inside(&list, &row_a)),
        (NuxStatus::NotFound, 0)
    );
    sits_at(&after, &inside(&list, &row_b), 68.0);
}

#[test]
fn another_player_s_capture_or_no_capture_is_refused() {
    let scene = Played::new(&[page(vec![field_with_node()])]);
    let other = Played::new(&[page(vec![field_with_node()])]);
    let capture = scene.captured();
    let theirs = other.captured();
    let object = root_object(scene.id(0, FIELD));
    assert_eq!(scene.node_of(&capture, &object), (NuxStatus::Ok, 1));
    assert_eq!(
        scene.node_of(&theirs, &object),
        (NuxStatus::HandleMismatch, 0)
    );
    let mut id = u32::MAX;
    assert_eq!(
        unsafe {
            nux_player_semantic_node_for_object(
                scene.player,
                scene.player.cast_const().cast(),
                &object,
                &mut id,
            )
        },
        NuxStatus::HandleMismatch
    );
    assert_eq!(id, 0);
}

/// `out_node_id`, then `object`, then `player` and `snapshot`: an object
/// whose size is wrong is refused before the missing handles are.
#[test]
fn arguments_are_checked_in_order() {
    let scene = Played::new(&[page(vec![field_with_node()])]);
    let capture = scene.captured();
    let object = root_object(scene.id(0, FIELD));
    let wrong_size = NuxSceneObject {
        struct_size: 0,
        ..object
    };
    let call = |player: *const NuxPlayer,
                snapshot: *const NuxSemanticSnapshot,
                object: *const NuxSceneObject| {
        let mut id = u32::MAX;
        let status =
            unsafe { nux_player_semantic_node_for_object(player, snapshot, object, &mut id) };
        (status, id)
    };
    assert_eq!(
        unsafe {
            nux_player_semantic_node_for_object(
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
            )
        },
        NuxStatus::NullArgument
    );
    assert_eq!(
        call(scene.player, capture.0, ptr::null()),
        (NuxStatus::NullArgument, 0)
    );
    assert_eq!(
        call(ptr::null(), ptr::null(), &wrong_size),
        (NuxStatus::InvalidStructSize, 0)
    );
    assert_eq!(
        call(ptr::null(), capture.0, &object),
        (NuxStatus::NullArgument, 0)
    );
    assert_eq!(
        call(scene.player, ptr::null(), &object),
        (NuxStatus::NullArgument, 0)
    );
    assert_eq!(call(scene.player, capture.0, &object), (NuxStatus::Ok, 1));
}

// Our layer (UNIV-7709): presses through the C edge, on pages written by
// the builders above.
#[path = "press_tests.rs"]
mod press_tests;
