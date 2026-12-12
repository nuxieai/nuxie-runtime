//! Real compiled command-tree benchmark comparing `mechanical_port`
//! (`ArtboardInstance` via `PagePlayer`) vs `nux-engine` (nux-engine SoA core) on
//! identical `NXCB` binary buffers.
//!
//! Uses a realistic compiled list structure:
//! - Root Artboard (`Loaded(0)`)
//! - List container (`LayoutComponent` + `LayoutComponentStyle` + `ScrollConstraint`)
//! - `N` rows (default 1,000), each containing:
//!   - `LayoutComponent` (row box)
//!   - `LayoutComponentStyle`
//!   - `LayoutParticipant`
//!   - `Shape` + `Rectangle` + `Fill` + `SolidColor`
//!   - `Text` + `TextStyle` + `TextStyleAxis` + `TextValueRun`
//!
//! Run with:
//! `python3 tools/bazel/runtime.py run --release -p nuxie-runtime --example command_tree_bench`

use std::cell::RefCell;
use std::time::{Duration, Instant};

use nux_engine::nxcb::{BorrowedValue, NxcbBuilder};
use nux_engine::scene::TYPE_LAYOUT_COMPONENT;
use nux_engine::shape::{PROP_PATH_HEIGHT, PROP_PATH_WIDTH, PROP_SOLID_COLOR_VALUE};
use nux_engine::{ObjectRef as EngineRef, Scene};
use nux_kernels::css_layout::keys as css_keys;
use nuxie_binary::BinaryWriter;
use nuxie_render_api::{NullFactory, PersistentFactory};
use nuxie_runtime::page_player::{
    DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject, SceneWriter, Step,
};
use nuxie_runtime::{ArtboardInstance, File, RuntimeFactoryHandle, RuntimeFileHandle};

const ROOT: EngineRef = EngineRef::Loaded(0);
const TYPE_LAYOUT_STYLE: u16 = 420;
const TYPE_SCROLL_CONSTRAINT: u16 = 521;
const TYPE_LAYOUT_PARTICIPANT: u16 = 1066;
const TYPE_SHAPE: u16 = 3;
const TYPE_RECTANGLE: u16 = 7;
const TYPE_FILL: u16 = 20;
const TYPE_SOLID_COLOR: u16 = 18;
const TYPE_TEXT: u16 = 134;
const TYPE_TEXT_RUN: u16 = 135;
const TYPE_TEXT_STYLE: u16 = 573;
const TYPE_TEXT_STYLE_AXIS: u16 = 144;
const PROP_LAYOUT_STYLE_ID: u16 = 494;
const PROP_TEXT_RUN_TEXT: u16 = 268;
const PROP_TEXT_RUN_STYLE_ID: u16 = 272;

fn minimal_empty_riv() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut w = BinaryWriter::new(&mut bytes);
        w.write_bytes(b"RIVE");
        w.write_var_uint64(7);
        w.write_var_uint64(0);
        w.write_var_uint64(0);
        w.write_var_uint32(0);
        w.write_var_uint32(23);
        w.write_var_uint32(0);
        w.write_var_uint32(1);
        w.write_var_uint32(7);
        w.write_f32(390.0);
        w.write_var_uint32(8);
        w.write_f32(844.0);
        w.write_var_uint32(0);
        // LayoutCssStyle (61000) on Artboard (parentId=0): Flex Column.
        w.write_var_uint32(u32::from(css_keys::LAYOUT_CSS_STYLE));
        w.write_var_uint32(5);
        w.write_var_uint64(0);
        w.write_var_uint32(u32::from(css_keys::DISPLAY));
        w.write_var_uint64(1);
        w.write_var_uint32(u32::from(css_keys::FLEX_DIRECTION));
        w.write_var_uint64(2);
        w.write_var_uint32(0);
    }
    bytes
}

struct LegacyBench {
    factory: PersistentFactory<NullFactory>,
    _file: RuntimeFileHandle,
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
}

impl LegacyBench {
    fn new() -> Self {
        let mut factory = PersistentFactory::new(NullFactory);
        let file = File::import(
            &minimal_empty_riv(),
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("riv");
        let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard");
        Self {
            factory,
            _file: file,
            board,
            playback: Playback::StaticArtboard,
            player: PagePlayer::default(),
        }
    }

    fn apply_advance_and_draw(&mut self, bytes: &[u8]) {
        struct ApplyOnce {
            buf: RefCell<Option<Vec<u8>>>,
        }
        impl HostDriver for ApplyOnce {
            fn drive(
                &mut self,
                round: DriverRound<'_>,
                scene: &mut SceneWriter<'_>,
            ) -> Result<(), DriverFault> {
                if round.index == 0
                    && let Some(buf) = self.buf.borrow_mut().take()
                {
                    scene
                        .apply_command_buffer(&SceneObject::root(0), &buf)
                        .expect("legacy apply");
                }
                Ok(())
            }
        }
        self.player
            .set_driver(Some(Box::new(ApplyOnce {
                buf: RefCell::new(Some(bytes.to_vec())),
            })))
            .expect("driver");
        self.player
            .step(
                &mut self.board,
                &mut self.playback,
                Step {
                    elapsed_seconds: 1.0 / 60.0,
                    ..Step::default()
                },
                &[],
                None,
            )
            .expect("step");
        self.player.set_driver(None).expect("clear");
        let mut renderer = self.factory.borrow().make_renderer();
        self.board.native_handle().draw(&mut renderer);
    }

    fn advance_idle(&mut self) {
        self.board.native_handle().advance_default(1.0 / 60.0);
    }

    fn draw_only(&mut self) {
        let mut renderer = self.factory.borrow().make_renderer();
        self.board.native_handle().draw(&mut renderer);
    }
}

fn append_compiled_row(
    b: &mut NxcbBuilder,
    next_id: &mut u64,
    list_id: u64,
    after: Option<EngineRef>,
    _row_index: usize,
) -> u64 {
    let mut alloc = || {
        let id = *next_id;
        *next_id += 1;
        id
    };
    let row = alloc();
    let style = alloc();
    let css = alloc();
    let participant = alloc();
    let shape = alloc();
    let rect = alloc();
    let fill = alloc();
    let color = alloc();
    let text = alloc();
    let text_style = alloc();
    let text_axis = alloc();
    let text_run = alloc();

    let row_ref = EngineRef::Id(row);
    b.create(
        row,
        TYPE_LAYOUT_COMPONENT,
        Some(EngineRef::Id(list_id)),
        after,
    )
    .create(style, TYPE_LAYOUT_STYLE, Some(row_ref), None)
    .set_id(row_ref, PROP_LAYOUT_STYLE_ID, EngineRef::Id(style))
    .create(css, css_keys::LAYOUT_CSS_STYLE, Some(row_ref), None)
    .set_unsigned(EngineRef::Id(css), css_keys::DISPLAY, 1) // Flex
    .set_unsigned(EngineRef::Id(css), css_keys::BOX_SIZING, 1) // BorderBox
    .set_unsigned(EngineRef::Id(css), css_keys::HEIGHT_KIND, 1)
    .set_number(EngineRef::Id(css), css_keys::HEIGHT_KIND + 1, 56.0)
    .create(participant, TYPE_LAYOUT_PARTICIPANT, Some(row_ref), None)
    .create(shape, TYPE_SHAPE, Some(row_ref), None)
    .create(rect, TYPE_RECTANGLE, Some(EngineRef::Id(shape)), None)
    .set_number(EngineRef::Id(rect), PROP_PATH_WIDTH, 366.0)
    .set_number(EngineRef::Id(rect), PROP_PATH_HEIGHT, 56.0)
    .create(fill, TYPE_FILL, Some(EngineRef::Id(shape)), None)
    .create(color, TYPE_SOLID_COLOR, Some(EngineRef::Id(fill)), None)
    .set_color(EngineRef::Id(color), PROP_SOLID_COLOR_VALUE, 0xFF24_283B)
    .create(text, TYPE_TEXT, Some(row_ref), None)
    .create(text_style, TYPE_TEXT_STYLE, Some(EngineRef::Id(text)), None)
    .create(
        text_axis,
        TYPE_TEXT_STYLE_AXIS,
        Some(EngineRef::Id(text_style)),
        None,
    )
    .create(text_run, TYPE_TEXT_RUN, Some(EngineRef::Id(text)), None)
    .set_id(
        EngineRef::Id(text_run),
        PROP_TEXT_RUN_STYLE_ID,
        EngineRef::Id(text_style),
    )
    .set_text(EngineRef::Id(text_run), PROP_TEXT_RUN_TEXT, "Row item");
    row
}

fn fmt_us(d: Duration) -> String {
    format!(
        "{:.2} us ({:.3} ms)",
        d.as_secs_f64() * 1e6,
        d.as_secs_f64() * 1e3
    )
}

fn main() {
    let rows: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000);
    let iters: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);

    let mut next_id = 1u64;
    let list_id = next_id;
    next_id += 1;
    let list_style = next_id;
    next_id += 1;
    let list_css = next_id;
    next_id += 1;
    let scroll_id = next_id;
    next_id += 1;

    let mut build = NxcbBuilder::new();
    build
        .create(list_id, TYPE_LAYOUT_COMPONENT, Some(ROOT), None)
        .create(
            list_style,
            TYPE_LAYOUT_STYLE,
            Some(EngineRef::Id(list_id)),
            None,
        )
        .set_id(
            EngineRef::Id(list_id),
            PROP_LAYOUT_STYLE_ID,
            EngineRef::Id(list_style),
        )
        .create(
            list_css,
            css_keys::LAYOUT_CSS_STYLE,
            Some(EngineRef::Id(list_id)),
            None,
        )
        .set_unsigned(EngineRef::Id(list_css), css_keys::DISPLAY, 1)
        .set_unsigned(EngineRef::Id(list_css), css_keys::BOX_SIZING, 1)
        .set_unsigned(EngineRef::Id(list_css), css_keys::FLEX_DIRECTION, 2)
        .set_unsigned(EngineRef::Id(list_css), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(list_css), css_keys::WIDTH_KIND + 2, 100.0)
        .set_number(EngineRef::Id(list_css), css_keys::PADDING_TOP, 12.0)
        .set_number(EngineRef::Id(list_css), css_keys::PADDING_TOP + 2, 12.0)
        .set_number(EngineRef::Id(list_css), css_keys::PADDING_TOP + 4, 12.0)
        .set_number(EngineRef::Id(list_css), css_keys::PADDING_TOP + 6, 12.0)
        .set_number(EngineRef::Id(list_css), css_keys::ROW_GAP, 8.0)
        .create(
            scroll_id,
            TYPE_SCROLL_CONSTRAINT,
            Some(EngineRef::Id(list_id)),
            None,
        );

    let mut row_ids = Vec::with_capacity(rows);
    let mut prev: Option<EngineRef> = None;
    for i in 0..rows {
        let rid = append_compiled_row(&mut build, &mut next_id, list_id, prev, i);
        row_ids.push(rid);
        prev = Some(EngineRef::Id(rid));
    }
    let build_buf = build.finish();
    let total_objects = next_id - 1;

    println!(
        "=== Real Compiled Command-Tree Benchmark ({rows} rows, {total_objects} objects, {} KB NXCB) ===",
        build_buf.len() / 1024
    );

    // 1. Cold build + advance + draw (full frame)
    let mut legacy = LegacyBench::new();
    let t0 = Instant::now();
    legacy.apply_advance_and_draw(&build_buf);
    let legacy_build = t0.elapsed();

    let mut engine = Scene::with_size(390.0, 844.0);
    let mut engine_factory = NullFactory;
    let mut engine_renderer = engine_factory.make_renderer();
    engine.set_root_css_property(css_keys::DISPLAY, BorrowedValue::Unsigned(1));
    engine.set_root_css_property(css_keys::FLEX_DIRECTION, BorrowedValue::Unsigned(2));
    let t0 = Instant::now();
    engine
        .apply_command_buffer(&build_buf)
        .expect("engine build");
    engine.advance(1.0 / 60.0);
    engine.draw(&mut engine_renderer, &mut engine_factory);
    let engine_build = t0.elapsed();

    println!(
        "Cold build:   mechanical_port = {:>22} | nux-engine = {:>22} | speedup = {:.1}x",
        fmt_us(legacy_build),
        fmt_us(engine_build),
        legacy_build.as_secs_f64() / engine_build.as_secs_f64().max(1e-9)
    );

    // 2. Two-row swap + advance + draw (repeated `iters` times)
    let first = row_ids[0];
    let last = row_ids[rows - 1];
    let second_last = row_ids[rows - 2];

    let mut swap_a = NxcbBuilder::new();
    swap_a
        .move_element(EngineRef::Id(last), EngineRef::Id(list_id), None)
        .move_element(
            EngineRef::Id(first),
            EngineRef::Id(list_id),
            Some(EngineRef::Id(second_last)),
        );
    let swap_a_buf = swap_a.finish();

    let mut swap_b = NxcbBuilder::new();
    swap_b
        .move_element(EngineRef::Id(first), EngineRef::Id(list_id), None)
        .move_element(
            EngineRef::Id(last),
            EngineRef::Id(list_id),
            Some(EngineRef::Id(second_last)),
        );
    let swap_b_buf = swap_b.finish();

    let mut legacy_swap_min = Duration::MAX;
    let mut engine_swap_min = Duration::MAX;
    for i in 0..iters {
        let buf = if i % 2 == 0 { &swap_a_buf } else { &swap_b_buf };
        let t0 = Instant::now();
        legacy.apply_advance_and_draw(buf);
        legacy_swap_min = legacy_swap_min.min(t0.elapsed());

        let t0 = Instant::now();
        engine.apply_command_buffer(buf).expect("engine swap");
        engine.advance(1.0 / 60.0);
        engine.draw(&mut engine_renderer, &mut engine_factory);
        engine_swap_min = engine_swap_min.min(t0.elapsed());
    }
    println!(
        "2-row swap:   mechanical_port = {:>22} | nux-engine = {:>22} | speedup = {:.1}x",
        fmt_us(legacy_swap_min),
        fmt_us(engine_swap_min),
        legacy_swap_min.as_secs_f64() / engine_swap_min.as_secs_f64().max(1e-9)
    );

    // 3. +1 row append & drop 1 row (full frame including draw)
    let mut add_b = NxcbBuilder::new();
    let extra_row = append_compiled_row(
        &mut add_b,
        &mut next_id,
        list_id,
        Some(EngineRef::Id(last)),
        rows,
    );
    let add_buf = add_b.finish();

    let mut drop_b = NxcbBuilder::new();
    drop_b.drop_element(EngineRef::Id(extra_row));
    let drop_buf = drop_b.finish();

    let t0 = Instant::now();
    legacy.apply_advance_and_draw(&add_buf);
    let legacy_add = t0.elapsed();
    let t0 = Instant::now();
    engine.apply_command_buffer(&add_buf).expect("engine add");
    engine.advance(1.0 / 60.0);
    engine.draw(&mut engine_renderer, &mut engine_factory);
    let engine_add = t0.elapsed();
    println!(
        "+1 row:       mechanical_port = {:>22} | nux-engine = {:>22} | speedup = {:.1}x",
        fmt_us(legacy_add),
        fmt_us(engine_add),
        legacy_add.as_secs_f64() / engine_add.as_secs_f64().max(1e-9)
    );

    let t0 = Instant::now();
    legacy.apply_advance_and_draw(&drop_buf);
    let legacy_drop = t0.elapsed();
    let t0 = Instant::now();
    engine.apply_command_buffer(&drop_buf).expect("engine drop");
    engine.advance(1.0 / 60.0);
    engine.draw(&mut engine_renderer, &mut engine_factory);
    let engine_drop = t0.elapsed();
    println!(
        "Drop 1 row:   mechanical_port = {:>22} | nux-engine = {:>22} | speedup = {:.1}x",
        fmt_us(legacy_drop),
        fmt_us(engine_drop),
        legacy_drop.as_secs_f64() / engine_drop.as_secs_f64().max(1e-9)
    );

    // 4. Steady-state draw-only (1,000 shapes)
    let mut legacy_draw_min = Duration::MAX;
    let mut engine_draw_min = Duration::MAX;
    for _ in 0..iters {
        let t0 = Instant::now();
        legacy.draw_only();
        legacy_draw_min = legacy_draw_min.min(t0.elapsed());

        let t0 = Instant::now();
        engine.draw(&mut engine_renderer, &mut engine_factory);
        engine_draw_min = engine_draw_min.min(t0.elapsed());
    }
    println!(
        "Draw (1k):    mechanical_port = {:>22} | nux-engine = {:>22} | speedup = {:.1}x",
        fmt_us(legacy_draw_min),
        fmt_us(engine_draw_min),
        legacy_draw_min.as_secs_f64() / engine_draw_min.as_secs_f64().max(1e-9)
    );

    // 5. Idle frame (advance only, settled tree)
    let mut legacy_idle_min = Duration::MAX;
    let mut engine_idle_min = Duration::MAX;
    for _ in 0..iters {
        let t0 = Instant::now();
        legacy.advance_idle();
        legacy_idle_min = legacy_idle_min.min(t0.elapsed());

        let t0 = Instant::now();
        let stats = engine.advance(1.0 / 60.0);
        debug_assert_eq!(stats.transforms_updated, 0);
        engine_idle_min = engine_idle_min.min(t0.elapsed());
    }
    println!(
        "Idle advance: mechanical_port = {:>22} | nux-engine = {:>22} | speedup = {:.1}x",
        fmt_us(legacy_idle_min),
        fmt_us(engine_idle_min),
        legacy_idle_min.as_secs_f64() / engine_idle_min.as_secs_f64().max(1e-9)
    );
}
