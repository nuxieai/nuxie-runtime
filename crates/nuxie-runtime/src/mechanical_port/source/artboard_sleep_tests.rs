//! Our layer (UNIV-7604, stage 8): `Command::Sleep` — stack rows as subtrees
//! that sleep and leave the derived lists, and motions whose clocks and follow
//! seeks freeze while sleeping and resume seamlessly on wake.
use super::*;
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::{
    constraints::scrolling::scroll_constraint::ScrollConstraint,
    generated::core_registry::CoreRegistry,
    math::vec2d::Vec2D,
    pointer_button::PointerButton,
    semantic::semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
};
use crate::video::{Video, artboard_videos};

const OPACITY_KEY: u16 = 18;
const COLOR_KEY: u16 = 37;
const X_KEY: u16 = 13;

/// Empty CSS-mode root artboard (200x200) with a file-level VideoAsset ("clip")
/// and a default StateMachine so pressable hits, focus, semantics, layout,
/// videos, and motions can all be tested in one tree.
fn css_stack_scene() -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "VideoAsset",
        &[("name", S("clip")), ("assetId", U(0))],
    );
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("stack_root")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(&mut b, "StateMachine", &[("name", S("sm"))]);
    b
}

/// Build an absolutely positioned full-surface stack row (`base_id`) under the
/// root artboard, with:
/// - `base_id`: LayoutComponent (the row root)
/// - `base_id + 1`: LayoutComponentStyle
/// - `base_id + 2`: LayoutCssStyle (absolute 200x200 at 0,0, pressable)
/// - `base_id + 3`: Fill
/// - `base_id + 4`: SolidColor (`color`)
/// - `base_id + 5`: FocusData (`name`)
/// - `base_id + 6`: SemanticData (`name`)
/// - `base_id + 7`: child LayoutComponent (`child_w` x `child_h`)
/// - `base_id + 8`: child LayoutComponentStyle
/// - `base_id + 9`: child LayoutCssStyle
/// - `base_id + 10`: child Fill
/// - `base_id + 11`: child SolidColor (`child_color`)
fn make_row(
    base_id: CommandId,
    after: Option<ObjectRef>,
    name: &str,
    color: u32,
    child_w: f32,
    child_h: f32,
    child_color: u32,
) -> Vec<Command> {
    let row = ObjectRef::Id(base_id);
    let style = ObjectRef::Id(base_id + 1);
    let css = ObjectRef::Id(base_id + 2);
    let fill = ObjectRef::Id(base_id + 3);
    let solid = ObjectRef::Id(base_id + 4);
    let focus = ObjectRef::Id(base_id + 5);
    let sem = ObjectRef::Id(base_id + 6);
    let child = ObjectRef::Id(base_id + 7);
    let child_style = ObjectRef::Id(base_id + 8);
    let child_css = ObjectRef::Id(base_id + 9);
    let child_fill = ObjectRef::Id(base_id + 10);
    let child_solid = ObjectRef::Id(base_id + 11);
    vec![
        Command::Create {
            id: base_id,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after,
        },
        Command::Set {
            object: row,
            property: key("Component", "name"),
            value: CommandValue::Text(name.to_owned()),
        },
        Command::Create {
            id: base_id + 1,
            kind: kind("LayoutComponentStyle"),
            parent: Some(row),
            after: None,
        },
        Command::Set {
            object: row,
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(style),
        },
        Command::Create {
            id: base_id + 2,
            kind: kind("LayoutCssStyle"),
            parent: Some(row),
            after: Some(style),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "display"),
            value: CommandValue::Unsigned(1), // flex
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "position"),
            value: CommandValue::Unsigned(2), // absolute
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "insetLeftKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "insetLeft"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "insetTopKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "insetTop"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(200.0),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "height"),
            value: CommandValue::Number(200.0),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "pressable"),
            value: CommandValue::Unsigned(1),
        },
        Command::Create {
            id: base_id + 3,
            kind: kind("Fill"),
            parent: Some(row),
            after: Some(css),
        },
        Command::Create {
            id: base_id + 4,
            kind: kind("SolidColor"),
            parent: Some(fill),
            after: None,
        },
        Command::Set {
            object: solid,
            property: COLOR_KEY,
            value: CommandValue::Color(color),
        },
        Command::Create {
            id: base_id + 5,
            kind: kind("FocusData"),
            parent: Some(row),
            after: Some(fill),
        },
        Command::Set {
            object: focus,
            property: key("Component", "name"),
            value: CommandValue::Text(format!("{name}_focus")),
        },
        Command::Create {
            id: base_id + 6,
            kind: kind("SemanticData"),
            parent: Some(row),
            after: Some(focus),
        },
        Command::Set {
            object: sem,
            property: key("Component", "name"),
            value: CommandValue::Text(format!("{name}_sem")),
        },
        Command::Set {
            object: sem,
            property: key("SemanticData", "label"),
            value: CommandValue::Text(format!("{name}_label")),
        },
        Command::Create {
            id: base_id + 7,
            kind: kind("LayoutComponent"),
            parent: Some(row),
            after: Some(sem),
        },
        Command::Set {
            object: child,
            property: key("Component", "name"),
            value: CommandValue::Text(format!("{name}_child")),
        },
        Command::Create {
            id: base_id + 8,
            kind: kind("LayoutComponentStyle"),
            parent: Some(child),
            after: None,
        },
        Command::Set {
            object: child,
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(child_style),
        },
        Command::Create {
            id: base_id + 9,
            kind: kind("LayoutCssStyle"),
            parent: Some(child),
            after: Some(child_style),
        },
        Command::Set {
            object: child_css,
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: child_css,
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(child_w),
        },
        Command::Set {
            object: child_css,
            property: key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: child_css,
            property: key("LayoutCssStyle", "height"),
            value: CommandValue::Number(child_h),
        },
        Command::Create {
            id: base_id + 10,
            kind: kind("Fill"),
            parent: Some(child),
            after: Some(child_css),
        },
        Command::Create {
            id: base_id + 11,
            kind: kind("SolidColor"),
            parent: Some(child_fill),
            after: None,
        },
        Command::Set {
            object: child_solid,
            property: COLOR_KEY,
            value: CommandValue::Color(child_color),
        },
    ]
}

fn make_box(
    base_id: CommandId,
    parent: ObjectRef,
    after: Option<ObjectRef>,
    w: f32,
    h: f32,
    color: u32,
) -> Vec<Command> {
    let bx = ObjectRef::Id(base_id);
    let style = ObjectRef::Id(base_id + 1);
    let css = ObjectRef::Id(base_id + 2);
    let fill = ObjectRef::Id(base_id + 3);
    let solid = ObjectRef::Id(base_id + 4);
    vec![
        Command::Create {
            id: base_id,
            kind: kind("LayoutComponent"),
            parent: Some(parent),
            after,
        },
        Command::Create {
            id: base_id + 1,
            kind: kind("LayoutComponentStyle"),
            parent: Some(bx),
            after: None,
        },
        Command::Set {
            object: bx,
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(style),
        },
        Command::Create {
            id: base_id + 2,
            kind: kind("LayoutCssStyle"),
            parent: Some(bx),
            after: Some(style),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(w),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: css,
            property: key("LayoutCssStyle", "height"),
            value: CommandValue::Number(h),
        },
        Command::Create {
            id: base_id + 3,
            kind: kind("Fill"),
            parent: Some(bx),
            after: Some(css),
        },
        Command::Create {
            id: base_id + 4,
            kind: kind("SolidColor"),
            parent: Some(fill),
            after: None,
        },
        Command::Set {
            object: solid,
            property: COLOR_KEY,
            value: CommandValue::Color(color),
        },
    ]
}

fn linear_opacity_def(base_id: CommandId, from: f32, to: f32) -> Vec<Command> {
    let anim = ObjectRef::Id(base_id);
    let ko = ObjectRef::Id(base_id + 1);
    let kp = ObjectRef::Id(base_id + 2);
    let f0 = ObjectRef::Id(base_id + 3);
    let f1 = ObjectRef::Id(base_id + 4);
    vec![
        Command::Create {
            id: base_id,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: anim,
            property: key("LinearAnimation", "fps"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: anim,
            property: key("LinearAnimation", "duration"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: anim,
            property: key("LinearAnimation", "loopValue"),
            value: CommandValue::Unsigned(0), // one-shot
        },
        Command::Create {
            id: base_id + 1,
            kind: kind("KeyedObject"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ko,
            property: key("KeyedObject", "objectId"),
            value: CommandValue::Unsigned(0),
        },
        Command::Create {
            id: base_id + 2,
            kind: kind("KeyedProperty"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: kp,
            property: key("KeyedProperty", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(OPACITY_KEY)),
        },
        Command::Create {
            id: base_id + 3,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: f0,
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: f0,
            property: key("InterpolatingKeyFrame", "interpolationType"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: f0,
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(from),
        },
        Command::Create {
            id: base_id + 4,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: f1,
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: f1,
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(to),
        },
    ]
}

fn layout_bounds(live: &Live, id: CommandId) -> (f32, f32, f32, f32) {
    live.object(id)
        .with(|o| {
            let l = o.as_layout_component().expect("LayoutComponent");
            (
                l.layout_x(),
                l.layout_y(),
                l.layout_width(),
                l.layout_height(),
            )
        })
        .expect("live box")
}

fn opacity_of(live: &Live, id: CommandId) -> f32 {
    CoreRegistry::get_double_handle(&live.object(id), i32::from(OPACITY_KEY)).unwrap_or(0.0)
}

fn x_of(live: &Live, id: CommandId) -> f32 {
    CoreRegistry::get_double_handle(&live.object(id), i32::from(X_KEY)).unwrap_or(0.0)
}

/// 1. Putting a row subtree to sleep removes it from draw list, dependency
/// order, component graph, pressable/hit list, focus tree, semantic tree, and
/// active video listing; its layout stops running while its boxes keep their
/// last frames; its record stream matches a scene where the row is absent; and
/// pointer hits pass through to the row underneath.
#[test]
fn sleeping_row_leaves_derived_lists_stops_layout_and_passes_hits_through() {
    let bytes = css_stack_scene();
    let live = Live::load(&bytes).expect("stack scene");
    let absent = Live::load(&bytes).expect("absent twin");

    let mut row_a = make_row(
        100,
        None,
        "row_a",
        fixtures::RED,
        40.0,
        40.0,
        fixtures::BLUE,
    );
    // Attach a Video under row_a and row_b.
    row_a.extend([
        Command::Create {
            id: 120,
            kind: Video::TYPE_KEY,
            parent: Some(ObjectRef::Id(100)),
            after: Some(ObjectRef::Id(107)),
        },
        Command::Set {
            object: ObjectRef::Id(120),
            property: key("Video", "assetId"),
            value: CommandValue::Asset("clip".to_owned()),
        },
    ]);
    let mut row_b = make_row(
        200,
        Some(ObjectRef::Id(100)),
        "row_b",
        fixtures::GREEN,
        80.0,
        60.0,
        fixtures::YELLOW,
    );
    row_b.extend([
        Command::Create {
            id: 220,
            kind: Video::TYPE_KEY,
            parent: Some(ObjectRef::Id(200)),
            after: Some(ObjectRef::Id(207)),
        },
        Command::Set {
            object: ObjectRef::Id(220),
            property: key("Video", "assetId"),
            value: CommandValue::Asset("clip".to_owned()),
        },
    ]);

    let mut both = row_a.clone();
    both.extend(row_b);
    live.apply(&both).expect("create both rows");
    absent.apply(&row_a).expect("create row_a only");

    // Bind focus manager, semantic manager, and default state machine on `live`.
    let focus_mgr = live
        .root
        .with_downcast_mut::<Artboard, _>(Artboard::ensure_focus_manager)
        .expect("live artboard");
    Artboard::build_focus_tree_handle(&live.root, Some(focus_mgr.clone()), None);
    let semantics = RuntimeSemanticManagerHandle::new(SemanticManager::new());
    live.instance
        .build_semantic_tree(Some(semantics.clone()), None);
    let sm = super::machine_tests::bind(&live);

    live.frame(0.0);
    absent.frame(0.0);

    // Before sleep: row_b is on top (hits row_b, both videos listed, row_b's
    // focus & semantics present).
    let row_b_handle = live.object(200);
    let row_b_child_bounds_before = layout_bounds(&live, 207);
    assert_eq!(row_b_child_bounds_before, (0.0, 0.0, 80.0, 60.0));
    assert_eq!(artboard_videos(&live.root).len(), 2);

    // Focus row_b's FocusData before sleeping it.
    let row_b_focus_node = live
        .object(205)
        .with_downcast_mut::<crate::mechanical_port::source::focus_data::FocusData, _>(|f| {
            f.focus_node()
        })
        .expect("row_b focus node");
    focus_mgr.with_focus_manager_mut(|m| m.set_focus(row_b_focus_node.clone()));
    assert!(
        focus_mgr.with_focus_manager(|m| m.primary_focus().is_some()),
        "row_b holds focus before sleep"
    );

    // Tap at (100, 100) before sleep -> hits row_b (200).
    let at = Vec2D::new(100.0, 100.0);
    sm.with_instance_mut(|m| {
        m.pointer_down(at, 1, PointerButton::Primary);
        m.pointer_up(at, 1, PointerButton::Primary);
    });
    let presses_before = sm.with_instance_mut(|m| m.take_presses());
    assert!(
        presses_before
            .iter()
            .any(|p| p.object == ObjectRef::Id(200)),
        "row_b claims tap before sleep: {presses_before:?}"
    );

    // Put row_b to sleep!
    let slept = live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(200)],
            asleep: true,
        }])
        .expect("sleep row_b");
    assert!(slept.rebuilt, "sleeping a row rebuilds derived lists");
    let frame_while_asleep = live.frame(0.0);
    let frame_absent = absent.frame(0.0);

    // Draw list, dependency order, and component graph must contain ZERO objects from row_b.
    let row_b_subtree: HashSet<CoreHandle> = [
        200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 220,
    ]
    .into_iter()
    .map(|id| live.object(id))
    .collect();
    live.root.with_downcast::<Artboard, _>(|board| {
        assert!(board.is_box_sleeping(&row_b_handle));
        assert!(
            !board.drawables.iter().any(|d| {
                d.authored_handle()
                    .is_some_and(|h| row_b_subtree.contains(&h))
            }),
            "sleeping row drawables must be absent from draw list"
        );
        assert!(
            !board
                .dependency_order
                .iter()
                .any(|occ| { occ.authored().is_some_and(|h| row_b_subtree.contains(h)) }),
            "sleeping row components must be absent from dependency_order"
        );
    });

    // Record stream matches row-absent twin!
    assert_eq!(
        frame_while_asleep, frame_absent,
        "sleeping row record stream must match row-absent instance"
    );

    // Pointer tap at (100, 100) now passes through to row_a (100)!
    sm.with_instance_mut(|m| {
        m.pointer_down(at, 2, PointerButton::Primary);
        m.pointer_up(at, 2, PointerButton::Primary);
    });
    let presses_asleep = sm.with_instance_mut(|m| m.take_presses());
    assert!(
        presses_asleep
            .iter()
            .any(|p| p.object == ObjectRef::Id(100))
            && !presses_asleep
                .iter()
                .any(|p| p.object == ObjectRef::Id(200)),
        "tap while row_b sleeps must hit row_a, not row_b: {presses_asleep:?}"
    );

    // Focus dropped from sleeping row_b and row_b is excluded from traversal.
    let traversable = focus_mgr.with_focus_manager(|m| m.get_traversable_nodes(None));
    assert_eq!(
        traversable.len(),
        1,
        "only row_a is traversable while row_b sleeps"
    );
    assert!(
        focus_mgr.with_focus_manager(|m| m.primary_focus().is_none()),
        "focus held in sleeping row_b must drop on sleep"
    );

    // Semantic tree excludes row_b's SemanticData.
    let sem_excluded = live
        .object(206)
        .with_downcast::<crate::mechanical_port::source::semantic::semantic_data::SemanticData, _>(
            |s| s.is_excluded_from_semantic_tree(),
        )
        .expect("row_b SemanticData");
    assert!(sem_excluded, "sleeping row's SemanticData must be excluded");

    // Active videos exclude row_b's video while asleep.
    let awake_videos = artboard_videos(&live.root);
    assert_eq!(awake_videos.len(), 1);
    assert_eq!(awake_videos[0], live.object(120));

    // row_b's child keeps its last frame untouched, and editing its width while
    // asleep triggers ZERO layout passes and leaves has_dirty_layout() == false.
    let solves_before = Artboard::layout_pass_count();
    live.apply(&[Command::Set {
        object: ObjectRef::Id(209),
        property: key("LayoutCssStyle", "width"),
        value: CommandValue::Number(140.0),
    }])
    .expect("set width inside sleeping row");
    live.frame(0.0);
    assert_eq!(
        Artboard::layout_pass_count() - solves_before,
        0,
        "editing a style inside a sleeping row must run zero layout passes"
    );
    assert!(
        !live
            .root
            .with_downcast::<Artboard, _>(Artboard::has_dirty_layout)
            .unwrap(),
        "artboard settles without lingering dirty_layout while row sleeps"
    );
    assert_eq!(
        layout_bounds(&live, 207),
        row_b_child_bounds_before,
        "sleeping box keeps its last frame while asleep"
    );

    // Wake row_b: immediately lays out at the new width (140x60), rejoins videos,
    // semantics, focus, and hit list on the very first frame!
    let woke = live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(200)],
            asleep: false,
        }])
        .expect("wake row_b");
    assert!(woke.rebuilt, "waking a row rebuilds derived lists");
    live.frame(0.0);
    assert_eq!(
        layout_bounds(&live, 207),
        (0.0, 0.0, 140.0, 60.0),
        "width edit made while asleep lands on the very first frame after wake"
    );
    assert_eq!(artboard_videos(&live.root).len(), 2);
    assert_eq!(
        focus_mgr.with_focus_manager(|m| m.get_traversable_nodes(None).len()),
        2
    );
    assert!(
        !live
            .object(206)
            .with_downcast::<crate::mechanical_port::source::semantic::semantic_data::SemanticData, _>(
                |s| s.is_excluded_from_semantic_tree()
            )
            .unwrap()
    );
    sm.with_instance_mut(|m| {
        m.pointer_down(at, 3, PointerButton::Primary);
        m.pointer_up(at, 3, PointerButton::Primary);
    });
    let presses_woke = sm.with_instance_mut(|m| m.take_presses());
    assert!(
        presses_woke.iter().any(|p| p.object == ObjectRef::Id(200)),
        "woken row_b reclaims tap: {presses_woke:?}"
    );
}

/// 2. `Set`, `Create`, `Drop`, and `Move` applied inside a sleeping subtree
/// while asleep all land cleanly and match a fresh twin on the very first
/// frame after waking.
#[test]
fn edits_inside_sleeping_row_land_on_first_frame_after_wake() {
    let bytes = css_stack_scene();
    let slept_live = Live::load(&bytes).expect("sleeping instance");
    let fresh_twin = Live::load(&bytes).expect("fresh twin");

    // Initial state on slept_live: row 100 holding two children (150 and 160).
    let mut init = make_row(100, None, "row", fixtures::RED, 30.0, 30.0, fixtures::BLUE);
    init.extend(make_box(
        150,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(107)),
        20.0,
        20.0,
        fixtures::GREEN,
    ));
    init.extend(make_box(
        160,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(150)),
        25.0,
        25.0,
        fixtures::YELLOW,
    ));
    slept_live.apply(&init).expect("create initial row");
    slept_live.frame(0.0);

    // Put row 100 to sleep.
    slept_live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: true,
        }])
        .expect("sleep row");
    slept_live.frame(0.0);

    // Apply Set (color + size on 107), Create (new child 170), Drop (150),
    // and Move (160 before 107) ALL while row 100 is asleep!
    let mut asleep_edits = vec![
        Command::Set {
            object: ObjectRef::Id(109),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(50.0),
        },
        Command::Set {
            object: ObjectRef::Id(111),
            property: COLOR_KEY,
            value: CommandValue::Color(fixtures::GREEN),
        },
        Command::Drop {
            element: ObjectRef::Id(150),
            exit: None,
        },
        Command::Move {
            id: ObjectRef::Id(160),
            parent: ObjectRef::Id(100),
            after: Some(ObjectRef::Id(106)), // before 107
        },
    ];
    asleep_edits.extend(make_box(
        170,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(107)),
        45.0,
        35.0,
        fixtures::BLUE,
    ));
    slept_live
        .apply(&asleep_edits)
        .expect("edits inside sleeping row apply");
    slept_live.frame(0.0);
    // Still asleep: 107 keeps its pre-sleep 30x30 frame.
    assert_eq!(layout_bounds(&slept_live, 107), (0.0, 0.0, 30.0, 30.0));

    // Build fresh_twin directly in the exact final shape (160, then 107 @ 50x30 green, then 170 @ 45x35 blue).
    let mut twin_cmds = make_row(100, None, "row", fixtures::RED, 50.0, 30.0, fixtures::GREEN);
    twin_cmds.extend(make_box(
        160,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(106)),
        25.0,
        25.0,
        fixtures::YELLOW,
    ));
    twin_cmds.extend(make_box(
        170,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(107)),
        45.0,
        35.0,
        fixtures::BLUE,
    ));
    fresh_twin.apply(&twin_cmds).expect("build twin");
    let twin_frame = fresh_twin.frame(0.0);

    // Wake row 100 and check the VERY FIRST frame!
    slept_live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: false,
        }])
        .expect("wake row");
    let woken_frame = slept_live.frame(0.0);

    assert_eq!(
        layout_bounds(&slept_live, 160),
        layout_bounds(&fresh_twin, 160)
    );
    assert_eq!(
        layout_bounds(&slept_live, 107),
        layout_bounds(&fresh_twin, 107)
    );
    assert_eq!(
        layout_bounds(&slept_live, 170),
        layout_bounds(&fresh_twin, 170)
    );
    assert_eq!(
        woken_frame, twin_frame,
        "first frame after waking must match fresh twin built in final shape"
    );
}

/// 3. Motions (one-shot LinearAnimation, StateMachine animator, and PlayFollow)
/// named in `Command::Sleep(asleep=true)` freeze their clocks and follow seeks
/// while asleep, stop owing time, and resume seamlessly on `asleep=false`.
#[test]
fn sleeping_motions_freeze_clocks_and_follows_and_resume_seamlessly() {
    // Build a CSS-mode scroll scene so we can test LinearAnimation, Animator,
    // and PlayFollow all together.
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("motion_sleep")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    // 3: viewport 100x100, 4 style, 5 css
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("view")), ("parentId", U(0)), ("styleId", U(4))],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("display", U(1)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
            ("overflowY", U(2)),
        ],
    ); // 5
    // 6: content 100x300, 7 style, 8 css, 9 ScrollConstraint
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("content")),
            ("parentId", U(3)),
            ("styleId", U(7)),
        ],
    ); // 6
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(6))]); // 7
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(6)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(300.0)),
        ],
    ); // 8
    obj(
        &mut b,
        "ScrollConstraint",
        &[
            ("name", S("scroll")),
            ("parentId", U(6)),
            ("directionValue", U(1)),
        ],
    ); // 9

    let live = Live::load(&b).expect("motion sleep scene");
    let mut setup = Vec::new();
    // Three target boxes: 100 (linear), 110 (animator), 120 (follow).
    setup.extend(make_box(
        100,
        ObjectRef::Loaded(0),
        None,
        20.0,
        20.0,
        fixtures::RED,
    ));
    setup.extend(make_box(
        110,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        20.0,
        20.0,
        fixtures::GREEN,
    ));
    setup.extend(make_box(
        120,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(110)),
        20.0,
        20.0,
        fixtures::BLUE,
    ));
    // LinearAnimation 1000: opacity 0.0 -> 1.0 over 1.0s (60 frames @ 60fps).
    setup.extend(linear_opacity_def(1000, 0.0, 1.0));
    // Animator StateMachine 2000 playing LinearAnimation 1000 on slot 0.
    setup.extend([
        Command::Create {
            id: 2000,
            kind: kind("StateMachine"),
            parent: None,
            after: None,
        },
        Command::Create {
            id: 2001,
            kind: kind("StateMachineLayer"),
            parent: None,
            after: None,
        },
        Command::Create {
            id: 2002,
            kind: kind("EntryState"),
            parent: None,
            after: None,
        },
        Command::Create {
            id: 2003,
            kind: kind("StateTransition"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(2003),
            property: key("StateTransition", "stateToId"),
            value: CommandValue::Unsigned(1),
        },
        Command::Create {
            id: 2004,
            kind: kind("AnimationState"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(2004),
            property: key("AnimationState", "animationId"),
            value: CommandValue::Id(ObjectRef::Id(1000)),
        },
    ]);
    // Follow LinearAnimation 3000: x 0.0 -> 100.0 over scroll y [0, 200] points.
    setup.extend([
        Command::Create {
            id: 3000,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(3000),
            property: key("LinearAnimation", "fps"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(3000),
            property: key("LinearAnimation", "duration"),
            value: CommandValue::Unsigned(60),
        },
        Command::Create {
            id: 3001,
            kind: kind("AnimationFollow"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(3001),
            property: crate::animation_follow::AXIS_PROPERTY_KEY,
            value: CommandValue::Unsigned(0), // y
        },
        Command::Set {
            object: ObjectRef::Id(3001),
            property: crate::animation_follow::RANGE_UNIT_PROPERTY_KEY,
            value: CommandValue::Unsigned(0), // points
        },
        Command::Set {
            object: ObjectRef::Id(3001),
            property: crate::animation_follow::RANGE_START_PROPERTY_KEY,
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(3001),
            property: crate::animation_follow::RANGE_END_PROPERTY_KEY,
            value: CommandValue::Number(200.0),
        },
        Command::Create {
            id: 3002,
            kind: kind("KeyedObject"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(3002),
            property: key("KeyedObject", "objectId"),
            value: CommandValue::Unsigned(0),
        },
        Command::Create {
            id: 3003,
            kind: kind("KeyedProperty"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(3003),
            property: key("KeyedProperty", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(X_KEY)),
        },
        Command::Create {
            id: 3004,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(3004),
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: ObjectRef::Id(3004),
            property: key("InterpolatingKeyFrame", "interpolationType"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(3004),
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(0.0),
        },
        Command::Create {
            id: 3005,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(3005),
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(3005),
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(100.0),
        },
        Command::Play {
            motion: 5001,
            definition: ObjectRef::Id(1000),
            targets: vec![Some(ObjectRef::Id(100))],
        },
        Command::Play {
            motion: 5002,
            definition: ObjectRef::Id(2000),
            targets: vec![Some(ObjectRef::Id(110))],
        },
        Command::PlayFollow {
            motion: 5003,
            definition: ObjectRef::Id(3000),
            targets: vec![Some(ObjectRef::Id(120))],
            source: Some(ObjectRef::Loaded(9)),
        },
    ]);
    live.apply(&setup).expect("setup motions");
    live.frame(0.0);

    // Advance 0.25s: linear & animator reach ~0.25 opacity.
    live.frame(0.25);
    let lin_before = opacity_of(&live, 100);
    let anim_before = opacity_of(&live, 110);
    assert!((lin_before - 0.25).abs() < 0.02, "lin={lin_before}");
    assert!((anim_before - 0.25).abs() < 0.02, "anim={anim_before}");
    assert!(Artboard::has_playing_motions(&live.root));

    // Put all three motions to sleep (no boxes named -> no derived-list rebuild!).
    let sleep_receipt = live
        .apply(&[Command::Sleep {
            ids: vec![
                ObjectRef::Id(5001),
                ObjectRef::Id(5002),
                ObjectRef::Id(5003),
            ],
            asleep: true,
        }])
        .expect("sleep motions");
    assert!(
        !sleep_receipt.rebuilt,
        "sleeping only motions does not rebuild derived lists"
    );
    assert!(
        !Artboard::has_playing_motions(&live.root),
        "artboard owes no time when all playing motions are asleep"
    );

    // Scroll the follow source to y = -100 (offset 100 / 200 -> 50.0) and advance 5 full seconds!
    let scroll_handle = live
        .root
        .with_downcast::<Artboard, _>(|a| a.objects()[9].clone())
        .flatten()
        .expect("scroll constraint");
    scroll_handle.with_downcast_mut::<ScrollConstraint, _>(|s| s.set_offset_y(-100.0));
    live.frame(5.0);

    // Every sleeping motion stayed completely frozen!
    assert_eq!(opacity_of(&live, 100), lin_before, "linear clock froze");
    assert_eq!(opacity_of(&live, 110), anim_before, "animator clock froze");
    assert_eq!(x_of(&live, 120), 0.0, "follow seek froze while asleep");
    assert_eq!(
        Artboard::ended_motion_count(&live.root),
        0,
        "sleeping one-shot did not finish"
    );

    // Wake all three motions!
    live.apply(&[Command::Sleep {
        ids: vec![
            ObjectRef::Id(5001),
            ObjectRef::Id(5002),
            ObjectRef::Id(5003),
        ],
        asleep: false,
    }])
    .expect("wake motions");
    assert!(Artboard::has_playing_motions(&live.root));

    // Advance 0.25s: linear & animator resume seamlessly from 0.25 -> 0.50,
    // and follow seeks immediately to 50.0!
    live.frame(0.25);
    assert!(
        (opacity_of(&live, 100) - 0.50).abs() < 0.02,
        "linear resumed seamlessly: {}",
        opacity_of(&live, 100)
    );
    assert!(
        (opacity_of(&live, 110) - 0.50).abs() < 0.02,
        "animator resumed seamlessly: {}",
        opacity_of(&live, 110)
    );
    assert!(
        (x_of(&live, 120) - 50.0).abs() < 0.02,
        "follow resumed seeking on wake: {}",
        x_of(&live, 120)
    );

    // Finish the one-shot (0.6s remaining), then sleeping the already-ended
    // motion id is a clean no-op (matching `Command::End`).
    live.frame(0.6);
    assert_eq!(Artboard::take_ended_motions(&live.root, 4), vec![5001]);
    let noop = live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(5001)],
            asleep: true,
        }])
        .expect("sleeping already-ended motion is a no-op");
    assert!(!noop.rebuilt);
}

/// 4. Moving a carried element out of a sleeping row into an awake row wakes
/// it while the old row stays asleep; moving it back puts it back to sleep;
/// nested sleeping boxes wake independently; and dropping a sleeping row
/// cleans up with zero leaks.
#[test]
fn move_carried_element_across_sleep_boundary_nested_sleep_and_drop_cleanup() {
    let bytes = css_stack_scene();
    let live = Live::load(&bytes).expect("stack scene");

    let mut setup = make_row(
        100,
        None,
        "row_a",
        fixtures::RED,
        20.0,
        20.0,
        fixtures::BLUE,
    );
    setup.extend(make_row(
        200,
        Some(ObjectRef::Id(100)),
        "row_b",
        fixtures::GREEN,
        30.0,
        30.0,
        fixtures::YELLOW,
    ));
    // Carried box 300 inside row_b (200).
    setup.extend(make_box(
        300,
        ObjectRef::Id(200),
        Some(ObjectRef::Id(207)),
        55.0,
        45.0,
        fixtures::BLUE,
    ));
    live.apply(&setup).expect("setup");
    live.frame(0.0);

    // Sleep row_b (200) and edit carried box 300's width to 75 while asleep.
    live.apply(&[
        Command::Sleep {
            ids: vec![ObjectRef::Id(200)],
            asleep: true,
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: key("LayoutCssStyle", "width"),
            value: CommandValue::Number(75.0),
        },
    ])
    .expect("sleep row_b and edit carried");
    live.frame(0.0);
    assert_eq!(layout_bounds(&live, 300), (30.0, 0.0, 55.0, 45.0));

    // Move carried box 300 out of sleeping row_b into awake row_a!
    live.apply(&[Command::Move {
        id: ObjectRef::Id(300),
        parent: ObjectRef::Id(100),
        after: Some(ObjectRef::Id(107)),
    }])
    .expect("move carried into awake row_a");
    live.frame(0.0);

    // Carried box 300 is now awake, in drawables/dependency_order, and laid out
    // at its edited 75x45 size next to row_a's 20x20 child, while row_b stays asleep!
    let carried = live.object(300);
    let row_b = live.object(200);
    live.root.with_downcast::<Artboard, _>(|board| {
        assert!(board.is_box_sleeping(&row_b));
        assert!(
            board
                .drawables
                .iter()
                .any(|d| d.authored_handle() == Some(carried.clone())),
            "carried box moved into awake row joins draw list"
        );
        assert!(
            !board
                .drawables
                .iter()
                .any(|d| d.authored_handle() == Some(row_b.clone())),
            "old row_b remains asleep and out of draw list"
        );
    });
    assert_eq!(layout_bounds(&live, 300), (20.0, 0.0, 75.0, 45.0));

    // Move carried box 300 back into sleeping row_b -> leaves draw list again.
    live.apply(&[Command::Move {
        id: ObjectRef::Id(300),
        parent: ObjectRef::Id(200),
        after: Some(ObjectRef::Id(207)),
    }])
    .expect("move carried back into sleeping row_b");
    live.frame(0.0);
    live.root.with_downcast::<Artboard, _>(|board| {
        assert!(
            !board
                .drawables
                .iter()
                .any(|d| d.authored_handle() == Some(carried.clone())),
            "box moved into sleeping row leaves draw list"
        );
    });

    // Nested sleep: sleep 300 directly too, wake 200 -> 200 wakes while 300 stays asleep.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Id(300)],
        asleep: true,
    }])
    .expect("sleep nested 300");
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Id(200)],
        asleep: false,
    }])
    .expect("wake outer 200");
    live.frame(0.0);
    live.root.with_downcast::<Artboard, _>(|board| {
        assert!(!board.is_box_sleeping(&row_b));
        assert!(board.is_box_sleeping(&carried));
        assert!(
            board
                .drawables
                .iter()
                .any(|d| d.authored_handle() == Some(row_b.clone()))
        );
        assert!(
            !board
                .drawables
                .iter()
                .any(|d| d.authored_handle() == Some(carried.clone()))
        );
    });

    // Re-sleep row_b and Drop row_b outright -> cleans up both sleeping_roots with zero leaks.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Id(200)],
        asleep: true,
    }])
    .expect("re-sleep row_b");
    live.apply(&[Command::Drop {
        element: ObjectRef::Id(200),
        exit: None,
    }])
    .expect("drop sleeping row_b");
    live.frame(0.0);
    assert!(!row_b.is_alive() && !carried.is_alive());
    live.root.with_downcast::<Artboard, _>(|board| {
        assert!(
            !board.has_sleeping(),
            "dropping sleeping row clears sleeping_roots"
        );
    });
}

/// 5. Invalid, root, non-box, dropped, and leaving IDs in `Command::Sleep` are
/// refused atomically with zero partial state mutation; idempotent sleep/wake
/// does not rebuild or bump tree revision.
#[test]
fn sleep_refusals_are_atomic_and_repeated_sleep_is_idempotent() {
    let bytes = css_stack_scene();
    let live = Live::load(&bytes).expect("stack scene");

    let mut setup = make_row(
        100,
        None,
        "row_a",
        fixtures::RED,
        40.0,
        40.0,
        fixtures::BLUE,
    );
    setup.extend(make_row(
        200,
        Some(ObjectRef::Id(100)),
        "row_b",
        fixtures::GREEN,
        40.0,
        40.0,
        fixtures::YELLOW,
    ));
    setup.extend(linear_opacity_def(1000, 1.0, 0.0));
    setup.push(Command::Play {
        motion: 5001,
        definition: ObjectRef::Id(1000),
        targets: vec![Some(ObjectRef::Id(100))],
    });
    live.apply(&setup).expect("setup");
    live.frame(0.0);

    // Refusal cases:
    assert_eq!(
        live.apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(9999)],
            asleep: true,
        }]),
        Err(BatchError {
            command: 0,
            problem: BatchProblem::NoSuchObject(ObjectRef::Id(9999)),
        })
    );
    assert_eq!(
        live.apply(&[Command::Sleep {
            ids: vec![ObjectRef::Loaded(0)],
            asleep: true,
        }]),
        Err(BatchError {
            command: 0,
            problem: BatchProblem::SleepRoot,
        })
    );
    assert_eq!(
        live.apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(104)], // SolidColor, not a layout box
            asleep: true,
        }]),
        Err(BatchError {
            command: 0,
            problem: BatchProblem::SleepNotLayoutBox(ObjectRef::Id(104)),
        })
    );
    assert_eq!(
        live.apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(1000)], // motion definition part
            asleep: true,
        }]),
        Err(BatchError {
            command: 0,
            problem: BatchProblem::SleepNotLayoutBox(ObjectRef::Id(1000)),
        })
    );
    assert_eq!(
        live.apply(&[
            Command::Drop {
                element: ObjectRef::Id(200),
                exit: None,
            },
            Command::Sleep {
                ids: vec![ObjectRef::Id(200)],
                asleep: true,
            },
        ]),
        Err(BatchError {
            command: 1,
            problem: BatchProblem::BeingDropped(ObjectRef::Id(200)),
        })
    );

    // Atomicity: first command would sleep valid row 100 and motion 5001,
    // second command fails on SleepRoot -> NOTHING mutates!
    let rev_before = live
        .root
        .with_downcast::<Artboard, _>(Artboard::tree_revision)
        .unwrap();
    assert_eq!(
        live.apply(&[
            Command::Sleep {
                ids: vec![ObjectRef::Id(100), ObjectRef::Id(5001)],
                asleep: true,
            },
            Command::Sleep {
                ids: vec![ObjectRef::Loaded(0)],
                asleep: true,
            },
        ]),
        Err(BatchError {
            command: 1,
            problem: BatchProblem::SleepRoot,
        })
    );
    let row_a = live.object(100);
    live.root.with_downcast::<Artboard, _>(|board| {
        assert_eq!(board.tree_revision(), rev_before);
        assert!(!board.is_box_sleeping(&row_a));
        assert!(!board.is_motion_sleeping(5001));
    });

    // Leaving box is refused with Leaving.
    live.apply(&[Command::Drop {
        element: ObjectRef::Id(200),
        exit: Some((ObjectRef::Id(1000), vec![Some(ObjectRef::Id(200))])),
    }])
    .expect("start exit on row_b");
    assert_eq!(
        live.apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(200)],
            asleep: true,
        }]),
        Err(BatchError {
            command: 0,
            problem: BatchProblem::Leaving(ObjectRef::Id(200)),
        })
    );

    // Idempotence: waking an already-awake box or sleeping an already-sleeping
    // box does not rebuild or bump tree revision.
    let wake_noop = live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: false,
        }])
        .expect("wake already-awake row");
    assert!(!wake_noop.rebuilt);
    let slept = live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: true,
        }])
        .expect("sleep row_a");
    assert!(slept.rebuilt);
    let sleep_noop = live
        .apply(&[Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: true,
        }])
        .expect("sleep already-sleeping row");
    assert!(!sleep_noop.rebuilt);
    assert_eq!(sleep_noop.revision, slept.revision);
}

/// 6. Same-batch combinations with a bound state machine:
///    - creating a new box, sleeping it, and moving an awake child into it in
///      one batch cancels any active gesture without panicking before creates
///      run;
///    - sleeping a box and dropping it (with or without an exit) later in the
///      same batch keeps `sleeping_roots` consistent with live non-leaving boxes.
#[test]
fn same_batch_create_sleep_move_and_sleep_then_drop_with_bound_machine() {
    let live = Live::load(&css_stack_scene()).expect("scene loads");
    let sm = super::machine_tests::bind(&live);

    let mut setup = make_row(
        100,
        None,
        "awake_row",
        fixtures::RED,
        60.0,
        60.0,
        fixtures::GREEN,
    );
    setup.extend(linear_opacity_def(1000, 1.0, 0.0));
    live.apply(&setup).expect("setup");
    live.frame(0.0);

    // Start a pointer-down on awake_row's child before moving it into a newly
    // created sleeping row in one batch.
    let at = Vec2D::new(30.0, 30.0);
    sm.with_instance_mut(|m| m.pointer_down(at, 1, PointerButton::Primary));

    let mut batch = make_row(
        2000,
        Some(ObjectRef::Id(100)),
        "born_asleep",
        fixtures::BLUE,
        40.0,
        40.0,
        fixtures::YELLOW,
    );
    batch.push(Command::Sleep {
        ids: vec![ObjectRef::Id(2000)],
        asleep: true,
    });
    batch.push(Command::Move {
        id: ObjectRef::Id(107),
        parent: ObjectRef::Id(2000),
        after: Some(ObjectRef::Id(2007)),
    });
    live.apply(&batch)
        .expect("create + sleep + move into newly-created sleeping row");
    live.frame(0.0);

    let row_2000 = live.object(2000);
    let moved_107 = live.object(107);
    live.root.with_downcast::<Artboard, _>(|board| {
        assert!(board.is_box_sleeping(&row_2000));
        assert!(LayoutComponent::is_within_sleeping_in_artboard(&moved_107));
    });

    // Sleep + Drop on the same box in one batch is refused atomically with BeingDropped.
    assert_eq!(
        live.apply(&[
            Command::Sleep {
                ids: vec![ObjectRef::Id(100)],
                asleep: true,
            },
            Command::Drop {
                element: ObjectRef::Id(100),
                exit: None,
            },
        ]),
        Err(BatchError {
            command: 0,
            problem: BatchProblem::BeingDropped(ObjectRef::Id(100)),
        })
    );

    // Dropping an already-sleeping box with an exit clears its sleeping state
    // so the exit can play and drop cleanly instead of wedging.
    live.apply(&[Command::Drop {
        element: ObjectRef::Id(2000),
        exit: Some((ObjectRef::Id(1000), vec![Some(ObjectRef::Id(2000))])),
    }])
    .expect("drop sleeping row with exit");
    live.root.with_downcast::<Artboard, _>(|board| {
        assert!(!board.is_box_sleeping(&row_2000));
        assert!(LayoutComponent::is_leaving_box(&row_2000));
    });
    // Advance past the 1s exit so the box finishes leaving and drops cleanly.
    live.frame(0.5);
    live.frame(1.0);
    assert!(!row_2000.is_alive(), "exit finished and dropped row_2000");
}

/// 7. P2 #5: When a follow animation's source sits inside a sleeping row while
/// the follow motion itself stays awake, `sample_follow_source` returns
/// `FollowSample::Frozen` and `seek_and_apply_follow` holds the target's
/// current property value instead of resetting to frame 0; waking the source
/// row resumes live tracking.
#[test]
fn sleeping_follow_source_freezes_target_instead_of_resetting_to_zero() {
    let live = Live::load(&css_stack_scene()).expect("scene loads");

    // Source row (100) holds a ScrollConstraint (150) scrolling vertically
    // across 100px of overflow; target row (200) is a separate awake box whose
    // opacity follows the scroll progress from 1.0 down to 0.0.
    let mut setup = make_row(
        100,
        None,
        "scroll_row",
        fixtures::RED,
        200.0,
        300.0,
        fixtures::GREEN,
    );
    setup.extend([
        Command::Create {
            id: 150,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(100)),
            after: Some(ObjectRef::Id(107)),
        },
        Command::Set {
            object: ObjectRef::Id(150),
            property: key("ScrollConstraint", "directionValue"),
            value: CommandValue::Unsigned(1), // vertical
        },
    ]);
    setup.extend(make_row(
        200,
        Some(ObjectRef::Id(100)),
        "awake_target",
        fixtures::BLUE,
        40.0,
        40.0,
        fixtures::YELLOW,
    ));
    setup.extend([
        Command::Create {
            id: 1000,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1000),
            property: key("LinearAnimation", "fps"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(1000),
            property: key("LinearAnimation", "duration"),
            value: CommandValue::Unsigned(60),
        },
        Command::Create {
            id: 1001,
            kind: kind("AnimationFollow"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1001),
            property: crate::animation_follow::AXIS_PROPERTY_KEY,
            value: CommandValue::Unsigned(0), // Y
        },
        Command::Set {
            object: ObjectRef::Id(1001),
            property: crate::animation_follow::RANGE_UNIT_PROPERTY_KEY,
            value: CommandValue::Unsigned(0), // Points
        },
        Command::Set {
            object: ObjectRef::Id(1001),
            property: crate::animation_follow::RANGE_START_PROPERTY_KEY,
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(1001),
            property: crate::animation_follow::RANGE_END_PROPERTY_KEY,
            value: CommandValue::Number(100.0),
        },
        Command::Create {
            id: 1002,
            kind: kind("KeyedObject"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1002),
            property: key("KeyedObject", "objectId"),
            value: CommandValue::Unsigned(0),
        },
        Command::Create {
            id: 1003,
            kind: kind("KeyedProperty"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1003),
            property: key("KeyedProperty", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(OPACITY_KEY)),
        },
        Command::Create {
            id: 1004,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1004),
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: ObjectRef::Id(1004),
            property: key("InterpolatingKeyFrame", "interpolationType"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(1004),
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(1.0),
        },
        Command::Create {
            id: 1005,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1005),
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(1005),
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(0.0),
        },
        Command::PlayFollow {
            motion: 5000,
            definition: ObjectRef::Id(1000),
            source: Some(ObjectRef::Id(150)),
            targets: vec![Some(ObjectRef::Id(200))],
        },
    ]);
    live.apply(&setup).expect("setup follow scene");
    live.frame(0.0);

    // Scroll source halfway (50px -> opacity 0.5).
    live.object(150)
        .with_downcast_mut::<ScrollConstraint, _>(|s| s.set_offset_y(-50.0));
    live.frame(0.016);
    let mid_opacity = opacity_of(&live, 200);
    assert!(
        (mid_opacity - 0.5).abs() < 0.05,
        "follow midpoint should set opacity ~0.5, got {mid_opacity}"
    );

    // Sleep ONLY the source row (100) while keeping follow motion 5000 and
    // target row (200) awake. Target must stay frozen at ~0.5, NOT reset to 1.0.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Id(100)],
        asleep: true,
    }])
    .expect("sleep source row");
    for _ in 0..3 {
        live.frame(0.016);
    }
    let frozen_opacity = opacity_of(&live, 200);
    assert!(
        (frozen_opacity - mid_opacity).abs() < 0.01,
        "sleeping follow source must freeze target at {mid_opacity}, not reset to frame 0 (got {frozen_opacity})"
    );

    // Wake source row and scroll to 80px -> target resumes tracking to ~0.2.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Id(100)],
        asleep: false,
    }])
    .expect("wake source row");
    live.frame(0.016);
    live.object(150)
        .with_downcast_mut::<ScrollConstraint, _>(|s| s.set_offset_y(-80.0));
    live.frame(0.016);
    let resumed_opacity = opacity_of(&live, 200);
    assert!(
        (resumed_opacity - 0.2).abs() < 0.05,
        "waking source row must resume follow tracking to ~0.2, got {resumed_opacity}"
    );
}

/// 8. P2 #6: Gesture cancellation reads the final post-Move / post-Sleep tree:
///    - `Sleep(A, true) + Move(B, awake_C)` preserves `B`'s active press;
///    - `Move(D, sleeping_A)` cancels `D`'s active press.
#[test]
fn same_batch_sleep_and_move_out_preserves_gesture_while_move_in_cancels() {
    let live = Live::load(&css_stack_scene()).expect("scene loads");
    let sm = super::machine_tests::bind(&live);

    // Row C (100) is awake underneath with pressable child D (107) at (0,0,80x80).
    // Row A (200) sits on top with pressable child B (207) at (0,0,80x80).
    let mut setup = make_row(
        100,
        None,
        "row_c",
        fixtures::BLUE,
        80.0,
        80.0,
        fixtures::YELLOW,
    );
    setup.push(Command::Set {
        object: ObjectRef::Id(109),
        property: key("LayoutCssStyle", "pressable"),
        value: CommandValue::Unsigned(1),
    });
    setup.extend(make_row(
        200,
        Some(ObjectRef::Id(100)),
        "row_a",
        fixtures::RED,
        80.0,
        80.0,
        fixtures::GREEN,
    ));
    setup.push(Command::Set {
        object: ObjectRef::Id(209),
        property: key("LayoutCssStyle", "pressable"),
        value: CommandValue::Unsigned(1),
    });
    live.apply(&setup).expect("setup rows");
    live.frame(0.0);

    // Press down on child B (207) inside row A (at (20, 20)).
    let pos_b = Vec2D::new(20.0, 20.0);
    sm.with_instance_mut(|m| m.pointer_down(pos_b, 1, PointerButton::Primary));
    live.frame(0.0);
    let _ = sm.with_instance_mut(|m| m.take_presses());

    // In ONE batch: sleep row A AND move child B into awake row C (after D).
    live.apply(&[
        Command::Sleep {
            ids: vec![ObjectRef::Id(200)],
            asleep: true,
        },
        Command::Move {
            id: ObjectRef::Id(207),
            parent: ObjectRef::Id(100),
            after: Some(ObjectRef::Id(107)),
        },
    ])
    .expect("sleep row A and move child B out to awake row C");
    live.frame(0.0);

    // Releasing pointer 1 over B's new position in row C completes the
    // preserved press on B (207) with a Tap!
    let (bx, by, bw, bh) = layout_bounds(&live, 207);
    let b_center = Vec2D::new(bx + bw * 0.5, by + bh * 0.5);
    sm.with_instance_mut(|m| m.pointer_up(b_center, 1, PointerButton::Primary));
    let presses_b = sm.with_instance_mut(|m| m.take_presses());
    assert!(
        presses_b.iter().any(|p| p.object == ObjectRef::Id(207)),
        "child B moved out of sleeping row A into awake row C must keep its press: {presses_b:?}"
    );

    // Now press down on child D (107) inside awake row C, then move D into sleeping row A.
    let (dx, dy, dw, dh) = layout_bounds(&live, 107);
    let d_center = Vec2D::new(dx + dw * 0.5, dy + dh * 0.5);
    sm.with_instance_mut(|m| m.pointer_down(d_center, 2, PointerButton::Primary));
    live.frame(0.0);
    let _ = sm.with_instance_mut(|m| m.take_presses());
    live.apply(&[Command::Move {
        id: ObjectRef::Id(107),
        parent: ObjectRef::Id(200),
        after: Some(ObjectRef::Id(206)),
    }])
    .expect("move child D into sleeping row A");
    live.frame(0.0);

    // Pointer up while D sleeps -> cancelled, no tap for D!
    sm.with_instance_mut(|m| m.pointer_up(d_center, 2, PointerButton::Primary));
    let presses_d_asleep = sm.with_instance_mut(|m| m.take_presses());
    assert!(
        !presses_d_asleep
            .iter()
            .any(|p| p.object == ObjectRef::Id(107)),
        "child D moved into sleeping row A must have its press cancelled: {presses_d_asleep:?}"
    );
}

/// 9. P2 #7: A held press inside a mounted `NestedArtboard` under an outer row
/// is cancelled when the outer row sleeps, so pointer-up while asleep followed
/// by wake does not leave a stuck pressed state or fire a stale tap.
#[test]
fn nested_artboard_held_gesture_is_cancelled_when_outer_row_sleeps() {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    // Artboard 0 (outer, 200x200)
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("outer")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    // Row A (slot 3): LayoutComponent holding NestedArtboard (slot 6)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("row_a")),
            ("parentId", U(0)),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(4)),
        ],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
    ); // 5
    obj(
        &mut b,
        "NestedArtboard",
        &[
            ("name", S("nested_host")),
            ("parentId", U(3)),
            ("artboardId", U(1)),
        ],
    ); // 6
    obj(
        &mut b,
        "NestedStateMachine",
        &[("parentId", U(6)), ("animationId", U(0))],
    ); // 7
    obj(&mut b, "StateMachine", &[("name", S("outer_sm"))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }

    // Artboard 1 (inner, 100x100) with a pressable CSS LayoutComponent and StateMachine.
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("inner")),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("inner_btn")),
            ("parentId", U(0)),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(4)),
        ],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
            ("pressable", U(1)),
        ],
    ); // 5
    obj(&mut b, "Fill", &[("parentId", U(3))]); // 6
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(6)), ("colorValue", Color(fixtures::RED))],
    ); // 7
    obj(&mut b, "StateMachine", &[("name", S("inner_sm"))]);
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }

    let live = Live::load(&b).expect("nested scene loads");
    let outer_sm = super::machine_tests::bind(&live);
    super::machine_tests::run_frames(&live, &outer_sm);

    // Locate the mounted inner artboard and its bound StateMachineInstance.
    let inner_board = live
        .loaded(6)
        .with(|o| o.as_artboard_host().and_then(|h| h.artboard_instance(0)))
        .flatten()
        .expect("mounted inner artboard");
    let inner_machines = inner_board
        .core_handle()
        .artboard_dirty_handle()
        .expect("inner dirty handle")
        .live_bound_machines();
    assert_eq!(inner_machines.len(), 1, "one nested state machine bound");
    let inner_sm = inner_machines[0].clone();

    // Pointer-down inside the nested artboard's pressable box.
    let hit = Vec2D::new(50.0, 50.0);
    let down_hit = outer_sm.with_instance_mut(|m| m.pointer_down(hit, 1, PointerButton::Primary));
    assert_ne!(
        down_hit,
        crate::mechanical_port::source::hit_result::HitResult::None,
        "pointer down must hit the nested pressable box"
    );
    super::machine_tests::run_frames(&live, &outer_sm);

    // Sleep outer row_a (Loaded(3)): nested state machine must cancel held pointers.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Loaded(3)],
        asleep: true,
    }])
    .expect("sleep outer row_a");
    super::machine_tests::run_frames(&live, &outer_sm);

    // Release pointer 1 while outer row_a is sleeping (nested board never sees it).
    outer_sm.with_instance_mut(|m| m.pointer_up(hit, 1, PointerButton::Primary));
    super::machine_tests::run_frames(&live, &outer_sm);

    // Wake outer row_a.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Loaded(3)],
        asleep: false,
    }])
    .expect("wake outer row_a");
    super::machine_tests::run_frames(&live, &outer_sm);

    // A stale pointer-up for pointer 1 after wake must NOT fire a Tap because
    // pointer 1 was cancelled when outer row_a slept.
    outer_sm.with_instance_mut(|m| m.pointer_up(hit, 1, PointerButton::Primary));
    let stale_presses = inner_sm.borrow_mut().take_presses();
    assert!(
        stale_presses.is_empty(),
        "woken nested machine must not keep stale held pointer state: {stale_presses:?}"
    );

    // A fresh pointer-down + pointer-up after wake must fire a Tap cleanly.
    outer_sm.with_instance_mut(|m| {
        m.pointer_down(hit, 2, PointerButton::Primary);
        m.pointer_up(hit, 2, PointerButton::Primary);
    });
    let fresh_presses = inner_sm.borrow_mut().take_presses();
    assert_eq!(
        fresh_presses.len(),
        1,
        "fresh tap on woken nested artboard must succeed cleanly: {fresh_presses:?}"
    );

    // P2 #4 (UNIV-8279): If the nested machine is borrowed while outer row_a
    // sleeps, cancellation is deferred (not silently dropped) and executes on
    // wake once the borrow releases.
    let inner_dirty = inner_board
        .core_handle()
        .artboard_dirty_handle()
        .expect("inner dirty handle");
    outer_sm.with_instance_mut(|m| m.pointer_down(hit, 3, PointerButton::Primary));
    {
        let _active_borrow = inner_sm.borrow();
        live.apply(&[Command::Sleep {
            ids: vec![ObjectRef::Loaded(3)],
            asleep: true,
        }])
        .expect("sleep while nested machine is borrowed");
        assert!(
            inner_dirty.has_deferred_gesture_cancel(),
            "borrowed nested machine must queue deferred gesture cancel"
        );
    }
    // Wake row_a after borrow releases: deferred cancel flushes immediately.
    live.apply(&[Command::Sleep {
        ids: vec![ObjectRef::Loaded(3)],
        asleep: false,
    }])
    .expect("wake row_a flushes deferred nested cancel");
    assert!(
        !inner_dirty.has_deferred_gesture_cancel(),
        "deferred cancel must flush when row_a wakes"
    );
    outer_sm.with_instance_mut(|m| m.pointer_up(hit, 3, PointerButton::Primary));
    let stale_after_wake = inner_sm.borrow_mut().take_presses();
    assert!(
        stale_after_wake.is_empty(),
        "deferred cancel on wake must prevent stale tap: {stale_after_wake:?}"
    );

    // Also verify deferred cancel drains directly on the next nested machine
    // entry even before waking row_a.
    outer_sm.with_instance_mut(|m| m.pointer_down(hit, 4, PointerButton::Primary));
    {
        let _active_borrow = inner_sm.borrow();
        live.apply(&[Command::Sleep {
            ids: vec![ObjectRef::Loaded(3)],
            asleep: true,
        }])
        .expect("sleep second time while nested machine is borrowed");
        assert!(inner_dirty.has_deferred_gesture_cancel());
    }
    inner_sm
        .borrow_mut()
        .pointer_up(hit, 4, PointerButton::Primary);
    assert!(
        !inner_dirty.has_deferred_gesture_cancel(),
        "direct pointer_up entry must drain deferred cancel first"
    );
    let stale_direct = inner_sm.borrow_mut().take_presses();
    assert!(
        stale_direct.is_empty(),
        "deferred cancel on direct entry must prevent stale tap: {stale_direct:?}"
    );
}

/// 10. P1 #1/#2/#3: Bulk sleeping and waking many sibling rows under one parent
/// layout container together with many clock and follow motions succeeds
/// cleanly in one batch without quadratic blowup.
#[test]
fn bulk_sleep_and_wake_of_many_sibling_rows_and_motions_succeeds_linearly() {
    let live = Live::load(&css_stack_scene()).expect("scene loads");

    const ROW_COUNT: u64 = 80;
    const FOLLOW_COUNT: u64 = 40;
    let mut setup = Vec::new();
    // Create one scroll source row (id 50) for follow motions.
    setup.extend(make_row(
        50,
        None,
        "bulk_scroll",
        fixtures::RED,
        200.0,
        300.0,
        fixtures::GREEN,
    ));
    setup.extend([
        Command::Create {
            id: 70,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(50)),
            after: Some(ObjectRef::Id(57)),
        },
        Command::Set {
            object: ObjectRef::Id(70),
            property: key("ScrollConstraint", "directionValue"),
            value: CommandValue::Unsigned(1),
        },
    ]);

    let mut row_ids = Vec::with_capacity(ROW_COUNT as usize);
    let mut prev = ObjectRef::Id(50);
    for i in 0..ROW_COUNT {
        let base = 100 + i * 20;
        setup.extend(make_row(
            base,
            Some(prev),
            &format!("row_{i}"),
            fixtures::BLUE,
            20.0,
            20.0,
            fixtures::YELLOW,
        ));
        row_ids.push(ObjectRef::Id(base));
        prev = ObjectRef::Id(base);
    }

    let def_base = 100 + ROW_COUNT * 20 + 100;
    setup.extend(linear_opacity_def(def_base, 1.0, 0.0));
    let follow_def = def_base + 100;
    setup.extend([
        Command::Create {
            id: follow_def,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(follow_def),
            property: key("LinearAnimation", "fps"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(follow_def),
            property: key("LinearAnimation", "duration"),
            value: CommandValue::Unsigned(60),
        },
        Command::Create {
            id: follow_def + 1,
            kind: kind("AnimationFollow"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 1),
            property: crate::animation_follow::AXIS_PROPERTY_KEY,
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 1),
            property: crate::animation_follow::RANGE_UNIT_PROPERTY_KEY,
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 1),
            property: crate::animation_follow::RANGE_START_PROPERTY_KEY,
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 1),
            property: crate::animation_follow::RANGE_END_PROPERTY_KEY,
            value: CommandValue::Number(100.0),
        },
        Command::Create {
            id: follow_def + 2,
            kind: kind("KeyedObject"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 2),
            property: key("KeyedObject", "objectId"),
            value: CommandValue::Unsigned(0),
        },
        Command::Create {
            id: follow_def + 3,
            kind: kind("KeyedProperty"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 3),
            property: key("KeyedProperty", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(OPACITY_KEY)),
        },
        Command::Create {
            id: follow_def + 4,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 4),
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 4),
            property: key("InterpolatingKeyFrame", "interpolationType"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 4),
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(1.0),
        },
        Command::Create {
            id: follow_def + 5,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 5),
            property: key("KeyFrame", "frame"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(follow_def + 5),
            property: key("KeyFrameDouble", "value"),
            value: CommandValue::Number(0.0),
        },
    ]);

    let motion_base = follow_def + 100;
    let mut motion_ids = Vec::with_capacity((ROW_COUNT + FOLLOW_COUNT) as usize);
    for i in 0..ROW_COUNT {
        let mid = motion_base + i;
        setup.push(Command::Play {
            motion: mid,
            definition: ObjectRef::Id(def_base),
            targets: vec![Some(row_ids[i as usize])],
        });
        motion_ids.push(ObjectRef::Id(mid));
    }
    for i in 0..FOLLOW_COUNT {
        let mid = motion_base + ROW_COUNT + i;
        setup.push(Command::PlayFollow {
            motion: mid,
            definition: ObjectRef::Id(follow_def),
            source: Some(ObjectRef::Id(70)),
            targets: vec![Some(row_ids[i as usize])],
        });
        motion_ids.push(ObjectRef::Id(mid));
    }

    live.apply(&setup).expect("bulk setup");
    live.frame(0.1);

    let mut all_ids = row_ids.clone();
    all_ids.extend(motion_ids.iter().copied());

    live.apply(&[Command::Sleep {
        ids: all_ids.clone(),
        asleep: true,
    }])
    .expect("bulk sleep");
    live.frame(0.25);

    live.root.with_downcast::<Artboard, _>(|board| {
        for i in 0..ROW_COUNT {
            assert!(board.is_box_sleeping(&live.object(100 + i * 20)));
        }
        for i in 0..(ROW_COUNT + FOLLOW_COUNT) {
            assert!(board.is_motion_sleeping(motion_base + i));
        }
    });

    live.apply(&[Command::Sleep {
        ids: all_ids,
        asleep: false,
    }])
    .expect("bulk wake");
    live.frame(0.1);

    live.root.with_downcast::<Artboard, _>(|board| {
        for i in 0..ROW_COUNT {
            assert!(!board.is_box_sleeping(&live.object(100 + i * 20)));
        }
        for i in 0..(ROW_COUNT + FOLLOW_COUNT) {
            assert!(!board.is_motion_sleeping(motion_base + i));
        }
    });
}
