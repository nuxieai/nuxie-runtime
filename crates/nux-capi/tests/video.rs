use nux_capi::*;
use nuxie_binary::{FixtureProperty as P, FixtureRecord as R, FixtureValue as V};
use std::{ffi::c_void, ptr};

unsafe fn import_video(
    bytes: *const u8,
    len: usize,
    callbacks: *const NuxRenderCallbacks,
    out_file: *mut *mut NuxFile,
) -> NuxStatus {
    let capabilities = NuxVideoPlaybackCapabilities {
        playback_available: 1,
        ..Default::default()
    };
    let mut result = ptr::null_mut();
    let status = unsafe {
        nux_file_import_with_video_capabilities(
            bytes,
            len,
            callbacks,
            &capabilities,
            out_file,
            &mut result,
        )
    };
    unsafe {
        nux_capi_result_free(result);
    }
    status
}

#[path = "support/video_properties.rs"]
mod video_properties;
fn scene() -> Vec<u8> {
    video_properties::fixture(0, false)
}
unsafe fn bind_video_values(artboard: *mut NuxArtboardInstance) -> *mut NuxViewModelInstance {
    let mut values = ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_view_model_instance_new_default(artboard, &mut values),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_bind_view_model(artboard, values),
            NuxStatus::Ok
        );
    }
    values
}
unsafe fn settle_video_values(player: *mut NuxPlayer) {
    let mut result = ptr::null_mut();
    unsafe {
        assert_eq!(
            nux_player_step(player, &NuxPlayerStep::default(), &mut result),
            NuxStatus::Ok
        );
        nux_player_step_result_free(result);
    }
}

fn scene_with_readiness(readiness: u32) -> Vec<u8> {
    nuxie_binary::encode_runtime_file(
        &nuxie_binary::RuntimeFile::from_fixture_records(vec![
            R {
                type_key: 23,
                properties: vec![],
            },
            R {
                type_key: 60000,
                properties: vec![
                    P {
                        key: 60000,
                        value: V::String("assets/greeting.mp4".into()),
                    },
                    P {
                        key: 208,
                        value: V::Double(64.0),
                    },
                    P {
                        key: 207,
                        value: V::Double(32.0),
                    },
                ],
            },
            R {
                type_key: 1,
                properties: vec![
                    P {
                        key: 7,
                        value: V::Double(64.0),
                    },
                    P {
                        key: 8,
                        value: V::Double(32.0),
                    },
                ],
            },
            R {
                type_key: 60001,
                properties: vec![
                    P {
                        key: 60011,
                        value: V::Uint(u64::from(readiness)),
                    },
                    P {
                        key: 5,
                        value: V::Uint(0),
                    },
                    P {
                        key: 206,
                        value: V::Uint(0),
                    },
                ],
            },
        ])
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn occurrence_metadata_distinguishes_players_sharing_one_asset() {
    let mut records = vec![
        R {
            type_key: 23,
            properties: vec![],
        },
        R {
            type_key: 60000,
            properties: vec![P {
                key: 60000,
                value: V::String("assets/shared.mp4".into()),
            }],
        },
        R {
            type_key: 1,
            properties: vec![],
        },
    ];
    for (name, priority, readiness) in [("Greeting 👋", 10, 1), ("Background", 0, 0)] {
        records.push(R {
            type_key: 60001,
            properties: vec![
                P {
                    key: 4,
                    value: V::String(name.into()),
                },
                P {
                    key: 5,
                    value: V::Uint(0),
                },
                P {
                    key: 206,
                    value: V::Uint(0),
                },
                P {
                    key: 60003,
                    value: V::Uint(1),
                },
                P {
                    key: 60008,
                    value: V::Uint(priority),
                },
                P {
                    key: 60011,
                    value: V::Uint(readiness),
                },
            ],
        });
    }
    let bytes = nuxie_binary::encode_runtime_file(
        &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
    )
    .unwrap();
    #[derive(Debug, PartialEq)]
    struct Snapshot {
        component: usize,
        asset: u32,
        name: String,
        priority: u32,
        readiness: u32,
        wants_play: u32,
    }
    unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
        let output = unsafe { &mut *data.cast::<Vec<Snapshot>>() };
        let info = unsafe { &*info };
        assert_eq!(info.struct_size as usize, size_of::<NuxVideoInfo>());
        let name = unsafe {
            std::slice::from_raw_parts(
                info.component_name.data.cast::<u8>(),
                info.component_name.len,
            )
        };
        output.push(Snapshot {
            component: info.component_id,
            asset: info.asset_id,
            name: String::from_utf8(name.to_vec()).unwrap(),
            priority: info.priority,
            readiness: info.readiness,
            wants_play: info.wants_play,
        });
    }
    unsafe extern "C" fn discard(_: *mut c_void, _: *const NuxVideoAction) {}
    let (mut file, mut artboard, mut player) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    let mut snapshots: Vec<Snapshot> = Vec::new();
    unsafe {
        assert_eq!(
            import_video(
                bytes.as_ptr(),
                bytes.len(),
                &NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
        assert_eq!(
            nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut snapshots).cast()),
            NuxStatus::Ok
        );
        assert_eq!(
            snapshots,
            vec![
                Snapshot {
                    component: 1,
                    asset: 0,
                    name: "Greeting 👋".into(),
                    priority: 10,
                    readiness: 1,
                    wants_play: 1
                },
                Snapshot {
                    component: 2,
                    asset: 0,
                    name: "Background".into(),
                    priority: 0,
                    readiness: 0,
                    wants_play: 1
                },
            ]
        );
        let greeting = snapshots
            .iter()
            .find(|s| s.name == "Greeting 👋")
            .unwrap()
            .component;
        assert_eq!(
            nux_player_video_command(player, greeting, 1, 0.0, 0),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_step(player, greeting, 0, 0, 0.0, Some(discard), ptr::null_mut()),
            NuxStatus::Ok
        );
        snapshots.clear();
        assert_eq!(
            nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut snapshots).cast()),
            NuxStatus::Ok
        );
        assert_eq!(
            snapshots.iter().map(|s| s.wants_play).collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
    // Host copies remain valid after all scene and player owners have closed.
    assert_eq!(snapshots[0].name, "Greeting 👋");
}
#[derive(Default)]
struct Probe {
    player: *const NuxPlayer,
    infos: Vec<(usize, u64, u32, String)>,
    actions: Vec<(u32, f64, u64)>,
    reentry: Option<NuxStatus>,
}
unsafe extern "C" fn info(data: *mut c_void, info: *const NuxVideoInfo) {
    let probe = unsafe { &mut *data.cast::<Probe>() };
    let info = unsafe { &*info };
    let source =
        unsafe { std::slice::from_raw_parts(info.source_key.data.cast(), info.source_key.len) };
    probe.infos.push((
        info.component_id,
        info.generation,
        info.state,
        String::from_utf8_lossy(source).into_owned(),
    ));
    probe.reentry =
        Some(unsafe { nux_player_video_command(probe.player, info.component_id, 1, 0.0, 0) });
}
unsafe extern "C" fn action(data: *mut c_void, action: *const NuxVideoAction) {
    let probe = unsafe { &mut *data.cast::<Probe>() };
    let action = unsafe { &*action };
    probe
        .actions
        .push((action.kind, action.value, action.generation));
}
#[test]
fn c_bridge_uses_live_occurrence_and_rejects_reentry_wrong_thread_and_stale_decoder() {
    let bytes = scene();
    let (mut file, mut artboard, mut player) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    unsafe {
        assert_eq!(
            import_video(
                bytes.as_ptr(),
                bytes.len(),
                &NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        let mut descriptor = NuxFileAssetDescriptorView::default();
        assert_eq!(
            nux_file_asset_descriptor(file, 0, &mut descriptor),
            NuxStatus::Ok
        );
        assert_eq!(descriptor.kind, NUX_FILE_ASSET_KIND_VIDEO);
        assert_eq!(
            descriptor.required_provider_flags,
            NUX_FILE_ASSET_PROVIDER_VIDEO_PLAYBACK
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        let values = bind_video_values(artboard);
        assert_eq!(nux_player_new_default(artboard, &mut player), NuxStatus::Ok);
        // The player retains the actual scene after its initial handles close.
        assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
        let mut probe = Probe {
            player,
            ..Default::default()
        };
        let context = ptr::from_mut(&mut probe).cast();
        assert_eq!(
            nux_player_visit_videos(player, Some(info), context),
            NuxStatus::Ok
        );
        assert_eq!(probe.infos, vec![(1, 0, 0, "assets/greeting.mp4".into())]);
        assert_eq!(probe.reentry, Some(NuxStatus::ReentrantCall));
        let address = player as usize;
        assert_eq!(
            std::thread::spawn(move || nux_player_video_command(
                address as *const NuxPlayer,
                1,
                1,
                0.0,
                0
            ))
            .join()
            .unwrap(),
            NuxStatus::WrongThread
        );
        assert_eq!(
            nux_player_video_command(player, 99, 1, 0.0, 0),
            NuxStatus::NotFound
        );
        assert_eq!(
            nux_player_video_command(player, 1, 5, 2.0, 0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_player_video_command(player, 1, 2, f64::NAN, 0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_view_model_instance_set_bool(values, c"paused".as_ptr(), false),
            NuxStatus::Ok
        );
        settle_video_values(player);
        assert_eq!(
            nux_player_video_step(player, 1, 1, 0, 2.0, Some(action), context),
            NuxStatus::Ok
        );
        assert_eq!(probe.actions, vec![(3, 1.0, 0), (4, 1.0, 0), (0, 0.0, 0)]);
        let mut event = NuxVideoEvent {
            kind: 99,
            state: 99,
        };
        assert_eq!(
            nux_player_video_next_event(player, 1, &mut event),
            NuxStatus::Ok
        );
        assert_eq!((event.kind, event.state), (0, 1));
        assert_eq!(
            nux_player_video_next_event(player, 1, &mut event),
            NuxStatus::NotFound
        );
        for (limited, edge) in [(1.0, true), (1.0, false), (0.0, true)] {
            assert_eq!(
                nux_player_video_command(player, 1, 6, limited, 8),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_video_step(player, 1, 0, 0, 0.0, Some(action), context),
                NuxStatus::Ok
            );
            let mut resource_events = Vec::new();
            while nux_player_video_next_event(player, 1, &mut event) == NuxStatus::Ok {
                if event.kind == 5 {
                    resource_events.push(event.state);
                }
            }
            assert_eq!(
                resource_events,
                if edge { vec![limited as u32] } else { vec![] }
            );
        }
        probe.actions.clear();
        assert_eq!(
            nux_view_model_instance_set_number(values, c"seek".as_ptr(), 1.5),
            NuxStatus::Ok
        );
        settle_video_values(player);
        assert_eq!(
            nux_player_video_step(player, 1, 0, 0, 0.0, Some(action), context),
            NuxStatus::Ok
        );
        assert_eq!(probe.actions, vec![(2, 1.5, 1)]);
        assert_eq!(
            nux_player_video_step(player, 1, 2, 0, 0.0, Some(action), context),
            NuxStatus::Ok
        );
        probe.infos.clear();
        assert_eq!(
            nux_player_visit_videos(player, Some(info), context),
            NuxStatus::Ok
        );
        assert_eq!(probe.infos[0].1, 1);
        assert_eq!(probe.infos[0].2, 4); // stale playing did not complete the seek
        nux_view_model_instance_free(values);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(
            nux_player_video_command(player, 1, 1, 0.0, 0),
            NuxStatus::HandleMismatch
        );
    }
}

#[cfg(all(feature = "apple-metal", any(target_os = "ios", target_os = "macos")))]
#[test]
fn metal_video_frames_validate_renderer_domain_dimensions_and_generation() {
    unsafe {
        let (mut renderer, mut other, mut result) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            nux_renderer_new_metal(64, 32, &mut renderer, &mut result),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        assert_eq!(
            nux_renderer_new_metal(64, 32, &mut other, &mut result),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        let bytes = scene();
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        let (mut file, mut artboard, mut player) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            nux_file_import_metal(
                renderer,
                bytes.as_ptr(),
                bytes.len(),
                &NuxFileImportConfig {
                    video_playback: &capabilities,
                    ..Default::default()
                },
                &mut file,
                &mut result
            ),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
        let mut readiness = 99;
        assert_eq!(
            nux_player_video_readiness(player, 1, 0.0, 2.0, 0, &mut readiness),
            NuxStatus::Ok
        );
        assert_eq!(
            readiness, 3,
            "Immediate presentation without a frame or poster is unavailable"
        );
        let pixels = [255u8, 0, 0, 255].repeat(64 * 32);
        let mut frame = NuxVideoFrame {
            struct_size: std::mem::size_of::<NuxVideoFrame>() as u32,
            generation: 0,
            presentation_seconds: 0.5,
            width: 64,
            height: 32,
            row_bytes: 64 * 4,
            pixels: NuxByteView {
                data: pixels.as_ptr(),
                len: pixels.len(),
            },
        };
        assert_eq!(
            nux_player_video_present_metal(other, player, 1, &frame),
            NuxStatus::HandleMismatch
        );
        assert_eq!(
            nux_player_video_present_metal(renderer, player, 1, &frame),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_readiness(player, 1, 0.0, 2.0, 0, &mut readiness),
            NuxStatus::Ok
        );
        assert_eq!(
            readiness, 1,
            "A successfully imported GPU frame admits presentation"
        );
        frame.row_bytes = 1;
        assert_eq!(
            nux_player_video_present_metal(renderer, player, 1, &frame),
            NuxStatus::InvalidArgument
        );
        frame.row_bytes = 64 * 4;
        frame.generation = 999;
        frame.presentation_seconds = 1.5;
        assert_eq!(
            nux_player_video_present_metal(renderer, player, 1, &frame),
            NuxStatus::Ok
        );
        let mut probe = Probe {
            player,
            ..Default::default()
        };
        assert_eq!(
            nux_player_visit_videos(player, Some(info), ptr::from_mut(&mut probe).cast()),
            NuxStatus::Ok
        );
        assert_eq!(probe.infos[0].1, 0);
        nux_player_free(player);
        nux_artboard_instance_free(artboard);
        nux_file_free(file);
        assert_eq!(nux_renderer_free(renderer), NuxStatus::Ok);
        assert_eq!(nux_renderer_free(other), NuxStatus::Ok);
    }
}

/// Core Video buffers for the pixel buffer tests; each value owns one reference.
#[cfg(all(feature = "apple-metal", any(target_os = "ios", target_os = "macos")))]
mod pixel_buffers {
    use std::ffi::c_void;
    use std::ptr;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: [usize; 6];
        static kCFTypeDictionaryValueCallBacks: [usize; 5];
        static kCFBooleanTrue: *const c_void;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            count: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFGetRetainCount(object: *const c_void) -> isize;
        fn CFRelease(object: *const c_void);
    }

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        static kCVPixelBufferIOSurfacePropertiesKey: *const c_void;
        static kCVPixelBufferMetalCompatibilityKey: *const c_void;
        fn CVPixelBufferCreate(
            allocator: *const c_void,
            width: usize,
            height: usize,
            format: u32,
            attributes: *const c_void,
            out: *mut *mut c_void,
        ) -> i32;
    }

    pub const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

    pub struct PixelBuffer(pub *mut c_void);

    impl PixelBuffer {
        pub fn new(width: usize, height: usize, format: u32, surface_backed: bool) -> Self {
            unsafe {
                let dictionary = |keys: &[*const c_void], values: &[*const c_void]| {
                    CFDictionaryCreate(
                        ptr::null(),
                        keys.as_ptr(),
                        values.as_ptr(),
                        keys.len() as isize,
                        ptr::addr_of!(kCFTypeDictionaryKeyCallBacks).cast(),
                        ptr::addr_of!(kCFTypeDictionaryValueCallBacks).cast(),
                    )
                };
                let empty = dictionary(&[], &[]);
                let attributes = if surface_backed {
                    dictionary(
                        &[
                            kCVPixelBufferIOSurfacePropertiesKey,
                            kCVPixelBufferMetalCompatibilityKey,
                        ],
                        &[empty, kCFBooleanTrue],
                    )
                } else {
                    dictionary(&[], &[])
                };
                let mut buffer = ptr::null_mut();
                let status = CVPixelBufferCreate(
                    ptr::null(),
                    width,
                    height,
                    format,
                    attributes,
                    &mut buffer,
                );
                CFRelease(attributes);
                CFRelease(empty);
                assert_eq!(status, 0, "CVPixelBufferCreate");
                Self(buffer)
            }
        }

        pub fn retain_count(&self) -> isize {
            unsafe { CFGetRetainCount(self.0) }
        }
    }

    impl Drop for PixelBuffer {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }
}

#[cfg(all(feature = "apple-metal", any(target_os = "ios", target_os = "macos")))]
#[test]
fn metal_pixel_buffer_frames_validate_and_hold_the_buffer_while_presented() {
    use pixel_buffers::{BGRA, PixelBuffer};
    unsafe {
        let (mut renderer, mut other, mut result) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            nux_renderer_new_metal(64, 32, &mut renderer, &mut result),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        assert_eq!(
            nux_renderer_new_metal(64, 32, &mut other, &mut result),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        let bytes = scene();
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        let (mut file, mut artboard, mut player) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            nux_file_import_metal(
                renderer,
                bytes.as_ptr(),
                bytes.len(),
                &NuxFileImportConfig {
                    video_playback: &capabilities,
                    ..Default::default()
                },
                &mut file,
                &mut result
            ),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);

        let buffer = PixelBuffer::new(64, 32, BGRA, true);
        let unheld = buffer.retain_count();
        let mut frame = NuxVideoPixelBufferFrame {
            struct_size: std::mem::size_of::<NuxVideoPixelBufferFrame>() as u32,
            generation: 0,
            presentation_seconds: 0.5,
            pixel_buffer: buffer.0,
        };
        let present = |renderer, frame: &NuxVideoPixelBufferFrame| {
            nux_player_video_present_metal_pixel_buffer(renderer, player, 1, frame)
        };

        assert_eq!(present(other, &frame), NuxStatus::HandleMismatch);
        assert_eq!(
            nux_player_video_present_metal_pixel_buffer(renderer, player, 1, ptr::null()),
            NuxStatus::NullArgument
        );
        frame.struct_size -= 8;
        assert_eq!(present(renderer, &frame), NuxStatus::InvalidStructSize);
        frame.struct_size += 8;
        frame.pixel_buffer = ptr::null_mut();
        assert_eq!(present(renderer, &frame), NuxStatus::NullArgument);
        let memory_backed = PixelBuffer::new(64, 32, BGRA, false);
        frame.pixel_buffer = memory_backed.0;
        assert_eq!(present(renderer, &frame), NuxStatus::InvalidArgument);
        let biplanar = PixelBuffer::new(64, 32, u32::from_be_bytes(*b"420f"), true);
        frame.pixel_buffer = biplanar.0;
        assert_eq!(present(renderer, &frame), NuxStatus::InvalidArgument);
        frame.pixel_buffer = buffer.0;
        frame.presentation_seconds = -1.0;
        assert_eq!(present(renderer, &frame), NuxStatus::InvalidArgument);
        frame.presentation_seconds = 0.5;
        assert_eq!(
            buffer.retain_count(),
            unheld,
            "rejected frames never hold the buffer"
        );

        assert_eq!(present(renderer, &frame), NuxStatus::Ok);
        let mut readiness = 99;
        assert_eq!(
            nux_player_video_readiness(player, 1, 0.0, 2.0, 0, &mut readiness),
            NuxStatus::Ok
        );
        assert_eq!(readiness, 1, "a presented pixel buffer admits presentation");
        assert_eq!(
            buffer.retain_count(),
            unheld + 1,
            "the presented frame holds the buffer"
        );

        let stale = PixelBuffer::new(64, 32, BGRA, true);
        let stale_unheld = stale.retain_count();
        frame.generation = 999;
        frame.pixel_buffer = stale.0;
        assert_eq!(present(renderer, &frame), NuxStatus::Ok);
        assert_eq!(
            stale.retain_count(),
            stale_unheld,
            "an old generation's frame is ignored without wrapping its buffer"
        );
        assert_eq!(
            buffer.retain_count(),
            unheld + 1,
            "the current frame stays presented"
        );

        nux_player_free(player);
        nux_artboard_instance_free(artboard);
        nux_file_free(file);
        assert_eq!(
            buffer.retain_count(),
            unheld,
            "freeing the player releases the buffer"
        );
        assert_eq!(nux_renderer_free(renderer), NuxStatus::Ok);
        assert_eq!(nux_renderer_free(other), NuxStatus::Ok);
    }
}

unsafe extern "C" fn caption(data: *mut c_void, language: NuxStringView, text: NuxStringView) {
    let output = unsafe { &mut *data.cast::<(String, String)>() };
    let copy = |view: NuxStringView| {
        String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(view.data.cast(), view.len) })
            .into_owned()
    };
    *output = (copy(language), copy(text));
}
fn text_view(value: &str) -> NuxStringView {
    NuxStringView {
        data: value.as_ptr().cast(),
        len: value.len(),
    }
}
#[test]
fn captions_are_copied_atomically_and_follow_media_seek() {
    unsafe {
        let bytes = scene();
        let (mut file, mut artboard, mut player) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            import_video(
                bytes.as_ptr(),
                bytes.len(),
                &NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        let values = bind_video_values(artboard);
        assert_eq!(nux_player_new_default(artboard, &mut player), NuxStatus::Ok);
        let first = String::from("Hello");
        let cues = [
            NuxVideoCaptionCue {
                start_seconds: 0.0,
                end_seconds: 1.0,
                text: text_view(&first),
            },
            NuxVideoCaptionCue {
                start_seconds: 1.0,
                end_seconds: 2.0,
                text: text_view("Again"),
            },
        ];
        assert_eq!(
            nux_player_video_set_captions(player, 1, text_view("en"), cues.as_ptr(), cues.len()),
            NuxStatus::Ok
        );
        drop(first);
        let mut output = (String::new(), String::new());
        let target = ptr::from_mut(&mut output).cast();
        assert_eq!(
            nux_player_video_caption(player, 1, Some(caption), target),
            NuxStatus::Ok
        );
        assert_eq!(output, ("en".into(), "Hello".into()));
        let bad = NuxVideoCaptionCue {
            start_seconds: f64::NAN,
            end_seconds: 1.0,
            text: text_view("invalid"),
        };
        assert_eq!(
            nux_player_video_set_captions(player, 1, text_view("en"), &bad, 1),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_player_video_set_captions(player, 1, text_view("en"), ptr::dangling(), 100_001),
            NuxStatus::LimitExceeded
        );
        assert_eq!(
            nux_player_video_caption(player, 1, Some(caption), target),
            NuxStatus::Ok
        );
        assert_eq!(output.1, "Hello");
        let mut probe = Probe {
            player,
            ..Default::default()
        };
        assert_eq!(
            nux_view_model_instance_set_number(values, c"seek".as_ptr(), 1.0),
            NuxStatus::Ok
        );
        settle_video_values(player);
        assert_eq!(
            nux_player_video_step(
                player,
                1,
                0,
                0,
                0.0,
                Some(action),
                ptr::from_mut(&mut probe).cast()
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_caption(player, 1, Some(caption), target),
            NuxStatus::Ok
        );
        assert_eq!(output.1, "Again");
        assert_eq!(
            nux_player_video_set_captions(player, 1, NuxStringView::default(), ptr::null(), 0),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_caption(player, 1, Some(caption), target),
            NuxStatus::Ok
        );
        assert_eq!(output, (String::new(), String::new()));
        nux_view_model_instance_free(values);
        nux_player_free(player);
        nux_artboard_instance_free(artboard);
        nux_file_free(file);
    }
}

#[test]
fn synchronization_c_api_uses_native_clocks_and_retains_thread_affine_occurrences() {
    unsafe fn revision(player: *mut NuxPlayer) -> u64 {
        let step = NuxPlayerStep {
            struct_size: size_of::<NuxPlayerStep>() as u32,
            correlation_id: 0,
            inputs: ptr::null(),
            input_count: 0,
            pointers: ptr::null(),
            pointer_count: 0,
            elapsed_seconds: 0.0,
            focus_inputs: std::ptr::null(),
            focus_input_count: 0,
        };
        let mut result = ptr::null_mut();
        let mut scheduling = NuxPlayerSchedulingInfo::default();
        unsafe {
            assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
            assert_eq!(
                nux_player_step_result_scheduling(result, &mut scheduling),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_step_result_free(result), NuxStatus::Ok);
        }
        scheduling.render_revision
    }
    unsafe fn make_player() -> *mut NuxPlayer {
        let bytes = scene();
        let (mut file, mut artboard, mut player) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        unsafe {
            assert_eq!(
                import_video(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            let values = bind_video_values(artboard);
            assert_eq!(
                nux_view_model_instance_set_bool(values, c"paused".as_ptr(), false),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
            settle_video_values(player);
            nux_view_model_instance_free(values);
            assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
            assert_eq!(nux_file_free(file), NuxStatus::Ok);
        }
        player
    }
    struct SyncProbe {
        group: *mut NuxVideoSyncGroup,
        measurements: Vec<(usize, f64, u32)>,
        reentry: Option<NuxStatus>,
    }
    unsafe extern "C" fn measured(data: *mut c_void, view: *const NuxVideoSyncMeasurement) {
        let probe = unsafe { &mut *data.cast::<SyncProbe>() };
        let view = unsafe { &*view };
        probe
            .measurements
            .push((view.member_index, view.drift_seconds, view.corrected));
        probe.reentry = Some(unsafe { nux_video_sync_group_free(probe.group) });
    }
    unsafe {
        let leader = make_player();
        let follower = make_player();
        assert_eq!(
            nux_player_video_report_clock(leader, 1, 0.0, ptr::null()),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_report_clock(leader, 1, f64::NAN, ptr::null()),
            NuxStatus::InvalidArgument
        );
        let invalid_clock = NuxVideoClockSample {
            generation: 0,
            seconds: 0.0,
            rate: 1.0,
            playing: 2,
            available: 1,
        };
        assert_eq!(
            nux_player_video_report_clock(leader, 1, 0.0, &invalid_clock),
            NuxStatus::InvalidArgument
        );
        let members = [
            NuxVideoSyncMember {
                player: leader,
                component_id: 1,
            },
            NuxVideoSyncMember {
                player: follower,
                component_id: 1,
            },
        ];
        let mut group = ptr::null_mut();
        assert_eq!(
            nux_video_sync_group_new(members.as_ptr(), 1, 0.06, 0.25, &mut group),
            NuxStatus::InvalidArgument
        );
        assert!(group.is_null());
        let duplicate = [members[0], members[0]];
        assert_eq!(
            nux_video_sync_group_new(duplicate.as_ptr(), 2, 0.06, 0.25, &mut group),
            NuxStatus::InvalidArgument
        );
        assert!(group.is_null());
        assert_eq!(
            nux_video_sync_group_new(members.as_ptr(), 2, f64::NAN, 0.25, &mut group),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_video_sync_group_new(members.as_ptr(), 2, 0.06, 0.25, &mut group),
            NuxStatus::Ok
        );
        let address = group as usize;
        assert_eq!(
            std::thread::spawn(move || nux_video_sync_group_command(
                address as *const NuxVideoSyncGroup,
                1,
                0.0,
                0
            ))
            .join()
            .unwrap(),
            NuxStatus::WrongThread
        );
        let before = [revision(leader), revision(follower)];
        assert_eq!([revision(leader), revision(follower)], before);
        assert_eq!(
            nux_video_sync_group_command(group, 6, 0.0, 2),
            NuxStatus::Ok
        );
        assert!(revision(leader) > before[0]);
        assert!(revision(follower) > before[1]);
        let mut actions = Probe::default();
        let action_context = ptr::from_mut(&mut actions).cast();
        for player in [leader, follower] {
            assert_eq!(
                nux_player_video_step(player, 1, 1, 0, 10.0, Some(action), action_context),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_player_video_step(player, 1, 2, 0, 0.0, Some(action), action_context),
                NuxStatus::Ok
            );
        }
        let mut samples = [
            NuxVideoClockSample {
                generation: 0,
                seconds: 1.0,
                rate: 1.0,
                playing: 1,
                available: 1,
            },
            NuxVideoClockSample {
                generation: 0,
                seconds: 0.5,
                rate: 1.0,
                playing: 1,
                available: 1,
            },
        ];
        let mut probe = SyncProbe {
            group,
            measurements: Vec::new(),
            reentry: None,
        };
        let context = ptr::from_mut(&mut probe).cast();
        samples[1].seconds = f64::NAN;
        assert_eq!(
            nux_video_sync_group_update(group, 1.0, samples.as_ptr(), 2, Some(measured), context),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_video_sync_group_update(group, 1.0, samples.as_ptr(), 65, None, ptr::null_mut()),
            NuxStatus::InvalidArgument
        );
        samples[1].seconds = 0.5;
        // A stale decoder cannot trigger a correction.
        samples[1].generation = 99;
        assert_eq!(
            nux_video_sync_group_update(group, 1.0, samples.as_ptr(), 2, Some(measured), context),
            NuxStatus::Ok
        );
        assert!(probe.measurements.is_empty());
        samples[1].generation = 0;
        assert_eq!(
            nux_video_sync_group_update(group, 1.0, samples.as_ptr(), 2, Some(measured), context),
            NuxStatus::Ok
        );
        assert_eq!(probe.measurements, vec![(1, -0.5, 1)]);
        assert_eq!(probe.reentry, Some(NuxStatus::ReentrantCall));
        actions.actions.clear();
        assert_eq!(
            nux_player_video_step(follower, 1, 0, 0, 0.0, Some(action), action_context),
            NuxStatus::Ok
        );
        assert_eq!(actions.actions, vec![(2, 1.0, 1)]);
        assert_eq!(
            nux_video_sync_group_update(group, 0.9, samples.as_ptr(), 2, None, ptr::null_mut()),
            NuxStatus::InvalidArgument
        );
        assert_eq!(
            nux_video_sync_group_set_loop_range(group, 4.0, 2.0),
            NuxStatus::InvalidArgument
        );
        assert_eq!(nux_player_free(leader), NuxStatus::Ok);
        assert_eq!(nux_player_free(follower), NuxStatus::Ok);
        // The group owns the scene lifetime after both public player handles close.
        assert_eq!(
            nux_video_sync_group_command(group, 1, 0.0, 0),
            NuxStatus::Ok
        );
        assert_eq!(nux_video_sync_group_free(group), NuxStatus::Ok);
        assert_eq!(
            nux_video_sync_group_command(group, 6, 0.0, 2),
            NuxStatus::HandleMismatch
        );
        assert_eq!(nux_video_sync_group_free(ptr::null_mut()), NuxStatus::Ok);
    }
}

#[test]
fn legacy_imports_reject_video_and_capability_records_are_validated() {
    let bytes = scene();
    let callbacks = NuxRenderCallbacks::default();
    unsafe {
        let (mut file, mut result) = (ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            nux_file_import(bytes.as_ptr(), bytes.len(), &callbacks, &mut file),
            NuxStatus::ImportError
        );
        assert!(file.is_null());
        assert_eq!(
            nux_file_import_with_result(
                bytes.as_ptr(),
                bytes.len(),
                &callbacks,
                &mut file,
                &mut result
            ),
            NuxStatus::ImportError
        );
        assert!(file.is_null());
        assert_eq!(nux_capi_result_free(result), NuxStatus::Ok);
        let mut capabilities = NuxVideoPlaybackCapabilities::default();
        for (size, available, expected) in [
            (4, 1, NuxStatus::InvalidStructSize),
            (
                size_of::<NuxVideoPlaybackCapabilities>() as u32,
                2,
                NuxStatus::InvalidArgument,
            ),
            (
                size_of::<NuxVideoPlaybackCapabilities>() as u32,
                0,
                NuxStatus::ImportError,
            ),
            (
                size_of::<NuxVideoPlaybackCapabilities>() as u32,
                1,
                NuxStatus::Ok,
            ),
        ] {
            capabilities.struct_size = size;
            capabilities.playback_available = available;
            assert_eq!(
                nux_file_import_with_video_capabilities(
                    bytes.as_ptr(),
                    bytes.len(),
                    &callbacks,
                    &capabilities,
                    &mut file,
                    &mut result
                ),
                expected
            );
            assert_eq!(nux_capi_result_free(result), NuxStatus::Ok);
            if expected == NuxStatus::Ok {
                assert_eq!(nux_file_free(file), NuxStatus::Ok);
            } else {
                assert!(file.is_null());
            }
        }
    }
}

#[test]
fn nested_occurrences_have_stable_independent_playback_and_definition_addresses() {
    let mut records = vec![
        R {
            type_key: 23,
            properties: vec![],
        },
        R {
            type_key: 60000,
            properties: vec![
                P {
                    key: 60000,
                    value: V::String("assets/shared.mp4".into()),
                },
                P {
                    key: 208,
                    value: V::Double(64.0),
                },
                P {
                    key: 207,
                    value: V::Double(32.0),
                },
            ],
        },
        R {
            type_key: 1,
            properties: vec![
                P {
                    key: 7,
                    value: V::Double(200.0),
                },
                P {
                    key: 8,
                    value: V::Double(200.0),
                },
            ],
        },
    ];
    for x in [40.0, 300.0] {
        records.push(R {
            type_key: 92,
            properties: vec![
                P {
                    key: 13,
                    value: V::Double(x),
                },
                P {
                    key: 14,
                    value: V::Double(40.0),
                },
                P {
                    key: 5,
                    value: V::Uint(0),
                },
                P {
                    key: 197,
                    value: V::Uint(1),
                },
            ],
        });
    }
    records.push(R {
        type_key: 1,
        properties: vec![
            P {
                key: 7,
                value: V::Double(100.0),
            },
            P {
                key: 8,
                value: V::Double(100.0),
            },
        ],
    });
    records.push(R {
        type_key: 60001,
        properties: vec![
            P {
                key: 5,
                value: V::Uint(0),
            },
            P {
                key: 206,
                value: V::Uint(0),
            },
            P {
                key: 60003,
                value: V::Uint(1),
            },
        ],
    });
    let bytes = nuxie_binary::encode_runtime_file(
        &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
    )
    .unwrap();
    type Snapshot = (usize, usize, usize, u32);
    unsafe extern "C" fn collect(data: *mut c_void, info: *const NuxVideoInfo) {
        let info = unsafe { &*info };
        unsafe { &mut *data.cast::<Vec<Snapshot>>() }.push((
            info.component_id,
            info.source_artboard_index,
            info.source_component_id,
            info.wants_play,
        ));
    }
    unsafe extern "C" fn discard(_: *mut c_void, _: *const NuxVideoAction) {}
    let (mut file, mut artboard, mut player) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    unsafe {
        assert_eq!(
            import_video(
                bytes.as_ptr(),
                bytes.len(),
                &NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
        let mut first: Vec<Snapshot> = Vec::new();
        assert_eq!(
            nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut first).cast()),
            NuxStatus::Ok
        );
        assert_eq!(first.len(), 2);
        assert_ne!(first[0].0, first[1].0);
        let mut step_result = ptr::null_mut();
        assert_eq!(
            nux_player_step(player, &NuxPlayerStep::default(), &mut step_result),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(step_result), NuxStatus::Ok);
        let mut visibility = Vec::new();
        for video in &first {
            let mut visible = 99;
            assert_eq!(
                nux_player_video_is_visible(player, video.0, 0.0, 0.0, 200.0, 200.0, &mut visible),
                NuxStatus::Ok
            );
            visibility.push(visible);
        }
        visibility.sort();
        assert_eq!(
            visibility,
            [0, 1],
            "Nested instances use their mounted transforms before decoding"
        );
        assert!(
            first
                .iter()
                .all(|video| (video.1, video.2, video.3) == (1, 1, 1))
        );
        assert_eq!(
            nux_player_video_command(player, first[0].0, 1, 0.0, 0),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_step(
                player,
                first[0].0,
                0,
                0,
                0.0,
                Some(discard),
                ptr::null_mut()
            ),
            NuxStatus::Ok
        );
        let mut after: Vec<Snapshot> = Vec::new();
        assert_eq!(
            nux_player_visit_videos(player, Some(collect), ptr::from_mut(&mut after).cast()),
            NuxStatus::Ok
        );
        assert_eq!(after, vec![(first[0].0, 1, 1, 0), (first[1].0, 1, 1, 1)]);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[test]
fn readiness_uses_live_failure_and_bounded_authored_wait() {
    unsafe {
        let bytes = scene_with_readiness(1);
        let (mut file, mut artboard, mut player) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            import_video(
                bytes.as_ptr(),
                bytes.len(),
                &NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
        let mut state = 99;
        for (elapsed, optional, expected) in [(0.0, 0, 0), (1.999, 0, 0), (2.0, 0, 3), (2.0, 1, 2)]
        {
            assert_eq!(
                nux_player_video_readiness(player, 1, elapsed, 2.0, optional, &mut state),
                NuxStatus::Ok
            );
            assert_eq!(state, expected);
        }
        for (elapsed, timeout, optional) in [
            (f64::NAN, 2.0, 0),
            (-1.0, 2.0, 0),
            (0.0, 61.0, 0),
            (0.0, 2.0, 2),
        ] {
            state = 99;
            assert_eq!(
                nux_player_video_readiness(player, 1, elapsed, timeout, optional, &mut state),
                NuxStatus::InvalidArgument
            );
            assert_eq!(state, 99);
        }
        assert_eq!(
            nux_player_video_readiness(player, 12345, 0.0, 2.0, 0, &mut state),
            NuxStatus::NotFound
        );
        assert_eq!(
            nux_player_video_readiness(player, 1, 0.0, 2.0, 0, ptr::null_mut()),
            NuxStatus::NullArgument
        );
        let mut probe = Probe::default();
        assert_eq!(
            nux_player_video_step(
                player,
                1,
                6,
                0,
                0.0,
                Some(action),
                ptr::from_mut(&mut probe).cast()
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_player_video_readiness(player, 1, 0.0, 2.0, 0, &mut state),
            NuxStatus::Ok
        );
        assert_eq!(
            state, 3,
            "Failure resolves required readiness before the deadline"
        );
        assert_eq!(
            nux_player_video_readiness(player, 1, 0.0, 2.0, 1, &mut state),
            NuxStatus::Ok
        );
        assert_eq!(state, 2);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[test]
fn video_visibility_queries_work_before_decode_and_preserve_output_on_invalid_input() {
    let bytes = scene();
    let (mut file, mut artboard, mut player) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    unsafe {
        assert_eq!(
            import_video(
                bytes.as_ptr(),
                bytes.len(),
                &NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
        let mut step_result = ptr::null_mut();
        assert_eq!(
            nux_player_step(
                player,
                &NuxPlayerStep {
                    struct_size: size_of::<NuxPlayerStep>() as u32,
                    correlation_id: 0,
                    inputs: ptr::null(),
                    input_count: 0,
                    pointers: ptr::null(),
                    pointer_count: 0,
                    elapsed_seconds: 0.0,
                    focus_inputs: std::ptr::null(),
                    focus_input_count: 0,
                },
                &mut step_result
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(step_result), NuxStatus::Ok);
        let mut visible = 99;
        assert_eq!(
            nux_player_video_is_visible(player, 1, 0.0, 0.0, 64.0, 32.0, &mut visible),
            NuxStatus::Ok
        );
        assert_eq!(visible, 1);
        assert_eq!(
            nux_player_video_is_visible(player, 1, 100.0, 100.0, 200.0, 200.0, &mut visible),
            NuxStatus::Ok
        );
        assert_eq!(visible, 0);
        visible = 99;
        assert_eq!(
            nux_player_video_is_visible(player, 1, f32::NAN, 0.0, 64.0, 32.0, &mut visible),
            NuxStatus::InvalidArgument
        );
        assert_eq!(visible, 99);
        assert_eq!(
            nux_player_video_is_visible(player, 1, 0.0, 0.0, 64.0, 32.0, ptr::null_mut()),
            NuxStatus::NullArgument
        );
        assert_eq!(
            nux_player_video_is_visible(player, 999, 0.0, 0.0, 64.0, 32.0, &mut visible),
            NuxStatus::NotFound
        );
        assert_eq!(visible, 99);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

#[test]
fn published_video_is_visible_before_decode() {
    let bytes = include_bytes!("fixtures/published-video.nux");
    let (mut file, mut artboard, mut player) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    unsafe {
        assert_eq!(
            import_video(
                bytes.as_ptr(),
                bytes.len(),
                &NuxRenderCallbacks::default(),
                &mut file
            ),
            NuxStatus::Ok
        );
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);
        let mut step_result = ptr::null_mut();
        assert_eq!(
            nux_player_step(
                player,
                &NuxPlayerStep {
                    struct_size: size_of::<NuxPlayerStep>() as u32,
                    correlation_id: 0,
                    inputs: ptr::null(),
                    input_count: 0,
                    pointers: ptr::null(),
                    pointer_count: 0,
                    elapsed_seconds: 0.0,
                    focus_inputs: std::ptr::null(),
                    focus_input_count: 0,
                },
                &mut step_result
            ),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_step_result_free(step_result), NuxStatus::Ok);
        let mut visible = 99;
        assert_eq!(
            nux_player_video_is_visible(player, 5, 0.0, 0.0, 320.0, 640.0, &mut visible),
            NuxStatus::Ok
        );
        assert_eq!(visible, 1);
        assert_eq!(
            nux_player_video_is_visible(player, 5, 1000.0, 1000.0, 1100.0, 1100.0, &mut visible),
            NuxStatus::Ok
        );
        assert_eq!(visible, 0);
        assert_eq!(nux_player_free(player), NuxStatus::Ok);
        assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
        assert_eq!(nux_file_free(file), NuxStatus::Ok);
    }
}

/// Argument, renderer-domain and generation rules of the hardware buffer
/// entry point. Host builds have no hardware buffers, so a frame that passes
/// every check reports RuntimeError; frames of an old generation are ignored
/// before any buffer is touched.
#[cfg(feature = "android-vulkan")]
#[test]
fn android_hardware_buffer_frames_validate_before_importing() {
    unsafe {
        let (mut renderer, mut other, mut result) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        let status = nux_renderer_new_android_vulkan(64, 32, &mut renderer, &mut result);
        nux_capi_result_free(result);
        if status != NuxStatus::Ok {
            assert!(
                std::env::var_os("NUXIE_REQUIRE_LIVE_VULKAN_TESTS").is_none(),
                "Vulkan unavailable: {status:?}"
            );
            return;
        }
        assert_eq!(
            nux_renderer_new_android_vulkan(64, 32, &mut other, &mut result),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        let bytes = scene();
        let capabilities = NuxVideoPlaybackCapabilities {
            playback_available: 1,
            ..Default::default()
        };
        let (mut file, mut artboard, mut player) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            nux_file_import_android_vulkan(
                renderer,
                bytes.as_ptr(),
                bytes.len(),
                &NuxFileImportConfig {
                    video_playback: &capabilities,
                    ..Default::default()
                },
                &mut file,
                &mut result
            ),
            NuxStatus::Ok
        );
        nux_capi_result_free(result);
        assert_eq!(
            nux_artboard_instance_new(file, 0, &mut artboard),
            NuxStatus::Ok
        );
        assert_eq!(nux_player_new_static(artboard, &mut player), NuxStatus::Ok);

        // Any non-null pointer reaches the checks; none of these read it.
        let mut stand_in = 0u8;
        let mut frame = NuxVideoHardwareBufferFrame {
            struct_size: std::mem::size_of::<NuxVideoHardwareBufferFrame>() as u32,
            generation: 0,
            presentation_seconds: 0.5,
            hardware_buffer: ptr::from_mut(&mut stand_in).cast(),
            crop_left: 0,
            crop_top: 0,
            crop_right: 64,
            crop_bottom: 32,
            rotation_degrees: 0,
            display_width: 0,
            display_height: 0,
            color_matrix: 1,
            color_range: 1,
        };
        let present = |renderer, frame: &NuxVideoHardwareBufferFrame| {
            nux_player_video_present_android_hardware_buffer(renderer, player, 1, frame)
        };
        assert_eq!(present(other, &frame), NuxStatus::HandleMismatch);
        assert_eq!(
            nux_player_video_present_android_hardware_buffer(renderer, player, 1, ptr::null()),
            NuxStatus::NullArgument
        );
        frame.struct_size -= 4;
        assert_eq!(present(renderer, &frame), NuxStatus::InvalidStructSize);
        frame.struct_size += 4;
        let buffer = frame.hardware_buffer;
        frame.hardware_buffer = ptr::null_mut();
        assert_eq!(present(renderer, &frame), NuxStatus::NullArgument);
        frame.hardware_buffer = buffer;
        frame.rotation_degrees = 45;
        assert_eq!(present(renderer, &frame), NuxStatus::InvalidArgument);
        frame.rotation_degrees = 90;
        frame.display_width = 64;
        assert_eq!(
            present(renderer, &frame),
            NuxStatus::InvalidArgument,
            "a display size is both zero or both set"
        );
        frame.display_height = 128;
        for (matrix, range) in [(0, 1), (1, 0), (4, 1), (1, 3)] {
            frame.color_matrix = matrix;
            frame.color_range = range;
            assert_eq!(
                present(renderer, &frame),
                NuxStatus::InvalidArgument,
                "{matrix}/{range}"
            );
        }
        frame.color_matrix = 2;
        frame.color_range = 1;
        frame.presentation_seconds = -1.0;
        assert_eq!(present(renderer, &frame), NuxStatus::InvalidArgument);
        frame.presentation_seconds = 0.5;
        frame.generation = 999;
        assert_eq!(
            present(renderer, &frame),
            NuxStatus::Ok,
            "an old generation's frame is ignored"
        );
        frame.generation = 0;
        assert_eq!(present(renderer, &frame), NuxStatus::RuntimeError);

        nux_player_free(player);
        nux_artboard_instance_free(artboard);
        nux_file_free(file);
        nux_renderer_android_vulkan_free(renderer);
        nux_renderer_android_vulkan_free(other);
    }
}

/// A record of `owner` with each property named.
fn named_record(owner: &str, properties: Vec<(&str, V)>) -> R {
    let definition = nuxie_schema::definition_by_name(owner).unwrap();
    let key = |name: &str| {
        std::iter::once(definition.name)
            .chain(definition.ancestors.iter().copied())
            .filter_map(nuxie_schema::definition_by_name)
            .flat_map(|definition| definition.properties)
            .find(|property| property.name == name)
            .unwrap_or_else(|| panic!("{owner}.{name}"))
            .key
            .int
    };
    R {
        type_key: definition.type_key.int,
        properties: properties
            .into_iter()
            .map(|(name, value)| P {
                key: key(name),
                value,
            })
            .collect(),
    }
}

/// A file with a video asset "clip" whose artboard, 200 by 200, holds a box
/// (1) with its style (2) and a video (3) of "clip" that plays at once; or,
/// when `empty`, nothing.
fn clip_scene(empty: bool) -> Vec<u8> {
    let mut records = vec![
        named_record("Backboard", vec![]),
        named_record(
            "VideoAsset",
            vec![
                ("name", V::String("clip".into())),
                ("sourceKey", V::String("assets/clip.mp4".into())),
                ("width", V::Double(64.0)),
                ("height", V::Double(32.0)),
            ],
        ),
        named_record(
            "Artboard",
            vec![("width", V::Double(200.0)), ("height", V::Double(200.0))],
        ),
    ];
    if !empty {
        records.extend([
            named_record(
                "LayoutComponent",
                vec![("parentId", V::Uint(0)), ("styleId", V::Uint(2))],
            ),
            named_record("LayoutComponentStyle", vec![("parentId", V::Uint(1))]),
            named_record(
                "Video",
                vec![
                    ("parentId", V::Uint(1)),
                    ("assetId", V::Uint(0)),
                    ("autoplay", V::Uint(1)),
                ],
            ),
        ]);
    }
    nuxie_binary::encode_runtime_file(
        &nuxie_binary::RuntimeFile::from_fixture_records(records).unwrap(),
    )
    .unwrap()
}

/// Command buffers a driver applies to its artboard's root, one in the
/// first round of each step, with the status of each.
#[derive(Default)]
struct Batches {
    buffers: std::collections::VecDeque<Vec<u8>>,
    statuses: Vec<NuxStatus>,
}

unsafe extern "C" fn apply_next_batch(
    context: *mut c_void,
    round: *const NuxPlayerDriverRound,
    writer: *mut NuxSceneWriter,
) -> NuxStatus {
    let batches = unsafe { &mut *context.cast::<Batches>() };
    if unsafe { (*round).index } != 0 {
        return NuxStatus::Ok;
    }
    let Some(bytes) = batches.buffers.pop_front() else {
        return NuxStatus::Ok;
    };
    let root = NuxSceneObject {
        struct_size: size_of::<NuxSceneObject>() as u32,
        local_id: 0,
        path: ptr::null(),
        path_len: 0,
        row_keys: ptr::null(),
        row_key_count: 0,
        created_id: 0,
        object_kind: NUX_SCENE_COMMAND_OBJECT_LOADED,
    };
    let mut outcome: NuxSceneCommandOutcome = unsafe { std::mem::zeroed() };
    outcome.struct_size = size_of::<NuxSceneCommandOutcome>() as u32;
    let status = unsafe {
        nux_scene_writer_apply_commands(writer, &root, bytes.as_ptr(), bytes.len(), &mut outcome)
    };
    batches.statuses.push(status);
    NuxStatus::Ok
}

/// What the host reads of a video other than where it is.
#[derive(Debug, PartialEq)]
struct Listed {
    asset: u32,
    generation: u64,
    state: u32,
    wants_play: u32,
    volume: f32,
    rate: f32,
    muted: u32,
    source_key: String,
    content_type: String,
    priority: u32,
    readiness: u32,
    source_artboard_index: usize,
}

unsafe extern "C" fn list_video(data: *mut c_void, info: *const NuxVideoInfo) {
    let listed = unsafe { &mut *data.cast::<Vec<(usize, Listed)>>() };
    let info = unsafe { &*info };
    let text = |view: NuxStringView| {
        String::from_utf8(
            unsafe { std::slice::from_raw_parts(view.data.cast::<u8>(), view.len) }.to_vec(),
        )
        .unwrap()
    };
    listed.push((
        info.component_id,
        Listed {
            asset: info.asset_id,
            generation: info.generation,
            state: info.state,
            wants_play: info.wants_play,
            volume: info.volume,
            rate: info.rate,
            muted: info.muted,
            source_key: text(info.source_key),
            content_type: text(info.content_type),
            priority: info.priority,
            readiness: info.readiness,
            source_artboard_index: info.source_artboard_index,
        },
    ));
}

unsafe fn listed_videos(player: *mut NuxPlayer) -> Vec<(usize, Listed)> {
    let mut listed = Vec::new();
    assert_eq!(
        unsafe {
            nux_player_visit_videos(player, Some(list_video), ptr::from_mut(&mut listed).cast())
        },
        NuxStatus::Ok
    );
    listed
}

unsafe fn step_once(player: *mut NuxPlayer) {
    let step = NuxPlayerStep {
        elapsed_seconds: 1.0 / 60.0,
        ..NuxPlayerStep::default()
    };
    let mut result = ptr::null_mut();
    unsafe {
        assert_eq!(nux_player_step(player, &step, &mut result), NuxStatus::Ok);
        nux_player_step_result_free(result);
    }
}

/// UNIV-8236: a video made by command on the scene writer is listed by
/// `nux_player_visit_videos` as the same video loaded from a file is, and
/// takes decoder steps; once its box is dropped it is gone from the list
/// and its id takes no step or command.
#[test]
fn a_video_made_by_command_is_listed_as_the_files_and_leaves_when_dropped() {
    use nuxie_runtime::page_player::command_buffer::encode_commands;
    use nuxie_runtime::source::artboard::{Command, CommandValue, ObjectRef};
    unsafe extern "C" fn discard(_: *mut c_void, _: *const NuxVideoAction) {}
    let kind = |name: &str| nuxie_schema::definition_by_name(name).unwrap().type_key.int;
    let key =
        |owner: &str, name: &str| named_record(owner, vec![(name, V::Uint(0))]).properties[0].key;
    let made = encode_commands(&[
        Command::Create {
            id: 1,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: None,
        },
        Command::Create {
            id: 2,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(1)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(1),
            property: key("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(2)),
        },
        Command::Create {
            id: 3,
            kind: kind("Video"),
            parent: Some(ObjectRef::Id(1)),
            after: Some(ObjectRef::Id(2)),
        },
        Command::Set {
            object: ObjectRef::Id(3),
            property: key("Video", "assetId"),
            value: CommandValue::Asset("clip".into()),
        },
        Command::Set {
            object: ObjectRef::Id(3),
            property: key("Video", "autoplay"),
            value: CommandValue::Unsigned(1),
        },
    ])
    .unwrap();
    let dropped = encode_commands(&[Command::Drop {
        exit: None,
        element: ObjectRef::Id(1),
    }])
    .unwrap();
    let mut batches = Box::new(Batches {
        buffers: [made, dropped].into(),
        statuses: Vec::new(),
    });
    let mut handles = Vec::new();
    let mut players = Vec::new();
    for empty in [false, true] {
        let bytes = clip_scene(empty);
        let (mut file, mut artboard, mut player) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        unsafe {
            assert_eq!(
                import_video(
                    bytes.as_ptr(),
                    bytes.len(),
                    &NuxRenderCallbacks::default(),
                    &mut file
                ),
                NuxStatus::Ok
            );
            assert_eq!(
                nux_artboard_instance_new(file, 0, &mut artboard),
                NuxStatus::Ok
            );
            assert_eq!(nux_player_new_default(artboard, &mut player), NuxStatus::Ok);
            if empty {
                let driver = NuxPlayerDriver {
                    struct_size: size_of::<NuxPlayerDriver>() as u32,
                    context: (&raw mut *batches).cast::<c_void>(),
                    drive: Some(apply_next_batch),
                    release: None,
                };
                assert_eq!(nux_player_driver_set(player, &driver), NuxStatus::Ok);
            }
            step_once(player);
        }
        handles.push((file, artboard));
        players.push(player);
    }
    let (from_file, by_command) = (players[0], players[1]);
    unsafe {
        assert_eq!(batches.statuses, [NuxStatus::Ok]);
        let file_listed = listed_videos(from_file);
        let made_listed = listed_videos(by_command);
        assert_eq!(file_listed.len(), 1);
        assert_eq!(made_listed.len(), 1);
        assert_eq!(made_listed[0].1, file_listed[0].1);
        assert_eq!(made_listed[0].1.wants_play, 1);
        let id = made_listed[0].0;
        assert_eq!(
            nux_player_video_step(by_command, id, 0, 0, 0.0, Some(discard), ptr::null_mut()),
            NuxStatus::Ok
        );

        step_once(by_command);
        assert_eq!(batches.statuses, [NuxStatus::Ok, NuxStatus::Ok]);
        assert!(listed_videos(by_command).is_empty());
        assert_eq!(
            nux_player_video_step(by_command, id, 0, 0, 0.0, Some(discard), ptr::null_mut()),
            NuxStatus::NotFound
        );
        assert_eq!(
            nux_player_video_command(by_command, id, 1, 0.0, 0),
            NuxStatus::NotFound
        );
        for (player, (file, artboard)) in players.into_iter().zip(handles) {
            assert_eq!(nux_player_free(player), NuxStatus::Ok);
            assert_eq!(nux_artboard_instance_free(artboard), NuxStatus::Ok);
            assert_eq!(nux_file_free(file), NuxStatus::Ok);
        }
    }
}
