//! Upstream path_test.cpp: outer-to-inner feather regression at 156e959c.
use crate::source::{
    generated::{core_registry::CoreRegistry, shapes::paint::feather_base::FeatherBase},
    shapes::{
        paint::{feather::Feather, fill::Fill},
        shape::Shape,
    },
};
use crate::{Artboard, File, RuntimeFactoryHandle};
use nuxie_render_api::{NullFactory, PersistentFactory};

#[test]
fn feather_switched_from_outer_to_inner_builds_its_inner_path() {
    let root = std::env::var_os("RIVE_RUNTIME_DIR").expect("pinned RIVE_RUNTIME_DIR");
    let bytes = std::fs::read(
        std::path::PathBuf::from(root).join("tests/unit_tests/assets/feather_render_test.riv"),
    )
    .unwrap();
    let mut factory = PersistentFactory::new(NullFactory::new());
    let file = File::import(
        &bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .unwrap();
    let source = file
        .with_file(|file| file.artboard_named_source("button 2"))
        .unwrap();
    let artboard = Artboard::instance_from_handle(&source).unwrap();
    let shape = artboard
        .with_artboard(|board| board.find_handle::<Shape>("button_shape"))
        .unwrap();
    let fill = shape
        .with_downcast::<Shape, _>(|shape| shape.children()[2].clone())
        .unwrap();
    let feather = fill
        .with_downcast::<Fill, _>(|fill| fill.feather())
        .unwrap()
        .unwrap();
    let set_inner = |value| {
        assert!(CoreRegistry::set_bool_handle(
            &feather,
            FeatherBase::INNER_PROPERTY_KEY.into(),
            value
        ))
    };
    let state = || {
        feather
            .with_downcast::<Feather, _>(|feather| {
                let path = feather.inner_path();
                let path = path.borrow();
                (
                    feather.render_count,
                    path.raw_path().empty(),
                    path.raw_path().bounds().width(),
                )
            })
            .unwrap()
    };

    // Start outer so the inner path is never built.
    set_inner(false);
    artboard.advance_default(0.0);
    assert_eq!(state().0, 0);
    assert!(state().1);

    // Switching to inner alone (no geometry change) must build it.
    set_inner(true);
    artboard.advance_default(0.0);
    assert_eq!(state().0, 1);
    assert!(!state().1);
    let width = state().2;

    // Changes while outer must be picked up, including strength * 1.5 padding.
    set_inner(false);
    artboard.advance_default(0.0);
    let strength = feather
        .with_downcast::<Feather, _>(|feather| feather.base.strength())
        .unwrap();
    assert!(CoreRegistry::set_double_handle(
        &feather,
        FeatherBase::STRENGTH_PROPERTY_KEY.into(),
        strength + 10.0
    ));
    artboard.advance_default(0.0);
    assert_eq!(state().0, 1);
    set_inner(true);
    artboard.advance_default(0.0);
    assert_eq!(state().0, 2);
    let actual = f64::from(state().2);
    let expected = f64::from(width + 30.0);
    // Catch Approx's default epsilon and zero margin/scale.
    assert!((actual - expected).abs() <= 100.0 * f64::from(f32::EPSILON) * expected.abs());
}

/// A file: a 40 x 20 rectangle at (20, 20) in its shape, so its path's
/// bounds are (0, 10) to (40, 30), with a Fill whose inner Feather "inner"
/// has `strength`, and an animation "below" keying that strength from 10 at
/// its start to -10 at its end (one second).
fn inner_feather_file(strength: f32) -> Vec<u8> {
    use crate::live_move_fixture::{V::*, obj, paint_header};
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("page")),
            ("width", F(100.0)),
            ("height", F(100.0)),
        ],
    ); // 0
    obj(&mut b, "Shape", &[("parentId", U(0))]); // 1
    obj(
        &mut b,
        "Rectangle",
        &[
            ("parentId", U(1)),
            ("width", F(40.0)),
            ("height", F(20.0)),
            ("x", F(20.0)),
            ("y", F(20.0)),
        ],
    ); // 2
    obj(&mut b, "Fill", &[("parentId", U(1))]); // 3
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(3)), ("colorValue", Color(0xff00_00ff))],
    ); // 4
    obj(
        &mut b,
        "Feather",
        &[
            ("name", S("inner")),
            ("parentId", U(3)),
            ("strength", F(strength)),
            ("inner", B(true)),
        ],
    ); // 5
    obj(
        &mut b,
        "LinearAnimation",
        &[("name", S("below")), ("fps", U(60)), ("duration", U(60))],
    );
    obj(&mut b, "KeyedObject", &[("objectId", U(5))]);
    obj(
        &mut b,
        "KeyedProperty",
        &[("propertyKey", U(FeatherBase::STRENGTH_PROPERTY_KEY.into()))],
    );
    for (frame, value) in [(0, 10.0), (60, -10.0)] {
        obj(
            &mut b,
            "KeyFrameDouble",
            &[
                ("frame", U(frame)),
                ("value", F(value)),
                ("interpolationType", U(1)),
            ],
        );
    }
    b
}

/// The inner feather's rect, as its inner path's first contour holds it:
/// (left, top, right, bottom), the `Aabb` it was built from.
fn inner_rect(feather: &crate::CoreHandle) -> [f32; 4] {
    feather
        .with_downcast::<Feather, _>(|feather| {
            let path = feather.inner_path();
            let path = path.borrow();
            let points = path.raw_path().points();
            [points[0].x, points[0].y, points[2].x, points[2].y]
        })
        .unwrap()
}

/// Upstream's rebuildInnerPath pads the path's bounds by strength * 1.5
/// through AABB::inset (feather.cpp:91), whose assert that the rect does not
/// flip is compiled out of its release build. A loaded inner feather whose
/// negative strength flips an axis (here y: a 20-high path padded by -15 on
/// each side) updates and draws, and its rect is release's arithmetic:
/// (0 + 15, 10 + 15, 40 - 15, 30 - 15), y flipped.
#[test]
fn a_negative_inner_feather_builds_the_rect_upstream_release_builds() {
    let mut factory = PersistentFactory::new(NullFactory::new());
    let file = File::import(
        &inner_feather_file(-10.0),
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .unwrap();
    let source = file
        .with_file(|file| file.artboard_named_source("page"))
        .unwrap();
    let artboard = Artboard::instance_from_handle(&source).unwrap();
    let feather = artboard
        .with_artboard(|board| board.find_handle::<Feather>("inner"))
        .unwrap();
    artboard.advance_default(0.0);
    artboard.draw(&mut nuxie_render_api::NullRenderer);
    assert_eq!(inner_rect(&feather), [15.0, 25.0, 25.0, 15.0]);
}

/// The same with the strength a key frame drives below zero: the file holds
/// 10, the animation's end keys -10, and applying its end updates and draws
/// to the same flipped rect.
#[test]
fn an_inner_feather_keyed_below_zero_builds_the_rect_upstream_release_builds() {
    let mut factory = PersistentFactory::new(NullFactory::new());
    let file = File::import(
        &inner_feather_file(10.0),
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .unwrap();
    let source = file
        .with_file(|file| file.artboard_named_source("page"))
        .unwrap();
    let artboard = Artboard::instance_from_handle(&source).unwrap();
    let feather = artboard
        .with_artboard(|board| board.find_handle::<Feather>("inner"))
        .unwrap();
    artboard.advance_default(0.0);
    artboard.draw(&mut nuxie_render_api::NullRenderer);
    // Strength 10 pads by 15 outward: (0 - 15, 10 - 15, 40 + 15, 30 + 15).
    assert_eq!(inner_rect(&feather), [-15.0, -5.0, 55.0, 45.0]);
    let mut below = artboard.animation_named("below").unwrap();
    below.advance_and_apply(1.0);
    artboard.advance_default(0.0);
    artboard.draw(&mut nuxie_render_api::NullRenderer);
    let strength = feather
        .with_downcast::<Feather, _>(|feather| feather.base.strength())
        .unwrap();
    assert_eq!(strength, -10.0);
    assert_eq!(inner_rect(&feather), [15.0, 25.0, 25.0, 15.0]);
}
