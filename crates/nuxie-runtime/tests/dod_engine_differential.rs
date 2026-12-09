//! Differential oracle comparing `nux-engine` (DOD command-tree core) against
//! `mechanical_port` (`ArtboardInstance` via `PagePlayer::apply_command_buffer`)
//! on identical `NXCB` binary buffers.

use std::cell::RefCell;
use std::rc::Rc;

use nux_engine::nxcb::{DecodeError, NxcbBuilder};
use nux_engine::scene::{
    ApplyError, PROP_NODE_X, PROP_NODE_Y, PROP_OPACITY, PROP_PARENT_ID, PROP_ROTATION,
    PROP_SCALE_X, PROP_SCALE_Y, TYPE_LAYOUT_COMPONENT,
};
use nux_engine::{ObjectRef as DodRef, Scene};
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
const ROOT_DOD: DodRef = DodRef::Loaded(0);

/// Build a minimal valid `.riv` file containing a Backboard (23) and a single
/// empty Artboard (1) sized 400x800.
fn minimal_empty_riv() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut w = BinaryWriter::new(&mut bytes);
        w.write_bytes(b"RIVE");
        w.write_var_uint64(7);
        w.write_var_uint64(0);
        w.write_var_uint64(0);
        // Header property table terminator.
        w.write_var_uint32(0);
        // Backboard (type_key = 23), no properties.
        w.write_var_uint32(23);
        w.write_var_uint32(0);
        // Artboard (type_key = 1): width(7)=400, height(8)=800.
        w.write_var_uint32(1);
        w.write_var_uint32(7);
        w.write_f32(400.0);
        w.write_var_uint32(8);
        w.write_f32(800.0);
        w.write_var_uint32(0);
    }
    bytes
}

struct LegacyHarness {
    _factory: PersistentFactory<RecordingFactory>,
    _file: RuntimeFileHandle,
    board: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
}

impl LegacyHarness {
    fn new() -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &minimal_empty_riv(),
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("minimal riv imports");
        let board = ArtboardInstance::from_native(file.clone(), 0).expect("artboard 0");
        Self {
            _factory: factory,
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
}

fn map_ref(r: LegacyRef) -> DodRef {
    match r {
        LegacyRef::Id(id) => DodRef::Id(id),
        LegacyRef::Loaded(idx) => DodRef::Loaded(idx),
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
        b.drop_element(ROOT_DOD);
        b.finish()
    };
    unknown_tag[HEADER_LEN] = 99;

    let mut bad_rec_len = {
        let mut b = NxcbBuilder::new();
        b.drop_element(ROOT_DOD);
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
        let dod_err: DecodeError = nux_engine::CommandStream::validate(bytes).unwrap_err();
        assert_eq!(
            dod_err.problem.code(),
            legacy_err.problem.code(),
            "{name}: decode problem code mismatch"
        );
        assert_eq!(
            dod_err.offset, legacy_err.offset,
            "{name}: byte offset mismatch"
        );
        assert_eq!(
            dod_err.command, legacy_err.command,
            "{name}: command index mismatch"
        );
    }
}

#[test]
fn differential_create_set_move_drop_and_transforms() {
    let mut legacy = LegacyHarness::new();
    let mut dod = Scene::new();

    // Batch 1: build 2 boxes + nested node + leading layout styles with transforms & opacity.
    let mut b1 = NxcbBuilder::new();
    b1.create(1, TYPE_LAYOUT_COMPONENT, Some(ROOT_DOD), None)
        .create(2, TYPE_LAYOUT_STYLE, Some(DodRef::Id(1)), None)
        .set_id(DodRef::Id(1), PROP_LAYOUT_STYLE_ID, DodRef::Id(2))
        .create(3, TYPE_NODE, Some(DodRef::Id(1)), None)
        .set_number(DodRef::Id(3), PROP_NODE_X, 12.5)
        .set_number(DodRef::Id(3), PROP_NODE_Y, -7.25)
        .set_number(DodRef::Id(3), PROP_ROTATION, 0.35)
        .set_number(DodRef::Id(3), PROP_SCALE_X, 1.5)
        .set_number(DodRef::Id(3), PROP_SCALE_Y, 0.75)
        .set_number(DodRef::Id(3), PROP_OPACITY, 0.6)
        .create(4, TYPE_NODE, Some(DodRef::Id(3)), None)
        .set_number(DodRef::Id(4), PROP_NODE_X, 4.0)
        .set_number(DodRef::Id(4), PROP_NODE_Y, 9.0)
        .set_number(DodRef::Id(4), PROP_OPACITY, 0.5)
        .create(
            5,
            TYPE_LAYOUT_COMPONENT,
            Some(ROOT_DOD),
            Some(DodRef::Id(1)),
        )
        .create(6, TYPE_LAYOUT_STYLE, Some(DodRef::Id(5)), None)
        .set_id(DodRef::Id(5), PROP_LAYOUT_STYLE_ID, DodRef::Id(6));
    let buf1 = b1.finish();

    let lr1 = legacy.apply_nxcb(&buf1).expect("legacy b1");
    let dr1 = dod.apply_command_buffer(&buf1).expect("dod b1");
    assert_eq!(dr1.created, lr1.created);
    assert_eq!(dr1.revision, lr1.revision);
    assert_eq!(dr1.written, lr1.written);

    legacy.advance(1.0 / 60.0);
    dod.advance(1.0 / 60.0);

    // Compare world transforms & render opacity on nodes 3 and 4.
    for id in [3u64, 4u64] {
        let (lm, lo) = legacy.world_transform(id);
        let idx = dod.resolve_ref(DodRef::Id(id)).expect("dod node");
        let dm = dod.transforms.world(idx);
        let do_op = dod.transforms.render_opacity(idx);
        for k in 0..6 {
            assert!(
                (dm[k] - lm[k]).abs() < 1e-5,
                "id {id} world[{k}]: dod={} legacy={}",
                dm[k],
                lm[k]
            );
        }
        assert!(
            (do_op - lo).abs() < 1e-6,
            "id {id} opacity: dod={do_op} legacy={lo}"
        );
    }

    // Batch 2: mutate node 3's transform + move box 5 before box 1.
    let mut b2 = NxcbBuilder::new();
    b2.set_number(DodRef::Id(3), PROP_NODE_X, 40.0)
        .set_number(DodRef::Id(3), PROP_ROTATION, -0.5)
        .move_element(DodRef::Id(5), ROOT_DOD, None);
    let buf2 = b2.finish();

    let lr2 = legacy.apply_nxcb(&buf2).expect("legacy b2");
    let dr2 = dod.apply_command_buffer(&buf2).expect("dod b2");
    assert_eq!(dr2.written, lr2.written);
    assert_eq!(dr2.revision, lr2.revision);
    assert_eq!(
        dr2.moved,
        lr2.moved.into_iter().map(map_ref).collect::<Vec<_>>()
    );

    legacy.advance(1.0 / 60.0);
    dod.advance(1.0 / 60.0);
    for id in [3u64, 4u64] {
        let (lm, lo) = legacy.world_transform(id);
        let idx = dod.resolve_ref(DodRef::Id(id)).expect("dod node");
        let dm = dod.transforms.world(idx);
        let do_op = dod.transforms.render_opacity(idx);
        for k in 0..6 {
            assert!(
                (dm[k] - lm[k]).abs() < 1e-5,
                "post-b2 id {id} world[{k}]: dod={} legacy={}",
                dm[k],
                lm[k]
            );
        }
        assert!((do_op - lo).abs() < 1e-6);
    }

    // Batch 3: atomic refusal cases — both engines must refuse at the exact same command index!
    let mut bad_drop_root = NxcbBuilder::new();
    bad_drop_root
        .create(10, TYPE_LAYOUT_COMPONENT, Some(ROOT_DOD), None)
        .drop_element(ROOT_DOD);
    let bad_buf = bad_drop_root.finish();
    let l_err = legacy.apply_nxcb(&bad_buf).unwrap_err();
    let d_err = dod.apply_command_buffer(&bad_buf).unwrap_err();
    assert_eq!(l_err.command_index(), Some(1));
    assert!(matches!(d_err, ApplyError::Batch(e) if e.command == 1));

    let mut bad_parent_id = NxcbBuilder::new();
    bad_parent_id.set_unsigned(DodRef::Id(3), PROP_PARENT_ID, 0);
    let bad_buf = bad_parent_id.finish();
    assert!(legacy.apply_nxcb(&bad_buf).is_err());
    assert!(dod.apply_command_buffer(&bad_buf).is_err());

    let mut bad_nan = NxcbBuilder::new();
    bad_nan.set_number(DodRef::Id(3), PROP_NODE_X, f32::NAN);
    let bad_buf = bad_nan.finish();
    assert!(legacy.apply_nxcb(&bad_buf).is_err());
    assert!(dod.apply_command_buffer(&bad_buf).is_err());

    // Batch 4: drop box 1 (retires 1, 2, 3, 4 as a subtree).
    let mut b4 = NxcbBuilder::new();
    b4.drop_element(DodRef::Id(1));
    let buf4 = b4.finish();
    let lr4 = legacy.apply_nxcb(&buf4).expect("legacy b4");
    let dr4 = dod.apply_command_buffer(&buf4).expect("dod b4");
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
            DodRef::Id(id) => Some(*id),
            DodRef::Loaded(_) => None,
        })
        .collect();
    l_dropped.sort_unstable();
    d_dropped.sort_unstable();
    assert_eq!(d_dropped, l_dropped);
    assert_eq!(d_dropped, vec![1, 2, 3, 4]);
}
