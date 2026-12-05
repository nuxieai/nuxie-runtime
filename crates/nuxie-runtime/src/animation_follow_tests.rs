//! Tests for `AnimationFollow` (UNIV-7604): source sampling, progress mapping,
//! and the scene-file route on CSS-mode and non-CSS-mode files.
use super::*;
use crate::live_move_fixture::{V, obj, paint_header};
use crate::source::{
    artboard::Artboard, constraints::scrolling::scroll_constraint::ScrollConstraint,
    generated::core_registry::CoreRegistry,
};
use crate::{File, RuntimeArtboardInstanceHandle, RuntimeFactoryHandle, RuntimeFileHandle};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

const OPACITY_KEY: u16 = 18;
const X_KEY: u16 = 13;
const DISPLAY_KEY: u16 = 61000;
const VISIBILITY_KEY: u16 = 61109;

struct LoadedScene {
    factory: PersistentFactory<RecordingFactory>,
    _file: RuntimeFileHandle,
    instance: RuntimeArtboardInstanceHandle,
}

impl LoadedScene {
    fn load(bytes: &[u8]) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("scene imports");
        let instance = file.with_file(File::artboard_default).expect("artboard");
        Self {
            factory,
            _file: file,
            instance,
        }
    }

    fn object(&self, index: usize) -> CoreHandle {
        self.instance
            .core_handle()
            .with_downcast::<Artboard, _>(|a| a.resolve_handle(index as u32))
            .flatten()
            .unwrap_or_else(|| panic!("object at {index}"))
    }

    fn advance(&self, seconds: f32) -> bool {
        self.instance.advance_default(seconds)
    }

    fn draw(&self) -> String {
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.instance.draw(&mut renderer);
        self.factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned()
    }
}

fn read_double(handle: &CoreHandle, key: u16) -> f32 {
    CoreRegistry::get_double_handle(handle, i32::from(key)).expect("double property")
}

fn set_scroll(scroll: &CoreHandle, x: f32, y: f32) {
    scroll.with_downcast_mut::<ScrollConstraint, _>(|s| {
        s.set_offset_x(x);
        s.set_offset_y(y);
    });
}

/// Specification for one `AnimationFollow` record in a scene-file fixture.
struct FollowSpec {
    animation_id: u32,
    source_id: u32,
    axis: u32,
    range_unit: u32,
    range_start: f32,
    range_end: f32,
}

/// Build a CSS-mode scene with:
/// - Artboard 0 (200x200), LayoutCssStyle 1, LayoutComponentStyle 2
/// - Scroll viewport "view" (3), style (4), css (5): 100x100
/// - Scroll content "content" (6), style (7), css (8): 300x300 (so travel = 200 on both axes when unconstrained=false)
/// - ScrollConstraint (9) on content (6) with `directionValue` (0 = horizontal, 1 = vertical, 2 = both)
/// - Follower box "target_a" (10), style (11), css (12): 40x40
/// - Follower box "target_b" (13), style (14), css (15): 40x40
/// Followed by `follows` records (attached to Artboard 0) and `animations`.
struct ScrollSceneOpts {
    scroll_direction: u32,
    content_w: f32,
    content_h: f32,
    loop_value: u32,
    work_area: Option<(u32, u32)>,
}

impl Default for ScrollSceneOpts {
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

const VIEW_CSS_ID: usize = 5;
const SCROLL_ID: usize = 9;
const TARGET_A_ID: usize = 10;
const TARGET_B_ID: usize = 13;

fn build_css_scroll_scene(
    opts: &ScrollSceneOpts,
    follows: &[FollowSpec],
    extra_anim: bool,
) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("follow_scene")),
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

    // Viewport 3 (100x100)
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

    // Content 6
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
            ("width", F(opts.content_w)),
            ("heightKind", U(1)),
            ("height", F(opts.content_h)),
        ],
    ); // 8

    // ScrollConstraint 9
    obj(
        &mut b,
        "ScrollConstraint",
        &[
            ("parentId", U(6)),
            ("directionValue", U(opts.scroll_direction.into())),
        ],
    ); // 9

    // Follower A (10)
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
            ("widthKind", U(1)),
            ("width", F(40.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 12

    // Follower B (13)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("target_b")),
            ("parentId", U(0)),
            ("styleId", U(14)),
        ],
    ); // 13
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(13))]); // 14
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(13)),
            ("widthKind", U(1)),
            ("width", F(40.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    ); // 15

    // AnimationFollow records attached to Artboard (parentId = 0)
    for f in follows {
        obj(
            &mut b,
            "AnimationFollow",
            &[
                ("parentId", U(0)),
                ("animationId", U(f.animation_id.into())),
                ("sourceId", U(f.source_id.into())),
                ("axis", U(f.axis.into())),
                ("rangeUnit", U(f.range_unit.into())),
                ("rangeStart", F(f.range_start)),
                ("rangeEnd", F(f.range_end)),
            ],
        );
    }

    // Animation 0: keys target_a.opacity from 0.2 (frame 0) to 1.0 (frame 60)
    // and target_b.x from 0.0 (frame 0) to 80.0 (frame 60).
    let mut anim_props = vec![
        ("name", S("follow_anim")),
        ("fps", U(60)),
        ("duration", U(60)),
        ("loopValue", U(opts.loop_value.into())),
    ];
    if let Some((ws, we)) = opts.work_area {
        anim_props.push(("enableWorkArea", B(true)));
        anim_props.push(("workStart", U(ws.into())));
        anim_props.push(("workEnd", U(we.into())));
    }
    obj(&mut b, "LinearAnimation", &anim_props);
    obj(
        &mut b,
        "KeyedObject",
        &[("objectId", U(TARGET_A_ID as u64))],
    );
    obj(
        &mut b,
        "KeyedProperty",
        &[("propertyKey", U(OPACITY_KEY.into()))],
    );
    obj(
        &mut b,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("interpolationType", U(1)),
            ("value", F(0.2)),
        ],
    );
    obj(
        &mut b,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("interpolationType", U(1)),
            ("value", F(1.0)),
        ],
    );
    obj(
        &mut b,
        "KeyedObject",
        &[("objectId", U(TARGET_B_ID as u64))],
    );
    obj(&mut b, "KeyedProperty", &[("propertyKey", U(X_KEY.into()))]);
    obj(
        &mut b,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("interpolationType", U(1)),
            ("value", F(0.0)),
        ],
    );
    obj(
        &mut b,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("interpolationType", U(1)),
            ("value", F(80.0)),
        ],
    );

    if extra_anim {
        // Animation 1: keys target_b.opacity from 1.0 (frame 0) to 0.0 (frame 60).
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S("follow_anim_2")),
                ("fps", U(60)),
                ("duration", U(60)),
                ("loopValue", U(0)),
            ],
        );
        obj(
            &mut b,
            "KeyedObject",
            &[("objectId", U(TARGET_B_ID as u64))],
        );
        obj(
            &mut b,
            "KeyedProperty",
            &[("propertyKey", U(OPACITY_KEY.into()))],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(0)),
                ("interpolationType", U(1)),
                ("value", F(1.0)),
            ],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(60)),
                ("interpolationType", U(1)),
                ("value", F(0.0)),
            ],
        );
    }

    b
}

/// Apply Animation 0 directly at `time` on a fresh copy of `bytes` without
/// advancing follow links, as the oracle value for the mapped time.
fn oracle_values_at(bytes: &[u8], time: f32) -> (f32, f32) {
    let scene = LoadedScene::load(bytes);
    let mut anim = scene.instance.animation_at(0).expect("animation 0");
    anim.set_time(time);
    anim.apply(1.0);
    (
        read_double(&scene.object(TARGET_A_ID), OPACITY_KEY),
        read_double(&scene.object(TARGET_B_ID), X_KEY),
    )
}

#[test]
fn scroll_y_and_x_points_and_fraction_match_animation_at_mapped_time() {
    for (axis, scroll_direction, content_w, content_h) in [
        (0u32, 1u32, 100.0, 300.0), // y axis, travel = 200
        (1u32, 0u32, 300.0, 100.0), // x axis, travel = 200
    ] {
        for (range_unit, range_start, range_end, positions) in [
            // Points range [20, 120] (length 100): before start, start, middle, end, past end
            (
                0u32,
                20.0f32,
                120.0f32,
                [-10.0f32, 0.0, 20.0, 70.0, 120.0, 180.0],
            ),
            // Fraction range [0.2, 0.8] on travel=200 (positions 40..160)
            (
                1u32,
                0.2f32,
                0.8f32,
                [-20.0f32, 0.0, 40.0, 100.0, 160.0, 200.0],
            ),
        ] {
            let opts = ScrollSceneOpts {
                scroll_direction,
                content_w,
                content_h,
                ..ScrollSceneOpts::default()
            };
            let bytes = build_css_scroll_scene(
                &opts,
                &[FollowSpec {
                    animation_id: 0,
                    source_id: SCROLL_ID as u32,
                    axis,
                    range_unit,
                    range_start,
                    range_end,
                }],
                false,
            );
            let scene = LoadedScene::load(&bytes);
            // First advance runs layout so ScrollConstraint knows viewport and content sizes.
            scene.advance(0.0);
            let scroll = scene.object(SCROLL_ID);
            let target_a = scene.object(TARGET_A_ID);
            let target_b = scene.object(TARGET_B_ID);

            for pos in positions {
                let offset = -pos;
                if axis == 0 {
                    set_scroll(&scroll, 0.0, offset);
                } else {
                    set_scroll(&scroll, offset, 0.0);
                }
                scene.advance(0.0);

                // Compute expected clamped scroll position (clamped physics stays in [0, 200]).
                let clamped_pos = pos.clamp(0.0, 200.0);
                let value = if range_unit == 0 {
                    clamped_pos
                } else {
                    clamped_pos / 200.0
                };
                let expected_progress =
                    ((value - range_start) / (range_end - range_start)).clamp(0.0, 1.0);
                let (want_opacity, want_x) = oracle_values_at(&bytes, expected_progress);
                let got_opacity = read_double(&target_a, OPACITY_KEY);
                let got_x = read_double(&target_b, X_KEY);
                assert!(
                    (got_opacity - want_opacity).abs() < 1e-5,
                    "axis={axis} unit={range_unit} pos={pos}: opacity got {got_opacity} want {want_opacity}"
                );
                assert!(
                    (got_x - want_x).abs() < 1e-4,
                    "axis={axis} unit={range_unit} pos={pos}: x got {got_x} want {want_x}"
                );
            }
        }
    }
}

#[test]
fn reversed_range_work_area_and_ignored_loop_value() {
    let opts = ScrollSceneOpts {
        scroll_direction: 1,
        content_w: 100.0,
        content_h: 300.0,
        loop_value: 1,             // Loop::Loop must be ignored by follow
        work_area: Some((12, 48)), // [0.2s, 0.8s]
    };
    let bytes = build_css_scroll_scene(
        &opts,
        &[FollowSpec {
            animation_id: 0,
            source_id: SCROLL_ID as u32,
            axis: 0,
            range_unit: 0,
            range_start: 100.0,
            range_end: 0.0, // reversed range
        }],
        false,
    );
    let scene = LoadedScene::load(&bytes);
    scene.advance(0.0);
    let scroll = scene.object(SCROLL_ID);
    let target_a = scene.object(TARGET_A_ID);

    // At pos=0: value=0, progress=(0-100)/(0-100)=1.0 -> time=0.8s
    let (want_end, _) = oracle_values_at(&bytes, 0.8);
    assert!((read_double(&target_a, OPACITY_KEY) - want_end).abs() < 1e-5);

    // At pos=50: progress=0.5 -> time=0.5s
    set_scroll(&scroll, 0.0, -50.0);
    scene.advance(0.0);
    let (want_mid, _) = oracle_values_at(&bytes, 0.5);
    assert!((read_double(&target_a, OPACITY_KEY) - want_mid).abs() < 1e-5);

    // At pos=150 (past rangeEnd=0 on the low side): progress=0.0 -> time=0.2s (clamped, no loop)
    set_scroll(&scroll, 0.0, -150.0);
    scene.advance(0.0);
    let (want_start, _) = oracle_values_at(&bytes, 0.2);
    assert!((read_double(&target_a, OPACITY_KEY) - want_start).abs() < 1e-5);
}

#[test]
fn unconnected_unconstrained_and_zero_travel_apply_start_of_range() {
    // 1. Unconnected sourceId = u32::MAX
    let opts = ScrollSceneOpts::default();
    let bytes = build_css_scroll_scene(
        &opts,
        &[FollowSpec {
            animation_id: 0,
            source_id: u32::MAX,
            axis: 0,
            range_unit: 0,
            range_start: 0.0,
            range_end: 100.0,
        }],
        false,
    );
    let scene = LoadedScene::load(&bytes);
    scene.advance(0.0);
    assert!((read_double(&scene.object(TARGET_A_ID), OPACITY_KEY) - 0.2).abs() < 1e-5);

    // 2. Unconstrained axis: vertical-only scroll queried on x (axis = 1)
    let bytes = build_css_scroll_scene(
        &opts,
        &[FollowSpec {
            animation_id: 0,
            source_id: SCROLL_ID as u32,
            axis: 1,
            range_unit: 0,
            range_start: 0.0,
            range_end: 100.0,
        }],
        false,
    );
    let scene = LoadedScene::load(&bytes);
    scene.advance(0.0);
    set_scroll(&scene.object(SCROLL_ID), -50.0, -50.0);
    scene.advance(0.0);
    assert!((read_double(&scene.object(TARGET_A_ID), OPACITY_KEY) - 0.2).abs() < 1e-5);

    // 3. Zero travel with fraction range: content fits viewport (100x100)
    let zero_opts = ScrollSceneOpts {
        scroll_direction: 1,
        content_w: 100.0,
        content_h: 100.0,
        ..ScrollSceneOpts::default()
    };
    let bytes = build_css_scroll_scene(
        &zero_opts,
        &[FollowSpec {
            animation_id: 0,
            source_id: SCROLL_ID as u32,
            axis: 0,
            range_unit: 1,
            range_start: 0.0,
            range_end: 1.0,
        }],
        false,
    );
    let scene = LoadedScene::load(&bytes);
    scene.advance(0.0);
    let opacity = read_double(&scene.object(TARGET_A_ID), OPACITY_KEY);
    assert!(opacity.is_finite() && (opacity - 0.2).abs() < 1e-5);
}

#[test]
fn collapsed_source_jumps_to_start_and_visibility_hidden_still_answers() {
    let opts = ScrollSceneOpts::default();
    let bytes = build_css_scroll_scene(
        &opts,
        &[FollowSpec {
            animation_id: 0,
            source_id: SCROLL_ID as u32,
            axis: 0,
            range_unit: 0,
            range_start: 0.0,
            range_end: 100.0,
        }],
        false,
    );
    let scene = LoadedScene::load(&bytes);
    scene.advance(0.0);
    let scroll = scene.object(SCROLL_ID);
    let target_a = scene.object(TARGET_A_ID);
    let view_css = scene.object(VIEW_CSS_ID);

    // Scroll to midpoint: opacity = 0.6.
    set_scroll(&scroll, 0.0, -50.0);
    scene.advance(0.0);
    assert!((read_double(&target_a, OPACITY_KEY) - 0.6).abs() < 1e-5);

    // visibility: hidden (1) does NOT collapse; source still answers.
    CoreRegistry::set_uint_handle(&view_css, i32::from(VISIBILITY_KEY), 1);
    scene.advance(0.0);
    assert!((read_double(&target_a, OPACITY_KEY) - 0.6).abs() < 1e-5);

    // display: none (3) collapses viewport and its child ScrollConstraint -> jumps to start (0.2).
    CoreRegistry::set_uint_handle(&view_css, i32::from(DISPLAY_KEY), 3);
    scene.advance(0.0);
    assert!(
        scroll.with(|o| o.component_is_collapsed()).unwrap_or(false),
        "scroll constraint is collapsed under display: none"
    );
    assert!(
        (read_double(&target_a, OPACITY_KEY) - 0.2).abs() < 1e-5,
        "collapsed source jumps to progress 0"
    );

    // Uncollapse (display: block = 0): scroll uncollapses immediately; the first
    // advance restores layout extent from 0 to 200 (spec 5.9: follow samples
    // before the update pass), and the settle advance resumes live mapping.
    CoreRegistry::set_uint_handle(&view_css, i32::from(DISPLAY_KEY), 0);
    assert!(
        !scroll.with(|o| o.component_is_collapsed()).unwrap_or(true),
        "scroll constraint uncollapses immediately when display leaves none"
    );
    scene.advance(0.0);
    scene.advance(0.0);
    assert!(
        (read_double(&target_a, OPACITY_KEY) - 0.6).abs() < 1e-5,
        "uncollapsed source resumes live mapping"
    );
}

#[test]
fn several_followers_on_one_source_and_clock_stays_idle() {
    let opts = ScrollSceneOpts::default();
    let bytes = build_css_scroll_scene(
        &opts,
        &[
            FollowSpec {
                animation_id: 0,
                source_id: SCROLL_ID as u32,
                axis: 0,
                range_unit: 0,
                range_start: 0.0,
                range_end: 200.0,
            },
            FollowSpec {
                animation_id: 1,
                source_id: SCROLL_ID as u32,
                axis: 0,
                range_unit: 0,
                range_start: 0.0,
                range_end: 100.0,
            },
        ],
        true,
    );
    let scene = LoadedScene::load(&bytes);
    scene.advance(0.0);
    let scroll = scene.object(SCROLL_ID);
    let target_a = scene.object(TARGET_A_ID);
    let target_b = scene.object(TARGET_B_ID);

    // Scroll to 50: anim 0 progress = 0.25 (opacity 0.4, target_b.x = 20);
    // anim 1 progress = 0.5 (target_b.opacity = 0.5).
    set_scroll(&scroll, 0.0, -50.0);
    scene.advance(0.0);
    assert!((read_double(&target_a, OPACITY_KEY) - 0.4).abs() < 1e-5);
    assert!((read_double(&target_b, X_KEY) - 20.0).abs() < 1e-4);
    assert!((read_double(&target_b, OPACITY_KEY) - 0.5).abs() < 1e-5);

    // Advancing elapsed time while scroll is still moves nothing and asks for no frames.
    let updated = scene.advance(0.5);
    assert!(!updated, "follow at rest asks for no frames");
    assert!(!Artboard::has_playing_motions(
        &scene.instance.core_handle()
    ));
    assert!((read_double(&target_a, OPACITY_KEY) - 0.4).abs() < 1e-5);
    assert!((read_double(&target_b, X_KEY) - 20.0).abs() < 1e-4);
    assert!((read_double(&target_b, OPACITY_KEY) - 0.5).abs() < 1e-5);
}

#[test]
fn non_css_file_carrying_animation_follow_plays_identical_to_without_it() {
    fn build_non_css(with_follow: bool) -> Vec<u8> {
        use V::*;
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("rive_like")),
                ("width", F(200.0)),
                ("height", F(200.0)),
                ("styleId", U(1)),
            ],
        ); // 0
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S("box")),
                ("parentId", U(0)),
                ("width", F(100.0)),
                ("height", F(100.0)),
                ("styleId", U(3)),
            ],
        ); // 2
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(2))]); // 3
        obj(&mut b, "Fill", &[("parentId", U(2))]); // 4
        obj(
            &mut b,
            "SolidColor",
            &[("parentId", U(4)), ("colorValue", Color(0xffff0000))],
        ); // 5
        if with_follow {
            obj(
                &mut b,
                "AnimationFollow",
                &[
                    ("parentId", U(0)),
                    ("animationId", U(0)),
                    ("sourceId", U(u32::MAX.into())),
                    ("axis", U(0)),
                    ("rangeUnit", U(0)),
                    ("rangeStart", F(0.0)),
                    ("rangeEnd", F(100.0)),
                ],
            );
        }
        // Animation 0 would set box opacity to 0.1 at t=0 if followed,
        // whereas box default opacity is 1.0.
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S("anim")),
                ("fps", U(60)),
                ("duration", U(60)),
                ("loopValue", U(0)),
            ],
        );
        obj(&mut b, "KeyedObject", &[("objectId", U(2))]);
        obj(
            &mut b,
            "KeyedProperty",
            &[("propertyKey", U(OPACITY_KEY.into()))],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(0)),
                ("interpolationType", U(1)),
                ("value", F(0.1)),
            ],
        );
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(60)),
                ("interpolationType", U(1)),
                ("value", F(0.9)),
            ],
        );
        b
    }

    let without = LoadedScene::load(&build_non_css(false));
    let with = LoadedScene::load(&build_non_css(true));
    assert!(
        !with
            .instance
            .core_handle()
            .with_downcast::<Artboard, _>(|a| a.base.base.is_css_mode())
            .unwrap()
    );
    for dt in [0.0, 1.0 / 60.0, 0.25] {
        assert_eq!(with.advance(dt), without.advance(dt));
        assert_eq!(with.draw(), without.draw());
        assert_eq!(
            read_double(&with.object(2), OPACITY_KEY),
            read_double(&without.object(2), OPACITY_KEY)
        );
        assert_eq!(read_double(&with.object(2), OPACITY_KEY), 1.0);
    }
}

#[test]
fn degenerate_scene_file_follow_never_refuses_or_produces_nan() {
    let opts = ScrollSceneOpts::default();
    let bytes = build_css_scroll_scene(
        &opts,
        &[
            FollowSpec {
                animation_id: 0,
                source_id: SCROLL_ID as u32,
                axis: 9,
                range_unit: 9,
                range_start: 10.0,
                range_end: 10.0,
            },
            FollowSpec {
                animation_id: 99, // missing animation
                source_id: SCROLL_ID as u32,
                axis: 0,
                range_unit: 0,
                range_start: 0.0,
                range_end: 100.0,
            },
        ],
        false,
    );
    let scene = LoadedScene::load(&bytes);
    scene.advance(0.0);
    let opacity = read_double(&scene.object(TARGET_A_ID), OPACITY_KEY);
    assert!(opacity.is_finite() && (opacity - 0.2).abs() < 1e-5);
}
