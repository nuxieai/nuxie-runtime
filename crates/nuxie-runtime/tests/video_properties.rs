use nuxie_runtime::{
    source::{core::CoreArena, generated::core_registry::CoreRegistry},
    video::{Video, playback::DecoderAction},
};

#[test]
fn video_properties_write_the_decoder_queue_and_clamp_runtime_volume() {
    let arena = CoreArena::default();
    let video = arena.insert(Video::default());
    video.with_downcast_mut::<Video, _>(|v| v.playback.opened(0, 12.5));
    CoreRegistry::set_bool_handle(&video, 60005, true);
    assert_eq!(CoreRegistry::get_bool_handle(&video, 60005), Some(true));
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(v.playback.drain_actions(), vec![DecoderAction::Volume(0.0)]);
    });
    CoreRegistry::set_bool_handle(&video, 60005, false);
    CoreRegistry::set_double_handle(&video, 60006, 0.5);
    CoreRegistry::set_double_handle(&video, 60006, 2.0);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60006), Some(1.0));
    CoreRegistry::set_double_handle(&video, 60006, -0.5);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60006), Some(0.0));
    CoreRegistry::set_double_handle(&video, 60006, 0.6);
    CoreRegistry::set_double_handle(&video, 60006, f32::NAN);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60006), Some(0.6));
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(
            v.playback.drain_actions(),
            vec![
                DecoderAction::Volume(1.0),
                DecoderAction::Volume(0.5),
                DecoderAction::Volume(1.0),
                DecoderAction::Volume(0.0),
                DecoderAction::Volume(0.6),
            ]
        );
    });
}

#[test]
fn video_properties_expose_decoder_metadata_and_state() {
    let arena = CoreArena::default();
    let video = arena.insert(Video::default());
    assert_eq!(CoreRegistry::get_bool_handle(&video, 60016), Some(true));
    assert_eq!(CoreRegistry::get_double_handle(&video, 60018), Some(0.0));
    video.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 12.5);
        v.playback.ended(0);
    });
    assert_eq!(CoreRegistry::get_double_handle(&video, 60018), Some(12.5));
    assert_eq!(CoreRegistry::get_double_handle(&video, 60020), Some(6.0));
    assert_eq!(CoreRegistry::get_bool_handle(&video, 60019), Some(true));
    CoreRegistry::set_double_handle(&video, 60018, 1.0);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60018), Some(12.5));
}

#[test]
fn schema_typed_video_boolean_writes_reach_playback() {
    use nuxie_schema::{CoreRegistryFieldKind, definition_by_name};
    let arena = CoreArena::default();
    let video = arena.insert(Video::default());
    let definition = definition_by_name("Video").unwrap();
    for key in [60004, 60005] {
        let property = definition
            .properties
            .iter()
            .find(|p| p.key.int == key)
            .unwrap();
        // Dispatch as schema consumers do, rather than assuming the field family.
        match CoreRegistryFieldKind::from_property(property).unwrap() {
            CoreRegistryFieldKind::Bool => {
                CoreRegistry::set_bool_handle(&video, key.into(), true);
            }
            CoreRegistryFieldKind::Uint => {
                CoreRegistry::set_uint_handle(&video, key.into(), 1);
            }
            other => panic!("unexpected video flag type: {other:?}"),
        }
        assert_eq!(
            CoreRegistry::get_bool_handle(&video, key.into()),
            Some(true),
            "schema write to {key}"
        );
    }
}

#[test]
fn video_loop_bounds_reject_empty_ranges_and_zero_end_uses_duration() {
    use nuxie_runtime::video::properties::{LOOP, LOOP_END, LOOP_START, PAUSED, Write};
    let mut video = Video::default();
    video.playback.opened(0, 12.5);
    for start in [12.5, 13.0] {
        assert!(
            video
                .write_property(Write::Number(LOOP_START, start))
                .is_err()
        );
    }
    video
        .write_property(Write::Number(LOOP_START, 3.0))
        .unwrap();
    for end in [2.0, 3.0] {
        assert!(video.write_property(Write::Number(LOOP_END, end)).is_err());
    }
    video.write_property(Write::Number(LOOP_END, 0.0)).unwrap();
    video.write_property(Write::Bool(LOOP, true)).unwrap();
    video.write_property(Write::Bool(PAUSED, false)).unwrap();
    video.playback.drain_actions();
    let generation = video.playback.generation();
    assert!(video.playback.accept_frame(generation, 12.4));
    assert!(!video.playback.accept_frame(generation, 12.5));
    let actions = video.playback.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, DecoderAction::Seek { seconds: 3.0, .. }))
    );
}

#[test]
fn authored_paused_and_position_survive_later_fields_and_instancing() {
    use nuxie_runtime::source::core::{CoreObject, binary_reader::BinaryReader};
    let mut video = Video::default();
    assert!(video.deserialize(60016, &mut BinaryReader::new(&[0])));
    assert!(video.deserialize(60017, &mut BinaryReader::new(&3.0_f32.to_le_bytes())));
    assert!(video.deserialize(60007, &mut BinaryReader::new(&2.0_f32.to_le_bytes())));
    let mut cloned = video.clone_boxed().unwrap();
    assert!(!CoreRegistry::get_bool(&mut *cloned, 60016));
    assert_eq!(CoreRegistry::get_double(&mut *cloned, 60017), 3.0);
    assert_eq!(CoreRegistry::get_double(&mut *cloned, 60007), 2.0);
}

#[test]
fn seeking_to_the_last_frame_still_publishes_the_changed_media_clock_position() {
    use nuxie_runtime::{
        source::{
            data_bind::data_bind::{DataBind, TO_SOURCE},
            viewmodel::viewmodel_instance_number::ViewModelInstanceNumber,
        },
        video::{
            properties::{POSITION, Write},
            sync::{MediaClock, report_media_clock},
        },
    };
    let arena = CoreArena::default();
    let video = arena.insert(Video::default());
    video.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 12.5);
        assert!(v.playback.accept_frame(0, 3.0));
    });
    let number = arena.insert(ViewModelInstanceNumber::default());
    let binding = arena.insert(DataBind::new(TO_SOURCE, 60017, 0));
    binding.with_mut(|b| {
        let b = b.as_data_bind_mut().unwrap();
        b.set_target(Some(video.clone()));
        b.set_source(number.clone());
    });
    DataBind::bind_handle(&binding);
    report_media_clock(
        &video,
        1.0,
        Some(MediaClock {
            generation: 0,
            seconds: 3.2,
            rate: 1.0,
            playing: true,
        }),
    )
    .unwrap();
    DataBind::update_data_bind_handle(&binding, true);
    assert_eq!(CoreRegistry::get_double_handle(&number, 575), Some(3.2));
    video.with_downcast_mut::<Video, _>(|v| {
        v.write_property(Write::Number(POSITION, 3.0)).unwrap();
    });
    Video::flush_property_changes(&video);
    DataBind::update_data_bind_handle(&binding, true);
    assert_eq!(CoreRegistry::get_double_handle(&number, 575), Some(3.0));
}

#[test]
fn synchronization_correction_publishes_follower_position() {
    use nuxie_runtime::{
        source::{
            data_bind::data_bind::{DataBind, TO_SOURCE},
            viewmodel::viewmodel_instance_number::ViewModelInstanceNumber,
        },
        video::{
            playback::Command,
            sync::{MediaClock, SynchronizationGroup, report_media_clock},
        },
    };
    let arena = CoreArena::default();
    let leader = arena.insert(Video::default());
    let follower = arena.insert(Video::default());
    for member in [&leader, &follower] {
        member.with_downcast_mut::<Video, _>(|v| {
            v.playback.opened(0, 12.5);
            v.playback.enqueue(Command::Play).unwrap();
            v.playback.drain_actions();
            v.playback.observed_playing(0);
        });
    }
    let number = arena.insert(ViewModelInstanceNumber::default());
    let binding = arena.insert(DataBind::new(TO_SOURCE, 60017, 0));
    binding.with_mut(|b| {
        let b = b.as_data_bind_mut().unwrap();
        b.set_target(Some(follower.clone()));
        b.set_source(number.clone());
    });
    DataBind::bind_handle(&binding);
    let clock = |seconds| MediaClock {
        generation: 0,
        seconds,
        rate: 1.0,
        playing: true,
    };
    report_media_clock(&follower, 1.0, Some(clock(0.7))).unwrap();
    DataBind::update_data_bind_handle(&binding, true);
    assert_eq!(CoreRegistry::get_double_handle(&number, 575), Some(0.7));
    let mut group =
        SynchronizationGroup::new(leader.clone(), vec![follower.clone()], 0.05, 0.1).unwrap();
    let measurements = group
        .correct(1.0, |member| {
            Some(clock(if member.identity_key() == leader.identity_key() {
                1.0
            } else {
                0.7
            }))
        })
        .unwrap();
    assert!(measurements[0].corrected);
    DataBind::update_data_bind_handle(&binding, true);
    assert_eq!(CoreRegistry::get_double_handle(&number, 575), Some(1.0));
}

#[test]
fn video_rate_clamps_runtime_values_and_preserves_volume_while_muted() {
    let arena = CoreArena::default();
    let video = arena.insert(Video::default());
    video.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 10.0);
        v.playback.drain_actions();
    });

    CoreRegistry::set_double_handle(&video, 60007, 0.1);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60007), Some(0.25));
    CoreRegistry::set_double_handle(&video, 60007, 8.0);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60007), Some(4.0));
    CoreRegistry::set_double_handle(&video, 60007, 1.5);
    CoreRegistry::set_double_handle(&video, 60007, f32::NAN);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60007), Some(1.5));
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(
            v.playback.drain_actions(),
            vec![
                DecoderAction::Rate(0.25),
                DecoderAction::Rate(4.0),
                DecoderAction::Rate(1.5),
            ]
        );
    });

    // Volume writes while muted update stored volume without unmuting decoder output,
    // and restore cleanly upon unmute.
    CoreRegistry::set_bool_handle(&video, 60005, true);
    CoreRegistry::set_double_handle(&video, 60006, 0.35);
    assert_eq!(CoreRegistry::get_double_handle(&video, 60006), Some(0.35));
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(
            v.playback.drain_actions(),
            vec![DecoderAction::Volume(0.0), DecoderAction::Volume(0.0)]
        );
    });
    CoreRegistry::set_bool_handle(&video, 60005, false);
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(
            v.playback.drain_actions(),
            vec![DecoderAction::Volume(0.35)]
        );
    });
}

#[test]
fn unpausing_an_ended_video_rewinds_to_zero_and_replays() {
    use nuxie_runtime::video::playback::PlaybackState;
    let arena = CoreArena::default();
    let video = arena.insert(Video::default());
    video.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 5.0);
        v.playback.drain_actions();
    });
    CoreRegistry::set_bool_handle(&video, 60016, false);
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(v.playback.drain_actions(), vec![DecoderAction::Play]);
        v.playback.observed_playing(0);
        assert!(v.playback.accept_frame(0, 4.9));
        let ended_actions = v.playback.ended(0);
        assert_eq!(ended_actions, vec![DecoderAction::Pause]);
        assert_eq!(v.playback.state(), PlaybackState::Ended);
        assert!(!v.playback.wants_play());
    });
    assert_eq!(CoreRegistry::get_bool_handle(&video, 60016), Some(true));
    assert_eq!(CoreRegistry::get_bool_handle(&video, 60019), Some(true));

    // Unpausing while ended automatically rewinds to 0 and replays.
    CoreRegistry::set_bool_handle(&video, 60016, false);
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(
            v.playback.drain_actions(),
            vec![
                DecoderAction::Seek {
                    seconds: 0.0,
                    generation: 1
                },
                DecoderAction::Play,
            ]
        );
        assert_eq!(v.playback.position(), 0.0);
        assert_eq!(v.playback.state(), PlaybackState::Seeking);
        assert!(v.playback.wants_play());
    });
}

#[test]
fn audio_policy_defaults_to_ambient_and_muted_never_interrupts() {
    use nuxie_runtime::video::playback::{AudioPolicy, Playback, PlaybackSettings};

    assert_eq!(AudioPolicy::default(), AudioPolicy::Ambient);
    assert_eq!(AudioPolicy::Ambient as u32, 0);
    assert_eq!(AudioPolicy::Mix as u32, 1);
    assert_eq!(AudioPolicy::Duck as u32, 2);
    assert_eq!(AudioPolicy::Exclusive as u32, 3);
    assert!(!AudioPolicy::Ambient.is_interrupting());
    assert!(!AudioPolicy::Mix.is_interrupting());
    assert!(AudioPolicy::Duck.is_interrupting());
    assert!(AudioPolicy::Exclusive.is_interrupting());

    let default_settings = PlaybackSettings::default();
    assert_eq!(default_settings.audio_policy, 0);
    assert_eq!(
        default_settings.effective_audio_policy(),
        AudioPolicy::Ambient
    );

    for (raw, expected) in [(2, AudioPolicy::Duck), (3, AudioPolicy::Exclusive)] {
        let mut playback = Playback::new(PlaybackSettings {
            audio_policy: raw,
            muted: true,
            volume: 0.8,
            ..Default::default()
        });
        assert_eq!(playback.effective_audio_policy(), AudioPolicy::Ambient);
        playback
            .write_property(nuxie_runtime::video::properties::Write::Bool(60005, false))
            .unwrap();
        assert_eq!(playback.effective_audio_policy(), expected);
        playback
            .write_property(nuxie_runtime::video::properties::Write::Number(60006, 0.0))
            .unwrap();
        assert_eq!(playback.effective_audio_policy(), AudioPolicy::Ambient);
    }
}

#[test]
fn omitted_poster_wants_paused_first_frame_while_explicit_poster_holds_until_play_or_seek() {
    use nuxie_runtime::source::assets::image_asset::ImageAsset;
    let arena = CoreArena::default();

    // Omitted poster: wants frame 0 even while paused.
    let no_poster = arena.insert(Video::default());
    no_poster.with_downcast_mut::<Video, _>(|v| {
        assert!(!v.has_explicit_poster());
        assert!(!v.holds_explicit_poster());
        assert!(v.wants_paused_first_frame());
        v.playback.opened(0, 6.0);
        assert!(v.wants_paused_first_frame());
    });

    // Explicit poster: holds poster while paused until playback or seek starts.
    let poster_asset = arena.insert(ImageAsset::default());
    let with_poster = arena.insert(Video::default());
    assert!(Video::set_poster_occurrence(
        &with_poster,
        1,
        Some(poster_asset.clone())
    ));
    with_poster.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 6.0);
        assert!(v.has_explicit_poster());
        assert!(v.holds_explicit_poster());
        assert!(!v.wants_paused_first_frame());
    });

    // Seeking releases the explicit poster hold even while still paused.
    CoreRegistry::set_double_handle(&with_poster, 60017, 1.5);
    with_poster.with_downcast_mut::<Video, _>(|v| {
        let actions = v.playback.drain_actions();
        assert_eq!(
            actions,
            vec![DecoderAction::Seek {
                seconds: 1.5,
                generation: 1
            }]
        );
        assert!(v.playback.playback_or_seek_started());
        assert!(!v.holds_explicit_poster());
    });

    // Clearing the explicit poster switches to omitted-poster frame-0 semantics.
    let cleared = arena.insert(Video::default());
    assert!(Video::set_poster_occurrence(
        &cleared,
        1,
        Some(poster_asset)
    ));
    assert!(Video::set_poster_occurrence(&cleared, u32::MAX, None));
    cleared.with_downcast::<Video, _>(|v| {
        assert!(!v.has_explicit_poster());
        assert!(!v.holds_explicit_poster());
        assert!(v.wants_paused_first_frame());
    });
}

#[test]
fn media_events_respect_subscription_mask_and_throttle_timeupdate() {
    use nuxie_runtime::video::playback::{
        Command, MEDIA_EVENT_ALL, MEDIA_EVENT_DURATIONCHANGE, MEDIA_EVENT_ENDED, MEDIA_EVENT_PAUSE,
        MEDIA_EVENT_PLAYING, MEDIA_EVENT_TIMEUPDATE, MediaEvent, Playback, PlaybackSettings,
    };

    let mut playback = Playback::new(PlaybackSettings::default());
    assert_eq!(playback.media_event_mask(), 0);
    assert!(playback.set_media_event_mask(1 << 20).is_err());

    // Disarmed: no media events accumulate.
    playback.opened(0, 10.0);
    playback.observe_timeupdate(0.0, 0.5, true);
    assert_eq!(playback.pop_media_event(), None);

    // Arm all events and exercise lifecycle.
    let mut armed = Playback::new(PlaybackSettings::default());
    armed.set_media_event_mask(MEDIA_EVENT_ALL).unwrap();
    armed.opened(0, 8.0);
    assert_eq!(
        armed.pop_media_event(),
        Some(MediaEvent::DurationChange(8.0))
    );
    assert_eq!(armed.pop_media_event(), None);

    armed.enqueue(Command::Play).unwrap();
    armed.drain_actions();
    armed.observed_playing(0);
    assert_eq!(armed.pop_media_event(), Some(MediaEvent::Playing));

    // timeupdate throttled to >= 250 ms (~4 Hz).
    armed.observe_timeupdate(1.00, 0.1, true);
    armed.observe_timeupdate(1.10, 0.2, true);
    armed.observe_timeupdate(1.24, 0.34, true);
    armed.observe_timeupdate(1.25, 0.35, true);
    assert_eq!(armed.pop_media_event(), Some(MediaEvent::TimeUpdate(0.1)));
    assert_eq!(armed.pop_media_event(), Some(MediaEvent::TimeUpdate(0.35)));
    assert_eq!(armed.pop_media_event(), None);

    // Pause emits pause event.
    armed.enqueue(Command::Pause).unwrap();
    armed.drain_actions();
    assert_eq!(armed.pop_media_event(), Some(MediaEvent::Pause));

    // Ended snaps timeupdate to duration and emits ended event.
    armed.ended(0);
    assert_eq!(armed.pop_media_event(), Some(MediaEvent::TimeUpdate(8.0)));
    assert_eq!(armed.pop_media_event(), Some(MediaEvent::Ended));
    assert_eq!(armed.pop_media_event(), None);

    // Source replacement preserves subscription mask.
    let mask = MEDIA_EVENT_ENDED
        | MEDIA_EVENT_PAUSE
        | MEDIA_EVENT_PLAYING
        | MEDIA_EVENT_TIMEUPDATE
        | MEDIA_EVENT_DURATIONCHANGE;
    assert_eq!(armed.media_event_mask(), mask);
    let next_gen = armed.replace_source_preserving_intent().unwrap();
    assert_eq!(armed.media_event_mask(), mask);
    assert_eq!(
        armed.pop_media_event(),
        Some(MediaEvent::DurationChange(0.0))
    );
    armed.opened(next_gen, 12.0);
    assert_eq!(
        armed.pop_media_event(),
        Some(MediaEvent::DurationChange(12.0))
    );
}

#[test]
fn position_property_seeks_only_on_change_and_clamps_negative_to_zero() {
    let arena = CoreArena::default();
    let video = arena.insert(Video::default());
    video.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 10.0);
        v.playback.drain_actions();
    });

    // Unchanged position (0.0 -> 0.0) does not enqueue a seek.
    CoreRegistry::set_double_handle(&video, 60017, 0.0);
    video.with_downcast_mut::<Video, _>(|v| {
        assert!(v.playback.drain_actions().is_empty());
    });

    // Changed position seeks once; writing the same target again does not re-seek.
    CoreRegistry::set_double_handle(&video, 60017, 2.5);
    CoreRegistry::set_double_handle(&video, 60017, 2.5);
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(
            v.playback.drain_actions(),
            vec![DecoderAction::Seek {
                seconds: 2.5,
                generation: 1
            }]
        );
    });

    // Negative position clamps to 0.0 cleanly.
    CoreRegistry::set_double_handle(&video, 60017, -3.0);
    video.with_downcast_mut::<Video, _>(|v| {
        assert_eq!(
            v.playback.drain_actions(),
            vec![DecoderAction::Seek {
                seconds: 0.0,
                generation: 2
            }]
        );
    });
}

#[test]
fn replace_source_preserving_intent_keeps_reactive_props_and_resets_position() {
    use nuxie_runtime::video::playback::{AudioPolicy, Command, Playback, PlaybackSettings};

    let mut playback = Playback::new(PlaybackSettings {
        autoplay: false,
        audio_policy: AudioPolicy::Duck as u32,
        ..Default::default()
    });
    playback.opened(0, 10.0);
    playback.drain_actions();
    playback.enqueue(Command::Mute(true)).unwrap();
    playback.enqueue(Command::Loop(true)).unwrap();
    playback.enqueue(Command::Volume(0.45)).unwrap();
    playback.enqueue(Command::Rate(1.75)).unwrap();
    playback.enqueue(Command::Seek(4.0)).unwrap();
    playback.enqueue(Command::Play).unwrap();

    // Even before drain_actions(), queued reactive props survive replace_source_preserving_intent.
    let next_gen = playback.replace_source_preserving_intent().unwrap();
    assert_eq!(playback.position(), 0.0);
    assert_eq!(playback.duration(), None);
    assert_eq!(playback.source_generation(), 1);
    assert_eq!(playback.decoder_generation(), 1);
    assert!(playback.wants_play());
    let settings = playback.settings();
    assert!(settings.muted);
    assert!(settings.looping);
    assert_eq!(settings.volume, 0.45);
    assert_eq!(settings.rate, 1.75);
    assert_eq!(settings.audio_policy, AudioPolicy::Duck as u32);
    assert_eq!(playback.effective_audio_policy(), AudioPolicy::Ambient);

    let opened_actions = playback.opened(next_gen, 6.0);
    assert_eq!(
        opened_actions,
        vec![
            DecoderAction::Rate(1.75),
            DecoderAction::Volume(0.0),
            DecoderAction::Play,
        ]
    );

    // An explicitly paused autoplay video remains paused across source replacement.
    let mut autoplay_paused = Playback::new(PlaybackSettings {
        autoplay: true,
        ..Default::default()
    });
    autoplay_paused.opened(0, 5.0);
    autoplay_paused.drain_actions();
    autoplay_paused.enqueue(Command::Pause).unwrap();
    autoplay_paused.drain_actions();
    let gen2 = autoplay_paused.replace_source_preserving_intent().unwrap();
    assert!(!autoplay_paused.wants_play());
    assert!(
        !autoplay_paused
            .opened(gen2, 5.0)
            .contains(&DecoderAction::Play)
    );
}

#[test]
fn deserialize_and_write_property_clamp_volume_rate_position_and_ignore_non_finite() {
    use nuxie_runtime::{
        source::core::{CoreObject, binary_reader::BinaryReader},
        video::{
            playback::PlaybackState,
            properties::{POSITION, RATE, VOLUME, Write},
        },
    };

    // Out-of-range finite values during deserialize clamp cleanly without failing.
    let mut low = Video::default();
    assert!(low.deserialize(VOLUME, &mut BinaryReader::new(&(-0.5_f32).to_le_bytes())));
    assert!(low.deserialize(RATE, &mut BinaryReader::new(&0.0_f32.to_le_bytes())));
    assert!(low.deserialize(POSITION, &mut BinaryReader::new(&(-2.0_f32).to_le_bytes())));
    assert_eq!(low.playback.state(), PlaybackState::Opening);
    assert_eq!(low.property_number(VOLUME), Some(0.0));
    assert_eq!(low.property_number(RATE), Some(0.25));
    assert_eq!(low.property_number(POSITION), Some(0.0));

    let mut high = Video::default();
    assert!(high.deserialize(VOLUME, &mut BinaryReader::new(&1.5_f32.to_le_bytes())));
    assert!(high.deserialize(RATE, &mut BinaryReader::new(&8.0_f32.to_le_bytes())));
    assert_eq!(high.playback.state(), PlaybackState::Opening);
    assert_eq!(high.property_number(VOLUME), Some(1.0));
    assert_eq!(high.property_number(RATE), Some(4.0));

    // Non-finite values during deserialize are ignored, keeping defaults (1.0 / 1.0 / 0.0).
    let mut non_finite = Video::default();
    assert!(non_finite.deserialize(VOLUME, &mut BinaryReader::new(&f32::NAN.to_le_bytes())));
    assert!(non_finite.deserialize(RATE, &mut BinaryReader::new(&f32::INFINITY.to_le_bytes())));
    assert!(non_finite.deserialize(
        POSITION,
        &mut BinaryReader::new(&f32::NEG_INFINITY.to_le_bytes())
    ));
    assert_eq!(non_finite.playback.state(), PlaybackState::Opening);
    assert_eq!(non_finite.property_number(VOLUME), Some(1.0));
    assert_eq!(non_finite.property_number(RATE), Some(1.0));
    assert_eq!(non_finite.property_number(POSITION), Some(0.0));

    // Direct Write::Number path also clamps finite values and rejects non-finite.
    let mut direct = Video::default();
    direct.playback.opened(0, 10.0);
    direct.playback.drain_actions();
    direct.write_property(Write::Number(VOLUME, 2.5)).unwrap();
    direct.write_property(Write::Number(RATE, 0.05)).unwrap();
    direct
        .write_property(Write::Number(POSITION, -4.0))
        .unwrap();
    assert_eq!(direct.property_number(VOLUME), Some(1.0));
    assert_eq!(direct.property_number(RATE), Some(0.25));
    assert_eq!(direct.property_number(POSITION), Some(0.0));
    assert!(
        direct
            .write_property(Write::Number(VOLUME, f64::NAN))
            .is_err()
    );
    assert!(
        direct
            .write_property(Write::Number(RATE, f64::INFINITY))
            .is_err()
    );
    assert!(
        direct
            .write_property(Write::Number(POSITION, f64::NAN))
            .is_err()
    );
    assert_eq!(direct.playback.state(), PlaybackState::Paused);
}

#[test]
fn video_present_preserves_explicit_poster_and_dynamic_poster_attach_replaces_omitted_frame_zero() {
    use nuxie_render_api::{Factory, PersistentFactory, RecordingFactory, RenderImage};
    use nuxie_runtime::{
        source::{assets::image_asset::ImageAsset, factory::RuntimeFactoryHandle},
        video::properties::{PAUSED, Write},
    };
    use std::rc::Rc;

    let make_png = |w: u32, h: u32| -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&w.to_be_bytes());
        png.extend_from_slice(&h.to_be_bytes());
        png
    };
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let frame_img: Rc<dyn RenderImage> = Rc::from(factory.decode_image(&make_png(4, 4)).unwrap());

    let arena = CoreArena::default();
    let poster_asset = arena.insert(ImageAsset::default());
    {
        let rfh = RuntimeFactoryHandle::from_factory(&mut factory).unwrap();
        let mut poster_bytes = make_png(8, 8);
        poster_asset.with_downcast_mut::<ImageAsset, _>(|a| {
            assert!(a.decode(&mut poster_bytes, &rfh));
        });
    }

    // 1. UNIV-8366 P2: Video::present while holds_explicit_poster() == true keeps
    // the explicit poster displayed and retains frame 0 until playback starts.
    let video = arena.insert(Video::default());
    assert!(Video::set_poster_occurrence(
        &video,
        1,
        Some(poster_asset.clone())
    ));
    video.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 10.0);
        v.playback.drain_actions();
        assert!(v.holds_explicit_poster());
        assert!(!v.present(0, frame_img.clone(), 0.0));
        assert!(v.holds_explicit_poster());
        assert!(!v.has_video_frame());
        assert_eq!(v.render_image().map(|img| img.width()), Some(8));
    });

    // Once playback starts (PAUSED = false), the retained frame promotes immediately.
    video.with_downcast_mut::<Video, _>(|v| {
        v.write_property(Write::Bool(PAUSED, false)).unwrap();
        assert!(!v.holds_explicit_poster());
        assert!(v.has_video_frame());
        assert_eq!(v.render_image().map(|img| img.width()), Some(4));
    });

    // 2. UNIV-8366 P3: Dynamically binding an explicit poster onto a paused video
    // that already presented omitted-poster frame 0 immediately displays the poster,
    // and starting playback restores frame 0.
    let omitted = arena.insert(Video::default());
    omitted.with_downcast_mut::<Video, _>(|v| {
        v.playback.opened(0, 10.0);
        v.playback.drain_actions();
        assert!(v.present(0, frame_img.clone(), 0.0));
        assert!(v.has_video_frame());
        assert_eq!(v.render_image().map(|img| img.width()), Some(4));
    });
    assert!(Video::set_poster_occurrence(
        &omitted,
        2,
        Some(poster_asset.clone())
    ));
    omitted.with_downcast::<Video, _>(|v| {
        assert!(v.holds_explicit_poster());
        assert!(!v.has_video_frame());
        assert_eq!(v.render_image().map(|img| img.width()), Some(8));
    });
    omitted.with_downcast_mut::<Video, _>(|v| {
        v.write_property(Write::Bool(PAUSED, false)).unwrap();
        assert!(!v.holds_explicit_poster());
        assert!(v.has_video_frame());
        assert_eq!(v.render_image().map(|img| img.width()), Some(4));
    });
}

#[test]
fn set_media_event_mask_purges_all_disabled_queued_event_kinds() {
    use nuxie_runtime::video::playback::{
        Command, MEDIA_EVENT_ALL, MEDIA_EVENT_ENDED, MEDIA_EVENT_PAUSE, MediaEvent, Playback,
    };

    let mut playback = Playback::default();
    playback.set_media_event_mask(MEDIA_EVENT_ALL).unwrap();
    playback.opened(0, 5.0); // queues DurationChange(5.0)
    playback.enqueue(Command::Play).unwrap();
    playback.drain_actions();
    playback.observed_playing(0); // queues Playing
    playback.observe_timeupdate(1.0, 1.0, true); // queues TimeUpdate(1.0)
    playback.enqueue(Command::Pause).unwrap();
    playback.drain_actions(); // queues Pause
    playback.ended(0); // queues TimeUpdate(5.0) + Ended

    // Narrow mask to ONLY Pause + Ended: DurationChange, Playing, and TimeUpdate must be purged.
    playback
        .set_media_event_mask(MEDIA_EVENT_PAUSE | MEDIA_EVENT_ENDED)
        .unwrap();
    let mut drained = Vec::new();
    while let Some(event) = playback.pop_media_event() {
        drained.push(event);
    }
    assert_eq!(drained, vec![MediaEvent::Pause, MediaEvent::Ended]);
}
