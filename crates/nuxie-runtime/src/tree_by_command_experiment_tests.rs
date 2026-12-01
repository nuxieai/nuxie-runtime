//! EXPERIMENT (UNIV-7604). Never merged. Tests and the cost run for
//! `tree_by_command_experiment.rs`. Each test loads a file, makes an
//! instance as a player would, and only then edits it.
use super::*;
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::core::CoreObject;
use crate::mechanical_port::source::generated::core_registry::CoreRegistry;
use crate::mechanical_port::source::layout_component::LayoutComponent;
use crate::{File, RuntimeFactoryHandle, RuntimeFileHandle};
use nuxie_render_api::{PersistentFactory, RecordingFactory};
use nuxie_schema::definition_by_name;

pub(super) fn key(kind: &str, name: &str) -> i32 {
    let d = definition_by_name(kind).unwrap_or_else(|| panic!("type {kind}"));
    std::iter::once(d.name)
        .chain(d.ancestors.iter().copied())
        .filter_map(definition_by_name)
        .flat_map(|d| d.properties)
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("{kind}.{name}"))
        .key
        .int
        .into()
}

pub(super) fn make(kind: &str) -> Box<dyn CoreObject> {
    let type_key = definition_by_name(kind)
        .unwrap_or_else(|| panic!("type {kind}"))
        .type_key
        .int;
    crate::make_core(type_key.into()).unwrap_or_else(|| panic!("no {kind}"))
}

/// Command: set a property.
pub(super) fn set(handle: &CoreHandle, kind: &str, props: &[(&str, V<'_>)]) {
    for (name, value) in props {
        let key = key(kind, name);
        let done = match value {
            V::U(n) => CoreRegistry::set_uint_handle(handle, key, *n as u32),
            V::F(v) => CoreRegistry::set_double_handle(handle, key, *v),
            V::S(s) => CoreRegistry::set_string_handle(handle, key, (*s).to_owned()),
            V::B(v) => CoreRegistry::set_bool_handle(handle, key, *v),
            V::Color(c) => CoreRegistry::set_color_handle(handle, key, *c as i32),
            V::I(n) => CoreRegistry::set_int_handle(handle, key, *n as i32),
            V::Bytes(_) => false,
        };
        assert!(done, "set {kind}.{name}");
    }
}

pub(super) struct Live {
    factory: PersistentFactory<RecordingFactory>,
    pub file: RuntimeFileHandle,
    pub instance: RuntimeArtboardInstanceHandle,
    pub root: CoreHandle,
}

impl Live {
    pub fn load(bytes: &[u8]) -> Option<Self> {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("retained factory"),
            None,
            None,
            None,
        )?;
        let instance = file.with_file(File::artboard_default)?;
        let root = instance.core_handle();
        Some(Self {
            factory,
            file,
            instance,
            root,
        })
    }

    /// Advance by `seconds` and draw one frame into a fresh recording.
    pub fn frame(&self, seconds: f32) -> String {
        self.instance.advance_default(seconds);
        self.draw()
    }

    /// Draw one frame as the instance is, without advancing it.
    pub fn draw(&self) -> String {
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.instance.draw(&mut renderer);
        self.factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned()
    }

    /// Command: create an object under the object with id `parent`.
    pub fn create(&self, kind: &str, parent: u32, props: &[(&str, V<'_>)]) -> (CoreHandle, u32) {
        let (handle, id) = append(&self.root, make(kind), parent);
        set(&handle, kind, props);
        (handle, id)
    }

    pub fn object(&self, id: u32) -> CoreHandle {
        self.instance
            .with_artboard(|artboard| artboard.base.resolve_handle(id))
            .unwrap_or_else(|| panic!("object {id}"))
    }

    /// A Rive shape: a rectangle with a solid fill, centered at `at`.
    pub fn create_shape(&self, parent: u32, at: (f32, f32), color: u32) -> Vec<(CoreHandle, u32)> {
        use V::*;
        let shape = self.create("Shape", parent, &[("x", F(at.0)), ("y", F(at.1))]);
        let rect = self.create(
            "Rectangle",
            shape.1,
            &[("width", F(20.0)), ("height", F(20.0))],
        );
        let fill = self.create("Fill", shape.1, &[]);
        let solid = self.create("SolidColor", fill.1, &[("colorValue", Color(color))]);
        vec![shape, rect, fill, solid]
    }

    /// A CSS box in the flow, with a solid background.
    pub fn create_box(&self, parent: u32, size: (f32, f32), color: u32) -> Vec<(CoreHandle, u32)> {
        use V::*;
        let layout = self.create("LayoutComponent", parent, &[("name", S("new"))]);
        let style = self.create("LayoutComponentStyle", layout.1, &[]);
        set(&layout.0, "LayoutComponent", &[("styleId", U(style.1.into()))]);
        let record = self.create(
            "LayoutCssStyle",
            layout.1,
            &[
                ("widthKind", U(1)),
                ("width", F(size.0)),
                ("heightKind", U(1)),
                ("height", F(size.1)),
            ],
        );
        let fill = self.create("Fill", layout.1, &[]);
        let solid = self.create("SolidColor", fill.1, &[("colorValue", Color(color))]);
        vec![layout, style, record, fill, solid]
    }
}

pub(super) fn handles(made: &[(CoreHandle, u32)]) -> Vec<CoreHandle> {
    made.iter().map(|(handle, _)| handle.clone()).collect()
}

const RED: u32 = 0xffff_0000;
const GREEN: u32 = 0xff00_ff00;
const BLUE: u32 = 0xff00_00ff;
const YELLOW: u32 = 0xffff_ff00;

fn shape(b: &mut Vec<u8>, next: &mut u64, at: (f32, f32), color: u32) -> u64 {
    use V::*;
    let shape = *next;
    obj(
        b,
        "Shape",
        &[("parentId", U(0)), ("x", F(at.0)), ("y", F(at.1))],
    );
    obj(
        b,
        "Rectangle",
        &[
            ("parentId", U(shape)),
            ("width", F(20.0)),
            ("height", F(20.0)),
        ],
    );
    obj(b, "Fill", &[("parentId", U(shape))]);
    obj(
        b,
        "SolidColor",
        &[("parentId", U(shape + 2)), ("colorValue", Color(color))],
    );
    *next += 4;
    shape
}

/// A Rive artboard (no CSS) with three square shapes: red (id 1), green
/// (id 5) and blue (id 9).
fn three_shapes() -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[("name", S("shapes")), ("width", F(100.0)), ("height", F(100.0))],
    );
    let mut next = 1;
    shape(&mut b, &mut next, (10.0, 10.0), RED);
    shape(&mut b, &mut next, (30.0, 10.0), GREEN);
    shape(&mut b, &mut next, (50.0, 10.0), BLUE);
    b
}

/// `three_shapes` with one authored animation, "slide", that moves the
/// green shape (id 5) from x 30 to x 90 over one second.
fn three_shapes_animated() -> Vec<u8> {
    use V::*;
    let mut b = three_shapes();
    obj(
        &mut b,
        "LinearAnimation",
        &[("name", S("slide")), ("fps", U(60)), ("duration", U(60))],
    );
    obj(&mut b, "KeyedObject", &[("objectId", U(5))]);
    obj(
        &mut b,
        "KeyedProperty",
        &[("propertyKey", U(key("Shape", "x") as u64))],
    );
    for (frame, value) in [(0, 30.0), (60, 90.0)] {
        obj(
            &mut b,
            "KeyFrameDouble",
            &[("frame", U(frame)), ("value", F(value)), ("interpolationType", U(1))],
        );
    }
    b
}

fn css_box(b: &mut Vec<u8>, next: &mut u64, parent: u64, name: &str, css: &[(&str, V<'_>)], color: Option<u32>) -> u64 {
    use V::*;
    let id = *next;
    obj(
        b,
        "LayoutComponent",
        &[("name", S(name)), ("parentId", U(parent)), ("styleId", U(id + 1))],
    );
    obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
    let mut record = vec![("parentId", U(id))];
    record.extend_from_slice(css);
    obj(b, "LayoutCssStyle", &record);
    *next += 3;
    if let Some(color) = color {
        obj(b, "Fill", &[("parentId", U(id))]);
        obj(
            b,
            "SolidColor",
            &[("parentId", U(*next)), ("colorValue", Color(color))],
        );
        *next += 2;
    }
    id
}

fn sized(width: f32, height: f32) -> Vec<(&'static str, V<'static>)> {
    vec![
        ("widthKind", V::U(1)),
        ("width", V::F(width)),
        ("heightKind", V::U(1)),
        ("height", V::F(height)),
    ]
}

/// A CSS artboard 300 by 100 holding a flex row "row" (id 3) of three
/// 40 by 40 boxes: "a" red (id 6), "b" green (id 11), "c" blue (id 16).
fn flex_row() -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("flex")),
            ("width", F(300.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    );
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]);
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]);
    let mut next = 3;
    let mut row = sized(300.0, 100.0);
    row.push(("display", U(1)));
    let row = css_box(&mut b, &mut next, 0, "row", &row, None);
    assert_eq!(row, 3);
    css_box(&mut b, &mut next, row, "a", &sized(40.0, 40.0), Some(RED));
    css_box(&mut b, &mut next, row, "b", &sized(40.0, 40.0), Some(GREEN));
    css_box(&mut b, &mut next, row, "c", &sized(40.0, 40.0), Some(BLUE));
    b
}

fn layout_frame(handle: &CoreHandle) -> (f32, f32, f32, f32) {
    handle
        .with_downcast::<LayoutComponent, _>(|layout| {
            let bounds = layout.layout_bounds();
            (bounds.min_x, bounds.min_y, bounds.width(), bounds.height())
        })
        .expect("a layout box")
}

fn color_positions(stream: &str, colors: &[u32]) -> Vec<Option<usize>> {
    colors
        .iter()
        .map(|color| stream.find(&format!("{color:08x}")))
        .collect()
}

// ---------------------------------------------------------------------------
// Experiment 1: append and draw, then insert in the middle.

#[test]
fn exp1_appended_shape_is_not_drawn_until_the_lists_are_rebuilt() {
    let live = Live::load(&three_shapes()).unwrap();
    let before = live.frame(0.0);
    eprintln!("[exp1] before:\n{before}");
    assert!(before.contains(&format!("{RED:08x}")), "red in the frame");
    assert!(!before.contains(&format!("{YELLOW:08x}")));

    let made = live.create_shape(0, (70.0, 10.0), YELLOW);
    assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);

    // Attached but with stale derived lists: the frame is unchanged.
    let stale = live.frame(0.0);
    assert!(
        !stale.contains(&format!("{YELLOW:08x}")),
        "attach alone must not reach the frame"
    );

    let timings = rebuild_derived(&live.root, &handles(&made));
    eprintln!("[exp1] rebuild {timings:?}");
    let after = live.frame(0.0);
    eprintln!("[exp1] after:\n{after}");
    assert!(after.contains(&format!("{YELLOW:08x}")), "yellow in the frame");
    assert!(after.contains(&format!("{RED:08x}")));
    eprintln!("[exp1] draw list {:?}", probe::draw_list_labels(&live.root));
    eprintln!("[exp1] order {:?}", probe::dependency_order(&live.root));
}

#[test]
fn exp1_running_the_whole_setup_pass_again_duplicates_children() {
    let live = Live::load(&three_shapes()).unwrap();
    live.frame(0.0);
    let count = |live: &Live| root_children(&live.root).len();
    let before = count(&live);
    let status = Artboard::initialize_handle(&live.root);
    let after = count(&live);
    eprintln!("[exp1] root children before {before}; a second initialize answered {status:?} and left {after}");
    assert!(after > before, "children are added a second time");
}

#[test]
fn exp1_insert_in_the_middle_of_a_rive_parent() {
    let live = Live::load(&three_shapes()).unwrap();
    live.frame(0.0);
    eprintln!("[exp1] loaded draw list {:?}", probe::draw_list_labels(&live.root));
    let made = live.create_shape(0, (20.0, 10.0), YELLOW);
    assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);

    // Appended: last child, so last in the draw list.
    rebuild_derived(&live.root, &handles(&made));
    let appended = live.frame(0.0);
    let last = probe::draw_list_labels(&live.root);
    eprintln!("[exp1] appended draw list {last:?}");
    eprintln!("[exp1] appended colors {:?}", color_positions(&appended, &[RED, GREEN, BLUE, YELLOW]));
    assert_eq!(last, ["1", "5", "9", "13"]);

    // Moved between red and green.
    assert!(place_child(&live.root, &live.root, &made[0].0, 1));
    rebuild_derived(&live.root, &[]);
    let placed = live.frame(0.0);
    let middle = probe::draw_list_labels(&live.root);
    eprintln!("[exp1] placed draw list {middle:?}");
    let positions = color_positions(&placed, &[RED, YELLOW, GREEN, BLUE]);
    eprintln!("[exp1] placed colors (red, yellow, green, blue) {positions:?}");
    assert_eq!(middle, ["1", "13", "5", "9"]);
    // The frame draws the list back to front or front to back, but in one
    // direction: yellow sits between red and green.
    let at: Vec<usize> = positions.into_iter().map(Option::unwrap).collect();
    assert!(
        (at[0] < at[1] && at[1] < at[2] && at[2] < at[3])
            || (at[0] > at[1] && at[1] > at[2] && at[2] > at[3]),
        "yellow draws between red and green: {at:?}"
    );
    assert_ne!(appended, placed);
}

#[test]
fn exp1_insert_in_the_middle_of_a_css_flex_row() {
    let live = Live::load(&flex_row()).unwrap();
    live.frame(0.0);
    let row = live.object(3);
    let (a, b, c) = (live.object(6), live.object(11), live.object(16));
    eprintln!(
        "[exp1] loaded frames a {:?} b {:?} c {:?}",
        layout_frame(&a),
        layout_frame(&b),
        layout_frame(&c)
    );
    eprintln!("[exp1] loaded draw list {:?}", probe::draw_list_labels(&live.root));
    assert_eq!(layout_frame(&b).0, 40.0);

    let made = live.create_box(3, (25.0, 40.0), YELLOW);
    let new = made[0].0.clone();
    assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);
    assert!(place_child(&live.root, &row, &new, {
        // The row's children are its style, its record, then a, b, c.
        let children = row
            .with(|object| object.as_container_component().unwrap().children().to_vec())
            .unwrap();
        children.iter().position(|child| child == &b).unwrap()
    }));
    resync_layout_parent(&row);
    rebuild_derived(&live.root, &handles(&made));
    let frame = live.frame(0.0);
    eprintln!(
        "[exp1] frames a {:?} new {:?} b {:?} c {:?}",
        layout_frame(&a),
        layout_frame(&new),
        layout_frame(&b),
        layout_frame(&c)
    );
    let list = probe::draw_list_labels(&live.root);
    eprintln!("[exp1] draw list {list:?}");
    assert_eq!(layout_frame(&a).0, 0.0);
    assert_eq!(layout_frame(&new).0, 40.0);
    assert_eq!(layout_frame(&b).0, 65.0);
    assert_eq!(layout_frame(&c).0, 105.0);
    let at: Vec<usize> = color_positions(&frame, &[RED, YELLOW, GREEN, BLUE])
        .into_iter()
        .map(Option::unwrap)
        .collect();
    eprintln!("[exp1] colors (red, yellow, green, blue) {at:?}");
    assert!(
        (at[0] < at[1] && at[1] < at[2] && at[2] < at[3])
            || (at[0] > at[1] && at[1] > at[2] && at[2] > at[3]),
        "yellow paints between red and green: {at:?}"
    );
}

/// The split is faithful when a rebuild of an instance nobody edited
/// changes nothing: same draw list, same dependency order, same frame.
/// Also counts the files whose object table is already in tree order, which
/// is what would let a tree walk replace table order for loaded files too.
#[test]
fn exp1_rebuild_changes_nothing_on_an_unedited_instance() {
    let mut files = Vec::new();
    let mut roots = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")];
    let upstream = std::env::var_os("RIVE_RUNTIME_DIR")
        .unwrap_or_else(|| "/Users/levi/dev/oss/rive-runtime".into());
    roots.push(std::path::PathBuf::from(upstream).join("tests/unit_tests/assets"));
    while let Some(dir) = roots.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!("[exp1] no directory {}", dir.display());
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                roots.push(path);
            } else if path.extension().is_some_and(|e| e == "riv") {
                files.push(path);
            }
        }
    }
    files.sort();
    let (mut loaded, mut same_table, mut same_tree, mut tree_ordered) = (0, 0, 0, 0);
    let mut differing = Vec::new();
    let mut everything_same = 0;
    let mut everything_differs = Vec::new();
    let mut everything_panics = Vec::new();
    // Panics are expected and counted here; keep their backtraces out.
    std::panic::set_hook(Box::new(|_| {}));
    for path in &files {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes_for = bytes.clone();
        let name_for = name.clone();
        let Ok(result) = std::panic::catch_unwind(move || {
            let name = name_for;
            let live = Live::load(&bytes_for)?;
            live.frame(0.0);
            live.frame(0.1);
            let lists = (
                probe::draw_list_labels(&live.root),
                probe::dependency_order(&live.root),
                probe::advancing_count(&live.root),
            );
            let control = live.frame(0.0);
            let frame = live.frame(0.0);
            if control != frame {
                eprintln!("[exp1] {name}: control, two frames at zero elapsed differ with no rebuild");
            }
            let in_tree_order = probe::table_is_tree_order(&live.root);

            rebuild_derived(&live.root, &[]);
            let table_lists = (
                probe::draw_list_labels(&live.root),
                probe::dependency_order(&live.root),
                probe::advancing_count(&live.root),
            );
            let table_frame = live.frame(0.0);
            if frame != table_frame {
                let differing = frame
                    .lines()
                    .zip(table_frame.lines())
                    .find(|(before, after)| before != after);
                eprintln!("[exp1] {name}: first differing frame line {differing:?}");
            }

            probe::use_explicit_order(&live.root);
            rebuild_derived(&live.root, &[]);
            let explicit_same =
                probe::draw_list_labels(&live.root) == lists.0 && live.frame(0.0) == table_frame;
            eprintln!("[exp1] explicit-order {name}: same {explicit_same}");

            probe::use_tree_order(&live.root);
            rebuild_derived(&live.root, &[]);
            let tree_draw = probe::draw_list_labels(&live.root);
            let tree_frame = live.frame(0.0);
            Some((
                lists == table_lists && frame == table_frame,
                lists.0 == tree_draw && frame == tree_frame,
                in_tree_order,
                lists.1 == table_lists.1,
                lists.0 == table_lists.0,
            ))
        }) else {
            differing.push(format!("{name}: panicked"));
            continue;
        };
        let Some((table_same, tree_same, in_tree_order, order_same, draw_same)) = result else {
            continue;
        };
        // The same file again, with `build_dependencies` run a second time
        // on every object.
        match std::panic::catch_unwind(|| {
            let live = Live::load(&bytes)?;
            live.frame(0.0);
            let lists = (
                probe::draw_list_labels(&live.root),
                probe::dependency_order(&live.root),
            );
            let frame = live.frame(0.0);
            rebuild_everything(&live.root);
            let again = (
                probe::draw_list_labels(&live.root),
                probe::dependency_order(&live.root),
            );
            Some(lists == again && frame == live.frame(0.0))
        }) {
            Ok(Some(true)) => everything_same += 1,
            Ok(_) => everything_differs.push(name.clone()),
            Err(_) => everything_panics.push(name.clone()),
        }
        loaded += 1;
        same_table += usize::from(table_same);
        same_tree += usize::from(tree_same);
        tree_ordered += usize::from(in_tree_order);
        if !table_same || !tree_same {
            differing.push(format!(
                "{name}: table-order rebuild same {table_same} (dependency order {order_same}, draw list {draw_same}), tree-order rebuild same {tree_same}, table is tree order {in_tree_order}"
            ));
        }
    }
    eprintln!(
        "[exp1] corpus: {} files found, {loaded} loaded with a default artboard; rebuild in table order changed nothing in {same_table}; rebuild in tree order changed nothing in {same_tree}; object table already in tree order in {tree_ordered}",
        files.len()
    );
    let _ = std::panic::take_hook();
    eprintln!(
        "[exp1] corpus: with build_dependencies run again on every object: nothing changed in {everything_same}, changed in {} {:?}, panicked in {} {:?}",
        everything_differs.len(),
        everything_differs,
        everything_panics.len(),
        everything_panics
    );
    for line in &differing {
        eprintln!("[exp1] differs: {line}");
    }
    assert!(loaded > 0);
}

// ---------------------------------------------------------------------------
// Experiment 2: a linear animation on an object added by command.

fn x_of(handle: &CoreHandle) -> f32 {
    CoreRegistry::get_double_handle(handle, key("Shape", "x")).unwrap()
}

#[test]
fn exp2_an_animation_built_by_command_moves_an_appended_shape() {
    let live = Live::load(&three_shapes()).unwrap();
    live.frame(0.0);
    let made = live.create_shape(0, (70.0, 10.0), YELLOW);
    assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);
    rebuild_derived(&live.root, &handles(&made));
    live.frame(0.0);

    let track = [Track {
        object_id: made[0].1,
        property_key: key("Shape", "x") as u32,
        keys: &[(0, 0.0), (60, 100.0)],
    }];
    // Checked against the instance: the target is there.
    let built = build_animation(&live.root, 60, 60, 0, &track);
    eprintln!("[exp2] built against the instance: status {:?}, kept {} of {}", built.status, built.kept, built.asked);
    assert_eq!(built.kept, 1);

    let mut playing = play(&built, &live.instance);
    let mut xs = Vec::new();
    let mut frames = Vec::new();
    for _ in 0..4 {
        playing.advance_and_apply(0.125);
        xs.push(x_of(&made[0].0));
        frames.push(live.draw());
    }
    eprintln!("[exp2] x after each 1/8 second: {xs:?}");
    assert!((xs[0] - 12.5).abs() < 0.01 && (xs[3] - 50.0).abs() < 0.01, "{xs:?}");
    assert!(frames.iter().all(|frame| frame.contains(&format!("{YELLOW:08x}"))));
    assert!(frames.windows(2).all(|pair| pair[0] != pair[1]), "each frame differs");

    // Checked against the source artboard, which is where every authored
    // animation is checked: the target id does not exist there.
    let source = live.file.with_file(|file| file.artboard_at_source(0)).unwrap();
    let on_source = build_animation(&source, 60, 60, 0, &track);
    eprintln!(
        "[exp2] built against the source: status {:?}, kept {} of {}, keyed objects left {}",
        on_source.status,
        on_source.kept,
        on_source.asked,
        on_source.animation.borrow().keyed_objects().len()
    );
    assert_eq!(on_source.kept, 0, "the source prunes a target it does not hold");
}

#[test]
fn exp2_an_authored_animation_still_plays_on_an_edited_instance() {
    let live = Live::load(&three_shapes_animated()).unwrap();
    live.frame(0.0);
    let green = live.object(5);
    let made = live.create_shape(0, (70.0, 10.0), YELLOW);
    assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);
    assert!(place_child(&live.root, &live.root, &made[0].0, 0));
    rebuild_derived(&live.root, &handles(&made));

    // Ids are table positions and an append or a move changes none of
    // them, so the file's animation still finds the green shape.
    let mut slide = live.instance.animation_at(0).expect("slide");
    slide.advance_and_apply(0.5);
    eprintln!("[exp2] authored animation on the edited instance: green x {}", x_of(&green));
    assert!((x_of(&green) - 60.0).abs() < 0.01);

    // Remove its target. The slot becomes None and the keyed object finds
    // nothing to write.
    remove_subtree(&live.root, &green, true);
    rebuild_derived(&live.root, &[]);
    slide.advance_and_apply(0.25);
    let frame = live.draw();
    assert!(!frame.contains(&format!("{GREEN:08x}")), "green is gone");
    assert!(frame.contains(&format!("{YELLOW:08x}")));
    eprintln!("[exp2] authored animation after its target was removed: no panic, green not drawn");
}

#[test]
fn exp2_a_keyed_transform_marks_its_box_only_where_the_animation_is_checked() {
    let live = Live::load(&flex_row()).unwrap();
    live.frame(0.0);
    let made = live.create_box(3, (25.0, 40.0), YELLOW);
    let new = made[0].0.clone();
    assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);
    resync_layout_parent(&live.object(3));
    rebuild_derived(&live.root, &handles(&made));
    live.frame(0.0);
    let keyed = |handle: &CoreHandle| {
        handle
            .with_downcast::<LayoutComponent, _>(LayoutComponent::transform_keyed)
            .unwrap()
    };
    assert!(!keyed(&new));
    let track = [Track {
        object_id: made[0].1,
        property_key: key("LayoutComponent", "x") as u32,
        keys: &[(0, 0.0), (60, 30.0)],
    }];
    let built = build_animation(&live.root, 60, 60, 0, &track);
    eprintln!(
        "[exp2] keyed x on an appended CSS box: kept {} of {}, marked as transform keyed {}",
        built.kept,
        built.asked,
        keyed(&new)
    );
    assert_eq!(built.kept, 1);
    assert!(keyed(&new), "the check against the instance sets the mark");
    let mut playing = play(&built, &live.instance);
    let before = live.draw();
    playing.advance_and_apply(0.5);
    let after = live.draw();
    eprintln!("[exp2] frame changed while the box's x is keyed: {}", before != after);
}

// ---------------------------------------------------------------------------
// Experiment 3: a layout child inserted into a flex container, then removed.

#[test]
fn exp3_a_layout_child_joins_and_leaves_a_flex_row() {
    let live = Live::load(&flex_row()).unwrap();
    live.frame(0.0);
    let row = live.object(3);
    let (a, b, c) = (live.object(6), live.object(11), live.object(16));
    let passes = Artboard::layout_pass_count();
    live.frame(0.0);
    eprintln!("[exp3] layout passes in an idle frame: {}", Artboard::layout_pass_count() - passes);

    let made = live.create_box(3, (25.0, 40.0), YELLOW);
    let new = made[0].0.clone();
    assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);

    // 1. Attach only. The new box synced its own children; nothing told its
    // parent.
    live.frame(0.0);
    eprintln!(
        "[exp3] after attach alone: new {:?}, c {:?}",
        layout_frame(&new),
        layout_frame(&c)
    );
    let attach_only = layout_frame(&new);

    // 2. The parent syncs its children again, and the lists are rebuilt.
    resync_layout_parent(&row);
    rebuild_derived(&live.root, &handles(&made));
    let passes = Artboard::layout_pass_count();
    let appended = live.frame(0.0);
    eprintln!(
        "[exp3] after parent sync and rebuild: a {:?} b {:?} c {:?} new {:?}; layout passes {}",
        layout_frame(&a),
        layout_frame(&b),
        layout_frame(&c),
        layout_frame(&new),
        Artboard::layout_pass_count() - passes
    );
    assert_eq!(layout_frame(&new), (120.0, 0.0, 25.0, 40.0));
    assert!(appended.contains(&format!("{YELLOW:08x}")));
    eprintln!("[exp3] attach alone gave the new box the frame {attach_only:?}");

    // 3. A property write on the new box lays out again through the
    // ordinary path.
    set(&made[2].0, "LayoutCssStyle", &[("width", V::F(60.0))]);
    live.frame(0.0);
    eprintln!("[exp3] after widening the new box to 60: new {:?}", layout_frame(&new));
    assert_eq!(layout_frame(&new).2, 60.0);

    // 4. Remove box b (with its style, record and paint).
    let removed = remove_subtree(&live.root, &b, true);
    rebuild_derived(&live.root, &[]);
    let passes = Artboard::layout_pass_count();
    let after = live.frame(0.0);
    eprintln!(
        "[exp3] removed {} objects; a {:?} c {:?} new {:?}; layout passes {}",
        removed.len(),
        layout_frame(&a),
        layout_frame(&c),
        layout_frame(&new),
        Artboard::layout_pass_count() - passes
    );
    assert_eq!(layout_frame(&c).0, 40.0);
    assert_eq!(layout_frame(&new).0, 80.0);
    assert!(!after.contains(&format!("{GREEN:08x}")));
    assert!(!b.is_alive());
    // More frames after the removal, to shake out anything that kept b.
    for _ in 0..3 {
        live.frame(0.016);
    }
}

/// The removal that upstream's comments warn about: the removed objects
/// stay in other components' dependents lists.
#[test]
fn exp3_removal_without_cleaning_dependents() {
    let live = Live::load(&flex_row()).unwrap();
    live.frame(0.0);
    let b = live.object(11);
    remove_subtree(&live.root, &b, false);
    rebuild_derived(&live.root, &[]);
    let order = probe::dependency_order(&live.root);
    let dead = order.iter().filter(|entry| *entry == "dead").count();
    eprintln!("[exp3] no dependents cleaning: {dead} dead entries in a dependency order of {}", order.len());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for _ in 0..3 {
            live.frame(0.016);
        }
        live.draw()
    }));
    match outcome {
        Ok(frame) => eprintln!(
            "[exp3] no dependents cleaning: three frames ran without a panic; green drawn {}",
            frame.contains(&format!("{GREEN:08x}"))
        ),
        Err(_) => eprintln!("[exp3] no dependents cleaning: PANIC while advancing or drawing"),
    }
}

// ---------------------------------------------------------------------------
// Experiment 4: what one rebuild per batch costs.
//
// Run in a release build:
//   tools/bazel/runtime.py test --release -p nuxie-runtime \
//     --features tree-by-command-experiment --lib exp4_ -- --ignored --nocapture

/// A CSS page of about `target` objects: sections that are flex rows of ten
/// cards, each card a filled box holding one filled box. A state machine
/// listens for a click on every card.
fn big_css(target: usize) -> (Vec<u8>, usize) {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("page")),
            ("width", F(1000.0)),
            ("height", F(2000.0)),
            ("styleId", U(2)),
        ],
    );
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]);
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]);
    let mut next = 3;
    let mut cards = Vec::new();
    while (next as usize) < target {
        let mut row = sized(1000.0, 50.0);
        row.push(("display", U(1)));
        let section = css_box(&mut b, &mut next, 0, "section", &row, None);
        for _ in 0..10 {
            let card = css_box(&mut b, &mut next, section, "card", &sized(90.0, 40.0), Some(RED));
            css_box(&mut b, &mut next, card, "label", &sized(60.0, 20.0), Some(BLUE));
            cards.push(card);
        }
    }
    obj(&mut b, "StateMachine", &[("name", S("run"))]);
    obj(&mut b, "StateMachineNumber", &[("name", S("picked"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("main"))]);
    obj(&mut b, "EntryState", &[]);
    for (index, card) in cards.iter().enumerate() {
        obj(
            &mut b,
            "StateMachineListenerSingle",
            &[("targetId", U(*card)), ("listenerTypeValue", U(6))],
        );
        obj(
            &mut b,
            "ListenerNumberChange",
            &[("inputId", U(0)), ("value", F(index as f32))],
        );
    }
    (b, cards.len())
}

/// A Rive artboard of about `target` objects: groups of ten filled
/// rectangles, each group clipped by its first shape.
fn big_rive(target: usize) -> (Vec<u8>, usize) {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[("name", S("art")), ("width", F(1000.0)), ("height", F(2000.0))],
    );
    let mut next: u64 = 1;
    let mut groups = 0;
    while (next as usize) < target {
        let group = next;
        obj(&mut b, "Node", &[("parentId", U(0)), ("y", F(groups as f32))]);
        next += 1;
        let first = next;
        for index in 0..10 {
            let shape = next;
            obj(
                &mut b,
                "Shape",
                &[("parentId", U(group)), ("x", F(index as f32 * 30.0))],
            );
            obj(
                &mut b,
                "Rectangle",
                &[("parentId", U(shape)), ("width", F(20.0)), ("height", F(20.0))],
            );
            obj(&mut b, "Fill", &[("parentId", U(shape))]);
            obj(
                &mut b,
                "SolidColor",
                &[("parentId", U(shape + 2)), ("colorValue", Color(GREEN))],
            );
            next += 4;
        }
        obj(
            &mut b,
            "ClippingShape",
            &[("parentId", U(group)), ("sourceId", U(first))],
        );
        next += 1;
        groups += 1;
    }
    (b, groups)
}

fn median(mut samples: Vec<std::time::Duration>) -> f64 {
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1e6
}

fn timed<R>(run: impl FnOnce() -> R) -> (R, std::time::Duration) {
    let mark = std::time::Instant::now();
    let result = run();
    (result, mark.elapsed())
}

fn cost_of(name: &str, bytes: &[u8], extra: usize) {
    const RUNS: usize = 21;
    let (live, load) = timed(|| Live::load(bytes).expect("the page loads"));
    live.frame(0.0);
    live.frame(0.016);
    let objects = probe::object_count(&live.root);
    let order = probe::dependency_order_len(&live.root);
    let drawables = probe::draw_list_labels(&live.root).len();

    // Baselines: an idle frame, a whole new instance, a state machine.
    let idle = median((0..RUNS).map(|_| timed(|| live.instance.advance_default(0.016)).1).collect());
    let draw = median((0..RUNS).map(|_| timed(|| live.draw()).1).collect());
    let instance = median(
        (0..7)
            .map(|_| timed(|| live.file.with_file(File::artboard_default)).1)
            .collect(),
    );
    let machines = live.instance.with_artboard(|artboard| artboard.state_machine_count());
    let machine = (machines > 0).then(|| {
        median(
            (0..RUNS)
                .map(|_| timed(|| live.instance.state_machine_at(0)).1)
                .collect(),
        )
    });

    // The full rebuild, with nothing edited.
    let mut all = Vec::new();
    let mut every = Vec::new();
    let mut after = Vec::new();
    let mut sort = Vec::new();
    for _ in 0..RUNS {
        all.push(rebuild_derived(&live.root, &[]));
        // The update pass the rebuild leaves behind: every component is
        // marked dirty and the draw list is sorted and relinked.
        after.push(timed(|| live.instance.advance_default(0.0)).1);
        sort.push(probe::time_sort_draw_order(&live.root));
        live.instance.advance_default(0.0);
        every.push(rebuild_everything(&live.root));
        live.instance.advance_default(0.0);
    }
    let part = |pick: fn(&RebuildTimings) -> std::time::Duration, runs: &[RebuildTimings]| {
        median(runs.iter().map(pick).collect())
    };

    // With the tree-walk order in force, as after any edit.
    probe::use_tree_order(&live.root);
    let tree: Vec<RebuildTimings> = (0..RUNS)
        .map(|_| {
            let timings = rebuild_derived(&live.root, &[]);
            live.instance.advance_default(0.0);
            timings
        })
        .collect();

    // One real edit per run: a filled box appended under the first box.
    let host = live
        .instance
        .with_artboard(|artboard| {
            artboard
                .objects()
                .iter()
                .flatten()
                .position(|object| object.is_type_of(crate::mechanical_port::source::generated::layout_component_base::LayoutComponentBase::TYPE_KEY) && object != &live.root)
        })
        .map(|position| position as u32);
    let mut edit = Vec::new();
    let mut touched = Vec::new();
    let mut edit_frame = Vec::new();
    for _ in 0..RUNS {
        let (made, took) = timed(|| {
            let made = match host {
                Some(host) => live.create_box(host, (10.0, 10.0), YELLOW),
                None => live.create_shape(0, (5.0, 5.0), YELLOW),
            };
            assert_eq!(attach(&live.root, &handles(&made)), StatusCode::Ok);
            if let Some(host) = host {
                resync_layout_parent(&live.object(host));
            }
            made
        });
        edit.push(took);
        let new = handles(&made);
        touched.push(rebuild_scoped(&live.root, &new));
        edit_frame.push(timed(|| live.instance.advance_default(0.0)).1);
    }
    let check = live.draw();
    assert!(check.contains(&format!("{YELLOW:08x}")), "the scoped rebuild still draws the edit");

    println!("[exp4] {name}: {objects} objects, {order} in the dependency order, {drawables} draw list entries, {extra} {}", if machines > 0 { "click listeners" } else { "clip groups" });
    println!("[exp4] {name}:   load file {:.0} us; new instance of it {instance:.0} us; idle advance {idle:.1} us; draw {draw:.0} us{}",
        load.as_secs_f64() * 1e6,
        machine.map(|value| format!("; new state machine instance {value:.0} us")).unwrap_or_default());
    for (label, runs) in [("rebuild, table order", &all), ("rebuild with build_dependencies on every object", &every), ("rebuild, tree order", &tree), ("rebuild after appending 5 objects, special lists patched", &touched)] {
        println!(
            "[exp4] {name}:   {label}: total {:.0} us = special lists {:.0} + tree walk {:.0} + clips {:.0} + build_dependencies {:.0} + draw list {:.0} + dependency sort {:.0} + draw targets {:.0} + graph {:.0}",
            part(|t| t.total, runs),
            part(|t| t.special_lists, runs),
            part(|t| t.tree_walk, runs),
            part(|t| t.clips, runs),
            part(|t| t.build_dependencies, runs),
            part(|t| t.draw_list, runs),
            part(|t| t.dependency_sort, runs),
            part(|t| t.draw_targets, runs),
            part(|t| t.graph, runs),
        );
    }
    println!(
        "[exp4] {name}:   first advance after a full rebuild {:.0} us (of which sort_draw_order alone {:.0} us); append and attach 5 objects {:.0} us; first advance after the scoped rebuild {:.0} us",
        median(after),
        median(sort),
        median(edit),
        median(edit_frame),
    );
}

#[test]
#[ignore = "the cost run; release build, report only"]
fn exp4_cost_of_one_rebuild_per_batch() {
    println!("[exp4] debug assertions {}", cfg!(debug_assertions));
    for target in [1_000, 5_000, 20_000] {
        let (bytes, listeners) = big_css(target);
        cost_of(&format!("css {target}"), &bytes, listeners);
        let (bytes, groups) = big_rive(target);
        cost_of(&format!("rive {target}"), &bytes, groups);
    }
}
