//! Stage 8 (UNIV-8345): Native `InPlaceFlight` live moves on command-built
//! empty surfaces (`File::new_empty_surface`) via `LiveFlight` (62003),
//! `Command::BeginFlights` (tag 13), and `Command::EndFlights` (tag 14).

use std::cell::RefCell;
use std::rc::Rc;

use nuxie_render_api::{
    BlendMode, ImageSampler, Mat2D as RenderMat2D, PersistentFactory, RecordingFactory,
    RenderImage, RenderPaint, RenderPath, Renderer as RenderApiRenderer,
};
use nuxie_runtime::live_move::LiveMoves;
use nuxie_runtime::live_move::records::{
    LiveFlight, RECORD_KEY, RECORD_PROGRESS, RECORD_SIZE_MODE,
};
use nuxie_runtime::page_player::{
    BatchProblem, CommandRefusal, DriverFault, DriverRound, HostDriver, PagePlayer, Playback,
    SceneObject, SceneWriter, Step,
};
use nuxie_runtime::source::artboard::{Artboard, Command, CommandValue, ObjectRef, SurfaceFlight};
use nuxie_runtime::source::file::File;
use nuxie_runtime::source::math::vec2d::Vec2D;
use nuxie_runtime::{ArtboardInstance, CoreHandle, RuntimeFactoryHandle};
use nuxie_schema::definition_by_name;

fn kind(name: &str) -> u16 {
    definition_by_name(name)
        .unwrap_or_else(|| panic!("unknown schema type {name}"))
        .type_key
        .int
}

fn prop(type_name: &str, prop_name: &str) -> u16 {
    let definition =
        definition_by_name(type_name).unwrap_or_else(|| panic!("unknown schema type {type_name}"));
    definition
        .properties
        .iter()
        .chain(definition.ancestors.iter().flat_map(|ancestor| {
            definition_by_name(ancestor)
                .expect("ancestor exists")
                .properties
                .iter()
        }))
        .find(|property| property.name == prop_name)
        .unwrap_or_else(|| panic!("unknown schema property {type_name}.{prop_name}"))
        .key
        .int
}

struct BatchDriver {
    pending: Rc<RefCell<Vec<Vec<Command>>>>,
    last_refusal: Rc<RefCell<Option<CommandRefusal>>>,
    capture_refusal: Rc<RefCell<bool>>,
}

impl HostDriver for BatchDriver {
    fn drive(
        &mut self,
        _round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        let batches = std::mem::take(&mut *self.pending.borrow_mut());
        let capture = *self.capture_refusal.borrow();
        for batch in batches {
            match scene.apply_commands(&SceneObject::root(0), &batch) {
                Ok(_) => {}
                Err(err) if capture => {
                    *self.last_refusal.borrow_mut() = Some(err);
                }
                Err(err) => return Err(DriverFault(format!("{err:?}"))),
            }
        }
        Ok(())
    }
}

struct SurfaceHarness {
    _factory: PersistentFactory<RecordingFactory>,
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
    pending: Rc<RefCell<Vec<Vec<Command>>>>,
    last_refusal: Rc<RefCell<Option<CommandRefusal>>>,
    capture_refusal: Rc<RefCell<bool>>,
}

impl SurfaceHarness {
    fn new(width: f32, height: f32) -> Self {
        Self::new_with_images(width, height, &[])
    }

    fn new_with_images(width: f32, height: f32, images: &[(&str, f32, f32)]) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::new_empty_surface(
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            width,
            height,
            None,
        );
        for &(name, img_w, img_h) in images {
            file.with_file_mut(|f| f.register_image(name, &[], img_w, img_h))
                .expect("register image");
        }
        let mut board = ArtboardInstance::from_native(file, 0).expect("empty surface artboard");
        let machine = board
            .default_state_machine_instance()
            .expect("empty surface includes default state machine");
        let playback = Playback::StateMachine(Box::new(machine));
        let pending: Rc<RefCell<Vec<Vec<Command>>>> = Rc::new(RefCell::new(Vec::new()));
        let last_refusal: Rc<RefCell<Option<CommandRefusal>>> = Rc::new(RefCell::new(None));
        let capture_refusal = Rc::new(RefCell::new(false));
        let player = PagePlayer::default();
        player
            .set_driver(Some(Box::new(BatchDriver {
                pending: pending.clone(),
                last_refusal: last_refusal.clone(),
                capture_refusal: capture_refusal.clone(),
            })))
            .expect("set driver");
        Self {
            _factory: factory,
            board,
            playback,
            player,
            pending,
            last_refusal,
            capture_refusal,
        }
    }

    fn apply_expect_refusal(&mut self, commands: Vec<Command>) -> CommandRefusal {
        *self.last_refusal.borrow_mut() = None;
        *self.capture_refusal.borrow_mut() = true;
        self.pending.borrow_mut().push(commands);
        self.step(0.0);
        *self.capture_refusal.borrow_mut() = false;
        self.last_refusal
            .borrow_mut()
            .take()
            .expect("expected command batch refusal")
    }

    fn apply_and_step(&mut self, commands: Vec<Command>, elapsed_seconds: f32) {
        self.pending.borrow_mut().push(commands);
        self.step(elapsed_seconds);
    }

    fn step(&mut self, elapsed_seconds: f32) {
        self.player
            .step(
                &mut self.board,
                &mut self.playback,
                Step {
                    elapsed_seconds,
                    ..Step::default()
                },
                &[],
                None,
            )
            .expect("step surface");
    }

    fn object(&self, id: u64) -> CoreHandle {
        self.board
            .native_handle()
            .with_artboard(|b| b.command_object(id))
            .unwrap_or_else(|| panic!("missing command object {id}"))
    }
}

/// Create an absolutely-positioned CSS box with optional fill paint so its
/// draws can be observed in renderer tests.
/// IDs allocated: `base` (LayoutComponent), `base+1` (LayoutComponentStyle),
/// `base+2` (LayoutCssStyle), and when `fill_color` is `Some`: `base+3` (Fill),
/// `base+4` (SolidColor).
#[allow(clippy::too_many_arguments)]
fn abs_box_commands(
    base: u64,
    parent: ObjectRef,
    after: Option<ObjectRef>,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    fill_color: Option<u32>,
) -> Vec<Command> {
    let box_id = base;
    let style_id = base + 1;
    let css_id = base + 2;
    let mut cmds = vec![
        Command::Create {
            id: box_id,
            kind: kind("LayoutComponent"),
            parent: Some(parent),
            after,
        },
        Command::Create {
            id: style_id,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(box_id)),
            after: None,
        },
        Command::Create {
            id: css_id,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(box_id)),
            after: Some(ObjectRef::Id(style_id)),
        },
        Command::Set {
            object: ObjectRef::Id(box_id),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(style_id)),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "position"),
            value: CommandValue::Unsigned(2), // absolute
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "insetLeftKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "insetLeft"),
            value: CommandValue::Number(left),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "insetTopKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "insetTop"),
            value: CommandValue::Number(top),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "width"),
            value: CommandValue::Number(width),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(css_id),
            property: prop("LayoutCssStyle", "height"),
            value: CommandValue::Number(height),
        },
    ];
    if let Some(color) = fill_color {
        let fill_id = base + 3;
        let solid_id = base + 4;
        cmds.extend([
            Command::Create {
                id: fill_id,
                kind: kind("Fill"),
                parent: Some(ObjectRef::Id(box_id)),
                after: Some(ObjectRef::Id(css_id)),
            },
            Command::Create {
                id: solid_id,
                kind: kind("SolidColor"),
                parent: Some(ObjectRef::Id(fill_id)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(solid_id),
                property: prop("SolidColor", "colorValue"),
                value: CommandValue::Color(color),
            },
        ]);
    }
    cmds
}

fn live_flight_commands(id: u64, key: u32, size_mode: u32) -> Vec<Command> {
    vec![
        Command::Create {
            id,
            kind: LiveFlight::TYPE_KEY,
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(id),
            property: RECORD_KEY,
            value: CommandValue::Unsigned(key),
        },
        Command::Set {
            object: ObjectRef::Id(id),
            property: RECORD_SIZE_MODE,
            value: CommandValue::Unsigned(size_mode),
        },
        Command::Set {
            object: ObjectRef::Id(id),
            property: RECORD_PROGRESS,
            value: CommandValue::Number(0.0),
        },
    ]
}

/// Linear 0.5s (30 frames @ 60fps) animation driving `LiveFlight.progress`
/// from `start` to `end` on target slot 0.
fn progress_animation_commands(base: u64, start: f32, end: f32) -> Vec<Command> {
    let anim = base;
    let ko = base + 1;
    let kp = base + 2;
    let kf0 = base + 3;
    let kf1 = base + 4;
    vec![
        Command::Create {
            id: anim,
            kind: kind("LinearAnimation"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(anim),
            property: prop("LinearAnimation", "fps"),
            value: CommandValue::Unsigned(60),
        },
        Command::Set {
            object: ObjectRef::Id(anim),
            property: prop("LinearAnimation", "duration"),
            value: CommandValue::Unsigned(30),
        },
        Command::Set {
            object: ObjectRef::Id(anim),
            property: prop("LinearAnimation", "loopValue"),
            value: CommandValue::Unsigned(0), // oneShot
        },
        Command::Create {
            id: ko,
            kind: kind("KeyedObject"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(ko),
            property: prop("KeyedObject", "objectId"),
            value: CommandValue::Unsigned(0),
        },
        Command::Create {
            id: kp,
            kind: kind("KeyedProperty"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(kp),
            property: prop("KeyedProperty", "propertyKey"),
            value: CommandValue::Unsigned(u32::from(RECORD_PROGRESS)),
        },
        Command::Create {
            id: kf0,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(kf0),
            property: prop("KeyFrame", "frame"),
            value: CommandValue::Unsigned(0),
        },
        Command::Set {
            object: ObjectRef::Id(kf0),
            property: prop("KeyFrameDouble", "interpolationType"),
            value: CommandValue::Unsigned(1), // linear
        },
        Command::Set {
            object: ObjectRef::Id(kf0),
            property: prop("KeyFrameDouble", "value"),
            value: CommandValue::Number(start),
        },
        Command::Create {
            id: kf1,
            kind: kind("KeyFrameDouble"),
            parent: None,
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(kf1),
            property: prop("KeyFrame", "frame"),
            value: CommandValue::Unsigned(30),
        },
        Command::Set {
            object: ObjectRef::Id(kf1),
            property: prop("KeyFrameDouble", "interpolationType"),
            value: CommandValue::Unsigned(1), // linear
        },
        Command::Set {
            object: ObjectRef::Id(kf1),
            property: prop("KeyFrameDouble", "value"),
            value: CommandValue::Number(end),
        },
    ]
}

#[derive(Clone, Debug)]
struct DrawnPathRecord {
    clip_depth: usize,
    opacity: f32,
}

#[derive(Default)]
struct ProbeRenderer {
    stack: Vec<(usize, f32)>,
    clip_depth: usize,
    opacity: f32,
    draws: Vec<DrawnPathRecord>,
}

impl ProbeRenderer {
    fn new() -> Self {
        Self {
            stack: Vec::new(),
            clip_depth: 0,
            opacity: 1.0,
            draws: Vec::new(),
        }
    }
}

impl RenderApiRenderer for ProbeRenderer {
    fn save(&mut self) {
        self.stack.push((self.clip_depth, self.opacity));
    }
    fn restore(&mut self) {
        if let Some((clip_depth, opacity)) = self.stack.pop() {
            self.clip_depth = clip_depth;
            self.opacity = opacity;
        }
    }
    fn transform(&mut self, _transform: RenderMat2D) {}
    fn draw_path(&mut self, _path: &dyn RenderPath, _paint: &dyn RenderPaint) {
        self.draws.push(DrawnPathRecord {
            clip_depth: self.clip_depth,
            opacity: self.opacity,
        });
    }
    fn clip_path(&mut self, _path: &dyn RenderPath) {
        self.clip_depth += 1;
    }
    fn draw_image(
        &mut self,
        _image: Option<&dyn RenderImage>,
        _sampler: ImageSampler,
        _blend_mode: BlendMode,
        _opacity: f32,
    ) {
    }
    fn draw_image_mesh(
        &mut self,
        _image: Option<&dyn RenderImage>,
        _sampler: ImageSampler,
        _vertices: Option<&dyn nuxie_render_api::RenderBuffer>,
        _uv_coords: Option<&dyn nuxie_render_api::RenderBuffer>,
        _indices: Option<&dyn nuxie_render_api::RenderBuffer>,
        _vertex_count: u32,
        _index_count: u32,
        _blend_mode: BlendMode,
        _opacity: f32,
    ) {
    }
    fn modulate_opacity(&mut self, opacity: f32) {
        self.opacity *= opacity;
    }
    fn current_modulated_opacity(&self) -> Option<f32> {
        Some(self.opacity)
    }
}

fn draw_with_probe(board: &ArtboardInstance) -> Vec<DrawnPathRecord> {
    let mut probe = ProbeRenderer::new();
    Artboard::draw_handle(&board.native_handle().core_handle(), &mut probe);
    probe.draws
}

fn assert_approx(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() < 0.25,
        "{label}: expected {expected}, got {actual}"
    );
}

#[test]
fn surface_live_move_play_live_flight_and_end_flights() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    // Row 1 box (from) at (20, 40) size 100x40; Row 2 box (to) at (220, 140) size 140x80.
    let mut setup = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        20.0,
        40.0,
        100.0,
        40.0,
        Some(0xFFFF0000),
    );
    setup.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        220.0,
        140.0,
        140.0,
        80.0,
        Some(0xFF00FF00),
    ));
    setup.extend(live_flight_commands(300, 1, 0)); // Scale mode
    setup.extend(progress_animation_commands(400, 0.0, 1.0));
    setup.push(Command::Play {
        motion: 500,
        definition: ObjectRef::Id(400),
        targets: vec![Some(ObjectRef::Id(300))],
    });
    setup.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });

    fx.apply_and_step(setup, 0.0);

    let root = fx.board.native_handle();
    let to_handle = fx.object(200);
    let moves = LiveMoves::default();

    // Frame 0 (progress = 0.0): lifted element starts at `from` (20, 40) size 100x40.
    let b0 = moves
        .lifted_bounds(&root, &to_handle)
        .expect("lifted at frame 0");
    assert_approx(b0.left(), 20.0, "t=0 left");
    assert_approx(b0.top(), 40.0, "t=0 top");
    assert_approx(b0.width(), 100.0, "t=0 width");
    assert_approx(b0.height(), 40.0, "t=0 height");

    // Advance 0.25s -> progress = 0.5: midpoint (120, 90) size 120x60.
    fx.step(0.25);
    let b_mid = moves
        .lifted_bounds(&root, &to_handle)
        .expect("lifted at midpoint");
    assert_approx(b_mid.left(), 120.0, "t=0.5 left");
    assert_approx(b_mid.top(), 90.0, "t=0.5 top");
    assert_approx(b_mid.width(), 120.0, "t=0.5 width");
    assert_approx(b_mid.height(), 60.0, "t=0.5 height");

    // Advance 0.25s -> progress = 1.0: destination (220, 140) size 140x80.
    fx.step(0.25);
    let b_end = moves
        .lifted_bounds(&root, &to_handle)
        .expect("lifted at end");
    assert_approx(b_end.left(), 220.0, "t=1 left");
    assert_approx(b_end.top(), 140.0, "t=1 top");
    assert_approx(b_end.width(), 140.0, "t=1 width");
    assert_approx(b_end.height(), 80.0, "t=1 height");

    // EndFlights lands cleanly and releases lifts.
    fx.apply_and_step(vec![Command::EndFlights], 0.0);
    assert!(moves.lifted_elements(&root).is_empty());
    assert!(moves.lifted_bounds(&root, &to_handle).is_none());
}

#[test]
fn surface_live_move_size_mode_layout_interpolates_layout_size_without_scaling() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    let mut setup = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        10.0,
        20.0,
        100.0,
        40.0,
        None,
    );
    setup.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        170.0,
        120.0,
        220.0,
        100.0,
        None,
    ));
    setup.extend(live_flight_commands(300, 1, 1)); // SizeMode::Layout
    setup.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(setup, 0.0);

    // Move progress to 0.5 directly via Set.
    fx.apply_and_step(
        vec![Command::Set {
            object: ObjectRef::Id(300),
            property: RECORD_PROGRESS,
            value: CommandValue::Number(0.5),
        }],
        0.0,
    );

    let root = fx.board.native_handle();
    let to_handle = fx.object(200);
    let moves = LiveMoves::default();

    // In Layout mode, the layout box itself is re-laid-out to 160x70 (no scale stretch).
    let (layout_w, layout_h) = to_handle
        .with(|o| {
            let l = o.as_layout_component()?;
            Some((l.layout_width(), l.layout_height()))
        })
        .flatten()
        .expect("layout component");
    assert_approx(layout_w, 160.0, "layout width at t=0.5");
    assert_approx(layout_h, 70.0, "layout height at t=0.5");

    let matrix = moves.drawn_now(&root, &to_handle).expect("drawn_now");
    let decomposed = matrix.decompose();
    assert_approx(decomposed.scale_x(), 1.0, "layout mode scale_x is 1");
    assert_approx(decomposed.scale_y(), 1.0, "layout mode scale_y is 1");

    let bounds = moves.lifted_bounds(&root, &to_handle).expect("bounds");
    assert_approx(bounds.left(), 90.0, "mid left");
    assert_approx(bounds.top(), 70.0, "mid top");
    assert_approx(bounds.width(), 160.0, "mid width");
    assert_approx(bounds.height(), 70.0, "mid height");

    // EndFlights restores resting layout size (220x100).
    fx.apply_and_step(vec![Command::EndFlights], 0.0);
    let (rest_w, rest_h) = to_handle
        .with(|o| {
            let l = o.as_layout_component()?;
            Some((l.layout_width(), l.layout_height()))
        })
        .flatten()
        .expect("layout component");
    assert_approx(rest_w, 220.0, "restored layout width");
    assert_approx(rest_h, 100.0, "restored layout height");
}

#[test]
fn surface_live_move_rotated_and_flipped_parent_flies_to_exact_world_destination() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    // Parent box 100 at (120, 80) size 100x100 with rotate = 90deg, scale = (-1, 1).
    let mut setup = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        120.0,
        80.0,
        100.0,
        100.0,
        None,
    );
    setup.extend([
        Command::Set {
            object: ObjectRef::Id(100),
            property: prop("TransformComponent", "rotation"),
            value: CommandValue::Number(std::f32::consts::FRAC_PI_2),
        },
        Command::Set {
            object: ObjectRef::Id(100),
            property: prop("TransformComponent", "scaleX"),
            value: CommandValue::Number(-1.0),
        },
    ]);
    // Child `from` box 120 inside rotated/flipped parent 100.
    setup.extend(abs_box_commands(
        120,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(102)),
        10.0,
        15.0,
        60.0,
        40.0,
        None,
    ));
    // Destination `to` box 200 directly on root at (240, 210) size 60x40.
    setup.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        240.0,
        210.0,
        60.0,
        40.0,
        None,
    ));
    fx.apply_and_step(setup, 0.0);

    // Record `from`'s exact world corner before lifting.
    let root = fx.board.native_handle();
    let from_handle = fx.object(120);
    let to_handle = fx.object(200);
    let moves = LiveMoves::default();
    let from_world_before = moves.drawn_now(&root, &from_handle).expect("from world");
    let from_origin_before = from_world_before * Vec2D::new(0.0, 0.0);
    let from_far_before = from_world_before * Vec2D::new(60.0, 40.0);

    // Begin flight lifting `from` (120) toward `to` (200).
    let mut begin = live_flight_commands(300, 1, 0);
    begin.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(120),
            from: ObjectRef::Id(120),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(begin, 0.0);

    // At progress = 0.0: matches `from`'s exact rotated/flipped world pose.
    let m0 = moves.drawn_now(&root, &from_handle).expect("m0");
    let p0_origin = m0 * Vec2D::new(0.0, 0.0);
    let p0_far = m0 * Vec2D::new(60.0, 40.0);
    assert_approx(p0_origin.x, from_origin_before.x, "t=0 origin.x");
    assert_approx(p0_origin.y, from_origin_before.y, "t=0 origin.y");
    assert_approx(p0_far.x, from_far_before.x, "t=0 far.x");
    assert_approx(p0_far.y, from_far_before.y, "t=0 far.y");

    // At progress = 1.0: lands on `to`'s exact unrotated/unflipped world destination (240, 210)..(300, 250).
    fx.apply_and_step(
        vec![Command::Set {
            object: ObjectRef::Id(300),
            property: RECORD_PROGRESS,
            value: CommandValue::Number(1.0),
        }],
        0.0,
    );
    let m1 = moves.drawn_now(&root, &from_handle).expect("m1");
    let p1_origin = m1 * Vec2D::new(0.0, 0.0);
    let p1_far = m1 * Vec2D::new(60.0, 40.0);
    assert_approx(p1_origin.x, 240.0, "t=1 origin.x");
    assert_approx(p1_origin.y, 210.0, "t=1 origin.y");
    assert_approx(p1_far.x, 300.0, "t=1 far.x");
    assert_approx(p1_far.y, 250.0, "t=1 far.y");

    let to_bounds = moves.lifted_bounds(&root, &from_handle).expect("bounds");
    assert_approx(to_bounds.left(), 240.0, "t=1 bounds left");
    assert_approx(to_bounds.top(), 210.0, "t=1 bounds top");
    assert_approx(to_bounds.right(), 300.0, "t=1 bounds right");
    assert_approx(to_bounds.bottom(), 250.0, "t=1 bounds bottom");
    assert!(to_handle.is_alive());
}

#[test]
fn surface_live_move_overflow_hidden_ancestor_lifts_out_of_clip() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    // Clipped container 100 at (0, 0) size 100x100 (`clip = true`).
    let mut setup = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        0.0,
        0.0,
        100.0,
        100.0,
        None,
    );
    setup.extend([
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "overflowX"),
            value: CommandValue::Unsigned(2), // hidden
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "overflowY"),
            value: CommandValue::Unsigned(2), // hidden
        },
    ]);
    // Painted child `from` (120) inside the clipped container.
    setup.extend(abs_box_commands(
        120,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(102)),
        10.0,
        10.0,
        50.0,
        50.0,
        Some(0xFFFF0000),
    ));
    // Unclipped destination `to` (200) outside the clip at (250, 210).
    setup.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        250.0,
        210.0,
        50.0,
        50.0,
        None,
    ));
    fx.apply_and_step(setup, 0.0);

    // At rest (no flight), the painted box draws inside the artboard clip +
    // container 100's clip (clip_depth == 2).
    let draws_at_rest = draw_with_probe(&fx.board);
    assert!(
        !draws_at_rest.is_empty() && draws_at_rest.iter().all(|d| d.clip_depth == 2),
        "at rest, child must draw inside artboard + ancestor clip (depth 2): {draws_at_rest:?}"
    );

    // Begin flight lifting `from` (120) toward unclipped `to` (200) and move to progress = 0.5.
    let mut begin = live_flight_commands(300, 1, 0);
    begin.push(Command::Set {
        object: ObjectRef::Id(300),
        property: RECORD_PROGRESS,
        value: CommandValue::Number(0.5),
    });
    begin.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(120),
            from: ObjectRef::Id(120),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(begin, 0.0);

    // During flight, the lifted element escapes container 100's clip (clip_depth drops from 2 to 1, artboard clip only)!
    let draws_in_flight = draw_with_probe(&fx.board);
    assert!(
        draws_in_flight.iter().any(|d| d.clip_depth == 1),
        "during flight, lifted element must escape ancestor overflow clip (depth 2 -> 1): {draws_in_flight:?}"
    );
}

#[test]
fn surface_live_move_row_root_opacity_crossfade_excludes_row_root_and_preserves_inner_opacity() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    // Outgoing row root 100 at opacity = 0.0 -> inner group 110 at opacity = 0.5 -> from box 120 (painted).
    let mut setup = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        0.0,
        0.0,
        400.0,
        400.0,
        None,
    );
    setup.push(Command::Set {
        object: ObjectRef::Id(100),
        property: prop("WorldTransformComponent", "opacity"),
        value: CommandValue::Number(0.0),
    });
    setup.extend(abs_box_commands(
        110,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(102)),
        0.0,
        0.0,
        400.0,
        400.0,
        None,
    ));
    setup.push(Command::Set {
        object: ObjectRef::Id(110),
        property: prop("WorldTransformComponent", "opacity"),
        value: CommandValue::Number(0.5),
    });
    setup.extend(abs_box_commands(
        120,
        ObjectRef::Id(110),
        Some(ObjectRef::Id(112)),
        20.0,
        20.0,
        80.0,
        40.0,
        None,
    ));

    // Incoming row root 200 at opacity = 0.0 -> to box 220 (painted, own opacity = 1.0).
    setup.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        0.0,
        0.0,
        400.0,
        400.0,
        None,
    ));
    setup.push(Command::Set {
        object: ObjectRef::Id(200),
        property: prop("WorldTransformComponent", "opacity"),
        value: CommandValue::Number(0.0),
    });
    setup.extend(abs_box_commands(
        220,
        ObjectRef::Id(200),
        Some(ObjectRef::Id(202)),
        200.0,
        140.0,
        80.0,
        40.0,
        Some(0xFF0000FF),
    ));

    setup.extend(live_flight_commands(300, 1, 0));
    setup.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(220),
            from: ObjectRef::Id(120),
            to: ObjectRef::Id(220),
            anchor: ObjectRef::Id(220),
            from_row_root: Some(ObjectRef::Id(100)),
            to_row_root: Some(ObjectRef::Id(200)),
        }],
    });
    fx.apply_and_step(setup, 0.0);

    // At progress = 0.0: ancestor opacity excludes row root 100 (0.0) and preserves inner group 110 (0.5).
    let draws0 = draw_with_probe(&fx.board);
    assert!(
        draws0
            .iter()
            .any(|d| d.opacity.is_finite() && (d.opacity - 0.5).abs() < 0.02),
        "t=0 must draw with inner ancestor opacity 0.5 (not 0 or NaN): {draws0:?}"
    );

    // At progress = 0.5: ancestor opacity interpolates 0.5 -> 1.0 = 0.75.
    fx.apply_and_step(
        vec![Command::Set {
            object: ObjectRef::Id(300),
            property: RECORD_PROGRESS,
            value: CommandValue::Number(0.5),
        }],
        0.0,
    );
    let draws_mid = draw_with_probe(&fx.board);
    assert!(
        draws_mid
            .iter()
            .any(|d| d.opacity.is_finite() && (d.opacity - 0.75).abs() < 0.02),
        "t=0.5 must draw with blended opacity 0.75: {draws_mid:?}"
    );

    // At progress = 1.0: ancestor opacity excludes row root 200 (0.0) -> draws at 1.0.
    fx.apply_and_step(
        vec![Command::Set {
            object: ObjectRef::Id(300),
            property: RECORD_PROGRESS,
            value: CommandValue::Number(1.0),
        }],
        0.0,
    );
    let draws1 = draw_with_probe(&fx.board);
    assert!(
        draws1
            .iter()
            .any(|d| d.opacity.is_finite() && (d.opacity - 1.0).abs() < 0.02),
        "t=1.0 must draw with opacity 1.0 (not 0): {draws1:?}"
    );
}

#[test]
fn surface_live_move_mid_flight_interruption_starts_from_exact_drawn_now_pose() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    // Box A at (20, 30) size 100x40; Box B at (220, 130) size 200x80.
    let mut setup = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        20.0,
        30.0,
        100.0,
        40.0,
        None,
    );
    setup.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        220.0,
        130.0,
        200.0,
        80.0,
        None,
    ));
    setup.extend(live_flight_commands(300, 1, 1)); // Layout mode
    setup.push(Command::Set {
        object: ObjectRef::Id(300),
        property: RECORD_PROGRESS,
        value: CommandValue::Number(0.5),
    });
    setup.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(setup, 0.0);

    let root = fx.board.native_handle();
    let a_handle = fx.object(100);
    let b_handle = fx.object(200);
    let moves = LiveMoves::default();

    // Active flight F1 at progress = 0.5 sits at (120, 80) size 150x60.
    let mid = moves
        .lifted_bounds(&root, &b_handle)
        .expect("F1 mid bounds");
    assert_approx(mid.left(), 120.0, "F1 mid left");
    assert_approx(mid.top(), 80.0, "F1 mid top");
    assert_approx(mid.width(), 150.0, "F1 mid width");
    assert_approx(mid.height(), 60.0, "F1 mid height");

    // Interrupt F1 mid-flight (WITHOUT EndFlights) by reversing B -> A on fresh record 301 at progress = 0.0!
    let mut interrupt = live_flight_commands(301, 2, 1); // Layout mode, progress = 0.0
    interrupt.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(301),
            element: ObjectRef::Id(100),
            from: ObjectRef::Id(200),
            to: ObjectRef::Id(100),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(interrupt, 0.0);

    // At F2 progress = 0.0, element A must start from exact mid-flight pose (120, 80) size 150x60 (NO snap to B's 220, 130 / 200x80!).
    let f2_start = moves
        .lifted_bounds(&root, &a_handle)
        .expect("F2 start bounds");
    assert_approx(f2_start.left(), 120.0, "F2 t=0 left (no snap)");
    assert_approx(f2_start.top(), 80.0, "F2 t=0 top (no snap)");
    assert_approx(f2_start.width(), 150.0, "F2 t=0 width (no snap)");
    assert_approx(f2_start.height(), 60.0, "F2 t=0 height (no snap)");

    // Advance F2 to progress = 0.5 -> midpoint between (120, 80, 150x60) and (20, 30, 100x40) = (70, 55, 125x50).
    fx.apply_and_step(
        vec![Command::Set {
            object: ObjectRef::Id(301),
            property: RECORD_PROGRESS,
            value: CommandValue::Number(0.5),
        }],
        0.0,
    );
    let f2_mid = moves
        .lifted_bounds(&root, &a_handle)
        .expect("F2 mid bounds");
    assert_approx(f2_mid.left(), 70.0, "F2 t=0.5 left");
    assert_approx(f2_mid.top(), 55.0, "F2 t=0.5 top");
    assert_approx(f2_mid.width(), 125.0, "F2 t=0.5 width");
    assert_approx(f2_mid.height(), 50.0, "F2 t=0.5 height");

    // Advance F2 to progress = 1.0 -> arrives at A's rest (20, 30, 100x40).
    fx.apply_and_step(
        vec![Command::Set {
            object: ObjectRef::Id(301),
            property: RECORD_PROGRESS,
            value: CommandValue::Number(1.0),
        }],
        0.0,
    );
    let f2_end = moves
        .lifted_bounds(&root, &a_handle)
        .expect("F2 end bounds");
    assert_approx(f2_end.left(), 20.0, "F2 t=1 left");
    assert_approx(f2_end.top(), 30.0, "F2 t=1 top");
    assert_approx(f2_end.width(), 100.0, "F2 t=1 width");
    assert_approx(f2_end.height(), 40.0, "F2 t=1 height");
}

#[test]
fn surface_live_move_drop_of_live_flight_or_flying_element_cancels_cleanly() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    // Part A: Drop the LiveFlight record mid-flight.
    let mut setup = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        10.0,
        10.0,
        80.0,
        40.0,
        Some(0xFFFF0000),
    );
    setup.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        150.0,
        120.0,
        80.0,
        40.0,
        Some(0xFF00FF00),
    ));
    setup.extend(live_flight_commands(300, 1, 1));
    setup.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(setup, 0.0);

    let root = fx.board.native_handle();
    let to_handle = fx.object(200);
    let moves = LiveMoves::default();
    assert_eq!(moves.lifted_elements(&root).len(), 1);

    fx.apply_and_step(
        vec![Command::Drop {
            element: ObjectRef::Id(300),
            exit: None,
        }],
        0.0,
    );
    assert!(
        moves.lifted_elements(&root).is_empty(),
        "dropping LiveFlight must cancel active flight"
    );
    assert!(moves.lifted_bounds(&root, &to_handle).is_none());
    let _ = draw_with_probe(&fx.board);

    // Part B: Start a new flight, then drop the flying element itself mid-flight.
    let mut restart = live_flight_commands(301, 2, 1);
    restart.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(301),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(restart, 0.0);
    assert_eq!(moves.lifted_elements(&root).len(), 1);

    fx.apply_and_step(
        vec![Command::Drop {
            element: ObjectRef::Id(200),
            exit: None,
        }],
        0.0,
    );
    assert!(
        moves.lifted_elements(&root).is_empty(),
        "dropping flying element must cancel active flight"
    );
    let _ = draw_with_probe(&fx.board);
    fx.step(0.016);
}

/// 8. Refusing an invalid `BeginFlights` (such as a `LayoutComponent` without a
/// `LayoutCssStyle` child) happens during pre-validation before any mutation,
/// leaving the scene completely untouched (batch atomicity).
#[test]
fn invalid_begin_flights_on_non_css_box_is_refused_atomically() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);
    let before = fx
        .board
        .native_handle()
        .with_artboard(|b| b.objects().len());

    let mut bad = vec![
        Command::Create {
            id: 100,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 101,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(100)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(100),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(101)),
        },
    ];
    bad.extend(live_flight_commands(300, 1, 1));
    bad.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(100),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(100),
            anchor: ObjectRef::Id(100),
            from_row_root: None,
            to_row_root: None,
        }],
    });

    let err = fx.apply_expect_refusal(bad);
    assert!(
        matches!(
            err,
            CommandRefusal::Batch(ref batch)
                if matches!(batch.problem, BatchProblem::InvalidFlight(_))
        ),
        "expected InvalidFlight refusal, got {err:?}"
    );
    let after = fx
        .board
        .native_handle()
        .with_artboard(|b| b.objects().len());
    assert_eq!(
        after, before,
        "refused BeginFlights batch must not mutate the scene"
    );
}

fn assert_near(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected} +/- {tol}, got {actual}"
    );
}

/// 9. A zero-width CSS box in `SizeMode::Scale` (`sizeMode = 0`) cannot scale
/// cleanly at take-off; `BeginFlights` must NEVER return `Err` after mutations
/// are committed. Instead it gracefully skips the degenerate flight while
/// committing the batch atomically and flying any valid sibling flights.
#[test]
fn zero_width_scale_mode_flight_keeps_batch_atomic_and_skips_cleanly() {
    let mut fx = SurfaceHarness::new(400.0, 400.0);

    // Build a zero-width box (100) -> 80x40 box (200) in Scale mode (sizeMode = 0),
    // alongside a valid sibling pair (400 at 10,200 -> 500 at 210,200, 60x30) in Scale mode.
    let mut cmds = abs_box_commands(100, ObjectRef::Loaded(0), None, 20.0, 20.0, 0.0, 40.0, None);
    cmds.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        180.0,
        20.0,
        80.0,
        40.0,
        None,
    ));
    cmds.extend(abs_box_commands(
        400,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(200)),
        10.0,
        200.0,
        60.0,
        30.0,
        None,
    ));
    cmds.extend(abs_box_commands(
        500,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(400)),
        210.0,
        200.0,
        60.0,
        30.0,
        None,
    ));
    cmds.extend(live_flight_commands(600, 1, 0)); // Scale mode for degenerate 0-width box
    cmds.push(Command::Set {
        object: ObjectRef::Id(600),
        property: RECORD_PROGRESS,
        value: CommandValue::Number(0.5),
    });
    cmds.extend(live_flight_commands(700, 2, 0)); // Scale mode for valid sibling
    cmds.push(Command::Set {
        object: ObjectRef::Id(700),
        property: RECORD_PROGRESS,
        value: CommandValue::Number(0.5),
    });
    cmds.push(Command::BeginFlights {
        flights: vec![
            SurfaceFlight {
                record: ObjectRef::Id(600),
                element: ObjectRef::Id(100),
                from: ObjectRef::Id(100),
                to: ObjectRef::Id(200),
                anchor: ObjectRef::Id(200),
                from_row_root: None,
                to_row_root: None,
            },
            SurfaceFlight {
                record: ObjectRef::Id(700),
                element: ObjectRef::Id(500),
                from: ObjectRef::Id(400),
                to: ObjectRef::Id(500),
                anchor: ObjectRef::Id(500),
                from_row_root: None,
                to_row_root: None,
            },
        ],
    });

    // Must commit cleanly (no Err after mutation).
    fx.apply_and_step(cmds, 0.0);

    let root = fx.board.native_handle();
    let zero_box = fx.object(100);
    let sibling_to = fx.object(500);
    let moves = LiveMoves::default();

    assert!(
        moves.lifted_bounds(&root, &zero_box).is_none(),
        "zero-width Scale flight must be skipped gracefully"
    );
    let sibling_bounds = moves
        .lifted_bounds(&root, &sibling_to)
        .expect("valid sibling flight must still fly");
    assert_near(sibling_bounds.min_x, 110.0, 1.0, "sibling min_x at t=0.5");
    assert_near(sibling_bounds.max_x, 170.0, 1.0, "sibling max_x at t=0.5");
    assert_near(sibling_bounds.min_y, 200.0, 1.0, "sibling min_y at t=0.5");
    assert_near(sibling_bounds.max_y, 230.0, 1.0, "sibling max_y at t=0.5");
    let _ = draw_with_probe(&fx.board);

    // Interrupting with ONLY the zero-width Scale flight also commits cleanly and leaves no stale lifts.
    fx.apply_and_step(
        vec![Command::BeginFlights {
            flights: vec![SurfaceFlight {
                record: ObjectRef::Id(600),
                element: ObjectRef::Id(100),
                from: ObjectRef::Id(100),
                to: ObjectRef::Id(200),
                anchor: ObjectRef::Id(200),
                from_row_root: None,
                to_row_root: None,
            }],
        }],
        0.0,
    );
    assert!(
        moves.lifted_elements(&root).is_empty(),
        "interrupted zero-width-only flight batch must leave zero broken lifts"
    );
    let _ = draw_with_probe(&fx.board);
    fx.step(0.016);
}

/// 10. `LiveMoves::lifted_bounds` composes `Flying::content_from_box()` onto
/// `drawn_now`, so hosted elements whose drawing space differs from their
/// layout box (such as an `Image` with centered origin and aspect-fit scaling)
/// report exact layout-box corners at `progress = 0`, `0.5`, and `1.0`.
#[test]
fn lifted_bounds_matches_exact_layout_box_for_aspect_fit_image() {
    let mut fx = SurfaceHarness::new_with_images(400.0, 400.0, &[("photo", 200.0, 100.0)]);

    let make_hosted_image = |base: u64,
                             parent: ObjectRef,
                             after: Option<ObjectRef>,
                             left: f32,
                             top: f32,
                             width: f32,
                             height: f32| {
        vec![
            Command::Create {
                id: base,
                kind: kind("Image"),
                parent: Some(parent),
                after,
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("Image", "assetId"),
                value: CommandValue::Asset("photo".into()),
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("Image", "originX"),
                value: CommandValue::Number(0.5),
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("Image", "originY"),
                value: CommandValue::Number(0.5),
            },
            Command::Create {
                id: base + 1,
                kind: kind("LayoutParticipant"),
                parent: Some(ObjectRef::Id(base)),
                after: None,
            },
            Command::Create {
                id: base + 2,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(base)),
                after: Some(ObjectRef::Id(base + 1)),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "position"),
                value: CommandValue::Unsigned(2), // absolute
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetLeftKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetLeft"),
                value: CommandValue::Number(left),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetTopKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetTop"),
                value: CommandValue::Number(top),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "width"),
                value: CommandValue::Number(width),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "height"),
                value: CommandValue::Number(height),
            },
        ]
    };

    // Container box (10) at (0,0) 400x400 holding both hosted Images:
    // from_img (100): [20, 30]..[100, 110] (80x80)
    // to_img   (200): [180, 150]..[340, 270] (160x120)
    let mut setup = abs_box_commands(10, ObjectRef::Loaded(0), None, 0.0, 0.0, 400.0, 400.0, None);
    setup.extend(make_hosted_image(
        100,
        ObjectRef::Id(10),
        Some(ObjectRef::Id(12)),
        20.0,
        30.0,
        80.0,
        80.0,
    ));
    setup.extend(make_hosted_image(
        200,
        ObjectRef::Id(10),
        Some(ObjectRef::Id(100)),
        180.0,
        150.0,
        160.0,
        120.0,
    ));
    setup.extend(live_flight_commands(300, 1, 1)); // SizeMode::Layout
    setup.push(Command::Set {
        object: ObjectRef::Id(300),
        property: RECORD_PROGRESS,
        value: CommandValue::Number(0.0),
    });
    setup.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(setup, 0.0);

    let root = fx.board.native_handle();
    let to_img = fx.object(200);
    let moves = LiveMoves::default();

    // Sanity check: drawn_now maps content space (centered origin at +40,+40 relative to box),
    // so (0, 0) in content space does NOT land at layout box min (20, 30).
    let raw = moves.drawn_now(&root, &to_img).expect("drawn_now");
    let raw_origin = raw * Vec2D::new(0.0, 0.0);
    assert!(
        (raw_origin.x - 20.0).abs() > 5.0 || (raw_origin.y - 30.0).abs() > 5.0,
        "expected non-identity content_from_box on centered aspect-fit Image, got raw origin {raw_origin:?}"
    );

    for (t, exp_min_x, exp_min_y, exp_max_x, exp_max_y) in [
        (0.0f32, 20.0f32, 30.0f32, 100.0f32, 110.0f32),
        (0.5, 100.0, 90.0, 220.0, 190.0),
        (1.0, 180.0, 150.0, 340.0, 270.0),
    ] {
        fx.apply_and_step(
            vec![Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_PROGRESS,
                value: CommandValue::Number(t),
            }],
            0.0,
        );
        let bounds = moves
            .lifted_bounds(&root, &to_img)
            .expect("lifted_bounds on lifted Image");
        assert_near(bounds.min_x, exp_min_x, 1.0, &format!("layout min_x t={t}"));
        assert_near(bounds.min_y, exp_min_y, 1.0, &format!("layout min_y t={t}"));
        assert_near(bounds.max_x, exp_max_x, 1.0, &format!("layout max_x t={t}"));
        assert_near(bounds.max_y, exp_max_y, 1.0, &format!("layout max_y t={t}"));
    }

    // Also verify SizeMode::Scale (sizeMode = 0) reports the exact layout-box corners.
    fx.apply_and_step(
        vec![
            Command::EndFlights,
            Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_SIZE_MODE,
                value: CommandValue::Unsigned(0),
            },
            Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_PROGRESS,
                value: CommandValue::Number(0.0),
            },
            Command::BeginFlights {
                flights: vec![SurfaceFlight {
                    record: ObjectRef::Id(300),
                    element: ObjectRef::Id(200),
                    from: ObjectRef::Id(100),
                    to: ObjectRef::Id(200),
                    anchor: ObjectRef::Id(200),
                    from_row_root: None,
                    to_row_root: None,
                }],
            },
        ],
        0.0,
    );
    for (t, exp_min_x, exp_min_y, exp_max_x, exp_max_y) in [
        (0.0f32, 20.0f32, 30.0f32, 100.0f32, 110.0f32),
        (0.5, 100.0, 90.0, 220.0, 190.0),
        (1.0, 180.0, 150.0, 340.0, 270.0),
    ] {
        fx.apply_and_step(
            vec![Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_PROGRESS,
                value: CommandValue::Number(t),
            }],
            0.0,
        );
        let bounds = moves
            .lifted_bounds(&root, &to_img)
            .expect("lifted_bounds on Scale-mode Image");
        assert_near(bounds.min_x, exp_min_x, 1.0, &format!("scale min_x t={t}"));
        assert_near(bounds.min_y, exp_min_y, 1.0, &format!("scale min_y t={t}"));
        assert_near(bounds.max_x, exp_max_x, 1.0, &format!("scale max_x t={t}"));
        assert_near(bounds.max_y, exp_max_y, 1.0, &format!("scale max_y t={t}"));
    }
}

/// 11. `check_flights` validates layout reachability on the planned tree before
/// committing: a Layout-mode flight targeting an `Image` with a
/// `LayoutParticipant` placed under a `Shape` (which layout does not traverse)
/// is refused atomically with `InvalidFlight`, leaving the scene and any
/// currently-active flight completely untouched.
#[test]
fn begin_flights_under_shape_outside_layout_is_refused_atomically() {
    let mut fx = SurfaceHarness::new_with_images(400.0, 400.0, &[("photo", 200.0, 100.0)]);

    // Start a valid active flight first so we can verify a refused redirect does not clear it.
    let mut active = abs_box_commands(
        100,
        ObjectRef::Loaded(0),
        None,
        10.0,
        20.0,
        80.0,
        40.0,
        None,
    );
    active.extend(abs_box_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        180.0,
        140.0,
        80.0,
        40.0,
        None,
    ));
    active.extend(live_flight_commands(300, 1, 1));
    active.push(Command::Set {
        object: ObjectRef::Id(300),
        property: RECORD_PROGRESS,
        value: CommandValue::Number(0.5),
    });
    active.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(active, 0.0);

    let root = fx.board.native_handle();
    let box_200 = fx.object(200);
    let moves = LiveMoves::default();
    assert!(
        moves.lifted_bounds(&root, &box_200).is_some(),
        "initial active flight must be lifted"
    );
    let before_objects = fx
        .board
        .native_handle()
        .with_artboard(|b| b.objects().len());

    // Submit a batch creating a Shape under a container box and an Image + LayoutParticipant
    // under that Shape (outside layout traversal), then redirecting BeginFlights to it.
    let mut bad = abs_box_commands(
        350,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(200)),
        0.0,
        0.0,
        200.0,
        200.0,
        None,
    );
    bad.extend([
        Command::Create {
            id: 400,
            kind: kind("Shape"),
            parent: Some(ObjectRef::Id(350)),
            after: Some(ObjectRef::Id(352)),
        },
        Command::Create {
            id: 410,
            kind: kind("Image"),
            parent: Some(ObjectRef::Id(400)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(410),
            property: prop("Image", "assetId"),
            value: CommandValue::Asset("photo".into()),
        },
        Command::Create {
            id: 411,
            kind: kind("LayoutParticipant"),
            parent: Some(ObjectRef::Id(410)),
            after: None,
        },
        Command::Create {
            id: 412,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(410)),
            after: Some(ObjectRef::Id(411)),
        },
        Command::Set {
            object: ObjectRef::Id(412),
            property: prop("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(412),
            property: prop("LayoutCssStyle", "width"),
            value: CommandValue::Number(80.0),
        },
        Command::Set {
            object: ObjectRef::Id(412),
            property: prop("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(412),
            property: prop("LayoutCssStyle", "height"),
            value: CommandValue::Number(40.0),
        },
    ]);
    bad.extend(live_flight_commands(420, 2, 1));
    bad.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(420),
            element: ObjectRef::Id(410),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(410),
            anchor: ObjectRef::Id(410),
            from_row_root: None,
            to_row_root: None,
        }],
    });

    let err = fx.apply_expect_refusal(bad);
    assert!(
        matches!(
            err,
            CommandRefusal::Batch(ref batch)
                if matches!(batch.problem, BatchProblem::InvalidFlight(_))
        ),
        "expected InvalidFlight refusal for Image under Shape, got {err:?}"
    );
    let after_objects = fx
        .board
        .native_handle()
        .with_artboard(|b| b.objects().len());
    assert_eq!(
        after_objects, before_objects,
        "refused out-of-layout BeginFlights batch must not mutate the scene"
    );
    assert!(
        moves.lifted_bounds(&root, &box_200).is_some(),
        "refused BeginFlights redirect must not clear the previously active flight"
    );
}

/// 12. `LiveMoves::lifted_bounds` applies the lift transform directly to
/// `Flying::box_matrix(When::Live)` without inverting the element's content
/// transform, so a Layout-mode `Image` with singular `scaleX = 0` on a nonzero
/// layout box still reports exact layout-box bounds at `t = 0`, `0.5`, and `1`.
#[test]
fn lifted_bounds_handles_singular_scale_zero_on_layout_mode_image() {
    let mut fx = SurfaceHarness::new_with_images(400.0, 400.0, &[("photo", 200.0, 100.0)]);

    let make_hosted_image = |base: u64,
                             parent: ObjectRef,
                             after: Option<ObjectRef>,
                             left: f32,
                             top: f32,
                             width: f32,
                             height: f32,
                             scale_x: f32| {
        vec![
            Command::Create {
                id: base,
                kind: kind("Image"),
                parent: Some(parent),
                after,
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("Image", "assetId"),
                value: CommandValue::Asset("photo".into()),
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("Image", "originX"),
                value: CommandValue::Number(0.5),
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("Image", "originY"),
                value: CommandValue::Number(0.5),
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("TransformComponent", "scaleX"),
                value: CommandValue::Number(scale_x),
            },
            Command::Create {
                id: base + 1,
                kind: kind("LayoutParticipant"),
                parent: Some(ObjectRef::Id(base)),
                after: None,
            },
            Command::Create {
                id: base + 2,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(base)),
                after: Some(ObjectRef::Id(base + 1)),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "position"),
                value: CommandValue::Unsigned(2),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetLeftKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetLeft"),
                value: CommandValue::Number(left),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetTopKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "insetTop"),
                value: CommandValue::Number(top),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "width"),
                value: CommandValue::Number(width),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(base + 2),
                property: prop("LayoutCssStyle", "height"),
                value: CommandValue::Number(height),
            },
        ]
    };

    let mut setup = abs_box_commands(10, ObjectRef::Loaded(0), None, 0.0, 0.0, 400.0, 400.0, None);
    setup.extend(make_hosted_image(
        100,
        ObjectRef::Id(10),
        Some(ObjectRef::Id(12)),
        20.0,
        30.0,
        80.0,
        80.0,
        1.0,
    ));
    // Singular content transform (`scaleX = 0.0`) on a nonzero layout box (160x120).
    setup.extend(make_hosted_image(
        200,
        ObjectRef::Id(10),
        Some(ObjectRef::Id(100)),
        180.0,
        150.0,
        160.0,
        120.0,
        0.0,
    ));
    setup.extend(live_flight_commands(300, 1, 1)); // SizeMode::Layout
    setup.push(Command::Set {
        object: ObjectRef::Id(300),
        property: RECORD_PROGRESS,
        value: CommandValue::Number(0.0),
    });
    setup.push(Command::BeginFlights {
        flights: vec![SurfaceFlight {
            record: ObjectRef::Id(300),
            element: ObjectRef::Id(200),
            from: ObjectRef::Id(100),
            to: ObjectRef::Id(200),
            anchor: ObjectRef::Id(200),
            from_row_root: None,
            to_row_root: None,
        }],
    });
    fx.apply_and_step(setup, 0.0);

    let root = fx.board.native_handle();
    let to_img = fx.object(200);
    let moves = LiveMoves::default();

    for (t, exp_min_x, exp_min_y, exp_max_x, exp_max_y) in [
        (0.0f32, 20.0f32, 30.0f32, 100.0f32, 110.0f32),
        (0.5, 100.0, 90.0, 220.0, 190.0),
        (1.0, 180.0, 150.0, 340.0, 270.0),
    ] {
        fx.apply_and_step(
            vec![Command::Set {
                object: ObjectRef::Id(300),
                property: RECORD_PROGRESS,
                value: CommandValue::Number(t),
            }],
            0.0,
        );
        let bounds = moves
            .lifted_bounds(&root, &to_img)
            .expect("lifted_bounds must succeed even with singular scaleX = 0");
        assert_near(
            bounds.min_x,
            exp_min_x,
            1.0,
            &format!("singular min_x t={t}"),
        );
        assert_near(
            bounds.min_y,
            exp_min_y,
            1.0,
            &format!("singular min_y t={t}"),
        );
        assert_near(
            bounds.max_x,
            exp_max_x,
            1.0,
            &format!("singular max_x t={t}"),
        );
        assert_near(
            bounds.max_y,
            exp_max_y,
            1.0,
            &format!("singular max_y t={t}"),
        );
    }
}
