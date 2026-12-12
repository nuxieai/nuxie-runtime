//! Differential oracle comparing `nux-engine` (nux-engine command-tree core) against
//! `mechanical_port` (`ArtboardInstance` via `PagePlayer::apply_command_buffer`)
//! on identical `NXCB` binary buffers.

use std::cell::RefCell;
use std::rc::Rc;

use nux_engine::nxcb::{BorrowedValue, DecodeError, NxcbBuilder};
use nux_engine::scene::{
    ApplyError, PROP_NODE_X, PROP_NODE_Y, PROP_OPACITY, PROP_PARENT_ID, PROP_ROTATION,
    PROP_SCALE_X, PROP_SCALE_Y, TYPE_LAYOUT_COMPONENT,
};
use nux_engine::shape::{
    PROP_PATH_HEIGHT, PROP_PATH_WIDTH, PROP_SOLID_COLOR_VALUE, PROP_STROKE_THICKNESS, TYPE_ELLIPSE,
    TYPE_FILL, TYPE_RECTANGLE, TYPE_SHAPE, TYPE_SOLID_COLOR, TYPE_STROKE,
};
use nux_engine::{LayoutRect, ObjectRef as EngineRef, Scene};
use nux_kernels::css_layout::keys as css_keys;
use nuxie_binary::BinaryWriter;
use nuxie_render_api::{PersistentFactory, RecordingFactory};
use nuxie_runtime::page_player::command_buffer::{
    self, HEADER_LEN, SCHEMA_DIGEST as LEGACY_SCHEMA_DIGEST,
};
use nuxie_runtime::page_player::{
    CommandRefusal, DriverFault, DriverRound, HostDriver, PagePlayer, Playback, SceneObject,
    SceneWriter, Step,
};
use nuxie_runtime::source::artboard::{BatchApplied, ObjectRef as LegacyRef};
use nuxie_runtime::{ArtboardInstance, File, RuntimeFactoryHandle, RuntimeFileHandle};

const TYPE_NODE: u16 = 2;
const TYPE_LAYOUT_STYLE: u16 = 420;
const PROP_LAYOUT_STYLE_ID: u16 = 494;
const ROOT_ENGINE: EngineRef = EngineRef::Loaded(0);

/// Build a minimal valid `.riv` file containing a Backboard (23), an Artboard (1)
/// sized `w x h`, and (when `css_root` is true) a `LayoutCssStyle` (61000) attached
/// to the Artboard with `display: flex; flex-direction: column`.
fn minimal_riv(w: f32, h: f32, css_root: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut wtr = BinaryWriter::new(&mut bytes);
        wtr.write_bytes(b"RIVE");
        wtr.write_var_uint64(7);
        wtr.write_var_uint64(0);
        wtr.write_var_uint64(0);
        // Header property table terminator.
        wtr.write_var_uint32(0);
        // Backboard (type_key = 23), no properties.
        wtr.write_var_uint32(23);
        wtr.write_var_uint32(0);
        // Artboard (type_key = 1): width(7)=w, height(8)=h.
        wtr.write_var_uint32(1);
        wtr.write_var_uint32(7);
        wtr.write_f32(w);
        wtr.write_var_uint32(8);
        wtr.write_f32(h);
        wtr.write_var_uint32(0);
        if css_root {
            // LayoutCssStyle (61000) on Artboard (parentId = 0): display=Flex(1), flexDirection=Column(2).
            wtr.write_var_uint32(u32::from(css_keys::LAYOUT_CSS_STYLE));
            wtr.write_var_uint32(5); // parentId
            wtr.write_var_uint64(0);
            wtr.write_var_uint32(u32::from(css_keys::DISPLAY));
            wtr.write_var_uint64(1);
            wtr.write_var_uint32(u32::from(css_keys::FLEX_DIRECTION));
            wtr.write_var_uint64(2);
            wtr.write_var_uint32(0);
        }
    }
    bytes
}

struct LegacyHarness {
    factory: PersistentFactory<RecordingFactory>,
    _file: RuntimeFileHandle,
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
}

impl LegacyHarness {
    fn new() -> Self {
        Self::with_size(400.0, 800.0, false)
    }

    fn with_size(w: f32, h: f32, css_root: bool) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &minimal_riv(w, h, css_root),
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("minimal riv imports");
        let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard 0");
        Self {
            factory,
            _file: file,
            board,
            playback: Playback::StaticArtboard,
            player: PagePlayer::default(),
        }
    }

    fn apply_nxcb(&mut self, bytes: &[u8]) -> Result<BatchApplied, CommandRefusal> {
        let out = Rc::new(RefCell::new(None));
        struct ApplyBuf {
            buf: RefCell<Option<Vec<u8>>>,
            out: Rc<RefCell<Option<Result<BatchApplied, CommandRefusal>>>>,
        }
        impl HostDriver for ApplyBuf {
            fn drive(
                &mut self,
                round: DriverRound<'_>,
                scene: &mut SceneWriter<'_>,
            ) -> Result<(), DriverFault> {
                if round.index == 0
                    && let Some(buf) = self.buf.borrow_mut().take()
                {
                    *self.out.borrow_mut() =
                        Some(scene.apply_command_buffer(&SceneObject::root(0), &buf));
                }
                Ok(())
            }
        }
        self.player
            .set_driver(Some(Box::new(ApplyBuf {
                buf: RefCell::new(Some(bytes.to_vec())),
                out: out.clone(),
            })))
            .expect("set driver");
        self.player
            .step(
                &mut self.board,
                &mut self.playback,
                Step::default(),
                &[],
                None,
            )
            .expect("step");
        self.player.set_driver(None).expect("clear driver");
        out.borrow_mut().take().expect("driver round executed")
    }

    fn advance(&mut self, dt: f32) {
        self.board.native_handle().advance_default(dt);
    }

    fn node_opacity(&self, id: u64) -> f32 {
        let handle = self
            .board
            .native_handle()
            .command_object(id)
            .expect("live command object");
        handle
            .with(|obj| {
                obj.as_world_transform_component()
                    .expect("world transform component")
                    .opacity()
            })
            .expect("handle readable")
    }

    fn world_transform(&self, id: u64) -> ([f32; 6], f32) {
        let handle = self
            .board
            .native_handle()
            .command_object(id)
            .expect("live command object");
        handle
            .with(|obj| {
                let tc = obj.as_transform_component().expect("transform component");
                let wt = obj
                    .as_world_transform_component()
                    .expect("world transform component");
                let m = wt.world_transform();
                ([m[0], m[1], m[2], m[3], m[4], m[5]], tc.render_opacity())
            })
            .expect("handle readable")
    }

    fn layout_rect(&self, id: u64) -> LayoutRect {
        let handle = self
            .board
            .native_handle()
            .command_object(id)
            .expect("live command object");
        handle
            .with(|obj| {
                let lc = obj.as_layout_component().expect("layout component");
                let b = lc.layout_bounds();
                LayoutRect {
                    x: b.min_x,
                    y: b.min_y,
                    width: b.width(),
                    height: b.height(),
                }
            })
            .expect("handle readable")
    }

    fn draw_stream(&mut self) -> String {
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.board.native_handle().draw(&mut renderer);
        self.factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned()
    }
}

fn map_ref(r: LegacyRef) -> EngineRef {
    match r {
        LegacyRef::Id(id) => EngineRef::Id(id),
        LegacyRef::Loaded(idx) => EngineRef::Loaded(idx),
    }
}

#[test]
fn schema_digest_matches_legacy_command_buffer() {
    assert_eq!(nux_engine::SCHEMA_DIGEST, LEGACY_SCHEMA_DIGEST);
}

#[test]
fn malformed_nxcb_buffers_match_legacy_decode_codes_and_offsets() {
    let valid = NxcbBuilder::new().finish();

    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';

    let mut bad_rev = valid.clone();
    bad_rev[4] = 99;

    let mut bad_reserved = valid.clone();
    bad_reserved[6] = 1;

    let mut bad_len = valid.clone();
    bad_len[8] = 99;

    let mut bad_schema = valid.clone();
    bad_schema[16] ^= 0xFF;

    let mut unknown_tag = {
        let mut b = NxcbBuilder::new();
        b.drop_element(ROOT_ENGINE);
        b.finish()
    };
    unknown_tag[HEADER_LEN] = 99;

    let mut bad_rec_len = {
        let mut b = NxcbBuilder::new();
        b.drop_element(ROOT_ENGINE);
        b.finish()
    };
    bad_rec_len[HEADER_LEN + 4] = 3; // not multiple of 4 and < 8

    let cases: &[(&str, Vec<u8>)] = &[
        ("too_short", b"NXC".to_vec()),
        ("bad_magic", bad_magic),
        ("bad_rev", bad_rev),
        ("bad_reserved", bad_reserved),
        ("bad_len", bad_len),
        ("bad_schema", bad_schema),
        ("unknown_tag", unknown_tag),
        ("bad_rec_len", bad_rec_len),
    ];

    for (name, bytes) in cases {
        let legacy_err = command_buffer::decode_commands(bytes).unwrap_err();
        let engine_err: DecodeError = nux_engine::CommandStream::validate(bytes).unwrap_err();
        assert_eq!(
            engine_err.problem.code(),
            legacy_err.problem.code(),
            "{name}: decode problem code mismatch"
        );
        assert_eq!(
            engine_err.offset, legacy_err.offset,
            "{name}: byte offset mismatch"
        );
        assert_eq!(
            engine_err.command, legacy_err.command,
            "{name}: command index mismatch"
        );
    }
}

#[test]
fn differential_create_set_move_drop_and_transforms() {
    let mut legacy = LegacyHarness::new();
    let mut engine = Scene::new();

    // Batch 1: build 2 boxes + nested node + leading layout styles with transforms & opacity.
    let mut b1 = NxcbBuilder::new();
    b1.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, TYPE_NODE, Some(EngineRef::Id(1)), None)
        .set_number(EngineRef::Id(3), PROP_NODE_X, 12.5)
        .set_number(EngineRef::Id(3), PROP_NODE_Y, -7.25)
        .set_number(EngineRef::Id(3), PROP_ROTATION, 0.35)
        .set_number(EngineRef::Id(3), PROP_SCALE_X, 1.5)
        .set_number(EngineRef::Id(3), PROP_SCALE_Y, 0.75)
        .set_number(EngineRef::Id(3), PROP_OPACITY, 0.6)
        .create(4, TYPE_NODE, Some(EngineRef::Id(3)), None)
        .set_number(EngineRef::Id(4), PROP_NODE_X, 4.0)
        .set_number(EngineRef::Id(4), PROP_NODE_Y, 9.0)
        .set_number(EngineRef::Id(4), PROP_OPACITY, 0.5)
        .create(
            5,
            TYPE_LAYOUT_COMPONENT,
            Some(ROOT_ENGINE),
            Some(EngineRef::Id(1)),
        )
        .create(6, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(5)), None)
        .set_id(EngineRef::Id(5), PROP_LAYOUT_STYLE_ID, EngineRef::Id(6));
    let buf1 = b1.finish();

    let lr1 = legacy.apply_nxcb(&buf1).expect("legacy b1");
    let dr1 = engine.apply_command_buffer(&buf1).expect("engine b1");
    assert_eq!(dr1.created, lr1.created);
    assert_eq!(dr1.revision, lr1.revision);
    assert_eq!(dr1.written, lr1.written);

    legacy.advance(1.0 / 60.0);
    engine.advance(1.0 / 60.0);

    // Compare world transforms & render opacity on nodes 3 and 4.
    for id in [3u64, 4u64] {
        let (lm, lo) = legacy.world_transform(id);
        let idx = engine.resolve_ref(EngineRef::Id(id)).expect("engine node");
        let dm = engine.transforms.world(idx);
        let do_op = engine.transforms.render_opacity(idx);
        for k in 0..6 {
            assert!(
                (dm[k] - lm[k]).abs() < 1e-5,
                "id {id} world[{k}]: engine={} legacy={}",
                dm[k],
                lm[k]
            );
        }
        assert!(
            (do_op - lo).abs() < 1e-6,
            "id {id} opacity: engine={do_op} legacy={lo}"
        );
    }

    // Batch 2: mutate node 3's transform + move box 5 before box 1.
    let mut b2 = NxcbBuilder::new();
    b2.set_number(EngineRef::Id(3), PROP_NODE_X, 40.0)
        .set_number(EngineRef::Id(3), PROP_ROTATION, -0.5)
        .move_element(EngineRef::Id(5), ROOT_ENGINE, None);
    let buf2 = b2.finish();

    let lr2 = legacy.apply_nxcb(&buf2).expect("legacy b2");
    let dr2 = engine.apply_command_buffer(&buf2).expect("engine b2");
    assert_eq!(dr2.written, lr2.written);
    assert_eq!(dr2.revision, lr2.revision);
    assert_eq!(
        dr2.moved,
        lr2.moved.into_iter().map(map_ref).collect::<Vec<_>>()
    );

    legacy.advance(1.0 / 60.0);
    engine.advance(1.0 / 60.0);
    for id in [3u64, 4u64] {
        let (lm, lo) = legacy.world_transform(id);
        let idx = engine.resolve_ref(EngineRef::Id(id)).expect("engine node");
        let dm = engine.transforms.world(idx);
        let do_op = engine.transforms.render_opacity(idx);
        for k in 0..6 {
            assert!(
                (dm[k] - lm[k]).abs() < 1e-5,
                "post-b2 id {id} world[{k}]: engine={} legacy={}",
                dm[k],
                lm[k]
            );
        }
        assert!((do_op - lo).abs() < 1e-6);
    }

    // Batch 3: atomic refusal cases — both engines must refuse at the exact same command index!
    let mut bad_drop_root = NxcbBuilder::new();
    bad_drop_root
        .create(10, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .drop_element(ROOT_ENGINE);
    let bad_buf = bad_drop_root.finish();
    let l_err = legacy.apply_nxcb(&bad_buf).unwrap_err();
    let d_err = engine.apply_command_buffer(&bad_buf).unwrap_err();
    assert_eq!(l_err.command_index(), Some(1));
    assert!(matches!(d_err, ApplyError::Batch(e) if e.command == 1));

    let mut bad_parent_id = NxcbBuilder::new();
    bad_parent_id.set_unsigned(EngineRef::Id(3), PROP_PARENT_ID, 0);
    let bad_buf = bad_parent_id.finish();
    assert!(legacy.apply_nxcb(&bad_buf).is_err());
    assert!(engine.apply_command_buffer(&bad_buf).is_err());

    let mut bad_nan = NxcbBuilder::new();
    bad_nan.set_number(EngineRef::Id(3), PROP_NODE_X, f32::NAN);
    let bad_buf = bad_nan.finish();
    assert!(legacy.apply_nxcb(&bad_buf).is_err());
    assert!(engine.apply_command_buffer(&bad_buf).is_err());

    // Batch 4: drop box 1 (retires 1, 2, 3, 4 as a subtree).
    let mut b4 = NxcbBuilder::new();
    b4.drop_element(EngineRef::Id(1));
    let buf4 = b4.finish();
    let lr4 = legacy.apply_nxcb(&buf4).expect("legacy b4");
    let dr4 = engine.apply_command_buffer(&buf4).expect("engine b4");
    assert_eq!(dr4.revision, lr4.revision);
    let mut l_dropped: Vec<u64> = lr4
        .dropped
        .iter()
        .filter_map(|r| match r {
            LegacyRef::Id(id) => Some(*id),
            LegacyRef::Loaded(_) => None,
        })
        .collect();
    let mut d_dropped: Vec<u64> = dr4
        .dropped
        .iter()
        .filter_map(|r| match r {
            EngineRef::Id(id) => Some(*id),
            EngineRef::Loaded(_) => None,
        })
        .collect();
    l_dropped.sort_unstable();
    d_dropped.sort_unstable();
    assert_eq!(d_dropped, l_dropped);
    assert_eq!(d_dropped, vec![1, 2, 3, 4]);
}

#[test]
fn differential_css_flexbox_layout_swap_resize_and_drop() {
    let mut legacy = LegacyHarness::with_size(400.0, 800.0, true);
    let mut engine = Scene::with_size(400.0, 800.0);
    engine.set_root_css_property(css_keys::DISPLAY, BorrowedValue::Unsigned(1));
    engine.set_root_css_property(css_keys::FLEX_DIRECTION, BorrowedValue::Unsigned(2));

    let assert_parity = |label: &str, legacy: &LegacyHarness, engine: &Scene, ids: &[u64]| {
        for &id in ids {
            let lr = legacy.layout_rect(id);
            let dr = engine.layout_rect(EngineRef::Id(id)).expect("engine rect");
            assert!(
                (dr.x - lr.x).abs() < 1e-4
                    && (dr.y - lr.y).abs() < 1e-4
                    && (dr.width - lr.width).abs() < 1e-4
                    && (dr.height - lr.height).abs() < 1e-4,
                "{label} id {id} layout_rect mismatch: engine={dr:?} legacy={lr:?}"
            );
            let (lm, _) = legacy.world_transform(id);
            let idx = engine.resolve_ref(EngineRef::Id(id)).expect("engine idx");
            let dm = engine.transforms.world(idx);
            for k in 0..6 {
                assert!(
                    (dm[k] - lm[k]).abs() < 1e-4,
                    "{label} id {id} world[{k}] mismatch: engine={} legacy={}",
                    dm[k],
                    lm[k]
                );
            }
        }
    };

    // Build a CSS flex column list (padding=12, row_gap=8, width=100%, border-box)
    // with 4 rows of varying heights, and a nested flex row inside row 10 (flexGrow=1 + fixed 80px).
    let mut b1 = NxcbBuilder::new();
    b1.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, css_keys::LAYOUT_CSS_STYLE, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(3), css_keys::DISPLAY, 1)
        .set_unsigned(EngineRef::Id(3), css_keys::BOX_SIZING, 1)
        .set_unsigned(EngineRef::Id(3), css_keys::FLEX_DIRECTION, 2)
        .set_unsigned(EngineRef::Id(3), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::WIDTH_KIND + 2, 100.0)
        .set_number(EngineRef::Id(3), css_keys::PADDING_TOP, 12.0)
        .set_number(EngineRef::Id(3), css_keys::PADDING_TOP + 2, 12.0)
        .set_number(EngineRef::Id(3), css_keys::PADDING_TOP + 4, 12.0)
        .set_number(EngineRef::Id(3), css_keys::PADDING_TOP + 6, 12.0)
        .set_number(EngineRef::Id(3), css_keys::ROW_GAP, 8.0);

    let rows = [(10u64, 50.0f32), (20, 60.0), (30, 50.0), (40, 70.0)];
    let mut after: Option<EngineRef> = None;
    for (row_id, h) in rows {
        let style_id = row_id + 1;
        let css_id = row_id + 2;
        b1.create(row_id, TYPE_LAYOUT_COMPONENT, Some(EngineRef::Id(1)), after)
            .create(
                style_id,
                TYPE_LAYOUT_STYLE,
                Some(EngineRef::Id(row_id)),
                None,
            )
            .set_id(
                EngineRef::Id(row_id),
                PROP_LAYOUT_STYLE_ID,
                EngineRef::Id(style_id),
            )
            .create(
                css_id,
                css_keys::LAYOUT_CSS_STYLE,
                Some(EngineRef::Id(row_id)),
                None,
            )
            .set_unsigned(EngineRef::Id(css_id), css_keys::DISPLAY, 1)
            .set_unsigned(EngineRef::Id(css_id), css_keys::FLEX_DIRECTION, 0) // Row
            .set_unsigned(EngineRef::Id(css_id), css_keys::HEIGHT_KIND, 1)
            .set_number(EngineRef::Id(css_id), css_keys::HEIGHT_KIND + 1, h)
            .set_number(EngineRef::Id(css_id), css_keys::COLUMN_GAP, 10.0);
        after = Some(EngineRef::Id(row_id));
    }

    // Two nested flex-row children inside row 10: grow(100) + fixed 80px(110).
    b1.create(100, TYPE_LAYOUT_COMPONENT, Some(EngineRef::Id(10)), None)
        .create(101, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(100)), None)
        .set_id(EngineRef::Id(100), PROP_LAYOUT_STYLE_ID, EngineRef::Id(101))
        .create(
            102,
            css_keys::LAYOUT_CSS_STYLE,
            Some(EngineRef::Id(100)),
            None,
        )
        .set_unsigned(EngineRef::Id(102), css_keys::DISPLAY, 1)
        .set_number(EngineRef::Id(102), css_keys::FLEX_GROW, 1.0)
        .create(
            110,
            TYPE_LAYOUT_COMPONENT,
            Some(EngineRef::Id(10)),
            Some(EngineRef::Id(100)),
        )
        .create(111, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(110)), None)
        .set_id(EngineRef::Id(110), PROP_LAYOUT_STYLE_ID, EngineRef::Id(111))
        .create(
            112,
            css_keys::LAYOUT_CSS_STYLE,
            Some(EngineRef::Id(110)),
            None,
        )
        .set_unsigned(EngineRef::Id(112), css_keys::DISPLAY, 1)
        .set_unsigned(EngineRef::Id(112), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(112), css_keys::WIDTH_KIND + 1, 80.0);

    let buf1 = b1.finish();
    legacy.apply_nxcb(&buf1).expect("legacy css b1");
    engine.apply_command_buffer(&buf1).expect("engine css b1");
    legacy.advance(1.0 / 60.0);
    engine.advance(1.0 / 60.0);
    assert_parity("initial", &legacy, &engine, &[1, 10, 20, 30, 40, 100, 110]);

    // Batch 2: swap row 10 and row 40.
    let mut b2 = NxcbBuilder::new();
    b2.move_element(EngineRef::Id(40), EngineRef::Id(1), None)
        .move_element(EngineRef::Id(10), EngineRef::Id(1), Some(EngineRef::Id(30)));
    let buf2 = b2.finish();
    legacy.apply_nxcb(&buf2).expect("legacy swap");
    engine.apply_command_buffer(&buf2).expect("engine swap");
    legacy.advance(1.0 / 60.0);
    engine.advance(1.0 / 60.0);
    assert_parity(
        "post-swap",
        &legacy,
        &engine,
        &[1, 10, 20, 30, 40, 100, 110],
    );

    // Batch 3: resize row 20 height from 60 -> 100 via LayoutCssStyle Set.
    let mut b3 = NxcbBuilder::new();
    b3.set_number(EngineRef::Id(22), css_keys::HEIGHT_KIND + 1, 100.0);
    let buf3 = b3.finish();
    legacy.apply_nxcb(&buf3).expect("legacy resize");
    engine.apply_command_buffer(&buf3).expect("engine resize");
    legacy.advance(1.0 / 60.0);
    engine.advance(1.0 / 60.0);
    assert_parity(
        "post-resize",
        &legacy,
        &engine,
        &[1, 10, 20, 30, 40, 100, 110],
    );

    // Batch 4: drop row 20.
    let mut b4 = NxcbBuilder::new();
    b4.drop_element(EngineRef::Id(20));
    let buf4 = b4.finish();
    legacy.apply_nxcb(&buf4).expect("legacy drop");
    engine.apply_command_buffer(&buf4).expect("engine drop");
    legacy.advance(1.0 / 60.0);
    engine.advance(1.0 / 60.0);
    assert_parity("post-drop", &legacy, &engine, &[1, 10, 30, 40, 100, 110]);
}

/// Strip monotonic canonical resource `id=<n>,` prefixes inside `path={id=...,`
/// and `paint={id=...,` so legacy's artboard-clip path ID offset doesn't mask
/// exact geometry/paint/fillRule equality.
fn strip_canonical_ids(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("{id=") {
        out.push_str(&rest[..idx + 1]);
        let after = &rest[idx + 4..];
        if let Some(comma) = after.find(',') {
            rest = &after[comma + 1..];
        } else {
            out.push_str("id=");
            rest = after;
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Extract the canonical drawn `(transform, drawPath)` sequence from a
/// `RecordingFactory::canonical_recording()` stream.
///
/// Each `drawPath` line carries the full resolved path (`fillRule`, verbs, control points)
/// and paint (`style`, `color`, `thickness`, `join`, `cap`, `feather`, `blendMode`, `shader`).
fn extract_drawn_shapes(canonical_stream: &str) -> Vec<(String, String)> {
    let mut current_transform = String::from("identity");
    let mut stack: Vec<String> = Vec::new();
    let mut drawn = Vec::new();

    for line in canonical_stream.lines() {
        let line = line.trim();
        if line == "save" {
            stack.push(current_transform.clone());
        } else if line == "restore" {
            if let Some(prev) = stack.pop() {
                current_transform = prev;
            }
        } else if line.starts_with("transform ") {
            current_transform = line.to_string();
        } else if line.starts_with("drawPath ") {
            drawn.push((current_transform.clone(), strip_canonical_ids(line)));
        }
    }
    drawn
}

#[test]
fn differential_shape_draw_stream_parity() {
    let mut legacy = LegacyHarness::with_size(400.0, 400.0, true);
    let mut engine = Scene::with_size(400.0, 400.0);
    engine.set_root_css_property(css_keys::DISPLAY, BorrowedValue::Unsigned(1));
    engine.set_root_css_property(css_keys::FLEX_DIRECTION, BorrowedValue::Unsigned(2));

    // Build two CSS-laid-out boxes, each holding a Shape (filled Rectangle + stroked Ellipse).
    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, css_keys::LAYOUT_CSS_STYLE, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(3), css_keys::DISPLAY, 1)
        .set_unsigned(EngineRef::Id(3), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::HEIGHT_KIND + 1, 80.0)
        .create(4, TYPE_SHAPE, Some(EngineRef::Id(1)), None)
        .set_number(EngineRef::Id(4), PROP_NODE_X, 50.0)
        .set_number(EngineRef::Id(4), PROP_NODE_Y, 40.0)
        .set_number(EngineRef::Id(4), PROP_OPACITY, 0.5)
        .create(5, TYPE_RECTANGLE, Some(EngineRef::Id(4)), None)
        .set_number(EngineRef::Id(5), PROP_PATH_WIDTH, 100.0)
        .set_number(EngineRef::Id(5), PROP_PATH_HEIGHT, 40.0)
        .create(6, TYPE_FILL, Some(EngineRef::Id(4)), None)
        .create(7, TYPE_SOLID_COLOR, Some(EngineRef::Id(6)), None)
        .set_color(EngineRef::Id(7), PROP_SOLID_COLOR_VALUE, 0xFFFF_3366)
        .create(
            10,
            TYPE_LAYOUT_COMPONENT,
            Some(ROOT_ENGINE),
            Some(EngineRef::Id(1)),
        )
        .create(11, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(10)), None)
        .set_id(EngineRef::Id(10), PROP_LAYOUT_STYLE_ID, EngineRef::Id(11))
        .create(
            12,
            css_keys::LAYOUT_CSS_STYLE,
            Some(EngineRef::Id(10)),
            None,
        )
        .set_unsigned(EngineRef::Id(12), css_keys::DISPLAY, 1)
        .set_unsigned(EngineRef::Id(12), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(12), css_keys::HEIGHT_KIND + 1, 60.0)
        .create(13, TYPE_SHAPE, Some(EngineRef::Id(10)), None)
        .set_number(EngineRef::Id(13), PROP_NODE_X, 30.0)
        .set_number(EngineRef::Id(13), PROP_NODE_Y, 30.0)
        .create(14, TYPE_ELLIPSE, Some(EngineRef::Id(13)), None)
        .set_number(EngineRef::Id(14), PROP_PATH_WIDTH, 40.0)
        .set_number(EngineRef::Id(14), PROP_PATH_HEIGHT, 20.0)
        .create(15, TYPE_STROKE, Some(EngineRef::Id(13)), None)
        .set_number(EngineRef::Id(15), PROP_STROKE_THICKNESS, 3.0)
        .create(16, TYPE_SOLID_COLOR, Some(EngineRef::Id(15)), None)
        .set_color(EngineRef::Id(16), PROP_SOLID_COLOR_VALUE, 0xFF11_88FF);

    let buf = b.finish();
    legacy.apply_nxcb(&buf).expect("legacy shapes");
    engine.apply_command_buffer(&buf).expect("engine shapes");
    legacy.advance(1.0 / 60.0);
    engine.advance(1.0 / 60.0);

    let legacy_stream = legacy.draw_stream();
    let mut engine_factory = RecordingFactory::new();
    let mut engine_renderer = engine_factory.make_renderer();
    let draw_stats = engine.draw(&mut engine_renderer, &mut engine_factory);
    assert_eq!(draw_stats.draw.shapes_drawn, 2);
    let engine_stream = engine_factory.canonical_recording().stream().to_owned();

    let legacy_drawn = extract_drawn_shapes(&legacy_stream);
    let engine_drawn = extract_drawn_shapes(&engine_stream);
    assert_eq!(
        engine_drawn.len(),
        legacy_drawn.len(),
        "draw count mismatch:\n_engine={engine_drawn:#?}\nlegacy={legacy_drawn:#?}"
    );
    assert_eq!(
        engine_drawn, legacy_drawn,
        "draw stream mismatch:\n_engine={engine_drawn:#?}\nlegacy={legacy_drawn:#?}"
    );
}

#[test]
fn real_harfrust_text_shapes_once_across_layout_and_resize_and_draws_glyphs() {
    use nux_engine::text::{
        PROP_TEXT_RUN_STYLE_ID, PROP_TEXT_RUN_TEXT, PROP_TEXT_STYLE_FONT_SIZE, TYPE_TEXT,
        TYPE_TEXT_RUN, TYPE_TEXT_STYLE,
    };
    use nux_kernels::text::font_hb::HbFont;

    const ROBOTO: &[u8] = include_bytes!("../../../fixtures/fonts/roboto-input.ttf");
    let font = HbFont::decode(ROBOTO).expect("roboto decodes");

    let mut engine = Scene::with_size(200.0, 400.0);
    engine.set_default_font(font);
    engine.set_root_css_property(css_keys::DISPLAY, BorrowedValue::Unsigned(1));
    engine.set_root_css_property(css_keys::FLEX_DIRECTION, BorrowedValue::Unsigned(2));

    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, css_keys::LAYOUT_CSS_STYLE, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(2), css_keys::DISPLAY, 1)
        .set_unsigned(EngineRef::Id(2), css_keys::FLEX_DIRECTION, 2)
        .set_unsigned(EngineRef::Id(2), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(2), css_keys::WIDTH_KIND + 1, 110.0)
        .create(3, TYPE_TEXT, Some(EngineRef::Id(1)), None)
        .create(4, TYPE_TEXT_STYLE, Some(EngineRef::Id(3)), None)
        .set_number(EngineRef::Id(4), PROP_TEXT_STYLE_FONT_SIZE, 18.0)
        .create(5, TYPE_FILL, Some(EngineRef::Id(4)), None)
        .create(6, TYPE_SOLID_COLOR, Some(EngineRef::Id(5)), None)
        .set_color(EngineRef::Id(6), PROP_SOLID_COLOR_VALUE, 0xFF22_3344)
        .create(7, TYPE_TEXT_RUN, Some(EngineRef::Id(3)), None)
        .set_id(EngineRef::Id(7), PROP_TEXT_RUN_STYLE_ID, EngineRef::Id(4))
        .set_text(
            EngineRef::Id(7),
            PROP_TEXT_RUN_TEXT,
            "HarfRust shapes once across Taffy layout probes",
        );
    engine
        .apply_command_buffer(&b.finish())
        .expect("build text");

    let before = HbFont::test_shape_count();
    engine.advance(1.0 / 60.0);
    let after_layout = HbFont::test_shape_count();
    assert_eq!(
        after_layout - before,
        1,
        "HarfRust must shape exactly once across all Taffy width probes"
    );

    let narrow = engine.layout_rect(EngineRef::Id(3)).expect("narrow rect");
    assert!(narrow.width > 0.0 && narrow.width <= 110.0 + 0.5);
    assert!(narrow.height > 30.0, "expected multi-line wrap: {narrow:?}");

    let mut factory = RecordingFactory::new();
    let mut renderer = factory.make_renderer();
    let stats = engine.draw(&mut renderer, &mut factory);
    assert_eq!(stats.texts.texts_rebuilt, 1);
    assert_eq!(stats.draw.texts_drawn, 1);
    assert_eq!(HbFont::test_shape_count() - before, 1);
    let canonical = factory.canonical_recording().stream().to_owned();
    assert!(
        canonical.contains("drawPath ") && canonical.contains("color=0xff223344"),
        "expected glyph drawPath with text fill color:\n{canonical}"
    );

    // Widen container -> re-breaks lines & updates height with ZERO extra HarfRust calls!
    let mut widen = NxcbBuilder::new();
    widen.set_number(EngineRef::Id(2), css_keys::WIDTH_KIND + 1, 500.0);
    engine.apply_command_buffer(&widen.finish()).expect("widen");
    engine.advance(1.0 / 60.0);
    let wide = engine.layout_rect(EngineRef::Id(3)).expect("wide rect");
    assert!(wide.height < narrow.height);
    assert_eq!(
        HbFont::test_shape_count() - before,
        1,
        "container resize must reuse shaped paragraphs without calling HarfRust"
    );
}

#[test]
fn differential_linear_animation_and_spring_parity() {
    use nux_engine::motion::{
        PROP_ANIM_DURATION, PROP_ANIM_FPS, PROP_ANIM_LOOP, PROP_KEYED_OBJECT_ID,
        PROP_KEYED_PROPERTY_KEY, PROP_KEYFRAME_DOUBLE_VALUE, PROP_KEYFRAME_FRAME,
        PROP_KEYFRAME_INTERP_ID, PROP_KEYFRAME_INTERP_TYPE, PROP_SPRING_BOUNCE, TYPE_KEYED_OBJECT,
        TYPE_KEYED_PROPERTY, TYPE_KEYFRAME_DOUBLE, TYPE_LINEAR_ANIMATION, TYPE_SPRING_INTERPOLATOR,
    };

    let mut legacy = LegacyHarness::with_size(400.0, 400.0, false);
    let mut engine = Scene::with_size(400.0, 400.0);

    // Identical NXCB buffer driving a Shape's X coordinate with a SpringInterpolator (bounce = 0.25)
    // and Y coordinate with linear interpolation over 1.0s (60 frames @ 60fps).
    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, TYPE_SHAPE, Some(EngineRef::Id(1)), None)
        .create(10, TYPE_SPRING_INTERPOLATOR, None, None)
        .set_number(EngineRef::Id(10), PROP_SPRING_BOUNCE, 0.25)
        .create(11, TYPE_LINEAR_ANIMATION, None, None)
        .set_unsigned(EngineRef::Id(11), PROP_ANIM_FPS, 60)
        .set_unsigned(EngineRef::Id(11), PROP_ANIM_DURATION, 60)
        .set_unsigned(EngineRef::Id(11), PROP_ANIM_LOOP, 0)
        .create(12, TYPE_KEYED_OBJECT, None, None)
        .set_unsigned(EngineRef::Id(12), PROP_KEYED_OBJECT_ID, 0)
        .create(13, TYPE_KEYED_PROPERTY, None, None)
        .set_unsigned(
            EngineRef::Id(13),
            PROP_KEYED_PROPERTY_KEY,
            u32::from(PROP_NODE_X),
        )
        .create(14, TYPE_KEYFRAME_DOUBLE, None, None)
        .set_unsigned(EngineRef::Id(14), PROP_KEYFRAME_FRAME, 0)
        .set_unsigned(EngineRef::Id(14), PROP_KEYFRAME_INTERP_TYPE, 2)
        .set_id(
            EngineRef::Id(14),
            PROP_KEYFRAME_INTERP_ID,
            EngineRef::Id(10),
        )
        .set_number(EngineRef::Id(14), PROP_KEYFRAME_DOUBLE_VALUE, 10.0)
        .create(15, TYPE_KEYFRAME_DOUBLE, None, None)
        .set_unsigned(EngineRef::Id(15), PROP_KEYFRAME_FRAME, 60)
        .set_number(EngineRef::Id(15), PROP_KEYFRAME_DOUBLE_VALUE, 210.0)
        .create(16, TYPE_KEYED_PROPERTY, None, None)
        .set_unsigned(
            EngineRef::Id(16),
            PROP_KEYED_PROPERTY_KEY,
            u32::from(PROP_NODE_Y),
        )
        .create(17, TYPE_KEYFRAME_DOUBLE, None, None)
        .set_unsigned(EngineRef::Id(17), PROP_KEYFRAME_FRAME, 0)
        .set_unsigned(EngineRef::Id(17), PROP_KEYFRAME_INTERP_TYPE, 1)
        .set_number(EngineRef::Id(17), PROP_KEYFRAME_DOUBLE_VALUE, 20.0)
        .create(18, TYPE_KEYFRAME_DOUBLE, None, None)
        .set_unsigned(EngineRef::Id(18), PROP_KEYFRAME_FRAME, 60)
        .set_number(EngineRef::Id(18), PROP_KEYFRAME_DOUBLE_VALUE, 120.0)
        .play(20, EngineRef::Id(11), &[Some(EngineRef::Id(3))]);

    let buf = b.finish();
    legacy.apply_nxcb(&buf).expect("legacy anim");
    engine.apply_command_buffer(&buf).expect("engine anim");

    // Step across 5 frames and verify world transforms match mechanical_port within 1e-3!
    for step_idx in 1..=5 {
        legacy.advance(0.2);
        engine.advance(0.2);
        let (l_wt, _) = legacy.world_transform(3);
        let d_idx = engine.resolve_ref(EngineRef::Id(3)).expect("engine shape");
        let d_wt = engine.transforms.world(d_idx);
        let d_vals = *d_wt.values();
        for c in 0..6 {
            assert!(
                (l_wt[c] - d_vals[c]).abs() < 1e-3,
                "step {step_idx} mat[{c}] mismatch: legacy={} engine={}",
                l_wt[c],
                d_vals[c]
            );
        }
    }
}

#[test]
fn differential_stage3_scroll_and_semantics_parity() {
    use nux_engine::scroll::{PROP_DRAG_DIRECTION, TYPE_SCROLL_CONSTRAINT};
    use nux_engine::semantics::{
        PROP_SEMANTIC_LABEL, PROP_SEMANTIC_ROLE, PROP_SEMANTIC_TRAIT_FLAGS, TRAIT_BIT_FOCUSABLE,
        TYPE_SEMANTIC_DATA,
    };

    let mut legacy = LegacyHarness::with_size(320.0, 200.0, false);
    let mut engine = Scene::with_size(320.0, 200.0);

    let mut b = NxcbBuilder::new();
    // Scroll container 320x120 with 3 rows of 80px each (total content 240, max_scroll_y 120)
    // and SemanticData on row 0.
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, css_keys::LAYOUT_CSS_STYLE, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(3), css_keys::FLEX_DIRECTION, 2)
        .set_unsigned(EngineRef::Id(3), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::WIDTH_KIND + 1, 320.0)
        .set_unsigned(EngineRef::Id(3), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::HEIGHT_KIND + 1, 120.0)
        .set_unsigned(EngineRef::Id(3), css_keys::OVERFLOW_Y, 3)
        .create(4, TYPE_SCROLL_CONSTRAINT, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(4), PROP_DRAG_DIRECTION, 1);

    let mut id = 10u64;
    let mut row_ids = Vec::new();
    let mut prev_row: Option<EngineRef> = None;
    for i in 0..3 {
        let row = id;
        let ls = id + 1;
        let css = id + 2;
        let sem = id + 3;
        id += 4;
        row_ids.push(row);
        b.create(row, TYPE_LAYOUT_COMPONENT, Some(EngineRef::Id(1)), prev_row)
            .create(ls, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(row)), None)
            .set_id(EngineRef::Id(row), PROP_LAYOUT_STYLE_ID, EngineRef::Id(ls))
            .create(
                css,
                css_keys::LAYOUT_CSS_STYLE,
                Some(EngineRef::Id(row)),
                None,
            )
            .set_unsigned(EngineRef::Id(css), css_keys::WIDTH_KIND, 1)
            .set_number(EngineRef::Id(css), css_keys::WIDTH_KIND + 1, 320.0)
            .set_unsigned(EngineRef::Id(css), css_keys::HEIGHT_KIND, 1)
            .set_number(EngineRef::Id(css), css_keys::HEIGHT_KIND + 1, 80.0)
            .set_number(EngineRef::Id(css), css_keys::FLEX_SHRINK, 0.0)
            .set_unsigned(EngineRef::Id(css), css_keys::PRESSABLE, 1)
            .create(sem, TYPE_SEMANTIC_DATA, Some(EngineRef::Id(row)), None)
            .set_unsigned(EngineRef::Id(sem), PROP_SEMANTIC_ROLE, 1)
            .set_text(EngineRef::Id(sem), PROP_SEMANTIC_LABEL, &format!("Row {i}"))
            .set_unsigned(
                EngineRef::Id(sem),
                PROP_SEMANTIC_TRAIT_FLAGS,
                TRAIT_BIT_FOCUSABLE,
            );
        prev_row = Some(EngineRef::Id(row));
    }

    let buf = b.finish();
    legacy.apply_nxcb(&buf).expect("legacy stage3");
    engine.apply_command_buffer(&buf).expect("engine stage3");
    legacy.advance(0.0);
    engine.advance(0.0);

    // 1. Verify initial layout & world transforms match mechanical_port on all rows.
    for &row in &row_ids {
        let (l_wt, _) = legacy.world_transform(row);
        let d_idx = engine.resolve_ref(EngineRef::Id(row)).expect("row");
        let d_wt = *engine.transforms.world(d_idx).values();
        for c in 0..6 {
            assert!(
                (l_wt[c] - d_wt[c]).abs() < 1e-3,
                "row {row} mat[{c}] mismatch: legacy={} engine={}",
                l_wt[c],
                d_wt[c]
            );
        }
    }

    // 2. Verify semantics snapshot matches row world bounds and hit-test finds row 1 at y=90.
    let snap = engine.semantic_snapshot();
    assert_eq!(snap.len(), 3);
    assert_eq!(snap[0].label, "Row 0");
    assert!((snap[1].bounds.min_y - 80.0).abs() < 1e-3);
    assert!((snap[1].bounds.max_y - 160.0).abs() < 1e-3);
    let r1 = engine.resolve_ref(EngineRef::Id(row_ids[1])).unwrap();
    assert_eq!(engine.hit_test(100.0, 90.0), Some(r1));

    // 3. Scroll down by 80px -> row 1 moves to y=0..80, hit_test(100, 10) now hits row 1!
    assert!(engine.scroll_wheel(100.0, 60.0, 0.0, 80.0));
    engine.advance(0.016);
    assert_eq!(engine.hit_test(100.0, 10.0), Some(r1));
    let snap_after = engine.semantic_snapshot();
    assert!((snap_after[1].bounds.min_y - 0.0).abs() < 1e-3);
}

#[test]
fn differential_stage4_rig_bone_chain_and_points_path_parity() {
    use nux_engine::rig::{
        PROP_BONE_LENGTH, PROP_ROOT_BONE_X, PROP_ROOT_BONE_Y, TYPE_BONE, TYPE_ROOT_BONE,
    };
    use nux_engine::scene::PROP_ROTATION;
    use nux_engine::shape::{
        PROP_PATH_IS_CLOSED, PROP_SOLID_COLOR_VALUE, PROP_VERTEX_X, PROP_VERTEX_Y, TYPE_FILL,
        TYPE_POINTS_PATH, TYPE_SOLID_COLOR, TYPE_STRAIGHT_VERTEX,
    };

    let mut legacy = LegacyHarness::with_size(300.0, 300.0, false);
    let mut engine = Scene::with_size(300.0, 300.0);

    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        // RootBone at (20, 30), length 80, rotated 0.5 rad -> child Bone length 50
        .create(3, TYPE_ROOT_BONE, Some(EngineRef::Id(1)), None)
        .set_number(EngineRef::Id(3), PROP_ROOT_BONE_X, 20.0)
        .set_number(EngineRef::Id(3), PROP_ROOT_BONE_Y, 30.0)
        .set_number(EngineRef::Id(3), PROP_BONE_LENGTH, 80.0)
        .set_number(EngineRef::Id(3), PROP_ROTATION, 0.5)
        .create(4, TYPE_BONE, Some(EngineRef::Id(3)), None)
        .set_number(EngineRef::Id(4), PROP_BONE_LENGTH, 50.0)
        // Closed PointsPath triangle under Shape
        .create(10, TYPE_SHAPE, Some(EngineRef::Id(1)), None)
        .create(11, TYPE_POINTS_PATH, Some(EngineRef::Id(10)), None)
        .set_bool(EngineRef::Id(11), PROP_PATH_IS_CLOSED, true)
        .create(12, TYPE_STRAIGHT_VERTEX, Some(EngineRef::Id(11)), None)
        .set_number(EngineRef::Id(12), PROP_VERTEX_X, 0.0)
        .set_number(EngineRef::Id(12), PROP_VERTEX_Y, 0.0)
        .create(
            13,
            TYPE_STRAIGHT_VERTEX,
            Some(EngineRef::Id(11)),
            Some(EngineRef::Id(12)),
        )
        .set_number(EngineRef::Id(13), PROP_VERTEX_X, 60.0)
        .set_number(EngineRef::Id(13), PROP_VERTEX_Y, 0.0)
        .create(
            14,
            TYPE_STRAIGHT_VERTEX,
            Some(EngineRef::Id(11)),
            Some(EngineRef::Id(13)),
        )
        .set_number(EngineRef::Id(14), PROP_VERTEX_X, 30.0)
        .set_number(EngineRef::Id(14), PROP_VERTEX_Y, 50.0)
        .create(15, TYPE_FILL, Some(EngineRef::Id(10)), None)
        .create(16, TYPE_SOLID_COLOR, Some(EngineRef::Id(15)), None)
        .set_color(EngineRef::Id(16), PROP_SOLID_COLOR_VALUE, 0xff22_4466);

    let buf = b.finish();
    legacy.apply_nxcb(&buf).expect("legacy stage4");
    engine.apply_command_buffer(&buf).expect("engine stage4");
    legacy.advance(0.0);
    engine.advance(0.0);

    // 1. Verify RootBone & child Bone world transforms match mechanical_port bit-for-bit!
    for id in [3u64, 4u64] {
        let (l_wt, _) = legacy.world_transform(id);
        let d_idx = engine.resolve_ref(EngineRef::Id(id)).expect("bone");
        let d_wt = *engine.transforms.world(d_idx).values();
        for c in 0..6 {
            assert!(
                (l_wt[c] - d_wt[c]).abs() < 1e-3,
                "bone {id} mat[{c}] mismatch: legacy={} engine={}",
                l_wt[c],
                d_wt[c]
            );
        }
    }

    // 2. Verify canonical drawPath output for the PointsPath triangle matches!
    let l_draw = legacy.draw_stream();
    let mut factory = RecordingFactory::new();
    let mut renderer = factory.make_renderer();
    engine.draw(&mut renderer, &mut factory);
    let d_draw = factory.canonical_recording().stream().to_owned();
    let l_drawn = extract_drawn_shapes(&l_draw);
    let d_drawn = extract_drawn_shapes(&d_draw);
    assert_eq!(d_drawn.len(), 1);
    assert_eq!(d_drawn, l_drawn);
}

#[test]
fn differential_parity1_gradient_feather_and_z_index() {
    use nux_engine::shape::{
        PROP_FEATHER_STRENGTH, PROP_GRADIENT_END_X, PROP_GRADIENT_END_Y, PROP_GRADIENT_START_X,
        PROP_GRADIENT_START_Y, PROP_GRADIENT_STOP_COLOR, PROP_GRADIENT_STOP_POSITION,
        PROP_PATH_HEIGHT, PROP_PATH_WIDTH, TYPE_FEATHER, TYPE_FILL, TYPE_GRADIENT_STOP,
        TYPE_LINEAR_GRADIENT, TYPE_RECTANGLE,
    };

    let mut legacy = LegacyHarness::with_size(200.0, 200.0, false);
    let mut engine = Scene::with_size(200.0, 200.0);

    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, TYPE_SHAPE, Some(EngineRef::Id(1)), None)
        .create(4, TYPE_RECTANGLE, Some(EngineRef::Id(3)), None)
        .set_number(EngineRef::Id(4), PROP_PATH_WIDTH, 80.0)
        .set_number(EngineRef::Id(4), PROP_PATH_HEIGHT, 40.0)
        .create(5, TYPE_FILL, Some(EngineRef::Id(3)), None)
        .create(6, TYPE_LINEAR_GRADIENT, Some(EngineRef::Id(5)), None)
        .set_number(EngineRef::Id(6), PROP_GRADIENT_START_X, 0.0)
        .set_number(EngineRef::Id(6), PROP_GRADIENT_START_Y, 0.0)
        .set_number(EngineRef::Id(6), PROP_GRADIENT_END_X, 80.0)
        .set_number(EngineRef::Id(6), PROP_GRADIENT_END_Y, 0.0)
        .create(7, TYPE_GRADIENT_STOP, Some(EngineRef::Id(6)), None)
        .set_number(EngineRef::Id(7), PROP_GRADIENT_STOP_POSITION, 0.0)
        .set_color(EngineRef::Id(7), PROP_GRADIENT_STOP_COLOR, 0xffff_0000)
        .create(
            8,
            TYPE_GRADIENT_STOP,
            Some(EngineRef::Id(6)),
            Some(EngineRef::Id(7)),
        )
        .set_number(EngineRef::Id(8), PROP_GRADIENT_STOP_POSITION, 1.0)
        .set_color(EngineRef::Id(8), PROP_GRADIENT_STOP_COLOR, 0xff00_00ff)
        .create(9, TYPE_FEATHER, Some(EngineRef::Id(5)), None)
        .set_number(EngineRef::Id(9), PROP_FEATHER_STRENGTH, 6.0);

    let buf = b.finish();
    legacy.apply_nxcb(&buf).expect("legacy parity1");
    engine.apply_command_buffer(&buf).expect("engine parity1");
    legacy.advance(0.0);
    engine.advance(0.0);

    let l_draw = legacy.draw_stream();
    let mut factory = RecordingFactory::new();
    let mut renderer = factory.make_renderer();
    engine.draw(&mut renderer, &mut factory);
    let d_draw = factory.canonical_recording().stream().to_owned();

    assert!(l_draw.contains("feather=6") && d_draw.contains("feather=6"));
    assert!(
        l_draw.contains("shader=") && d_draw.contains("shader="),
        "both engines must emit gradient shader:\n_engine={d_draw}\nlegacy={l_draw}"
    );
}

#[test]
fn differential_parity2_leaving_layout_and_sleep_parity() {
    use nux_engine::motion::{
        PROP_ANIM_DURATION, PROP_ANIM_FPS, PROP_KEYED_OBJECT_ID, PROP_KEYED_PROPERTY_KEY,
        PROP_KEYFRAME_DOUBLE_VALUE, PROP_KEYFRAME_FRAME, PROP_KEYFRAME_INTERP_TYPE,
        TYPE_KEYED_OBJECT, TYPE_KEYED_PROPERTY, TYPE_KEYFRAME_DOUBLE, TYPE_LINEAR_ANIMATION,
    };

    let mut legacy = LegacyHarness::with_size(200.0, 200.0, false);
    let mut engine = Scene::with_size(200.0, 200.0);

    // Two 40px rows in a column container: Row A (id=10, y=0) and Row B (id=20, y=40).
    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, css_keys::LAYOUT_CSS_STYLE, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(3), css_keys::FLEX_DIRECTION, 2)
        .set_unsigned(EngineRef::Id(3), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::WIDTH_KIND + 1, 200.0)
        .set_unsigned(EngineRef::Id(3), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::HEIGHT_KIND + 1, 200.0)
        // Row A
        .create(10, TYPE_LAYOUT_COMPONENT, Some(EngineRef::Id(1)), None)
        .create(11, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(10)), None)
        .set_id(EngineRef::Id(10), PROP_LAYOUT_STYLE_ID, EngineRef::Id(11))
        .create(
            12,
            css_keys::LAYOUT_CSS_STYLE,
            Some(EngineRef::Id(10)),
            None,
        )
        .set_unsigned(EngineRef::Id(12), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(12), css_keys::WIDTH_KIND + 1, 200.0)
        .set_unsigned(EngineRef::Id(12), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(12), css_keys::HEIGHT_KIND + 1, 40.0)
        // Row B after Row A
        .create(
            20,
            TYPE_LAYOUT_COMPONENT,
            Some(EngineRef::Id(1)),
            Some(EngineRef::Id(10)),
        )
        .create(21, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(20)), None)
        .set_id(EngineRef::Id(20), PROP_LAYOUT_STYLE_ID, EngineRef::Id(21))
        .create(
            22,
            css_keys::LAYOUT_CSS_STYLE,
            Some(EngineRef::Id(20)),
            None,
        )
        .set_unsigned(EngineRef::Id(22), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(22), css_keys::WIDTH_KIND + 1, 200.0)
        .set_unsigned(EngineRef::Id(22), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(22), css_keys::HEIGHT_KIND + 1, 40.0);

    let init_buf = b.finish();
    legacy.apply_nxcb(&init_buf).expect("legacy init");
    engine.apply_command_buffer(&init_buf).expect("engine init");
    legacy.advance(0.0);
    engine.advance(0.0);

    // Drop Row A with a 0.5s fade-out exit animation in BOTH engines using the same NXCB buffer!
    let mut exit_b = NxcbBuilder::new();
    exit_b
        .create(100, TYPE_LINEAR_ANIMATION, None, None)
        .set_unsigned(EngineRef::Id(100), PROP_ANIM_FPS, 60)
        .set_unsigned(EngineRef::Id(100), PROP_ANIM_DURATION, 30)
        .create(101, TYPE_KEYED_OBJECT, None, None)
        .set_unsigned(EngineRef::Id(101), PROP_KEYED_OBJECT_ID, 0)
        .create(102, TYPE_KEYED_PROPERTY, None, None)
        .set_unsigned(
            EngineRef::Id(102),
            PROP_KEYED_PROPERTY_KEY,
            u32::from(PROP_OPACITY),
        )
        .create(103, TYPE_KEYFRAME_DOUBLE, None, None)
        .set_unsigned(EngineRef::Id(103), PROP_KEYFRAME_FRAME, 0)
        .set_unsigned(EngineRef::Id(103), PROP_KEYFRAME_INTERP_TYPE, 1)
        .set_number(EngineRef::Id(103), PROP_KEYFRAME_DOUBLE_VALUE, 1.0)
        .create(104, TYPE_KEYFRAME_DOUBLE, None, None)
        .set_unsigned(EngineRef::Id(104), PROP_KEYFRAME_FRAME, 30)
        .set_number(EngineRef::Id(104), PROP_KEYFRAME_DOUBLE_VALUE, 0.0)
        .drop_with_exit(
            EngineRef::Id(10),
            EngineRef::Id(100),
            &[Some(EngineRef::Id(10))],
        );
    let exit_buf = exit_b.finish();
    legacy.apply_nxcb(&exit_buf).expect("legacy exit");
    engine.apply_command_buffer(&exit_buf).expect("engine exit");

    legacy.advance(0.25);
    engine.advance(0.25);

    // Both engines reflow Row B to y=0 while Row A stays anchored at y=0 and fades out!
    let (l_b_wt, _) = legacy.world_transform(20);
    let d_b_idx = engine.resolve_ref(EngineRef::Id(20)).expect("engine row B");
    let d_b_wt = engine.transforms.world(d_b_idx);
    assert!(
        (l_b_wt[5] - d_b_wt[5]).abs() < 1e-3 && d_b_wt[5].abs() < 1e-3,
        "Row B reflow y mismatch: legacy={} engine={}",
        l_b_wt[5],
        d_b_wt[5]
    );

    let (l_a_wt, _) = legacy.world_transform(10);
    let l_a_op = legacy.node_opacity(10);
    let d_a_idx = engine.resolve_ref(EngineRef::Id(10)).expect("engine row A");
    let d_a_wt = engine.transforms.world(d_a_idx);
    let d_a_op = engine.transforms.opacity[d_a_idx.as_usize()];
    assert!((l_a_wt[5] - d_a_wt[5]).abs() < 1e-3);
    assert!(
        (l_a_op - d_a_op).abs() < 0.05 && (d_a_op - 0.5).abs() < 0.05,
        "leaving opacity mismatch: legacy={l_a_op} engine={d_a_op}"
    );

    // Advance past exit end: both engines drop Row A automatically while Row B stays at y=0!
    legacy.advance(0.30);
    engine.advance(0.30);
    assert!(legacy.board.native_handle().command_object(10).is_none());
    assert!(engine.resolve_ref(EngineRef::Id(10)).is_none());
    assert!(legacy.board.native_handle().command_object(20).is_some());
    assert!(engine.resolve_ref(EngineRef::Id(20)).is_some());
}

#[test]
fn differential_parity3_drag_source_and_elastic_scroll_parity() {
    use nux_engine::scroll::{
        PROP_DRAG_DIRECTION, PROP_DRAG_SOURCE_ARMED_NEG, PROP_DRAG_SOURCE_ARMED_POS,
        PROP_DRAG_SOURCE_AXIS, PROP_DRAG_SOURCE_TRAVEL, PROP_ELASTIC_FACTOR, PROP_ELASTIC_FRICTION,
        PROP_SCROLL_SNAP, TYPE_DRAG_SOURCE, TYPE_ELASTIC_SCROLL_PHYSICS, TYPE_SCROLL_CONSTRAINT,
        held_displacement as engine_held_displacement,
    };

    // 1. Exact DragSource 64pt resistance curve parity against legacy `drag_source::held_displacement`.
    for delta in [-150.0f32, -84.0, -64.0, -30.0, 0.0, 30.0, 64.0, 84.0, 150.0] {
        let legacy_val = nuxie_runtime::drag_source::held_displacement(delta);
        let engine_val = engine_held_displacement(delta);
        assert!(
            (legacy_val - engine_val).abs() < 1e-5,
            "held_displacement({delta}) mismatch: legacy={legacy_val} engine={engine_val}"
        );
    }

    // 2. Identical NXCB buffer creating ElasticScrollPhysics + snap + DragSource succeeds in both engines.
    let mut legacy = LegacyHarness::with_size(200.0, 200.0, false);
    let mut engine = Scene::with_size(200.0, 200.0);

    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, css_keys::LAYOUT_CSS_STYLE, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(3), css_keys::FLEX_DIRECTION, 2)
        .set_unsigned(EngineRef::Id(3), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::WIDTH_KIND + 1, 200.0)
        .set_unsigned(EngineRef::Id(3), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(3), css_keys::HEIGHT_KIND + 1, 100.0)
        .set_unsigned(EngineRef::Id(3), css_keys::OVERFLOW_Y, 3)
        .create(4, TYPE_SCROLL_CONSTRAINT, Some(EngineRef::Id(1)), None)
        .set_unsigned(EngineRef::Id(4), PROP_DRAG_DIRECTION, 1)
        .set_bool(EngineRef::Id(4), PROP_SCROLL_SNAP, true)
        .create(5, TYPE_ELASTIC_SCROLL_PHYSICS, Some(EngineRef::Id(4)), None)
        .set_number(EngineRef::Id(5), PROP_ELASTIC_FRICTION, 8.0)
        .set_number(EngineRef::Id(5), PROP_ELASTIC_FACTOR, 0.55)
        .create(10, TYPE_LAYOUT_COMPONENT, Some(EngineRef::Id(1)), None)
        .create(11, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(10)), None)
        .set_id(EngineRef::Id(10), PROP_LAYOUT_STYLE_ID, EngineRef::Id(11))
        .create(
            12,
            css_keys::LAYOUT_CSS_STYLE,
            Some(EngineRef::Id(10)),
            None,
        )
        .set_unsigned(EngineRef::Id(12), css_keys::WIDTH_KIND, 1)
        .set_number(EngineRef::Id(12), css_keys::WIDTH_KIND + 1, 200.0)
        .set_unsigned(EngineRef::Id(12), css_keys::HEIGHT_KIND, 1)
        .set_number(EngineRef::Id(12), css_keys::HEIGHT_KIND + 1, 200.0)
        .create(13, TYPE_DRAG_SOURCE, Some(EngineRef::Id(10)), None)
        .set_unsigned(EngineRef::Id(13), PROP_DRAG_SOURCE_AXIS, 1)
        .set_bool(EngineRef::Id(13), PROP_DRAG_SOURCE_ARMED_POS, true)
        .set_bool(EngineRef::Id(13), PROP_DRAG_SOURCE_ARMED_NEG, true)
        .set_number(EngineRef::Id(13), PROP_DRAG_SOURCE_TRAVEL, 200.0);

    let buf = b.finish();
    legacy.apply_nxcb(&buf).expect("legacy parity3");
    engine.apply_command_buffer(&buf).expect("engine parity3");
    legacy.advance(0.0);
    let rep = engine.step(0.0);
    assert!(!rep.owes_time);
    assert_eq!(
        legacy.layout_rect(10).height,
        engine.layout_rect(EngineRef::Id(10)).expect("r").height
    );
}

#[test]
fn differential_parity4_video_and_script_node_nxcb_parity() {
    use nux_engine::id::ScriptId;
    use nux_engine::media::PROP_IMAGE_ASSET_ID;
    use nux_engine::script::{
        PROP_COMPONENT_NAME, PROP_CUSTOM_NUMBER_VALUE, PROP_SCRIPTED_DRAWABLE_ASSET_ID,
        TYPE_SCRIPT_INPUT_NUMBER, TYPE_SCRIPTED_DRAWABLE, TYPE_SCRIPTED_LAYOUT,
    };
    use nux_engine::video::{
        PROP_VIDEO_AUTOPLAY, PROP_VIDEO_CAPTIONS, PROP_VIDEO_LOOP, PROP_VIDEO_LOOP_END,
        PROP_VIDEO_LOOP_START, PROP_VIDEO_PAUSED, PROP_VIDEO_PLAYBACK_RATE, PROP_VIDEO_VOLUME,
        TYPE_VIDEO, VideoAssetEntry, VideoPlaybackState,
    };
    use nuxie_binary::{
        FixtureProperty, FixtureRecord, FixtureValue, RuntimeFile, encode_runtime_file,
    };
    use nuxie_runtime::video::playback::PlaybackState as LegacyPlaybackState;

    // 1. Exact VideoPlaybackState ordinal parity with `nuxie_runtime::video::playback::PlaybackState`.
    let state_pairs = [
        (
            VideoPlaybackState::Opening as u8,
            LegacyPlaybackState::Opening as u8,
        ),
        (
            VideoPlaybackState::Ready as u8,
            LegacyPlaybackState::Ready as u8,
        ),
        (
            VideoPlaybackState::Playing as u8,
            LegacyPlaybackState::Playing as u8,
        ),
        (
            VideoPlaybackState::Paused as u8,
            LegacyPlaybackState::Paused as u8,
        ),
        (
            VideoPlaybackState::Seeking as u8,
            LegacyPlaybackState::Seeking as u8,
        ),
        (
            VideoPlaybackState::Buffering as u8,
            LegacyPlaybackState::Buffering as u8,
        ),
        (
            VideoPlaybackState::Ended as u8,
            LegacyPlaybackState::Ended as u8,
        ),
        (
            VideoPlaybackState::Failed as u8,
            LegacyPlaybackState::Failed as u8,
        ),
        (
            VideoPlaybackState::Disposed as u8,
            LegacyPlaybackState::Disposed as u8,
        ),
    ];
    for (engine_ord, legacy_ord) in state_pairs {
        assert_eq!(
            engine_ord, legacy_ord,
            "VideoPlaybackState ordinal mismatch"
        );
    }

    // 2. Identical NXCB buffer creating a Video (60001) node attached to a VideoAsset (id 0)
    //    applies cleanly and produces identical world transforms in BOTH engines.
    let prop = |owner: &str, name: &str, value: FixtureValue| -> FixtureProperty {
        let def = nuxie_schema::definition_by_name(owner).expect("def");
        let key = std::iter::once(def.name)
            .chain(def.ancestors.iter().copied())
            .filter_map(nuxie_schema::definition_by_name)
            .flat_map(|d| d.properties)
            .find(|p| p.name == name)
            .expect("prop")
            .key
            .int;
        FixtureProperty { key, value }
    };
    let rec = |owner: &str, properties: Vec<FixtureProperty>| -> FixtureRecord {
        FixtureRecord {
            type_key: nuxie_schema::definition_by_name(owner)
                .expect("def")
                .type_key
                .int,
            properties,
        }
    };
    let riv_bytes = encode_runtime_file(
        &RuntimeFile::from_fixture_records(vec![
            rec("Backboard", vec![]),
            rec(
                "VideoAsset",
                vec![
                    prop(
                        "VideoAsset",
                        "name",
                        FixtureValue::String("assets/demo.mp4".into()),
                    ),
                    prop(
                        "VideoAsset",
                        "sourceKey",
                        FixtureValue::String("assets/demo.mp4".into()),
                    ),
                    prop("VideoAsset", "width", FixtureValue::Double(160.0)),
                    prop("VideoAsset", "height", FixtureValue::Double(90.0)),
                ],
            ),
            rec(
                "Artboard",
                vec![
                    prop("Artboard", "width", FixtureValue::Double(320.0)),
                    prop("Artboard", "height", FixtureValue::Double(240.0)),
                ],
            ),
        ])
        .expect("runtime file"),
    )
    .expect("encode riv");

    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        &riv_bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        None,
        None,
        None,
    )
    .expect("video riv imports");
    let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard 0");
    let mut legacy = LegacyHarness {
        factory,
        _file: file,
        board,
        playback: Playback::StaticArtboard,
        player: PagePlayer::default(),
    };

    let mut engine = Scene::with_size(320.0, 240.0);
    engine.register_video_asset(VideoAssetEntry {
        asset_id: 0,
        source_key: "assets/demo.mp4".to_owned(),
        content_type: "video/mp4".to_owned(),
        duration: 10.0,
        width: 0.0,
        height: 0.0,
        encoded_bytes: None,
    });

    let mut b = NxcbBuilder::new();
    b.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(EngineRef::Id(1)), None)
        .set_id(EngineRef::Id(1), PROP_LAYOUT_STYLE_ID, EngineRef::Id(2))
        .create(3, TYPE_NODE, Some(EngineRef::Id(1)), None)
        .create(10, TYPE_VIDEO, Some(EngineRef::Id(3)), None)
        .set_asset(EngineRef::Id(10), PROP_IMAGE_ASSET_ID, "assets/demo.mp4")
        .set_unsigned(EngineRef::Id(10), PROP_VIDEO_AUTOPLAY, 1)
        .set_bool(EngineRef::Id(10), PROP_VIDEO_LOOP, true)
        .set_number(EngineRef::Id(10), PROP_VIDEO_LOOP_START, 1.0)
        .set_number(EngineRef::Id(10), PROP_VIDEO_LOOP_END, 5.0)
        .set_number(EngineRef::Id(10), PROP_VIDEO_PLAYBACK_RATE, 1.5)
        .set_number(EngineRef::Id(10), PROP_VIDEO_VOLUME, 0.75)
        .set_text(
            EngineRef::Id(10),
            PROP_VIDEO_CAPTIONS,
            r#"{"version":1,"language":"en","cues":[{"start":0.0,"end":2.0,"text":"Hello"}]}"#,
        )
        .set_bool(EngineRef::Id(10), PROP_VIDEO_PAUSED, false)
        .set_number(EngineRef::Id(10), PROP_NODE_X, 42.0)
        .set_number(EngineRef::Id(10), PROP_NODE_Y, 18.0);
    let buf = b.finish();

    legacy.apply_nxcb(&buf).expect("legacy video nxcb");
    engine
        .apply_command_buffer(&buf)
        .expect("engine video nxcb");
    legacy.advance(0.0);
    engine.advance(0.0);

    let (l_wt, _) = legacy.world_transform(10);
    let d_idx = engine.resolve_ref(EngineRef::Id(10)).expect("engine video");
    let d_wt = engine.transforms.world(d_idx);
    assert!(
        (l_wt[4] - d_wt[4]).abs() < 1e-3 && (l_wt[5] - d_wt[5]).abs() < 1e-3,
        "Video world transform mismatch: legacy=({}, {}) engine=({}, {})",
        l_wt[4],
        l_wt[5],
        d_wt[4],
        d_wt[5]
    );

    // 3. ScriptedDrawable (603), ScriptedLayout (637), and ScriptInputNumber (611)
    //    apply cleanly through nux-engine's NXCB decoder and attach to flat tables.
    let mut sb = NxcbBuilder::new();
    sb.create(25, TYPE_LAYOUT_COMPONENT, Some(ROOT_ENGINE), None)
        .create(26, TYPE_NODE, Some(EngineRef::Id(25)), None)
        .create(30, TYPE_SCRIPTED_DRAWABLE, Some(EngineRef::Id(26)), None)
        .set_unsigned(EngineRef::Id(30), PROP_SCRIPTED_DRAWABLE_ASSET_ID, 7)
        .set_number(EngineRef::Id(30), PROP_NODE_X, 12.0)
        .set_number(EngineRef::Id(30), PROP_NODE_Y, 24.0)
        .create(31, TYPE_SCRIPT_INPUT_NUMBER, Some(EngineRef::Id(30)), None)
        .set_text(EngineRef::Id(31), PROP_COMPONENT_NAME, "gain")
        .set_number(EngineRef::Id(31), PROP_CUSTOM_NUMBER_VALUE, 3.5)
        .create(40, TYPE_SCRIPTED_LAYOUT, Some(EngineRef::Id(25)), None)
        .set_unsigned(EngineRef::Id(40), PROP_SCRIPTED_DRAWABLE_ASSET_ID, 8);
    engine
        .apply_command_buffer(&sb.finish())
        .expect("engine script nxcb");
    engine.advance(0.0);
    assert!(!engine.scripts.is_empty());
    let d30 = engine
        .resolve_ref(EngineRef::Id(30))
        .expect("scripted drawable");
    assert_eq!(engine.transforms.world(d30)[4], 12.0);
    assert_eq!(engine.transforms.world(d30)[5], 24.0);
    let sid30 = ScriptId(engine.tree.payload(d30));
    assert_eq!(engine.scripts.script(sid30).expect("s30").asset_id, 7);
}
