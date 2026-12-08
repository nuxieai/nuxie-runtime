//! Our layer (UNIV-8236): a `Video` made by command, naming its video asset
//! and its poster by name, equals the same `Video` loaded from a file: what
//! it draws before and after its first frame, how it plays, and what the
//! host lists. A name of another kind of asset is refused by name.
use super::*;
use crate::page_player::command_buffer::batch_problem_code;
use crate::video::{
    Video,
    playback::{DecoderAction, PlaybackState},
};
use nuxie_render_api::Factory;
use std::rc::Rc;

/// A CSS artboard 300 by 100 whose file has a video "clip" (index 0) and an
/// image "still" (index 1). It holds a flex row "row" (id 3); with
/// `autoplay` given, the row holds a 40 by 40 red box "clip box" (id 6)
/// with a video (id 11) of "clip" whose poster is "still", playing at once
/// when `autoplay` is true.
fn named_video(autoplay: Option<bool>) -> Vec<u8> {
    use crate::live_move_fixture::{V::*, obj, paint_header};
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend_from_slice(&40u32.to_be_bytes());
    png.extend_from_slice(&40u32.to_be_bytes());
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "VideoAsset",
        &[
            ("name", S("clip")),
            ("assetId", U(0)),
            ("sourceKey", S("assets/clip.mp4")),
            ("width", F(40.0)),
            ("height", F(40.0)),
        ],
    );
    obj(
        &mut b,
        "ImageAsset",
        &[
            ("name", S("still")),
            ("assetId", U(1)),
            ("width", F(40.0)),
            ("height", F(40.0)),
        ],
    );
    obj(&mut b, "FileAssetContents", &[("bytes", Bytes(&png))]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("commands")),
            ("width", F(300.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    );
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]);
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]);
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("row")), ("parentId", U(0)), ("styleId", U(4))],
    );
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]);
    let mut row = vec![("parentId", U(3))];
    row.extend(fixtures::sized(300.0, 100.0));
    row.push(("display", U(1)));
    obj(&mut b, "LayoutCssStyle", &row);
    let Some(autoplay) = autoplay else {
        return b;
    };
    obj(
        &mut b,
        "LayoutComponent",
        &[
            ("name", S("clip box")),
            ("parentId", U(3)),
            ("styleId", U(7)),
        ],
    );
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(6))]);
    let mut css = vec![("parentId", U(6))];
    css.extend(fixtures::sized(40.0, 40.0));
    obj(&mut b, "LayoutCssStyle", &css);
    obj(&mut b, "Fill", &[("parentId", U(6))]);
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(9)), ("colorValue", Color(fixtures::RED))],
    );
    obj(
        &mut b,
        "Video",
        &[
            ("parentId", U(6)),
            ("assetId", U(0)),
            ("posterAssetId", U(1)),
            ("autoplay", U(u64::from(autoplay))),
        ],
    );
    b
}

/// The commands for `named_video`'s "clip box" at `id` (`id + 5` its
/// video), after the row's CSS record, showing the video named `video`
/// with the poster named `poster`, playing at once when `autoplay`.
fn video_commands(id: CommandId, video: &str, poster: &str, autoplay: bool) -> Vec<Command> {
    let mut commands = box_commands(
        id,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(5)),
        fixtures::RED,
    );
    commands.extend([
        Command::Create {
            id: id + 5,
            kind: kind("Video"),
            parent: Some(ObjectRef::Id(id)),
            after: Some(ObjectRef::Id(id + 3)),
        },
        Command::Set {
            object: ObjectRef::Id(id + 5),
            property: key("Video", "assetId"),
            value: CommandValue::Asset(video.to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(id + 5),
            property: key("Video", "posterAssetId"),
            value: CommandValue::Asset(poster.to_owned()),
        },
    ]);
    if autoplay {
        commands.push(Command::Set {
            object: ObjectRef::Id(id + 5),
            property: key("Video", "autoplay"),
            value: CommandValue::Unsigned(1),
        });
    }
    commands
}

/// The file with the video, and an instance of the file without it that
/// made the same video by command.
fn file_and_made(autoplay: bool) -> (Live, Live) {
    let file = Live::load(&named_video(Some(autoplay))).expect("the file with the video");
    let live = Live::load(&named_video(None)).expect("the file without");
    live.frame(0.0);
    live.apply(&video_commands(100, "clip", "still", autoplay))
        .expect("the batch applies");
    (file, live)
}

/// What the host lists of each video in the instance
/// (`crate::video::artboard_videos`, which `nux_player_visit_videos`
/// walks): the asset it plays, by its index in the file and whether it is
/// the file's, how it starts, its playback, and what it shows.
fn listing(live: &Live) -> Vec<String> {
    let clip = file_asset(live, 0);
    crate::video::artboard_videos(&live.root)
        .iter()
        .map(|video| {
            video
                .with_downcast::<Video, _>(|v| {
                    format!(
                        "asset {} (the file's: {}) autoplay {} wants play {} state {:?} \
                         generation {} poster {} frame {} image {}",
                        v.asset_id(),
                        v.asset().as_ref() == Some(&clip),
                        v.playback.settings().autoplay,
                        v.playback.wants_play(),
                        v.playback.state(),
                        v.playback.generation(),
                        v.has_poster(),
                        v.has_video_frame(),
                        v.render_image().is_some(),
                    )
                })
                .expect("a video")
        })
        .collect()
}

/// The video `live` holds: the file's (11) or the one made (105).
fn the_video(live: &Live) -> CoreHandle {
    crate::video::artboard_videos(&live.root)
        .into_iter()
        .next()
        .expect("one video")
}

/// The decoder opens the video's source and reports it ready, as a host
/// does: what the video asks of the decoder, and its state after the
/// decoder says it plays.
fn open(live: &Live) -> (Vec<DecoderAction>, PlaybackState) {
    the_video(live)
        .with_downcast_mut::<Video, _>(|video| {
            let mut actions = video.playback.drain_actions();
            actions.extend(video.playback.opened(0, 2.0));
            video.playback.observed_playing(0);
            (actions, video.playback.state())
        })
        .expect("a video")
}

/// A decoded frame, 20 by 10, from `live`'s own renderer factory.
fn a_frame(live: &Live) -> Rc<dyn nuxie_render_api::RenderImage> {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend_from_slice(&20u32.to_be_bytes());
    png.extend_from_slice(&10u32.to_be_bytes());
    let mut factory = live.factory.clone();
    Rc::from(factory.decode_image(&png).expect("the frame decodes"))
}

/// (1) A video made by command with its video, its poster and autoplay
/// draws its poster first, frame for frame as the file's does, and the
/// host lists it as the file's. Opened, it plays; given a frame, it draws
/// that frame in place of the poster, as the file's does.
#[test]
fn a_made_video_with_a_poster_and_autoplay_draws_its_poster_then_plays_as_the_files() {
    let (file, live) = file_and_made(true);
    let (file_snapshots, file_first, _) = file.snapshots_and_first();
    let (live_snapshots, live_first, _) = live.snapshots_and_first();
    assert_eq!(first_difference(&file_snapshots, &live_snapshots), None);
    assert_eq!(file_first, live_first);
    assert!(
        live_first.contains("drawImage"),
        "the poster draws before any frame: {live_first}"
    );
    assert_eq!(listing(&file), listing(&live));
    assert_eq!(listing(&live).len(), 1);

    let (actions, state) = open(&live);
    assert_eq!(open(&file), (actions.clone(), state));
    assert!(actions.contains(&DecoderAction::Play), "{actions:?}");
    assert_eq!(state, PlaybackState::Playing);

    let poster = live.frame(0.1);
    for live in [&file, &live] {
        let frame = a_frame(live);
        let shown = the_video(live)
            .with_downcast_mut::<Video, _>(|video| video.present(0, frame, 0.0))
            .expect("a video");
        assert!(shown, "the frame is shown");
    }
    assert_eq!(listing(&file), listing(&live));
    for seconds in [0.1, 0.1, 0.1] {
        let drawn = live.frame(seconds);
        assert_eq!(file.frame(seconds), drawn);
        assert_ne!(drawn, poster, "the frame replaces the poster");
    }
}

/// (2) Without autoplay a made video stays paused on its poster, as the
/// file's does: opened, it asks no play of the decoder, and every frame
/// draws the poster.
#[test]
fn a_made_video_without_autoplay_stays_paused_on_its_poster() {
    let (file, live) = file_and_made(false);
    assert_eq!(first_difference(&file.snapshots(), &live.snapshots()), None);
    assert_eq!(listing(&file), listing(&live));
    let (actions, state) = open(&live);
    assert_eq!(open(&file), (actions.clone(), state));
    assert!(!actions.contains(&DecoderAction::Play), "{actions:?}");
    // Ready, not playing: the decoder was never asked to play.
    assert_eq!(state, PlaybackState::Ready);
    let poster = live.frame(0.0);
    assert!(poster.contains("drawImage"), "the poster draws: {poster}");
    for seconds in [0.1, 0.5, 1.0] {
        let drawn = live.frame(seconds);
        assert_eq!(file.frame(seconds), drawn);
        assert_eq!(drawn, poster, "it stays on its poster");
    }
    assert!(
        the_video(&live)
            .with_downcast::<Video, _>(|video| !video.playback.wants_play())
            .expect("a video")
    );
}

/// A batch refused on `named_video` with its video loaded (id 11): the
/// problem, with its code. A refused batch changes nothing.
fn video_refusal(commands: &[Command]) -> (BatchProblem, u32) {
    let live = Live::load(&named_video(Some(true))).expect("the file");
    live.frame(0.0);
    let before = kept(&live, &[]);
    let error = live.apply(commands).expect_err("refused");
    assert_eq!(kept(&live, &[]), before, "a refused batch changes nothing");
    let code = batch_problem_code(&error.problem);
    (error.problem, code)
}

/// (3) A video's `assetId` naming an image, or its `posterAssetId` naming
/// a video, is refused naming the property and the name, with its own
/// code; a name the file does not have is unknown, a number is refused as
/// for any asset, and a video made without a video asset is refused, as a
/// file's is. A loaded video keeps the assets and the autoplay it took
/// when attached.
#[test]
fn a_video_names_its_assets_by_kind_or_is_refused_by_name() {
    let video = key("Video", "assetId");
    let poster = key("Video", "posterAssetId");
    let autoplay = key("Video", "autoplay");
    let (problem, code) = video_refusal(&video_commands(100, "still", "still", false)[..13]);
    assert_eq!(
        (format!("{problem:?}"), code),
        (
            format!("VideoAssetOfWrongKind {{ property: {video}, name: \"still\" }}"),
            91
        )
    );
    let (problem, code) = video_refusal(&video_commands(100, "clip", "clip", false));
    assert_eq!(
        (format!("{problem:?}"), code),
        (
            format!("VideoAssetOfWrongKind {{ property: {poster}, name: \"clip\" }}"),
            91
        )
    );
    assert_eq!(
        video_refusal(&video_commands(100, "missing", "still", false)[..13]).0,
        BatchProblem::UnknownAsset {
            property: video,
            name: "missing".into(),
        }
    );
    let mut by_index = video_commands(100, "clip", "still", false);
    by_index.pop();
    by_index.push(Command::Set {
        object: ObjectRef::Id(105),
        property: poster,
        value: CommandValue::Unsigned(1),
    });
    assert_eq!(
        video_refusal(&by_index).0,
        BatchProblem::NamesAnAsset { property: poster }
    );
    // No `assetId`: the video has nothing to play.
    let mut no_video = video_commands(100, "clip", "still", true);
    no_video.remove(12);
    let (problem, code) = video_refusal(&no_video);
    assert_eq!(
        (format!("{problem:?}"), code),
        ("MissingVideoAsset".into(), 92)
    );
    for (property, value) in [
        (video, CommandValue::Asset("clip".into())),
        (poster, CommandValue::Asset("still".into())),
        (autoplay, CommandValue::Unsigned(0)),
    ] {
        assert_eq!(
            video_refusal(&[Command::Set {
                object: ObjectRef::Loaded(11),
                property,
                value,
            }])
            .0,
            BatchProblem::ResolvedOnlyAtAttach {
                kind: kind("Video"),
                property,
            }
        );
    }
}

/// (4) A dropped video leaves the host's list and its asset's referencers,
/// and is gone: nothing decodes for it after. The same holds for the
/// file's video.
#[test]
fn a_dropped_made_video_leaves_the_host_list() {
    let (file, live) = file_and_made(true);
    for (live, element) in [(&file, ObjectRef::Loaded(6)), (&live, ObjectRef::Id(100))] {
        live.frame(0.0);
        let video = the_video(live);
        let clip = file_asset(live, 0);
        assert!(referencers(&clip).contains(&video));
        live.apply(&[Command::Drop {
            exit: None,
            element,
        }])
        .expect("dropped");
        assert!(crate::video::artboard_videos(&live.root).is_empty());
        assert!(!referencers(&clip).contains(&video));
        assert!(!video.is_alive(), "the dropped video is gone");
        live.frame(0.1);
    }
    assert_eq!(listing(&file), listing(&live));
}
