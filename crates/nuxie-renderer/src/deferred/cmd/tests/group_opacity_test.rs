//! What a CSS element's picture costs, on the null device: how many content
//! canvases a recorded frame holds, how large they are and when they go, for a
//! hosted element, for a box that clips both axes and for a Screen.
//! `gm/group_opacity_pixel.rs` reads the pixels.
//!
//! "Design" names the tests of `design-2`, "night" the earlier design's. The
//! two number their tests apart, and both sets apply to this picture.
use super::super::{
    canvas_schedule::{live_segments, schedule_canvases},
    command_stream::CommandReader,
    deferred_replayer::{snapshot_frame, DeferredFrame},
    deferred_session::{DeferredSession, SegmentTarget},
    render_commands::{
        payload_size_of, DrawImagePod, DrawPathPod, ModulateColorPod, OpacityPod, PaintColorPod,
        RenderCmd, TransformPod,
    },
    render_handle::{CANVAS_HANDLE_FLAG, CANVAS_HANDLE_MASK},
};
use super::render_context_null::*;
use super::*;
use nuxie_render_api::RawPath;
use nuxie_render_stream::{frame_draws, Canvas, FrameDraw, StreamOp};
use nuxie_runtime::group_opacity_fixture::{
    bind_page, screen_row, set_row_opacity, Block, BoxShadow, Host, Item, Overflow, Page, Scene,
    Unit,
};
use nuxie_runtime::live_move::{records::LiveFlight, LiveMoves};
use nuxie_runtime::mechanical_port::source::{
    artboard::FlightClip,
    generated::{
        core_registry::CoreRegistry, world_transform_component_base::WorldTransformComponentBase,
    },
    layout_component::LayoutComponent,
    nested_artboard::NestedArtboard,
    offscreen_raster::K_SHRINK_DRAWS,
};
use nuxie_runtime::{CoreHandle, RuntimeArtboardInstanceHandle, RuntimeFileHandle};

const IDENTITY: Mat2D = Mat2D([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

/// A file recorded into a `DeferredSession` bound to a null context, whose
/// texture limit is `limit`.
struct Stage {
    session: PersistentFactory<DeferredSession>,
    _context: ObservingFactory,
    _file: RuntimeFileHandle,
    root: RuntimeArtboardInstanceHandle,
}
impl Stage {
    fn new(bytes: &[u8], limit: u32) -> Self {
        let (context, _, _) = observing_factory(1, 1);
        context
            .borrow()
            .with_backend_mut_for_test(|backend| backend.set_max_texture_size(limit));
        let mut session = PersistentFactory::new(DeferredSession::with_caps(Default::default()));
        session
            .borrow_mut()
            .bind_render_context(context.persistent_context());
        let file = nuxie_runtime::File::import(
            bytes,
            nuxie_runtime::RuntimeFactoryHandle::from_factory(&mut session).unwrap(),
            None,
            None,
            None,
        )
        .expect("the scene imports");
        let root = file
            .with_file(nuxie_runtime::File::artboard_default)
            .expect("root");
        Self {
            session,
            _context: context,
            _file: file,
            root,
        }
    }
    /// A page's stage, its model bound so its rows mount.
    fn page(bytes: &[u8], limit: u32) -> Self {
        let stage = Self::new(bytes, limit);
        bind_page(&stage._file, &stage.root);
        stage
    }
    /// Writes `value` to the own opacity of the row of the Screen `name`, as a
    /// keyed `ScreenOpacity` does.
    fn set_screen(&self, name: &str, value: f32) {
        set_row_opacity(&screen_row(&self.root, name), value);
    }
    fn set_opacity(&self, host: &str, value: f32) {
        let host = self
            .root
            .with_artboard(|root| root.find_handle::<NestedArtboard>(host))
            .expect("host");
        CoreRegistry::set_double_handle(
            &host,
            i32::from(WorldTransformComponentBase::OPACITY_PROPERTY_KEY),
            value,
        );
    }
    fn frame(&mut self, transform: Mat2D) -> DeferredFrame {
        self.frame_under(transform, None)
    }
    /// A frame drawn under an opacity scope, when `scope` gives one.
    fn frame_under(&mut self, transform: Mat2D, scope: Option<f32>) -> DeferredFrame {
        for _ in 0..3 {
            self.root.advance_default(1.0 / 60.0);
        }
        record_under(&mut self.session, &self.root, transform, scope)
    }
}

fn record(
    session: &mut PersistentFactory<DeferredSession>,
    root: &RuntimeArtboardInstanceHandle,
    transform: Mat2D,
) -> DeferredFrame {
    record_under(session, root, transform, None)
}

fn record_under(
    session: &mut PersistentFactory<DeferredSession>,
    root: &RuntimeArtboardInstanceHandle,
    transform: Mat2D,
    scope: Option<f32>,
) -> DeferredFrame {
    let screen = session.borrow().screen_renderer(0);
    {
        let mut screen = screen.borrow_mut();
        screen.save();
        screen.transform(transform);
        if let Some(opacity) = scope {
            screen.modulate_opacity(opacity);
        }
        root.draw(screen.as_mut());
        screen.restore();
    }
    let frame = snapshot_frame(&mut session.borrow_mut());
    session.borrow_mut().reset_frame();
    frame
}

fn canvas_sizes(frame: &DeferredFrame) -> Vec<(u32, u32)> {
    frame
        .content_canvases
        .values()
        .map(|canvas| (canvas.borrow().width(), canvas.borrow().height()))
        .collect()
}

/// Reads the frame's screen segments, command by command.
fn read_screen(frame: &DeferredFrame, mut read: impl FnMut(RenderCmd, &mut CommandReader<'_>)) {
    for segment in &frame.segments {
        if segment.target != SegmentTarget::Screen {
            continue;
        }
        let commands = &frame.commands[segment.begin as usize..segment.end as usize];
        let mut reader = CommandReader::new(commands, &frame.blobs);
        while let Some(command) = reader.next_u8().and_then(RenderCmd::from_byte) {
            read(command, &mut reader);
        }
    }
}

/// The opacity of each `DrawImage` in a screen segment that names one of the
/// frame's canvases.
fn composites(frame: &DeferredFrame) -> Vec<f32> {
    let mut opacities = Vec::new();
    read_screen(frame, |command, reader| {
        if matches!(command, RenderCmd::DrawImage) {
            let draw: DrawImagePod = reader.read();
            let image = draw.image;
            if image & CANVAS_HANDLE_FLAG != 0
                && frame
                    .content_canvases
                    .contains_key(&(image & CANVAS_HANDLE_MASK))
            {
                opacities.push(draw.opacity);
            }
        } else {
            reader.skip(payload_size_of(command));
        }
    });
    opacities
}

/// Every opacity scope the frame opens on the screen.
fn scopes(frame: &DeferredFrame) -> Vec<f32> {
    let mut opacities = Vec::new();
    read_screen(frame, |command, reader| {
        if matches!(command, RenderCmd::ModulateOpacity) {
            let scope: OpacityPod = reader.read();
            opacities.push(scope.opacity);
        } else {
            reader.skip(payload_size_of(command));
        }
    });
    opacities
}

fn block(at: (f32, f32), size: (f32, f32), color: u32) -> Item {
    Item::Block(Block {
        at,
        size,
        color: Some(color),
        ..Block::default()
    })
}

/// A unit in the compiled shape with two opaque boxes over a background.
fn unit(width: f32, height: f32) -> Unit {
    Unit {
        background: Some(0xffff_ffff),
        items: vec![
            block((10.0, 10.0), (60.0, 60.0), 0xff00_00ff),
            block((30.0, 30.0), (60.0, 60.0), 0xffff_0000),
        ],
        ..Unit::compiled(width, height)
    }
}

const BIG_LIMIT: u32 = 8192;

fn hosted(width: f32, height: f32, opacity: f32) -> Vec<u8> {
    Scene::hosted((2000.0, 2000.0), unit(width, height), (0.0, 0.0), opacity).bytes()
}

/// Design T16, a guard: at an effective fade of 1 there is no picture.
#[test]
fn at_own_fade_one_nothing_takes_a_picture() {
    let mut stage = Stage::new(&hosted(160.0, 160.0, 1.0), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), []);
    assert!(composites(&frame).is_empty());
}

/// Night T7: a canvas is made only while something fades, one for each copy
/// that fades, and none is held after landing.
#[test]
fn content_canvases_follow_the_fade_and_go_at_landing() {
    let scene = Scene {
        root: Unit {
            items: vec![
                Item::Host(Host::plain("a", 0, (0.0, 0.0), 1.0)),
                Item::Host(Host::plain("b", 0, (0.0, 0.0), 1.0)),
            ],
            ..Unit::css(300.0, 300.0)
        },
        units: vec![unit(160.0, 160.0)],
        photo: None,
    };
    let mut stage = Stage::new(&scene.bytes(), BIG_LIMIT);
    let counts = |stage: &mut Stage, a: f32, b: f32| {
        stage.set_opacity("a", a);
        stage.set_opacity("b", b);
        let frame = stage.frame(IDENTITY);
        let held: Vec<_> = frame.content_canvases.values().map(Rc::downgrade).collect();
        (frame.content_canvases.len(), composites(&frame).len(), held)
    };
    assert_eq!(counts(&mut stage, 1.0, 1.0).0, 0, "both at 1");
    assert_eq!(counts(&mut stage, 0.0, 0.0).0, 0, "both at 0");
    assert_eq!(counts(&mut stage, 0.5, 1.0).0, 1, "one at 0.5");
    let (canvases, composited, held) = counts(&mut stage, 0.5, 0.5);
    assert_eq!((canvases, composited), (2, 2), "both at 0.5");
    assert_eq!(counts(&mut stage, 1.0, 1.0).0, 0, "landed");
    assert!(
        held.iter().all(|canvas| canvas.upgrade().is_none()),
        "a canvas outlived its landing"
    );
}

/// Design T3, the unit's line: 1206 by 2622 device pixels and 2 guard pixels a
/// side round up by 64, past the old cap of 2048.
#[test]
fn a_full_size_unit_takes_one_canvas_of_its_whole_size() {
    let mut stage = Stage::new(&hosted(402.0, 874.0, 0.5), BIG_LIMIT);
    let frame = stage.frame(Mat2D([3.0, 0.0, 0.0, 3.0, 0.0, 0.0]));
    assert_eq!(canvas_sizes(&frame), [(1216, 2688)]);
    assert_eq!(composites(&frame), [0.5]);
}

/// Design 1.5, item 2: rounding stops at the limit, so a box that fits keeps
/// its picture.
#[test]
fn rounding_stops_at_the_limit() {
    let mut stage = Stage::new(&hosted(402.0, 874.0, 0.5), 2660);
    let frame = stage.frame(Mat2D([3.0, 0.0, 0.0, 3.0, 0.0, 0.0]));
    assert_eq!(canvas_sizes(&frame), [(1216, 2660)]);
}

/// Design 1.5, item 7, a guard: a box past the real limit makes no canvas.
#[test]
fn a_box_past_the_limit_makes_no_canvas() {
    let mut stage = Stage::new(&hosted(402.0, 874.0, 0.5), 2600);
    let frame = stage.frame(Mat2D([3.0, 0.0, 0.0, 3.0, 0.0, 0.0]));
    assert_eq!(canvas_sizes(&frame), []);
}

/// Rule 5: the same frame puts the fade back through a scope, so it is not
/// lost now that the host's factor stays out of the children's number.
#[test]
fn a_box_past_the_limit_fades_through_a_scope() {
    let mut stage = Stage::new(&hosted(402.0, 874.0, 0.5), 2600);
    let frame = stage.frame(Mat2D([3.0, 0.0, 0.0, 3.0, 0.0, 0.0]));
    assert_eq!(scopes(&frame), [0.5]);
}

/// A frame of a 300 by 100 unit at 0.5, stretched to `width` device pixels.
fn stretched(stage: &mut Stage, width: f32) -> (RenderCanvasHandle, (u32, u32)) {
    let frame = stage.frame(Mat2D([width / 300.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
    let canvases: Vec<_> = frame.content_canvases.values().cloned().collect();
    assert_eq!(canvases.len(), 1, "at {width}");
    let size = (canvases[0].borrow().width(), canvases[0].borrow().height());
    (canvases[0].clone(), size)
}

/// Night T7, restated for design 1.5, item 2. The first allocation is exact: a
/// need of 304 by 104 rounds up by 64. A need past it, 321, takes half again on
/// each axis before it rounds, 481.5 by 156, and that is then held.
#[test]
fn a_growing_unit_allocates_once_for_each_step_it_crosses() {
    let mut stage = Stage::new(&hosted(300.0, 100.0, 0.5), BIG_LIMIT);
    let (first, size) = stretched(&mut stage, 300.0);
    assert_eq!(size, (320, 128), "exact, by 64");
    for width in [310.0, 315.0] {
        let (held, size) = stretched(&mut stage, width);
        assert!(Rc::ptr_eq(&first, &held), "at {width}");
        assert_eq!(size, (320, 128), "at {width}");
    }
    let (grown, size) = stretched(&mut stage, 317.0);
    assert!(!Rc::ptr_eq(&first, &grown), "past the step");
    assert_eq!(size, (512, 192), "half again, by 64");
    let (held, size) = stretched(&mut stage, 340.0);
    assert!(Rc::ptr_eq(&grown, &held), "at 340");
    assert_eq!(size, (512, 192), "at 340");
}

/// Design 1.5, item 2: a canvas held past its need shrinks after
/// `K_SHRINK_DRAWS` smaller draws, and not before. A need of 344 by 104 takes
/// half again, 516 by 156, before it rounds.
#[test]
fn a_held_canvas_shrinks_after_its_smaller_draws() {
    let mut stage = Stage::new(&hosted(300.0, 100.0, 0.5), BIG_LIMIT);
    stretched(&mut stage, 300.0);
    assert_eq!(stretched(&mut stage, 340.0).1, (576, 192), "grown");
    for draw in 1..K_SHRINK_DRAWS {
        assert_eq!(stretched(&mut stage, 100.0).1, (576, 192), "draw {draw}");
    }
    let (width, height) = stretched(&mut stage, 100.0).1;
    assert!(
        width < 576 && height < 192,
        "still {width} by {height} after {K_SHRINK_DRAWS} smaller draws"
    );
}

/// A flight record's progress and fade (docs/live-moves.md).
const PROGRESS: i32 = 62033;
const FADE: i32 = 62036;

/// `css_box_root_versions_fixture` played on its page, two boxes flying in
/// place from A to B by "t1": unit a's copy under unit b's.
struct BoxStage {
    session: PersistentFactory<DeferredSession>,
    _context: ObservingFactory,
    _file: RuntimeFileHandle,
    root: RuntimeArtboardInstanceHandle,
    machine: nuxie_runtime::RuntimeStateMachineInstanceHandle,
    moves: LiveMoves,
}
impl BoxStage {
    /// Halfway through the flight: unit b, the top version, at fade 0.5, and
    /// unit a held at 1.
    fn halfway() -> Self {
        /// Unit b's flight record on B, the arriving one.
        const TOP: u32 = 12;
        let (context, _, _) = observing_factory(1, 1);
        context
            .borrow()
            .with_backend_mut_for_test(|backend| backend.set_max_texture_size(BIG_LIMIT));
        let mut session = PersistentFactory::new(DeferredSession::with_caps(Default::default()));
        session
            .borrow_mut()
            .bind_render_context(context.persistent_context());
        let file = nuxie_runtime::File::import(
            &nuxie_runtime::live_move_fixture::css_box_root_versions_fixture(),
            nuxie_runtime::RuntimeFactoryHandle::from_factory(&mut session).unwrap(),
            None,
            None,
            None,
        )
        .expect("the page imports");
        let root = file.with_file(|f| f.artboard_named("Page")).unwrap();
        let model = file
            .with_file(|f| f.create_default_view_model_instance_for_artboard(root.core_handle()))
            .unwrap();
        let machine = root.default_state_machine_handle().unwrap();
        machine.with_instance_mut(|m| m.bind_view_model_instance(model));
        machine.advance_and_apply(0.0);
        let mut moves = LiveMoves::default();
        moves.prepare(&root).unwrap();
        moves.step_begin(&root, "B", Some("t1")).unwrap();
        let controls = moves.flight_controls(&root);
        assert_eq!(controls.len(), 2);
        for control in &controls {
            let key = control
                .with_downcast::<LiveFlight, _>(|record| record.values.key)
                .expect("a flight record");
            let fade = if key == TOP { 0.5 } else { 1.0 };
            for (property, value) in [(PROGRESS, 0.5), (FADE, fade)] {
                assert!(CoreRegistry::set_double_handle(control, property, value));
            }
        }
        let mut stage = Self {
            session,
            _context: context,
            _file: file,
            root,
            machine,
            moves,
        };
        stage.advance();
        stage
    }
    fn advance(&mut self) {
        self.machine.advance_and_apply(0.0);
        self.moves.after_advance(&self.root).unwrap();
    }
    /// Unit b's box, at rest on B.
    fn top(&self) -> CoreHandle {
        screen_row(&self.root, "B")
            .with_artboard(|b| b.find_handle::<LayoutComponent>("b"))
            .expect("unit b's box")
    }
}

/// Night T9: a real flight of boxes that clip both axes. At progress 0.5 the
/// versions draw 120 by 90, the mix of 80 by 60 and 160 by 120, so with 2
/// guard pixels a side the top's canvas rounds to 128 by 128. The held
/// version, at fade 1, takes none.
#[test]
fn a_flights_top_version_takes_one_picture_at_its_pose_opacity() {
    let mut stage = BoxStage::halfway();
    let frame = record(&mut stage.session, &stage.root, IDENTITY);
    assert_eq!(canvas_sizes(&frame), [(128, 128)], "one, for the top alone");
    assert_eq!(composites(&frame), [0.5]);
}

/// What `frame_draws` replays, read from the frame's commands: the screen's ops
/// and each canvas's. A draw keeps its matrix, its opacity and its color. Its
/// path and its shader aren't read here, so its ops hold an empty path and no
/// shader, and a gradient here reads as a plain paint.
fn stream_input(frame: &DeferredFrame) -> (Vec<StreamOp>, Vec<Canvas>) {
    let (mut screen, mut canvases) = (Vec::new(), Vec::<Canvas>::new());
    let mut colors = std::collections::HashMap::new();
    let mut reader = CommandReader::new(&frame.commands, &frame.blobs);
    while let Some(command) = reader.next_u8().and_then(RenderCmd::from_byte) {
        let at = reader.position() as u32;
        let op = match command {
            RenderCmd::PaintColor => {
                let paint: PaintColorPod = reader.read();
                colors.insert(paint.paint, paint.color);
                None
            }
            RenderCmd::Save => Some(StreamOp::Save),
            RenderCmd::Restore => Some(StreamOp::Restore),
            RenderCmd::Transform => {
                let t: TransformPod = reader.read();
                Some(StreamOp::Transform(Mat2D([
                    t.xx, t.xy, t.yx, t.yy, t.tx, t.ty,
                ])))
            }
            RenderCmd::ModulateOpacity => {
                let scope: OpacityPod = reader.read();
                Some(StreamOp::ModulateOpacity(scope.opacity))
            }
            RenderCmd::ModulateColor => {
                let scope: ModulateColorPod = reader.read();
                Some(StreamOp::ModulateColor {
                    color: scope.color,
                    replace: scope.replace != 0,
                })
            }
            RenderCmd::DrawPath => {
                let draw: DrawPathPod = reader.read();
                Some(StreamOp::DrawPath {
                    path: RawPath::new(),
                    color: colors[&draw.paint],
                    shader: 0,
                })
            }
            RenderCmd::DrawImage => {
                let draw: DrawImagePod = reader.read();
                Some(if draw.image & CANVAS_HANDLE_FLAG != 0 {
                    StreamOp::Composite {
                        canvas: u64::from(draw.image & CANVAS_HANDLE_MASK),
                        matrix: IDENTITY,
                        opacity: draw.opacity,
                    }
                } else {
                    StreamOp::DrawImage {
                        opacity: draw.opacity,
                    }
                })
            }
            other => {
                reader.skip(payload_size_of(other));
                None
            }
        };
        let segment = frame
            .segments
            .iter()
            .find(|segment| (segment.begin..segment.end).contains(&(at - 1)));
        match (op, segment) {
            (Some(op), Some(segment)) if segment.target == SegmentTarget::Canvas => {
                let id = segment.target_id;
                if !canvases.iter().any(|canvas| canvas.id == id) {
                    canvases.push(Canvas {
                        id,
                        ops: Vec::new(),
                    });
                }
                let canvas = canvases.iter_mut().find(|canvas| canvas.id == id);
                canvas.expect("just added").ops.push(op);
            }
            (Some(op), Some(_)) => screen.push(op),
            _ => {}
        }
    }
    (screen, canvases)
}

/// R1j: a frame fading as one picture takes the canvas path here, unlike in the
/// runtime's harness. The reader is the content's matrix inside the canvas mapped
/// by the composite's placement, and the composite's opacity is the fade.
#[test]
fn the_reader_is_the_draw_of_a_frame_fading_as_one_picture() {
    /// Unit b's own background, as it draws under the unit's one box.
    const UNIT_B_RGB: u32 = 0x33_33cc;
    let mut stage = BoxStage::halfway();
    let read = stage.moves.drawn_now(&stage.root, &stage.top()).unwrap();
    let frame = record(&mut stage.session, &stage.root, IDENTITY);
    assert_eq!(frame.content_canvases.len(), 1, "unit b takes a canvas");
    let (screen, canvases) = stream_input(&frame);
    let draws = frame_draws(&screen, &canvases);
    let draw = draws
        .iter()
        .find(|draw| draw.rgb() == Some(UNIT_B_RGB))
        .expect("unit b's background");
    assert!(draw.canvas.is_some(), "it draws inside the canvas");
    assert_eq!(
        draw.composites,
        [0.5],
        "the composite's opacity is the fade"
    );
    for (read, drawn) in read.values().iter().zip(draw.matrix.0) {
        assert!(
            (read - drawn).abs() < 1e-3,
            "reads {:?}, the draw has {:?}",
            read,
            drawn
        );
    }
}

/// What the top version's frame comes to at progress 0.5 under `clip`: its
/// canvases' sizes and its draws, each read through its composite.
fn top_version_under(clip: Option<(f32, f32)>) -> (Vec<(u32, u32)>, Vec<FrameDraw>) {
    use nuxie_runtime::mechanical_port::source::math::vec2d::Vec2D as RuntimeVec2D;
    let mut stage = BoxStage::halfway();
    if let Some((width, height)) = clip {
        let top = stage.top();
        stage.moves.set_lift_clip(
            &stage.root,
            &top,
            Some(FlightClip {
                width,
                height,
                radii: [RuntimeVec2D::new(4.0, 2.0); 4],
            }),
        );
        stage.advance();
    }
    let frame = record(&mut stage.session, &stage.root, IDENTITY);
    let (screen, canvases) = stream_input(&frame);
    (canvas_sizes(&frame), frame_draws(&screen, &canvases))
}

/// R3b: a unit fading as one picture takes one canvas the size of its flight
/// clip within its frame, and fades whole. The version draws 120 by 90 at this
/// progress, so with 2 guard pixels a side and rounding up by 64 its canvas is
/// 128 by 128 with no clip. A clip of 40 by 30 inside the frame takes 64 by 64,
/// and one of 200 by 30, wider than the frame, is held to the frame's width.
/// Its background and its child each draw inside the picture and come to the
/// fade through one composite, so a picture whose contents faded as well would
/// read 0.25 here.
#[test]
fn a_flight_clip_sizes_a_units_one_picture() {
    const UNIT_B_RGB: u32 = 0x33_33cc;
    const CHILD_RGB: u32 = nuxie_runtime::live_move_fixture::CSS_BOX_ROOT_CHILD & 0x00ff_ffff;
    for (clip, size) in [
        (None, (128, 128)),
        (Some((40.0, 30.0)), (64, 64)),
        (Some((200.0, 30.0)), (128, 64)),
    ] {
        let (canvases, draws) = top_version_under(clip);
        assert_eq!(canvases, [size], "{clip:?}");
        for rgb in [UNIT_B_RGB, CHILD_RGB] {
            let draw = draws
                .iter()
                .find(|draw| draw.canvas.is_some() && draw.rgb() == Some(rgb))
                .unwrap_or_else(|| panic!("{clip:?}: {rgb:06x} isn't in the picture"));
            assert_eq!(draw.composites.len(), 1, "{clip:?}: {rgb:06x}");
            let composite = draw.composites[0];
            assert!(
                (composite - 0.5).abs() < 0.002,
                "{clip:?}: {rgb:06x}: {composite}"
            );
            let opacity = draw.opacity();
            assert!(
                (opacity - 0.5).abs() < 0.002,
                "{clip:?}: {rgb:06x}: {opacity}"
            );
        }
    }
}

/// A box that clips both axes at `opacity`, white with a blue box on top.
fn clipping_box(opacity: f32) -> Item {
    Item::Block(Block {
        at: (20.0, 20.0),
        size: (160.0, 160.0),
        color: Some(0xffff_ffff),
        opacity: Some(opacity),
        overflow: Overflow::Hidden,
        items: vec![block((20.0, 20.0), (90.0, 90.0), 0xff00_00ff)],
        ..Block::default()
    })
}

/// A CSS root holding `item`.
fn root_holding(item: Item) -> Vec<u8> {
    root_holding_sized(item, 300.0)
}

/// A square CSS root of `side` holding `item`.
fn root_holding_sized(item: Item, side: f32) -> Vec<u8> {
    Scene {
        root: Unit {
            items: vec![item],
            ..Unit::css(side, side)
        },
        units: Vec::new(),
        photo: None,
    }
    .bytes()
}

/// Design T8, its canvas: a box that clips both axes at 0.5 takes one canvas,
/// composited once at its fade.
#[test]
fn a_clipping_box_at_half_takes_one_canvas() {
    let mut stage = Stage::new(&root_holding(clipping_box(0.5)), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame).len(), 1, "{:?}", canvas_sizes(&frame));
    assert_eq!(composites(&frame), [0.5]);
}

/// A clipping box at 0.5 with a wide shadow, holding a box whose record says
/// visible, at `visibility` `hidden` when `hidden` is true.
fn shadowed_clipping_box(hidden: bool, shadow: bool) -> Item {
    Item::Block(Block {
        at: (60.0, 60.0),
        size: (160.0, 160.0),
        color: Some(0xffff_ffff),
        opacity: Some(0.5),
        overflow: Overflow::Hidden,
        visibility_hidden: Some(hidden),
        shadow: shadow.then_some(BoxShadow {
            color: 0xff00_0000,
            blur: 0.0,
            spread: 50.0,
        }),
        items: vec![Item::Block(Block {
            at: (20.0, 20.0),
            size: (90.0, 90.0),
            color: Some(0xff00_00ff),
            visibility_hidden: Some(false),
            ..Block::default()
        })],
        ..Block::default()
    })
}

/// UNIV-7882: a box at `visibility: hidden` that clips both axes at 0.5 still
/// fades what it holds as one picture, sized to its clip alone. Its own
/// paints are not drawn, so its shadow does not grow the picture: the canvas
/// is the size a hidden box with no shadow takes, while a shown box's shadow
/// grows it.
#[test]
fn a_hidden_clipping_box_sizes_its_picture_to_its_clip() {
    let sizes = |hidden: bool, shadow: bool| {
        let mut stage = Stage::new(
            &root_holding_sized(shadowed_clipping_box(hidden, shadow), 400.0),
            BIG_LIMIT,
        );
        let frame = stage.frame(IDENTITY);
        assert_eq!(
            composites(&frame),
            [0.5],
            "hidden {hidden}, shadow {shadow}"
        );
        canvas_sizes(&frame)
    };
    let hidden_plain = sizes(true, false);
    assert_eq!(hidden_plain.len(), 1, "{hidden_plain:?}");
    assert_eq!(sizes(true, true), hidden_plain);
    let shown_shadowed = sizes(false, true);
    assert_eq!(shown_shadowed.len(), 1, "{shown_shadowed:?}");
    assert!(
        shown_shadowed[0].0 > hidden_plain[0].0 && shown_shadowed[0].1 > hidden_plain[0].1,
        "{shown_shadowed:?} against {hidden_plain:?}"
    );
}

/// UNIV-7882: a hidden box at 0.5 that clips both axes, whose own shadow is
/// too large for any canvas, holds two overlapping visible boxes. Its paints
/// are not drawn, so the shadow does not refuse the picture: the two still
/// composite as one group at the box's 0.5, not each at 0.5 on the other.
#[test]
fn a_hidden_clipping_box_with_an_oversized_paint_fades_its_children_as_one() {
    let child = |at: (f32, f32), color: u32| {
        Item::Block(Block {
            at,
            size: (90.0, 90.0),
            color: Some(color),
            visibility_hidden: Some(false),
            ..Block::default()
        })
    };
    let item = Item::Block(Block {
        at: (60.0, 60.0),
        size: (160.0, 160.0),
        color: Some(0xffff_ffff),
        opacity: Some(0.5),
        overflow: Overflow::Hidden,
        visibility_hidden: Some(true),
        shadow: Some(BoxShadow {
            color: 0xff00_0000,
            blur: 0.0,
            spread: 5000.0,
        }),
        items: vec![
            child((10.0, 10.0), 0xff00_00ff),
            child((50.0, 50.0), 0xffff_0000),
        ],
        ..Block::default()
    });
    let mut stage = Stage::new(&root_holding_sized(item, 400.0), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame).len(), 1, "{:?}", canvas_sizes(&frame));
    assert_eq!(composites(&frame), [0.5]);
}

/// UNIV-7882: a hidden box whose clip is empty, with its own fill and shadow,
/// holding a visible box, allocates no picture: nothing it holds can show,
/// and its own paints are not drawn.
#[test]
fn an_empty_hidden_clipping_box_allocates_no_picture() {
    let item = Item::Block(Block {
        at: (60.0, 60.0),
        size: (0.0, 0.0),
        color: Some(0xffff_ffff),
        opacity: Some(0.5),
        overflow: Overflow::Hidden,
        visibility_hidden: Some(true),
        shadow: Some(BoxShadow {
            color: 0xff00_0000,
            blur: 0.0,
            spread: 40.0,
        }),
        items: vec![Item::Block(Block {
            at: (0.0, 0.0),
            size: (90.0, 90.0),
            color: Some(0xff00_00ff),
            visibility_hidden: Some(false),
            ..Block::default()
        })],
        ..Block::default()
    });
    let mut stage = Stage::new(&root_holding_sized(item, 400.0), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), []);
    assert!(composites(&frame).is_empty());
}

/// A hidden box at `opacity` that clips both axes, holding a box whose
/// record says hidden too (a record that says nothing reads as visible).
fn hidden_clipping_box_of_hidden(opacity: f32) -> Item {
    hidden_clipping_box_of_hidden_at(opacity, (20.0, 20.0))
}

/// As `hidden_clipping_box_of_hidden`, placed at `at`.
fn hidden_clipping_box_of_hidden_at(opacity: f32, at: (f32, f32)) -> Item {
    Item::Block(Block {
        at,
        size: (160.0, 160.0),
        color: Some(0xffff_ffff),
        opacity: Some(opacity),
        overflow: Overflow::Hidden,
        visibility_hidden: Some(true),
        items: vec![Item::Block(Block {
            at: (20.0, 20.0),
            size: (90.0, 90.0),
            color: Some(0xff00_00ff),
            visibility_hidden: Some(true),
            ..Block::default()
        })],
        ..Block::default()
    })
}

/// UNIV-7882, agy round 2: a hidden box at 0.5 that clips both axes and
/// holds only hidden boxes draws nothing, so it takes no picture and
/// composites nothing.
#[test]
fn a_hidden_clipping_box_holding_nothing_visible_takes_no_picture() {
    let mut stage = Stage::new(&root_holding(hidden_clipping_box_of_hidden(0.5)), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), []);
    assert!(composites(&frame).is_empty());
}

/// UNIV-7882, agy round 2: a hosted unit at 0.5 whose one root box is hidden
/// and holds only hidden boxes adds nothing to the unit's picture, though the
/// box sits past the unit's frame: the picture is the size an empty unit's
/// is, not grown to the hidden box's clip.
#[test]
fn a_hosted_units_root_box_that_shows_nothing_adds_nothing_to_its_picture() {
    let sizes = |items: Vec<Item>| {
        let unit = Unit {
            items,
            ..Unit::css(200.0, 200.0)
        };
        let scene = Scene::hosted((600.0, 600.0), unit, (0.0, 0.0), 0.5);
        let mut stage = Stage::new(&scene.bytes(), BIG_LIMIT);
        let frame = stage.frame(IDENTITY);
        canvas_sizes(&frame)
    };
    let empty = sizes(Vec::new());
    assert_eq!(empty.len(), 1, "{empty:?}");
    assert_eq!(
        sizes(vec![hidden_clipping_box_of_hidden_at(1.0, (300.0, 300.0))]),
        empty
    );
}

/// Design T16, a guard: at an effective fade of 1 a box takes no picture, at
/// own 1 with no scope, and at own 1 inside a hosted element's picture at
/// 0.5, whose canvas's renderer reads 1. A build that read the host's fade as
/// the box's scope would make a second canvas there.
#[test]
fn a_clipping_box_at_effective_one_takes_no_picture() {
    let mut stage = Stage::new(&root_holding(clipping_box(1.0)), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [], "own 1, no scope");
    assert!(composites(&frame).is_empty(), "own 1, no scope");

    let unit = Unit {
        items: vec![clipping_box(1.0)],
        ..Unit::compiled(200.0, 200.0)
    };
    let scene = Scene::hosted((300.0, 300.0), unit, (0.0, 0.0), 0.5);
    let mut stage = Stage::new(&scene.bytes(), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        canvas_sizes(&frame).len(),
        1,
        "the hosted element's, and none for the box: {:?}",
        canvas_sizes(&frame)
    );
    assert_eq!(composites(&frame), [0.5]);
}

/// Design T16 and rule 13, a guard: at an effective fade of 0 nothing is drawn
/// and no canvas is made, for a box's own 0 and for a box at own 1 under a
/// scope at 0.
#[test]
fn a_clipping_box_at_effective_zero_makes_no_canvas() {
    let mut stage = Stage::new(&root_holding(clipping_box(0.0)), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [], "own 0");
    assert!(composites(&frame).is_empty(), "own 0");

    let mut stage = Stage::new(&root_holding(clipping_box(1.0)), BIG_LIMIT);
    let frame = stage.frame_under(IDENTITY, Some(0.0));
    assert_eq!(canvas_sizes(&frame), [], "own 1 under a scope at 0");
    assert!(composites(&frame).is_empty(), "own 1 under a scope at 0");
}

/// A box at (20, 20), 160 points square, at `opacity`, painting white, with a
/// blue box at (80, 80), 140 square, that runs 60 points past its right and
/// bottom, and a red box at (-10, 20) whose shadow, spread 10, reaches past
/// its left.
fn overflowing_box(opacity: f32, overflow: Overflow) -> Item {
    Item::Block(Block {
        at: (20.0, 20.0),
        size: (160.0, 160.0),
        color: Some(0xffff_ffff),
        opacity: Some(opacity),
        overflow,
        items: vec![
            block((80.0, 80.0), (140.0, 140.0), 0xff00_00ff),
            Item::Block(Block {
                at: (-10.0, 20.0),
                size: (40.0, 40.0),
                color: Some(0xffff_0000),
                shadow: Some(nuxie_runtime::group_opacity_fixture::BoxShadow {
                    color: 0xff00_0000,
                    blur: 0.0,
                    spread: 10.0,
                }),
                ..Block::default()
            }),
        ],
        ..Block::default()
    })
}

/// UNIV-7958: a box that doesn't clip, at 0.5, takes one canvas sized to what
/// it draws, composited once at its fade: its paint and its children, the
/// overflow and the shadow past its edges included, from x 0 to 240 and y 20
/// to 240 in device pixels, with two guard pixels around, rounded up to 64:
/// 256 by 256. The same box clipping both axes takes 192 by 192, its 160
/// points and the guard. Main makes no canvas for the box that doesn't clip.
#[test]
fn a_box_that_does_not_clip_takes_one_canvas_of_what_it_draws() {
    let mut stage = Stage::new(
        &root_holding(overflowing_box(0.5, Overflow::Visible)),
        BIG_LIMIT,
    );
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        canvas_sizes(&frame),
        [(256, 256)],
        "a box that doesn't clip"
    );
    assert_eq!(composites(&frame), [0.5], "a box that doesn't clip");

    let mut stage = Stage::new(
        &root_holding(overflowing_box(0.5, Overflow::Hidden)),
        BIG_LIMIT,
    );
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        canvas_sizes(&frame),
        [(192, 192)],
        "the box clipping both axes"
    );
    assert_eq!(composites(&frame), [0.5], "the box clipping both axes");
}

/// UNIV-7958, a guard: a box that doesn't clip at own 1 pays nothing new. It
/// makes no canvas, composites nothing and opens no opacity scope.
#[test]
fn a_box_that_does_not_clip_at_own_one_takes_no_picture_and_no_scope() {
    let mut stage = Stage::new(
        &root_holding(overflowing_box(1.0, Overflow::Visible)),
        BIG_LIMIT,
    );
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [], "own 1");
    assert!(composites(&frame).is_empty(), "own 1");
    assert!(scopes(&frame).is_empty(), "own 1: {:?}", scopes(&frame));
}

/// A box at (0, 0), 160 points square, that doesn't clip, at 0.5, holding a
/// white box of its size and a title on it.
fn box_holding_text() -> Item {
    Item::Block(Block {
        size: (160.0, 160.0),
        opacity: Some(0.5),
        items: vec![
            block((0.0, 0.0), (160.0, 160.0), 0xffff_ffff),
            Item::Title {
                at: (10.0, 60.0),
                size: (140.0, 40.0),
                text: "Title",
                color: 0xff00_0000,
            },
        ],
        ..Block::default()
    })
}

/// UNIV-7958: a box that doesn't clip and holds text takes the clip in force
/// where it draws, since a text's bound is its line boxes, not its ink. Inside
/// a box at (20, 20), 100 points square, that clips both axes, its canvas is
/// that clip, 18 to 122 in device pixels with the guard, rounded up to 64: 128
/// by 128, never larger than what can show. Main takes no canvas for it.
#[test]
fn a_box_holding_text_takes_no_more_than_the_clip_in_force() {
    let clipping = Item::Block(Block {
        at: (20.0, 20.0),
        size: (100.0, 100.0),
        overflow: Overflow::Hidden,
        items: vec![box_holding_text()],
        ..Block::default()
    });
    let mut stage = Stage::new(&root_holding(clipping), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [(128, 128)], "the clip in force");
    assert_eq!(composites(&frame), [0.5]);
}

/// UNIV-7958, the case left for later: with no clip above it up to the
/// surface, whose size a recording doesn't know, a box holding text has no
/// area for a picture and fades through a scope, one draw at a time.
#[test]
fn a_box_holding_text_with_no_clip_above_fades_through_a_scope() {
    let mut stage = Stage::new(&root_holding(box_holding_text()), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [], "no clip in force");
    assert_eq!(scopes(&frame), [0.5], "paintless box: content scope only");

    let mut painted = box_holding_text();
    if let Item::Block(ref mut b) = painted {
        b.color = Some(0xffcc_cccc);
    }
    let mut stage = Stage::new(&root_holding(painted), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [], "no clip in force");
    assert_eq!(scopes(&frame), [0.5, 0.5], "its own paints, its content");
}

/// UNIV-7958, round 1 finding 2: a zero-sized paintless child CSS box draws
/// nothing, so its closing LayoutComponent entry must not turn the parent's
/// exact run into Unknown. Without an outer clip the parent still takes its
/// tight picture, and inside a larger clip it takes its tight picture rather
/// than the outer clip's size.
#[test]
fn a_zero_sized_child_box_does_not_discard_exact_bounds() {
    let fading = || {
        Item::Block(Block {
            at: (20.0, 20.0),
            size: (160.0, 160.0),
            opacity: Some(0.5),
            items: vec![
                block((0.0, 0.0), (100.0, 100.0), 0xff00_00ff),
                Item::Block(Block {
                    at: (10.0, 10.0),
                    size: (80.0, 0.0),
                    ..Block::default()
                }),
            ],
            ..Block::default()
        })
    };
    let mut stage = Stage::new(&root_holding(fading()), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [(128, 128)], "no outer clip");
    assert_eq!(composites(&frame), [0.5], "no outer clip");

    let clipped = Scene {
        root: Unit {
            frame_clip: true,
            items: vec![fading()],
            ..Unit::css(300.0, 300.0)
        },
        units: Vec::new(),
        photo: None,
    }
    .bytes();
    let mut stage = Stage::new(&clipped, BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        canvas_sizes(&frame),
        [(128, 128)],
        "tight bounds inside a 300x300 outer clip"
    );
    assert_eq!(composites(&frame), [0.5]);
}

/// UNIV-7958, round 1 finding 2: a large paintless child CSS box draws
/// nothing, so its closing LayoutComponent entry must not inflate the parent's
/// picture bounds past what actually paints.
#[test]
fn a_large_paintless_child_box_does_not_inflate_the_picture() {
    let fading = Item::Block(Block {
        at: (20.0, 20.0),
        size: (160.0, 160.0),
        opacity: Some(0.5),
        items: vec![Item::Block(Block {
            size: (5000.0, 5000.0),
            items: vec![
                block((0.0, 0.0), (50.0, 50.0), 0xff00_00ff),
                block((20.0, 20.0), (50.0, 50.0), 0xffff_0000),
            ],
            ..Block::default()
        })],
        ..Block::default()
    });
    let mut stage = Stage::new(&root_holding(fading), 1024);
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        canvas_sizes(&frame),
        [(128, 128)],
        "tight bounds of the 70x70 painted children, not the 5000px wrapper"
    );
    assert_eq!(composites(&frame), [0.5]);
}

/// UNIV-7958, round 2 finding 3: a child CSS box at `visibility: hidden`
/// draws none of its own paints even when it has a background fill, so its
/// proxy must neither inflate the parent's picture bounds (5000x5000 under
/// limit 1024) nor discard exact bounds (80x0 with no outer clip).
#[test]
fn a_visibility_hidden_child_box_with_fill_does_not_affect_bounds() {
    let large_hidden = Item::Block(Block {
        at: (20.0, 20.0),
        size: (160.0, 160.0),
        opacity: Some(0.5),
        items: vec![
            block((0.0, 0.0), (50.0, 50.0), 0xff00_00ff),
            block((20.0, 20.0), (50.0, 50.0), 0xffff_0000),
            Item::Block(Block {
                at: (0.0, 0.0),
                size: (5000.0, 5000.0),
                color: Some(0xff00_ff00),
                visibility_hidden: Some(true),
                ..Block::default()
            }),
        ],
        ..Block::default()
    });
    let mut stage = Stage::new(&root_holding(large_hidden), 1024);
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        canvas_sizes(&frame),
        [(128, 128)],
        "hidden 5000x5000 child with background fill must not inflate picture"
    );
    assert_eq!(composites(&frame), [0.5]);

    let zero_hidden = Item::Block(Block {
        at: (20.0, 20.0),
        size: (160.0, 160.0),
        opacity: Some(0.5),
        items: vec![
            block((0.0, 0.0), (50.0, 50.0), 0xff00_00ff),
            block((20.0, 20.0), (50.0, 50.0), 0xffff_0000),
            Item::Block(Block {
                at: (10.0, 10.0),
                size: (80.0, 0.0),
                color: Some(0xff00_ff00),
                visibility_hidden: Some(true),
                ..Block::default()
            }),
        ],
        ..Block::default()
    });
    let mut stage = Stage::new(&root_holding(zero_hidden), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        canvas_sizes(&frame),
        [(128, 128)],
        "hidden 80x0 child with background fill must not discard exact bounds"
    );
    assert_eq!(composites(&frame), [0.5]);
}

/// UNIV-7958, round 2 cause A: a MaskStart..MaskEnd run inside a fading
/// non-clipping box draws the masked group, so `drawn_run` must bound its
/// contents (exact for shapes, unknown -> clip in force for text) and never
/// count the masked group as empty.
#[test]
fn a_fading_box_holding_a_layer_mask_bounds_the_masked_group() {
    let masked_shapes = Item::Block(Block {
        at: (20.0, 20.0),
        size: (160.0, 160.0),
        opacity: Some(0.5),
        items: vec![Item::Masked {
            at: (20.0, 20.0),
            size: (100.0, 100.0),
            items: vec![
                Item::Shape {
                    at: (0.0, 0.0),
                    size: (50.0, 50.0),
                    color: 0xff00_00ff,
                },
                Item::Shape {
                    at: (20.0, 20.0),
                    size: (50.0, 50.0),
                    color: 0xffff_0000,
                },
            ],
        }],
        ..Block::default()
    });
    let mut stage = Stage::new(&root_holding(masked_shapes), BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    // Two canvases for the LayerMask (mask + content) and one tight canvas for
    // the fading box picture.
    assert_eq!(
        canvas_sizes(&frame),
        [(128, 128), (128, 128), (128, 128)],
        "masked exact shapes take a tight picture even with no outer clip"
    );
    assert!(
        composites(&frame).contains(&0.5),
        "fading box composites its tight picture at 0.5: {:?}",
        composites(&frame)
    );

    let masked_text = Scene {
        root: Unit {
            frame_clip: true,
            items: vec![Item::Block(Block {
                at: (20.0, 20.0),
                size: (160.0, 160.0),
                opacity: Some(0.5),
                items: vec![Item::Masked {
                    at: (20.0, 20.0),
                    size: (160.0, 160.0),
                    items: vec![Item::Title {
                        at: (0.0, 0.0),
                        size: (120.0, 40.0),
                        text: "Hi",
                        color: 0xffff_0000,
                    }],
                }],
                ..Block::default()
            })],
            ..Unit::css(300.0, 300.0)
        },
        units: Vec::new(),
        photo: None,
    }
    .bytes();
    let mut stage = Stage::new(&masked_text, BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert!(
        canvas_sizes(&frame).contains(&(320, 320)),
        "masked text has unknown bounds and takes the outer frame clip: {:?}",
        canvas_sizes(&frame)
    );
    assert!(
        composites(&frame).contains(&0.5),
        "fading box composites its clip-in-force picture at 0.5: {:?}",
        composites(&frame)
    );
}

/// UNIV-7958, round 3: a ClippingShape whose ClippingShapeStart..End truly
/// sits inside a LayerMask's MaskStart..MaskEnd range is in force on the mask
/// canvas renderer and must still crop a fading box's picture inside it.
#[test]
fn a_clip_truly_inside_a_layer_mask_range_still_crops_the_picture() {
    let scene = Scene {
        root: Unit {
            items: vec![Item::Masked {
                at: (0.0, 0.0),
                size: (200.0, 200.0),
                items: vec![
                    Item::Clipped {
                        at: (0.0, 0.0),
                        size: (100.0, 50.0),
                        items: vec![Item::Block(Block {
                            name: Some("fading"),
                            at: (0.0, 0.0),
                            size: (200.0, 200.0),
                            opacity: Some(0.5),
                            items: vec![block((0.0, 0.0), (200.0, 200.0), 0xffff_0000)],
                            ..Block::default()
                        })],
                    },
                    // Rive child order draws the last child first, placing
                    // this sibling before ClipStart so MaskStart encloses
                    // ClipStart..ClipEnd inside the mask range.
                    Item::Shape {
                        at: (0.0, 0.0),
                        size: (10.0, 10.0),
                        color: 0xff00_00ff,
                    },
                ],
            }],
            ..Unit::css(200.0, 200.0)
        },
        units: Vec::new(),
        photo: None,
    }
    .bytes();
    let mut stage = Stage::new(&scene, BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    // LayerMask allocates two 256x256 canvases; the fading box inside the
    // 100x50 inner ClippingShape must take a cropped (128, 64) canvas, not
    // (256, 256), and composite at 0.5 into the LayerMask's content canvas.
    let sizes = canvas_sizes(&frame);
    assert!(
        sizes.contains(&(128, 64)),
        "inner ClippingShape inside MaskStart..MaskEnd must crop the fading box's picture to (128, 64): {sizes:?}"
    );
    let mut canvas_composites = Vec::new();
    for segment in &frame.segments {
        if !matches!(segment.target, SegmentTarget::Canvas) {
            continue;
        }
        let commands = &frame.commands[segment.begin as usize..segment.end as usize];
        let mut reader = CommandReader::new(commands, &frame.blobs);
        while let Some(command) = reader.next_u8().and_then(RenderCmd::from_byte) {
            if matches!(command, RenderCmd::DrawImage) {
                let draw: DrawImagePod = reader.read();
                if draw.image & CANVAS_HANDLE_FLAG != 0 {
                    canvas_composites.push(draw.opacity);
                }
            } else {
                reader.skip(payload_size_of(command));
            }
        }
    }
    assert!(
        canvas_composites.contains(&0.5),
        "fading box composites at 0.5 into the mask's content canvas: {canvas_composites:?}"
    );
}

/// UNIV-7958, round 1 finding 1: a visible Rive ClippingShape covering a
/// non-clipping fading CSS box with a translated (non-CSS) LayoutComponent
/// child must not splice ClippingShapeEnd inside the box's picture canvas
/// (unbalancing save/restore in the canvas segment).
#[test]
fn a_fading_box_under_a_clipping_shape_keeps_its_picture_saves_balanced() {
    let scene = root_holding(Item::Clipped {
        at: (0.0, 0.0),
        size: (250.0, 250.0),
        items: vec![Item::Block(Block {
            name: Some("fading"),
            at: (20.0, 20.0),
            size: (160.0, 160.0),
            opacity: Some(0.5),
            items: vec![Item::TranslatedBox {
                at: (10.0, 10.0),
                size: (80.0, 80.0),
                clip: true,
                items: vec![
                    Item::Shape {
                        at: (0.0, 0.0),
                        size: (60.0, 60.0),
                        color: 0xff00_00ff,
                    },
                    Item::Shape {
                        at: (20.0, 20.0),
                        size: (60.0, 60.0),
                        color: 0xffff_0000,
                    },
                ],
            }],
            ..Block::default()
        })],
    });
    let mut stage = Stage::new(&scene, BIG_LIMIT);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame).len(), 1, "takes one picture canvas");
    assert_eq!(composites(&frame), [0.5], "composited once at 0.5");
    let mut depths: Vec<(SegmentTarget, i32)> = Vec::new();
    for segment in &frame.segments {
        let commands = &frame.commands[segment.begin as usize..segment.end as usize];
        let mut reader = CommandReader::new(commands, &frame.blobs);
        let depth = match depths
            .iter_mut()
            .find(|(target, _)| *target == segment.target)
        {
            Some((_, depth)) => depth,
            None => {
                depths.push((segment.target, 0));
                &mut depths.last_mut().unwrap().1
            }
        };
        while let Some(command) = reader.next_u8().and_then(RenderCmd::from_byte) {
            match command {
                RenderCmd::Save => *depth += 1,
                RenderCmd::Restore => {
                    *depth -= 1;
                    assert!(
                        *depth >= 0,
                        "target {:?} underflowed save stack (depth {depth})",
                        segment.target
                    );
                }
                _ => reader.skip(payload_size_of(command)),
            }
        }
    }
    for (target, depth) in depths {
        assert_eq!(
            depth, 0,
            "target {target:?} ended with unmatched saves (depth {depth})"
        );
    }
}

/// A Screen's backing, which the null device doesn't read.
const BACKING: u32 = 0xff3c_3c3c;

/// A page of `size` whose root clips, holding one Screen of the same size: a
/// CSS artboard with an empty record and no frame clip, as the compiler writes
/// a Screen, painting a white backing under `unit`'s two boxes.
fn full_screen(width: f32, height: f32) -> Vec<u8> {
    let screen = Unit {
        overflow: Overflow::Visible,
        ..unit(width, height)
    };
    Page::one((width, height), screen).bytes()
}

/// A 300 by 300 page holding one Screen that paints `BACKING` under `item`.
fn screen_holding(item: Item) -> Vec<u8> {
    Page::one(
        (300.0, 300.0),
        Unit {
            background: Some(BACKING),
            items: vec![item],
            ..Unit::css(300.0, 300.0)
        },
    )
    .bytes()
}

/// Design T3, the Screen's line: a 402 by 874 Screen at scale 3 is 1206 by
/// 2622 device pixels. Its box is the page's frame, which takes no guard
/// pixels, so it rounds up by 64 to 1216 by 2624, past the old cap of 2048.
#[test]
fn a_full_screen_takes_one_canvas_of_its_whole_size() {
    let mut stage = Stage::page(&full_screen(402.0, 874.0), BIG_LIMIT);
    stage.set_screen("Screen", 0.5);
    let frame = stage.frame(Mat2D([3.0, 0.0, 0.0, 3.0, 0.0, 0.0]));
    assert_eq!(canvas_sizes(&frame), [(1216, 2624)]);
    assert_eq!(composites(&frame), [0.5]);
}

/// Design T3: a Screen of 2048 device pixels on a limit of 2048 stays 2048.
/// Its box takes no guard pixels, so it fits, and no scope falls back for it.
#[test]
fn a_screen_at_the_limit_keeps_its_picture() {
    let mut stage = Stage::page(&full_screen(2048.0, 512.0), 2048);
    stage.set_screen("Screen", 0.5);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [(2048, 512)]);
    assert_eq!(composites(&frame), [0.5]);
    assert!(scopes(&frame).is_empty(), "a scope: {:?}", scopes(&frame));
}

/// Design T13: a box that clips both axes at 0.5, in a Screen at 0.5, is a
/// picture inside the Screen's picture. Its canvas is drawn into the Screen's,
/// so `canvas_schedule` replays it first: its 160 points and 2 guard pixels a
/// side round up by 64 to 192, and the Screen's box, the page's 300 points, to
/// 320. Only the Screen's composite reaches the screen.
#[test]
fn a_fading_box_in_a_fading_screen_replays_before_the_screen() {
    let mut stage = Stage::page(&screen_holding(clipping_box(0.5)), BIG_LIMIT);
    stage.set_screen("Screen", 0.5);
    let frame = stage.frame(IDENTITY);
    assert_eq!(
        frame.content_canvases.len(),
        2,
        "{:?}",
        canvas_sizes(&frame)
    );
    let schedule = schedule_canvases(&frame.commands, &live_segments(&frame.segments));
    assert!(!schedule.had_cycle, "a cycle");
    assert!(!schedule.multi_write_fallback, "a multi-write fallback");
    let order: Vec<_> = schedule
        .order
        .iter()
        .map(|id| {
            let canvas = frame.content_canvases[&(*id as u32)].borrow();
            (canvas.width(), canvas.height())
        })
        .collect();
    assert_eq!(order, [(192, 192), (320, 320)]);
    assert_eq!(composites(&frame), [0.5]);
}

/// Design T16: a box at own 1 inside a Screen's picture at 0.5 draws at an
/// effective fade of 1, since the Screen's canvas renderer reads 1, so it takes
/// no picture and the Screen's canvas is the only one. A build that read the
/// Screen's fade as the box's scope would make a second canvas there.
#[test]
fn a_box_at_own_one_in_a_fading_screen_takes_no_picture() {
    let mut stage = Stage::page(&screen_holding(clipping_box(1.0)), BIG_LIMIT);
    stage.set_screen("Screen", 0.5);
    let frame = stage.frame(IDENTITY);
    assert_eq!(canvas_sizes(&frame), [(320, 320)], "the Screen's alone");
    assert_eq!(composites(&frame), [0.5]);
}

/// The zoom's page: a 58 by 58 thumbnail "a" at (34, 200) on A, and a page "b"
/// that fills B, 400 by 300, at its own opacity, zoomed from one to the other.
struct ZoomStage {
    session: PersistentFactory<DeferredSession>,
    _context: ObservingFactory,
    _file: RuntimeFileHandle,
    root: RuntimeArtboardInstanceHandle,
    machine: nuxie_runtime::RuntimeStateMachineInstanceHandle,
    moves: LiveMoves,
}
impl ZoomStage {
    fn new(own_opacity: f32) -> Self {
        use nuxie_runtime::live_move_fixture::{css_paint_fixture_in_place, PaintCase, ZoomCase};
        let (context, _, _) = observing_factory(1, 1);
        context
            .borrow()
            .with_backend_mut_for_test(|backend| backend.set_max_texture_size(BIG_LIMIT));
        let mut session = PersistentFactory::new(DeferredSession::with_caps(Default::default()));
        session
            .borrow_mut()
            .bind_render_context(context.persistent_context());
        let file = nuxie_runtime::File::import(
            &css_paint_fixture_in_place(PaintCase::Zoom(ZoomCase::Page { own_opacity })).unwrap(),
            nuxie_runtime::RuntimeFactoryHandle::from_factory(&mut session).unwrap(),
            None,
            None,
            None,
        )
        .expect("the page imports");
        let root = file.with_file(|f| f.artboard_named("Page")).unwrap();
        let model = file
            .with_file(|f| f.create_default_view_model_instance_for_artboard(root.core_handle()))
            .unwrap();
        let machine = root.default_state_machine_handle().unwrap();
        machine.with_instance_mut(|m| m.bind_view_model_instance(model));
        machine.advance_and_apply(0.0);
        let mut moves = LiveMoves::default();
        moves.prepare(&root).unwrap();
        let mut stage = Self {
            session,
            _context: context,
            _file: file,
            root,
            machine,
            moves,
        };
        stage.advance(0.0);
        stage
    }
    fn advance(&mut self, dt: f32) {
        self.machine.advance_and_apply(dt);
        self.moves.after_advance(&self.root).unwrap();
    }
    fn begin(&mut self) {
        self.moves.step_begin(&self.root, "B", Some("go")).unwrap();
    }
    fn progress(&mut self, p: f32) {
        for control in self.moves.flight_controls(&self.root) {
            assert!(CoreRegistry::set_double_handle(&control, PROGRESS, p));
        }
    }
    fn draws(&mut self) -> (DeferredFrame, Vec<FrameDraw>) {
        let frame = record(&mut self.session, &self.root, IDENTITY);
        let (screen, canvases) = stream_input(&frame);
        let draws = frame_draws(&screen, &canvases);
        (frame, draws)
    }
}

/// One end of the zoom: its center, size and axis scales, for an unturned end.
#[derive(Clone, Copy, Debug)]
struct ZoomEnd {
    center: (f32, f32),
    size: (f32, f32),
    scales: (f32, f32),
    content: (f32, f32),
}
impl ZoomEnd {
    fn of(matrix: Mat2D, (width, height): (f32, f32)) -> Self {
        let [xx, xy, yx, yy, tx, ty] = matrix.0;
        let (sx, sy) = (xx.hypot(xy), yx.hypot(yy));
        Self {
            center: (
                tx + (xx * width + yx * height) / 2.0,
                ty + (xy * width + yy * height) / 2.0,
            ),
            size: (sx * width, sy * height),
            scales: (sx, sy),
            content: (width, height),
        }
    }
}

/// R4m: the arriving version, a page with its own background, fades as one
/// picture by the rule. At 0.25, 0.5 and 0.75, a version whose rule is between
/// 0 and 1 draws its content in a canvas, mapped by the composite's placement
/// onto the box; the canvas is bounded by the box, and the composite's opacity
/// is the rule. The arriving page's rule reaches 1 at 0.65, so at 0.75 the
/// picture is the leaving thumbnail's, and the page draws plainly at 1. It runs
/// again with the page's frame at an opacity of its own of 0.5: the composite
/// is still the rule, and the content inside the canvas draws at 1. Each
/// progress is a fresh page, so a canvas is its first, exact allocation.
#[test]
fn zoom_draws_a_version_fading_as_one_picture_on_the_box() {
    use nuxie_runtime::live_move_fixture::paint_color;
    let rgb = |version: &str| paint_color(version) & 0x00ff_ffff;
    let matrix_of = |draws: &[FrameDraw], version: &str| {
        draws
            .iter()
            .find(|draw| draw.rgb() == Some(rgb(version)))
            .unwrap_or_else(|| panic!("{version}'s background"))
            .matrix
    };
    let near = |read: f32, want: f32, label: &str| {
        assert!(
            (read - want).abs() < 0.003,
            "{label}: read {read}, expected {want}"
        );
    };
    let up = |pixels: f32| (pixels.ceil() as u32).div_ceil(64) * 64;
    for own in [1.0, 0.5] {
        // L: the thumbnail as drawn before the step. A: the page after the step
        // lands, run again on its own page.
        let (_, before) = ZoomStage::new(own).draws();
        let l = ZoomEnd::of(matrix_of(&before, "a"), (58.0, 58.0));
        let mut landed = ZoomStage::new(own);
        landed.begin();
        landed.progress(1.0);
        landed.advance(0.1);
        landed
            .moves
            .step_end(&landed.root, "B", Some("go"))
            .unwrap();
        landed.advance(3.0);
        let (_, after) = landed.draws();
        let a = ZoomEnd::of(matrix_of(&after, "b"), (400.0, 300.0));
        for (end, at) in [(l, (63.0, 229.0)), (a, (200.0, 150.0))] {
            near(end.center.0, at.0, "an end's center");
            near(end.center.1, at.1, "an end's center");
        }
        // k on the height, nearer 1 than the width's 0.145.
        let k = l.size.1 / a.size.1;
        for p in [0.25, 0.5, 0.75] {
            let label = format!("own {own} at {p}");
            let mut s = ZoomStage::new(own);
            s.begin();
            s.progress(p);
            s.advance(0.0);
            let (frame, draws) = s.draws();
            let scale = k + (1.0 - k) * p;
            let blend = |l: f32, a: f32| (l / k + (a - l / k) * p) * scale;
            let (width, height) = (blend(l.size.0, a.size.0), blend(l.size.1, a.size.1));
            let center = (
                l.center.0 + (a.center.0 - l.center.0) * p,
                l.center.1 + (a.center.1 - l.center.1) * p,
            );
            let versions = [
                ("b", a, (p / 0.65).min(1.0)),
                ("a", l, ((1.0 - p) / 0.65).min(1.0)),
            ];
            for (version, end, rule) in versions {
                let label = format!("{label}: {version}");
                let draw = draws
                    .iter()
                    .find(|draw| draw.rgb() == Some(rgb(version)))
                    .unwrap_or_else(|| panic!("{label}: its background"));
                if rule < 1.0 {
                    let canvas = draw
                        .canvas
                        .unwrap_or_else(|| panic!("{label} draws inside the canvas"));
                    assert_eq!(draw.composites.len(), 1, "{label}: one composite");
                    near(draw.composites[0], rule, &format!("{label}: the composite"));
                    near(draw.opacity(), rule, &format!("{label}: its content at 1"));
                    let canvas = frame
                        .content_canvases
                        .get(&(canvas as u32))
                        .unwrap_or_else(|| panic!("{label}: canvas {canvas}"));
                    let (w, h) = (canvas.borrow().width(), canvas.borrow().height());
                    assert!(
                        w <= up(width + 6.0) && h <= up(height + 6.0),
                        "{label}: a canvas of {w} by {h} past the box, {width} by {height}"
                    );
                } else {
                    assert!(draw.canvas.is_none(), "{label}: at 1 it takes no picture");
                    near(draw.opacity(), 1.0, &label);
                }
                let lambda = width / end.size.0;
                let (sx, sy) = (lambda * end.scales.0, lambda * end.scales.1);
                let want = [
                    sx,
                    0.0,
                    0.0,
                    sy,
                    center.0 - end.content.0 / 2.0 * sx,
                    center.1 - height / 2.0,
                ];
                let tolerance = [1e-3, 1e-3, 1e-3, 1e-3, width * 1e-3, width * 1e-3];
                for i in 0..6 {
                    assert!(
                        (draw.matrix.0[i] - want[i]).abs() <= tolerance[i],
                        "{label}: drawn at {:?}, the box hangs it at {want:?}",
                        draw.matrix.0
                    );
                }
            }
        }
    }
}
