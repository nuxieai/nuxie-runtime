//! Nuxie-owned video properties. Luau never owns a decoder or source acquisition.
use crate::luau::{Error, UserData, UserDataMethods};
#[cfg(feature = "legacy-runtime")]
use nuxie_runtime::{
    source::core::CoreHandle,
    video::{
        Video,
        playback::{PlaybackEvent, PlaybackState, SuspensionReason},
        properties::{self, Write},
    },
};
use std::{cell::Cell, rc::Rc};

pub(super) struct ScriptVideoControllerUserData {
    controller: Rc<dyn nuxie_runtime::ScriptVideoController>,
    alive: Rc<Cell<bool>>,
    needs_update: Rc<Cell<bool>>,
}

impl ScriptVideoControllerUserData {
    pub(super) fn new(
        controller: Rc<dyn nuxie_runtime::ScriptVideoController>,
        alive: Rc<Cell<bool>>,
        needs_update: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            controller,
            alive,
            needs_update,
        }
    }

    fn ensure_alive(&self) -> Result<(), Error> {
        if !self.alive.get() {
            return Err(Error::RuntimeError(
                "video context has been disposed".into(),
            ));
        }
        if !self.controller.is_alive() {
            return Err(Error::RuntimeError(
                "video occurrence is unavailable".into(),
            ));
        }
        Ok(())
    }
}

impl UserData for ScriptVideoControllerUserData {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("duration", |_, this, ()| {
            this.ensure_alive()?;
            Ok(this.controller.duration())
        });
        methods.add_method("play", |_, this, ()| {
            this.ensure_alive()?;
            this.controller.play();
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("pause", |_, this, ()| {
            this.ensure_alive()?;
            this.controller.pause();
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("seek", |_, this, seconds: f64| {
            this.ensure_alive()?;
            this.controller.seek(seconds);
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("setRate", |_, this, rate: f32| {
            this.ensure_alive()?;
            this.controller.set_rate(rate);
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("setVolume", |_, this, volume: f32| {
            this.ensure_alive()?;
            this.controller.set_volume(volume);
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("setMuted", |_, this, muted: bool| {
            this.ensure_alive()?;
            this.controller.set_muted(muted);
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("setLooping", |_, this, enabled: bool| {
            this.ensure_alive()?;
            this.controller.set_looping(enabled);
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("setLoopRange", |_, this, (start, end): (f64, f64)| {
            this.ensure_alive()?;
            this.controller.set_loop_range(start, end);
            this.needs_update.set(true);
            Ok(())
        });
        methods.add_method("image", |lua, this, ()| {
            this.ensure_alive()?;
            lua.create_userdata(super::lua_image::ScriptedImage::from_video_controller(
                Rc::clone(&this.controller),
            ))
        });
        methods.add_method("caption", |_, this, ()| {
            this.ensure_alive()?;
            Ok(this.controller.caption())
        });
        methods.add_method("position", |_, this, ()| {
            this.ensure_alive()?;
            Ok(this.controller.position())
        });
        methods.add_method("state", |_, this, ()| {
            this.ensure_alive()?;
            Ok(this.controller.state())
        });
        methods.add_method("isResourceLimited", |_, this, ()| {
            this.ensure_alive()?;
            Ok(this.controller.is_resource_limited())
        });
        methods.add_method("wantsPlay", |_, this, ()| {
            this.ensure_alive()?;
            Ok(this.controller.wants_play())
        });
        methods.add_method("nextEvent", |_, this, ()| {
            this.ensure_alive()?;
            Ok(this.controller.next_event())
        });
    }
}

#[cfg(feature = "legacy-runtime")]
pub(super) struct ScriptVideo {
    handle: CoreHandle,
    alive: Rc<Cell<bool>>,
    needs_update: Rc<Cell<bool>>,
}
#[cfg(feature = "legacy-runtime")]
impl ScriptVideo {
    pub(super) fn new(
        handle: CoreHandle,
        alive: Rc<Cell<bool>>,
        needs_update: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            handle,
            alive,
            needs_update,
        }
    }
    #[cfg(all(test, feature = "compiler"))]
    pub(super) fn handle(&self) -> &CoreHandle {
        &self.handle
    }
    fn with<R>(&self, operation: impl FnOnce(&mut Video) -> R) -> Result<R, Error> {
        if !self.alive.get() {
            return Err(Error::RuntimeError(
                "video context has been disposed".into(),
            ));
        }
        self.handle
            .with_downcast_mut::<Video, _>(operation)
            .ok_or_else(|| Error::RuntimeError("video occurrence is unavailable".into()))
    }
    /// A numeric property. Every key this binding reads is numeric, so
    /// `None` is not reached; if it were, it is a script error.
    fn number(&self, key: u16) -> Result<f64, Error> {
        self.with(|v| v.property_number(key))?
            .ok_or_else(|| Error::RuntimeError("video property is unavailable".into()))
    }
    fn write(&self, value: Write) -> Result<(), Error> {
        self.with(|v| v.write_property(value))?
            .map_err(|error| Error::RuntimeError(format!("video command: {error:?}")))?;
        Video::flush_property_changes(&self.handle);
        self.needs_update.set(true);
        Ok(())
    }
}
/// Give a test script a `video` global for this occurrence.
#[cfg(all(test, feature = "compiler", feature = "legacy-runtime"))]
pub(crate) fn install_test_video(lua: &crate::luau::Lua, video: CoreHandle) {
    let video = ScriptVideo::new(video, Rc::new(Cell::new(true)), Rc::new(Cell::new(false)));
    lua.globals()
        .set("video", lua.create_userdata(video).unwrap())
        .unwrap();
}
#[cfg(feature = "legacy-runtime")]
pub(super) struct ScriptVideoGroup {
    group: Rc<nuxie_runtime::video::sync::RegisteredSynchronizationGroup>,
    needs_update: Rc<Cell<bool>>,
}
#[cfg(feature = "legacy-runtime")]
impl ScriptVideoGroup {
    pub(super) fn new(
        members: Vec<CoreHandle>,
        alive: Rc<Cell<bool>>,
        needs_update: Rc<Cell<bool>>,
    ) -> Result<Self, Error> {
        let mut members = members.into_iter();
        let leader = members.next().ok_or_else(|| {
            Error::RuntimeError("video group requires a leader and followers".into())
        })?;
        let group = nuxie_runtime::video::sync::RegisteredSynchronizationGroup::new(
            leader,
            members.collect(),
            0.06,
            0.25,
            alive,
        )
        .map_err(|error| Error::RuntimeError(format!("video group: {error:?}")))?;
        Ok(Self {
            group,
            needs_update,
        })
    }
    fn write(&self, value: Write) -> Result<(), Error> {
        self.group
            .write_property(value)
            .map_err(|error| Error::RuntimeError(format!("video group: {error:?}")))?;
        self.needs_update.set(true);
        Ok(())
    }
}
#[cfg(feature = "legacy-runtime")]
impl UserData for ScriptVideoGroup {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("play", |_, this, ()| {
            this.write(Write::Bool(properties::PAUSED, false))
        });
        methods.add_method("pause", |_, this, ()| {
            this.write(Write::Bool(properties::PAUSED, true))
        });
        methods.add_method("seek", |_, this, seconds: f64| {
            this.write(Write::Number(properties::POSITION, seconds))
        });
        methods.add_method("setRate", |_, this, rate: f32| {
            this.write(Write::Number(properties::RATE, rate.into()))
        });
        methods.add_method("setMuted", |_, this, muted: bool| {
            this.write(Write::Bool(properties::MUTED, muted))
        });
        methods.add_method("setVolume", |_, this, volume: f32| {
            this.write(Write::Number(properties::VOLUME, volume.into()))
        });
        methods.add_method("setLooping", |_, this, enabled: bool| {
            this.write(Write::Bool(properties::LOOP, enabled))
        });
        methods.add_method("setLoopRange", |_, this, (start, end): (f64, f64)| {
            this.write(Write::LoopRange { start, end })
        });
        methods.add_method("takeError", |_, this, ()| {
            Ok(this.group.take_error().map(|error| format!("{error:?}")))
        });
    }
}

#[cfg(feature = "legacy-runtime")]
fn state_name(state: PlaybackState) -> &'static str {
    match state {
        PlaybackState::Opening => "opening",
        PlaybackState::Ready => "ready",
        PlaybackState::Playing => "playing",
        PlaybackState::Paused => "paused",
        PlaybackState::Seeking => "seeking",
        PlaybackState::Buffering => "buffering",
        PlaybackState::Ended => "ended",
        PlaybackState::Failed => "failed",
        PlaybackState::Disposed => "disposed",
    }
}
#[cfg(feature = "legacy-runtime")]
impl UserData for ScriptVideo {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("duration", |_, this, ()| this.number(properties::DURATION));
        methods.add_method("play", |_, this, ()| {
            this.write(Write::Bool(properties::PAUSED, false))
        });
        methods.add_method("pause", |_, this, ()| {
            this.write(Write::Bool(properties::PAUSED, true))
        });
        methods.add_method("seek", |_, this, seconds: f64| {
            this.write(Write::Number(properties::POSITION, seconds))
        });
        methods.add_method("setRate", |_, this, rate: f32| {
            this.write(Write::Number(properties::RATE, rate.into()))
        });
        methods.add_method("setVolume", |_, this, volume: f32| {
            this.write(Write::Number(properties::VOLUME, volume.into()))
        });
        methods.add_method("setMuted", |_, this, muted: bool| {
            this.write(Write::Bool(properties::MUTED, muted))
        });
        methods.add_method("setLooping", |_, this, enabled: bool| {
            this.write(Write::Bool(properties::LOOP, enabled))
        });
        methods.add_method("setLoopRange", |_, this, (start, end): (f64, f64)| {
            this.write(Write::LoopRange { start, end })
        });
        // A picture that always shows the frame on show (or the poster), so a
        // script draws it, or sets up a shader with it, once.
        methods.add_method("image", |lua, this, ()| {
            this.with(|_| ())?;
            lua.create_userdata(super::lua_image::ScriptedImage::from_video(
                this.handle.clone(),
            ))
        });
        methods.add_method("caption", |_, this, ()| this.with(|v| v.caption_text()));
        methods.add_method("position", |_, this, ()| this.number(properties::POSITION));
        methods.add_method("state", |_, this, ()| this.number(properties::STATE));
        methods.add_method("isResourceLimited", |_, this, ()| {
            this.with(|v| v.playback.is_suspended(SuspensionReason::Resources))
        });
        methods.add_method("wantsPlay", |_, this, ()| {
            this.with(|v| v.playback.wants_play())
        });
        methods.add_method("nextEvent", |_, this, ()| {
            this.with(|v| {
                v.playback.pop_event().map(|event| match event {
                    PlaybackEvent::State(state) => state_name(state),
                    PlaybackEvent::PlayBlocked => "playBlocked",
                    PlaybackEvent::FirstFrame => "firstFrame",
                    PlaybackEvent::Looped => "looped",
                    PlaybackEvent::Error => "error",
                    PlaybackEvent::ResourceLimited(true) => "resourceLimited",
                    PlaybackEvent::ResourceLimited(false) => "resourceRestored",
                })
            })
        });
    }
}

#[cfg(all(test, feature = "compiler", feature = "legacy-runtime"))]
mod tests {
    use super::*;
    #[derive(Clone)]
    struct FrameImage(Rc<()>, nuxie_render_api::RenderImageSizeState);
    impl nuxie_render_api::RenderImage for FrameImage {
        fn image_size_state(&self) -> &nuxie_render_api::RenderImageSizeState {
            &self.1
        }

        fn retain_image(&self) -> Rc<dyn nuxie_render_api::RenderImage> {
            Rc::new(self.clone())
        }
        fn image_identity(&self) -> usize {
            Rc::as_ptr(&self.0) as usize
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn width(&self) -> u32 {
            self.1.visible_width(7)
        }
        fn height(&self) -> u32 {
            self.1.visible_height(11)
        }
        fn uv_transform(&self) -> nuxie_render_api::Mat2D {
            nuxie_render_api::Mat2D::IDENTITY
        }
    }

    #[test]
    fn a_video_picture_always_shows_the_frame_on_show() {
        use super::super::lua_image::ScriptedImage;
        use nuxie_render_api::RenderImage;
        let arena = nuxie_runtime::source::core::CoreArena::default();
        let handle = arena.insert(Video::default());
        let alive = Rc::new(Cell::new(true));
        let lua = crate::luau::Lua::new();
        lua.globals()
            .set(
                "video",
                lua.create_userdata(ScriptVideo::new(
                    handle.clone(),
                    alive.clone(),
                    Rc::new(Cell::new(false)),
                ))
                .unwrap(),
            )
            .unwrap();
        // One picture, taken before the video has a frame.
        let picture: crate::luau::AnyUserData = lua
            .load("picture = video:image(); assert(picture.width == 0); return picture")
            .eval()
            .unwrap();
        let shown = |picture: &crate::luau::AnyUserData| {
            picture
                .borrow::<ScriptedImage>()
                .unwrap()
                .render_image()
                .ok()
        };
        assert!(shown(&picture).is_none());
        let first: Rc<dyn RenderImage> = Rc::new(FrameImage(Rc::new(()), Default::default()));
        let first_weak = Rc::downgrade(&first);
        handle
            .with_downcast_mut::<Video, _>(|v| {
                v.playback.opened(0, 10.0);
                assert!(v.present(0, first.clone(), 0.0));
            })
            .unwrap();
        assert!(Rc::ptr_eq(&first, &shown(&picture).unwrap()));
        lua.load("assert(picture.width == 7 and picture.height == 11)")
            .exec()
            .unwrap();
        let second: Rc<dyn RenderImage> = Rc::new(FrameImage(Rc::new(()), Default::default()));
        handle
            .with_downcast_mut::<Video, _>(|v| {
                assert!(!v.present(99, second.clone(), 1.0));
                assert!(v.present(0, second.clone(), 1.0));
            })
            .unwrap();
        // The same picture moved on, and holds the old frame no longer.
        assert!(Rc::ptr_eq(&second, &shown(&picture).unwrap()));
        drop(first);
        assert!(first_weak.upgrade().is_none());
        handle
            .with_downcast_mut::<Video, _>(|v| v.clear_frame())
            .unwrap();
        assert!(shown(&picture).is_none());
        alive.set(false);
        assert!(lua.load("video:image()").exec().is_err());
    }

    #[test]
    fn luau_group_commands_and_host_clocks_share_registered_occurrences() {
        use nuxie_runtime::video::sync::{MediaClock, report_media_clock};
        let arena = nuxie_runtime::source::core::CoreArena::default();
        let members = [
            arena.insert(Video::default()),
            arena.insert(Video::default()),
        ];
        for member in &members {
            member
                .with_downcast_mut::<Video, _>(|v| v.playback.opened(0, 10.0))
                .unwrap();
        }
        let alive = Rc::new(Cell::new(true));
        let needs_update = Rc::new(Cell::new(false));
        let lua = crate::luau::Lua::new();
        lua.globals()
            .set(
                "group",
                lua.create_userdata(
                    ScriptVideoGroup::new(members.to_vec(), alive.clone(), needs_update.clone())
                        .unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
        lua.load("group:play(); group:setMuted(true)")
            .exec()
            .unwrap();
        assert!(needs_update.get());
        for member in &members {
            member
                .with_downcast_mut::<Video, _>(|v| {
                    v.playback.drain_actions();
                    v.playback.observed_playing(0);
                    assert!(v.playback.wants_play());
                    assert!(v.playback.settings().muted);
                })
                .unwrap();
        }
        let sample = |seconds| {
            Some(MediaClock {
                generation: 0,
                seconds,
                rate: 1.0,
                playing: true,
            })
        };
        report_media_clock(&members[1], 0.0, sample(0.5)).unwrap();
        assert!(report_media_clock(&members[0], 0.0, sample(1.0)).unwrap());
        members[1].with_downcast_mut::<Video, _>(|v| {
            assert!(v.playback.drain_actions().iter().any(|action| matches!(action,
                nuxie_runtime::video::playback::DecoderAction::Seek { seconds, .. } if *seconds == 1.0)));
        }).unwrap();
        lua.load("group:pause(); assert(group:takeError() == nil)")
            .exec()
            .unwrap();
        for member in &members {
            member
                .with_downcast_mut::<Video, _>(|v| {
                    v.playback.drain_actions();
                    assert!(!v.playback.wants_play());
                })
                .unwrap();
        }
        alive.set(false);
        assert!(lua.load("group:play()").exec().is_err());
    }
    #[test]
    fn luau_seek_publishes_a_change_from_clock_time_to_last_frame_time() {
        use nuxie_runtime::source::{
            core::CoreArena,
            data_bind::data_bind::{DataBind, TO_SOURCE},
            generated::core_registry::CoreRegistry,
            viewmodel::viewmodel_instance_number::ViewModelInstanceNumber,
        };
        use nuxie_runtime::video::sync::{MediaClock, report_media_clock};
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
        let lua = crate::luau::Lua::new();
        lua.globals()
            .set(
                "video",
                lua.create_userdata(ScriptVideo::new(
                    video,
                    Rc::new(Cell::new(true)),
                    Rc::new(Cell::new(false)),
                ))
                .unwrap(),
            )
            .unwrap();
        lua.load("video:seek(3)").exec().unwrap();
        DataBind::update_data_bind_handle(&binding, true);
        assert_eq!(CoreRegistry::get_double_handle(&number, 575), Some(3.0));
    }
    #[test]
    fn luau_controls_use_the_live_video_queue_and_expire_with_context() {
        let arena = nuxie_runtime::source::core::CoreArena::default();
        let handle = arena.insert(Video::default());
        handle
            .with_downcast_mut::<Video, _>(|v| v.playback.opened(0, 10.0))
            .unwrap();
        let alive = Rc::new(Cell::new(true));
        let needs_update = Rc::new(Cell::new(false));
        let lua = crate::luau::Lua::new();
        lua.globals()
            .set(
                "video",
                lua.create_userdata(ScriptVideo::new(
                    handle.clone(),
                    alive.clone(),
                    needs_update.clone(),
                ))
                .unwrap(),
            )
            .unwrap();
        lua.load("video:play(); video:seek(3); video:setMuted(true)")
            .exec()
            .unwrap();
        assert!(needs_update.get());
        assert_eq!(
            handle.with_downcast::<Video, _>(|v| v.property_bool(properties::MUTED)),
            Some(Some(true))
        );
        handle
            .with_downcast_mut::<Video, _>(|v| {
                use nuxie_runtime::video::playback::DecoderAction;
                assert_eq!(
                    v.playback.drain_actions(),
                    vec![
                        DecoderAction::Seek {
                            seconds: 3.0,
                            generation: 1
                        },
                        DecoderAction::Volume(0.0),
                        DecoderAction::Play
                    ]
                );
            })
            .unwrap();
        assert_eq!(
            lua.load("return video:position()").eval::<f64>().unwrap(),
            3.0
        );
        assert!(lua.load("video:seek(-1)").exec().is_err());
        lua.load("video:setLoopRange(2, 4); video:setLooping(true)")
            .exec()
            .unwrap();
        handle
            .with_downcast_mut::<Video, _>(|v| {
                v.playback.drain_actions();
                assert!(v.playback.settings().looping);
                assert_eq!(v.playback.settings().loop_start, 2.0);
                assert_eq!(v.playback.settings().loop_end, 4.0);
            })
            .unwrap();
        assert!(lua.load("video:setLoopRange(4, 2)").exec().is_err());
        handle
            .with_downcast_mut::<Video, _>(|v| {
                while v.playback.pop_event().is_some() {}
                v.apply_allocation(nuxie_runtime::video::resources::Allocation::Poster);
                v.apply_allocation(nuxie_runtime::video::resources::Allocation::Poster);
            })
            .unwrap();
        lua.load(
            "assert(video:isResourceLimited()); assert(video:nextEvent() == 'resourceLimited')",
        )
        .exec()
        .unwrap();
        handle
            .with_downcast_mut::<Video, _>(|v| {
                while v.playback.pop_event().is_some() {}
                v.apply_allocation(nuxie_runtime::video::resources::Allocation::Hardware);
            })
            .unwrap();
        lua.load("assert(not video:isResourceLimited()); assert(video:nextEvent() == 'resourceRestored')").exec().unwrap();
        alive.set(false);
        assert!(lua.load("video:play()").exec().is_err());
    }
}
