//! Pressed look (`:active`, UNIV-7604) on CSS boxes: `pressBackgroundColor`
//! (61111), `pressOpacity` (61112), and `pressScale` (61113) on
//! `LayoutCssStyle`.
use crate::css_layout::group_opacity::{fades_as_context, held_box_fade};
use crate::css_layout::keys::{PRESS_BACKGROUND_COLOR, PRESS_OPACITY, PRESS_SCALE, PRESSABLE};
use crate::keyed_rows_fixture::{
    Cards, card as keyed_card, keyed_plans_fixture, page as keyed_page,
};
use crate::live_move::blend_color;
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::animation::press_group::PressKind;
use crate::mechanical_port::source::artboard::{Command, CommandValue, ObjectRef};
use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
use crate::mechanical_port::source::core::CoreHandle;
use crate::mechanical_port::source::drawable_flag::DrawableFlag;
use crate::mechanical_port::source::layout::layout_data::{
    PRESS_LOOK_DURATION_SECONDS, PressLookState, press_look_ease,
};
use crate::mechanical_port::source::math::mat2d::Mat2D;
use crate::mechanical_port::source::math::vec2d::Vec2D;
use crate::mechanical_port::source::nested_artboard_layout::NestedArtboardLayout;
use crate::occurrence_fixture::{PageMachine, card, page, two_uses_fixture};
use crate::page_player::{
    DriverFault, DriverRound, HostDriver, Output, PagePlayer, Playback, Pointer, PointerKind,
    SceneObject, SceneWriter, Step, scene_object_handle,
};
use crate::{
    ArtboardInstance, File, RuntimeFactoryHandle, RuntimeGeometryHitPathSegment, RuntimeListRowKey,
    host_semantics::source_artboard_global_id,
};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

struct OnceDriver<F>(Option<F>);

impl<F> HostDriver for OnceDriver<F>
where
    F: FnMut(&mut SceneWriter<'_>),
{
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        if round.index == 0
            && let Some(mut f) = self.0.take()
        {
            f(scene);
        }
        Ok(())
    }
}

struct PressedFixture {
    factory: PersistentFactory<RecordingFactory>,
    artboard: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
}

impl PressedFixture {
    fn from_bytes(bytes: &[u8], static_playback: bool) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import pressed-look fixture");
        let native_ab = file
            .with_file(File::artboard_default)
            .expect("default artboard");
        let mut artboard = ArtboardInstance::from_native_handle(file.clone(), 0, native_ab);
        let playback = if static_playback {
            Playback::StaticArtboard
        } else {
            let machine = artboard.state_machine_instance(0).expect("state machine 0");
            Playback::StateMachine(Box::new(machine))
        };
        Self {
            factory,
            artboard,
            playback,
            player: PagePlayer::default(),
        }
    }

    fn step_with(&mut self, elapsed_seconds: f32, pointers: &[Pointer]) -> Output {
        let mut pending = self
            .player
            .operation(
                &mut self.artboard,
                &mut self.playback,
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
            .expect("player step succeeds");
        let output = pending.output.take().expect("step output");
        pending.commit();
        output
    }

    fn run_driver_once(&mut self, f: impl FnMut(&mut SceneWriter<'_>) + 'static) {
        self.player
            .set_driver(Some(Box::new(OnceDriver(Some(f)))))
            .expect("set driver");
        self.step_with(0.0, &[]);
        self.player.set_driver(None).expect("clear driver");
    }

    fn draw_stream(&self) -> String {
        let before = self.factory.borrow().stream().len();
        let mut renderer = self.factory.borrow().make_renderer();
        self.artboard.native_handle().draw(&mut renderer);
        self.factory.borrow().stream()[before..].to_owned()
    }

    fn object_at(&self, local_id: usize) -> CoreHandle {
        self.artboard
            .native_handle()
            .with_artboard(|ab| ab.base.objects().get(local_id).cloned().flatten())
            .expect("root object at local_id")
    }

    fn resolve(&self, target: &SceneObject) -> CoreHandle {
        scene_object_handle(&self.artboard, target).expect("resolved target object")
    }
}

fn ptr(kind: PointerKind, x: f32, y: f32, pointer_id: i32) -> Pointer {
    Pointer {
        kind,
        x,
        y,
        pointer_id,
        timestamp_seconds: 0.0,
    }
}

fn ptr_at(kind: PointerKind, x: f32, y: f32, pointer_id: i32, timestamp_seconds: f32) -> Pointer {
    Pointer {
        kind,
        x,
        y,
        pointer_id,
        timestamp_seconds,
    }
}

fn draw_path_colors(stream: &str) -> Vec<u32> {
    stream
        .lines()
        .filter(|line| line.starts_with("drawPath"))
        .filter_map(|line| {
            let at = line.find("color=0x")? + "color=0x".len();
            u32::from_str_radix(&line[at..at + 8], 16).ok()
        })
        .collect()
}

fn modulate_opacities(stream: &str) -> Vec<f32> {
    stream
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("modulateOpacity opacity=")?;
            rest.trim().parse::<f32>().ok()
        })
        .collect()
}

fn parse_transforms(stream: &str) -> Vec<[f32; 6]> {
    stream
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("transform matrix=[")?;
            let inner = rest.strip_suffix(']')?;
            let vals: Vec<f32> = inner
                .split(',')
                .map(|part| part.trim().parse::<f32>().ok())
                .collect::<Option<Vec<_>>>()?;
            vals.try_into().ok()
        })
        .collect()
}

/// Filter out one-time factory allocation lines (`makeEmptyRenderPath`,
/// `makeRenderPaint`) and normalize paint/path ids so two equivalent draw
/// passes can be compared directly.
fn normalized_draw_commands(stream: &str) -> String {
    stream
        .lines()
        .filter(|line| {
            !line.starts_with("makeEmptyRenderPath")
                && !line.starts_with("makeRenderPaint")
                && !line.starts_with("makeRenderPath")
        })
        .map(|line| {
            let mut out = String::with_capacity(line.len());
            let mut rest = line;
            while let Some(pos) = rest.find("id=") {
                out.push_str(&rest[..pos + 3]);
                let after = &rest[pos + 3..];
                let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
                out.push('_');
                rest = &after[digits..];
            }
            out.push_str(rest);
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_mat_close(actual: Mat2D, expected: Mat2D, context: &str) {
    let a = actual.values();
    let e = expected.values();
    for i in 0..6 {
        assert!(
            (a[i] - e[i]).abs() < 1e-4,
            "{context}: matrix entry {i} mismatch: actual={a:?}, expected={e:?}"
        );
    }
}

fn box_world_transform(handle: &CoreHandle) -> Mat2D {
    handle
        .with(|object| {
            object
                .as_layout_component()
                .expect("LayoutComponent")
                .shape_world_transform()
        })
        .expect("live LayoutComponent")
}

fn box_layout_bounds(handle: &CoreHandle) -> [f32; 4] {
    handle
        .with(|object| {
            let b = object
                .as_layout_component()
                .expect("LayoutComponent")
                .layout_bounds();
            [b.left(), b.top(), b.width(), b.height()]
        })
        .expect("live LayoutComponent")
}

fn box_pressed_amount(handle: &CoreHandle) -> f32 {
    handle
        .with(|object| {
            object
                .as_layout_component()
                .expect("LayoutComponent")
                .pressed_amount()
        })
        .expect("live LayoutComponent")
}

fn box_held_fade(handle: &CoreHandle) -> f32 {
    handle
        .with(|object| held_box_fade(object.as_layout_component().expect("LayoutComponent")))
        .expect("live LayoutComponent")
}

fn box_fades_as_context(handle: &CoreHandle) -> bool {
    handle
        .with(|object| fades_as_context(object.as_layout_component().expect("LayoutComponent")))
        .expect("live LayoutComponent")
}

fn css_file_header() -> Vec<u8> {
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    b
}

fn append_empty_state_machine(b: &mut Vec<u8>) {
    use V::*;
    obj(b, "StateMachine", &[("name", S("SM"))]);
    obj(b, "StateMachineLayer", &[("name", S("Layer"))]);
    obj(b, "EntryState", &[]);
    obj(b, "AnyState", &[]);
    obj(b, "ExitState", &[]);
}

/// Build a single-box CSS page:
/// - 0: Artboard (200x200)
/// - 1: LayoutComponentStyle (artboard)
/// - 2: LayoutCssStyle (artboard)
/// - 3: Box LayoutComponent (100x60, optional opacity/scale, positioned at 20, 30)
/// - 4: Box LayoutComponentStyle
/// - 5: Box LayoutCssStyle (with `press_props`)
/// - 6: Box Fill (when `base_color` is `Some`)
/// - 7: Box SolidColor (when `base_color` is `Some`)
fn single_box_scene(
    with_machine: bool,
    base_color: Option<u32>,
    own_opacity: f32,
    own_scale: f32,
    press_props: &[(&str, V<'_>)],
) -> Vec<u8> {
    use V::*;
    let mut b = css_file_header();
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(1)),
        ],
    ); // 0
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
            ("paddingTop", F(30.0)),
            ("paddingLeft", F(20.0)),
        ],
    ); // 2

    let mut box_props = vec![
        ("name", S("Button")),
        ("parentId", U(0)),
        ("styleId", U(4)),
        ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
    ];
    if own_opacity != 1.0 {
        box_props.push(("opacity", F(own_opacity)));
    }
    if own_scale != 1.0 {
        box_props.push(("scaleX", F(own_scale)));
        box_props.push(("scaleY", F(own_scale)));
    }
    obj(&mut b, "LayoutComponent", &box_props); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    let mut css_props = vec![
        ("parentId", U(3)),
        ("flexShrink", F(0.0)),
        ("widthKind", U(1)),
        ("width", F(100.0)),
        ("heightKind", U(1)),
        ("height", F(60.0)),
    ];
    css_props.extend_from_slice(press_props);
    obj(&mut b, "LayoutCssStyle", &css_props); // 5
    if let Some(color) = base_color {
        obj(&mut b, "Fill", &[("parentId", U(3))]); // 6
        obj(
            &mut b,
            "SolidColor",
            &[("parentId", U(6)), ("colorValue", Color(color))],
        ); // 7
    }
    if with_machine {
        append_empty_state_machine(&mut b);
    }
    b
}

/// Center of the 100x60 box placed at (20, 30) in `single_box_scene`.
const BOX_CENTER: (f32, f32) = (70.0, 60.0);
const BASE_BLUE: u32 = 0xff20_4080;
const PRESSED_RED: u32 = 0xffc0_3020;

#[test]
fn each_property_alone_and_together_draws_exact_color_opacity_and_matrix_at_0_mid_and_1() {
    use V::*;
    let mid = press_look_ease(0.5);

    // 1. pressBackgroundColor alone.
    {
        let bytes = single_box_scene(
            true,
            Some(BASE_BLUE),
            1.0,
            1.0,
            &[
                ("pressable", U(1)),
                ("pressBackgroundColor", Color(PRESSED_RED)),
            ],
        );
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let button = fx.object_at(3);
        let rest_bounds = box_layout_bounds(&button);
        let rest_transform = box_world_transform(&button);

        // Compare amount 0 against a scene with no pressed-look properties.
        let baseline_bytes =
            single_box_scene(true, Some(BASE_BLUE), 1.0, 1.0, &[("pressable", U(1))]);
        let mut baseline = PressedFixture::from_bytes(&baseline_bytes, false);
        baseline.step_with(0.0, &[]);
        let at_0 = fx.draw_stream();
        assert_eq!(
            at_0,
            baseline.draw_stream(),
            "at amount 0, pressed-look box must draw byte-identical to no look"
        );
        assert_eq!(draw_path_colors(&at_0), vec![BASE_BLUE]);

        // Press down and advance 60 ms (mid-ease).
        fx.step_with(
            0.060,
            &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        assert!((box_pressed_amount(&button) - mid).abs() < 1e-4);
        let at_mid = fx.draw_stream();
        assert_eq!(
            draw_path_colors(&at_mid),
            vec![blend_color(BASE_BLUE, PRESSED_RED, mid)],
            "mid-ease pressBackgroundColor must mix in color-transition space"
        );
        assert!(
            modulate_opacities(&at_mid).is_empty(),
            "unset pressOpacity must not modulate"
        );
        assert_mat_close(
            box_world_transform(&button),
            rest_transform,
            "unset pressScale",
        );
        assert_eq!(
            box_layout_bounds(&button),
            rest_bounds,
            "layout must not change"
        );

        // Advance another 60 ms (amount 1.0).
        fx.step_with(0.060, &[]);
        assert_eq!(box_pressed_amount(&button), 1.0);
        let at_1 = fx.draw_stream();
        assert_eq!(draw_path_colors(&at_1), vec![PRESSED_RED]);
        assert!(modulate_opacities(&at_1).is_empty());
        assert_mat_close(
            box_world_transform(&button),
            rest_transform,
            "unset pressScale at 1",
        );
    }

    // 1b. pressBackgroundColor on a box with NO authored Fill blends from transparent.
    {
        let bytes = single_box_scene(
            true,
            None,
            1.0,
            1.0,
            &[
                ("pressable", U(1)),
                ("pressBackgroundColor", Color(PRESSED_RED)),
            ],
        );
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        assert!(
            draw_path_colors(&fx.draw_stream()).is_empty(),
            "no fill draws at rest"
        );
        fx.step_with(
            0.060,
            &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        assert_eq!(
            draw_path_colors(&fx.draw_stream()),
            vec![blend_color(0x0000_0000, PRESSED_RED, mid)],
            "box with no authored fill blends pressBackgroundColor from transparent"
        );
        fx.step_with(0.060, &[]);
        assert_eq!(draw_path_colors(&fx.draw_stream()), vec![PRESSED_RED]);
    }

    // 2. pressOpacity alone.
    {
        let bytes = single_box_scene(
            true,
            Some(BASE_BLUE),
            1.0,
            1.0,
            &[("pressable", U(1)), ("pressOpacity", F(0.5))],
        );
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let button = fx.object_at(3);
        let rest_transform = box_world_transform(&button);
        assert!(!box_fades_as_context(&button));
        assert_eq!(box_held_fade(&button), 1.0);

        fx.step_with(
            0.060,
            &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        let expected_mid_opacity = 1.0 + (0.5 - 1.0) * mid;
        assert!(box_fades_as_context(&button));
        assert!((box_held_fade(&button) - expected_mid_opacity).abs() < 1e-4);
        let at_mid = fx.draw_stream();
        assert_eq!(
            draw_path_colors(&at_mid),
            vec![BASE_BLUE],
            "unset pressBackgroundColor"
        );
        let mods = modulate_opacities(&at_mid);
        assert!(
            !mods.is_empty() && (mods[0] - expected_mid_opacity).abs() < 1e-3,
            "mid-ease modulateOpacity should match {expected_mid_opacity}, got {mods:?}"
        );
        assert_mat_close(
            box_world_transform(&button),
            rest_transform,
            "unset pressScale",
        );

        fx.step_with(0.060, &[]);
        assert!((box_held_fade(&button) - 0.5).abs() < 1e-4);
        let at_1 = fx.draw_stream();
        let mods = modulate_opacities(&at_1);
        assert!(
            !mods.is_empty() && (mods[0] - 0.5).abs() < 1e-3,
            "full pressOpacity modulateOpacity should be 0.5, got {mods:?}"
        );
    }

    // 3. pressScale alone, composing with an authored scale (1.2) about box center (50, 30).
    {
        let bytes = single_box_scene(
            true,
            Some(BASE_BLUE),
            1.0,
            1.2,
            &[("pressable", U(1)), ("pressScale", F(0.9))],
        );
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let button = fx.object_at(3);
        let rest_bounds = box_layout_bounds(&button);
        let rest_transform = box_world_transform(&button);

        fx.step_with(
            0.060,
            &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        let mid_scale = 1.0 + (0.9 - 1.0) * mid;
        let expected_mid = rest_transform
            * Mat2D::from_translate(50.0, 30.0)
            * Mat2D::new(mid_scale, 0.0, 0.0, mid_scale, 0.0, 0.0)
            * Mat2D::from_translate(-50.0, -30.0);
        assert_mat_close(box_world_transform(&button), expected_mid, "mid pressScale");
        assert_eq!(
            box_layout_bounds(&button),
            rest_bounds,
            "layout unchanged mid-press"
        );
        let at_mid = fx.draw_stream();
        assert_eq!(draw_path_colors(&at_mid), vec![BASE_BLUE]);
        assert!(modulate_opacities(&at_mid).is_empty());

        fx.step_with(0.060, &[]);
        let expected_full = rest_transform
            * Mat2D::from_translate(50.0, 30.0)
            * Mat2D::new(0.9, 0.0, 0.0, 0.9, 0.0, 0.0)
            * Mat2D::from_translate(-50.0, -30.0);
        assert_mat_close(
            box_world_transform(&button),
            expected_full,
            "full pressScale",
        );
        assert_eq!(
            box_layout_bounds(&button),
            rest_bounds,
            "layout unchanged at full press"
        );
        // Verify recorded draw stream transform carries the scaled matrix.
        let transforms = parse_transforms(&fx.draw_stream());
        assert!(
            transforms.iter().any(|m| {
                (m[0] - expected_full.values()[0]).abs() < 1e-3
                    && (m[3] - expected_full.values()[3]).abs() < 1e-3
                    && (m[4] - expected_full.values()[4]).abs() < 1e-2
                    && (m[5] - expected_full.values()[5]).abs() < 1e-2
            }),
            "recorded draw transform must contain scaled matrix {expected_full:?}, got {transforms:?}"
        );
    }

    // 4. All three properties together.
    {
        let bytes = single_box_scene(
            true,
            Some(BASE_BLUE),
            1.0,
            1.0,
            &[
                ("pressable", U(1)),
                ("pressBackgroundColor", Color(PRESSED_RED)),
                ("pressOpacity", F(0.6)),
                ("pressScale", F(0.95)),
            ],
        );
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let button = fx.object_at(3);
        let rest_transform = box_world_transform(&button);

        fx.step_with(
            0.060,
            &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        let at_mid = fx.draw_stream();
        assert_eq!(
            draw_path_colors(&at_mid),
            vec![blend_color(BASE_BLUE, PRESSED_RED, mid)]
        );
        let mid_opacity = 1.0 + (0.6 - 1.0) * mid;
        assert!((box_held_fade(&button) - mid_opacity).abs() < 1e-4);
        let mid_scale = 1.0 + (0.95 - 1.0) * mid;
        let expected_mid = rest_transform
            * Mat2D::from_translate(50.0, 30.0)
            * Mat2D::new(mid_scale, 0.0, 0.0, mid_scale, 0.0, 0.0)
            * Mat2D::from_translate(-50.0, -30.0);
        assert_mat_close(box_world_transform(&button), expected_mid, "all 3 mid");

        fx.step_with(0.060, &[]);
        let at_1 = fx.draw_stream();
        assert_eq!(draw_path_colors(&at_1), vec![PRESSED_RED]);
        assert!((box_held_fade(&button) - 0.6).abs() < 1e-4);
        let expected_full = rest_transform
            * Mat2D::from_translate(50.0, 30.0)
            * Mat2D::new(0.95, 0.0, 0.0, 0.95, 0.0, 0.0)
            * Mat2D::from_translate(-50.0, -30.0);
        assert_mat_close(box_world_transform(&button), expected_full, "all 3 full");
    }
}

#[test]
fn timing_120ms_down_120ms_back_30ms_tap_and_reduce_motion() {
    use V::*;
    let bytes = single_box_scene(
        true,
        Some(BASE_BLUE),
        1.0,
        1.0,
        &[
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESSED_RED)),
            ("pressOpacity", F(0.5)),
            ("pressScale", F(0.9)),
        ],
    );

    // Full 120 ms down, full 120 ms back, even with Reduce Motion enabled.
    let mut fx = PressedFixture::from_bytes(&bytes, false);
    fx.player
        .set_reduce_motion(true)
        .expect("set reduce motion");
    fx.step_with(0.0, &[]);
    let button = fx.object_at(3);

    fx.step_with(
        0.030,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
    );
    let q1 = press_look_ease(0.25);
    assert!(
        (box_pressed_amount(&button) - q1).abs() < 1e-4,
        "30 ms under reduce motion must still ease to {q1}"
    );
    fx.step_with(0.030, &[]);
    assert!((box_pressed_amount(&button) - press_look_ease(0.5)).abs() < 1e-4);
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 1.0);

    // Release and ease back over 120 ms.
    let up = fx.step_with(0.0, &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 0)]);
    assert_eq!(up.presses.len(), 1);
    assert_eq!(up.presses[0].kind, PressKind::Tap);
    assert_eq!(box_pressed_amount(&button), 1.0, "no jump at release");
    fx.step_with(0.060, &[]);
    let back_mid = 1.0 - press_look_ease(0.5);
    assert!((box_pressed_amount(&button) - back_mid).abs() < 1e-4);
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);

    // Short 30 ms tap: rises to q1, releases with no jump, falls smoothly over 120 ms.
    fx.step_with(
        0.030,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 1)],
    );
    let peak = box_pressed_amount(&button);
    assert!((peak - q1).abs() < 1e-4 && peak > 0.2 && peak < 1.0);
    let tap_out = fx.step_with(0.0, &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 1)]);
    assert_eq!(tap_out.presses.len(), 1);
    assert_eq!(
        box_pressed_amount(&button),
        peak,
        "30 ms tap release must not jump from peak {peak}"
    );
    fx.step_with(0.060, &[]);
    let expected_half_fall = peak * (1.0 - press_look_ease(0.5));
    assert!((box_pressed_amount(&button) - expected_half_fall).abs() < 1e-4);
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);

    // Second pointer on the same box keeps it held until both pointers release.
    fx.step_with(
        0.120,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 10)],
    );
    fx.step_with(
        0.0,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 11)],
    );
    fx.step_with(
        0.060,
        &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 10)],
    );
    assert_eq!(
        box_pressed_amount(&button),
        1.0,
        "second pointer still down keeps pressed look held"
    );
    fx.step_with(
        0.120,
        &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 11)],
    );
    assert_eq!(box_pressed_amount(&button), 0.0);
}

#[test]
fn cancel_exit_and_reset_mid_press() {
    use V::*;
    let bytes = single_box_scene(
        true,
        Some(BASE_BLUE),
        1.0,
        1.0,
        &[
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESSED_RED)),
            ("pressScale", F(0.9)),
        ],
    );
    let mut fx = PressedFixture::from_bytes(&bytes, false);
    fx.step_with(0.0, &[]);
    let button = fx.object_at(3);

    // Cancel mid-press (release off-box) eases back over 120 ms and reports no tap.
    fx.step_with(
        0.060,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
    );
    let peak = box_pressed_amount(&button);
    assert!(peak > 0.5);
    let cancel_out = fx.step_with(0.0, &[ptr(PointerKind::Up, 190.0, 190.0, 0)]);
    assert!(cancel_out.presses.is_empty());
    assert_eq!(
        box_pressed_amount(&button),
        peak,
        "off-box cancel starts ease without jump"
    );
    fx.step_with(0.060, &[]);
    assert!(box_pressed_amount(&button) > 0.0 && box_pressed_amount(&button) < peak);
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);

    // Pointer disable / cancel_pointer mid-press eases back over 120 ms and reports no tap.
    fx.step_with(
        0.060,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 3)],
    );
    let peak = box_pressed_amount(&button);
    if let Playback::StateMachine(ref mut machine) = fx.playback {
        machine
            .native_handle()
            .with_instance_mut(|sm| sm.disable_pointer_events(3));
    }
    assert_eq!(
        box_pressed_amount(&button),
        peak,
        "disable/cancel starts ease without jump"
    );
    fx.step_with(0.120, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);
    if let Playback::StateMachine(ref mut machine) = fx.playback {
        machine
            .native_handle()
            .with_instance_mut(|sm| sm.enable_pointer_events(3));
    }

    // Exit mid-press eases back over 120 ms and reports no tap.
    fx.step_with(
        0.060,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 1)],
    );
    let peak = box_pressed_amount(&button);
    let exit_out = fx.step_with(
        0.0,
        &[ptr(PointerKind::Exit, BOX_CENTER.0, BOX_CENTER.1, 1)],
    );
    assert!(exit_out.presses.is_empty());
    assert_eq!(
        box_pressed_amount(&button),
        peak,
        "exit starts ease without jump"
    );
    fx.step_with(0.120, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);

    // Reset mid-press snaps back to rest and drops the pointer so later Up does not tap.
    fx.step_with(
        0.120,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 2)],
    );
    assert_eq!(box_pressed_amount(&button), 1.0);
    fx.run_driver_once(|scene| {
        assert!(scene.reset(&SceneObject::root(3)).expect("reset button"));
    });
    assert_eq!(
        box_pressed_amount(&button),
        0.0,
        "reset returns pressed look to rest"
    );
    assert_eq!(draw_path_colors(&fx.draw_stream()), vec![BASE_BLUE]);
    let late_up = fx.step_with(
        0.060,
        &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 2)],
    );
    assert!(
        late_up.presses.is_empty(),
        "released pointer must not tap after reset"
    );
    assert_eq!(box_pressed_amount(&button), 0.0);
}

#[test]
fn set_own_background_mid_press_is_kept_after_release() {
    use V::*;
    const UPDATED_GREEN: u32 = 0xff10_9040;
    let bytes = single_box_scene(
        true,
        Some(BASE_BLUE),
        1.0,
        1.0,
        &[
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESSED_RED)),
        ],
    );
    let mut fx = PressedFixture::from_bytes(&bytes, false);
    fx.step_with(0.0, &[]);
    let mid = press_look_ease(0.5);

    // Press halfway down, then write SolidColor.colorValue (key 37) on local id 7.
    fx.step_with(
        0.060,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
    );
    assert_eq!(
        draw_path_colors(&fx.draw_stream()),
        vec![blend_color(BASE_BLUE, PRESSED_RED, mid)]
    );

    fx.run_driver_once(|scene| {
        let applied = scene
            .apply_commands(
                &SceneObject::root(0),
                &[Command::Set {
                    object: ObjectRef::Loaded(7),
                    property: 37,
                    value: CommandValue::Color(UPDATED_GREEN),
                }],
            )
            .expect("set own background color mid-press");
        assert!(
            !applied.rebuilt,
            "Set of SolidColor.colorValue must not rebuild"
        );
    });

    // Mid-press draw immediately mixes from the new own color without rebuilding.
    assert_eq!(
        draw_path_colors(&fx.draw_stream()),
        vec![blend_color(UPDATED_GREEN, PRESSED_RED, mid)],
        "mid-press draw must blend from updated own background color"
    );

    // Release and finish ease back: the new own background color stays.
    fx.step_with(0.0, &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 0)]);
    fx.step_with(0.120, &[]);
    assert_eq!(
        draw_path_colors(&fx.draw_stream()),
        vec![UPDATED_GREEN],
        "own background color written while pressed must be kept after release"
    );
}

#[test]
fn command_route_create_and_set_mid_press_without_rebuild_matches_scene_file() {
    use V::*;

    // Scene-file route.
    let file_bytes = single_box_scene(
        true,
        Some(BASE_BLUE),
        1.0,
        1.0,
        &[
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESSED_RED)),
            ("pressOpacity", F(0.5)),
            ("pressScale", F(0.92)),
        ],
    );
    let mut from_file = PressedFixture::from_bytes(&file_bytes, false);
    from_file.step_with(0.0, &[]);

    // Command route: start with an empty CSS artboard + empty SM and Create the exact same box.
    let mut empty = css_file_header();
    obj(
        &mut empty,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(1)),
        ],
    ); // 0
    obj(&mut empty, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
    obj(
        &mut empty,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
            ("paddingTop", F(30.0)),
            ("paddingLeft", F(20.0)),
        ],
    ); // 2
    append_empty_state_machine(&mut empty);

    let mut from_cmd = PressedFixture::from_bytes(&empty, false);
    from_cmd.step_with(0.0, &[]);
    let schema_key = |ty: &str| nuxie_schema::definition_by_name(ty).unwrap().type_key.int;
    let prop_key = |ty: &str, name: &str| {
        nuxie_schema::definition_by_name(ty)
            .unwrap()
            .properties
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .key
            .int
    };
    from_cmd.run_driver_once(move |scene| {
        let cmds = vec![
            Command::Create {
                id: 10,
                kind: schema_key("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: None,
            },
            Command::Create {
                id: 11,
                kind: schema_key("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(10)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: prop_key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(11)),
            },
            Command::Set {
                object: ObjectRef::Id(10),
                property: prop_key("Drawable", "drawableFlags"),
                value: CommandValue::Unsigned(u32::from(DrawableFlag::OPAQUE.0)),
            },
            Command::Create {
                id: 12,
                kind: schema_key("LayoutCssStyle"),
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
                value: CommandValue::Number(60.0),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: PRESSABLE,
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: PRESS_BACKGROUND_COLOR,
                value: CommandValue::Color(PRESSED_RED),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: PRESS_OPACITY,
                value: CommandValue::Number(0.5),
            },
            Command::Set {
                object: ObjectRef::Id(12),
                property: PRESS_SCALE,
                value: CommandValue::Number(0.92),
            },
            Command::Create {
                id: 13,
                kind: schema_key("Fill"),
                parent: Some(ObjectRef::Id(10)),
                after: Some(ObjectRef::Id(12)),
            },
            Command::Create {
                id: 14,
                kind: schema_key("SolidColor"),
                parent: Some(ObjectRef::Id(13)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(14),
                property: prop_key("SolidColor", "colorValue"),
                value: CommandValue::Color(BASE_BLUE),
            },
        ];
        let applied = scene
            .apply_commands(&SceneObject::root(0), &cmds)
            .expect("create pressed-look box by command");
        assert!(applied.rebuilt && !applied.created.is_empty());
    });

    // Compare recorded draw streams at amount 0, mid-ease (60 ms), and 1 (120 ms).
    assert_eq!(
        normalized_draw_commands(&from_file.draw_stream()),
        normalized_draw_commands(&from_cmd.draw_stream()),
        "scene-file and command routes must draw identically at rest"
    );
    from_file.step_with(
        0.060,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
    );
    from_cmd.step_with(
        0.060,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
    );
    assert_eq!(
        normalized_draw_commands(&from_file.draw_stream()),
        normalized_draw_commands(&from_cmd.draw_stream()),
        "scene-file and command routes must draw identically mid-ease"
    );
    from_file.step_with(0.060, &[]);
    from_cmd.step_with(0.060, &[]);
    assert_eq!(
        normalized_draw_commands(&from_file.draw_stream()),
        normalized_draw_commands(&from_cmd.draw_stream()),
        "scene-file and command routes must draw identically at full press"
    );

    // Mid-press Set of all three keys (SetClass::Value, no rebuild) updates the live draw.
    const ALT_PURPLE: u32 = 0xff80_20c0;
    let cmd_button = from_cmd.resolve(&SceneObject {
        object: ObjectRef::Id(10),
        path: Vec::new(),
        rows: Vec::new(),
    });
    from_cmd.run_driver_once(|scene| {
        let applied = scene
            .apply_commands(
                &SceneObject::root(0),
                &[
                    Command::Set {
                        object: ObjectRef::Id(12),
                        property: PRESS_BACKGROUND_COLOR,
                        value: CommandValue::Color(ALT_PURPLE),
                    },
                    Command::Set {
                        object: ObjectRef::Id(12),
                        property: PRESS_OPACITY,
                        value: CommandValue::Number(0.3),
                    },
                    Command::Set {
                        object: ObjectRef::Id(12),
                        property: PRESS_SCALE,
                        value: CommandValue::Number(0.8),
                    },
                ],
            )
            .expect("mid-press Set of pressed-look keys");
        assert!(
            !applied.rebuilt,
            "mid-press Set of pressed-look keys must be SetClass::Value without rebuild"
        );
    });
    // Still pressed at amount 1.0 (press group was NOT rebuilt or dropped!).
    assert_eq!(box_pressed_amount(&cmd_button), 1.0);
    let updated_stream = from_cmd.draw_stream();
    assert_eq!(draw_path_colors(&updated_stream), vec![ALT_PURPLE]);
    assert!((box_held_fade(&cmd_button) - 0.3).abs() < 1e-4);
    let m = box_world_transform(&cmd_button);
    assert!((m.values()[0] - 0.8).abs() < 1e-4 && (m.values()[3] - 0.8).abs() < 1e-4);
}

#[test]
fn static_page_advances_while_easing_and_settles() {
    use V::*;
    let bytes = single_box_scene(
        false,
        Some(BASE_BLUE),
        1.0,
        1.0,
        &[
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESSED_RED)),
            ("pressScale", F(0.9)),
        ],
    );
    let mut fx = PressedFixture::from_bytes(&bytes, true);
    // Initial zero-time layout settle, then the static page is settled at rest.
    fx.step_with(0.0, &[]);
    let init = fx.step_with(0.0, &[]);
    assert!(init.settled && !init.keep_going);
    let button = fx.object_at(3);

    // Pointer down starts the 120 ms ease; static page keeps going and takes elapsed time.
    let down = fx.step_with(
        0.060,
        &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
    );
    assert!(down.keep_going && !down.settled);
    assert!((box_pressed_amount(&button) - press_look_ease(0.5)).abs() < 1e-4);

    // Finish the down ease: reaches 1.0 and settles while still held.
    let landed = fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 1.0);
    assert!(landed.settled);
    let quiet_held = fx.step_with(0.016, &[]);
    assert!(!quiet_held.keep_going && quiet_held.settled);

    // Pointer up starts the 120 ms release ease; static page keeps going again.
    let up = fx.step_with(
        0.060,
        &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 0)],
    );
    assert_eq!(up.presses.len(), 1);
    assert!(up.keep_going && !up.settled);
    assert!(box_pressed_amount(&button) > 0.0 && box_pressed_amount(&button) < 1.0);

    // Finish the release ease: reaches 0.0 and settles cleanly.
    let released = fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);
    assert!(released.settled);
    let quiet = fx.step_with(0.016, &[]);
    assert!(!quiet.keep_going && quiet.settled);
}

#[test]
fn fading_box_and_clipping_parent() {
    use V::*;
    // 1. Box already fading at opacity 0.8 with pressOpacity 0.5 -> 0.4 through group opacity.
    {
        let bytes = single_box_scene(
            true,
            Some(BASE_BLUE),
            0.8,
            1.0,
            &[("pressable", U(1)), ("pressOpacity", F(0.5))],
        );
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let button = fx.object_at(3);
        assert!((box_held_fade(&button) - 0.8).abs() < 1e-4);

        fx.step_with(
            0.120,
            &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        assert!((box_held_fade(&button) - 0.4).abs() < 1e-4);
        let mods = modulate_opacities(&fx.draw_stream());
        assert!(
            !mods.is_empty() && (mods[0] - 0.4).abs() < 1e-3,
            "fading box with pressOpacity must modulate at 0.8 * 0.5 = 0.4, got {mods:?}"
        );
        // Authored opacity is untouched.
        let authored = button
            .with(|o| o.as_layout_component().unwrap().opacity())
            .unwrap();
        assert!((authored - 0.8).abs() < 1e-6);
    }

    // 2. Box inside a clipping parent (overflowX/Y = hidden = 2) with pressScale = 1.5.
    {
        let mut b = css_file_header();
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("Page")),
                ("width", F(200.0)),
                ("height", F(200.0)),
                ("styleId", U(1)),
            ],
        ); // 0
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
        obj(
            &mut b,
            "LayoutCssStyle",
            &[("parentId", U(0)), ("display", U(1))],
        ); // 2

        // Clipping parent at (0, 0, 100, 100).
        obj(
            &mut b,
            "LayoutComponent",
            &[("name", S("Clip")), ("parentId", U(0)), ("styleId", U(4))],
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

        // Pressable child inside Clip at (0, 0, 80, 80).
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S("Scaled")),
                ("parentId", U(3)),
                ("styleId", U(7)),
                ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
            ],
        ); // 6
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(6))]); // 7
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(6)),
                ("widthKind", U(1)),
                ("width", F(80.0)),
                ("heightKind", U(1)),
                ("height", F(80.0)),
                ("pressable", U(1)),
                ("pressScale", F(1.5)),
            ],
        ); // 8
        obj(&mut b, "Fill", &[("parentId", U(6))]); // 9
        obj(
            &mut b,
            "SolidColor",
            &[("parentId", U(9)), ("colorValue", Color(BASE_BLUE))],
        ); // 10
        append_empty_state_machine(&mut b);

        let mut fx = PressedFixture::from_bytes(&b, false);
        fx.step_with(0.0, &[]);
        fx.step_with(0.120, &[ptr(PointerKind::Down, 40.0, 40.0, 0)]);
        let stream = fx.draw_stream();
        let clip_idx = stream
            .lines()
            .position(|line| line.starts_with("clipPath"))
            .expect("clipping parent must emit clipPath");
        let draw_idx = stream
            .lines()
            .position(|line| line.starts_with("drawPath"))
            .expect("scaled child must emit drawPath");
        assert!(
            clip_idx < draw_idx,
            "parent clipPath must enclose scaled child drawPath:\n{stream}"
        );
        let child = fx.object_at(6);
        assert!((box_world_transform(&child).values()[0] - 1.5).abs() < 1e-4);
    }
}

#[test]
fn nested_pressables_only_innermost_shows_look() {
    use V::*;
    const OUTER_BASE: u32 = 0xff30_3030;
    const OUTER_PRESS: u32 = 0xff90_9010;
    const INNER_BASE: u32 = 0xff20_4080;
    const INNER_PRESS: u32 = 0xffc0_2040;

    let mut b = css_file_header();
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(1)),
        ],
    ); // 0
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 2

    // Outer pressable (0..180, 0..120).
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("Outer")),
            ("parentId", U(0)),
            ("styleId", U(4)),
            ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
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
            ("width", F(180.0)),
            ("heightKind", U(1)),
            ("height", F(120.0)),
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(OUTER_PRESS)),
            ("pressScale", F(0.95)),
        ],
    ); // 5
    obj(&mut b, "Fill", &[("parentId", U(3))]); // 6
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(6)), ("colorValue", Color(OUTER_BASE))],
    ); // 7

    // Inner pressable (0..80, 0..60) inside Outer.
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("Inner")),
            ("parentId", U(3)),
            ("styleId", U(9)),
            ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
        ],
    ); // 8
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(8))]); // 9
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(8)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(80.0)),
            ("heightKind", U(1)),
            ("height", F(60.0)),
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(INNER_PRESS)),
            ("pressScale", F(0.9)),
        ],
    ); // 10
    obj(&mut b, "Fill", &[("parentId", U(8))]); // 11
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(11)), ("colorValue", Color(INNER_BASE))],
    ); // 12
    append_empty_state_machine(&mut b);

    let mut fx = PressedFixture::from_bytes(&b, false);
    fx.step_with(0.0, &[]);
    let outer = fx.object_at(3);
    let inner = fx.object_at(8);

    // Press inside Inner (40, 30): ONLY Inner shows its pressed look.
    fx.step_with(0.120, &[ptr(PointerKind::Down, 40.0, 30.0, 0)]);
    assert_eq!(box_pressed_amount(&inner), 1.0);
    assert_eq!(
        box_pressed_amount(&outer),
        0.0,
        "outer must not show pressed look when inner took press"
    );
    assert_eq!(
        draw_path_colors(&fx.draw_stream()),
        vec![OUTER_BASE, INNER_PRESS]
    );
    // Release still bubbles taps deepest-first (inner then outer).
    let up = fx.step_with(0.120, &[ptr(PointerKind::Up, 40.0, 30.0, 0)]);
    assert_eq!(up.presses.len(), 2);
    assert_eq!(up.presses[0].object, ObjectRef::Loaded(8));
    assert_eq!(up.presses[1].object, ObjectRef::Loaded(3));
    assert_eq!(box_pressed_amount(&inner), 0.0);

    // Press on Outer outside Inner (140, 90): Outer shows its pressed look.
    fx.step_with(0.120, &[ptr(PointerKind::Down, 140.0, 90.0, 1)]);
    assert_eq!(box_pressed_amount(&outer), 1.0);
    assert_eq!(box_pressed_amount(&inner), 0.0);
    assert_eq!(
        draw_path_colors(&fx.draw_stream()),
        vec![OUTER_PRESS, INNER_BASE]
    );
}

fn nested_box_page_center(host: &CoreHandle, child_box: &CoreHandle) -> Vec2D {
    let host_bounds = host
        .with_downcast::<NestedArtboardLayout, _>(NestedArtboardLayout::layout_bounds)
        .expect("NestedArtboardLayout");
    let box_bounds = child_box
        .with(|o| o.as_layout_component().unwrap().layout_bounds())
        .expect("live box");
    Vec2D::new(
        host_bounds.left() + (box_bounds.left() + box_bounds.right()) * 0.5,
        host_bounds.top() + (box_bounds.top() + box_bounds.bottom()) * 0.5,
    )
}

fn list_row_box_page_center(list: &CoreHandle, row_index: usize, child_box: &CoreHandle) -> Vec2D {
    let box_bounds = child_box
        .with(|o| o.as_layout_component().unwrap().layout_bounds())
        .expect("live box");
    let local_center = Vec2D::new(
        (box_bounds.left() + box_bounds.right()) * 0.5,
        (box_bounds.top() + box_bounds.bottom()) * 0.5,
    );
    let wt = list
        .with_downcast::<ArtboardComponentList, _>(|list| {
            let row_ab = list
                .artboard_instance(row_index as i32)
                .expect("row artboard");
            list.world_transform_for_artboard(&row_ab)
        })
        .expect("ArtboardComponentList");
    wt * local_center
}

#[test]
fn nested_artboard_and_keyed_list_row_show_pressed_look() {
    // 1. Inside a nested artboard (two_uses_fixture: two Card uses).
    {
        let bytes = two_uses_fixture(PageMachine::OneLayer);
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let page_global_id =
            source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
        let first_path = vec![RuntimeGeometryHitPathSegment {
            artboard_global_id: page_global_id,
            local_id: page::FIRST,
        }];
        let second_path = vec![RuntimeGeometryHitPathSegment {
            artboard_global_id: page_global_id,
            local_id: page::SECOND,
        }];
        let first_root = SceneObject::nested(first_path.clone(), 0);
        let second_root = SceneObject::nested(second_path.clone(), 0);
        fx.run_driver_once(move |scene| {
            for root in [&first_root, &second_root] {
                scene
                    .apply_commands(
                        root,
                        &[
                            Command::Set {
                                object: ObjectRef::Loaded(card::BUTTON_RECORD as u32),
                                property: PRESSABLE,
                                value: CommandValue::Unsigned(1),
                            },
                            Command::Set {
                                object: ObjectRef::Loaded(card::BUTTON_RECORD as u32),
                                property: PRESS_BACKGROUND_COLOR,
                                value: CommandValue::Color(PRESSED_RED),
                            },
                            Command::Set {
                                object: ObjectRef::Loaded(card::BUTTON_RECORD as u32),
                                property: PRESS_SCALE,
                                value: CommandValue::Number(0.9),
                            },
                        ],
                    )
                    .expect("configure nested button pressed look");
            }
        });
        let first_btn = fx.resolve(&SceneObject::nested(first_path, card::BUTTON));
        let second_btn = fx.resolve(&SceneObject::nested(second_path, card::BUTTON));
        let second_host = fx.object_at(page::SECOND);
        let center = nested_box_page_center(&second_host, &second_btn);

        fx.step_with(0.120, &[ptr(PointerKind::Down, center.x, center.y, 0)]);
        assert_eq!(box_pressed_amount(&second_btn), 1.0);
        assert_eq!(
            box_pressed_amount(&first_btn),
            0.0,
            "sibling nested artboard untouched"
        );
        assert!(
            draw_path_colors(&fx.draw_stream()).contains(&PRESSED_RED),
            "nested artboard button must draw pressed background color"
        );
        fx.step_with(0.120, &[ptr(PointerKind::Up, center.x, center.y, 0)]);
        assert_eq!(box_pressed_amount(&second_btn), 0.0);
    }

    // 2. Inside a keyed list row (keyed_plans_fixture).
    {
        let bytes = keyed_plans_fixture(Cards::Keyed);
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let page_global_id =
            source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
        let list_path = vec![RuntimeGeometryHitPathSegment {
            artboard_global_id: page_global_id,
            local_id: keyed_page::CARDS,
        }];
        let alpha_row = vec![RuntimeListRowKey {
            artboard_global_id: page_global_id,
            host_local_id: keyed_page::CARDS,
            key: b"alpha".as_slice().into(),
        }];
        let beta_row = vec![RuntimeListRowKey {
            artboard_global_id: page_global_id,
            host_local_id: keyed_page::CARDS,
            key: b"beta".as_slice().into(),
        }];
        let alpha_root = SceneObject::in_rows(list_path.clone(), alpha_row.clone(), 0);
        let beta_root = SceneObject::in_rows(list_path.clone(), beta_row.clone(), 0);
        fx.run_driver_once(move |scene| {
            let cards = SceneObject::root(keyed_page::CARDS);
            scene.mount_row(&cards, b"alpha").expect("mount alpha");
            scene.mount_row(&cards, b"beta").expect("mount beta");
            for root in [&alpha_root, &beta_root] {
                // keyed_card::BUTTON is 10, its LayoutCssStyle record is 11.
                scene
                    .apply_commands(
                        root,
                        &[
                            Command::Set {
                                object: ObjectRef::Loaded(11),
                                property: PRESSABLE,
                                value: CommandValue::Unsigned(1),
                            },
                            Command::Set {
                                object: ObjectRef::Loaded(11),
                                property: PRESS_BACKGROUND_COLOR,
                                value: CommandValue::Color(PRESSED_RED),
                            },
                            Command::Set {
                                object: ObjectRef::Loaded(11),
                                property: PRESS_OPACITY,
                                value: CommandValue::Number(0.5),
                            },
                        ],
                    )
                    .expect("configure row pressed look");
            }
        });
        let alpha_btn = fx.resolve(&SceneObject::in_rows(
            list_path.clone(),
            alpha_row,
            keyed_card::BUTTON,
        ));
        let beta_btn = fx.resolve(&SceneObject::in_rows(
            list_path,
            beta_row,
            keyed_card::BUTTON,
        ));
        let list = fx.object_at(keyed_page::CARDS);
        let center = list_row_box_page_center(&list, 1, &beta_btn);

        fx.step_with(0.120, &[ptr(PointerKind::Down, center.x, center.y, 0)]);
        assert_eq!(box_pressed_amount(&beta_btn), 1.0);
        assert_eq!(
            box_pressed_amount(&alpha_btn),
            0.0,
            "other row must stay unpressed"
        );
        assert!((box_held_fade(&beta_btn) - 0.5).abs() < 1e-4);
        assert!(draw_path_colors(&fx.draw_stream()).contains(&PRESSED_RED));
        fx.step_with(0.120, &[ptr(PointerKind::Up, center.x, center.y, 0)]);
        assert_eq!(box_pressed_amount(&beta_btn), 0.0);
    }
}

#[test]
fn scroll_taking_pointer_releases_pressed_look_with_ease() {
    use V::*;
    let mut b = css_file_header();
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(1)),
        ],
    ); // 0
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 2

    // Viewport (200x100, overflowY = scroll = 3).
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("Viewport")),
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
            ("flexDirection", U(2)),
            ("widthKind", U(1)),
            ("width", F(200.0)),
            ("heightKind", U(1)),
            ("height", F(100.0)),
            ("overflowY", U(3)),
        ],
    ); // 5

    // Scrollable content (200x400) with vertical ScrollConstraint (directionValue = 1).
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("Content")),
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
            ("display", U(1)),
            ("flexDirection", U(2)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(200.0)),
            ("heightKind", U(1)),
            ("height", F(400.0)),
        ],
    ); // 8
    obj(
        &mut b,
        "ScrollConstraint",
        &[("parentId", U(6)), ("directionValue", U(1))],
    ); // 9

    // Pressable item inside scroll content (200x80).
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("Item")),
            ("parentId", U(6)),
            ("styleId", U(11)),
            ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
        ],
    ); // 10
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(10))]); // 11
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(10)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(200.0)),
            ("heightKind", U(1)),
            ("height", F(80.0)),
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESSED_RED)),
            ("pressScale", F(0.95)),
        ],
    ); // 12
    obj(&mut b, "Fill", &[("parentId", U(10))]); // 13
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(13)), ("colorValue", Color(BASE_BLUE))],
    ); // 14
    append_empty_state_machine(&mut b);

    let mut fx = PressedFixture::from_bytes(&b, false);
    fx.step_with(0.0, &[]);
    let item = fx.object_at(10);

    // Press down on Item for 60 ms -> amount rises to press_look_ease(0.5).
    fx.step_with(0.060, &[ptr_at(PointerKind::Down, 100.0, 40.0, 0, 0.0)]);
    let peak = box_pressed_amount(&item);
    assert!((peak - press_look_ease(0.5)).abs() < 1e-4);

    // Drag vertically past scroll threshold -> scroll takes pointer and releases look with ease.
    let drag = fx.step_with(
        0.0,
        &[
            ptr_at(PointerKind::Move, 100.0, 30.0, 0, 0.060),
            ptr_at(PointerKind::Move, 100.0, 10.0, 0, 0.076),
        ],
    );
    assert!(
        drag.taken_pointers.contains(&0),
        "scroll must take pointer 0: {:?}",
        drag.taken_pointers
    );
    assert_eq!(
        box_pressed_amount(&item),
        peak,
        "scroll taking pointer starts release ease from current amount without jumping"
    );
    fx.step_with(0.060, &[]);
    assert!(box_pressed_amount(&item) > 0.0 && box_pressed_amount(&item) < peak);
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&item), 0.0);

    // Lifting after scroll took the pointer reports no tap.
    let up = fx.step_with(0.0, &[ptr_at(PointerKind::Up, 100.0, 10.0, 0, 0.200)]);
    assert!(up.presses.is_empty());
}

#[test]
fn pages_without_pressed_look_draw_byte_identical_across_scenes() {
    use V::*;

    // 1. Static CSS page with a pressable box and NO pressed-look properties:
    // pressing neither changes the draw stream nor wakes the static page for easing.
    {
        let bytes = single_box_scene(false, Some(BASE_BLUE), 1.0, 1.0, &[("pressable", U(1))]);
        let mut fx = PressedFixture::from_bytes(&bytes, true);
        fx.step_with(0.0, &[]);
        fx.step_with(0.0, &[]);
        let _ = fx.draw_stream();
        let before = fx.draw_stream();

        let down = fx.step_with(
            0.060,
            &[ptr(PointerKind::Down, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        assert!(
            !down.keep_going && down.settled,
            "no pressed-look keys must not wake static page"
        );
        assert_eq!(
            fx.draw_stream(),
            before,
            "draw stream must be byte-identical while held"
        );

        let up = fx.step_with(
            0.060,
            &[ptr(PointerKind::Up, BOX_CENTER.0, BOX_CENTER.1, 0)],
        );
        assert_eq!(up.presses.len(), 1);
        assert_eq!(
            fx.draw_stream(),
            before,
            "draw stream must stay byte-identical after release"
        );
    }

    // 2. Nested artboards page with no pressed-look properties.
    {
        let bytes = two_uses_fixture(PageMachine::OneLayer);
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        let _ = fx.draw_stream();
        let before = fx.draw_stream();
        fx.step_with(0.060, &[ptr(PointerKind::Down, 50.0, 50.0, 0)]);
        assert_eq!(fx.draw_stream(), before);
        fx.step_with(0.060, &[ptr(PointerKind::Up, 50.0, 50.0, 0)]);
        assert_eq!(fx.draw_stream(), before);
    }

    // 3. Keyed list rows page with no pressed-look properties.
    {
        let bytes = keyed_plans_fixture(Cards::Keyed);
        let mut fx = PressedFixture::from_bytes(&bytes, false);
        fx.step_with(0.0, &[]);
        fx.run_driver_once(|scene| {
            let cards = SceneObject::root(keyed_page::CARDS);
            scene.mount_row(&cards, b"alpha").expect("mount alpha");
        });
        let _ = fx.draw_stream();
        let before = fx.draw_stream();
        fx.step_with(0.060, &[ptr(PointerKind::Down, 20.0, 20.0, 0)]);
        assert_eq!(fx.draw_stream(), before);
        fx.step_with(0.060, &[ptr(PointerKind::Up, 20.0, 20.0, 0)]);
        assert_eq!(fx.draw_stream(), before);
    }
}

/// UNIV-8142 finding 1: a settled, quiet keyed list row must wake when a
/// pressed look starts or ends, ease over 120 ms while drawing each frame,
/// stop asking for frames and go quiet again once held at rest, and do the
/// same on release.
#[test]
fn settled_quiet_keyed_list_row_wakes_for_pressed_look_and_returns_quiet() {
    use crate::mechanical_port::source::artboard::Artboard;
    use V::{Color, F, S, U};

    let bytes = {
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        // Artboard 0: static page holding a keyed ArtboardComponentList of row artboard 1.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("quiet_row_press_page")),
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
        obj(
            &mut b,
            "ArtboardComponentList",
            &[
                ("name", S("rows")),
                ("parentId", U(0)),
                ("rowArtboardId", U(1)),
            ],
        ); // 3

        // Artboard 1: plain CSS row with a pressable box that has a pressed look
        // (no ScrollConstraint or script, so the row settles into QuietState::Quiet).
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("quiet_press_row")),
                ("width", F(200.0)),
                ("height", F(80.0)),
                ("styleId", U(2)),
            ],
        ); // 0
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(0)),
                ("display", U(1)),
                ("widthKind", U(1)),
                ("width", F(200.0)),
                ("heightKind", U(1)),
                ("height", F(80.0)),
            ],
        ); // 1
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
        obj(
            &mut b,
            "LayoutComponent",
            &[
                ("name", S("button")),
                ("parentId", U(0)),
                ("styleId", U(4)),
                ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
            ],
        ); // 3
        obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(3)),
                ("widthKind", U(1)),
                ("width", F(120.0)),
                ("heightKind", U(1)),
                ("height", F(60.0)),
                ("pressable", U(1)),
                ("pressBackgroundColor", Color(PRESSED_RED)),
                ("pressOpacity", F(0.5)),
            ],
        ); // 5
        b
    };

    const LIST_ID: usize = 3;
    const ROW_BUTTON_ID: usize = 3;

    let mut fx = PressedFixture::from_bytes(&bytes, true);
    fx.step_with(0.0, &[]);
    let page_global_id = source_artboard_global_id(&fx.artboard.native_handle()).expect("page id");
    let list_path = vec![RuntimeGeometryHitPathSegment {
        artboard_global_id: page_global_id,
        local_id: LIST_ID,
    }];
    let alpha_row = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: LIST_ID,
        key: b"alpha".as_slice().into(),
    }];
    let beta_row = vec![RuntimeListRowKey {
        artboard_global_id: page_global_id,
        host_local_id: LIST_ID,
        key: b"beta".as_slice().into(),
    }];
    fx.run_driver_once(move |scene| {
        let rows = SceneObject::root(LIST_ID);
        scene.mount_row(&rows, b"alpha").expect("mount alpha");
        scene.mount_row(&rows, b"beta").expect("mount beta");
    });

    let beta_btn = fx.resolve(&SceneObject::in_rows(
        list_path.clone(),
        beta_row,
        ROW_BUTTON_ID,
    ));
    let alpha_btn = fx.resolve(&SceneObject::in_rows(list_path, alpha_row, ROW_BUTTON_ID));
    let list = fx.object_at(LIST_ID);
    let beta_artboard = list
        .with_downcast::<ArtboardComponentList, _>(|list| list.artboard_instance(1))
        .flatten()
        .expect("beta row artboard");
    let row_is_quiet =
        || beta_artboard.with_artboard(|ab| ab.quiet_host_row() != Artboard::NO_QUIET_ROW);

    // Settle the rows completely so beta goes quiet.
    for _ in 0..10 {
        let out = fx.step_with(0.016, &[]);
        if !out.keep_going && !out.dirty && out.settled && row_is_quiet() {
            break;
        }
    }
    let settled = fx.step_with(0.016, &[]);
    assert!(
        !settled.keep_going && !settled.dirty && settled.settled,
        "page must be settled before pressing quiet row: keep_going={} dirty={} settled={}",
        settled.keep_going,
        settled.dirty,
        settled.settled
    );
    assert!(row_is_quiet(), "beta row must be quiet before pressing it");

    let center = list_row_box_page_center(&list, 1, &beta_btn);
    let rest_stream = fx.draw_stream();

    // Press down on the quiet row: must wake it, ease on the first frame, and draw the look.
    let down = fx.step_with(0.040, &[ptr(PointerKind::Down, center.x, center.y, 0)]);
    let down_amount = box_pressed_amount(&beta_btn);
    assert!(
        down_amount > 0.0 && down_amount < 1.0,
        "quiet row must wake and ease pressed look on down; got amount={down_amount}"
    );
    assert!(down.keep_going && !down.settled);
    assert!(
        !row_is_quiet(),
        "row must stay awake while pressed look eases"
    );
    let down_stream = fx.draw_stream();
    assert_ne!(
        down_stream, rest_stream,
        "pressed look must be drawn on the next frame"
    );
    assert!(
        !modulate_opacities(&down_stream).is_empty(),
        "blended pressOpacity must be drawn mid-ease"
    );

    // Mid-ease step (80 ms total): advances further and draws a new frame.
    let mid = fx.step_with(0.040, &[]);
    let mid_amount = box_pressed_amount(&beta_btn);
    assert!(
        mid_amount > down_amount && mid_amount < 1.0,
        "pressed look must keep easing at 80 ms: down={down_amount} mid={mid_amount}"
    );
    assert!(mid.keep_going && !mid.settled);
    assert!(!row_is_quiet(), "row must remain awake at 80 ms");
    let mid_stream = fx.draw_stream();
    assert_ne!(mid_stream, down_stream);

    // Finish the 120 ms ease (140 ms total): lands at 1.0 and draws full pressed look.
    let _land = fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&beta_btn), 1.0);
    assert_eq!(box_pressed_amount(&alpha_btn), 0.0);
    assert!(draw_path_colors(&fx.draw_stream()).contains(&PRESSED_RED));
    assert!((box_held_fade(&beta_btn) - 0.5).abs() < 1e-4);

    // Once landed while still held, the page stops asking for frames and the row goes quiet again.
    let mut held_settled = None;
    for _ in 0..4 {
        let out = fx.step_with(0.016, &[]);
        if !out.keep_going && !out.dirty && out.settled && row_is_quiet() {
            held_settled = Some(out);
            break;
        }
    }
    assert!(
        held_settled.is_some(),
        "page must rest and beta row must go quiet again once pressed look lands"
    );

    // Release on the quiet held row: must wake again, ease back over 120 ms, and draw each frame.
    let held_stream = fx.draw_stream();
    let up = fx.step_with(0.040, &[ptr(PointerKind::Up, center.x, center.y, 0)]);
    let up_amount = box_pressed_amount(&beta_btn);
    assert!(
        up_amount > 0.0 && up_amount < 1.0,
        "quiet held row must wake and ease back on release; got amount={up_amount}"
    );
    assert!(up.keep_going && !up.settled);
    assert!(!row_is_quiet(), "row must stay awake while release eases");
    let up_stream = fx.draw_stream();
    assert_ne!(
        up_stream, held_stream,
        "release ease must be drawn on the next frame"
    );

    let up_mid = fx.step_with(0.040, &[]);
    let up_mid_amount = box_pressed_amount(&beta_btn);
    assert!(
        up_mid_amount > 0.0 && up_mid_amount < up_amount,
        "release ease must move toward 0 at 80 ms: up={up_amount} mid={up_mid_amount}"
    );
    assert!(up_mid.keep_going && !up_mid.settled);
    assert!(!row_is_quiet(), "row must remain awake at 80 ms of release");
    let up_mid_stream = fx.draw_stream();
    assert_ne!(up_mid_stream, up_stream);

    // Finish release ease: lands at 0.0, then page rests and row returns to quiet.
    let _up_land = fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&beta_btn), 0.0);
    assert!(!draw_path_colors(&fx.draw_stream()).contains(&PRESSED_RED));

    let mut final_settled = None;
    for _ in 0..4 {
        let out = fx.step_with(0.016, &[]);
        if !out.keep_going && !out.dirty && out.settled && row_is_quiet() {
            final_settled = Some(out);
            break;
        }
    }
    assert!(
        final_settled.is_some(),
        "page must rest and beta row must return to quiet after release lands"
    );
}

/// UNIV-8142 finding 2: a pressed look easing in a hosted child must not keep
/// a static page owing time while the host is paused or collapsed; when the
/// host resumes, the page owes time again and the ease lands.
#[test]
fn static_page_nested_host_pressed_look_respects_pause_and_collapse() {
    use crate::css_layout::keys::DISPLAY;
    use V::{Color, F, S, U};

    const DISPLAY_NONE: u32 = 3;

    let bytes = {
        let mut b = paint_header();
        obj(&mut b, "Backboard", &[]);
        // Artboard 0: static page holding wrapper -> NestedArtboardLayout -> Artboard 1.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("static_nested_press_page")),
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

        // Artboard 1: hosted card with a pressable box that has a pressed look.
        obj(
            &mut b,
            "Artboard",
            &[
                ("name", S("nested_press_card")),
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
            &[
                ("name", S("button")),
                ("parentId", U(0)),
                ("styleId", U(4)),
                ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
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
                ("height", F(80.0)),
                ("pressable", U(1)),
                ("pressBackgroundColor", Color(PRESSED_RED)),
                ("pressOpacity", F(0.5)),
            ],
        ); // 5
        b
    };

    let mut fx = PressedFixture::from_bytes(&bytes, true);
    fx.step_with(0.016, &[]);
    let quiet = fx.step_with(0.016, &[]);
    assert!(!quiet.keep_going && !quiet.dirty && quiet.settled);

    let host = fx.object_at(6);
    let child_ab = host
        .with(|o| o.as_nested_artboard()?.artboard_instance_default())
        .flatten()
        .expect("hosted child artboard");
    let button = child_ab
        .with_artboard(|ab| ab.base.objects()[3].clone())
        .expect("nested button");
    let center = nested_box_page_center(&host, &button);

    let set_host_paused = |paused: bool| {
        host.with_mut(|o| {
            o.as_nested_artboard_mut()
                .expect("nested artboard")
                .base
                .set_is_paused_value(paused);
        });
    };
    let host_collapsed = || {
        host.with(|o| o.as_component().expect("component").is_collapsed())
            .unwrap()
    };

    // 1. Host paused mid-ease: keep_going becomes false and stays false;
    // resuming owes time again and lands the pressed look.
    let down = fx.step_with(0.040, &[ptr(PointerKind::Down, center.x, center.y, 1)]);
    let paused_amount = box_pressed_amount(&button);
    assert!(
        paused_amount > 0.0 && paused_amount < 1.0,
        "mid-ease amount before pause: {paused_amount}"
    );
    assert!(down.keep_going && !down.settled);

    set_host_paused(true);
    let paused_1 = fx.step_with(0.040, &[]);
    assert!(
        !paused_1.keep_going && paused_1.settled,
        "paused host must not owe time on step 1: keep_going={} settled={}",
        paused_1.keep_going,
        paused_1.settled
    );
    let paused_2 = fx.step_with(0.040, &[]);
    assert!(
        !paused_2.keep_going && !paused_2.dirty && paused_2.settled,
        "paused host must keep resting: keep_going={} dirty={} settled={}",
        paused_2.keep_going,
        paused_2.dirty,
        paused_2.settled
    );
    assert_eq!(
        box_pressed_amount(&button),
        paused_amount,
        "paused host must hold the pressed look without advancing it"
    );

    set_host_paused(false);
    let resumed_mid = fx.step_with(0.040, &[]);
    let resumed_amount = box_pressed_amount(&button);
    assert!(
        resumed_mid.keep_going && !resumed_mid.settled,
        "resumed host must owe time again"
    );
    assert!(
        resumed_amount > paused_amount && resumed_amount < 1.0,
        "resumed pressed look must advance from {paused_amount}, got {resumed_amount}"
    );
    let _resumed_land = fx.step_with(0.100, &[]);
    assert_eq!(box_pressed_amount(&button), 1.0);
    assert!(draw_path_colors(&fx.draw_stream()).contains(&PRESSED_RED));
    let after_resume = fx.step_with(0.016, &[]);
    assert!(!after_resume.keep_going && !after_resume.dirty && after_resume.settled);

    // Release and return to rest before collapse subcase.
    fx.step_with(0.150, &[ptr(PointerKind::Up, center.x, center.y, 1)]);
    assert_eq!(box_pressed_amount(&button), 0.0);
    let rest = fx.step_with(0.016, &[]);
    assert!(!rest.keep_going && !rest.dirty && rest.settled);

    // 2. Host collapsed mid-ease (display: none on wrapper): keep_going becomes
    // false and stays false; uncollapsing owes time again and lands the look.
    let down2 = fx.step_with(0.040, &[ptr(PointerKind::Down, center.x, center.y, 2)]);
    let collapsed_amount = box_pressed_amount(&button);
    assert!(
        collapsed_amount > 0.0 && collapsed_amount < 1.0,
        "mid-ease amount before collapse: {collapsed_amount}"
    );
    assert!(down2.keep_going && !down2.settled);

    fx.run_driver_once(|scene| {
        scene
            .apply_commands(
                &SceneObject::root(0),
                &[Command::Set {
                    object: ObjectRef::Loaded(5),
                    property: DISPLAY,
                    value: CommandValue::Unsigned(DISPLAY_NONE),
                }],
            )
            .expect("collapse wrapper");
    });
    assert!(host_collapsed(), "display: none must collapse nested host");
    let frozen_amount = box_pressed_amount(&button);

    let collapsed_1 = fx.step_with(0.040, &[]);
    assert!(
        !collapsed_1.keep_going && collapsed_1.settled,
        "collapsed host must not owe time on step 1: keep_going={} settled={}",
        collapsed_1.keep_going,
        collapsed_1.settled
    );
    let collapsed_2 = fx.step_with(0.040, &[]);
    assert!(
        !collapsed_2.keep_going && !collapsed_2.dirty && collapsed_2.settled,
        "collapsed host must keep resting: keep_going={} dirty={} settled={}",
        collapsed_2.keep_going,
        collapsed_2.dirty,
        collapsed_2.settled
    );
    assert_eq!(
        box_pressed_amount(&button),
        frozen_amount,
        "collapsed host must hold the pressed look without advancing it"
    );

    fx.run_driver_once(|scene| {
        scene
            .apply_commands(
                &SceneObject::root(0),
                &[Command::Set {
                    object: ObjectRef::Loaded(5),
                    property: DISPLAY,
                    value: CommandValue::Unsigned(1),
                }],
            )
            .expect("uncollapse wrapper");
    });
    assert!(
        !host_collapsed(),
        "display: block must uncollapse nested host"
    );

    let uncollapsed_mid = fx.step_with(0.040, &[]);
    let uncollapsed_amount = box_pressed_amount(&button);
    assert!(
        uncollapsed_mid.keep_going && !uncollapsed_mid.settled,
        "uncollapsed host must owe time again"
    );
    assert!(
        uncollapsed_amount > frozen_amount && uncollapsed_amount < 1.0,
        "uncollapsed pressed look must advance from {frozen_amount}, got {uncollapsed_amount}"
    );
    let _uncollapsed_land = fx.step_with(0.100, &[]);
    assert_eq!(box_pressed_amount(&button), 1.0);
    assert!(draw_path_colors(&fx.draw_stream()).contains(&PRESSED_RED));
    let after_uncollapse = fx.step_with(0.016, &[]);
    assert!(!after_uncollapse.keep_going && !after_uncollapse.dirty && after_uncollapse.settled);
}

/// Independent `cubic-bezier(0.16, 1, 0.3, 1)`: solve x(t) = progress by
/// bisection on the bezier with P1 = (0.16, 1) and P2 = (0.3, 1), then
/// return y(t).
fn reference_press_curve(progress: f64) -> f64 {
    fn bezier(t: f64, p1: f64, p2: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
    }
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if bezier(mid, 0.16, 0.3) < progress {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bezier(0.5 * (lo + hi), 1.0, 1.0)
}

#[test]
fn press_look_curve_is_cubic_bezier_016_1_03_1() {
    assert_eq!(press_look_ease(0.0), 0.0);
    assert_eq!(press_look_ease(1.0), 1.0);
    for progress in [0.1_f32, 0.25, 0.5, 0.75] {
        let expected = reference_press_curve(f64::from(progress));
        let actual = f64::from(press_look_ease(progress));
        assert!(
            (actual - expected).abs() < 1e-4,
            "press curve at {progress}: got {actual}, expected {expected}"
        );
    }
    let mut prev = 0.0_f32;
    for i in 0..=100 {
        let value = press_look_ease(i as f32 / 100.0);
        assert!(
            value >= prev,
            "press curve must not fall at sample {i}: {prev} -> {value}"
        );
        assert!(
            value <= 1.0,
            "press curve must not pass 1 at sample {i}: {value}"
        );
        prev = value;
    }
}

/// A step size whose 24 steps reach the 120 ms ease end in f32.
const PRESS_STEP_SECONDS: f32 = 0.005;
const PRESS_STEPS_PER_EASE: usize = 24;

/// Advance in small steps after a retarget toward `target`, checking that the
/// amount only moves toward `target`, never passes it, and lands on it at
/// 120 ms.
fn assert_eases_toward(state: &mut PressLookState, target: f32, context: &str) {
    let start = state.amount;
    let mut prev = start;
    for step in 1..=PRESS_STEPS_PER_EASE {
        state.advance(PRESS_STEP_SECONDS);
        let amount = state.amount;
        let toward = (target - amount).abs() <= (target - prev).abs();
        let not_past = if target > start {
            amount <= target
        } else {
            amount >= target
        };
        assert!(
            toward && not_past,
            "{context}: step {step} moved from {prev} to {amount}, target {target}"
        );
        if step == 1 {
            assert_ne!(amount, prev, "{context}: the first step must move");
        }
        if step < PRESS_STEPS_PER_EASE {
            assert!(state.easing, "{context}: must still ease at step {step}");
        }
        prev = amount;
    }
    assert_eq!(
        state.amount, target,
        "{context}: must land on {target} at 120 ms"
    );
    assert!(!state.easing, "{context}: must stop easing at 120 ms");
}

#[test]
fn release_mid_ease_retargets_from_current_amount_without_jump() {
    let mut state = PressLookState::default();
    assert!(state.set_held(true));
    state.advance(0.040);
    let before = state.amount;
    assert!(
        before > 0.0 && before < 1.0,
        "40 ms in must be mid-ease: {before}"
    );
    assert!(state.set_held(false));
    assert_eq!(state.amount, before, "release must not jump");
    assert_eases_toward(&mut state, 0.0, "release mid-ease");
}

#[test]
fn press_again_mid_release_retargets_from_current_amount_without_jump() {
    let mut state = PressLookState::default();
    assert!(state.set_held(true));
    state.advance(PRESS_LOOK_DURATION_SECONDS);
    assert_eq!(state.amount, 1.0);
    assert!(state.set_held(false));
    state.advance(0.040);
    let before = state.amount;
    assert!(
        before > 0.0 && before < 1.0,
        "40 ms into release must be mid-ease: {before}"
    );
    assert!(state.set_held(true));
    assert_eq!(state.amount, before, "press again must not jump");
    assert_eases_toward(&mut state, 1.0, "press again mid-release");
}

// UNIV-8194: a pressable whose semantic data, or an ancestor's, is disabled
// or hidden takes no pressed look, and one that turns so while held lets the
// look go as a release would.

const DISABLED: u32 = crate::mechanical_port::source::generated::semantic::semantic_data_base::SemanticDataBase::IS_DISABLED_BITMASK;
const HIDDEN: u32 = crate::mechanical_port::source::generated::semantic::semantic_data_base::SemanticDataBase::IS_HIDDEN_BITMASK;
/// `SemanticData.stateFlags`.
const STATE_FLAGS: u16 = crate::mechanical_port::source::generated::semantic::semantic_data_base::SemanticDataBase::STATE_FLAGS_PROPERTY_KEY;
const PANEL_SEMANTICS: u32 = 6;
const BUTTON: usize = 7;
const BUTTON_SEMANTICS: usize = 12;
/// Inside the 80x60 button at the top left of the panel.
const BUTTON_POINT: (f32, f32) = (40.0, 30.0);

/// A pressable button inside a panel that is not pressable, each with
/// semantic data loaded with `button_flags` and `panel_flags`:
/// - 0: Artboard (200x200), 1: its LayoutComponentStyle, 2: its LayoutCssStyle
/// - 3: Panel LayoutComponent (180x120), 4: its style, 5: its LayoutCssStyle
/// - 6: Panel SemanticData
/// - 7: Button LayoutComponent (80x60), 8: its style, 9: its LayoutCssStyle
///   (pressable, with a pressed background)
/// - 10: Button Fill, 11: Button SolidColor
/// - 12: Button SemanticData
fn semantic_button_scene(button_flags: u32, panel_flags: u32) -> Vec<u8> {
    use V::*;
    let mut b = css_file_header();
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(200.0)),
            ("height", F(200.0)),
            ("styleId", U(1)),
        ],
    ); // 0
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
    obj(
        &mut b,
        "LayoutCssStyle",
        &[("parentId", U(0)), ("display", U(1))],
    ); // 2
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("Panel")), ("parentId", U(0)), ("styleId", U(4))],
    ); // 3
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]); // 4
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("display", U(1)),
            ("widthKind", U(1)),
            ("width", F(180.0)),
            ("heightKind", U(1)),
            ("height", F(120.0)),
        ],
    ); // 5
    obj(
        &mut b,
        "SemanticData",
        &[
            ("parentId", U(3)),
            ("stateFlags", U(u64::from(panel_flags))),
        ],
    ); // 6
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("Button")),
            ("parentId", U(3)),
            ("styleId", U(8)),
            ("drawableFlags", U(u64::from(DrawableFlag::OPAQUE.0))),
        ],
    ); // 7
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(7))]); // 8
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(7)),
            ("flexShrink", F(0.0)),
            ("widthKind", U(1)),
            ("width", F(80.0)),
            ("heightKind", U(1)),
            ("height", F(60.0)),
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESSED_RED)),
        ],
    ); // 9
    obj(&mut b, "Fill", &[("parentId", U(7))]); // 10
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(10)), ("colorValue", Color(BASE_BLUE))],
    ); // 11
    obj(
        &mut b,
        "SemanticData",
        &[
            ("parentId", U(7)),
            ("role", U(1)),
            ("stateFlags", U(u64::from(button_flags))),
        ],
    ); // 12
    append_empty_state_machine(&mut b);
    b
}

/// Write `SemanticData.stateFlags` on a loaded object by a command, as a
/// host's batch does.
fn set_state_flags(fx: &mut PressedFixture, semantic_data: u32, flags: u32) {
    fx.run_driver_once(move |scene| {
        scene
            .apply_commands(
                &SceneObject::root(0),
                &[Command::Set {
                    object: ObjectRef::Loaded(semantic_data),
                    property: STATE_FLAGS,
                    value: CommandValue::Unsigned(flags),
                }],
            )
            .expect("set semantic state flags");
    });
}

fn with_button_semantics(
    fx: &PressedFixture,
    f: impl FnOnce(&mut crate::mechanical_port::source::semantic::semantic_data::SemanticData),
) {
    fx.object_at(BUTTON_SEMANTICS)
        .with_downcast_mut(f)
        .expect("button semantic data");
}

/// Press the button for 120 ms, then let go: the look is full while held
/// and back at rest 120 ms after, and the release reports one tap.
fn press_and_tap(fx: &mut PressedFixture, button: &CoreHandle, pointer_id: i32) {
    fx.step_with(
        0.120,
        &[ptr(
            PointerKind::Down,
            BUTTON_POINT.0,
            BUTTON_POINT.1,
            pointer_id,
        )],
    );
    assert_eq!(
        box_pressed_amount(button),
        1.0,
        "an enabled press shows the look"
    );
    let up = fx.step_with(
        0.120,
        &[ptr(
            PointerKind::Up,
            BUTTON_POINT.0,
            BUTTON_POINT.1,
            pointer_id,
        )],
    );
    assert_eq!(up.presses.len(), 1, "an enabled press taps");
    assert_eq!(up.presses[0].object, ObjectRef::Loaded(BUTTON as u32));
    assert_eq!(box_pressed_amount(button), 0.0);
}

#[test]
fn disabled_pressable_held_shows_no_pressed_look() {
    for (flags, what) in [(DISABLED, "disabled"), (HIDDEN, "hidden")] {
        let mut fx = PressedFixture::from_bytes(&semantic_button_scene(flags, 0), false);
        fx.step_with(0.0, &[]);
        let button = fx.object_at(BUTTON);

        fx.step_with(
            0.030,
            &[ptr(PointerKind::Down, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
        );
        assert_eq!(
            box_pressed_amount(&button),
            0.0,
            "a {what} pressable must not start its pressed look"
        );
        fx.step_with(0.120, &[]);
        assert_eq!(
            box_pressed_amount(&button),
            0.0,
            "a held {what} pressable stays at rest"
        );
        assert_eq!(draw_path_colors(&fx.draw_stream()), vec![BASE_BLUE]);
        let up = fx.step_with(
            0.0,
            &[ptr(PointerKind::Up, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
        );
        assert!(up.presses.is_empty(), "a {what} pressable reports no tap");
        assert_eq!(box_pressed_amount(&button), 0.0);
    }
}

#[test]
fn pressable_disabled_while_held_eases_back_as_on_release_and_reports_no_tap() {
    let mut fx = PressedFixture::from_bytes(&semantic_button_scene(0, 0), false);
    fx.step_with(0.0, &[]);
    let button = fx.object_at(BUTTON);

    fx.step_with(
        0.060,
        &[ptr(PointerKind::Down, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
    );
    let peak = box_pressed_amount(&button);
    assert!(
        (peak - press_look_ease(0.5)).abs() < 1e-4,
        "60 ms into the press: {peak}"
    );
    with_button_semantics(&fx, |data| data.set_is_disabled(true));
    assert_eq!(
        box_pressed_amount(&button),
        peak,
        "disabling starts the ease back without a jump"
    );
    fx.step_with(0.060, &[]);
    let half_fall = peak * (1.0 - press_look_ease(0.5));
    assert!(
        (box_pressed_amount(&button) - half_fall).abs() < 1e-4,
        "disabled mid-press eases back as a release does: {} vs {half_fall}",
        box_pressed_amount(&button)
    );
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);
    assert_eq!(draw_path_colors(&fx.draw_stream()), vec![BASE_BLUE]);
    let up = fx.step_with(
        0.0,
        &[ptr(PointerKind::Up, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
    );
    assert!(
        up.presses.is_empty(),
        "the release after disabling reports no tap"
    );

    // Hidden while held lets the look go the same way.
    with_button_semantics(&fx, |data| data.set_is_disabled(false));
    fx.step_with(
        0.120,
        &[ptr(PointerKind::Down, BUTTON_POINT.0, BUTTON_POINT.1, 1)],
    );
    assert_eq!(box_pressed_amount(&button), 1.0);
    with_button_semantics(&fx, |data| data.set_is_hidden(true));
    assert_eq!(box_pressed_amount(&button), 1.0, "no jump when hidden");
    fx.step_with(0.060, &[]);
    assert!(
        (box_pressed_amount(&button) - (1.0 - press_look_ease(0.5))).abs() < 1e-4,
        "hidden mid-press eases back as a release does"
    );
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);
    let up = fx.step_with(
        0.0,
        &[ptr(PointerKind::Up, BUTTON_POINT.0, BUTTON_POINT.1, 1)],
    );
    assert!(
        up.presses.is_empty(),
        "the release after hiding reports no tap"
    );
}

#[test]
fn disabled_ancestor_turns_off_pressed_look() {
    // Loaded under a disabled panel: no look while held, and no tap.
    let mut fx = PressedFixture::from_bytes(&semantic_button_scene(0, DISABLED), false);
    fx.step_with(0.0, &[]);
    let button = fx.object_at(BUTTON);
    fx.step_with(
        0.120,
        &[ptr(PointerKind::Down, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
    );
    assert_eq!(
        box_pressed_amount(&button),
        0.0,
        "a pressable under a disabled ancestor must not show its look"
    );
    let up = fx.step_with(
        0.0,
        &[ptr(PointerKind::Up, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
    );
    assert!(up.presses.is_empty());

    // The panel enabled by a command: the button presses as usual.
    set_state_flags(&mut fx, PANEL_SEMANTICS, 0);
    press_and_tap(&mut fx, &button, 1);

    // The panel disabled by a command while the button is held: the look
    // eases back from where it was, as on release, and no tap follows.
    fx.step_with(
        0.060,
        &[ptr(PointerKind::Down, BUTTON_POINT.0, BUTTON_POINT.1, 2)],
    );
    let peak = box_pressed_amount(&button);
    assert!(peak > 0.5 && peak < 1.0, "60 ms into the press: {peak}");
    set_state_flags(&mut fx, PANEL_SEMANTICS, DISABLED);
    assert_eq!(
        box_pressed_amount(&button),
        peak,
        "a disabled ancestor starts the ease back without a jump"
    );
    fx.step_with(0.060, &[]);
    let half_fall = peak * (1.0 - press_look_ease(0.5));
    assert!(
        (box_pressed_amount(&button) - half_fall).abs() < 1e-4,
        "a disabled ancestor eases the look back as a release does"
    );
    fx.step_with(0.060, &[]);
    assert_eq!(box_pressed_amount(&button), 0.0);
    let up = fx.step_with(
        0.0,
        &[ptr(PointerKind::Up, BUTTON_POINT.0, BUTTON_POINT.1, 2)],
    );
    assert!(up.presses.is_empty(), "no tap under a disabled ancestor");
}

#[test]
fn pressable_reenabled_while_held_waits_for_a_new_press() {
    let mut fx = PressedFixture::from_bytes(&semantic_button_scene(0, 0), false);
    fx.step_with(0.0, &[]);
    let button = fx.object_at(BUTTON);

    fx.step_with(
        0.120,
        &[ptr(PointerKind::Down, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
    );
    assert_eq!(box_pressed_amount(&button), 1.0);
    with_button_semantics(&fx, |data| data.set_is_disabled(true));
    fx.step_with(0.060, &[]);
    with_button_semantics(&fx, |data| data.set_is_disabled(false));
    fx.step_with(0.060, &[]);
    assert_eq!(
        box_pressed_amount(&button),
        0.0,
        "re-enabled while still held must not take the look back"
    );
    fx.step_with(
        0.120,
        &[ptr(
            PointerKind::Move,
            BUTTON_POINT.0 + 1.0,
            BUTTON_POINT.1,
            0,
        )],
    );
    assert_eq!(box_pressed_amount(&button), 0.0, "a move takes no look");
    let up = fx.step_with(
        0.0,
        &[ptr(PointerKind::Up, BUTTON_POINT.0, BUTTON_POINT.1, 0)],
    );
    assert!(
        up.presses.is_empty(),
        "the press the disable ended reports no tap"
    );

    // A new press takes the look and taps.
    press_and_tap(&mut fx, &button, 1);
}
