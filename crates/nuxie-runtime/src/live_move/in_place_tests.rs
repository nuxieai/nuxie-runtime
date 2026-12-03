//! An element's ends in place, by what the element is.
use crate::live_move_fixture::{PaintCase, PaintShape, css_paint_fixture_shaped};
use crate::source::nested_artboard_layout::NestedArtboardLayout;
use crate::{File, RuntimeFactoryHandle};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

/// A page played to its first frame, with one of A's placements: the file, its factory and machine kept alive with it.
struct Played {
    _factory: PersistentFactory<RecordingFactory>,
    _file: crate::RuntimeFileHandle,
    _root: crate::RuntimeArtboardInstanceHandle,
    machine: crate::RuntimeStateMachineInstanceHandle,
    screen: crate::RuntimeArtboardInstanceHandle,
    placement: crate::CoreHandle,
}

/// `bytes`' page, played to its first frame, with A's placement `name`.
fn page(bytes: &[u8], name: &str) -> Played {
    page_of::<NestedArtboardLayout>(bytes, name)
}

/// `bytes`' page, played to its first frame, with A's `T` named `name`.
fn page_of<T: crate::source::core::CoreType>(bytes: &[u8], name: &str) -> Played {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::import(
        bytes,
        RuntimeFactoryHandle::from_factory(&mut factory).unwrap(),
        None,
        None,
        None,
    )
    .unwrap();
    let root = file.with_file(|f| f.artboard_named("Page")).unwrap();
    let model = file
        .with_file(|f| f.create_default_view_model_instance_for_artboard(root.core_handle()))
        .unwrap();
    let machine = root.default_state_machine_handle().unwrap();
    machine.with_instance_mut(|m| m.bind_view_model_instance(model));
    machine.advance_and_apply(0.0);
    let screen = crate::live_move::screens(&root).unwrap()["A"].clone();
    let placement = screen.with_artboard(|b| b.find_handle::<T>(name)).unwrap();
    Played {
        _factory: factory,
        _file: file,
        _root: root,
        machine,
        screen,
        placement,
    }
}

/// A component placement's end is where layout put it, not its authored x
/// and y. `ElementCase::Layout`'s page rests placement "a" on A, absolute at
/// (36, 20), its x and y authored at 0. Layout moves the
/// placement's world, not its local matrix, so a place read from that
/// matrix would put "a" at its parent's origin. The placement draws no
/// own transform, so its end is its page matrix, and 80 by 60.
#[test]
fn a_component_placements_end_is_where_layout_put_it() {
    use crate::live_move_fixture::{ElementCase, ElementKind};
    let bytes = css_paint_fixture_shaped(
        PaintCase::Element(ElementKind::Placement, ElementCase::Layout),
        PaintShape::InPlace,
    )
    .unwrap();
    let Played {
        screen, placement, ..
    } = &page(&bytes, "a");
    let end = super::end(&super::Flying::of(placement).unwrap()).unwrap();
    let (page, _, _) = super::draw_pose(placement).unwrap();
    let (screen_page, _, _) = super::draw_pose(&screen.core_handle()).unwrap();
    let at = |m: crate::source::math::mat2d::Mat2D| (m.values()[4], m.values()[5]);
    let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
    assert!(
        near(at(end.place), at(page)),
        "the end {:?} is the placement's page place {:?}",
        at(end.place),
        at(page)
    );
    let from_screen = (
        at(page).0 - at(screen_page).0,
        at(page).1 - at(screen_page).1,
    );
    assert!(
        near(from_screen, (36.0, 20.0)),
        "at (36, 20) on A: {from_screen:?}"
    );
    assert_eq!((end.size.x, end.size.y), (80.0, 60.0));
}

/// A component placement's place is its offset in its parent, read back
/// through the parent's world. Under a parent scaled to 0 there is no such
/// offset, so its end falls back to its local translation and the lift,
/// which can't be solved through a scale of 0, draws nothing until it can.
#[test]
fn a_placements_offset_under_a_parent_scaled_to_0_has_no_answer() {
    use crate::source::math::{mat2d::Mat2D, vec2d::Vec2D};
    let world = Mat2D::new(2.0, 0.0, 0.0, 2.0, 70.0, 60.0);
    let parent = Mat2D::new(2.0, 0.0, 0.0, 2.0, 10.0, 20.0);
    let offset = super::offset_in(parent, world).expect("an offset");
    assert_eq!((offset.x, offset.y), (30.0, 20.0));
    let flat = Mat2D::new(0.0, 0.0, 0.0, 0.0, 10.0, 20.0);
    assert!(super::offset_in(flat, Mat2D::from_translation(Vec2D::new(30.0, 40.0))).is_none());
}

/// A held placement's cover anchor is where it rests. The keyed page's
/// card on A is turned and places "unit x", a CSS artboard with its origin
/// at its center, so the pivot the turn goes about follows the root's size.
/// Held at twice its resting size, as a Layout-mode copy is laid out
/// mid-flight, its anchor is still the box it had before the hold.
#[test]
fn a_held_placements_cover_anchor_is_where_it_rests() {
    use crate::css_layout::flight_hold;
    use crate::live_move_fixture::{InPlaceFixture, KeyedKind, in_place_fixture};
    use crate::source::{artboard::Artboard, math::vec2d::Vec2D};
    let keyed = page(
        &in_place_fixture(InPlaceFixture::Keyed(KeyedKind::Placement)),
        "card",
    );
    let (screen, placement, machine) = (&keyed.screen, &keyed.placement, &keyed.machine);
    let flying = super::Flying::of(placement).unwrap();
    let root = flying.layout_node().clone();
    let board = screen.core_handle();
    let resting = super::super::follow::resting_anchor_box(&board, placement).expect("an anchor");
    let size = flying.resting_size();
    assert!(
        flight_hold::begin(&root, (size.x, size.y)),
        "the hold begins"
    );
    flight_hold::set_size(&root, (size.x * 2.0, size.y * 2.0));
    machine.advance_and_apply(0.0);
    let laid_out = root
        .with_downcast::<Artboard, _>(|root| Vec2D::new(root.layout_width(), root.layout_height()))
        .unwrap();
    assert_eq!(
        (laid_out.x, laid_out.y),
        (size.x * 2.0, size.y * 2.0),
        "held at twice its size"
    );
    let held = super::super::follow::resting_anchor_box(&board, placement).expect("an anchor");
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    assert!(
        near(held.min_x, resting.min_x)
            && near(held.min_y, resting.min_y)
            && near(held.max_x, resting.max_x)
            && near(held.max_y, resting.max_y),
        "held {held:?}, at rest {resting:?}"
    );
    flight_hold::end(&root);
}

/// A placement of an artboard without its own CSS record is not admitted:
/// its root is laid out by its own layout (`ElementCase::NativeRoot`).
#[test]
fn a_placement_of_a_native_layout_artboard_is_refused() {
    use crate::live_move_fixture::{ElementCase, ElementKind};
    let bytes = css_paint_fixture_shaped(
        PaintCase::Element(ElementKind::Placement, ElementCase::NativeRoot),
        PaintShape::InPlace,
    )
    .unwrap();
    let native = page(&bytes, "a");
    let error = super::Flying::of(&native.placement)
        .err()
        .expect("refused")
        .to_string();
    assert!(error.contains("without its own CSS record"), "{error}");
}

/// A text's cover anchor rests only where a box's would (`Resting::compose`
/// asks it of every level): while its own record's layout is keyed, or a
/// keyed sibling in flow can push it, it has no resting place, and covering
/// is the safe side. On both pages the card on A sits in a flex row beside a
/// box "note"; on one it is a box, on the other a text.
#[test]
fn a_texts_cover_anchor_rests_only_where_a_boxs_would() {
    use crate::css_layout::{LayoutCssStyle, record};
    use crate::live_move_fixture::{InPlaceFixture, KeyedKind, in_place_fixture};
    use crate::source::component::Component;
    for (fixture, what) in [
        (InPlaceFixture::Plain, "a box"),
        (InPlaceFixture::Keyed(KeyedKind::Text), "a text"),
    ] {
        for keyed in ["card", "note"] {
            let page = page_of::<Component>(&in_place_fixture(fixture), "card");
            let board = page.screen.core_handle();
            let anchor = || super::super::follow::resting_anchor_box(&board, &page.placement);
            assert!(anchor().is_some(), "{what} rests");
            let target = page
                .screen
                .with_artboard(|b| b.find_handle::<Component>(keyed))
                .unwrap();
            let children = target
                .with(|o| o.as_container_component().map(|c| c.children().to_vec()))
                .flatten()
                .unwrap();
            record::find_in(&children)
                .unwrap()
                .with_downcast_mut::<LayoutCssStyle, _>(LayoutCssStyle::mark_layout_keyed)
                .unwrap();
            assert!(
                anchor().is_none(),
                "{what} has no resting place while {keyed}'s layout is keyed"
            );
        }
    }
}

/// A sleeping row keeps a text or an image it holds directly asleep, though
/// the element hosts a shown layout participant. The row's root stays awake
/// while its children sleep, so the participant's request of its host must
/// read the row's sleep: after a style sync on the row, after a rebuild of
/// the row's lists, and across an advance of the page.
#[test]
fn a_sleeping_rows_participant_host_stays_asleep() {
    use crate::css_layout::record;
    use crate::live_move_fixture::{InPlaceFixture, KeyedKind, in_place_fixture};
    use crate::source::artboard::Artboard;
    use crate::source::artboard_component_list::ArtboardComponentList;
    use crate::source::component::Component;
    use crate::source::generated::core_registry::CoreRegistry;
    let mut woken = Vec::new();
    for kind in [KeyedKind::Text, KeyedKind::Image] {
        for step in ["a style sync", "a rebuild", "an advance"] {
            let page = page_of::<Component>(&in_place_fixture(InPlaceFixture::Keyed(kind)), "card");
            let list = page
                ._root
                .with_artboard(|b| b.find_handle::<ArtboardComponentList>("screens"))
                .unwrap();
            let index = list
                .with_downcast::<ArtboardComponentList, _>(|l| {
                    l.index_of_artboard_instance(&page.screen)
                })
                .unwrap();
            crate::live_move::set_row_collapsed(&list, index, true).unwrap();
            let asleep = || {
                page.placement
                    .with(|o| o.as_component().unwrap().is_collapsed())
                    .unwrap()
            };
            assert!(asleep(), "{kind:?}: the row's sleep hides the card");
            match step {
                "a style sync" => {
                    let children = page
                        .placement
                        .with(|o| o.as_container_component().map(|c| c.children().to_vec()))
                        .flatten()
                        .unwrap();
                    let style = record::find_in(&children).unwrap();
                    assert!(CoreRegistry::set_double_handle(&style, 61022, 90.0));
                    page.screen.sync_style_changes();
                }
                "a rebuild" => {
                    Artboard::rebuild_derived_lists(&page.screen.core_handle());
                }
                _ => {
                    page.machine.advance_and_apply(0.016);
                }
            }
            if !asleep() {
                woken.push(format!("{kind:?} after {step}"));
            }
        }
    }
    assert!(woken.is_empty(), "woken: {woken:?}");
}
