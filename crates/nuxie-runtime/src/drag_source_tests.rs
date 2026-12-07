//! Acceptance tests for `DragSource` (UNIV-7983): held translate curve, swipe
//! reporting and unarmed directions, spring-back via `PropertyTransition`,
//! cancel/exit, scroll arbitration (cross-axis and same-axis), drag-driven
//! `AnimationFollow` (points, fraction, spring-back, collapse, visibility,
//! leaving, drop, rebind), scene-file vs command-route oracle, non-CSS
//! isolation, refusals by name, and command buffer round trip.
use super::*;
use crate::animation_follow::{FollowAxis, FollowSample, sample_follow_source};
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::{
    artboard::{BatchProblem, Command, CommandValue, ObjectRef},
    constraints::scrolling::scroll_constraint::ScrollConstraint,
    generated::{core_registry::CoreRegistry, node_base::NodeBase},
};
use crate::page_player::{
    DriverFault, DriverRound, HostDriver, Output, PagePlayer, Playback, Pointer, PointerKind,
    SceneObject, SceneWriter, Step,
    command_buffer::{decode_commands, encode_commands},
    scene_object_handle,
};
use crate::{ArtboardInstance, File, RuntimeFactoryHandle, RuntimeFileHandle};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

const OPACITY_KEY: u16 = 18;
const X_KEY: u16 = NodeBase::X_PROPERTY_KEY;
const Y_KEY: u16 = NodeBase::Y_PROPERTY_KEY;
const DISPLAY_KEY: u16 = 61000;
const DISPLAY_NONE: u32 = 3;
const VISIBILITY_KEY: u16 = 61109;

fn kind_key(name: &str) -> u16 {
    nuxie_schema::definition_by_name(name)
        .unwrap_or_else(|| panic!("unknown schema kind {name}"))
        .type_key
        .int
}

fn prop_key(kind: &str, name: &str) -> u16 {
    let mut current = Some(kind);
    while let Some(def_name) = current {
        let def = nuxie_schema::definition_by_name(def_name)
            .unwrap_or_else(|| panic!("unknown schema kind {def_name}"));
        if let Some(prop) = def.properties.iter().find(|p| p.name == name) {
            return prop.key.int;
        }
        current = def.runtime_parent;
    }
    panic!("unknown property {kind}.{name}");
}

struct DragFixture {
    _file: RuntimeFileHandle,
    _factory: PersistentFactory<RecordingFactory>,
    player: PagePlayer,
    artboard: ArtboardInstance,
    playback: Playback,
}

impl DragFixture {
    fn from_bytes(bytes: &[u8]) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import drag fixture");
        let native_ab = file
            .with_file(File::artboard_default)
            .expect("default artboard");
        let mut artboard = ArtboardInstance::from_native_handle(file.clone(), 0, native_ab);
        let machine = artboard
            .state_machine_instance(0)
            .expect("default state machine");
        let mut fixture = Self {
            _file: file,
            _factory: factory,
            player: PagePlayer::default(),
            artboard,
            playback: Playback::StateMachine(Box::new(machine)),
        };
        fixture.step(0.0, &[]);
        fixture
    }

    fn step(&mut self, elapsed_seconds: f32, pointers: &[Pointer]) -> Output {
        let prepared = Step {
            elapsed_seconds,
            pointers: pointers.to_vec(),
            ..Step::default()
        };
        let mut pending = self
            .player
            .operation(
                &mut self.artboard,
                &mut self.playback,
                prepared,
                None,
                &[],
                None,
                None,
                false,
                None,
                |_| (),
            )
            .expect("player step succeeds");
        let output = pending.output.take().expect("step output");
        pending.commit();
        output
    }

    fn apply_commands(&mut self, commands: &[Command]) -> Result<(), BatchProblem> {
        self.artboard
            .native_handle()
            .apply_commands(commands)
            .map(|_| ())
            .map_err(|err| err.problem)
    }

    fn run_driver_once<F: FnOnce(&mut SceneWriter<'_>) + 'static>(&mut self, action: F) -> Output {
        struct OnceDriver<F>(Option<F>);
        impl<F: FnOnce(&mut SceneWriter<'_>)> HostDriver for OnceDriver<F> {
            fn drive(
                &mut self,
                _round: DriverRound<'_>,
                scene: &mut SceneWriter<'_>,
            ) -> Result<(), DriverFault> {
                if let Some(f) = self.0.take() {
                    f(scene);
                }
                Ok(())
            }
        }
        self.player
            .set_driver(Some(Box::new(OnceDriver(Some(action)))))
            .expect("set driver");
        let out = self.step(0.0, &[]);
        self.player.set_driver(None).expect("clear driver");
        out
    }

    fn object_at(&self, index: usize) -> CoreHandle {
        self.artboard
            .native_handle()
            .with_artboard(|ab| ab.objects()[index].clone().expect("object slot"))
    }

    fn command_object(&self, id: u64) -> CoreHandle {
        self.artboard
            .native_handle()
            .command_object(id)
            .expect("command object")
    }

    fn world_translation(&self, handle: &CoreHandle) -> Vec2D {
        handle
            .with(|o| {
                let layout = o.as_layout_component().expect("LayoutComponent");
                let wt = layout.shape_world_transform();
                Vec2D::new(wt.tx(), wt.ty())
            })
            .expect("live handle")
    }

    fn authored_xy(&self, handle: &CoreHandle) -> (f32, f32) {
        handle
            .with(|o| {
                let layout = o.as_layout_component().expect("LayoutComponent");
                (layout.x(), layout.y())
            })
            .expect("live handle")
    }

    fn drag_offset(&self, handle: &CoreHandle) -> Vec2D {
        handle
            .with(|o| {
                o.as_layout_component()
                    .expect("LayoutComponent")
                    .drag_offset()
            })
            .expect("live handle")
    }

    fn opacity(&self, handle: &CoreHandle) -> f32 {
        handle
            .with_mut(|o| CoreRegistry::get_double(o, i32::from(OPACITY_KEY)))
            .expect("live handle")
    }

    fn displacement(&self, drag_handle: &CoreHandle) -> f32 {
        drag_handle
            .with_downcast::<DragSource, _>(DragSource::displacement)
            .expect("live DragSource")
    }
}

fn ptr(kind: PointerKind, x: f32, y: f32, pointer_id: i32, timestamp_seconds: f32) -> Pointer {
    Pointer {
        kind,
        x,
        y,
        pointer_id,
        timestamp_seconds,
    }
}

fn approx(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

#[derive(Clone, Copy)]
struct DragSceneConfig {
    axis: u32,
    armed_positive: bool,
    armed_negative: bool,
    travel: f32,
    transition_duration: Option<f32>,
    transition_reducible: bool,
    spring_transition: bool,
    with_follow: bool,
    follow_axis: u32,
    follow_range_unit: u32,
    follow_range_start: f32,
    follow_range_end: f32,
    css_mode: bool,
}

impl Default for DragSceneConfig {
    fn default() -> Self {
        Self {
            axis: 1, // X
            armed_positive: true,
            armed_negative: true,
            travel: 100.0,
            transition_duration: None,
            transition_reducible: false,
            spring_transition: false,
            with_follow: false,
            follow_axis: 1,
            follow_range_unit: 0,
            follow_range_start: 0.0,
            follow_range_end: 100.0,
            css_mode: true,
        }
    }
}

/// Fixed object indices in `build_drag_scene`:
/// - 0: Artboard (400x400)
/// - 1: LayoutCssStyle (when css_mode) or empty Node
/// - 2: LayoutComponentStyle (artboard)
/// - 3: LayoutComponent "card" (100x100)
/// - 4: LayoutComponentStyle (card)
/// - 5: LayoutCssStyle (card, when css_mode) or Node
/// - 6: DragSource (child of card 3)
/// - 7: LayoutComponent "follower" (40x40)
/// - 8: LayoutComponentStyle (follower)
/// - 9: LayoutCssStyle (follower, when css_mode) or Node
const CARD_IDX: usize = 3;
const CARD_CSS_IDX: usize = 5;
const DRAG_IDX: usize = 6;
const FOLLOWER_IDX: usize = 7;

fn build_drag_scene(cfg: DragSceneConfig) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("drag_page")),
            ("width", F(400.0)),
            ("height", F(400.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    if cfg.css_mode {
        obj(
            &mut b,
            "LayoutCssStyle",
            &[("parentId", U(0)), ("display", U(1))],
        ); // 1
    } else {
        obj(&mut b, "Node", &[("parentId", U(0))]); // 1
    }
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    // Card (3..=6)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("card")),
            ("parentId", U(0)),
            ("styleId", U(4)),
            ("width", F(100.0)),
            ("height", F(100.0)),
        ],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    if cfg.css_mode {
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(3)),
                ("flexShrink", F(0.0)),
                ("widthKind", U(1)),
                ("width", F(100.0)),
                ("heightKind", U(1)),
                ("height", F(100.0)),
            ],
        ); // 5
    } else {
        obj(&mut b, "Node", &[("parentId", U(3))]); // 5
    }
    obj(
        &mut b,
        "DragSource",
        &[
            ("parentId", U(3)),
            ("axis", U(u64::from(cfg.axis))),
            ("armedPositive", B(cfg.armed_positive)),
            ("armedNegative", B(cfg.armed_negative)),
            ("travel", F(cfg.travel)),
        ],
    ); // 6

    // Follower (7..=9)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("follower")),
            ("parentId", U(0)),
            ("styleId", U(8)),
            ("width", F(40.0)),
            ("height", F(40.0)),
        ],
    ); // 7
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(7))]); // 8
    if cfg.css_mode {
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(7)),
                ("flexShrink", F(0.0)),
                ("widthKind", U(1)),
                ("width", F(40.0)),
                ("heightKind", U(1)),
                ("height", F(40.0)),
            ],
        ); // 9
    } else {
        obj(&mut b, "Node", &[("parentId", U(7))]); // 9
    }

    let mut next_id = 10u64;
    if let Some(duration) = cfg.transition_duration {
        let key = if cfg.axis == 1 { X_KEY } else { Y_KEY };
        if cfg.spring_transition {
            let interp_id = next_id;
            next_id += 1;
            obj(
                &mut b,
                "SpringInterpolator",
                &[
                    ("stiffness", F(200.0)),
                    ("damping", F(28.0)),
                    ("mass", F(1.0)),
                ],
            );
            let _ = next_id;
            obj(
                &mut b,
                "PropertyTransition",
                &[
                    ("parentId", U(3)),
                    ("propertyKey", U(u64::from(key))),
                    ("duration", F(duration)),
                    ("interpolatorId", U(interp_id)),
                    ("reducible", B(cfg.transition_reducible)),
                ],
            );
        } else {
            obj(
                &mut b,
                "PropertyTransition",
                &[
                    ("parentId", U(3)),
                    ("propertyKey", U(u64::from(key))),
                    ("duration", F(duration)),
                    ("reducible", B(cfg.transition_reducible)),
                ],
            );
        }
    }

    if cfg.with_follow {
        obj(
            &mut b,
            "AnimationFollow",
            &[
                ("parentId", U(0)),
                ("animationId", U(0)),
                ("sourceId", U(DRAG_IDX as u64)),
                ("axis", U(u64::from(cfg.follow_axis))),
                ("rangeUnit", U(u64::from(cfg.follow_range_unit))),
                ("rangeStart", F(cfg.follow_range_start)),
                ("rangeEnd", F(cfg.follow_range_end)),
            ],
        );
        // Animation 0: opacity of follower (7) from 0.0 at frame 0 to 1.0 at frame 60 (1.0s).
        obj(
            &mut b,
            "LinearAnimation",
            &[
                ("name", S("follow_opacity")),
                ("fps", U(60)),
                ("duration", U(60)),
                ("loopValue", U(0)),
            ],
        );
        obj(
            &mut b,
            "KeyedObject",
            &[("objectId", U(FOLLOWER_IDX as u64))],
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
                ("value", F(0.0)),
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
    }

    // Minimal empty state machine so PagePlayer dispatches pointers.
    obj(&mut b, "StateMachine", &[("name", S("main"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "ExitState", &[]);
    obj(&mut b, "AnyState", &[]);
    b
}

#[test]
fn held_translate_exact_numbers_both_directions_and_axes() {
    for (axis, is_x) in [(1u32, true), (0u32, false)] {
        for sign in [1.0f32, -1.0f32] {
            let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
                axis,
                ..Default::default()
            }));
            let card = fx.object_at(CARD_IDX);
            let drag = fx.object_at(DRAG_IDX);
            let rest_wt = fx.world_translation(&card);
            let rest_own = card
                .with(|o| o.as_layout_component().unwrap().own_transform_at_rest())
                .unwrap();

            // Press inside card at (50, 50).
            let out = fx.step(0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0)]);
            assert!(out.taken_pointers.is_empty());
            assert!(out.swipes.is_empty());

            // Below default 4-point start distance: 3.9 points does not start drag or move the box.
            let (sx, sy) = if is_x {
                (50.0 + sign * 3.9, 50.0)
            } else {
                (50.0, 50.0 + sign * 3.9)
            };
            let out = fx.step(0.016, &[ptr(PointerKind::Move, sx, sy, 1, 0.016)]);
            assert!(out.taken_pointers.is_empty());
            approx(fx.displacement(&drag), 0.0);
            assert_eq!(fx.world_translation(&card), rest_wt);

            // Exact held translate at 4, 10, 64, 100, and 200 points.
            for &(dist, expected_mag) in &[
                (4.0f32, 4.0f32),
                (10.0, 10.0),
                (64.0, 64.0),
                (100.0, 71.2),
                (200.0, 91.2),
            ] {
                let (px, py) = if is_x {
                    (50.0 + sign * dist, 50.0)
                } else {
                    (50.0, 50.0 + sign * dist)
                };
                let out = fx.step(0.016, &[ptr(PointerKind::Move, px, py, 1, 0.032)]);
                if dist == 4.0 {
                    assert_eq!(out.taken_pointers, vec![1]);
                }
                let expected = sign * expected_mag;
                approx(fx.displacement(&drag), expected);
                let wt = fx.world_translation(&card);
                if is_x {
                    approx(wt.x - rest_wt.x, expected);
                    approx(wt.y - rest_wt.y, 0.0);
                } else {
                    approx(wt.x - rest_wt.x, 0.0);
                    approx(wt.y - rest_wt.y, expected);
                }
                // Authored x/y are never mutated, and rest transform excludes drag offset.
                assert_eq!(fx.authored_xy(&card), (0.0, 0.0));
                let cur_rest = card
                    .with(|o| o.as_layout_component().unwrap().own_transform_at_rest())
                    .unwrap();
                assert_eq!(cur_rest, rest_own);
            }
        }
    }
}

#[test]
fn lift_threshold_armed_directions_and_speed_independence() {
    // 1. Lift below 64 points (even with very high velocity: 63.5 pt in 0.001s)
    //    reports nothing and returns to rest.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            armed_positive: true,
            armed_negative: true,
            ..Default::default()
        }));
        let card = fx.object_at(CARD_IDX);
        let drag = fx.object_at(DRAG_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 113.5, 50.0, 1, 0.001),
            ],
        );
        approx(fx.displacement(&drag), 63.5);
        let out = fx.step(0.001, &[ptr(PointerKind::Up, 113.5, 50.0, 1, 0.002)]);
        assert!(out.swipes.is_empty(), "lift below 64 must report nothing");
        approx(fx.displacement(&drag), 0.0);
        assert_eq!(fx.drag_offset(&card), Vec2D::default());
    }

    // 2. Lift at exact 64 and past 64 reports once with element + direction
    //    on all four directions (Right, Left, Down, Up).
    for (axis, positive, expected_dir) in [
        (1u32, true, SwipeDirection::Right),
        (1u32, false, SwipeDirection::Left),
        (0u32, true, SwipeDirection::Down),
        (0u32, false, SwipeDirection::Up),
    ] {
        for &dist in &[64.0f32, 120.0f32] {
            let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
                axis,
                armed_positive: positive,
                armed_negative: !positive,
                ..Default::default()
            }));
            let drag = fx.object_at(DRAG_IDX);
            let sign = if positive { 1.0 } else { -1.0 };
            let (px, py) = if axis == 1 {
                (50.0 + sign * dist, 50.0)
            } else {
                (50.0, 50.0 + sign * dist)
            };
            fx.step(
                0.0,
                &[
                    ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                    ptr(PointerKind::Move, px, py, 1, 0.1),
                ],
            );
            let out = fx.step(0.016, &[ptr(PointerKind::Up, px, py, 1, 0.2)]);
            assert_eq!(
                out.swipes,
                vec![SwipeReport {
                    object: ObjectRef::Loaded(CARD_IDX as u32),
                    path: Vec::new(),
                    rows: Vec::new(),
                    direction: expected_dir,
                }]
            );
            // Next step reports nothing again.
            let next = fx.step(0.016, &[]);
            assert!(next.swipes.is_empty());
            approx(fx.displacement(&drag), 0.0);
        }
    }

    // 3. Unarmed direction is not taken, does not move, and never reports on lift.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            armed_positive: true,
            armed_negative: false,
            ..Default::default()
        }));
        let drag = fx.object_at(DRAG_IDX);
        let moved = fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, -50.0, 50.0, 1, 0.05), // -100 on X
            ],
        );
        assert!(moved.taken_pointers.is_empty());
        approx(fx.displacement(&drag), 0.0);
        let out = fx.step(0.016, &[ptr(PointerKind::Up, -50.0, 50.0, 1, 0.1)]);
        assert!(out.swipes.is_empty(), "unarmed direction must never report");
        approx(fx.displacement(&drag), 0.0);
    }
}

#[test]
fn spring_back_uses_property_transition_and_returns_at_once_without_one() {
    // 1. Linear PropertyTransition (0.5s on X) springs back smoothly and settles at 0.0.
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        transition_duration: Some(0.5),
        ..Default::default()
    }));
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);
    let rest_wt = fx.world_translation(&card);

    fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05), // +100 -> 71.2
        ],
    );
    approx(fx.displacement(&drag), 71.2);

    // Lift with elapsed 0.0: reports swipe, begins transition from 71.2 to 0.0, keeps going.
    let lift = fx.step(0.0, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
    assert_eq!(lift.swipes.len(), 1);
    assert!(lift.keep_going);
    approx(fx.displacement(&drag), 71.2);

    // Quarter way (0.125s): 75% of 71.2 = 53.4.
    let q1 = fx.step(0.125, &[]);
    assert!(q1.keep_going);
    approx(fx.displacement(&drag), 53.4);
    approx(fx.world_translation(&card).x - rest_wt.x, 53.4);

    // Halfway (0.25s total): 50% of 71.2 = 35.6.
    let mid = fx.step(0.125, &[]);
    assert!(mid.keep_going);
    approx(fx.displacement(&drag), 35.6);

    // End (0.5s total): lands at exact 0.0; next idle frame settles (keep_going == false).
    fx.step(0.25, &[]);
    approx(fx.displacement(&drag), 0.0);
    approx(fx.world_translation(&card).x - rest_wt.x, 0.0);
    let settled = fx.step(0.016, &[]);
    assert!(!settled.keep_going);

    // 2. SpringInterpolator physics spring on PropertyTransition springs back to 0.0 and settles.
    let mut spring_fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        transition_duration: Some(1.0),
        spring_transition: true,
        ..Default::default()
    }));
    let sdrag = spring_fx.object_at(DRAG_IDX);
    spring_fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
        ],
    );
    let lift = spring_fx.step(0.0, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
    assert!(lift.keep_going);
    let mut settled = false;
    let mut saw_intermediate = false;
    for _ in 0..300 {
        let out = spring_fx.step(1.0 / 60.0, &[]);
        let d = spring_fx.displacement(&sdrag);
        if d > 0.1 && d < 70.0 {
            saw_intermediate = true;
        }
        if !out.keep_going {
            settled = true;
            break;
        }
    }
    assert!(
        saw_intermediate,
        "spring should pass through intermediate positions"
    );
    assert!(settled, "spring must settle");
    approx(spring_fx.displacement(&sdrag), 0.0);
}

#[test]
fn cancel_and_exit_return_to_rest_without_reporting() {
    // 1. Pointer Exit past 64pt with transition: springs back without reporting.
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        transition_duration: Some(0.4),
        ..Default::default()
    }));
    let drag = fx.object_at(DRAG_IDX);
    fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
        ],
    );
    approx(fx.displacement(&drag), 71.2);
    let exit = fx.step(0.0, &[ptr(PointerKind::Exit, 150.0, 50.0, 1, 0.1)]);
    assert!(exit.swipes.is_empty(), "pointer exit must not report swipe");
    assert!(
        exit.keep_going,
        "pointer exit must spring back when transition exists"
    );
    fx.step(0.2, &[]);
    approx(fx.displacement(&drag), 35.6);
    fx.step(0.2, &[]);
    approx(fx.displacement(&drag), 0.0);
    let settled = fx.step(0.016, &[]);
    assert!(!settled.keep_going);

    // 2. Pointer Exit without transition: returns immediately without reporting.
    let mut fx_now = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        transition_duration: None,
        ..Default::default()
    }));
    let drag_now = fx_now.object_at(DRAG_IDX);
    fx_now.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
        ],
    );
    let exit_now = fx_now.step(0.0, &[ptr(PointerKind::Exit, 150.0, 50.0, 1, 0.1)]);
    assert!(exit_now.swipes.is_empty());
    approx(fx_now.displacement(&drag_now), 0.0);

    // 3. Collapsing card mid-drag cancels without reporting and zeroes offset.
    let mut fx_col = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        ..Default::default()
    }));
    let card_col = fx_col.object_at(CARD_IDX);
    let drag_col = fx_col.object_at(DRAG_IDX);
    fx_col.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
        ],
    );
    approx(fx_col.displacement(&drag_col), 71.2);
    fx_col
        .apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(CARD_CSS_IDX as u32),
            property: DISPLAY_KEY,
            value: CommandValue::Unsigned(DISPLAY_NONE), // display: none
        }])
        .expect("hide card");
    let up = fx_col.step(0.016, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
    assert!(up.swipes.is_empty());
    approx(fx_col.displacement(&drag_col), 0.0);
    assert_eq!(fx_col.drag_offset(&card_col), Vec2D::default());
}

fn build_drag_in_scroll_scene(scroll_direction: u32, drag_axis: u32) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("drag_in_scroll")),
            ("width", F(300.0)),
            ("height", F(300.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    // Viewport 3..=5 (200x200)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("viewport")),
            ("parentId", U(0)),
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
            ("width", F(200.0)),
            ("heightKind", U(1)),
            ("height", F(200.0)),
            ("overflowX", U(2)),
            ("overflowY", U(2)),
        ],
    ); // 5

    // Content 6..=8 (400x400 so both axes can scroll) + ScrollConstraint 9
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
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(400.0)),
            ("heightKind", U(1)),
            ("height", F(400.0)),
        ],
    ); // 8
    obj(
        &mut b,
        "ScrollConstraint",
        &[
            ("parentId", U(6)),
            ("directionValue", U(u64::from(scroll_direction))),
            ("threshold", F(10.0)),
            ("interactive", B(true)),
        ],
    ); // 9

    // Draggable row inside scroll content: 10..=13 (180x100)
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("row")), ("parentId", U(6)), ("styleId", U(11))],
    ); // 10
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(10))]); // 11
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(10)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(180.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
    ); // 12
    obj(
        &mut b,
        "DragSource",
        &[
            ("parentId", U(10)),
            ("axis", U(u64::from(drag_axis))),
            ("armedPositive", B(true)),
            ("armedNegative", B(true)),
        ],
    ); // 13

    obj(&mut b, "StateMachine", &[("name", S("main"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "ExitState", &[]);
    obj(&mut b, "AnyState", &[]);
    b
}

#[test]
fn drag_inside_scroll_cross_axis_and_same_axis() {
    const SCROLL_IDX: usize = 9;
    const ROW_DRAG_IDX: usize = 13;

    // 1. Horizontal DragSource inside vertical ScrollConstraint (direction = 1).
    //    Horizontal drag wins for DragSource; vertical drag wins for ScrollConstraint.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_in_scroll_scene(1, 1));
        let scroll = fx.object_at(SCROLL_IDX);
        let drag = fx.object_at(ROW_DRAG_IDX);

        // Horizontal drag: drag moves +40, scroll stays 0.
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 90.0, 50.0, 1, 0.05),
            ],
        );
        approx(fx.displacement(&drag), 40.0);
        let sy = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_y)
            .unwrap();
        approx(sy, 0.0);
        fx.step(0.0, &[ptr(PointerKind::Up, 90.0, 50.0, 1, 0.1)]);
        approx(fx.displacement(&drag), 0.0);

        // Vertical drag: scroll moves -40, drag stays 0.
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 2, 0.2),
                ptr(PointerKind::Move, 50.0, 10.0, 2, 0.25),
            ],
        );
        approx(fx.displacement(&drag), 0.0);
        let sy = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_y)
            .unwrap();
        approx(sy, -40.0);
        fx.step(0.0, &[ptr(PointerKind::Up, 50.0, 10.0, 2, 0.3)]);
    }

    // 2. Diagonal mostly-vertical jump (+12, -40) inside vertical ScrollConstraint
    //    defers to vertical scroll.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_in_scroll_scene(1, 1));
        let scroll = fx.object_at(SCROLL_IDX);
        let drag = fx.object_at(ROW_DRAG_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 62.0, 10.0, 1, 0.05),
            ],
        );
        approx(fx.displacement(&drag), 0.0);
        let sy = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_y)
            .unwrap();
        approx(sy, -40.0);
    }

    // 3. Same axis: horizontal DragSource inside horizontal ScrollConstraint (direction = 0).
    //    Innermost DragSource wins on horizontal drag; outer scroll stays at 0.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_in_scroll_scene(0, 1));
        let scroll = fx.object_at(SCROLL_IDX);
        let drag = fx.object_at(ROW_DRAG_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 90.0, 50.0, 1, 0.05),
            ],
        );
        approx(fx.displacement(&drag), 40.0);
        let sx = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_x)
            .unwrap();
        approx(sx, 0.0);
    }
}

#[test]
fn animation_follows_drag_at_exact_distances_and_during_spring_back() {
    // Point range 0..100 with linear 0.5s PropertyTransition on X.
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        travel: 100.0,
        transition_duration: Some(0.5),
        with_follow: true,
        follow_axis: 1,
        follow_range_unit: 0, // points
        follow_range_start: 0.0,
        follow_range_end: 100.0,
        ..Default::default()
    }));
    let follower = fx.object_at(FOLLOWER_IDX);
    approx(fx.opacity(&follower), 0.0);

    fx.step(0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0)]);
    for &(dist, expected_pos) in &[
        (10.0f32, 10.0f32),
        (64.0, 64.0),
        (100.0, 71.2),
        (200.0, 91.2),
    ] {
        fx.step(0.016, &[ptr(PointerKind::Move, 50.0 + dist, 50.0, 1, 0.05)]);
        approx(fx.opacity(&follower), expected_pos / 100.0);
    }

    // Lift from 200pt (presented 91.2): springs back linearly over 0.5s.
    // Follower tracks live spring-back frame by frame.
    fx.step(0.0, &[ptr(PointerKind::Up, 250.0, 50.0, 1, 0.1)]);
    approx(fx.opacity(&follower), 91.2 / 100.0);
    fx.step(0.25, &[]);
    approx(fx.opacity(&follower), (91.2 * 0.5) / 100.0);
    fx.step(0.25, &[]);
    approx(fx.opacity(&follower), 0.0);

    // Fraction range 0..1 with declared travel = 200.0.
    let mut frac_fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        travel: 200.0,
        with_follow: true,
        follow_axis: 1,
        follow_range_unit: 1, // fraction
        follow_range_start: 0.0,
        follow_range_end: 1.0,
        ..Default::default()
    }));
    let ffollower = frac_fx.object_at(FOLLOWER_IDX);
    frac_fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 114.0, 50.0, 1, 0.05), // +64 -> 64 / 200 = 0.32
        ],
    );
    approx(frac_fx.opacity(&ffollower), 64.0 / 200.0);

    // Zero declared travel with fraction range applies progress 0 (no NaN / div-by-zero).
    let mut zero_fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        travel: 0.0,
        with_follow: true,
        follow_axis: 1,
        follow_range_unit: 1,
        follow_range_start: 0.0,
        follow_range_end: 1.0,
        ..Default::default()
    }));
    let zfollower = zero_fx.object_at(FOLLOWER_IDX);
    zero_fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 114.0, 50.0, 1, 0.05),
        ],
    );
    approx(zero_fx.opacity(&zfollower), 0.0);

    // Wrong axis on follow (reading Y from an X drag) returns Unconstrained -> progress 0.
    let mut wrong_axis_fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        with_follow: true,
        follow_axis: 0, // Y
        follow_range_unit: 0,
        follow_range_start: 0.0,
        follow_range_end: 100.0,
        ..Default::default()
    }));
    let wdrag = wrong_axis_fx.object_at(DRAG_IDX);
    assert_eq!(
        sample_follow_source(Some(&wdrag), FollowAxis::Y),
        FollowSample::Unconstrained
    );
    let wfollower = wrong_axis_fx.object_at(FOLLOWER_IDX);
    wrong_axis_fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 114.0, 50.0, 1, 0.05),
        ],
    );
    approx(wrong_axis_fx.opacity(&wfollower), 0.0);
}

fn fade_definition(base_id: u64, duration_frames: u32, start: f32, end: f32) -> Vec<Command> {
    vec![
        Command::Create {
            id: base_id,
            kind: kind_key("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(base_id),
            property: prop_key("LinearAnimation", "fps"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(base_id),
            property: prop_key("LinearAnimation", "duration"),
            value: CommandValue::Unsigned(duration_frames),
        },
        Command::Create {
            id: base_id + 1,
            kind: kind_key("KeyedObject"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 1),
            property: prop_key("KeyedObject", "objectId"),
            value: CommandValue::Unsigned(0),
        },
        Command::Create {
            id: base_id + 2,
            kind: kind_key("KeyedProperty"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 2),
            property: prop_key("KeyedProperty", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(OPACITY_KEY)),
        },
        Command::Create {
            id: base_id + 3,
            kind: kind_key("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 3),
            property: prop_key("KeyFrameDouble", "frame"),
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 3),
            property: prop_key("KeyFrameDouble", "value"),
            value: CommandValue::Number(start),
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 3),
            property: prop_key("KeyFrameDouble", "interpolationType"),
            value: CommandValue::Unsigned(1),
        },
        Command::Create {
            id: base_id + 4,
            kind: kind_key("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 4),
            property: prop_key("KeyFrameDouble", "frame"),
            value: CommandValue::Unsigned(duration_frames),
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 4),
            property: prop_key("KeyFrameDouble", "value"),
            value: CommandValue::Number(end),
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 4),
            property: prop_key("KeyFrameDouble", "interpolationType"),
            value: CommandValue::Unsigned(1),
        },
    ]
}

fn follow_definition(base_id: u64, axis: u32, unit: u32, start: f32, end: f32) -> Vec<Command> {
    let mut cmds = fade_definition(base_id, 60, 0.0, 1.0);
    cmds.extend([
        Command::Create {
            id: base_id + 5,
            kind: kind_key("AnimationFollow"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 5),
            property: prop_key("AnimationFollow", "axis"),
            value: CommandValue::Unsigned(axis),
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 5),
            property: prop_key("AnimationFollow", "rangeUnit"),
            value: CommandValue::Unsigned(unit),
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 5),
            property: prop_key("AnimationFollow", "rangeStart"),
            value: CommandValue::Number(start),
        },
        Command::Set {
            object: ObjectRef::Id(base_id + 5),
            property: prop_key("AnimationFollow", "rangeEnd"),
            value: CommandValue::Number(end),
        },
    ]);
    cmds
}

#[test]
fn drag_follow_lifecycle_hidden_leaving_dropped_and_rebound() {
    // 1. display: none (collapsed) vs visibility: hidden on scene-file follow.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            transition_duration: Some(1.0),
            with_follow: true,
            follow_axis: 1,
            follow_range_unit: 0,
            follow_range_start: 0.0,
            follow_range_end: 100.0,
            ..Default::default()
        }));
        let follower = fx.object_at(FOLLOWER_IDX);
        let drag = fx.object_at(DRAG_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 110.0, 50.0, 1, 0.05), // +60 -> opacity 0.6
            ],
        );
        approx(fx.opacity(&follower), 0.6);

        // visibility: hidden is NOT collapse; source still answers Sample.
        fx.apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(CARD_CSS_IDX as u32),
            property: VISIBILITY_KEY,
            value: CommandValue::Unsigned(1), // hidden
        }])
        .expect("set visibility hidden");
        fx.step(0.0, &[]);
        assert!(matches!(
            sample_follow_source(Some(&drag), FollowAxis::X),
            FollowSample::Sample { position, .. } if (position - 60.0).abs() < 1e-4
        ));
        approx(fx.opacity(&follower), 0.6);

        // display: none collapses source -> Absent -> jumps to progress 0 immediately (no ease).
        fx.apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(CARD_CSS_IDX as u32),
            property: DISPLAY_KEY,
            value: CommandValue::Unsigned(DISPLAY_NONE), // none
        }])
        .expect("set display none");
        fx.step(0.0, &[]);
        assert_eq!(
            sample_follow_source(Some(&drag), FollowAxis::X),
            FollowSample::Absent
        );
        approx(fx.opacity(&follower), 0.0);

        // Uncollapse -> resumes following.
        fx.apply_commands(&[
            Command::Set {
                object: ObjectRef::Loaded(CARD_CSS_IDX as u32),
                property: DISPLAY_KEY,
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Loaded(CARD_CSS_IDX as u32),
                property: VISIBILITY_KEY,
                value: CommandValue::Unsigned(0),
            },
        ])
        .expect("show card");
        fx.step(0.0, &[]);
        assert!(matches!(
            sample_follow_source(Some(&drag), FollowAxis::X),
            FollowSample::Sample { .. }
        ));
    }

    // 2. Drop with exit (leaving): jumps to progress 0 on the very frame Drop is applied.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            with_follow: true,
            follow_axis: 1,
            follow_range_unit: 0,
            follow_range_start: 0.0,
            follow_range_end: 100.0,
            ..Default::default()
        }));
        let follower = fx.object_at(FOLLOWER_IDX);
        let drag = fx.object_at(DRAG_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 110.0, 50.0, 1, 0.05),
            ],
        );
        approx(fx.opacity(&follower), 0.6);

        // Main refuses Drop-with-exit while a state machine instance is bound
        // (`DropWhileStateMachineBound`, lifted in #1559). Release the machine
        // so the exit can run while the DragSource still holds displacement 60.
        fx.playback = Playback::StaticArtboard;
        let mut drop_exit = fade_definition(200, 60, 1.0, 0.0);
        drop_exit.push(Command::Drop {
            element: ObjectRef::Loaded(CARD_IDX as u32),
            exit: Some((
                ObjectRef::Id(200),
                vec![Some(ObjectRef::Loaded(CARD_IDX as u32))],
            )),
        });
        fx.apply_commands(&drop_exit).expect("drop card with exit");
        fx.step(0.0, &[]);
        assert_eq!(
            sample_follow_source(Some(&drag), FollowAxis::X),
            FollowSample::Absent
        );
        approx(fx.opacity(&follower), 0.0);
        // Exit completes cleanly and follower stays at progress 0.
        fx.step(0.5, &[]);
        approx(fx.opacity(&follower), 0.0);
        fx.step(0.6, &[]);
        approx(fx.opacity(&follower), 0.0);
    }

    // 3. Drop without exit: jumps to progress 0; dropping card cleans up cleanly.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            with_follow: true,
            follow_axis: 1,
            follow_range_unit: 0,
            follow_range_start: 0.0,
            follow_range_end: 100.0,
            ..Default::default()
        }));
        let follower = fx.object_at(FOLLOWER_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 110.0, 50.0, 1, 0.05),
            ],
        );
        approx(fx.opacity(&follower), 0.6);
        fx.apply_commands(&[Command::Drop {
            element: ObjectRef::Loaded(CARD_IDX as u32),
            exit: None,
        }])
        .expect("drop card");
        fx.step(0.0, &[]);
        approx(fx.opacity(&follower), 0.0);
    }

    // 4. BindSource: starts unconnected (None -> 0), binds to loaded DragSource,
    //    follows live drag, rebinds to a newly created DragSource, unbinds to None.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            with_follow: false,
            ..Default::default()
        }));
        let follower = fx.object_at(FOLLOWER_IDX);

        let mut start = follow_definition(100, 1, 0, 0.0, 100.0);
        start.push(Command::PlayFollow {
            motion: 300,
            definition: ObjectRef::Id(100),
            targets: vec![Some(ObjectRef::Loaded(FOLLOWER_IDX as u32))],
            source: None,
        });
        fx.apply_commands(&start).expect("start unconnected follow");
        fx.step(0.0, &[]);
        approx(fx.opacity(&follower), 0.0);

        // Bind to loaded DragSource (6) and drag it +50.
        fx.apply_commands(&[Command::BindSource {
            motion: 300,
            source: Some(ObjectRef::Loaded(DRAG_IDX as u32)),
        }])
        .expect("bind loaded drag");
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 100.0, 50.0, 1, 0.05),
            ],
        );
        approx(fx.opacity(&follower), 0.5);
        fx.step(0.0, &[ptr(PointerKind::Up, 100.0, 50.0, 1, 0.1)]);
        approx(fx.opacity(&follower), 0.0);

        // Create a second draggable card by command and rebind to its DragSource.
        fx.apply_commands(&[
            Command::Create {
                id: 400,
                kind: kind_key("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: Some(ObjectRef::Loaded(FOLLOWER_IDX as u32)),
            },
            Command::Create {
                id: 401,
                kind: kind_key("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(400)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(400),
                property: prop_key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(401)),
            },
            Command::Create {
                id: 402,
                kind: kind_key("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(400)),
                after: Some(ObjectRef::Id(401)),
            },
            Command::Set {
                object: ObjectRef::Id(402),
                property: prop_key("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(402),
                property: prop_key("LayoutCssStyle", "width"),
                value: CommandValue::Number(100.0),
            },
            Command::Set {
                object: ObjectRef::Id(402),
                property: prop_key("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(402),
                property: prop_key("LayoutCssStyle", "height"),
                value: CommandValue::Number(100.0),
            },
            Command::Create {
                id: 403,
                kind: kind_key("DragSource"),
                parent: Some(ObjectRef::Id(400)),
                after: Some(ObjectRef::Id(402)),
            },
            Command::Set {
                object: ObjectRef::Id(403),
                property: AXIS_PROPERTY_KEY,
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(403),
                property: ARMED_POSITIVE_PROPERTY_KEY,
                value: CommandValue::Bool(true),
            },
            Command::BindSource {
                motion: 300,
                source: Some(ObjectRef::Id(403)),
            },
        ])
        .expect("create second card and rebind");
        fx.step(0.0, &[]);
        let card2 = fx.command_object(400);
        let c2_pos = fx.world_translation(&card2);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, c2_pos.x + 20.0, c2_pos.y + 20.0, 2, 0.2),
                ptr(PointerKind::Move, c2_pos.x + 84.0, c2_pos.y + 20.0, 2, 0.25),
            ],
        );
        approx(fx.opacity(&follower), 0.64);

        // Unbind to None -> jumps to progress 0 immediately while still held.
        fx.apply_commands(&[Command::BindSource {
            motion: 300,
            source: None,
        }])
        .expect("unbind source");
        fx.step(0.0, &[]);
        approx(fx.opacity(&follower), 0.0);

        // Lift on command-created card reports ObjectRef::Id(400)!
        let up = fx.step(
            0.0,
            &[ptr(
                PointerKind::Up,
                c2_pos.x + 84.0,
                c2_pos.y + 20.0,
                2,
                0.3,
            )],
        );
        assert_eq!(
            up.swipes,
            vec![SwipeReport {
                object: ObjectRef::Id(400),
                path: Vec::new(),
                rows: Vec::new(),
                direction: SwipeDirection::Right,
            }]
        );
    }
}

#[test]
fn scene_file_route_equals_command_route_for_same_content() {
    // Scene-file route: card + DragSource + linear 0.5s PropertyTransition + follower + AnimationFollow.
    let mut scene_fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        armed_negative: false,
        travel: 100.0,
        transition_duration: Some(0.5),
        with_follow: true,
        follow_axis: 1,
        follow_range_unit: 0,
        follow_range_start: 0.0,
        follow_range_end: 100.0,
        ..Default::default()
    }));

    // Command route: start from empty CSS artboard with state machine, create identical tree + follow by commands.
    let empty_page = {
        use V::*;
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("drag_page")),
                ("width", F(400.0)),
                ("height", F(400.0)),
                ("styleId", U(2)),
            ],
        ); // 0
        obj(
            &mut b,
            "LayoutCssStyle",
            &[("parentId", U(0)), ("display", U(1))],
        ); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
        obj(&mut b, "StateMachine", &[("name", S("main"))]);
        obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
        obj(&mut b, "EntryState", &[]);
        obj(&mut b, "ExitState", &[]);
        obj(&mut b, "AnyState", &[]);
        b
    };
    let mut cmd_fx = DragFixture::from_bytes(&empty_page);
    let mut batch = vec![
        // Card (10)
        Command::Create {
            id: 10,
            kind: kind_key("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 11,
            kind: kind_key("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(10),
            property: prop_key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(11)),
        },
        Command::Create {
            id: 12,
            kind: kind_key("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(11)),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: prop_key("LayoutCssStyle", "flexShrink"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: prop_key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: prop_key("LayoutCssStyle", "width"),
            value: CommandValue::Number(100.0),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: prop_key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(12),
            property: prop_key("LayoutCssStyle", "height"),
            value: CommandValue::Number(100.0),
        },
        Command::Create {
            id: 13,
            kind: kind_key("DragSource"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(12)),
        },
        Command::Set {
            object: ObjectRef::Id(13),
            property: AXIS_PROPERTY_KEY,
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(13),
            property: ARMED_POSITIVE_PROPERTY_KEY,
            value: CommandValue::Bool(true),
        },
        Command::Set {
            object: ObjectRef::Id(13),
            property: TRAVEL_PROPERTY_KEY,
            value: CommandValue::Number(100.0),
        },
        Command::Create {
            id: 14,
            kind: kind_key("PropertyTransition"),
            parent: Some(ObjectRef::Id(10)),
            after: Some(ObjectRef::Id(13)),
        },
        Command::Set {
            object: ObjectRef::Id(14),
            property: prop_key("PropertyTransition", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(X_KEY)),
        },
        Command::Set {
            object: ObjectRef::Id(14),
            property: prop_key("PropertyTransition", "duration"),
            value: CommandValue::Number(0.5),
        },
        // Follower (20)
        Command::Create {
            id: 20,
            kind: kind_key("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(10)),
        },
        Command::Create {
            id: 21,
            kind: kind_key("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(20)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(20),
            property: prop_key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(21)),
        },
        Command::Create {
            id: 22,
            kind: kind_key("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(20)),
            after: Some(ObjectRef::Id(21)),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: prop_key("LayoutCssStyle", "flexShrink"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: prop_key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: prop_key("LayoutCssStyle", "width"),
            value: CommandValue::Number(40.0),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: prop_key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(22),
            property: prop_key("LayoutCssStyle", "height"),
            value: CommandValue::Number(40.0),
        },
    ];
    batch.extend(follow_definition(100, 1, 0, 0.0, 100.0));
    batch.push(Command::PlayFollow {
        motion: 200,
        definition: ObjectRef::Id(100),
        targets: vec![Some(ObjectRef::Id(20))],
        source: Some(ObjectRef::Id(13)),
    });
    // Buffer round-trip the entire command batch!
    let encoded = encode_commands(&batch).expect("encode drag batch");
    let decoded = decode_commands(&encoded).expect("decode drag batch");
    cmd_fx
        .apply_commands(&decoded)
        .expect("apply decoded batch");
    cmd_fx.step(0.0, &[]);

    let s_card = scene_fx.object_at(CARD_IDX);
    let s_follower = scene_fx.object_at(FOLLOWER_IDX);
    let c_card = cmd_fx.command_object(10);
    let c_follower = cmd_fx.command_object(20);

    // Replay the exact same drag sequence and spring-back on both routes.
    let steps: &[(f32, &[Pointer])] = &[
        (0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0)]),
        (0.016, &[ptr(PointerKind::Move, 60.0, 50.0, 1, 0.016)]), // 10
        (0.016, &[ptr(PointerKind::Move, 114.0, 50.0, 1, 0.032)]), // 64
        (0.016, &[ptr(PointerKind::Move, 150.0, 50.0, 1, 0.048)]), // 100
        (0.016, &[ptr(PointerKind::Move, 250.0, 50.0, 1, 0.064)]), // 200
        (0.0, &[ptr(PointerKind::Up, 250.0, 50.0, 1, 0.08)]),
        (0.125, &[]),
        (0.125, &[]),
        (0.25, &[]),
    ];
    for &(dt, pointers) in steps {
        let s_out = scene_fx.step(dt, pointers);
        let c_out = cmd_fx.step(dt, pointers);
        assert_eq!(s_out.keep_going, c_out.keep_going);
        assert_eq!(s_out.taken_pointers, c_out.taken_pointers);
        assert_eq!(s_out.swipes.len(), c_out.swipes.len());
        if let (Some(ss), Some(cs)) = (s_out.swipes.first(), c_out.swipes.first()) {
            assert_eq!(ss.direction, cs.direction);
            assert_eq!(ss.object, ObjectRef::Loaded(CARD_IDX as u32));
            assert_eq!(cs.object, ObjectRef::Id(10));
        }
        assert_eq!(
            scene_fx.world_translation(&s_card),
            cmd_fx.world_translation(&c_card)
        );
        approx(scene_fx.opacity(&s_follower), cmd_fx.opacity(&c_follower));
    }
}

#[test]
fn non_css_scene_file_keeps_drag_source_and_does_nothing() {
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        css_mode: false,
        with_follow: true,
        ..Default::default()
    }));
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);
    let rest_wt = fx.world_translation(&card);

    fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
        ],
    );
    let up = fx.step(0.016, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
    assert!(up.swipes.is_empty());
    approx(fx.displacement(&drag), 0.0);
    assert_eq!(fx.world_translation(&card), rest_wt);
    assert_eq!(
        sample_follow_source(Some(&drag), FollowAxis::X),
        FollowSample::Absent
    );
}

#[test]
fn command_refusals_by_name_and_page_without_drag_source() {
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig::default()));

    // 1. Create DragSource under existing box -> ParentNotNew.
    assert_eq!(
        fx.apply_commands(&[Command::Create {
            id: 100,
            kind: kind_key("DragSource"),
            parent: Some(ObjectRef::Loaded(CARD_IDX as u32)),
            after: None,
        }]),
        Err(BatchProblem::ParentNotNew(ObjectRef::Loaded(
            CARD_IDX as u32
        )))
    );

    // 2. Create DragSource under non-LayoutComponent (a new Shape) -> ParentNotLayoutBox.
    assert_eq!(
        fx.apply_commands(&[
            Command::Create {
                id: 100,
                kind: kind_key("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 101,
                kind: kind_key("Shape"),
                parent: Some(ObjectRef::Id(100)),
                after: None,
            },
            Command::Create {
                id: 102,
                kind: kind_key("DragSource"),
                parent: Some(ObjectRef::Id(101)),
                after: None,
            },
        ]),
        Err(BatchProblem::ParentNotLayoutBox(ObjectRef::Id(101)))
    );

    // 3. axis out of range (>= 2) -> ValueOutOfRange.
    assert_eq!(
        fx.apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(DRAG_IDX as u32),
            property: AXIS_PROPERTY_KEY,
            value: CommandValue::Unsigned(2),
        }]),
        Err(BatchProblem::ValueOutOfRange {
            property: AXIS_PROPERTY_KEY,
        })
    );

    // 4. travel negative -> ValueOutOfRange; non-finite -> NotFinite.
    assert_eq!(
        fx.apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(DRAG_IDX as u32),
            property: TRAVEL_PROPERTY_KEY,
            value: CommandValue::Number(-1.0),
        }]),
        Err(BatchProblem::ValueOutOfRange {
            property: TRAVEL_PROPERTY_KEY,
        })
    );
    assert_eq!(
        fx.apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(DRAG_IDX as u32),
            property: TRAVEL_PROPERTY_KEY,
            value: CommandValue::Number(f32::NAN),
        }]),
        Err(BatchProblem::NotFinite {
            property: TRAVEL_PROPERTY_KEY,
        })
    );

    // 5. Wrong value kind for armedPositive -> ValueDoesNotFit.
    assert_eq!(
        fx.apply_commands(&[Command::Set {
            object: ObjectRef::Loaded(DRAG_IDX as u32),
            property: ARMED_POSITIVE_PROPERTY_KEY,
            value: CommandValue::Unsigned(1),
        }]),
        Err(BatchProblem::ValueDoesNotFit {
            property: ARMED_POSITIVE_PROPERTY_KEY,
        })
    );

    // 6. PlayFollow naming the LayoutComponent (not DragSource) -> NotAFollowSource.
    let mut bad_source = follow_definition(200, 1, 0, 0.0, 100.0);
    bad_source.push(Command::PlayFollow {
        motion: 300,
        definition: ObjectRef::Id(200),
        targets: vec![Some(ObjectRef::Loaded(FOLLOWER_IDX as u32))],
        source: Some(ObjectRef::Loaded(CARD_IDX as u32)),
    });
    assert_eq!(
        fx.apply_commands(&bad_source),
        Err(BatchProblem::NotAFollowSource {
            source: ObjectRef::Loaded(CARD_IDX as u32),
            kind: kind_key("LayoutComponent"),
        })
    );

    // 7. PlayFollow on non-CSS artboard with DragSource -> NotCssMode.
    let mut non_css = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        css_mode: false,
        ..Default::default()
    }));
    let mut non_css_follow = follow_definition(200, 1, 0, 0.0, 100.0);
    non_css_follow.push(Command::PlayFollow {
        motion: 300,
        definition: ObjectRef::Id(200),
        targets: vec![Some(ObjectRef::Loaded(FOLLOWER_IDX as u32))],
        source: Some(ObjectRef::Loaded(DRAG_IDX as u32)),
    });
    assert_eq!(
        non_css.apply_commands(&non_css_follow),
        Err(BatchProblem::NotCssMode)
    );

    // 8. A CSS page with no DragSource behaves unchanged: no swipes, zero drag_offset.
    let plain_page = {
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
            &[("name", S("box")), ("parentId", U(0)), ("styleId", U(4))],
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
        obj(&mut b, "StateMachine", &[("name", S("main"))]);
        obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
        obj(&mut b, "EntryState", &[]);
        obj(&mut b, "ExitState", &[]);
        obj(&mut b, "AnyState", &[]);
        b
    };
    let mut plain = DragFixture::from_bytes(&plain_page);
    let b3 = plain.object_at(3);
    let out = plain.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
            ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1),
        ],
    );
    assert!(out.swipes.is_empty());
    assert!(out.taken_pointers.is_empty());
    assert_eq!(plain.drag_offset(&b3), Vec2D::default());
}

// ============================================================================
// UNIV-8119 Finding 1: single pointer ownership and sweep of all drag ends
// ============================================================================

/// A second pointer pressing the same box during an active drag is ignored
/// while the first pointer owns the gesture, and neither pointer lifting
/// without another move can strand the held displacement without spring-back.
#[test]
fn second_pointer_during_drag_is_ignored_and_never_strands_offset() {
    let bytes = build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        armed_negative: true,
        transition_duration: Some(0.4),
        ..Default::default()
    });
    let mut fx = DragFixture::from_bytes(&bytes);
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);
    let expected_70 = held_displacement(70.0);

    // 1. Pointer 1 drags card to +70.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 120.0, 50.0, 1, 0.05),
        ],
    );
    approx(fx.displacement(&drag), expected_70);
    approx(fx.drag_offset(&card).x, expected_70);

    // 2. Pointer 2 presses, moves, and lifts on the same box (which is drawn at
    //    x = [65.2..165.2] while held): ignored while pointer 1 holds the drag.
    let p2_out = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 90.0, 50.0, 2, 0.06),
            ptr(PointerKind::Move, 180.0, 50.0, 2, 0.08),
            ptr(PointerKind::Up, 180.0, 50.0, 2, 0.10),
        ],
    );
    assert!(
        p2_out.swipes.is_empty(),
        "second pointer lift must not commit a swipe"
    );
    approx(fx.displacement(&drag), expected_70);
    approx(fx.drag_offset(&card).x, expected_70);

    // 3. Pointer 1 lifts without another move: commits swipe and springs back.
    let p1_lift = fx.step(0.016, &[ptr(PointerKind::Up, 120.0, 50.0, 1, 0.12)]);
    assert_eq!(p1_lift.swipes.len(), 1);
    assert_eq!(p1_lift.swipes[0].direction, SwipeDirection::Right);
    assert_eq!(p1_lift.swipes[0].object, ObjectRef::Loaded(CARD_IDX as u32));
    assert!(
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "box must spring back after owner lifts"
    );
    for _ in 0..35 {
        fx.step(0.016, &[]);
    }
    approx(fx.displacement(&drag), 0.0);
    approx(fx.drag_offset(&card).x, 0.0);

    // 4. Exact repro from UNIV-8119 Finding 1: pointer 1 drags to +50, pointer
    //    2 presses on the same box, then pointer 1 lifts without another move
    //    and pointer 2 lifts without another move. Offset must spring back to 0.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 1.0),
            ptr(PointerKind::Move, 100.0, 50.0, 1, 1.05),
            ptr(PointerKind::Down, 60.0, 50.0, 2, 1.06),
        ],
    );
    approx(fx.displacement(&drag), 50.0);
    let out_both_up = fx.step(
        0.016,
        &[
            ptr(PointerKind::Up, 100.0, 50.0, 1, 1.08),
            ptr(PointerKind::Up, 60.0, 50.0, 2, 1.09),
        ],
    );
    assert!(out_both_up.swipes.is_empty());
    assert!(
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "owner lift after second press must start spring-back, not strand offset"
    );
    for _ in 0..35 {
        fx.step(0.016, &[]);
    }
    approx(fx.displacement(&drag), 0.0);
    approx(fx.drag_offset(&card).x, 0.0);

    // 5. Second pointer exiting while pointer 1 holds the drag leaves pointer 1
    //    in control until pointer 1 lifts.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 2.0),
            ptr(PointerKind::Move, 90.0, 50.0, 1, 2.05),
            ptr(PointerKind::Down, 55.0, 50.0, 2, 2.06),
            ptr(PointerKind::Exit, 55.0, 50.0, 2, 2.07),
        ],
    );
    approx(fx.displacement(&drag), 40.0);
    let p1_after_p2_exit = fx.step(
        0.016,
        &[
            ptr(PointerKind::Move, 130.0, 50.0, 1, 2.10),
            ptr(PointerKind::Up, 130.0, 50.0, 1, 2.12),
        ],
    );
    assert_eq!(p1_after_p2_exit.swipes.len(), 1);
    for _ in 0..35 {
        fx.step(0.016, &[]);
    }
    approx(fx.displacement(&drag), 0.0);
    approx(fx.drag_offset(&card).x, 0.0);

    // 6. Second pointer pressing before pointer 1 crosses slop: pointer 1 lifts
    //    (tap) and releases ownership so a later fresh drag by pointer 2 works.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 3.0),
            ptr(PointerKind::Down, 55.0, 50.0, 2, 3.01),
            ptr(PointerKind::Up, 50.0, 50.0, 1, 3.02),
            ptr(PointerKind::Move, 130.0, 50.0, 2, 3.03),
            ptr(PointerKind::Up, 130.0, 50.0, 2, 3.04),
        ],
    );
    approx(fx.displacement(&drag), 0.0);
    let fresh_p2 = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 2, 3.10),
            ptr(PointerKind::Move, 130.0, 50.0, 2, 3.15),
            ptr(PointerKind::Up, 130.0, 50.0, 2, 3.18),
        ],
    );
    assert_eq!(fresh_p2.swipes.len(), 1);
    for _ in 0..35 {
        fx.step(0.016, &[]);
    }
    approx(fx.displacement(&drag), 0.0);
}

/// Sweep every way a drag can end: lift on box, lift off box, pointer exit,
/// duplicate press from owner off box, duplicate press from owner on box,
/// machine pointer release (`reset_state`), collapse mid-drag, and a new press
/// during spring-back (both tap and drag). None may ever strand the offset.
#[test]
fn every_drag_end_leaves_box_held_by_owner_or_springing_back() {
    let bytes = build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        armed_negative: true,
        transition_duration: Some(0.3),
        ..Default::default()
    });
    let mut fx = DragFixture::from_bytes(&bytes);
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);

    let settle = |fx: &mut DragFixture, card: &CoreHandle, drag: &CoreHandle| {
        for _ in 0..30 {
            fx.step(0.016, &[]);
        }
        approx(fx.displacement(drag), 0.0);
        approx(fx.drag_offset(card).x, 0.0);
        assert!(
            !drag
                .with_downcast::<DragSource, _>(DragSource::is_springing_back)
                .unwrap()
        );
    };

    // (a) Lift over the box.
    let out = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 20.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 90.0, 50.0, 1, 0.05),
            ptr(PointerKind::Up, 90.0, 50.0, 1, 0.1),
        ],
    );
    assert_eq!(out.swipes.len(), 1);
    settle(&mut fx, &card, &drag);

    // (b) Lift outside the box bounds.
    let out = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 1.0),
            ptr(PointerKind::Move, 130.0, 50.0, 1, 1.05),
            ptr(PointerKind::Up, 250.0, 250.0, 1, 1.1),
        ],
    );
    assert_eq!(out.swipes.len(), 1);
    settle(&mut fx, &card, &drag);

    // (c) Pointer exit mid-drag.
    let out = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 2.0),
            ptr(PointerKind::Move, 130.0, 50.0, 1, 2.05),
            ptr(PointerKind::Exit, 130.0, 50.0, 1, 2.1),
        ],
    );
    assert!(out.swipes.is_empty());
    assert!(
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );
    settle(&mut fx, &card, &drag);

    // (d) Duplicate press from the same owner pointer OFF the box (dropped Up).
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 3.0),
            ptr(PointerKind::Move, 120.0, 50.0, 1, 3.05),
        ],
    );
    approx(fx.displacement(&drag), held_displacement(70.0));
    let out = fx.step(0.016, &[ptr(PointerKind::Down, 300.0, 300.0, 1, 3.1)]);
    assert!(out.swipes.is_empty());
    assert!(
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );
    settle(&mut fx, &card, &drag);

    // (e) Duplicate press from the same owner pointer ON the box (drawn at
    //     x = [65.2..165.2] while held), followed by lift without moving: must
    //     spring back cleanly, no false swipe.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 4.0),
            ptr(PointerKind::Move, 120.0, 50.0, 1, 4.05),
        ],
    );
    approx(fx.displacement(&drag), held_displacement(70.0));
    let out = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 90.0, 50.0, 1, 4.1),
            ptr(PointerKind::Up, 90.0, 50.0, 1, 4.15),
        ],
    );
    assert!(
        out.swipes.is_empty(),
        "duplicate Down on box must cancel abandoned drag without reporting a swipe"
    );
    assert!(
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "abandoned drag must spring back to rest after duplicate Down on box"
    );
    settle(&mut fx, &card, &drag);

    // (f) Owner pointer going away via machine `reset_state` (release_all_pointers).
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 5.0),
            ptr(PointerKind::Move, 100.0, 50.0, 1, 5.05),
        ],
    );
    approx(fx.displacement(&drag), 50.0);
    if let Playback::StateMachine(machine) = &mut fx.playback {
        machine
            .native_handle()
            .with_instance_mut(|sm| sm.reset_state());
    }
    assert!(
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "reset_state releasing pointers must start spring-back"
    );
    settle(&mut fx, &card, &drag);

    // (g) Collapse (display: none) mid-drag clears offset and releases ownership.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 6.0),
            ptr(PointerKind::Move, 100.0, 50.0, 1, 6.05),
        ],
    );
    approx(fx.displacement(&drag), 50.0);
    fx.apply_commands(&[Command::Set {
        object: ObjectRef::Loaded(CARD_CSS_IDX as u32),
        property: DISPLAY_KEY,
        value: CommandValue::Unsigned(DISPLAY_NONE),
    }])
    .expect("collapse card");
    let out = fx.step(0.016, &[ptr(PointerKind::Up, 100.0, 50.0, 1, 6.1)]);
    assert!(out.swipes.is_empty());
    approx(fx.displacement(&drag), 0.0);
    approx(fx.drag_offset(&card).x, 0.0);
    // Restore display so subsequent test cases run.
    fx.apply_commands(&[Command::Set {
        object: ObjectRef::Loaded(CARD_CSS_IDX as u32),
        property: DISPLAY_KEY,
        value: CommandValue::Unsigned(1),
    }])
    .expect("show card");
    fx.step(0.016, &[]);

    // (h) Tap (press + lift without crossing slop) during spring-back lets
    //     spring-back finish cleanly to 0; dragging during spring-back takes over
    //     and springs back on lift.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 7.0),
            ptr(PointerKind::Move, 100.0, 50.0, 1, 7.05),
            ptr(PointerKind::Up, 100.0, 50.0, 1, 7.08),
        ],
    );
    fx.step(0.05, &[]);
    assert!(fx.displacement(&drag) > 5.0);
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 2, 7.15),
            ptr(PointerKind::Up, 50.0, 50.0, 2, 7.16),
        ],
    );
    settle(&mut fx, &card, &drag);

    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 8.0),
            ptr(PointerKind::Move, 100.0, 50.0, 1, 8.05),
            ptr(PointerKind::Up, 100.0, 50.0, 1, 8.08),
        ],
    );
    fx.step(0.05, &[]);
    let caught = fx.displacement(&drag);
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 2, 8.15),
            ptr(PointerKind::Move, 80.0, 50.0, 2, 8.20),
        ],
    );
    approx(fx.displacement(&drag), held_displacement(caught + 30.0));
    fx.step(0.016, &[ptr(PointerKind::Up, 80.0, 50.0, 2, 8.22)]);
    settle(&mut fx, &card, &drag);
}

// ============================================================================
// UNIV-8119 Finding 2: drag, swipe reporting, spring-back, and follow inside
// nested artboards and keyed list rows
// ============================================================================

fn attach_drag_and_follow_commands(box_id: u64, follower_local: Option<u32>) -> Vec<Command> {
    let style_id = box_id + 1;
    let css_id = box_id + 2;
    let drag_id = box_id + 3;
    let transition_id = box_id + 4;
    let follow_def_id = box_id + 10;
    let follow_motion_id = box_id + 20;
    let mut cmds = vec![
        Command::Create {
            id: box_id,
            kind: kind_key("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: style_id,
            kind: kind_key("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(box_id)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(box_id),
            property: prop_key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(style_id)),
        },
        Command::Create {
            id: css_id,
            kind: kind_key("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(box_id)),
            after: Some(ObjectRef::Id(style_id)),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop_key("LayoutCssStyle", "flexShrink"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop_key("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop_key("LayoutCssStyle", "width"),
            value: CommandValue::Number(100.0),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop_key("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop_key("LayoutCssStyle", "height"),
            value: CommandValue::Number(40.0),
        },
        Command::Create {
            id: drag_id,
            kind: kind_key("DragSource"),
            parent: Some(ObjectRef::Id(box_id)),
            after: Some(ObjectRef::Id(css_id)),
        },
        Command::Set {
            object: ObjectRef::Id(drag_id),
            property: AXIS_PROPERTY_KEY,
            value: CommandValue::Unsigned(1), // X
        },
        Command::Set {
            object: ObjectRef::Id(drag_id),
            property: ARMED_POSITIVE_PROPERTY_KEY,
            value: CommandValue::Bool(true),
        },
        Command::Set {
            object: ObjectRef::Id(drag_id),
            property: ARMED_NEGATIVE_PROPERTY_KEY,
            value: CommandValue::Bool(true),
        },
        Command::Set {
            object: ObjectRef::Id(drag_id),
            property: TRAVEL_PROPERTY_KEY,
            value: CommandValue::Number(100.0),
        },
        Command::Create {
            id: transition_id,
            kind: kind_key("PropertyTransition"),
            parent: Some(ObjectRef::Id(box_id)),
            after: Some(ObjectRef::Id(drag_id)),
        },
        Command::Set {
            object: ObjectRef::Id(transition_id),
            property: prop_key("PropertyTransition", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(X_KEY)),
        },
        Command::Set {
            object: ObjectRef::Id(transition_id),
            property: prop_key("PropertyTransition", "duration"),
            value: CommandValue::Number(0.3),
        },
    ];
    if let Some(follower_local) = follower_local {
        cmds.extend(follow_definition(follow_def_id, 1, 0, 0.0, 100.0));
        cmds.push(Command::PlayFollow {
            motion: follow_motion_id,
            definition: ObjectRef::Id(follow_def_id),
            targets: vec![Some(ObjectRef::Loaded(follower_local))],
            source: Some(ObjectRef::Id(drag_id)),
        });
    }
    cmds
}

fn nested_box_page_center(host: &CoreHandle, child_box: &CoreHandle) -> Vec2D {
    use crate::mechanical_port::source::nested_artboard_layout::NestedArtboardLayout;
    let host_bounds = host
        .with_downcast::<NestedArtboardLayout, _>(NestedArtboardLayout::layout_bounds)
        .expect("NestedArtboardLayout");
    let box_bounds = child_box
        .with(|o| {
            o.as_layout_component()
                .expect("LayoutComponent")
                .layout_bounds()
        })
        .expect("live box");
    Vec2D::new(
        host_bounds.left() + (box_bounds.left() + box_bounds.right()) * 0.5,
        host_bounds.top() + (box_bounds.top() + box_bounds.bottom()) * 0.5,
    )
}

fn list_row_box_page_center(list: &CoreHandle, row_index: i32, child_box: &CoreHandle) -> Vec2D {
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    let box_bounds = child_box
        .with(|o| {
            o.as_layout_component()
                .expect("LayoutComponent")
                .layout_bounds()
        })
        .expect("live box");
    let local_center = Vec2D::new(
        (box_bounds.left() + box_bounds.right()) * 0.5,
        (box_bounds.top() + box_bounds.bottom()) * 0.5,
    );
    let wt = list
        .with_downcast::<ArtboardComponentList, _>(|list| {
            let row_ab = list.artboard_instance(row_index).expect("row artboard");
            list.world_transform_for_artboard(&row_ab)
        })
        .expect("ArtboardComponentList");
    wt * local_center
}

/// A drag source inside a nested artboard instance must accept pointers,
/// draw its held translate, drive a follow source, spring back on lift, and
/// report its committed swipe on `PagePlayer::Output::swipes`.
#[test]
fn drag_swipe_spring_back_and_follow_inside_nested_artboard() {
    use crate::RuntimeGeometryHitPathSegment;
    use crate::occurrence_fixture::{PageMachine, card, page, two_uses_fixture};

    let bytes = two_uses_fixture(PageMachine::OneLayer);
    let mut fx = DragFixture::from_bytes(&bytes);
    fx.step(0.016, &[]);

    let page_global_id =
        crate::host_semantics::source_artboard_global_id(&fx.artboard.native_handle())
            .expect("page global id");
    let first_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::FIRST,
    }];
    let second_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::SECOND,
    }];

    // Create a draggable box + PropertyTransition inside both nested uses,
    // plus a PlayFollow opacity follower on card::BUTTON in SECOND.
    let first_target = SceneObject::nested(first_path.clone(), 0);
    let second_target = SceneObject::nested(second_path.clone(), 0);
    fx.run_driver_once(move |scene| {
        scene
            .apply_commands(&first_target, &attach_drag_and_follow_commands(500, None))
            .expect("attach drag in FIRST");
        scene
            .apply_commands(
                &second_target,
                &attach_drag_and_follow_commands(600, Some(card::BUTTON as u32)),
            )
            .expect("attach drag + follow in SECOND");
    });
    fx.step(0.016, &[]);

    let first_box = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(first_path.clone(), Vec::new(), 500),
    )
    .expect("FIRST draggable box");
    let second_box = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(second_path.clone(), Vec::new(), 600),
    )
    .expect("SECOND draggable box");
    let second_drag = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(second_path.clone(), Vec::new(), 603),
    )
    .expect("SECOND drag");
    let second_button = scene_object_handle(
        &fx.artboard,
        &SceneObject::nested(second_path.clone(), card::BUTTON),
    )
    .expect("SECOND button");

    let second_host = fx.object_at(page::SECOND);
    let start = nested_box_page_center(&second_host, &second_box);
    let rest_world = fx.world_translation(&second_box);
    let rest_xy = fx.authored_xy(&second_box);

    // Drag SECOND's box right by 80 points.
    let drag_out = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 1, 0.0),
            ptr(PointerKind::Move, start.x + 80.0, start.y, 1, 0.05),
        ],
    );
    let expected = held_displacement(80.0);
    approx(fx.displacement(&second_drag), expected);
    approx(fx.drag_offset(&second_box).x, expected);
    approx(fx.world_translation(&second_box).x, rest_world.x + expected);
    assert_eq!(fx.authored_xy(&second_box), rest_xy);
    assert_eq!(fx.drag_offset(&first_box), Vec2D::default());
    assert!(
        drag_out.taken_pointers.contains(&1),
        "nested drag must mark pointer taken"
    );
    approx(fx.opacity(&second_button), expected / 100.0);

    // Lift at +80 points: must report swipe on PagePlayer::Output and spring back.
    let lift_out = fx.step(
        0.016,
        &[ptr(PointerKind::Up, start.x + 80.0, start.y, 1, 0.1)],
    );
    assert_eq!(
        lift_out.swipes.len(),
        1,
        "swipe inside nested artboard must be reported on PagePlayer::Output"
    );
    assert_eq!(lift_out.swipes[0].direction, SwipeDirection::Right);
    assert_eq!(lift_out.swipes[0].object, ObjectRef::Id(600));
    assert_eq!(lift_out.swipes[0].path, second_path);
    assert!(lift_out.swipes[0].rows.is_empty());
    assert_eq!(
        scene_object_handle(&fx.artboard, &lift_out.swipes[0].scene_object()),
        Ok(second_box.clone()),
        "host must resolve the exact nested box from SwipeReport"
    );
    assert!(
        second_drag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "nested drag source must spring back after lift"
    );

    // Mid-flight spring-back updates displacement and follow target; settles to 0.
    fx.step(0.1, &[]);
    let mid = fx.displacement(&second_drag);
    assert!(mid > 0.0 && mid < expected, "mid spring-back was {mid}");
    approx(fx.opacity(&second_button), mid / 100.0);
    for _ in 0..30 {
        fx.step(0.016, &[]);
    }
    approx(fx.displacement(&second_drag), 0.0);
    approx(fx.drag_offset(&second_box).x, 0.0);
    approx(fx.world_translation(&second_box).x, rest_world.x);
    approx(fx.opacity(&second_button), 0.0);

    // Swiping SECOND then FIRST in one step preserves lift order and
    // disambiguates the two instances by path.
    let first_host = fx.object_at(page::FIRST);
    let first_start = nested_box_page_center(&first_host, &first_box);
    let two_swipes = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 10, 2.0),
            ptr(PointerKind::Move, start.x + 80.0, start.y, 10, 2.02),
            ptr(PointerKind::Up, start.x + 80.0, start.y, 10, 2.04),
            ptr(PointerKind::Down, first_start.x, first_start.y, 11, 2.05),
            ptr(
                PointerKind::Move,
                first_start.x - 80.0,
                first_start.y,
                11,
                2.07,
            ),
            ptr(
                PointerKind::Up,
                first_start.x - 80.0,
                first_start.y,
                11,
                2.09,
            ),
        ],
    );
    assert_eq!(two_swipes.swipes.len(), 2);
    assert_eq!(two_swipes.swipes[0].path, second_path);
    assert_eq!(two_swipes.swipes[0].direction, SwipeDirection::Right);
    assert_eq!(
        scene_object_handle(&fx.artboard, &two_swipes.swipes[0].scene_object()),
        Ok(second_box)
    );
    assert_eq!(two_swipes.swipes[1].path, first_path);
    assert_eq!(two_swipes.swipes[1].direction, SwipeDirection::Left);
    assert_eq!(
        scene_object_handle(&fx.artboard, &two_swipes.swipes[1].scene_object()),
        Ok(first_box)
    );
}

/// A drag source inside a keyed list row must accept pointers, draw its held
/// translate, drive a follow source, spring back on lift, and report its
/// committed swipe on `PagePlayer::Output::swipes`.
#[test]
fn drag_swipe_spring_back_and_follow_inside_keyed_list_row() {
    use crate::keyed_rows_fixture::{Cards, card, keyed_plans_fixture, page};
    use crate::{RuntimeGeometryHitPathSegment, RuntimeListRowKey};

    let bytes = keyed_plans_fixture(Cards::Keyed);
    let mut fx = DragFixture::from_bytes(&bytes);
    fx.step(0.016, &[]);

    let page_global_id =
        crate::host_semantics::source_artboard_global_id(&fx.artboard.native_handle())
            .expect("page global id");
    let list_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::CARDS,
    }];
    let alpha_row = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: page::CARDS,
        key: b"alpha".as_slice().into(),
    }];
    let beta_row = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: page::CARDS,
        key: b"beta".as_slice().into(),
    }];

    // Mount two keyed rows and create a draggable box + PropertyTransition
    // (+ follow on beta) in both rows.
    let alpha_target = SceneObject::in_rows(list_path.clone(), alpha_row.clone(), 0);
    let beta_target = SceneObject::in_rows(list_path.clone(), beta_row.clone(), 0);
    fx.run_driver_once(move |scene| {
        let cards = SceneObject::root(page::CARDS);
        scene.mount_row(&cards, b"alpha").expect("mount alpha");
        scene.mount_row(&cards, b"beta").expect("mount beta");
        scene
            .apply_commands(&alpha_target, &attach_drag_and_follow_commands(700, None))
            .expect("attach drag in alpha");
        scene
            .apply_commands(
                &beta_target,
                &attach_drag_and_follow_commands(800, Some(card::BUTTON as u32)),
            )
            .expect("attach drag + follow in beta");
    });
    fx.step(0.016, &[]);

    let alpha_box = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(list_path.clone(), alpha_row.clone(), 700),
    )
    .expect("alpha draggable box");
    let beta_box = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(list_path.clone(), beta_row.clone(), 800),
    )
    .expect("beta draggable box");
    let beta_drag = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(list_path.clone(), beta_row.clone(), 803),
    )
    .expect("beta drag");
    let beta_button = scene_object_handle(
        &fx.artboard,
        &SceneObject::in_rows(list_path.clone(), beta_row.clone(), card::BUTTON),
    )
    .expect("beta button");

    let list = fx.object_at(page::CARDS);
    let start = list_row_box_page_center(&list, 1, &beta_box);
    let rest_world = fx.world_translation(&beta_box);
    let rest_xy = fx.authored_xy(&beta_box);

    // Drag beta's box right by 80 points.
    let drag_out = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 1, 0.0),
            ptr(PointerKind::Move, start.x + 80.0, start.y, 1, 0.05),
        ],
    );
    let expected = held_displacement(80.0);
    approx(fx.displacement(&beta_drag), expected);
    approx(fx.drag_offset(&beta_box).x, expected);
    approx(fx.world_translation(&beta_box).x, rest_world.x + expected);
    assert_eq!(fx.authored_xy(&beta_box), rest_xy);
    assert_eq!(fx.drag_offset(&alpha_box), Vec2D::default());
    assert!(
        drag_out.taken_pointers.contains(&1),
        "list row drag must mark pointer taken"
    );
    approx(fx.opacity(&beta_button), expected / 100.0);

    // Lift at +80 points: must report swipe on PagePlayer::Output and spring back.
    let lift_out = fx.step(
        0.016,
        &[ptr(PointerKind::Up, start.x + 80.0, start.y, 1, 0.1)],
    );
    assert_eq!(
        lift_out.swipes.len(),
        1,
        "swipe inside keyed list row must be reported on PagePlayer::Output"
    );
    assert_eq!(lift_out.swipes[0].direction, SwipeDirection::Right);
    assert_eq!(lift_out.swipes[0].object, ObjectRef::Id(800));
    assert_eq!(lift_out.swipes[0].path, list_path);
    assert_eq!(lift_out.swipes[0].rows, beta_row);
    assert_eq!(
        scene_object_handle(&fx.artboard, &lift_out.swipes[0].scene_object()),
        Ok(beta_box.clone()),
        "host must resolve the exact keyed list row box from SwipeReport"
    );
    assert!(
        beta_drag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "list row drag source must spring back after lift"
    );

    fx.step(0.1, &[]);
    let mid = fx.displacement(&beta_drag);
    assert!(mid > 0.0 && mid < expected, "mid spring-back was {mid}");
    approx(fx.opacity(&beta_button), mid / 100.0);
    for _ in 0..30 {
        fx.step(0.016, &[]);
    }
    approx(fx.displacement(&beta_drag), 0.0);
    approx(fx.drag_offset(&beta_box).x, 0.0);
    approx(fx.world_translation(&beta_box).x, rest_world.x);
    approx(fx.opacity(&beta_button), 0.0);

    // Swiping beta then alpha in one step preserves lift order and names each
    // row with its mounted key.
    let alpha_start = list_row_box_page_center(&list, 0, &alpha_box);
    let two_rows = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 10, 2.0),
            ptr(PointerKind::Move, start.x + 80.0, start.y, 10, 2.02),
            ptr(PointerKind::Up, start.x + 80.0, start.y, 10, 2.04),
            ptr(PointerKind::Down, alpha_start.x, alpha_start.y, 11, 2.05),
            ptr(
                PointerKind::Move,
                alpha_start.x - 80.0,
                alpha_start.y,
                11,
                2.07,
            ),
            ptr(
                PointerKind::Up,
                alpha_start.x - 80.0,
                alpha_start.y,
                11,
                2.09,
            ),
        ],
    );
    assert_eq!(two_rows.swipes.len(), 2);
    assert_eq!(two_rows.swipes[0].path, list_path);
    assert_eq!(two_rows.swipes[0].rows, beta_row);
    assert_eq!(two_rows.swipes[0].direction, SwipeDirection::Right);
    assert_eq!(
        scene_object_handle(&fx.artboard, &two_rows.swipes[0].scene_object()),
        Ok(beta_box)
    );
    assert_eq!(two_rows.swipes[1].path, list_path);
    assert_eq!(two_rows.swipes[1].rows, alpha_row);
    assert_eq!(two_rows.swipes[1].direction, SwipeDirection::Left);
    assert_eq!(
        scene_object_handle(&fx.artboard, &two_rows.swipes[1].scene_object()),
        Ok(alpha_box)
    );
}

// ============================================================================
// UNIV-8119 Finding 3: reset, command Drop, and replace_instance mid-drag
// ============================================================================

/// `SceneWriter::reset` on a dragged box (on root, inside a nested artboard, or
/// via its nested artboard host) must clear the held displacement, stop any
/// spring-back, and drop the proxy's active gesture so a later move or lift of
/// the abandoned pointer neither moves the box nor reports a swipe.
#[test]
fn reset_of_dragged_box_clears_offset_spring_back_and_gesture() {
    use crate::RuntimeGeometryHitPathSegment;
    use crate::occurrence_fixture::{PageMachine, page, two_uses_fixture};

    let bytes = build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        armed_negative: true,
        transition_duration: Some(0.4),
        ..Default::default()
    });
    let mut fx = DragFixture::from_bytes(&bytes);
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);
    let rest_world = fx.world_translation(&card);

    // (a) Reset dragged box mid-drag on root artboard.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 130.0, 50.0, 1, 0.05),
        ],
    );
    approx(fx.displacement(&drag), held_displacement(80.0));
    approx(fx.drag_offset(&card).x, held_displacement(80.0));

    let reset_changed = std::rc::Rc::new(std::cell::Cell::new(false));
    let reset_changed_w = reset_changed.clone();
    fx.run_driver_once(move |scene| {
        let changed = scene
            .reset(&SceneObject::root(CARD_IDX))
            .expect("reset card");
        reset_changed_w.set(changed);
    });
    assert!(
        reset_changed.get(),
        "resetting a dragged box must report changed"
    );
    approx(fx.displacement(&drag), 0.0);
    approx(fx.drag_offset(&card).x, 0.0);
    approx(fx.world_translation(&card).x, rest_world.x);
    assert!(
        !drag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "reset must clear drag state immediately without starting spring-back"
    );

    // Abandoned pointer moves and lifts after reset: no movement, no swipe.
    let after_reset = fx.step(
        0.016,
        &[
            ptr(PointerKind::Move, 160.0, 50.0, 1, 0.1),
            ptr(PointerKind::Up, 160.0, 50.0, 1, 0.12),
        ],
    );
    assert!(
        after_reset.swipes.is_empty(),
        "abandoned pointer lifting after reset must not commit a swipe"
    );
    approx(fx.displacement(&drag), 0.0);
    approx(fx.drag_offset(&card).x, 0.0);

    // A fresh drag after reset still works normally.
    let fresh = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.2),
            ptr(PointerKind::Move, 130.0, 50.0, 1, 0.25),
            ptr(PointerKind::Up, 130.0, 50.0, 1, 0.3),
        ],
    );
    assert_eq!(fresh.swipes.len(), 1);
    assert!(
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );

    // (b) Reset during spring-back clears spring-back and offset at once.
    fx.step(0.05, &[]);
    assert!(fx.displacement(&drag) > 1.0);
    let spring_reset = std::rc::Rc::new(std::cell::Cell::new(false));
    let spring_reset_w = spring_reset.clone();
    fx.run_driver_once(move |scene| {
        let changed = scene
            .reset(&SceneObject::root(CARD_IDX))
            .expect("reset springing card");
        spring_reset_w.set(changed);
    });
    assert!(spring_reset.get());
    approx(fx.displacement(&drag), 0.0);
    approx(fx.drag_offset(&card).x, 0.0);
    assert!(
        !drag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );

    // (c) Resetting a box inside a nested artboard occurrence, and resetting
    //     the nested artboard host itself, both clear offset and gesture.
    let nested_bytes = two_uses_fixture(PageMachine::OneLayer);
    let mut nfx = DragFixture::from_bytes(&nested_bytes);
    nfx.step(0.016, &[]);
    let page_global_id =
        crate::host_semantics::source_artboard_global_id(&nfx.artboard.native_handle())
            .expect("page global id");
    let second_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::SECOND,
    }];
    let second_target = SceneObject::nested(second_path.clone(), 0);
    nfx.run_driver_once(move |scene| {
        scene
            .apply_commands(&second_target, &attach_drag_and_follow_commands(600, None))
            .expect("attach drag in SECOND");
    });
    nfx.step(0.016, &[]);
    let second_box = scene_object_handle(
        &nfx.artboard,
        &SceneObject::created(second_path.clone(), Vec::new(), 600),
    )
    .expect("SECOND box");
    let second_drag = scene_object_handle(
        &nfx.artboard,
        &SceneObject::created(second_path.clone(), Vec::new(), 603),
    )
    .expect("SECOND drag");
    let second_host = nfx.object_at(page::SECOND);
    let start = nested_box_page_center(&second_host, &second_box);

    // Reset the box inside the nested occurrence mid-drag.
    nfx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 1, 0.0),
            ptr(PointerKind::Move, start.x + 80.0, start.y, 1, 0.05),
        ],
    );
    approx(nfx.displacement(&second_drag), held_displacement(80.0));
    let nested_box_obj = SceneObject::created(second_path.clone(), Vec::new(), 600);
    nfx.run_driver_once(move |scene| {
        assert!(scene.reset(&nested_box_obj).expect("reset nested box"));
    });
    approx(nfx.displacement(&second_drag), 0.0);
    approx(nfx.drag_offset(&second_box).x, 0.0);
    assert!(
        !second_drag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );
    let abandoned = nfx.step(
        0.016,
        &[
            ptr(PointerKind::Move, start.x + 120.0, start.y, 1, 0.1),
            ptr(PointerKind::Up, start.x + 120.0, start.y, 1, 0.12),
        ],
    );
    assert!(abandoned.swipes.is_empty());
    approx(nfx.drag_offset(&second_box).x, 0.0);

    // Reset the nested artboard host mid-drag.
    nfx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 2, 1.0),
            ptr(PointerKind::Move, start.x + 80.0, start.y, 2, 1.05),
        ],
    );
    approx(nfx.displacement(&second_drag), held_displacement(80.0));
    nfx.run_driver_once(move |scene| {
        assert!(
            scene
                .reset(&SceneObject::root(page::SECOND))
                .expect("reset host")
        );
    });
    approx(nfx.displacement(&second_drag), 0.0);
    approx(nfx.drag_offset(&second_box).x, 0.0);
    assert!(
        !second_drag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );
    let abandoned_host = nfx.step(
        0.016,
        &[
            ptr(PointerKind::Move, start.x + 120.0, start.y, 2, 1.1),
            ptr(PointerKind::Up, start.x + 120.0, start.y, 2, 1.12),
        ],
    );
    assert!(abandoned_host.swipes.is_empty());
    approx(nfx.drag_offset(&second_box).x, 0.0);
}

/// Dropping the `DragSource` record mid-drag, dropping the dragged box
/// mid-drag, and calling `SceneWriter::replace_instance` on its nested
/// artboard host mid-drag each leave no stranded offset, no phantom swipe, and
/// no blocked pointer.
#[test]
fn drop_of_drag_record_or_box_and_replace_instance_mid_drag() {
    use crate::RuntimeGeometryHitPathSegment;
    use crate::occurrence_fixture::{PageMachine, page, two_uses_fixture};

    // (a) Drop the DragSource record mid-drag -> parent box offset clears to 0
    //     immediately and later Move/Up emits no swipe.
    let bytes = two_uses_fixture(PageMachine::OneLayer);
    let mut fx = DragFixture::from_bytes(&bytes);
    fx.run_driver_once(|scene| {
        scene
            .apply_commands(
                &SceneObject::root(0),
                &attach_drag_and_follow_commands(400, None),
            )
            .expect("create draggable box 400");
        scene
            .apply_commands(
                &SceneObject::root(0),
                &attach_drag_and_follow_commands(500, None),
            )
            .expect("create draggable box 500");
    });
    fx.step(0.016, &[]);

    let box400 = fx.command_object(400);
    let box400_bounds = box400
        .with(|o| {
            o.as_layout_component()
                .expect("LayoutComponent")
                .layout_bounds()
        })
        .expect("bounds 400");
    let c400 = Vec2D::new(
        (box400_bounds.left() + box400_bounds.right()) * 0.5,
        (box400_bounds.top() + box400_bounds.bottom()) * 0.5,
    );
    let rest400 = fx.world_translation(&box400);

    // (a) Command::Drop on the DragSource record directly is refused with
    //     DropNotLayoutBox (only layout boxes may be dropped), and the refusal
    //     leaves the active drag intact until it lifts cleanly.
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, c400.x, c400.y, 1, 0.0),
            ptr(PointerKind::Move, c400.x + 80.0, c400.y, 1, 0.05),
        ],
    );
    approx(fx.drag_offset(&box400).x, held_displacement(80.0));

    let drop_record_refusal = std::rc::Rc::new(std::cell::RefCell::new(None));
    let drop_record_refusal_w = drop_record_refusal.clone();
    fx.run_driver_once(move |scene| {
        let res = scene.apply_commands(
            &SceneObject::root(0),
            &[Command::Drop {
                element: ObjectRef::Id(403),
                exit: None,
            }],
        );
        *drop_record_refusal_w.borrow_mut() = Some(res.unwrap_err());
    });
    assert!(matches!(
        drop_record_refusal.borrow().as_ref(),
        Some(crate::page_player::CommandRefusal::Batch(err))
            if err.problem == BatchProblem::DropNotLayoutBox(ObjectRef::Id(403))
    ));
    // Active drag is still held and finishes cleanly on lift.
    approx(fx.drag_offset(&box400).x, held_displacement(80.0));
    let lift400 = fx.step(
        0.016,
        &[ptr(PointerKind::Up, c400.x + 80.0, c400.y, 1, 0.1)],
    );
    assert_eq!(lift400.swipes.len(), 1);
    for _ in 0..30 {
        fx.step(0.016, &[]);
    }
    approx(fx.drag_offset(&box400).x, 0.0);
    approx(fx.world_translation(&box400).x, rest400.x);

    // (b) Drop the dragged LayoutComponent box mid-drag -> no phantom swipe,
    //     and pointer 1 can subsequently drag another box cleanly.
    let box500 = fx.command_object(500);
    let box500_bounds = box500
        .with(|o| {
            o.as_layout_component()
                .expect("LayoutComponent")
                .layout_bounds()
        })
        .expect("bounds 500");
    let c500 = Vec2D::new(
        (box500_bounds.left() + box500_bounds.right()) * 0.5,
        (box500_bounds.top() + box500_bounds.bottom()) * 0.5,
    );
    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, c500.x, c500.y, 1, 1.0),
            ptr(PointerKind::Move, c500.x + 80.0, c500.y, 1, 1.05),
        ],
    );
    approx(fx.drag_offset(&box500).x, held_displacement(80.0));
    fx.run_driver_once(|scene| {
        scene
            .apply_commands(
                &SceneObject::root(0),
                &[Command::Drop {
                    element: ObjectRef::Id(500),
                    exit: None,
                }],
            )
            .expect("drop box 500 mid-drag");
    });
    let after_drop_box = fx.step(
        0.016,
        &[
            ptr(PointerKind::Move, c500.x + 120.0, c500.y, 1, 1.1),
            ptr(PointerKind::Up, c500.x + 120.0, c500.y, 1, 1.12),
        ],
    );
    assert!(after_drop_box.swipes.is_empty());

    // (c) `SceneWriter::replace_instance` of a nested artboard host mid-drag:
    //     clears the old drag, emits no phantom swipe, and leaves the host and
    //     siblings ready for subsequent drags.
    let page_global_id =
        crate::host_semantics::source_artboard_global_id(&fx.artboard.native_handle())
            .expect("page global id");
    let first_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::FIRST,
    }];
    let second_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: page::SECOND,
    }];
    let first_target = SceneObject::nested(first_path.clone(), 0);
    let second_target = SceneObject::nested(second_path.clone(), 0);
    fx.run_driver_once(move |scene| {
        scene
            .apply_commands(&first_target, &attach_drag_and_follow_commands(700, None))
            .expect("attach drag in FIRST");
        scene
            .apply_commands(&second_target, &attach_drag_and_follow_commands(800, None))
            .expect("attach drag in SECOND");
    });
    fx.step(0.016, &[]);

    let second_box = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(second_path.clone(), Vec::new(), 800),
    )
    .expect("SECOND box");
    let second_host = fx.object_at(page::SECOND);
    let start_second = nested_box_page_center(&second_host, &second_box);

    fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start_second.x, start_second.y, 1, 2.0),
            ptr(
                PointerKind::Move,
                start_second.x + 80.0,
                start_second.y,
                1,
                2.05,
            ),
        ],
    );
    approx(fx.drag_offset(&second_box).x, held_displacement(80.0));

    fx.run_driver_once(|scene| {
        assert!(
            scene
                .replace_instance(&SceneObject::root(page::SECOND))
                .expect("replace SECOND instance mid-drag")
        );
    });
    // Old command-created box is gone from the fresh instance; abandoned
    // pointer Move/Up produces no swipe.
    assert!(
        scene_object_handle(
            &fx.artboard,
            &SceneObject::created(second_path.clone(), Vec::new(), 800),
        )
        .is_err()
    );
    let after_replace = fx.step(
        0.016,
        &[
            ptr(
                PointerKind::Move,
                start_second.x + 120.0,
                start_second.y,
                1,
                2.1,
            ),
            ptr(
                PointerKind::Up,
                start_second.x + 120.0,
                start_second.y,
                1,
                2.12,
            ),
        ],
    );
    assert!(after_replace.swipes.is_empty());

    // Sibling FIRST can still be dragged cleanly by the same pointer id.
    let first_box = scene_object_handle(
        &fx.artboard,
        &SceneObject::created(first_path.clone(), Vec::new(), 700),
    )
    .expect("FIRST box");
    let first_host = fx.object_at(page::FIRST);
    let start_first = nested_box_page_center(&first_host, &first_box);
    let sibling_swipe = fx.step(
        0.016,
        &[
            ptr(PointerKind::Down, start_first.x, start_first.y, 1, 3.0),
            ptr(
                PointerKind::Move,
                start_first.x + 80.0,
                start_first.y,
                1,
                3.05,
            ),
            ptr(PointerKind::Up, start_first.x + 80.0, start_first.y, 1, 3.1),
        ],
    );
    assert_eq!(sibling_swipe.swipes.len(), 1);
    assert_eq!(sibling_swipe.swipes[0].path, first_path);
}

#[test]
fn a_static_page_with_a_drag_source_takes_a_swipe() {
    use V::{B, F, S, U};
    let static_drag_page = {
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("static_drag")),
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
        obj(
            &mut b,
            "LayoutComponent",
            &[("name", S("card")), ("parentId", U(0)), ("styleId", U(4))],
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
            "DragSource",
            &[
                ("parentId", U(3)),
                ("axis", U(1)),
                ("armedPositive", B(true)),
                ("armedNegative", B(false)),
            ],
        ); // 6
        b
    };

    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &static_drag_page,
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        None,
        None,
        None,
    )
    .expect("import static drag fixture");
    let native_ab = file
        .with_file(File::artboard_default)
        .expect("default artboard");
    let mut artboard = ArtboardInstance::from_native_handle(file.clone(), 0, native_ab);
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();

    let step = |player: &PagePlayer,
                artboard: &mut ArtboardInstance,
                playback: &mut Playback,
                pointers: &[Pointer]| {
        let mut pending = player
            .operation(
                artboard,
                playback,
                Step {
                    elapsed_seconds: 0.016,
                    pointers: pointers.to_vec(),
                    ..Step::default()
                },
                None,
                &[],
                None,
                None,
                false,
                None,
                |_| (),
            )
            .expect("static drag step succeeds");
        let output = pending.output.take().expect("step output");
        pending.commit();
        output
    };

    // First step lays out the page and binds the pointer router for the DragSource.
    let settle = step(&player, &mut artboard, &mut playback, &[]);
    assert!(settle.swipes.is_empty());

    // Drag right past 64 points on the static page and lift: commits a Right swipe.
    let out = step(
        &player,
        &mut artboard,
        &mut playback,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
            ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1),
        ],
    );
    assert_eq!(
        out.swipes,
        vec![SwipeReport {
            object: ObjectRef::Loaded(3),
            path: Vec::new(),
            rows: Vec::new(),
            direction: SwipeDirection::Right,
        }]
    );
}

/// On a routed static page, a released drag with a `PropertyTransition`
/// advances its spring-back over real elapsed time (both short of 64 points
/// and past 64 points), returns to rest (`drag_offset == 0`), and then
/// settles (`!keep_going && !dirty && settled`) without advancing endlessly
/// (UNIV-8121 item 2).
#[test]
fn static_page_drag_source_springs_back_and_settles() {
    use V::{B, F, S, U};
    let static_drag_page = {
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("static_drag_spring")),
                ("width", F(300.0)),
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
        obj(
            &mut b,
            "LayoutComponent",
            &[("name", S("card")), ("parentId", U(0)), ("styleId", U(4))],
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
            "DragSource",
            &[
                ("parentId", U(3)),
                ("axis", U(1)),
                ("armedPositive", B(true)),
                ("armedNegative", B(false)),
            ],
        ); // 6
        obj(
            &mut b,
            "PropertyTransition",
            &[
                ("parentId", U(3)),
                ("propertyKey", U(u64::from(X_KEY))),
                ("duration", F(0.3)),
            ],
        ); // 7
        b
    };

    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &static_drag_page,
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        None,
        None,
        None,
    )
    .expect("import static drag spring fixture");
    let native_ab = file
        .with_file(File::artboard_default)
        .expect("default artboard");
    let mut artboard = ArtboardInstance::from_native_handle(file.clone(), 0, native_ab);
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();

    let step = |player: &PagePlayer,
                artboard: &mut ArtboardInstance,
                playback: &mut Playback,
                elapsed_seconds: f32,
                pointers: &[Pointer]| {
        let mut pending = player
            .operation(
                artboard,
                playback,
                Step {
                    elapsed_seconds,
                    pointers: pointers.to_vec(),
                    ..Step::default()
                },
                None,
                &[],
                None,
                None,
                false,
                None,
                |_| (),
            )
            .expect("static drag step succeeds");
        let output = pending.output.take().expect("step output");
        pending.commit();
        output
    };

    let card = artboard
        .native_handle()
        .with_artboard(|ab| ab.base.objects()[3].clone())
        .expect("card");
    let drag = artboard
        .native_handle()
        .with_artboard(|ab| ab.base.objects()[6].clone())
        .expect("drag");
    let displacement = |drag: &CoreHandle| {
        drag.with_downcast::<DragSource, _>(DragSource::displacement)
            .unwrap()
    };
    let springing = |drag: &CoreHandle| {
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    };
    let drag_offset_x = |card: &CoreHandle| {
        card.with(|o| o.as_layout_component().expect("layout").drag_offset().x)
            .unwrap()
    };

    // Settle initial frame and verify idle static page is settled.
    step(&player, &mut artboard, &mut playback, 0.016, &[]);
    let quiet = step(&player, &mut artboard, &mut playback, 0.016, &[]);
    assert!(!quiet.keep_going && !quiet.dirty && quiet.settled);

    // 1. Drag short of 64 points (+30pt, past start distance), lift, spring back and settle.
    let drag_short = step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 80.0, 50.0, 1, 0.05),
        ],
    );
    assert!(drag_short.swipes.is_empty());
    let held_short = held_displacement(30.0);
    approx(displacement(&drag), held_short);
    approx(drag_offset_x(&card), held_short);

    let lift_short = step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[ptr(PointerKind::Up, 80.0, 50.0, 1, 0.1)],
    );
    assert!(lift_short.swipes.is_empty());
    assert!(
        springing(&drag),
        "short drag must enter spring-back on lift"
    );
    assert!(
        lift_short.keep_going && !lift_short.settled,
        "static page must owe time while spring-back is in flight"
    );

    let mid_short = step(&player, &mut artboard, &mut playback, 0.1, &[]);
    let mid_disp = displacement(&drag);
    assert!(
        mid_disp > 0.0 && mid_disp < held_short,
        "short spring-back must move toward 0 over elapsed time; got {mid_disp} (start {held_short})"
    );
    assert!(mid_short.keep_going && !mid_short.settled);

    let land_short = step(&player, &mut artboard, &mut playback, 0.3, &[]);
    approx(displacement(&drag), 0.0);
    approx(drag_offset_x(&card), 0.0);
    assert!(!springing(&drag));
    assert!(land_short.settled);
    let after_short = step(&player, &mut artboard, &mut playback, 0.016, &[]);
    assert!(
        !after_short.keep_going && !after_short.dirty && after_short.settled,
        "static page must settle once short spring-back finishes"
    );

    // 2. Drag past 64 points (+100pt), lift (commits Right swipe), spring back and settle.
    let _drag_past = step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 2, 1.0),
            ptr(PointerKind::Move, 150.0, 50.0, 2, 1.05),
        ],
    );
    let held_past = held_displacement(100.0);
    approx(displacement(&drag), held_past);

    let lift_past = step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[ptr(PointerKind::Up, 150.0, 50.0, 2, 1.1)],
    );
    assert_eq!(lift_past.swipes.len(), 1);
    assert_eq!(lift_past.swipes[0].direction, SwipeDirection::Right);
    assert!(springing(&drag), "committed swipe must spring back on lift");
    assert!(lift_past.keep_going && !lift_past.settled);

    let mid_past = step(&player, &mut artboard, &mut playback, 0.1, &[]);
    let mid_past_disp = displacement(&drag);
    assert!(
        mid_past_disp > 0.0 && mid_past_disp < held_past,
        "past-64 spring-back must move toward 0 over elapsed time; got {mid_past_disp} (start {held_past})"
    );
    assert!(mid_past.keep_going && !mid_past.settled);

    let land_past = step(&player, &mut artboard, &mut playback, 0.3, &[]);
    approx(displacement(&drag), 0.0);
    approx(drag_offset_x(&card), 0.0);
    assert!(!springing(&drag));
    assert!(land_past.settled);
    let after_past = step(&player, &mut artboard, &mut playback, 0.016, &[]);
    assert!(
        !after_past.keep_going && !after_past.dirty && after_past.settled,
        "static page must settle once past-64 spring-back finishes"
    );
}

/// On a routed static page, a springing drag source inside a nested host owes
/// time while the host advances its child, stops owing time (without
/// cancelling the spring-back) when the host is paused or collapsed mid-spring,
/// and owes time again until the spring-back lands once the host resumes
/// (UNIV-8132 finding 1).
#[test]
fn static_page_nested_host_spring_back_respects_pause_and_collapse() {
    use V::{B, F, S, U};

    let bytes = {
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        // Artboard 0: static page hosting Artboard 1 in a NestedArtboardLayout.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("static_nested_drag_page")),
                ("width", F(300.0)),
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
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S("wrapper")),
                ("parentId", U(0)),
                ("styleId", U(4)),
            ],
        ); // 3
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(3)),
                ("display", U(1)),
                ("widthKind", U(1)),
                ("width", F(200.0)),
                ("heightKind", U(1)),
                ("height", F(120.0)),
            ],
        ); // 5
        obj(
            &mut b,
            "NestedArtboardLayout",
            &[
                ("name", S("host")),
                ("parentId", U(3)),
                ("artboardId", U(1)),
            ],
        ); // 6
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(6)),
                ("display", U(1)),
                ("widthKind", U(1)),
                ("width", F(200.0)),
                ("heightKind", U(1)),
                ("height", F(120.0)),
            ],
        ); // 7

        // Artboard 1: child artboard with a draggable box and spring-back transition.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("nested_drag_card")),
                ("width", F(200.0)),
                ("height", F(120.0)),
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
            &[("name", S("card")), ("parentId", U(0)), ("styleId", U(4))],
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
            "DragSource",
            &[
                ("parentId", U(3)),
                ("axis", U(1)),
                ("armedPositive", B(true)),
                ("armedNegative", B(false)),
            ],
        ); // 6
        obj(
            &mut b,
            "PropertyTransition",
            &[
                ("parentId", U(3)),
                ("propertyKey", U(u64::from(X_KEY))),
                ("duration", F(0.3)),
            ],
        ); // 7
        b
    };

    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        None,
        None,
        None,
    )
    .expect("import static nested drag fixture");
    let native_ab = file
        .with_file(File::artboard_default)
        .expect("default artboard");
    let mut artboard = ArtboardInstance::from_native_handle(file.clone(), 0, native_ab);
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();

    struct OneShot<F: FnOnce(&mut SceneWriter<'_>)>(Option<F>);
    impl<F: FnOnce(&mut SceneWriter<'_>)> HostDriver for OneShot<F> {
        fn drive(
            &mut self,
            _round: DriverRound<'_>,
            scene: &mut SceneWriter<'_>,
        ) -> Result<(), DriverFault> {
            if let Some(run) = self.0.take() {
                run(scene);
            }
            Ok(())
        }
    }

    let step = |player: &PagePlayer,
                artboard: &mut ArtboardInstance,
                playback: &mut Playback,
                elapsed_seconds: f32,
                pointers: &[Pointer]| {
        let mut pending = player
            .operation(
                artboard,
                playback,
                Step {
                    elapsed_seconds,
                    pointers: pointers.to_vec(),
                    ..Step::default()
                },
                None,
                &[],
                None,
                None,
                false,
                None,
                |_| (),
            )
            .expect("static nested drag step succeeds");
        let output = pending.output.take().expect("step output");
        pending.commit();
        output
    };

    let set_host_display = |player: &PagePlayer,
                            artboard: &mut ArtboardInstance,
                            playback: &mut Playback,
                            display: u32| {
        player
            .set_driver(Some(Box::new(OneShot(Some(
                move |scene: &mut SceneWriter<'_>| {
                    scene
                        .apply_commands(
                            &SceneObject::root(0),
                            &[Command::Set {
                                object: ObjectRef::Loaded(5),
                                property: DISPLAY_KEY,
                                value: CommandValue::Unsigned(display),
                            }],
                        )
                        .expect("set wrapper display");
                },
            )))))
            .expect("install driver");
        let out = step(player, artboard, playback, 0.016, &[]);
        player.set_driver(None).expect("clear driver");
        out
    };

    let host = artboard
        .native_handle()
        .with_artboard(|ab| ab.base.objects()[6].clone())
        .expect("nested host");
    let child_ab = host
        .with(|o| o.as_nested_artboard()?.artboard_instance_default())
        .flatten()
        .expect("hosted child artboard");
    let card = child_ab
        .with_artboard(|ab| ab.base.objects()[3].clone())
        .expect("nested card");
    let drag = child_ab
        .with_artboard(|ab| ab.base.objects()[6].clone())
        .expect("nested drag");

    let displacement = |drag: &CoreHandle| {
        drag.with_downcast::<DragSource, _>(DragSource::displacement)
            .unwrap()
    };
    let springing = |drag: &CoreHandle| {
        drag.with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    };
    let drag_offset_x = |card: &CoreHandle| {
        card.with(|o| o.as_layout_component().expect("layout").drag_offset().x)
            .unwrap()
    };
    let host_collapsed = |host: &CoreHandle| {
        host.with(|o| o.as_component().expect("component").is_collapsed())
            .unwrap()
    };
    let set_host_paused = |host: &CoreHandle, paused: bool| {
        host.with_mut(|o| {
            o.as_nested_artboard_mut()
                .expect("nested artboard")
                .base
                .set_is_paused_value(paused);
        });
    };

    // Settle initial frame.
    step(&player, &mut artboard, &mut playback, 0.016, &[]);
    let quiet = step(&player, &mut artboard, &mut playback, 0.016, &[]);
    assert!(!quiet.keep_going && !quiet.dirty && quiet.settled);

    let start = nested_box_page_center(&host, &card);
    let held_30 = held_displacement(30.0);

    // 1. Existing unpaused and uncollapsed case: spring-back runs to 0 and settles.
    step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 1, 0.0),
            ptr(PointerKind::Move, start.x + 30.0, start.y, 1, 0.05),
        ],
    );
    approx(displacement(&drag), held_30);
    let lift_unpaused = step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[ptr(PointerKind::Up, start.x + 30.0, start.y, 1, 0.1)],
    );
    assert!(springing(&drag));
    assert!(lift_unpaused.keep_going && !lift_unpaused.settled);
    let mid_unpaused = step(&player, &mut artboard, &mut playback, 0.1, &[]);
    let mid_unpaused_disp = displacement(&drag);
    assert!(
        mid_unpaused_disp > 0.0 && mid_unpaused_disp < held_30,
        "unpaused nested spring-back advances: {mid_unpaused_disp}"
    );
    assert!(mid_unpaused.keep_going && !mid_unpaused.settled);
    let land_unpaused = step(&player, &mut artboard, &mut playback, 0.3, &[]);
    approx(displacement(&drag), 0.0);
    approx(drag_offset_x(&card), 0.0);
    assert!(!springing(&drag));
    assert!(land_unpaused.settled);
    let after_unpaused = step(&player, &mut artboard, &mut playback, 0.016, &[]);
    assert!(!after_unpaused.keep_going && !after_unpaused.dirty && after_unpaused.settled);

    // 2. Host paused mid-spring: keep_going becomes false and stays false without
    // cancelling the spring-back; resuming owes time again and lands the spring-back.
    step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 2, 1.0),
            ptr(PointerKind::Move, start.x + 30.0, start.y, 2, 1.05),
        ],
    );
    step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[ptr(PointerKind::Up, start.x + 30.0, start.y, 2, 1.1)],
    );
    let mid_before_pause = step(&player, &mut artboard, &mut playback, 0.05, &[]);
    let paused_disp = displacement(&drag);
    assert!(
        paused_disp > 0.0 && paused_disp < held_30,
        "mid-spring displacement before pause: {paused_disp}"
    );
    assert!(mid_before_pause.keep_going && !mid_before_pause.settled);

    set_host_paused(&host, true);
    let paused_1 = step(&player, &mut artboard, &mut playback, 0.1, &[]);
    assert!(
        !paused_1.keep_going && paused_1.settled,
        "paused host must not owe time on step 1: keep_going={} settled={}",
        paused_1.keep_going,
        paused_1.settled
    );
    let paused_2 = step(&player, &mut artboard, &mut playback, 0.1, &[]);
    assert!(
        !paused_2.keep_going && !paused_2.dirty && paused_2.settled,
        "paused host must keep resting: keep_going={} dirty={} settled={}",
        paused_2.keep_going,
        paused_2.dirty,
        paused_2.settled
    );
    assert!(
        springing(&drag),
        "pausing the host must not cancel the spring-back"
    );
    approx(displacement(&drag), paused_disp);

    set_host_paused(&host, false);
    let resumed_mid = step(&player, &mut artboard, &mut playback, 0.05, &[]);
    let resumed_disp = displacement(&drag);
    assert!(
        resumed_mid.keep_going && !resumed_mid.settled,
        "resuming the host must owe time again"
    );
    assert!(
        resumed_disp > 0.0 && resumed_disp < paused_disp,
        "resumed spring-back must advance from {paused_disp}, got {resumed_disp}"
    );
    let resumed_land = step(&player, &mut artboard, &mut playback, 0.3, &[]);
    approx(displacement(&drag), 0.0);
    approx(drag_offset_x(&card), 0.0);
    assert!(!springing(&drag));
    assert!(resumed_land.settled);
    let after_resume = step(&player, &mut artboard, &mut playback, 0.016, &[]);
    assert!(!after_resume.keep_going && !after_resume.dirty && after_resume.settled);

    // 3. Host collapsed mid-spring (display: none): keep_going becomes false and
    // stays false without cancelling the spring-back; uncollapsing owes time again
    // and lands the spring-back.
    step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[
            ptr(PointerKind::Down, start.x, start.y, 3, 2.0),
            ptr(PointerKind::Move, start.x + 30.0, start.y, 3, 2.05),
        ],
    );
    step(
        &player,
        &mut artboard,
        &mut playback,
        0.016,
        &[ptr(PointerKind::Up, start.x + 30.0, start.y, 3, 2.1)],
    );
    let mid_before_collapse = step(&player, &mut artboard, &mut playback, 0.05, &[]);
    let collapsed_disp = displacement(&drag);
    assert!(
        collapsed_disp > 0.0 && collapsed_disp < held_30,
        "mid-spring displacement before collapse: {collapsed_disp}"
    );
    assert!(mid_before_collapse.keep_going && !mid_before_collapse.settled);

    set_host_display(&player, &mut artboard, &mut playback, DISPLAY_NONE);
    assert!(host_collapsed(&host), "display: none must collapse host");
    let collapsed_after_write = displacement(&drag);
    assert!(
        springing(&drag) && collapsed_after_write > 0.0,
        "collapsing the host must not cancel the spring-back"
    );

    let collapsed_1 = step(&player, &mut artboard, &mut playback, 0.1, &[]);
    assert!(
        !collapsed_1.keep_going && collapsed_1.settled,
        "collapsed host must not owe time on step 1: keep_going={} settled={}",
        collapsed_1.keep_going,
        collapsed_1.settled
    );
    let collapsed_2 = step(&player, &mut artboard, &mut playback, 0.1, &[]);
    assert!(
        !collapsed_2.keep_going && !collapsed_2.dirty && collapsed_2.settled,
        "collapsed host must keep resting: keep_going={} dirty={} settled={}",
        collapsed_2.keep_going,
        collapsed_2.dirty,
        collapsed_2.settled
    );
    assert!(
        springing(&drag),
        "collapsed host must still hold the spring-back"
    );
    approx(displacement(&drag), collapsed_after_write);

    let uncollapsed = set_host_display(&player, &mut artboard, &mut playback, 1);
    assert!(
        !host_collapsed(&host),
        "display: block must uncollapse host"
    );
    assert!(
        uncollapsed.keep_going && !uncollapsed.settled,
        "uncollapsing the host must owe time again"
    );
    let uncollapsed_mid = step(&player, &mut artboard, &mut playback, 0.05, &[]);
    let uncollapsed_disp = displacement(&drag);
    assert!(
        uncollapsed_mid.keep_going && !uncollapsed_mid.settled,
        "spring-back must keep going after uncollapse"
    );
    assert!(
        uncollapsed_disp > 0.0 && uncollapsed_disp < collapsed_after_write,
        "uncollapsed spring-back must advance from {collapsed_after_write}, got {uncollapsed_disp}"
    );
    let uncollapsed_land = step(&player, &mut artboard, &mut playback, 0.3, &[]);
    approx(displacement(&drag), 0.0);
    approx(drag_offset_x(&card), 0.0);
    assert!(!springing(&drag));
    assert!(uncollapsed_land.settled);
    let after_uncollapse = step(&player, &mut artboard, &mut playback, 0.016, &[]);
    assert!(!after_uncollapse.keep_going && !after_uncollapse.dirty && after_uncollapse.settled);
}

// ============================================================================
// Drag start distance and direction acceptance tests
// ============================================================================

fn build_pressable_drag_scene(armed_positive: bool, armed_negative: bool) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("pressable_drag")),
            ("width", F(400.0)),
            ("height", F(400.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    // Card (3..=6): pressable with pressScale + DragSource on X.
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("card")),
            ("parentId", U(0)),
            ("styleId", U(4)),
            ("width", F(100.0)),
            ("height", F(100.0)),
        ],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(100.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
            ("pressable", U(1)),
            ("pressScale", F(0.9)),
        ],
    ); // 5
    obj(
        &mut b,
        "DragSource",
        &[
            ("parentId", U(3)),
            ("axis", U(1)),
            ("armedPositive", B(armed_positive)),
            ("armedNegative", B(armed_negative)),
            ("travel", F(100.0)),
        ],
    ); // 6

    obj(&mut b, "StateMachine", &[("name", S("main"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "ExitState", &[]);
    obj(&mut b, "AnyState", &[]);
    b
}

fn build_directional_drag_in_scroll_scene(
    scroll_direction: u32,
    drag_axis: u32,
    armed_positive: bool,
    armed_negative: bool,
) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("dir_drag_in_scroll")),
            ("width", F(300.0)),
            ("height", F(300.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    // Viewport 3..=5 (200x200)
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("viewport")),
            ("parentId", U(0)),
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
            ("width", F(200.0)),
            ("heightKind", U(1)),
            ("height", F(200.0)),
            ("overflowX", U(2)),
            ("overflowY", U(2)),
        ],
    ); // 5

    // Content 6..=8 (600x600 so both directions can scroll after initial offset) + ScrollConstraint 9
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
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(600.0)),
            ("heightKind", U(1)),
            ("height", F(600.0)),
        ],
    ); // 8
    obj(
        &mut b,
        "ScrollConstraint",
        &[
            ("parentId", U(6)),
            ("directionValue", U(u64::from(scroll_direction))),
            ("threshold", F(10.0)),
            ("interactive", B(true)),
        ],
    ); // 9

    // Draggable row inside scroll content: 10..=13 (500x100)
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("row")), ("parentId", U(6)), ("styleId", U(11))],
    ); // 10
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(10))]); // 11
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(10)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(500.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
        ],
    ); // 12
    obj(
        &mut b,
        "DragSource",
        &[
            ("parentId", U(10)),
            ("axis", U(u64::from(drag_axis))),
            ("armedPositive", B(armed_positive)),
            ("armedNegative", B(armed_negative)),
        ],
    ); // 13

    obj(&mut b, "StateMachine", &[("name", S("main"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "ExitState", &[]);
    obj(&mut b, "AnyState", &[]);
    b
}

#[test]
fn default_start_distance_4_keeps_tap_at_3_9_and_starts_drag_at_4_1() {
    use crate::mechanical_port::source::animation::press_group::PressKind;

    let mut fx = DragFixture::from_bytes(&build_pressable_drag_scene(true, true));
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);
    let pressed_amount = |card: &CoreHandle| {
        card.with(|o| o.as_layout_component().unwrap().pressed_amount())
            .unwrap()
    };

    // Move of 3.9 points along X stays a tap: press look reaches full press,
    // pointer is not taken, displacement stays 0, and lift reports a tap.
    fx.step(0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0)]);
    let below = fx.step(0.15, &[ptr(PointerKind::Move, 53.9, 50.0, 1, 0.15)]);
    assert!(
        below.taken_pointers.is_empty(),
        "3.9 points must not start drag"
    );
    approx(fx.displacement(&drag), 0.0);
    approx(pressed_amount(&card), 1.0);
    let tap_up = fx.step(0.016, &[ptr(PointerKind::Up, 53.9, 50.0, 1, 0.166)]);
    assert_eq!(tap_up.presses.len(), 1, "3.9-point move must report a tap");
    assert_eq!(tap_up.presses[0].kind, PressKind::Tap);
    assert_eq!(tap_up.presses[0].object, ObjectRef::Loaded(CARD_IDX as u32));
    // Let press look settle back to rest.
    fx.step(0.2, &[]);
    approx(pressed_amount(&card), 0.0);

    // Move of 4.1 points along X starts the drag: pointer is taken, box moves
    // by 4.1, press look is cancelled, and lift reports no tap.
    fx.step(0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 2, 0.5)]);
    fx.step(0.15, &[]);
    approx(pressed_amount(&card), 1.0);
    let past = fx.step(0.016, &[ptr(PointerKind::Move, 54.1, 50.0, 2, 0.666)]);
    assert_eq!(past.taken_pointers, vec![2], "4.1 points must start drag");
    approx(fx.displacement(&drag), 4.1);
    let drag_up = fx.step(0.2, &[ptr(PointerKind::Up, 54.1, 50.0, 2, 0.866)]);
    assert!(
        drag_up.presses.is_empty(),
        "4.1-point drag must cancel the tap"
    );
    approx(pressed_amount(&card), 0.0);
}

#[test]
fn unarmed_direction_does_not_move_and_passes_drag_to_sideways_scroll() {
    const SCROLL_IDX: usize = 9;
    const ROW_DRAG_IDX: usize = 13;

    // 1. swipeleft-only box alone: dragged right does not move or report; dragged left moves.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            armed_positive: false,
            armed_negative: true,
            ..Default::default()
        }));
        let drag = fx.object_at(DRAG_IDX);

        let right = fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 130.0, 50.0, 1, 0.05),
            ],
        );
        assert!(
            right.taken_pointers.is_empty(),
            "swipeleft-only box must not take a rightward drag"
        );
        approx(fx.displacement(&drag), 0.0);
        // Reversing leftward after the start was already rejected does not hijack.
        let rev = fx.step(0.016, &[ptr(PointerKind::Move, 10.0, 50.0, 1, 0.07)]);
        assert!(rev.taken_pointers.is_empty());
        approx(fx.displacement(&drag), 0.0);
        let up = fx.step(0.016, &[ptr(PointerKind::Up, 10.0, 50.0, 1, 0.09)]);
        assert!(up.swipes.is_empty());

        // Fresh leftward drag moves as today and reports Left.
        let left = fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 80.0, 50.0, 2, 0.2),
                ptr(PointerKind::Move, 10.0, 50.0, 2, 0.25),
            ],
        );
        assert_eq!(left.taken_pointers, vec![2]);
        approx(fx.displacement(&drag), held_displacement(-70.0));
        let left_up = fx.step(0.016, &[ptr(PointerKind::Up, 10.0, 50.0, 2, 0.3)]);
        assert_eq!(left_up.swipes.len(), 1);
        assert_eq!(left_up.swipes[0].direction, SwipeDirection::Left);
    }

    // 2. swipeleft-only box inside a horizontal scroll (direction = 0):
    //    First scroll content to -100 so dragging right (+40) has room to scroll toward 0.
    {
        let mut fx =
            DragFixture::from_bytes(&build_directional_drag_in_scroll_scene(0, 1, false, true));
        let scroll = fx.object_at(SCROLL_IDX);
        let drag = fx.object_at(ROW_DRAG_IDX);
        scroll
            .with_downcast_mut::<ScrollConstraint, _>(|s| {
                s.set_offset_x(-100.0);
            })
            .unwrap();
        fx.step(0.0, &[]);

        // Dragging right passes through the swipeleft-only box and scrolls the horizontal scroll.
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 90.0, 50.0, 1, 0.05),
            ],
        );
        approx(fx.displacement(&drag), 0.0);
        let sx = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_x)
            .unwrap();
        approx(sx, -60.0);
        fx.step(0.0, &[ptr(PointerKind::Up, 90.0, 50.0, 1, 0.1)]);

        // Dragging left is taken by the swipeleft-only box; scroll stays at -60.
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 80.0, 50.0, 2, 0.2),
                ptr(PointerKind::Move, 40.0, 50.0, 2, 0.25),
            ],
        );
        approx(fx.displacement(&drag), -40.0);
        let sx_after = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_x)
            .unwrap();
        approx(sx_after, -60.0);
        fx.step(0.0, &[ptr(PointerKind::Up, 40.0, 50.0, 2, 0.3)]);
    }

    // 3. Mirrored for swiperight-only box inside a horizontal scroll:
    //    dragging left does not move the box and scrolls the horizontal scroll;
    //    dragging right moves the box and reports Right.
    {
        let mut fx =
            DragFixture::from_bytes(&build_directional_drag_in_scroll_scene(0, 1, true, false));
        let scroll = fx.object_at(SCROLL_IDX);
        let drag = fx.object_at(ROW_DRAG_IDX);

        // Dragging left passes through the swiperight-only box and scrolls the horizontal scroll.
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 90.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 40.0, 50.0, 1, 0.05),
            ],
        );
        approx(fx.displacement(&drag), 0.0);
        let sx = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_x)
            .unwrap();
        approx(sx, -50.0);
        let left_up = fx.step(0.0, &[ptr(PointerKind::Up, 40.0, 50.0, 1, 0.1)]);
        assert!(left_up.swipes.is_empty());

        // Dragging right is taken by the swiperight-only box; scroll stays at -50.
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 20.0, 50.0, 2, 0.2),
                ptr(PointerKind::Move, 90.0, 50.0, 2, 0.25),
            ],
        );
        approx(fx.displacement(&drag), held_displacement(70.0));
        let sx_after = scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_x)
            .unwrap();
        approx(sx_after, -50.0);
        let right_up = fx.step(0.0, &[ptr(PointerKind::Up, 90.0, 50.0, 2, 0.3)]);
        assert_eq!(right_up.swipes.len(), 1);
        assert_eq!(right_up.swipes[0].direction, SwipeDirection::Right);
    }
}

#[test]
fn swipeleft_only_caught_while_springing_back_accepts_rightward_drag_past_rest() {
    // swipeleft-only box with linear 0.6s PropertyTransition on X.
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: false,
        armed_negative: true,
        transition_duration: Some(0.6),
        ..Default::default()
    }));
    let drag = fx.object_at(DRAG_IDX);

    // Drag left to -30 and lift so it starts springing back toward 0.
    fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 80.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 50.0, 50.0, 1, 0.05),
        ],
    );
    approx(fx.displacement(&drag), -30.0);
    let lift = fx.step(0.0, &[ptr(PointerKind::Up, 50.0, 50.0, 1, 0.1)]);
    assert!(lift.swipes.is_empty());
    assert!(lift.keep_going);

    // Advance 0.1s (1/6 of 0.6s): box is springing back at -25.0 (more than 0.5pt from rest).
    fx.step(0.1, &[]);
    approx(fx.displacement(&drag), -25.0);

    // Catch with pointer 2 and drag right: taken, moves back toward rest (-15, 0)
    // and on past rest (+20, then past 64pt with resistance).
    let toward_rest = fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 2, 0.2),
            ptr(PointerKind::Move, 60.0, 50.0, 2, 0.22), // +10 from press -> -25 + 10 = -15
        ],
    );
    assert_eq!(
        toward_rest.taken_pointers,
        vec![2],
        "rightward drag must be taken while caught on heard left side"
    );
    approx(fx.displacement(&drag), -15.0);

    // Continue right through rest (0.0) and on past rest (+20.0).
    fx.step(0.016, &[ptr(PointerKind::Move, 75.0, 50.0, 2, 0.24)]);
    approx(fx.displacement(&drag), 0.0);
    fx.step(0.016, &[ptr(PointerKind::Move, 95.0, 50.0, 2, 0.26)]);
    approx(fx.displacement(&drag), 20.0);
    // Past 64 points on the positive side follows the same 64pt resistance curve.
    fx.step(0.016, &[ptr(PointerKind::Move, 175.0, 50.0, 2, 0.28)]); // -25 + 125 = +100 -> 71.2
    approx(fx.displacement(&drag), 71.2);
    // Lifting on the unarmed positive side reports nothing and springs back to rest.
    let up = fx.step(0.0, &[ptr(PointerKind::Up, 175.0, 50.0, 2, 0.3)]);
    assert!(up.swipes.is_empty());
    fx.step(0.6, &[]);
    approx(fx.displacement(&drag), 0.0);

    // When within 0.5 points of rest during spring-back, a rightward drag is NOT taken.
    fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 80.0, 50.0, 3, 1.0),
            ptr(PointerKind::Move, 50.0, 50.0, 3, 1.05),
            ptr(PointerKind::Up, 50.0, 50.0, 3, 1.1),
        ],
    );
    // Advance 0.594s of 0.6s: 0.006 / 0.6 * -30 = -0.3 (within 0.5 points of rest).
    fx.step(0.594, &[]);
    approx(fx.displacement(&drag), -0.3);
    let near_rest = fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 4, 1.7),
            ptr(PointerKind::Move, 70.0, 50.0, 4, 1.75),
        ],
    );
    assert!(
        near_rest.taken_pointers.is_empty(),
        "rightward drag must not be taken when within 0.5pt of rest"
    );
    fx.step(0.01, &[ptr(PointerKind::Up, 70.0, 50.0, 4, 1.8)]);
    approx(fx.displacement(&drag), 0.0);
}

#[test]
fn both_directions_armed_behaves_unchanged_in_both_directions() {
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        armed_negative: true,
        ..Default::default()
    }));
    let drag = fx.object_at(DRAG_IDX);

    // Drag right past 64pt: held translate and Right swipe.
    let right = fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
        ],
    );
    assert_eq!(right.taken_pointers, vec![1]);
    approx(fx.displacement(&drag), 71.2);
    let right_up = fx.step(0.0, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
    assert_eq!(right_up.swipes.len(), 1);
    assert_eq!(right_up.swipes[0].direction, SwipeDirection::Right);
    approx(fx.displacement(&drag), 0.0);

    // Drag left past 64pt: held translate and Left swipe.
    let left = fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 80.0, 50.0, 2, 0.2),
            ptr(PointerKind::Move, -20.0, 50.0, 2, 0.25),
        ],
    );
    assert_eq!(left.taken_pointers, vec![2]);
    approx(fx.displacement(&drag), -71.2);
    let left_up = fx.step(0.0, &[ptr(PointerKind::Up, -20.0, 50.0, 2, 0.3)]);
    assert_eq!(left_up.swipes.len(), 1);
    assert_eq!(left_up.swipes[0].direction, SwipeDirection::Left);
    approx(fx.displacement(&drag), 0.0);
}

#[test]
fn mostly_across_motion_is_not_taken() {
    // Horizontal DragSource with NO scroll behind it.
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        armed_negative: true,
        ..Default::default()
    }));
    let drag = fx.object_at(DRAG_IDX);

    // 1. Strictly more across than along (+12 along X, +30 across Y): not taken.
    let across = fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 62.0, 80.0, 1, 0.05),
        ],
    );
    assert!(
        across.taken_pointers.is_empty(),
        "mostly-across motion must not be taken"
    );
    approx(fx.displacement(&drag), 0.0);
    // Continuing sideways after the start decision rejected the pointer does not hijack.
    let curve = fx.step(0.016, &[ptr(PointerKind::Move, 140.0, 80.0, 1, 0.1)]);
    assert!(curve.taken_pointers.is_empty());
    approx(fx.displacement(&drag), 0.0);
    let up = fx.step(0.016, &[ptr(PointerKind::Up, 140.0, 80.0, 1, 0.12)]);
    assert!(up.swipes.is_empty());

    // 2. Equal along and across (+10, +10): not strictly more along than across, not taken.
    let diag = fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 2, 0.2),
            ptr(PointerKind::Move, 60.0, 60.0, 2, 0.25),
        ],
    );
    assert!(
        diag.taken_pointers.is_empty(),
        "equal along and across motion must not be taken"
    );
    approx(fx.displacement(&drag), 0.0);
    fx.step(0.016, &[ptr(PointerKind::Up, 60.0, 60.0, 2, 0.3)]);
}

#[test]
fn host_set_drag_start_distance_10_refuses_bad_input_and_preserves_scroll_threshold() {
    use crate::mechanical_port::source::animation::press_group::PressKind;
    use crate::page_player::ErrorKind;

    // 1. Setting start distance to 10 on PagePlayer: 9.9 stays a tap, 10.1 starts drag.
    //    Negative and non-finite inputs are refused and keep the previous value (10.0).
    let mut fx = DragFixture::from_bytes(&build_pressable_drag_scene(true, true));
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);
    let pressed_amount = |card: &CoreHandle| {
        card.with(|o| o.as_layout_component().unwrap().pressed_amount())
            .unwrap()
    };

    fx.player
        .set_drag_start_distance(10.0)
        .expect("set valid drag start distance 10.0");

    for bad in [-0.1f32, -10.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let err = fx
            .player
            .set_drag_start_distance(bad)
            .expect_err("bad drag start distance must be refused");
        assert_eq!(err.kind, ErrorKind::InvalidArgument);
    }

    // 9.9 points still stays a tap (previous value 10.0 was kept).
    fx.step(0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0)]);
    let below = fx.step(0.15, &[ptr(PointerKind::Move, 59.9, 50.0, 1, 0.15)]);
    assert!(below.taken_pointers.is_empty(), "9.9 must not start drag");
    approx(fx.displacement(&drag), 0.0);
    approx(pressed_amount(&card), 1.0);
    let tap_up = fx.step(0.016, &[ptr(PointerKind::Up, 59.9, 50.0, 1, 0.166)]);
    assert_eq!(tap_up.presses.len(), 1);
    assert_eq!(tap_up.presses[0].kind, PressKind::Tap);
    fx.step(0.2, &[]);
    approx(pressed_amount(&card), 0.0);

    // 10.1 points starts the drag and cancels the tap.
    fx.step(0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 2, 0.5)]);
    fx.step(0.15, &[]);
    let past = fx.step(0.016, &[ptr(PointerKind::Move, 60.1, 50.0, 2, 0.666)]);
    assert_eq!(past.taken_pointers, vec![2], "10.1 must start drag");
    approx(fx.displacement(&drag), 10.1);
    let drag_up = fx.step(0.2, &[ptr(PointerKind::Up, 60.1, 50.0, 2, 0.866)]);
    assert!(drag_up.presses.is_empty());

    // Zero distance is accepted and starts on any non-zero axial move.
    fx.player
        .set_drag_start_distance(0.0)
        .expect("0.0 drag start distance is valid");
    fx.step(0.0, &[ptr(PointerKind::Down, 50.0, 50.0, 3, 1.0)]);
    // A no-op Move at the press point does not start or reject.
    let zero_move = fx.step(0.016, &[ptr(PointerKind::Move, 50.0, 50.0, 3, 1.016)]);
    assert!(zero_move.taken_pointers.is_empty());
    let tiny = fx.step(0.016, &[ptr(PointerKind::Move, 50.5, 50.0, 3, 1.032)]);
    assert_eq!(tiny.taken_pointers, vec![3]);
    approx(fx.displacement(&drag), 0.5);
    fx.step(0.016, &[ptr(PointerKind::Up, 50.5, 50.0, 3, 1.05)]);

    // 2. Host-set distance does not change ScrollConstraint's own threshold (10.0).
    let mut scroll_fx =
        DragFixture::from_bytes(&build_directional_drag_in_scroll_scene(1, 1, true, true));
    let scroll = scroll_fx.object_at(9);
    scroll_fx
        .player
        .set_drag_start_distance(25.0)
        .expect("set drag start distance 25.0");
    // Vertical move of 12pt is past scroll's 10pt threshold even though DragSource is at 25pt.
    scroll_fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 50.0, 38.0, 1, 0.05),
        ],
    );
    let sy = scroll
        .with_downcast::<ScrollConstraint, _>(ScrollConstraint::clamped_offset_y)
        .unwrap();
    approx(sy, -12.0);
    scroll_fx.step(0.0, &[ptr(PointerKind::Up, 50.0, 38.0, 1, 0.1)]);

    // 3. Static routed page takes host-set distance set before the first step.
    {
        let bytes = build_drag_scene(DragSceneConfig {
            axis: 1,
            armed_positive: true,
            armed_negative: true,
            ..Default::default()
        });
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import static drag fixture");
        let native_ab = file
            .with_file(File::artboard_default)
            .expect("default artboard");
        let mut artboard = ArtboardInstance::from_native_handle(file.clone(), 0, native_ab);
        let mut playback = Playback::StaticArtboard;
        let player = PagePlayer::default();
        // Set before first step (before the static page's router is created).
        player
            .set_drag_start_distance(10.0)
            .expect("set distance before router exists");
        let step_static =
            |ab: &mut ArtboardInstance, pb: &mut Playback, elapsed: f32, pointers: &[Pointer]| {
                let mut pending = player
                    .operation(
                        ab,
                        pb,
                        Step {
                            elapsed_seconds: elapsed,
                            pointers: pointers.to_vec(),
                            ..Step::default()
                        },
                        None,
                        &[],
                        None,
                        None,
                        false,
                        None,
                        |_| (),
                    )
                    .expect("static step");
                let out = pending.output.take().expect("output");
                pending.commit();
                out
            };
        step_static(&mut artboard, &mut playback, 0.0, &[]);
        let sdrag = artboard
            .native_handle()
            .with_artboard(|ab| ab.objects()[DRAG_IDX].clone().expect("drag"));
        let below = step_static(
            &mut artboard,
            &mut playback,
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 59.9, 50.0, 1, 0.05),
            ],
        );
        assert!(below.taken_pointers.is_empty());
        approx(
            sdrag
                .with_downcast::<DragSource, _>(DragSource::displacement)
                .unwrap(),
            0.0,
        );
        let past = step_static(
            &mut artboard,
            &mut playback,
            0.0,
            &[ptr(PointerKind::Move, 60.1, 50.0, 1, 0.1)],
        );
        assert_eq!(past.taken_pointers, vec![1]);
        approx(
            sdrag
                .with_downcast::<DragSource, _>(DragSource::displacement)
                .unwrap(),
            10.1,
        );
    }
}

#[test]
fn reduce_motion_lands_reducible_drag_spring_back_and_follower_at_once() {
    // 1. Reduce Motion on + reducible linear PropertyTransition + drag-timeline follower:
    //    short drag (+40) and swipe drags (+64, +100) land at rest on the release frame,
    //    the follower jumps to its start on that frame, nothing keeps advancing on the next
    //    frame, and lifts at or past 64 still report the swipe.
    let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        armed_negative: true,
        travel: 100.0,
        transition_duration: Some(0.5),
        transition_reducible: true,
        with_follow: true,
        follow_axis: 1,
        follow_range_unit: 0,
        follow_range_start: 0.0,
        follow_range_end: 100.0,
        ..Default::default()
    }));
    fx.player
        .set_reduce_motion(true)
        .expect("enable reduce motion");
    let card = fx.object_at(CARD_IDX);
    let drag = fx.object_at(DRAG_IDX);
    let follower = fx.object_at(FOLLOWER_IDX);
    let rest_wt = fx.world_translation(&card);

    // Short drag (+40pt): lands at rest immediately on release, no swipe.
    fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 90.0, 50.0, 1, 0.05),
        ],
    );
    approx(fx.displacement(&drag), 40.0);
    approx(fx.opacity(&follower), 0.4);
    let short_lift = fx.step(0.0, &[ptr(PointerKind::Up, 90.0, 50.0, 1, 0.1)]);
    assert!(short_lift.swipes.is_empty());
    assert!(
        !drag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap(),
        "reducible drag return must not spring back under Reduce Motion"
    );
    approx(fx.displacement(&drag), 0.0);
    assert_eq!(fx.world_translation(&card), rest_wt);
    approx(fx.opacity(&follower), 0.0);
    let next = fx.step(0.016, &[]);
    assert!(
        !next.keep_going && !next.dirty && next.settled,
        "nothing must keep advancing after Reduce Motion drag release"
    );

    // Swipe at 64pt and past 64pt (+100pt): still reports the swipe, box and follower
    // land at rest on the release frame, and the next frame is settled.
    for &(pointer_id, dist, expected_opacity) in &[(2i32, 64.0f32, 0.64f32), (3, 100.0, 0.712)] {
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, pointer_id, 1.0),
                ptr(PointerKind::Move, 50.0 + dist, 50.0, pointer_id, 1.05),
            ],
        );
        approx(fx.opacity(&follower), expected_opacity);
        let lift = fx.step(
            0.0,
            &[ptr(PointerKind::Up, 50.0 + dist, 50.0, pointer_id, 1.1)],
        );
        assert_eq!(
            lift.swipes,
            vec![SwipeReport {
                object: ObjectRef::Loaded(CARD_IDX as u32),
                path: Vec::new(),
                rows: Vec::new(),
                direction: SwipeDirection::Right,
            }],
            "swipe at or past 64 must still report under Reduce Motion"
        );
        assert!(
            !drag
                .with_downcast::<DragSource, _>(DragSource::is_springing_back)
                .unwrap()
        );
        approx(fx.displacement(&drag), 0.0);
        assert_eq!(fx.world_translation(&card), rest_wt);
        approx(fx.opacity(&follower), 0.0);
        let settled = fx.step(0.016, &[]);
        assert!(!settled.keep_going && !settled.dirty && settled.settled);
    }

    // 2. Reducible SpringInterpolator transition also lands at once under Reduce Motion.
    let mut spring_fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        transition_duration: Some(1.0),
        transition_reducible: true,
        spring_transition: true,
        ..Default::default()
    }));
    spring_fx
        .player
        .set_reduce_motion(true)
        .expect("enable reduce motion");
    let sdrag = spring_fx.object_at(DRAG_IDX);
    spring_fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
        ],
    );
    let slift = spring_fx.step(0.0, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
    assert_eq!(slift.swipes.len(), 1);
    approx(spring_fx.displacement(&sdrag), 0.0);
    assert!(
        !sdrag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );
    let snext = spring_fx.step(0.016, &[]);
    assert!(!snext.keep_going && !snext.dirty && snext.settled);

    // 3. Turning Reduce Motion on while a reducible spring-back is already running
    //    lands the box and its follower on the next step.
    let mut mid_fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
        axis: 1,
        armed_positive: true,
        travel: 100.0,
        transition_duration: Some(0.5),
        transition_reducible: true,
        with_follow: true,
        follow_axis: 1,
        follow_range_unit: 0,
        follow_range_start: 0.0,
        follow_range_end: 100.0,
        ..Default::default()
    }));
    let mdrag = mid_fx.object_at(DRAG_IDX);
    let mfollower = mid_fx.object_at(FOLLOWER_IDX);
    mid_fx.step(
        0.0,
        &[
            ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
            ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
            ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1),
        ],
    );
    mid_fx.step(0.125, &[]);
    approx(mid_fx.displacement(&mdrag), 53.4);
    approx(mid_fx.opacity(&mfollower), 0.534);
    mid_fx
        .player
        .set_reduce_motion(true)
        .expect("enable reduce motion mid-flight");
    mid_fx.step(0.016, &[]);
    approx(mid_fx.displacement(&mdrag), 0.0);
    approx(mid_fx.opacity(&mfollower), 0.0);
    assert!(
        !mdrag
            .with_downcast::<DragSource, _>(DragSource::is_springing_back)
            .unwrap()
    );
    let msettled = mid_fx.step(0.016, &[]);
    assert!(!msettled.keep_going && !msettled.dirty && msettled.settled);
}

#[test]
fn reduce_motion_keeps_non_reducible_and_off_springs_as_today() {
    // 1. Reduce Motion on, transition NOT reducible: springs back as today.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            armed_positive: true,
            travel: 100.0,
            transition_duration: Some(0.5),
            transition_reducible: false,
            with_follow: true,
            follow_axis: 1,
            follow_range_unit: 0,
            follow_range_start: 0.0,
            follow_range_end: 100.0,
            ..Default::default()
        }));
        fx.player
            .set_reduce_motion(true)
            .expect("enable reduce motion");
        let drag = fx.object_at(DRAG_IDX);
        let follower = fx.object_at(FOLLOWER_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
            ],
        );
        let lift = fx.step(0.0, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
        assert_eq!(lift.swipes.len(), 1);
        assert!(lift.keep_going);
        approx(fx.displacement(&drag), 71.2);
        approx(fx.opacity(&follower), 0.712);

        let mid = fx.step(0.25, &[]);
        assert!(mid.keep_going);
        approx(fx.displacement(&drag), 35.6);
        approx(fx.opacity(&follower), 0.356);

        fx.step(0.25, &[]);
        approx(fx.displacement(&drag), 0.0);
        approx(fx.opacity(&follower), 0.0);
        let settled = fx.step(0.016, &[]);
        assert!(!settled.keep_going);
    }

    // 2. Reduce Motion off, transition reducible: springs back as today.
    {
        let mut fx = DragFixture::from_bytes(&build_drag_scene(DragSceneConfig {
            axis: 1,
            armed_positive: true,
            travel: 100.0,
            transition_duration: Some(0.5),
            transition_reducible: true,
            with_follow: true,
            follow_axis: 1,
            follow_range_unit: 0,
            follow_range_start: 0.0,
            follow_range_end: 100.0,
            ..Default::default()
        }));
        let drag = fx.object_at(DRAG_IDX);
        let follower = fx.object_at(FOLLOWER_IDX);
        fx.step(
            0.0,
            &[
                ptr(PointerKind::Down, 50.0, 50.0, 1, 0.0),
                ptr(PointerKind::Move, 150.0, 50.0, 1, 0.05),
            ],
        );
        let lift = fx.step(0.0, &[ptr(PointerKind::Up, 150.0, 50.0, 1, 0.1)]);
        assert_eq!(lift.swipes.len(), 1);
        assert!(lift.keep_going);
        approx(fx.displacement(&drag), 71.2);
        approx(fx.opacity(&follower), 0.712);

        let mid = fx.step(0.25, &[]);
        assert!(mid.keep_going);
        approx(fx.displacement(&drag), 35.6);
        approx(fx.opacity(&follower), 0.356);

        fx.step(0.25, &[]);
        approx(fx.displacement(&drag), 0.0);
        approx(fx.opacity(&follower), 0.0);
        let settled = fx.step(0.016, &[]);
        assert!(!settled.keep_going);
    }
}
