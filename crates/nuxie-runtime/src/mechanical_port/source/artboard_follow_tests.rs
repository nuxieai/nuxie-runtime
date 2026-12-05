//! Our layer (UNIV-7604): scroll-driven follow motions via the command route
//! (`Part::Follow`, `Command::PlayFollow`, `Command::BindSource`, `Command::End`),
//! scene-file against command-route oracle, lifecycle with drops/exits/collapse,
//! and every refusal by name.
use super::driver_tests::Page;
use super::*;
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::{
    constraints::scrolling::scroll_constraint::ScrollConstraint,
    generated::core_registry::CoreRegistry,
};
use crate::page_player::CommandRefusal;
use crate::page_player::command_buffer::{batch_problem_code, encode_commands, refusal};

const OPACITY_KEY: u16 = 18;
const X_KEY: u16 = 13;
const DISPLAY_KEY: u16 = 61000;
const VISIBILITY_KEY: u16 = 61109;

// Fixed indices in `build_scroll_scene`.
const VIEW_ID: u32 = 3;
const VIEW_CSS_ID: u32 = 5;
const CONTENT_ID: u32 = 6;
const SCROLL_ID: u32 = 9;
const TARGET_A_ID: u32 = 10;
const TARGET_B_ID: u32 = 17;

struct ScrollSceneSpec {
    scroll_direction: u32,
    content_w: f32,
    content_h: f32,
    loop_value: u32,
    work_area: Option<(u32, u32)>,
}

impl Default for ScrollSceneSpec {
    fn default() -> Self {
        Self {
            scroll_direction: 1, // vertical
            content_w: 100.0,
            content_h: 300.0, // travel_y = 200
            loop_value: 0,
            work_area: None,
        }
    }
}

struct SceneFollowRecord {
    animation_id: u32,
    source_id: u32,
    axis: u32,
    range_unit: u32,
    range_start: f32,
    range_end: f32,
}

/// Build a CSS-mode scroll scene with two visible painted follower boxes:
/// - 0 Artboard (200x200), 1 LayoutCssStyle, 2 LayoutComponentStyle
/// - 3 "view" (100x100), 4 style, 5 css
/// - 6 "content" (content_w x content_h), 7 style, 8 css
/// - 9 ScrollConstraint on content (6)
/// - 10 "target_a" (40x40), 11 style, 12 css, 13 Shape, 14 Rectangle, 15 Fill, 16 SolidColor (red)
/// - 17 "target_b" (40x40), 18 style, 19 css, 20 Shape, 21 Rectangle, 22 Fill, 23 SolidColor (green)
/// When `scene_follows` is non-empty, appends `AnimationFollow` records and the
/// matching animations to the file; when empty, appends no animations or follow
/// records so the command route can add them on the exact same tree.
fn build_scroll_scene(
    spec: &ScrollSceneSpec,
    scene_follows: &[SceneFollowRecord],
    with_second_animation: bool,
) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("follow_oracle")),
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

    // Viewport 3..=5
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
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
            ("overflowX", U(2)),
            ("overflowY", U(2)),
        ],
    ); // 5

    // Content 6..=8 + ScrollConstraint 9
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
            ("width", F(spec.content_w)),
            ("heightKind", U(1)),
            ("height", F(spec.content_h)),
        ],
    ); // 8
    obj(
        &mut b,
        "ScrollConstraint",
        &[
            ("parentId", U(6)),
            ("directionValue", U(u64::from(spec.scroll_direction))),
        ],
    ); // 9

    // Painted follower box A: 10..=16
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("target_a")),
            ("parentId", U(0)),
            ("styleId", U(11)),
        ],
    ); // 10
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(10))]); // 11
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(10)),
            ("display", U(1)),
            ("widthKind", U(1)),
            ("width", F(40.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 12
    obj(&mut b, "Shape", &[("parentId", U(10))]); // 13
    obj(
        &mut b,
        "Rectangle",
        &[("parentId", U(13)), ("width", F(40.0)), ("height", F(40.0))],
    ); // 14
    obj(&mut b, "Fill", &[("parentId", U(13))]); // 15
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(15)), ("colorValue", Color(fixtures::RED))],
    ); // 16

    // Painted follower box B: 17..=23
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("target_b")),
            ("parentId", U(0)),
            ("styleId", U(18)),
        ],
    ); // 17
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(17))]); // 18
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(17)),
            ("display", U(1)),
            ("widthKind", U(1)),
            ("width", F(40.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 19
    obj(&mut b, "Shape", &[("parentId", U(17))]); // 20
    obj(
        &mut b,
        "Rectangle",
        &[("parentId", U(20)), ("width", F(40.0)), ("height", F(40.0))],
    ); // 21
    obj(&mut b, "Fill", &[("parentId", U(20))]); // 22
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(22)), ("colorValue", Color(fixtures::GREEN))],
    ); // 23

    for follow in scene_follows {
        obj(
            &mut b,
            "AnimationFollow",
            &[
                ("parentId", U(0)),
                ("animationId", U(u64::from(follow.animation_id))),
                ("sourceId", U(u64::from(follow.source_id))),
                ("axis", U(u64::from(follow.axis))),
                ("rangeUnit", U(u64::from(follow.range_unit))),
                ("rangeStart", F(follow.range_start)),
                ("rangeEnd", F(follow.range_end)),
            ],
        );
    }

    if !scene_follows.is_empty() {
        // Animation 0: keys target_a opacity 0.2 -> 1.0 and target_b x 0 -> 100
        let mut anim_props: Vec<(&str, V<'_>)> = vec![
            ("name", S("anim0")),
            ("fps", U(60)),
            ("duration", U(60)),
            ("loopValue", U(u64::from(spec.loop_value))),
        ];
        if let Some((ws, we)) = spec.work_area {
            anim_props.push(("enableWorkArea", B(true)));
            anim_props.push(("workStart", U(u64::from(ws))));
            anim_props.push(("workEnd", U(u64::from(we))));
        }
        obj(&mut b, "LinearAnimation", &anim_props);
        obj(
            &mut b,
            "KeyedObject",
            &[("objectId", U(u64::from(TARGET_A_ID)))],
        );
        obj(
            &mut b,
            "KeyedProperty",
            &[("propertyKey", U(u64::from(OPACITY_KEY)))],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(0)),
                ("value", F(0.2)),
                ("interpolationType", U(1)),
            ],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(60)),
                ("value", F(1.0)),
                ("interpolationType", U(1)),
            ],
        );
        obj(
            &mut b,
            "KeyedObject",
            &[("objectId", U(u64::from(TARGET_B_ID)))],
        );
        obj(
            &mut b,
            "KeyedProperty",
            &[("propertyKey", U(u64::from(X_KEY)))],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(0)),
                ("value", F(0.0)),
                ("interpolationType", U(1)),
            ],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(60)),
                ("value", F(100.0)),
                ("interpolationType", U(1)),
            ],
        );

        if with_second_animation {
            // Animation 1: keys target_b opacity 1.0 -> 0.25
            obj(
                &mut b,
                "LinearAnimation",
                &[
                    ("name", S("anim1")),
                    ("fps", U(60)),
                    ("duration", U(60)),
                    ("loopValue", U(0)),
                ],
            );
            obj(
                &mut b,
                "KeyedObject",
                &[("objectId", U(u64::from(TARGET_B_ID)))],
            );
            obj(
                &mut b,
                "KeyedProperty",
                &[("propertyKey", U(u64::from(OPACITY_KEY)))],
            );
            obj(
                &mut b,
                "KeyFrameDouble",
                &[
                    ("frame", U(0)),
                    ("value", F(1.0)),
                    ("interpolationType", U(1)),
                ],
            );
            obj(
                &mut b,
                "KeyFrameDouble",
                &[
                    ("frame", U(60)),
                    ("value", F(0.25)),
                    ("interpolationType", U(1)),
                ],
            );
        }
    }

    b
}

/// Build a non-CSS artboard (no `LayoutCssStyle`) with one `Node` (index 1).
fn non_css_scene() -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("plain")),
            ("width", F(200.0)),
            ("height", F(200.0)),
        ],
    ); // 0
    obj(&mut b, "Node", &[("name", S("n")), ("parentId", U(0))]); // 1
    b
}

fn part(id: CommandId, name: &str) -> Command {
    Command::Create {
        id,
        kind: kind(name),
        parent: None,
        after: None,
    }
}

fn set_prop(id: CommandId, type_name: &str, prop_name: &str, value: CommandValue) -> Command {
    Command::Set {
        object: ObjectRef::Id(id),
        property: key(type_name, prop_name),
        value,
    }
}

/// Build a follow definition starting at `base`:
/// - `base`: LinearAnimation (60fps, duration 60)
/// - for each `(slot, prop_key, start_val, end_val)`: KeyedObject, KeyedProperty, 2 KeyFrameDouble
/// - last: `AnimationFollow` part with `axis`, `range_unit`, `range_start`, `range_end`.
struct FollowDefOpts {
    axis: u32,
    range_unit: u32,
    range_start: f32,
    range_end: f32,
    loop_value: u32,
    work_area: Option<(u32, u32)>,
}

fn follow_definition(
    base: CommandId,
    tracks: &[(u32, u16, f32, f32)],
    opts: &FollowDefOpts,
) -> Vec<Command> {
    let mut out = vec![
        part(base, "LinearAnimation"),
        set_prop(base, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set_prop(
            base,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(60),
        ),
        set_prop(
            base,
            "LinearAnimation",
            "loopValue",
            CommandValue::Unsigned(opts.loop_value),
        ),
    ];
    if let Some((ws, we)) = opts.work_area {
        out.push(set_prop(
            base,
            "LinearAnimation",
            "enableWorkArea",
            CommandValue::Bool(true),
        ));
        out.push(set_prop(
            base,
            "LinearAnimation",
            "workStart",
            CommandValue::Unsigned(ws),
        ));
        out.push(set_prop(
            base,
            "LinearAnimation",
            "workEnd",
            CommandValue::Unsigned(we),
        ));
    }
    let mut next_id = base + 1;
    for &(slot, prop_key, start_val, end_val) in tracks {
        let ko = next_id;
        let kp = next_id + 1;
        let kf0 = next_id + 2;
        let kf1 = next_id + 3;
        next_id += 4;
        out.extend([
            part(ko, "KeyedObject"),
            set_prop(ko, "KeyedObject", "objectId", CommandValue::Unsigned(slot)),
            part(kp, "KeyedProperty"),
            set_prop(
                kp,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(u32::from(prop_key)),
            ),
            part(kf0, "KeyFrameDouble"),
            set_prop(kf0, "KeyFrameDouble", "frame", CommandValue::Unsigned(0)),
            set_prop(
                kf0,
                "KeyFrameDouble",
                "value",
                CommandValue::Number(start_val),
            ),
            set_prop(
                kf0,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            part(kf1, "KeyFrameDouble"),
            set_prop(kf1, "KeyFrameDouble", "frame", CommandValue::Unsigned(60)),
            set_prop(
                kf1,
                "KeyFrameDouble",
                "value",
                CommandValue::Number(end_val),
            ),
            set_prop(
                kf1,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
        ]);
    }
    let follow_id = next_id;
    out.extend([
        part(follow_id, "AnimationFollow"),
        set_prop(
            follow_id,
            "AnimationFollow",
            "axis",
            CommandValue::Unsigned(opts.axis),
        ),
        set_prop(
            follow_id,
            "AnimationFollow",
            "rangeUnit",
            CommandValue::Unsigned(opts.range_unit),
        ),
        set_prop(
            follow_id,
            "AnimationFollow",
            "rangeStart",
            CommandValue::Number(opts.range_start),
        ),
        set_prop(
            follow_id,
            "AnimationFollow",
            "rangeEnd",
            CommandValue::Number(opts.range_end),
        ),
    ]);
    out
}

fn read_double(handle: &CoreHandle, prop_key: u16) -> f32 {
    CoreRegistry::get_double_handle(handle, i32::from(prop_key)).expect("double property")
}

fn set_scroll(live: &Live, scroll: &CoreHandle, x: f32, y: f32) {
    scroll.with_downcast_mut::<ScrollConstraint, _>(|s| {
        s.set_offset_x(x);
        s.set_offset_y(y);
    });
    let _ = live;
}

fn approx(a: f32, b: f32, label: &str) {
    assert!(
        (a - b).abs() < 1e-4,
        "{label}: expected {b}, got {a} (diff {})",
        (a - b).abs()
    );
}

/// Command-route scroll follow covers both axes (`y`, `x`) and both range units
/// (`points`, `fraction`) at start, middle, end, past both ends, reversed
/// range, work area, `loopValue` ignored, and zero travel.
#[test]
fn command_follow_scroll_both_axes_and_range_units() {
    struct Case {
        name: &'static str,
        spec: ScrollSceneSpec,
        opts: FollowDefOpts,
        probes: &'static [(f32, f32, f32)], // (offset_x, offset_y, expected_opacity)
    }
    let cases = [
        Case {
            name: "y points",
            spec: ScrollSceneSpec::default(),
            opts: FollowDefOpts {
                axis: 0,
                range_unit: 0,
                range_start: 20.0,
                range_end: 120.0,
                loop_value: 0,
                work_area: None,
            },
            probes: &[
                (0.0, 0.0, 0.2),    // past start
                (0.0, -20.0, 0.2),  // start
                (0.0, -70.0, 0.6),  // middle
                (0.0, -120.0, 1.0), // end
                (0.0, -200.0, 1.0), // past end
                (0.0, 50.0, 0.2),   // negative position clamped
            ],
        },
        Case {
            name: "y fraction",
            spec: ScrollSceneSpec::default(),
            opts: FollowDefOpts {
                axis: 0,
                range_unit: 1,
                range_start: 0.25,
                range_end: 0.75,
                loop_value: 0,
                work_area: None,
            },
            probes: &[
                (0.0, 0.0, 0.2),    // past start (0.0)
                (0.0, -50.0, 0.2),  // start (0.25)
                (0.0, -100.0, 0.6), // middle (0.50)
                (0.0, -150.0, 1.0), // end (0.75)
                (0.0, -200.0, 1.0), // past end (1.0)
            ],
        },
        Case {
            name: "x points",
            spec: ScrollSceneSpec {
                scroll_direction: 0, // horizontal
                content_w: 300.0,
                content_h: 100.0,
                ..ScrollSceneSpec::default()
            },
            opts: FollowDefOpts {
                axis: 1,
                range_unit: 0,
                range_start: 0.0,
                range_end: 200.0,
                loop_value: 0,
                work_area: None,
            },
            probes: &[
                (10.0, 0.0, 0.2),
                (0.0, 0.0, 0.2),
                (-100.0, 0.0, 0.6),
                (-200.0, 0.0, 1.0),
                (-250.0, 0.0, 1.0),
            ],
        },
        Case {
            name: "x fraction",
            spec: ScrollSceneSpec {
                scroll_direction: 0, // horizontal
                content_w: 300.0,
                content_h: 100.0,
                ..ScrollSceneSpec::default()
            },
            opts: FollowDefOpts {
                axis: 1,
                range_unit: 1,
                range_start: 0.0,
                range_end: 1.0,
                loop_value: 0,
                work_area: None,
            },
            probes: &[
                (0.0, 0.0, 0.2),
                (-50.0, 0.0, 0.4),
                (-150.0, 0.0, 0.8),
                (-200.0, 0.0, 1.0),
            ],
        },
        Case {
            name: "reversed range + work area + ping-pong loopValue ignored",
            spec: ScrollSceneSpec::default(),
            opts: FollowDefOpts {
                axis: 0,
                range_unit: 0,
                range_start: 200.0,
                range_end: 0.0,
                loop_value: 2,             // ping-pong: must be ignored
                work_area: Some((15, 45)), // opacity at 15/60 = 0.4, at 45/60 = 0.8
            },
            probes: &[
                (0.0, -200.0, 0.4), // start of reversed range -> workStart (0.4)
                (0.0, -100.0, 0.6), // middle -> (0.4 + 0.8)/2 = 0.6
                (0.0, 0.0, 0.8),    // end of reversed range -> workEnd (0.8)
            ],
        },
        Case {
            name: "zero travel on fraction yields start of range",
            spec: ScrollSceneSpec {
                scroll_direction: 1,
                content_w: 100.0,
                content_h: 100.0, // travel_y = 0
                ..ScrollSceneSpec::default()
            },
            opts: FollowDefOpts {
                axis: 0,
                range_unit: 1,
                range_start: 0.0,
                range_end: 1.0,
                loop_value: 0,
                work_area: None,
            },
            probes: &[(0.0, 0.0, 0.2), (0.0, -50.0, 0.2)],
        },
        Case {
            name: "unconstrained axis yields start of range",
            spec: ScrollSceneSpec {
                scroll_direction: 1, // vertical only
                content_w: 300.0,
                content_h: 300.0,
                ..ScrollSceneSpec::default()
            },
            opts: FollowDefOpts {
                axis: 1, // x is unconstrained
                range_unit: 0,
                range_start: 0.0,
                range_end: 200.0,
                loop_value: 0,
                work_area: None,
            },
            probes: &[(0.0, 0.0, 0.2), (-100.0, -100.0, 0.2)],
        },
    ];

    for case in cases {
        let bytes = build_scroll_scene(&case.spec, &[], false);
        let live = Live::load(&bytes).expect("scene loads");
        live.frame(0.0);

        let mut batch = follow_definition(1000, &[(0, OPACITY_KEY, 0.2, 1.0)], &case.opts);
        batch.push(Command::PlayFollow {
            motion: 2000,
            definition: ObjectRef::Id(1000),
            targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
            source: Some(ObjectRef::Loaded(SCROLL_ID)),
        });
        let receipt = live.apply(&batch).expect(case.name);
        assert_eq!(receipt.played, [2000], "{}", case.name);
        assert!(
            !Artboard::has_playing_motions(&live.root),
            "{}: follow motions must not keep the clock running",
            case.name
        );

        let scroll = live.loaded(SCROLL_ID as usize);
        let target_a = live.loaded(TARGET_A_ID as usize);
        for &(ox, oy, expected) in case.probes {
            set_scroll(&live, &scroll, ox, oy);
            live.frame(0.0);
            approx(
                read_double(&target_a, OPACITY_KEY),
                expected,
                &format!("{} at ({ox}, {oy})", case.name),
            );
        }
    }
}

/// Unconnected follow (`source: None`), collapsed (`display: none`), leaving
/// (`Drop` with exit on source's ancestor box), dropped source, and rebound
/// source (`BindSource`), plus `End` and standalone `BindSource` settling in a
/// driver round.
#[test]
fn command_follow_unconnected_collapsed_leaving_dropped_rebound_and_ended() {
    let bytes = build_scroll_scene(&ScrollSceneSpec::default(), &[], false);
    let live = Live::load(&bytes).expect("scene loads");
    live.frame(0.0);

    // Define follow (y points 0..=200 -> opacity 0.2..=1.0) and start unconnected.
    let mut setup = follow_definition(
        1000,
        &[(0, OPACITY_KEY, 0.2, 1.0)],
        &FollowDefOpts {
            axis: 0,
            range_unit: 0,
            range_start: 0.0,
            range_end: 200.0,
            loop_value: 0,
            work_area: None,
        },
    );
    setup.push(Command::PlayFollow {
        motion: 2000,
        definition: ObjectRef::Id(1000),
        targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
        source: None,
    });
    live.apply(&setup).expect("unconnected PlayFollow applies");
    live.frame(0.0);
    let target_a = live.loaded(TARGET_A_ID as usize);
    let scroll = live.loaded(SCROLL_ID as usize);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.2,
        "unconnected starts at progress 0",
    );

    // Move scroll to midpoint while unconnected; still at progress 0.
    set_scroll(&live, &scroll, 0.0, -100.0);
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.2,
        "unconnected ignores scroll",
    );

    // BindSource to scroll -> jumps straight to midpoint 0.6.
    live.apply(&[Command::BindSource {
        motion: 2000,
        source: Some(ObjectRef::Loaded(SCROLL_ID)),
    }])
    .expect("BindSource to scroll");
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.6,
        "after BindSource tracks midpoint",
    );

    // Rebinding to the same source is an accepted no-op.
    live.apply(&[Command::BindSource {
        motion: 2000,
        source: Some(ObjectRef::Loaded(SCROLL_ID)),
    }])
    .expect("BindSource to same source is a no-op");
    live.frame(0.0);
    approx(read_double(&target_a, OPACITY_KEY), 0.6, "still midpoint");

    // Collapse the scroll viewport (`display: none` = 3): jumps to 0.2 with no ease.
    live.apply(&[Command::Set {
        object: ObjectRef::Loaded(VIEW_CSS_ID),
        property: DISPLAY_KEY,
        value: CommandValue::Unsigned(3),
    }])
    .expect("collapse viewport");
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.2,
        "collapsed source jumps to start",
    );

    // Restore `display: block` (= 0): first advance restores layout extent, settle resumes live.
    live.apply(&[Command::Set {
        object: ObjectRef::Loaded(VIEW_CSS_ID),
        property: DISPLAY_KEY,
        value: CommandValue::Unsigned(0),
    }])
    .expect("uncollapse viewport");
    live.frame(0.0);
    set_scroll(&live, &scroll, 0.0, -100.0);
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.6,
        "uncollapsed source resumes live mapping",
    );

    // `visibility: hidden` (= 1) still answers.
    live.apply(&[Command::Set {
        object: ObjectRef::Loaded(VIEW_CSS_ID),
        property: VISIBILITY_KEY,
        value: CommandValue::Unsigned(1),
    }])
    .expect("hide viewport");
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.6,
        "visibility hidden still answers",
    );

    // Drop the viewport with an exit: source reads as absent IMMEDIATELY on the
    // frame the drop applies (while the exit is still playing, not after it ends).
    let mut drop_with_exit = super::motions::fade(3000, 0, &[0]);
    drop_with_exit.push(Command::Drop {
        element: ObjectRef::Loaded(VIEW_ID),
        exit: Some((ObjectRef::Id(3000), vec![Some(ObjectRef::Loaded(VIEW_ID))])),
    });
    live.apply(&drop_with_exit)
        .expect("drop viewport with exit");
    live.frame(0.0);
    assert!(
        live.loaded(VIEW_ID as usize).is_alive(),
        "viewport is still alive during its exit"
    );
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.2,
        "leaving source reads as absent on the frame drop applies",
    );

    // Advance past the exit end so the old viewport and scroll constraint drop.
    live.frame(2.0);
    assert!(!scroll.is_alive(), "old scroll dropped when exit ended");
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.2,
        "dropped source stays at progress 0",
    );

    // Create a brand new scroll viewport + content + ScrollConstraint and bind it
    // in the same batch!
    let create_and_bind = vec![
        Command::Create {
            id: 4000,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 4001,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(4000)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(4000),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(4001)),
        },
        Command::Create {
            id: 4002,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(4000)),
            after: Some(ObjectRef::Id(4001)),
        },
        set_prop(4002, "LayoutCssStyle", "display", CommandValue::Unsigned(0)),
        set_prop(
            4002,
            "LayoutCssStyle",
            "widthKind",
            CommandValue::Unsigned(1),
        ),
        set_prop(4002, "LayoutCssStyle", "width", CommandValue::Number(100.0)),
        set_prop(
            4002,
            "LayoutCssStyle",
            "heightKind",
            CommandValue::Unsigned(1),
        ),
        set_prop(
            4002,
            "LayoutCssStyle",
            "height",
            CommandValue::Number(100.0),
        ),
        set_prop(
            4002,
            "LayoutCssStyle",
            "overflowX",
            CommandValue::Unsigned(2),
        ),
        set_prop(
            4002,
            "LayoutCssStyle",
            "overflowY",
            CommandValue::Unsigned(2),
        ),
        Command::Create {
            id: 4003,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Id(4000)),
            after: Some(ObjectRef::Id(4002)),
        },
        Command::Create {
            id: 4004,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(4003)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(4003),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(4004)),
        },
        Command::Create {
            id: 4005,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(4003)),
            after: Some(ObjectRef::Id(4004)),
        },
        set_prop(4005, "LayoutCssStyle", "display", CommandValue::Unsigned(0)),
        set_prop(
            4005,
            "LayoutCssStyle",
            "widthKind",
            CommandValue::Unsigned(1),
        ),
        set_prop(4005, "LayoutCssStyle", "width", CommandValue::Number(100.0)),
        set_prop(
            4005,
            "LayoutCssStyle",
            "heightKind",
            CommandValue::Unsigned(1),
        ),
        set_prop(
            4005,
            "LayoutCssStyle",
            "height",
            CommandValue::Number(300.0),
        ),
        Command::Create {
            id: 4006,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(4003)),
            after: Some(ObjectRef::Id(4005)),
        },
        set_prop(
            4006,
            "ScrollConstraint",
            "directionValue",
            CommandValue::Unsigned(1),
        ),
        Command::BindSource {
            motion: 2000,
            source: Some(ObjectRef::Id(4006)),
        },
    ];
    live.apply(&create_and_bind)
        .expect("create new scroll + BindSource in one batch");
    live.frame(0.0); // lay out the new scroll container
    let new_scroll = live.object(4006);
    set_scroll(&live, &new_scroll, 0.0, -150.0);
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.8,
        "rebound follow tracks new scroll at 75%",
    );

    // Drop the new scroll directly (without exit) -> unbinds at once to 0.2.
    live.apply(&[Command::Drop {
        element: ObjectRef::Id(4000),
        exit: None,
    }])
    .expect("drop new scroll immediately");
    live.frame(0.0);
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.2,
        "dropped source unbinds to progress 0",
    );

    // End the follow motion: reported in `receipt.ended`, never queued in
    // `take_ended_motions`, and a second `End` is a no-op.
    let end_receipt = live
        .apply(&[Command::End { motion: 2000 }])
        .expect("End follow motion");
    assert_eq!(end_receipt.ended, [2000]);
    assert!(Artboard::take_ended_motions(&live.root, usize::MAX).is_empty());
    let repeat_end = live
        .apply(&[Command::End { motion: 2000 }])
        .expect("repeated End is a no-op");
    assert!(repeat_end.ended.is_empty());
}

/// A standalone `BindSource` in a page-player driver round marks the round
/// changed so the page settles and applies the new source (or unbound start of
/// range) in the same step.
#[test]
fn standalone_bind_source_settles_in_driver_round() {
    let bytes = build_scroll_scene(&ScrollSceneSpec::default(), &[], false);
    let mut page = Page::new(Live::load(&bytes).expect("loads"), false);
    page.step(0.0);

    let scroll = page.live.loaded(SCROLL_ID as usize);
    let target_a = page.live.loaded(TARGET_A_ID as usize);
    set_scroll(&page.live, &scroll, 0.0, -100.0);

    let mut start_batch = follow_definition(
        1000,
        &[(0, OPACITY_KEY, 0.2, 1.0)],
        &FollowDefOpts {
            axis: 0,
            range_unit: 0,
            range_start: 0.0,
            range_end: 200.0,
            loop_value: 0,
            work_area: None,
        },
    );
    start_batch.push(Command::PlayFollow {
        motion: 2000,
        definition: ObjectRef::Id(1000),
        targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
        source: None,
    });
    let (_, answer) = page.step_with_bytes(encode_commands(&start_batch).expect("encodes"));
    answer.expect("PlayFollow applies");
    approx(read_double(&target_a, OPACITY_KEY), 0.2, "starts unbound");

    // Standalone BindSource to the scrolled source settles immediately!
    let (bind_out, bind_ans) = page.step_with_bytes(
        encode_commands(&[Command::BindSource {
            motion: 2000,
            source: Some(ObjectRef::Loaded(SCROLL_ID)),
        }])
        .expect("encodes"),
    );
    bind_ans.expect("BindSource applies");
    assert_eq!(bind_out.driver_rounds, 2, "standalone BindSource settles");
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.6,
        "standalone BindSource took effect during the same driver step",
    );

    // Standalone BindSource to None unbinds and settles back to start of range.
    let (unbind_out, unbind_ans) = page.step_with_bytes(
        encode_commands(&[Command::BindSource {
            motion: 2000,
            source: None,
        }])
        .expect("encodes"),
    );
    unbind_ans.expect("BindSource None applies");
    assert_eq!(unbind_out.driver_rounds, 2, "standalone unbind settles");
    approx(
        read_double(&target_a, OPACITY_KEY),
        0.2,
        "standalone unbind jumped to start of range",
    );
}

/// Scene-file vs command-route oracle:
/// - Several followers on one scroll source (anim0 on y points, anim1 on y fraction)
/// - One animation (`anim0`) keying two elements (`target_a` opacity and `target_b` x)
/// - Also tests horizontal (`x`) scroll.
/// At start, middle, end, past both ends, collapsed (`display: none`), and
/// `visibility: hidden`, the scene-file instance and the command-route instance
/// (built through the bytes route) match on recorded draw stream, draw list,
/// layout frames, and every keyed property.
#[test]
fn scene_file_follow_equals_command_route_oracle() {
    // Oracle 1: vertical scroll, two followers on one source, anim0 keying two elements.
    let spec_y = ScrollSceneSpec::default();
    let file_bytes = build_scroll_scene(
        &spec_y,
        &[
            SceneFollowRecord {
                animation_id: 0,
                source_id: SCROLL_ID,
                axis: 0,
                range_unit: 0,
                range_start: 20.0,
                range_end: 180.0,
            },
            SceneFollowRecord {
                animation_id: 1,
                source_id: SCROLL_ID,
                axis: 0,
                range_unit: 1,
                range_start: 0.25,
                range_end: 0.75,
            },
        ],
        true,
    );
    let cmd_bytes = build_scroll_scene(&spec_y, &[], false);

    let by_file = Live::load(&file_bytes).expect("file scene loads");
    let by_cmd = Live::load(&cmd_bytes).expect("command scene loads");

    let mut batch = follow_definition(
        1000,
        &[(0, OPACITY_KEY, 0.2, 1.0), (1, X_KEY, 0.0, 100.0)],
        &FollowDefOpts {
            axis: 0,
            range_unit: 0,
            range_start: 20.0,
            range_end: 180.0,
            loop_value: 0,
            work_area: None,
        },
    );
    batch.extend(follow_definition(
        2000,
        &[(0, OPACITY_KEY, 1.0, 0.25)],
        &FollowDefOpts {
            axis: 0,
            range_unit: 1,
            range_start: 0.25,
            range_end: 0.75,
            loop_value: 0,
            work_area: None,
        },
    ));
    batch.push(Command::PlayFollow {
        motion: 3000,
        definition: ObjectRef::Id(1000),
        targets: vec![
            Some(ObjectRef::Loaded(TARGET_A_ID)),
            Some(ObjectRef::Loaded(TARGET_B_ID)),
        ],
        source: Some(ObjectRef::Loaded(SCROLL_ID)),
    });
    batch.push(Command::PlayFollow {
        motion: 3001,
        definition: ObjectRef::Id(2000),
        targets: vec![Some(ObjectRef::Loaded(TARGET_B_ID))],
        source: Some(ObjectRef::Loaded(SCROLL_ID)),
    });
    by_cmd.apply(&batch).expect("command follow batch applies");

    let compare = |label: &str| {
        let f_snap = Snapshot::of(&by_file.root, by_file.frame(0.0));
        let c_snap = Snapshot::of(&by_cmd.root, by_cmd.frame(0.0));
        assert!(
            f_snap.stale.is_empty() && c_snap.stale.is_empty(),
            "{label}"
        );
        assert_eq!(f_snap.draw_list, c_snap.draw_list, "{label}: draw_list");
        assert_eq!(f_snap.frames, c_snap.frames, "{label}: frames");
        assert_eq!(f_snap.stream, c_snap.stream, "{label}: draw stream");
        for &(id, prop) in &[
            (TARGET_A_ID, OPACITY_KEY),
            (TARGET_B_ID, X_KEY),
            (TARGET_B_ID, OPACITY_KEY),
        ] {
            let fv = read_double(&by_file.loaded(id as usize), prop);
            let cv = read_double(&by_cmd.loaded(id as usize), prop);
            approx(cv, fv, &format!("{label}: object {id} prop {prop}"));
        }
    };

    let f_scroll = by_file.loaded(SCROLL_ID as usize);
    let c_scroll = by_cmd.loaded(SCROLL_ID as usize);
    compare("initial");
    for (label, oy) in [
        ("past start", 30.0),
        ("start", -20.0),
        ("quarter", -60.0),
        ("middle", -100.0),
        ("three-quarter", -150.0),
        ("end", -180.0),
        ("past end", -240.0),
    ] {
        set_scroll(&by_file, &f_scroll, 0.0, oy);
        set_scroll(&by_cmd, &c_scroll, 0.0, oy);
        compare(label);
    }

    // Collapse viewport on both (`display: none` = 3) -> both jump identically to start of range.
    for live in [&by_file, &by_cmd] {
        live.apply(&[Command::Set {
            object: ObjectRef::Loaded(VIEW_CSS_ID),
            property: DISPLAY_KEY,
            value: CommandValue::Unsigned(3),
        }])
        .expect("collapse");
    }
    compare("collapsed");

    // Restore display (`block` = 0) + visibility hidden (= 1) on both.
    for live in [&by_file, &by_cmd] {
        live.apply(&[
            Command::Set {
                object: ObjectRef::Loaded(VIEW_CSS_ID),
                property: DISPLAY_KEY,
                value: CommandValue::Unsigned(0),
            },
            Command::Set {
                object: ObjectRef::Loaded(VIEW_CSS_ID),
                property: VISIBILITY_KEY,
                value: CommandValue::Unsigned(1),
            },
        ])
        .expect("restore and hide");
    }
    compare("uncollapse frame 1");
    set_scroll(&by_file, &f_scroll, 0.0, -100.0);
    set_scroll(&by_cmd, &c_scroll, 0.0, -100.0);
    compare("visibility hidden live midpoint");

    // Oracle 2: horizontal scroll, x points.
    let spec_x = ScrollSceneSpec {
        scroll_direction: 0,
        content_w: 300.0,
        content_h: 100.0,
        ..ScrollSceneSpec::default()
    };
    let file_x = Live::load(&build_scroll_scene(
        &spec_x,
        &[SceneFollowRecord {
            animation_id: 0,
            source_id: SCROLL_ID,
            axis: 1,
            range_unit: 0,
            range_start: 0.0,
            range_end: 200.0,
        }],
        false,
    ))
    .expect("file x loads");
    let cmd_x = Live::load(&build_scroll_scene(&spec_x, &[], false)).expect("cmd x loads");
    let mut batch_x = follow_definition(
        1000,
        &[(0, OPACITY_KEY, 0.2, 1.0), (1, X_KEY, 0.0, 100.0)],
        &FollowDefOpts {
            axis: 1,
            range_unit: 0,
            range_start: 0.0,
            range_end: 200.0,
            loop_value: 0,
            work_area: None,
        },
    );
    batch_x.push(Command::PlayFollow {
        motion: 2000,
        definition: ObjectRef::Id(1000),
        targets: vec![
            Some(ObjectRef::Loaded(TARGET_A_ID)),
            Some(ObjectRef::Loaded(TARGET_B_ID)),
        ],
        source: Some(ObjectRef::Loaded(SCROLL_ID)),
    });
    cmd_x.apply(&batch_x).expect("cmd x applies");
    for oy_x in [0.0, -50.0, -100.0, -200.0, -260.0] {
        set_scroll(&file_x, &file_x.loaded(SCROLL_ID as usize), oy_x, 0.0);
        set_scroll(&cmd_x, &cmd_x.loaded(SCROLL_ID as usize), oy_x, 0.0);
        let f_snap = Snapshot::of(&file_x.root, file_x.frame(0.0));
        let c_snap = Snapshot::of(&cmd_x.root, cmd_x.frame(0.0));
        assert_eq!(f_snap.stream, c_snap.stream, "x={oy_x}: draw stream");
        assert_eq!(f_snap.frames, c_snap.frames, "x={oy_x}: frames");
    }
}

/// Every follow-related refusal by name, checked through both values and bytes,
/// verifying the instance is completely untouched after each refusal and that
/// the driver round reports the exact stable problem code (including all 8 new
/// codes 79..=86).
#[test]
fn every_follow_refusal_by_name_and_code() {
    let base_css = || {
        let live = Live::load(&build_scroll_scene(&ScrollSceneSpec::default(), &[], false))
            .expect("css scene");
        live.frame(0.0);
        live
    };
    let base_non_css = || {
        let live = Live::load(&non_css_scene()).expect("non-css scene");
        live.frame(0.0);
        live
    };

    let valid_follow_def = || {
        follow_definition(
            1000,
            &[(0, OPACITY_KEY, 0.2, 1.0)],
            &FollowDefOpts {
                axis: 0,
                range_unit: 0,
                range_start: 0.0,
                range_end: 200.0,
                loop_value: 0,
                work_area: None,
            },
        )
    };
    let valid_clock_def = || super::motions::fade(1500, 0, &[0]);

    type Case = (
        &'static str,
        fn() -> Live,
        Vec<Command>,
        Vec<Command>,
        BatchProblem,
    );
    let cases: Vec<Case> = vec![
        (
            "Part::Follow with `after` -> DefinitionHasParent",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                Command::Create {
                    id: 1001,
                    kind: kind("AnimationFollow"),
                    parent: None,
                    after: Some(ObjectRef::Loaded(VIEW_ID)),
                },
            ],
            BatchProblem::DefinitionHasParent,
        ),
        (
            "Part::Follow without LinearAnimation -> NoOwner",
            base_css,
            Vec::new(),
            vec![part(1000, "AnimationFollow")],
            BatchProblem::NoOwner {
                kind: kind("AnimationFollow"),
            },
        ),
        (
            "two Part::Follow under one LinearAnimation -> DuplicateFollow (79)",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
                part(1002, "AnimationFollow"),
                set_prop(
                    1002,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
            ],
            BatchProblem::DuplicateFollow,
        ),
        (
            "setting animationId on Part::Follow -> FollowDefinitionPropertyNotSettable (80)",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "animationId",
                    CommandValue::Unsigned(0),
                ),
            ],
            BatchProblem::FollowDefinitionPropertyNotSettable {
                property: key("AnimationFollow", "animationId"),
            },
        ),
        (
            "setting sourceId on Part::Follow -> FollowDefinitionPropertyNotSettable (80)",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "sourceId",
                    CommandValue::Id(ObjectRef::Loaded(SCROLL_ID)),
                ),
            ],
            BatchProblem::FollowDefinitionPropertyNotSettable {
                property: key("AnimationFollow", "sourceId"),
            },
        ),
        (
            "setting parentId on Part::Follow -> ParentIdNotSettable (13)",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "parentId",
                    CommandValue::Id(ObjectRef::Loaded(0)),
                ),
            ],
            BatchProblem::ParentIdNotSettable,
        ),
        (
            "axis=2 on Part::Follow -> ValueOutOfRange",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(1001, "AnimationFollow", "axis", CommandValue::Unsigned(2)),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
            ],
            BatchProblem::ValueOutOfRange {
                property: key("AnimationFollow", "axis"),
            },
        ),
        (
            "rangeUnit=2 on Part::Follow -> ValueOutOfRange",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeUnit",
                    CommandValue::Unsigned(2),
                ),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
            ],
            BatchProblem::ValueOutOfRange {
                property: key("AnimationFollow", "rangeUnit"),
            },
        ),
        (
            "non-finite rangeStart -> NotFinite",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeStart",
                    CommandValue::Number(f32::NAN),
                ),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(100.0),
                ),
            ],
            BatchProblem::NotFinite {
                property: key("AnimationFollow", "rangeStart"),
            },
        ),
        (
            "non-finite rangeEnd -> NotFinite",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(f32::INFINITY),
                ),
            ],
            BatchProblem::NotFinite {
                property: key("AnimationFollow", "rangeEnd"),
            },
        ),
        (
            "empty default range (0.0 == 0.0) -> FollowRangeEmpty (81)",
            base_css,
            Vec::new(),
            vec![part(1000, "LinearAnimation"), part(1001, "AnimationFollow")],
            BatchProblem::FollowRangeEmpty,
        ),
        (
            "equal explicit range (50.0 == 50.0) -> FollowRangeEmpty (81)",
            base_css,
            Vec::new(),
            vec![
                part(1000, "LinearAnimation"),
                part(1001, "AnimationFollow"),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeStart",
                    CommandValue::Number(50.0),
                ),
                set_prop(
                    1001,
                    "AnimationFollow",
                    "rangeEnd",
                    CommandValue::Number(50.0),
                ),
            ],
            BatchProblem::FollowRangeEmpty,
        ),
        (
            "Command::Play on a follow definition -> FollowDefinitionRequiresPlayFollow (82)",
            base_css,
            valid_follow_def(),
            vec![Command::Play {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
            }],
            BatchProblem::FollowDefinitionRequiresPlayFollow,
        ),
        (
            "Command::Drop exit on a follow definition -> FollowDefinitionRequiresPlayFollow (82)",
            base_css,
            valid_follow_def(),
            vec![Command::Drop {
                element: ObjectRef::Loaded(TARGET_A_ID),
                exit: Some((
                    ObjectRef::Id(1000),
                    vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                )),
            }],
            BatchProblem::FollowDefinitionRequiresPlayFollow,
        ),
        (
            "Command::PlayFollow on a clock definition -> DefinitionHasNoFollow (83)",
            base_css,
            valid_clock_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1500),
                targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                source: Some(ObjectRef::Loaded(SCROLL_ID)),
            }],
            BatchProblem::DefinitionHasNoFollow,
        ),
        (
            "Command::PlayFollow on a non-CSS artboard -> NotCssMode (84)",
            base_non_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(1))],
                source: None,
            }],
            BatchProblem::NotCssMode,
        ),
        (
            "Command::BindSource on a non-CSS artboard -> NotCssMode (84)",
            base_non_css,
            Vec::new(),
            vec![Command::BindSource {
                motion: 2000,
                source: None,
            }],
            BatchProblem::NotCssMode,
        ),
        (
            "Command::PlayFollow with non-ScrollConstraint source -> NotAFollowSource (85)",
            base_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                source: Some(ObjectRef::Loaded(TARGET_A_ID)),
            }],
            BatchProblem::NotAFollowSource {
                source: ObjectRef::Loaded(TARGET_A_ID),
                kind: kind("LayoutComponent"),
            },
        ),
        (
            "Command::BindSource with non-ScrollConstraint source -> NotAFollowSource (85)",
            base_css,
            {
                let mut s = valid_follow_def();
                s.push(Command::PlayFollow {
                    motion: 2000,
                    definition: ObjectRef::Id(1000),
                    targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                    source: None,
                });
                s
            },
            vec![Command::BindSource {
                motion: 2000,
                source: Some(ObjectRef::Loaded(TARGET_B_ID)),
            }],
            BatchProblem::NotAFollowSource {
                source: ObjectRef::Loaded(TARGET_B_ID),
                kind: kind("LayoutComponent"),
            },
        ),
        (
            "Command::BindSource on unknown motion -> NotAFollowMotion (86)",
            base_css,
            Vec::new(),
            vec![Command::BindSource {
                motion: 9999,
                source: None,
            }],
            BatchProblem::NotAFollowMotion(9999),
        ),
        (
            "Command::BindSource on live clock motion -> NotAFollowMotion (86)",
            base_css,
            {
                let mut s = valid_clock_def();
                s.push(Command::Play {
                    motion: 2000,
                    definition: ObjectRef::Id(1500),
                    targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                });
                s
            },
            vec![Command::BindSource {
                motion: 2000,
                source: Some(ObjectRef::Loaded(SCROLL_ID)),
            }],
            BatchProblem::NotAFollowMotion(2000),
        ),
        (
            "Command::BindSource on ended follow motion -> NotAFollowMotion (86)",
            base_css,
            {
                let mut s = valid_follow_def();
                s.push(Command::PlayFollow {
                    motion: 2000,
                    definition: ObjectRef::Id(1000),
                    targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                    source: None,
                });
                s.push(Command::End { motion: 2000 });
                s
            },
            vec![Command::BindSource {
                motion: 2000,
                source: Some(ObjectRef::Loaded(SCROLL_ID)),
            }],
            BatchProblem::NotAFollowMotion(2000),
        ),
        (
            "Command::BindSource after End in same batch -> NotAFollowMotion (86)",
            base_css,
            {
                let mut s = valid_follow_def();
                s.push(Command::PlayFollow {
                    motion: 2000,
                    definition: ObjectRef::Id(1000),
                    targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                    source: None,
                });
                s
            },
            vec![
                Command::End { motion: 2000 },
                Command::BindSource {
                    motion: 2000,
                    source: Some(ObjectRef::Loaded(SCROLL_ID)),
                },
            ],
            BatchProblem::NotAFollowMotion(2000),
        ),
        (
            "PlayFollow motion id not above mark -> IdNotAboveMark",
            base_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 1000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                source: None,
            }],
            BatchProblem::IdNotAboveMark {
                id: 1000,
                mark: 1005,
            },
        ),
        (
            "PlayFollow source is a definition part -> DefinitionIsFixed",
            base_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                source: Some(ObjectRef::Id(1000)),
            }],
            BatchProblem::DefinitionIsFixed(ObjectRef::Id(1000)),
        ),
        (
            "Set on existing Part::Follow -> DefinitionIsFixed",
            base_css,
            valid_follow_def(),
            vec![set_prop(
                1005,
                "AnimationFollow",
                "rangeEnd",
                CommandValue::Number(50.0),
            )],
            BatchProblem::DefinitionIsFixed(ObjectRef::Id(1005)),
        ),
        (
            "PlayFollow source being dropped in same batch -> BeingDropped",
            base_css,
            valid_follow_def(),
            vec![
                Command::Drop {
                    element: ObjectRef::Loaded(VIEW_ID),
                    exit: None,
                },
                Command::PlayFollow {
                    motion: 2000,
                    definition: ObjectRef::Id(1000),
                    targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                    source: Some(ObjectRef::Loaded(SCROLL_ID)),
                },
            ],
            BatchProblem::BeingDropped(ObjectRef::Loaded(SCROLL_ID)),
        ),
        (
            "PlayFollow source inside a leaving box -> Leaving",
            base_css,
            {
                let mut s = valid_follow_def();
                s.extend(valid_clock_def());
                s.push(Command::Drop {
                    element: ObjectRef::Loaded(VIEW_ID),
                    exit: Some((ObjectRef::Id(1500), vec![Some(ObjectRef::Loaded(VIEW_ID))])),
                });
                s
            },
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                source: Some(ObjectRef::Loaded(SCROLL_ID)),
            }],
            BatchProblem::Leaving(ObjectRef::Loaded(SCROLL_ID)),
        ),
        (
            "PlayFollow with missing source -> NoSuchObject",
            base_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
                source: Some(ObjectRef::Id(99999)),
            }],
            BatchProblem::NoSuchObject(ObjectRef::Id(99999)),
        ),
        (
            "PlayFollow with SlotOutOfRange",
            base_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: Vec::new(),
                source: None,
            }],
            BatchProblem::SlotOutOfRange { slot: 0 },
        ),
        (
            "PlayFollow with SlotEmpty",
            base_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![None],
                source: None,
            }],
            BatchProblem::SlotEmpty { slot: 0 },
        ),
        (
            "PlayFollow with TargetLacksProperty",
            base_css,
            valid_follow_def(),
            vec![Command::PlayFollow {
                motion: 2000,
                definition: ObjectRef::Id(1000),
                targets: vec![Some(ObjectRef::Loaded(VIEW_CSS_ID))],
                source: None,
            }],
            BatchProblem::TargetLacksProperty {
                slot: 0,
                property: u32::from(OPACITY_KEY),
            },
        ),
    ];

    let mut seen_codes = std::collections::BTreeSet::new();
    for (name, start, setup, commands, expected_problem) in cases {
        let [untouched, values, bytes, driven] = [start(), start(), start(), start()];
        if !setup.is_empty() {
            for live in [&untouched, &values, &bytes, &driven] {
                live.apply_values(&setup)
                    .unwrap_or_else(|e| panic!("{name}: setup failed: {e}"));
            }
        }
        let by_values = values
            .apply_values(&commands)
            .expect_err(&format!("{name}: expected refusal"));
        assert_eq!(by_values.problem, expected_problem, "{name}");
        let values_snap = values.snapshots();
        assert_eq!(
            first_difference(&untouched.snapshots(), &values_snap),
            None,
            "{name}: refused batch changed state"
        );
        let by_bytes = bytes
            .apply(&commands)
            .expect_err(&format!("{name}: expected refusal as bytes"));
        assert_eq!(by_bytes, by_values, "{name}");
        assert_eq!(
            first_difference(&values_snap, &bytes.snapshots()),
            None,
            "{name}: bytes and values diverged"
        );
        let mut page = Page::new(driven, false);
        let (_, answer) = page.step_with_bytes(encode_commands(&commands).expect("encodes"));
        let refused = answer.expect_err(&format!("{name}: expected driver refusal"));
        assert_eq!(refused, CommandRefusal::Batch(by_values), "{name}");
        assert_eq!(refused.kind(), refusal::COMMAND, "{name}");
        assert_eq!(
            refused.problem_code(),
            batch_problem_code(&expected_problem),
            "{name}"
        );
        seen_codes.insert(batch_problem_code(&expected_problem));
    }

    let expected_new_codes: std::collections::BTreeSet<u32> = (79..=86).collect();
    assert!(
        seen_codes.is_superset(&expected_new_codes),
        "missing follow refusal codes: {:?}",
        expected_new_codes
            .difference(&seen_codes)
            .collect::<Vec<_>>()
    );
}

/// Finding 1 (UNIV-8055): dropping the scroll box or a box above it, with or
/// without an exit, is allowed while a scene-file `AnimationFollow` survives;
/// the follower jumps straight to the start of its range on that frame (no
/// ease), and the scene-file route matches the command route at every frame.
#[test]
fn scene_file_follow_source_drop_matches_command_route() {
    let spec = ScrollSceneSpec::default();
    let file_bytes = build_scroll_scene(
        &spec,
        &[SceneFollowRecord {
            animation_id: 0,
            source_id: SCROLL_ID,
            axis: 0,
            range_unit: 0,
            range_start: 0.0,
            range_end: 200.0,
        }],
        false,
    );
    let cmd_bytes = build_scroll_scene(&spec, &[], false);

    let cases = [
        ("drop scroll box without exit", CONTENT_ID, false),
        ("drop scroll box with exit", CONTENT_ID, true),
        ("drop ancestor box without exit", VIEW_ID, false),
        ("drop ancestor box with exit", VIEW_ID, true),
    ];

    for (name, drop_id, with_exit) in cases {
        let by_file = Live::load(&file_bytes).expect("file scene loads");
        let by_cmd = Live::load(&cmd_bytes).expect("command scene loads");

        let mut start_cmd = follow_definition(
            1000,
            &[(0, OPACITY_KEY, 0.2, 1.0), (1, X_KEY, 0.0, 100.0)],
            &FollowDefOpts {
                axis: 0,
                range_unit: 0,
                range_start: 0.0,
                range_end: 200.0,
                loop_value: 0,
                work_area: None,
            },
        );
        start_cmd.push(Command::PlayFollow {
            motion: 2000,
            definition: ObjectRef::Id(1000),
            targets: vec![
                Some(ObjectRef::Loaded(TARGET_A_ID)),
                Some(ObjectRef::Loaded(TARGET_B_ID)),
            ],
            source: Some(ObjectRef::Loaded(SCROLL_ID)),
        });
        by_cmd.apply(&start_cmd).expect("command follow starts");

        let assert_same = |step: &str, elapsed: f32, expected_opacity: f32, expected_x: f32| {
            let f_snap = Snapshot::of(&by_file.root, by_file.frame(elapsed));
            let c_snap = Snapshot::of(&by_cmd.root, by_cmd.frame(elapsed));
            assert!(
                f_snap.stale.is_empty() && c_snap.stale.is_empty(),
                "{name} / {step}: stale facts"
            );
            assert_eq!(
                f_snap.draw_list, c_snap.draw_list,
                "{name} / {step}: draw_list"
            );
            assert_eq!(f_snap.frames, c_snap.frames, "{name} / {step}: frames");
            assert_eq!(f_snap.stream, c_snap.stream, "{name} / {step}: stream");
            approx(
                read_double(&by_file.loaded(TARGET_A_ID as usize), OPACITY_KEY),
                expected_opacity,
                &format!("{name} / {step}: file target_a opacity"),
            );
            approx(
                read_double(&by_cmd.loaded(TARGET_A_ID as usize), OPACITY_KEY),
                expected_opacity,
                &format!("{name} / {step}: cmd target_a opacity"),
            );
            approx(
                read_double(&by_file.loaded(TARGET_B_ID as usize), X_KEY),
                expected_x,
                &format!("{name} / {step}: file target_b x"),
            );
            approx(
                read_double(&by_cmd.loaded(TARGET_B_ID as usize), X_KEY),
                expected_x,
                &format!("{name} / {step}: cmd target_b x"),
            );
        };

        // Initial layout then scroll both to midpoint (50%: opacity 0.6, x 50.0).
        let f_scroll = by_file.loaded(SCROLL_ID as usize);
        let c_scroll = by_cmd.loaded(SCROLL_ID as usize);
        assert_same("initial", 0.0, 0.2, 0.0);
        set_scroll(&by_file, &f_scroll, 0.0, -100.0);
        set_scroll(&by_cmd, &c_scroll, 0.0, -100.0);
        assert_same("midpoint before drop", 0.0, 0.6, 50.0);

        let drop_batch = if with_exit {
            let mut batch = super::motions::fade(3000, 0, &[0]);
            batch.push(Command::Drop {
                element: ObjectRef::Loaded(drop_id),
                exit: Some((ObjectRef::Id(3000), vec![Some(ObjectRef::Loaded(drop_id))])),
            });
            batch
        } else {
            vec![Command::Drop {
                element: ObjectRef::Loaded(drop_id),
                exit: None,
            }]
        };

        by_file
            .apply(&drop_batch)
            .unwrap_or_else(|e| panic!("{name}: scene-file drop refused: {e}"));
        by_cmd
            .apply(&drop_batch)
            .unwrap_or_else(|e| panic!("{name}: command drop refused: {e}"));

        // Immediately on the drop frame, both jump to start of range (no ease).
        assert_same("frame drop applies", 0.0, 0.2, 0.0);
        if with_exit {
            assert!(
                f_scroll.is_alive() && c_scroll.is_alive(),
                "{name}: scroll stays alive during exit while reading as absent"
            );
            assert_same("mid exit", 0.5, 0.2, 0.0);
            assert_same("exit ends", 0.6, 0.2, 0.0);
            assert_same("after exit drops source", 0.0, 0.2, 0.0);
            assert!(
                !f_scroll.is_alive() && !c_scroll.is_alive(),
                "{name}: scroll dropped after exit ended"
            );
        } else {
            assert!(
                !f_scroll.is_alive() && !c_scroll.is_alive(),
                "{name}: scroll dropped immediately"
            );
            assert_same("next advance after drop", 1.0 / 60.0, 0.2, 0.0);
        }
    }
}

/// Finding 2 (UNIV-8055, working choice): while a box is leaving, its exit
/// owns every property the exit keys and a follow does not write those;
/// followed properties the exit does not key keep following during the exit,
/// and non-leaving boxes are unaffected. Verified on both scene-file and
/// command routes.
#[test]
fn follow_yields_exit_keyed_properties_while_keeping_other_followed_properties() {
    use V::*;
    // Build a scene-file fixture with one AnimationFollow whose animation keys
    // target_a.opacity (0.2 -> 1.0), target_a.x (0 -> 100), and
    // target_b.opacity (0.2 -> 1.0).
    let base_bytes = build_scroll_scene(&ScrollSceneSpec::default(), &[], false);
    let mut file_bytes = base_bytes.clone();
    obj(
        &mut file_bytes,
        "AnimationFollow",
        &[
            ("parentId", U(0)),
            ("animationId", U(0)),
            ("sourceId", U(u64::from(SCROLL_ID))),
            ("axis", U(0)),
            ("rangeUnit", U(0)),
            ("rangeStart", F(0.0)),
            ("rangeEnd", F(200.0)),
        ],
    );
    obj(
        &mut file_bytes,
        "LinearAnimation",
        &[
            ("name", S("follow_exit_anim")),
            ("fps", U(60)),
            ("duration", U(60)),
            ("loopValue", U(0)),
        ],
    );
    obj(
        &mut file_bytes,
        "KeyedObject",
        &[("objectId", U(u64::from(TARGET_A_ID)))],
    );
    obj(
        &mut file_bytes,
        "KeyedProperty",
        &[("propertyKey", U(u64::from(OPACITY_KEY)))],
    );
    obj(
        &mut file_bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("value", F(0.2)),
            ("interpolationType", U(1)),
        ],
    );
    obj(
        &mut file_bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("value", F(1.0)),
            ("interpolationType", U(1)),
        ],
    );
    obj(
        &mut file_bytes,
        "KeyedProperty",
        &[("propertyKey", U(u64::from(X_KEY)))],
    );
    obj(
        &mut file_bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("value", F(0.0)),
            ("interpolationType", U(1)),
        ],
    );
    obj(
        &mut file_bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("value", F(100.0)),
            ("interpolationType", U(1)),
        ],
    );
    obj(
        &mut file_bytes,
        "KeyedObject",
        &[("objectId", U(u64::from(TARGET_B_ID)))],
    );
    obj(
        &mut file_bytes,
        "KeyedProperty",
        &[("propertyKey", U(u64::from(OPACITY_KEY)))],
    );
    obj(
        &mut file_bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("value", F(0.2)),
            ("interpolationType", U(1)),
        ],
    );
    obj(
        &mut file_bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("value", F(1.0)),
            ("interpolationType", U(1)),
        ],
    );

    let by_file = Live::load(&file_bytes).expect("file scene loads");
    let by_cmd = Live::load(&base_bytes).expect("command scene loads");

    // Identical follow on the command route: slot 0 = target_a (opacity + x),
    // slot 1 = target_b (opacity).
    let mut start_cmd = vec![
        part(1000, "LinearAnimation"),
        set_prop(1000, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set_prop(
            1000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(60),
        ),
        set_prop(
            1000,
            "LinearAnimation",
            "loopValue",
            CommandValue::Unsigned(0),
        ),
        part(1001, "KeyedObject"),
        set_prop(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(1002, "KeyedProperty"),
        set_prop(
            1002,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(OPACITY_KEY)),
        ),
        part(1003, "KeyFrameDouble"),
        set_prop(1003, "KeyFrameDouble", "frame", CommandValue::Unsigned(0)),
        set_prop(1003, "KeyFrameDouble", "value", CommandValue::Number(0.2)),
        set_prop(
            1003,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1004, "KeyFrameDouble"),
        set_prop(1004, "KeyFrameDouble", "frame", CommandValue::Unsigned(60)),
        set_prop(1004, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
        set_prop(
            1004,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1005, "KeyedProperty"),
        set_prop(
            1005,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(X_KEY)),
        ),
        part(1006, "KeyFrameDouble"),
        set_prop(1006, "KeyFrameDouble", "frame", CommandValue::Unsigned(0)),
        set_prop(1006, "KeyFrameDouble", "value", CommandValue::Number(0.0)),
        set_prop(
            1006,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1007, "KeyFrameDouble"),
        set_prop(1007, "KeyFrameDouble", "frame", CommandValue::Unsigned(60)),
        set_prop(1007, "KeyFrameDouble", "value", CommandValue::Number(100.0)),
        set_prop(
            1007,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1008, "KeyedObject"),
        set_prop(1008, "KeyedObject", "objectId", CommandValue::Unsigned(1)),
        part(1009, "KeyedProperty"),
        set_prop(
            1009,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(OPACITY_KEY)),
        ),
        part(1010, "KeyFrameDouble"),
        set_prop(1010, "KeyFrameDouble", "frame", CommandValue::Unsigned(0)),
        set_prop(1010, "KeyFrameDouble", "value", CommandValue::Number(0.2)),
        set_prop(
            1010,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1011, "KeyFrameDouble"),
        set_prop(1011, "KeyFrameDouble", "frame", CommandValue::Unsigned(60)),
        set_prop(1011, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
        set_prop(
            1011,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(1012, "AnimationFollow"),
        set_prop(1012, "AnimationFollow", "axis", CommandValue::Unsigned(0)),
        set_prop(
            1012,
            "AnimationFollow",
            "rangeUnit",
            CommandValue::Unsigned(0),
        ),
        set_prop(
            1012,
            "AnimationFollow",
            "rangeStart",
            CommandValue::Number(0.0),
        ),
        set_prop(
            1012,
            "AnimationFollow",
            "rangeEnd",
            CommandValue::Number(200.0),
        ),
    ];
    start_cmd.push(Command::PlayFollow {
        motion: 2000,
        definition: ObjectRef::Id(1000),
        targets: vec![
            Some(ObjectRef::Loaded(TARGET_A_ID)),
            Some(ObjectRef::Loaded(TARGET_B_ID)),
        ],
        source: Some(ObjectRef::Loaded(SCROLL_ID)),
    });
    by_cmd.apply(&start_cmd).expect("command follow starts");

    let f_scroll = by_file.loaded(SCROLL_ID as usize);
    let c_scroll = by_cmd.loaded(SCROLL_ID as usize);
    let f_a = by_file.loaded(TARGET_A_ID as usize);
    let c_a = by_cmd.loaded(TARGET_A_ID as usize);
    let f_b = by_file.loaded(TARGET_B_ID as usize);
    let c_b = by_cmd.loaded(TARGET_B_ID as usize);

    // Lay out and scroll to 50% (opacity 0.6, x 50.0).
    by_file.frame(0.0);
    by_cmd.frame(0.0);
    set_scroll(&by_file, &f_scroll, 0.0, -100.0);
    set_scroll(&by_cmd, &c_scroll, 0.0, -100.0);
    let _ = (by_file.frame(0.0), by_cmd.frame(0.0));
    for (label, a, b) in [("scene-file", &f_a, &f_b), ("command", &c_a, &c_b)] {
        approx(
            read_double(a, OPACITY_KEY),
            0.6,
            &format!("{label} pre a.opacity"),
        );
        approx(read_double(a, X_KEY), 50.0, &format!("{label} pre a.x"));
        approx(
            read_double(b, OPACITY_KEY),
            0.6,
            &format!("{label} pre b.opacity"),
        );
    }

    // Drop target_a with an opacity fade exit (1.0 -> 0.0 over 1.0s); exit does
    // not key x and does not touch target_b.
    let mut exit_batch = super::motions::fade(3000, 0, &[0]);
    exit_batch.push(Command::Drop {
        element: ObjectRef::Loaded(TARGET_A_ID),
        exit: Some((
            ObjectRef::Id(3000),
            vec![Some(ObjectRef::Loaded(TARGET_A_ID))],
        )),
    });
    by_file.apply(&exit_batch).expect("scene-file exit starts");
    by_cmd.apply(&exit_batch).expect("command exit starts");

    let check = |step: &str, elapsed: f32, a_opacity: f32, a_x: f32, b_opacity: f32| {
        let f_snap = Snapshot::of(&by_file.root, by_file.frame(elapsed));
        let c_snap = Snapshot::of(&by_cmd.root, by_cmd.frame(elapsed));
        assert_eq!(
            f_snap.stream, c_snap.stream,
            "{step}: scene-file vs command stream"
        );
        for (label, a, b) in [("scene-file", &f_a, &f_b), ("command", &c_a, &c_b)] {
            approx(
                read_double(a, OPACITY_KEY),
                a_opacity,
                &format!("{label} {step}: leaving a.opacity owned by exit"),
            );
            approx(
                read_double(a, X_KEY),
                a_x,
                &format!("{label} {step}: leaving a.x keeps following"),
            );
            approx(
                read_double(b, OPACITY_KEY),
                b_opacity,
                &format!("{label} {step}: non-leaving b.opacity unaffected"),
            );
        }
    };

    check("exit start (t=0.00)", 0.0, 1.0, 50.0, 0.6);
    check("exit quarter (t=0.25)", 0.25, 0.75, 50.0, 0.6);

    // Move scroll to 75% mid-exit: a.x and b.opacity follow live while a.opacity
    // stays on the exit's fade curve.
    set_scroll(&by_file, &f_scroll, 0.0, -150.0);
    set_scroll(&by_cmd, &c_scroll, 0.0, -150.0);
    check("exit half after scroll (t=0.50)", 0.25, 0.5, 75.0, 0.8);
    check("exit three-quarter (t=0.75)", 0.25, 0.25, 75.0, 0.8);

    // Finish exit and drop target_a; target_b continues following unaffected.
    let _ = (by_file.frame(0.3), by_cmd.frame(0.3));
    let _ = (by_file.frame(0.0), by_cmd.frame(0.0));
    assert!(
        !f_a.is_alive() && !c_a.is_alive(),
        "target_a dropped after exit"
    );
    set_scroll(&by_file, &f_scroll, 0.0, -200.0);
    set_scroll(&by_cmd, &c_scroll, 0.0, -200.0);
    let _ = (by_file.frame(0.0), by_cmd.frame(0.0));
    approx(
        read_double(&f_b, OPACITY_KEY),
        1.0,
        "scene-file post b.opacity",
    );
    approx(
        read_double(&c_b, OPACITY_KEY),
        1.0,
        "command post b.opacity",
    );
}
