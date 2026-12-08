//! Our layer (UNIV-7710, stage 3d): exits. A `Drop` with an exit starts its
//! box leaving: out of its parent's layout at once, drawn where it stood
//! while the exit plays, skipped by hits, focus and semantics, and dropped
//! by the engine when the exit ends. A bound state machine instance follows
//! both the drop that starts an exit (leaving out the leaving box from its
//! derived hit lists, UNIV-8172) and the engine's drop at an exit's end
//! (stage 2, UNIV-7709).
use super::*;
use crate::mechanical_port::source::{
    hit_info::HitInfo,
    math::{aabb::IAabb, mat2d::Mat2D},
    semantic::semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
};

/// A drop of `element` with the exit `definition` played on `targets`.
fn exit(element: ObjectRef, definition: CommandId, targets: &[Option<ObjectRef>]) -> Command {
    Command::Drop {
        element,
        exit: Some((ObjectRef::Id(definition), targets.to_vec())),
    }
}

/// A drop of `element` with its own fade `definition` as its exit.
fn fade_out(element: CommandId, definition: CommandId) -> Command {
    exit(
        ObjectRef::Id(element),
        definition,
        &[Some(ObjectRef::Id(element))],
    )
}

fn plain_drop(element: ObjectRef) -> Command {
    Command::Drop {
        element,
        exit: None,
    }
}

/// Whether any box of `live` is leaving.
fn any_leaving(live: &Live) -> bool {
    live.root
        .with_downcast::<Artboard, _>(|artboard| {
            artboard
                .command_tree
                .as_ref()
                .is_some_and(|tree| tree.has_exits())
        })
        .expect("live artboard")
}

/// Whether the box `id` is leaving itself.
fn is_leaving(live: &Live, id: CommandId) -> bool {
    live.object(id)
        .with_downcast::<LayoutComponent, _>(LayoutComponent::is_leaving)
        .expect("a box")
}

fn world(object: &CoreHandle) -> Mat2D {
    object
        .with(|object| {
            object
                .as_world_transform_component()
                .map(|component| component.world_transform())
        })
        .flatten()
        .expect("a world transform")
}

/// Each loaded box of flex_row and each box `ids` names: its frame, world
/// transform and opacity.
fn placed_boxes(live: &Live, ids: &[CommandId]) -> Vec<String> {
    let mut boxes: Vec<(String, CoreHandle)> = [6, 11, 16]
        .map(|index| (format!("loaded {index}"), live.loaded(index)))
        .into();
    boxes.extend(ids.iter().map(|id| (format!("box {id}"), live.object(*id))));
    boxes
        .iter()
        .map(|(name, object)| format!("{name} {:?} {}", frame_of(object), placed(object)))
        .collect()
}

/// flex_row with the boxes `boxes` made in order, each after the object
/// given with it, and a fade at 1000, made after them since ids rise.
fn row_with(boxes: &[(CommandId, ObjectRef)]) -> Live {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = Vec::new();
    for (id, after) in boxes {
        commands.extend(box_commands(
            *id,
            ObjectRef::Loaded(3),
            Some(*after),
            fixtures::RED,
        ));
    }
    commands.extend(fade(1000, 0, &[0]));
    live.apply(&commands).expect("the boxes");
    live.frame(0.0);
    live
}

/// Elapsed times that pass one second, the length of `fade`, on the last.
const TO_THE_END: [f32; 15] = [
    0.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    1.0 / 60.0,
    0.3,
    0.0,
    0.25,
    0.3,
];

/// The neighbors of a leaving box are laid out, frame for frame, as in a
/// tree that never had it; once its exit ends the whole instance equals
/// that tree. Its own frame and place stay as they were when it began to
/// leave.
#[test]
fn neighbors_reflow_as_if_the_leaving_box_were_absent() {
    let present = two_boxes();
    present.apply(&fade(1000, 0, &[0])).expect("the definition");
    let absent = row_with(&[(200, ObjectRef::Loaded(6))]);
    let frame = frame_of(&present.object(100));
    let at = world(&present.object(100));
    let revision = present.instance.tree_revision();
    let applied = present
        .apply(&[fade_out(100, 1000)])
        .expect("the box leaves");
    assert!(applied.rebuilt && applied.played.is_empty());
    assert_eq!(applied.revision, revision + 1);
    assert!(is_leaving(&present, 100));
    let mut elapsed_total = 0.0;
    for elapsed in TO_THE_END {
        elapsed_total += elapsed;
        let ending = elapsed_total >= 1.0;
        let a = present.frame(elapsed);
        let b = absent.frame(elapsed);
        if ending {
            assert!(present.instance.command_object(100).is_none());
            let a = Snapshot::of(&present.root, a);
            let b = Snapshot::of(&absent.root, b);
            assert_eq!(a.difference(&b), None, "after the end");
        } else {
            assert_eq!(
                placed_boxes(&present, &[200]),
                placed_boxes(&absent, &[200]),
                "at {elapsed_total}"
            );
            let boxed = present.object(100);
            assert_eq!(frame_of(&boxed), frame, "its frame is kept");
            assert_eq!(world(&boxed), at, "its place is kept");
        }
    }
    assert!(!any_leaving(&present));
    for elapsed in [0.0, 0.1] {
        let a = Snapshot::of(&present.root, present.frame(elapsed));
        let b = Snapshot::of(&absent.root, absent.frame(elapsed));
        assert_eq!(a.difference(&b), None);
    }
}

/// A leaving box is drawn as its exit played on it with layout frozen: as
/// the same definition played on the same box that stays. Last in its row,
/// where nothing moves when it leaves, the whole drawing is the same; in
/// the middle, its own frame, place and opacity are.
#[test]
fn a_leaving_box_is_drawn_as_its_exit_played_on_a_box_that_stays() {
    for (after, whole) in [(ObjectRef::Loaded(16), true), (ObjectRef::Loaded(6), false)] {
        let leaving = row_with(&[(400, after)]);
        let staying = row_with(&[(400, after)]);
        leaving
            .apply(&[fade_out(400, 1000)])
            .expect("the box leaves");
        staying
            .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(400))])])
            .expect("the same fade plays");
        let mut elapsed_total = 0.0;
        for elapsed in TO_THE_END {
            elapsed_total += elapsed;
            let a = leaving.frame(elapsed);
            let b = staying.frame(elapsed);
            if elapsed_total >= 1.0 {
                assert!(leaving.instance.command_object(400).is_none());
                break;
            }
            let (left, stayed) = (leaving.object(400), staying.object(400));
            assert_eq!(
                (frame_of(&left), placed(&left)),
                (frame_of(&stayed), placed(&stayed)),
                "after {after:?} at {elapsed_total}"
            );
            if whole {
                assert_eq!(a, b, "drawn the same at {elapsed_total}");
            }
        }
    }
}

/// A leaving box keeps every solved layout output it had when it began to
/// leave. A nested artboard fitted into a padded box's content box is
/// drawn at the scale and place in its box it had before the exit, on
/// every frame of an exit that slides the box, and the whole drawing is
/// that of the same slide played on the box that stays.
#[test]
fn a_nested_artboard_fitted_in_a_leaving_padded_box_keeps_its_fit() {
    let bytes = fixtures::leaf_in_a_padded_box();
    let leaving = Live::load(&bytes).expect("a padded box");
    let staying = Live::load(&bytes).expect("a padded box");
    for live in [&leaving, &staying] {
        live.apply(&slide(1000)).expect("the slide");
        live.frame(0.0);
    }
    // The leaf's scale and its place in the box.
    let in_box = |live: &Live| {
        let (boxed, leaf) = (world(&live.loaded(3)), world(&live.loaded(6)));
        (
            leaf.xx(),
            leaf.yy(),
            leaf.translation() - boxed.translation(),
        )
    };
    let fitted = in_box(&leaving);
    assert_eq!(fitted, in_box(&staying));
    let start = world(&leaving.loaded(3)).translation();
    let padded = ObjectRef::Loaded(3);
    leaving
        .apply(&[exit(padded, 1000, &[Some(padded)])])
        .expect("the box slides out");
    staying
        .apply(&[play(5001, 1000, &[Some(padded)])])
        .expect("the same slide plays");
    let mut slid = false;
    let mut elapsed_total = 0.0;
    for elapsed in TO_THE_END {
        elapsed_total += elapsed;
        let a = leaving.frame(elapsed);
        let b = staying.frame(elapsed);
        if elapsed_total >= 1.0 {
            assert!(!any_leaving(&leaving));
            break;
        }
        slid |= world(&leaving.loaded(3)).translation() != start;
        // The place in the box is read off world translations that move
        // with the slide, so it is the same within their rounding.
        let (x, y, place) = in_box(&leaving);
        let moved = place - fitted.2;
        assert!(
            (x, y) == (fitted.0, fitted.1) && moved.x.abs() < 1e-4 && moved.y.abs() < 1e-4,
            "fitted at {elapsed_total}: {:?}, before the exit {fitted:?}",
            (x, y, place)
        );
        assert_eq!(a, b, "drawn the same at {elapsed_total}");
    }
    assert!(slid, "the box slides");
}

// ---- Hits, focus and semantics ----

/// A focusable, semantic box `focusable_box` makes, holding a shape that
/// hits: the shape `id + 10`, its rectangle `id + 11`, its fill `id + 12`
/// and color `id + 13`.
fn hit_box(id: CommandId, after: ObjectRef) -> Vec<Command> {
    let mut commands = focusable_box(id, ObjectRef::Loaded(3), Some(after), true);
    commands.extend([
        Command::Create {
            id: id + 10,
            kind: kind("Shape"),
            parent: Some(ObjectRef::Id(id)),
            after: Some(ObjectRef::Id(id + 6)),
        },
        Command::Create {
            id: id + 11,
            kind: kind("Rectangle"),
            parent: Some(ObjectRef::Id(id + 10)),
            after: None,
        },
        set(id + 11, "Rectangle", "width", CommandValue::Number(30.0)),
        set(id + 11, "Rectangle", "height", CommandValue::Number(30.0)),
        Command::Create {
            id: id + 12,
            kind: kind("Fill"),
            parent: Some(ObjectRef::Id(id + 10)),
            after: Some(ObjectRef::Id(id + 11)),
        },
        Command::Create {
            id: id + 13,
            kind: kind("SolidColor"),
            parent: Some(ObjectRef::Id(id + 12)),
            after: None,
        },
        set(
            id + 13,
            "SolidColor",
            "colorValue",
            CommandValue::Color(fixtures::BLUE),
        ),
    ]);
    commands
}

/// What a host reads of an instance's input and semantics, by command id:
/// the drawable hit at each point of a grid, the focus traversal, whether
/// there is focusable content and what holds focus, and the semantic nodes
/// as a host reads them.
#[derive(Debug, PartialEq)]
struct Reads {
    hits: Vec<String>,
    traversal: Vec<String>,
    focusable_content: bool,
    focused: Option<String>,
    semantics: Vec<String>,
}

impl Reads {
    fn of(live: &Live, semantics: &RuntimeSemanticManagerHandle, boxes: &[CommandId]) -> Self {
        let present: Vec<CommandId> = boxes
            .iter()
            .copied()
            .filter(|id| live.instance.command_object(*id).is_some())
            .collect();
        let shapes: Vec<(CoreHandle, CommandId)> = present
            .iter()
            .map(|id| (live.object(id + 10), *id))
            .collect();
        let mut hits = Vec::new();
        for y in (0..100).step_by(5) {
            for x in (0..300).step_by(5) {
                let mut info = HitInfo {
                    area: IAabb {
                        left: x,
                        top: y,
                        right: x + 1,
                        bottom: y + 1,
                    },
                    mounts: Vec::new(),
                };
                let hit = live
                    .root
                    .with_downcast_mut::<Artboard, _>(|artboard| {
                        artboard.hit_test(&mut info, &Mat2D::identity())
                    })
                    .flatten();
                if let Some(hit) = hit {
                    let name = shapes
                        .iter()
                        .find(|(shape, _)| shape == &hit)
                        .map_or_else(|| kind_name(&hit), |(_, id)| id.to_string());
                    hits.push(format!("{x},{y} {name}"));
                }
            }
        }
        let focus_ids: Vec<(FocusNodeRef, CommandId)> = present
            .iter()
            .map(|id| (focus_node_of(live, id + 5), *id))
            .collect();
        let focus_name = |node: &FocusNodeRef| {
            focus_ids
                .iter()
                .find(|(other, _)| Rc::ptr_eq(other, node))
                .map_or_else(|| "?".to_owned(), |(_, id)| id.to_string())
        };
        let manager = live
            .root
            .with_downcast::<Artboard, _>(Artboard::focus_manager)
            .flatten()
            .expect("a focus manager");
        let traversal = manager
            .with_focus_manager(|manager| manager.get_traversable_nodes(None))
            .iter()
            .map(focus_name)
            .collect();
        let focusable_content =
            manager.with_focus_manager_mut(|manager| manager.has_focusable_content());
        let focused = manager
            .with_focus_manager(|manager| manager.primary_focus())
            .map(|node| focus_name(&node));
        let semantic_ids: HashMap<u32, CommandId> = present
            .iter()
            .map(|id| (semantic_node_of(live, id + 6).borrow().id(), *id))
            .collect();
        let semantic_name = |node: u32| {
            semantic_ids
                .get(&node)
                .map_or_else(|| format!("node {node}"), CommandId::to_string)
        };
        let semantics = semantics.with_semantic_manager_mut(|manager| {
            manager
                .snapshot()
                .iter()
                .map(|node| {
                    format!(
                        "{} role {} parent {} sibling {} bounds {} {} {} {}",
                        semantic_name(node.id),
                        node.role,
                        u32::try_from(node.parent_id)
                            .map_or_else(|_| "none".to_owned(), semantic_name),
                        node.sibling_index,
                        node.min_x,
                        node.min_y,
                        node.max_x,
                        node.max_y
                    )
                })
                .collect()
        });
        Self {
            hits,
            traversal,
            focusable_content,
            focused,
            semantics,
        }
    }
}

/// flex_row with the hit boxes `boxes` made in order, each after the object
/// given with it, and a fade at 1000 made after them since ids rise, with a
/// focus tree and a root semantic tree.
fn input_row(boxes: &[(CommandId, ObjectRef)]) -> (Live, RuntimeSemanticManagerHandle) {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = Vec::new();
    for (id, after) in boxes {
        commands.extend(hit_box(*id, *after));
    }
    commands.extend(fade(1000, 0, &[0]));
    live.apply(&commands).expect("the boxes");
    let manager = live
        .root
        .with_downcast_mut::<Artboard, _>(Artboard::ensure_focus_manager)
        .expect("live artboard");
    Artboard::build_focus_tree_handle(&live.root, Some(manager), None);
    let semantics = RuntimeSemanticManagerHandle::new(SemanticManager::new());
    live.instance
        .build_semantic_tree(Some(semantics.clone()), None);
    live.frame(0.0);
    (live, semantics)
}

/// A leaving box is not hit, takes no focus (focus it held moves as from a
/// hidden box) and is not in the semantic tree: an instance whose box 500
/// is leaving reads as one that never had it, while 500 is still drawn
/// where it stood.
#[test]
fn a_leaving_box_is_not_hit_focused_or_read() {
    let boxes = [400, 500];
    let (present, present_semantics) =
        input_row(&[(400, ObjectRef::Loaded(6)), (500, ObjectRef::Loaded(16))]);
    let (absent, absent_semantics) = input_row(&[(400, ObjectRef::Loaded(6))]);
    let before = Reads::of(&present, &present_semantics, &boxes);
    assert!(
        before.hits.iter().any(|hit| hit.ends_with(" 500")),
        "500 is hit before it leaves: {:?}",
        before.hits
    );
    assert!(before.traversal.contains(&"500".to_owned()));
    assert!(before.semantics.iter().any(|node| node.starts_with("500 ")));
    let focus = present
        .root
        .with_downcast::<Artboard, _>(Artboard::focus_manager)
        .flatten()
        .expect("a focus manager");
    let node = focus_node_of(&present, 505);
    focus.with_focus_manager_mut(|manager| manager.set_focus(node.clone()));
    assert_eq!(
        Reads::of(&present, &present_semantics, &boxes).focused,
        Some("500".to_owned())
    );
    present
        .apply(&[fade_out(500, 1000)])
        .expect("the box leaves");
    for elapsed in [0.0, 0.25, 0.25] {
        present.frame(elapsed);
        absent.frame(elapsed);
        assert_eq!(
            Reads::of(&present, &present_semantics, &boxes),
            Reads::of(&absent, &absent_semantics, &boxes),
            "read as absent"
        );
        focus.with_focus_manager_mut(|manager| manager.set_focus(node.clone()));
        assert_eq!(
            Reads::of(&present, &present_semantics, &boxes).focused,
            None,
            "focus is refused"
        );
    }
    assert!(present.instance.command_object(500).is_some());
}

/// `hosts_in_boxes` with a fade at 1000 and one row in its list, with a
/// focus tree and a root semantic tree.
fn hosts_in_boxes() -> (Live, RuntimeSemanticManagerHandle) {
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    let live = Live::load(&fixtures::hosts_in_boxes()).expect("hosts in boxes");
    live.apply(&fade(1000, 0, &[0])).expect("the fade");
    let list = live.loaded(13);
    ArtboardComponentList::mount_keyed_row_occurrence(&list, b"row", 1).expect("a row");
    ArtboardComponentList::commit_keyed_rows_occurrence(&list);
    let manager = live
        .root
        .with_downcast_mut::<Artboard, _>(Artboard::ensure_focus_manager)
        .expect("live artboard");
    Artboard::build_focus_tree_handle(&live.root, Some(manager), None);
    let semantics = RuntimeSemanticManagerHandle::new(SemanticManager::new());
    live.instance
        .build_semantic_tree(Some(semantics.clone()), None);
    live.frame(0.0);
    (live, semantics)
}

/// What a host reads of mounted content, by kind rather than id: the kind
/// hit at each point of a grid, the focus stops a traversal visits, whether
/// there is focusable content, and each semantic node's role and bounds.
#[derive(Debug, PartialEq)]
struct MountedReads {
    hits: Vec<String>,
    stops: usize,
    focusable_content: bool,
    semantics: Vec<String>,
}

impl MountedReads {
    fn of(live: &Live, semantics: &RuntimeSemanticManagerHandle) -> Self {
        let mut hits = Vec::new();
        for y in (0..100).step_by(5) {
            for x in (0..300).step_by(5) {
                let mut info = HitInfo {
                    area: IAabb {
                        left: x,
                        top: y,
                        right: x + 1,
                        bottom: y + 1,
                    },
                    mounts: Vec::new(),
                };
                let hit = live
                    .root
                    .with_downcast_mut::<Artboard, _>(|artboard| {
                        artboard.hit_test(&mut info, &Mat2D::identity())
                    })
                    .flatten();
                if let Some(hit) = hit {
                    hits.push(format!("{x},{y} {}", kind_name(&hit)));
                }
            }
        }
        let manager = live
            .root
            .with_downcast::<Artboard, _>(Artboard::focus_manager)
            .flatten()
            .expect("a focus manager");
        let stops = manager.with_focus_manager(|manager| manager.get_traversable_nodes(None).len());
        let focusable_content =
            manager.with_focus_manager_mut(|manager| manager.has_focusable_content());
        let semantics = semantics.with_semantic_manager_mut(|manager| {
            manager
                .snapshot()
                .iter()
                .map(|node| {
                    format!(
                        "role {} bounds {} {} {} {}",
                        node.role, node.min_x, node.min_y, node.max_x, node.max_y
                    )
                })
                .collect()
        });
        Self {
            hits,
            stops,
            focusable_content,
            semantics,
        }
    }
}

/// What a leaving box mounts, a nested artboard or a list's rows, is not
/// hit, takes no focus and is not in the semantic tree, with no record of
/// the leaving box's own above it: an instance whose host box is leaving
/// reads as one whose host box was dropped.
#[test]
fn what_a_leaving_box_mounts_is_not_hit_focused_or_read() {
    for (what, slot) in [("a nested artboard", 6), ("a list row", 10)] {
        let (present, present_semantics) = hosts_in_boxes();
        let (absent, absent_semantics) = hosts_in_boxes();
        let before = MountedReads::of(&present, &present_semantics);
        assert!(
            !before.hits.is_empty(),
            "{what}: the nested artboard's square is hit"
        );
        assert_eq!(before.stops, 2, "{what}: each host's focus record");
        assert_eq!(
            before.semantics.len(),
            2,
            "{what}: each host's semantic record: {:?}",
            before.semantics
        );
        let host = ObjectRef::Loaded(slot);
        present
            .apply(&[exit(host, 1000, &[Some(host)])])
            .expect("the host's box leaves");
        absent
            .apply(&[plain_drop(host)])
            .expect("the host's box drops");
        for elapsed in [0.0, 0.25] {
            present.frame(elapsed);
            absent.frame(elapsed);
            assert_eq!(
                MountedReads::of(&present, &present_semantics),
                MountedReads::of(&absent, &absent_semantics),
                "{what}: read as dropped at {elapsed}"
            );
        }
    }
}

// ---- In a scroll ----

/// A leaving item of a scroll's content is no scroll item, from the batch
/// that starts its exit: the item count, extent and index equal those of
/// the content without it, frame for frame, scrolled or not. It still
/// scrolls with its siblings, where it stood.
#[test]
fn a_leaving_item_is_no_scroll_item() {
    use crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint;
    let offset = key("ScrollConstraint", "scrollOffsetY");
    let leaving = Live::load(&fixtures::scroller()).expect("scroller");
    let absent = Live::load(&fixtures::scroller()).expect("scroller");
    for live in [&leaving, &absent] {
        live.frame(0.0);
        live.apply(&fade(1000, 0, &[0])).expect("the definition");
    }
    // The green item (15) leaves; the other run never has it.
    leaving
        .apply(&[exit(
            ObjectRef::Loaded(15),
            1000,
            &[Some(ObjectRef::Loaded(15))],
        )])
        .expect("the item leaves");
    absent
        .apply(&[plain_drop(ObjectRef::Loaded(15))])
        .expect("the item drops");
    let read = |live: &Live| {
        let items = live
            .loaded(9)
            .with_downcast::<ScrollConstraint, _>(|scroll| {
                format!(
                    "items {} max {} min {} offset {} index {}",
                    scroll.scroll_item_count(),
                    scroll.max_offset_y(),
                    scroll.min_offset_y(),
                    scroll.clamped_offset_y(),
                    scroll.scroll_index()
                )
            })
            .expect("the scroll");
        let others: Vec<String> = [10, 20, 25]
            .map(|index| format!("{:?}", world(&live.loaded(index))))
            .into();
        (items, others)
    };
    assert_eq!(read(&leaving), read(&absent), "in the same batch");
    // The leaving item keeps its distance from the red item above it.
    let gap = |live: &Live| world(&live.loaded(15)).ty() - world(&live.loaded(10)).ty();
    let kept = gap(&leaving);
    let red = world(&leaving.loaded(10)).ty();
    for (elapsed, y) in [(0.0, -10.0), (0.25, -15.0), (0.25, -20.0)] {
        for live in [&leaving, &absent] {
            assert!(CoreRegistry::set_double_handle(
                &live.loaded(9),
                offset.into(),
                y
            ));
        }
        leaving.frame(elapsed);
        absent.frame(elapsed);
        assert_eq!(read(&leaving), read(&absent), "scrolled to {y}");
        assert_eq!(gap(&leaving), kept, "it scrolls with its siblings");
    }
    assert_ne!(world(&leaving.loaded(10)).ty(), red, "the content scrolled");
}

// ---- The end ----

/// The exit's end drops the box on the frame it ends, with one rebuild and
/// nothing reported; its id stays dropped. No rebuild before it or after.
#[test]
fn an_exit_that_ends_drops_its_box_with_one_rebuild() {
    let live = two_boxes();
    let mut commands = fade(1000, 0, &[0]);
    commands.push(fade_out(100, 1000));
    let applied = live.apply(&commands).expect("the box leaves");
    assert!(applied.played.is_empty() && applied.ended.is_empty());
    let revision = applied.revision;
    let start = Artboard::rebuilds();
    // Steps a float sums exactly, so the end falls on the fourth.
    for _ in 0..3 {
        live.frame(0.25);
    }
    assert_eq!(Artboard::rebuilds(), start, "no rebuild while it leaves");
    assert!(live.instance.command_object(100).is_some());
    assert!(opacity(&live.object(100)) > 0.0);
    live.frame(0.25);
    assert_eq!(Artboard::rebuilds(), start + 1, "one rebuild on the end");
    assert_eq!(live.instance.tree_revision(), revision + 1);
    for id in 100..=104 {
        assert!(live.instance.command_object(id).is_none(), "{id} dropped");
    }
    assert!(!any_leaving(&live));
    assert_eq!(
        Artboard::ended_motion_count(&live.root),
        0,
        "nothing reported"
    );
    for _ in 0..5 {
        live.frame(1.0 / 60.0);
    }
    assert_eq!(Artboard::rebuilds(), start + 1, "none after");
    let error = live
        .apply(&box_commands(
            100,
            ObjectRef::Loaded(3),
            None,
            fixtures::RED,
        ))
        .expect_err("the id is dropped");
    assert!(
        matches!(
            error.problem,
            BatchProblem::IdNotAboveMark { id: 100, mark } if mark >= 104
        ),
        "{:?}",
        error.problem
    );
    let error = live
        .apply(&[plain_drop(ObjectRef::Id(100))])
        .expect_err("gone");
    assert_eq!(
        error.problem,
        BatchProblem::NoSuchObject(ObjectRef::Id(100))
    );
}

/// A one-shot exit over no frames (a duration of 0) is taken and ends at
/// its first advance: the box leaves with its batch, is drawn at its
/// pose for no frame, and is dropped at the next batch point, right after
/// that advance, even an advance of no time.
#[test]
fn an_exit_over_no_frames_drops_at_the_next_advance() {
    for elapsed in [0.0, 1.0 / 60.0] {
        let live = two_boxes();
        let mut commands = fade(1000, 0, &[0]);
        commands.insert(
            4,
            set(
                1000,
                "LinearAnimation",
                "duration",
                CommandValue::Unsigned(0),
            ),
        );
        commands.push(fade_out(100, 1000));
        live.apply(&commands).expect("the box leaves");
        assert!(is_leaving(&live, 100));
        let start = Artboard::rebuilds();
        live.frame(elapsed);
        assert_eq!(Artboard::rebuilds(), start + 1, "after {elapsed}");
        assert!(live.instance.command_object(100).is_none());
        assert!(!any_leaving(&live));
    }
}

/// An exit on a static page plays: the page advances by the step's elapsed
/// time and keeps going while the box leaves; the step its exit ends in
/// drops the box, reports nothing and settles.
#[test]
fn an_exit_plays_on_a_static_page() {
    use crate::ArtboardInstance;
    use crate::page_player::{PagePlayer, Playback};
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut board =
        ArtboardInstance::from_native_handle(live._file.clone(), 0, live.instance.clone());
    let mut playback = Playback::StaticArtboard;
    let player = PagePlayer::default();
    player_step(&player, &mut board, &mut playback, 0.25);
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(6),
        1000,
        &[Some(ObjectRef::Loaded(6))],
    ));
    live.apply(&commands).expect("the box leaves");
    let boxed = live.loaded(6);
    for expected in [0.75, 0.5, 0.25] {
        let output = player_step(&player, &mut board, &mut playback, 0.25);
        assert!((opacity(&boxed) - expected).abs() < 1e-5);
        assert!(output.keep_going && !output.settled);
    }
    let last = player_step(&player, &mut board, &mut playback, 0.25);
    assert!(!boxed.is_alive(), "dropped in the step it ends");
    assert!(last.settled);
    assert!(last.events.iter().all(|event| event.motion_ended.is_none()));
    let after = player_step(&player, &mut board, &mut playback, 0.25);
    assert!(!after.keep_going && after.settled);
}

/// Several exits that end on one frame drop in one batch: one rebuild.
#[test]
fn exits_ending_together_drop_in_one_batch() {
    let live = two_boxes();
    let mut commands = fade(1000, 0, &[0]);
    commands.push(fade_out(100, 1000));
    commands.push(fade_out(200, 1000));
    live.apply(&commands).expect("both leave");
    let start = Artboard::rebuilds();
    for _ in 0..4 {
        live.frame(0.25);
    }
    assert_eq!(Artboard::rebuilds(), start + 1);
    assert!(live.instance.command_object(100).is_none());
    assert!(live.instance.command_object(200).is_none());
}

// ---- Nested, moved and dropped mid-exit ----

/// two_boxes with a child box 300 in box 100, and fades at 1000 and 2000.
fn nested() -> Live {
    let live = two_boxes();
    let mut commands = box_commands(
        300,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(103)),
        fixtures::BLUE,
    );
    commands.extend(fade(1000, 0, &[0]));
    commands.extend(fade(2000, 0, &[0]));
    live.apply(&commands).expect("the child and the fades");
    live.frame(0.0);
    live
}

/// A child leaving when its parent starts to leave keeps playing; when it
/// ends first nothing drops, and it goes with its parent when the parent's
/// exit ends. Once the parent leaves, nothing gives the child an exit or
/// drops it alone.
#[test]
fn a_box_leaving_inside_a_leaving_box_goes_with_it() {
    let live = nested();
    live.apply(&[fade_out(300, 1000)])
        .expect("the child leaves");
    live.frame(0.5);
    live.apply(&[fade_out(100, 2000)])
        .expect("its parent leaves");
    assert!(is_leaving(&live, 100) && is_leaving(&live, 300));
    for (command, problem) in [
        (
            fade_out(300, 1000),
            BatchProblem::ExitWhileLeaving(ObjectRef::Id(300)),
        ),
        (
            plain_drop(ObjectRef::Id(300)),
            BatchProblem::Leaving(ObjectRef::Id(300)),
        ),
    ] {
        let error = live.apply(&[command]).expect_err("refused");
        assert_eq!(error.problem, problem);
    }
    let start = Artboard::rebuilds();
    live.frame(0.5);
    assert!(
        live.instance.command_object(300).is_some(),
        "the child's end drops nothing"
    );
    assert_eq!(opacity(&live.object(300)), 0.0);
    live.frame(0.25);
    assert_eq!(Artboard::rebuilds(), start);
    live.frame(0.25);
    assert_eq!(Artboard::rebuilds(), start + 1);
    for id in [100, 300] {
        assert!(live.instance.command_object(id).is_none(), "{id} dropped");
    }
    assert!(!any_leaving(&live));
}

/// A leaving box moves with its parent: its offset from the parent and
/// its frame are kept when the parent moves, and a move of the leaving
/// box itself is refused.
#[test]
fn a_leaving_box_moves_with_its_parent() {
    let live = two_boxes();
    let mut commands = box_commands(
        300,
        ObjectRef::Id(200),
        Some(ObjectRef::Id(203)),
        fixtures::BLUE,
    );
    commands.extend(fade(1000, 0, &[0]));
    live.apply(&commands).expect("a child of 200");
    live.frame(0.0);
    live.apply(&[fade_out(300, 1000)])
        .expect("the child leaves");
    live.frame(0.25);
    let offset = |live: &Live| {
        world(&live.object(300)).translation() - world(&live.object(200)).translation()
    };
    let (frame, at, parent) = (
        frame_of(&live.object(300)),
        offset(&live),
        world(&live.object(200)),
    );
    let applied = live
        .apply(&[move_to(
            ObjectRef::Id(200),
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
        )])
        .expect("the parent moves");
    assert_eq!(applied.moved, [ObjectRef::Id(200)]);
    let error = live
        .apply(&[move_to(ObjectRef::Id(300), ObjectRef::Loaded(3), None)])
        .expect_err("the leaving box moves");
    assert_eq!(error.problem, BatchProblem::Leaving(ObjectRef::Id(300)));
    live.frame(0.25);
    assert_ne!(world(&live.object(200)), parent, "the parent moved");
    assert_eq!(offset(&live), at);
    assert_eq!(frame_of(&live.object(300)), frame);
    live.frame(0.5);
    assert!(live.instance.command_object(300).is_none());
    assert!(live.instance.command_object(200).is_some());
}

/// A leaving box is torn down through a live box it is in: a plain drop
/// of its parent takes it in that batch, with that batch's one rebuild,
/// cuts its exit short and forgets it. The instance then equals one whose
/// child never left, its parent dropped at the same time; the exit's end
/// never comes. A plain drop of the leaving box itself is refused.
#[test]
fn a_drop_of_a_leaving_boxs_parent_takes_it_at_once() {
    let leaving = nested();
    let outright = nested();
    leaving
        .apply(&[fade_out(300, 1000)])
        .expect("the child leaves");
    leaving.frame(0.25);
    outright.frame(0.25);
    let error = leaving
        .apply(&[plain_drop(ObjectRef::Id(300))])
        .expect_err("the leaving box is not named");
    assert_eq!(error.problem, BatchProblem::Leaving(ObjectRef::Id(300)));
    let start = Artboard::rebuilds();
    let applied = leaving
        .apply(&[plain_drop(ObjectRef::Id(100))])
        .expect("its parent drops");
    assert!(applied.rebuilt);
    assert_eq!(
        Artboard::rebuilds(),
        start + 1,
        "one rebuild, in that batch"
    );
    outright
        .apply(&[plain_drop(ObjectRef::Id(100))])
        .expect("the parent drops");
    for id in 300..=304 {
        assert!(leaving.instance.command_object(id).is_none(), "{id}");
    }
    assert!(!any_leaving(&leaving), "the exit is forgotten");
    let start = Artboard::rebuilds();
    for elapsed in [0.0, 0.5, 0.5, 0.1] {
        let a = Snapshot::of(&leaving.root, leaving.frame(elapsed));
        let b = Snapshot::of(&outright.root, outright.frame(elapsed));
        assert_eq!(a.difference(&b), None);
    }
    assert_eq!(Artboard::rebuilds(), start, "the exit's end never comes");
}

/// A leaving box whose parent then leaves goes on as part of it: its own
/// exit plays on. When the parent's exit ends first, the engine's one
/// batch drops the parent with the child, whose exit is cut short and
/// forgotten. (The child ending first is
/// `a_box_leaving_inside_a_leaving_box_goes_with_it`.)
#[test]
fn a_leaving_parent_that_ends_first_takes_a_leaving_child() {
    let live = nested();
    // A half-second fade at 3000.
    let mut short = fade(3000, 0, &[0]);
    short.insert(
        4,
        set(
            3000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(30),
        ),
    );
    live.apply(&short).expect("a short fade");
    live.apply(&[fade_out(300, 1000)])
        .expect("the child leaves");
    live.frame(0.25);
    live.apply(&[fade_out(100, 3000)])
        .expect("its parent leaves");
    live.frame(0.25);
    let child = opacity(&live.object(300));
    assert!((child - 0.5).abs() < 1e-5, "the child's exit plays on");
    let start = Artboard::rebuilds();
    live.frame(0.25);
    assert_eq!(Artboard::rebuilds(), start + 1, "one engine batch");
    for id in [100, 300] {
        assert!(live.instance.command_object(id).is_none(), "{id} dropped");
    }
    assert!(!any_leaving(&live));
    live.frame(1.0);
    assert_eq!(Artboard::rebuilds(), start + 1);
}

/// An exit's end under a state machine bound since the exit began: the
/// engine's drop applies at the end (stage 2, UNIV-7709), the page is owed
/// no more time, and the machine follows the drop. After it, the machine
/// and the drawing equal a machine bound to, and the drawing of, the same
/// instance with the box dropped outright: its hits, what a grid of points
/// hits and a script of presses and scrolls, and every pixel command.
#[test]
fn an_ended_exit_drops_under_a_machine_bound_since_which_follows() {
    use super::super::machine_tests::{View, bind, run_frames, tap, tapped_row};
    let live = Live::load(&tapped_row()).expect("the tapped row");
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(11),
        1000,
        &[Some(ObjectRef::Loaded(11))],
    ));
    live.apply(&commands).expect("b leaves");
    let machine = bind(&live);
    run_frames(&live, &machine);
    assert!(any_leaving(&live), "b leaves while the machine is bound");
    live.frame(1.0);
    assert!(
        live.root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects[11].is_none())
            .expect("live artboard"),
        "dropped at its end while bound"
    );
    assert!(!any_leaving(&live));
    assert!(
        !Artboard::has_playing_motions(&live.root),
        "the page is owed no time"
    );
    run_frames(&live, &machine);
    assert_eq!(tap(&machine, 60.0, 20.0), ["c"], "c sits where b was");

    let gone = Live::load(&tapped_row()).expect("the tapped row");
    gone.apply(&fade(1000, 0, &[0]))
        .expect("the same definition");
    gone.apply(&[plain_drop(ObjectRef::Loaded(11))])
        .expect("b dropped outright");
    let fresh = bind(&gone);
    run_frames(&gone, &fresh);
    assert_eq!(tap(&fresh, 60.0, 20.0), ["c"]);
    assert_eq!(live.frame(0.0), gone.frame(0.0), "drawn the same");
    assert_eq!(View::of(&live, &machine), View::of(&gone, &fresh));
}

/// A batch that drops a box with an exit runs `before_batch_changes` before
/// marking the box leaving: a held scroll bar thumb drag ends cleanly when the
/// thumb starts leaving, clearing `is_scroll_bar_dragging` on the surviving
/// ScrollConstraint; pressing where the leaving thumb stands does not start a
/// new drag; and when the exit finishes and removes the thumb, the scroll
/// settles and equals a machine bound after an outright drop (UNIV-8172).
#[test]
fn an_ended_exit_ends_a_held_gesture_before_its_drop() {
    use super::super::machine_tests::{View, bind, lift, press, run_frames, scroller_with_thumb};
    use crate::mechanical_port::source::{
        advance_flags::AdvanceFlags, constraints::scrolling::scroll_constraint::ScrollConstraint,
    };
    let bytes = scroller_with_thumb();
    let live = Live::load(&bytes).expect("the scroll bar scene");
    let machine = bind(&live);
    run_frames(&live, &machine);
    press(&machine, 110.0, 20.0, 1);
    let scroll = live.loaded(12);
    assert!(
        scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "thumb press marks S scroll-bar dragging"
    );
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(36),
        1000,
        &[Some(ObjectRef::Loaded(36))],
    ));
    live.apply(&commands)
        .expect("thumb starts leaving while machine is bound");
    assert!(
        !scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "S cleared is_scroll_bar_dragging when the thumb started leaving"
    );
    lift(&machine, 110.0, 20.0, 1);
    // Pressing where the leaving thumb stands does not start a new drag.
    press(&machine, 110.0, 20.0, 2);
    assert!(
        !scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "leaving thumb takes no press"
    );
    lift(&machine, 110.0, 20.0, 2);
    // Advance past the 1s exit so `apply_exit_ends` drops the thumb.
    live.frame(1.0);
    assert!(
        live.root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects[36].is_none())
            .expect("live artboard"),
        "thumb dropped at exit end"
    );
    run_frames(&live, &machine);
    assert!(
        !scroll
            .with_downcast::<ScrollConstraint, _>(ScrollConstraint::scroll_active)
            .expect("live scroll"),
        "S remains clear after the exit drop removed the thumb"
    );
    let active_after = scroll
        .with_downcast_mut::<ScrollConstraint, _>(|s| {
            s.advance_component(
                1.0 / 60.0,
                AdvanceFlags::ANIMATE | AdvanceFlags::ADVANCE_NESTED | AdvanceFlags::NEW_FRAME,
            )
        })
        .expect("live scroll");
    assert!(!active_after, "S settles after exit drop");

    let gone = Live::load(&bytes).expect("the scroll bar scene");
    gone.frame(0.0);
    gone.apply(&fade(1000, 0, &[0]))
        .expect("the same definition");
    gone.apply(&[plain_drop(ObjectRef::Loaded(36))])
        .expect("thumb dropped outright");
    let fresh = bind(&gone);
    run_frames(&gone, &fresh);
    assert_eq!(View::of(&live, &machine), View::of(&gone, &fresh));
}

// ---- An exit holds its last pose until its box is dropped ----

/// `nested` with a half-second fade at 3000 and a looping fade at 4000,
/// played as motion 5001 on the child box 300 when `looping`, then a frame
/// of no time.
fn nested_with_a_loop(looping: bool) -> Live {
    let live = nested();
    let mut commands = fade(3000, 0, &[0]);
    commands.insert(
        4,
        set(
            3000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(30),
        ),
    );
    commands.extend(fade(4000, 1, &[0]));
    live.apply(&commands).expect("the fades");
    if looping {
        live.apply(&[play(5001, 4000, &[Some(ObjectRef::Id(300))])])
            .expect("the loop plays on the child");
    }
    live.frame(0.0);
    live
}

/// The child box 300 starts a half-second fade-out, then its parent 100 a
/// one-second one. Each frame from then to the parent's drop, drawn, and
/// whether the page is owed time.
fn inner_exit_ending_first(live: &Live, between: impl Fn(&Live, f32)) -> Vec<(String, bool)> {
    live.apply(&[fade_out(300, 3000)])
        .expect("the child leaves");
    live.apply(&[fade_out(100, 2000)])
        .expect("its parent leaves");
    let mut frames = Vec::new();
    let mut elapsed_total = 0.0;
    while live.instance.command_object(100).is_some() {
        between(live, elapsed_total);
        elapsed_total += 0.1;
        let drawn = live.frame(0.1);
        frames.push((drawn, Artboard::has_playing_motions(&live.root)));
        assert!(frames.len() < 20, "the parent is dropped");
    }
    frames
}

/// An exit holds its last pose until its box is dropped, whatever ordinary
/// motion plays on the same property: exits apply after the played motions
/// for the box's whole leaving life. A child whose fade-out ends before its
/// parent's is retained, and a loop on its opacity does not bring it back:
/// every frame is drawn as with no loop, while its exit plays and after it
/// ended. With no loop, the page is owed time until the parent's drop, the
/// held child owing none of its own, and not after. (The loop owes time of
/// its own as long as it plays.)
#[test]
fn an_ended_exit_holds_its_pose_under_a_looping_motion_until_its_box_drops() {
    let looping = nested_with_a_loop(true);
    let plain = nested_with_a_loop(false);
    let a = inner_exit_ending_first(&looping, |_, _| {});
    let b = inner_exit_ending_first(&plain, |_, _| {});
    assert_eq!(a.len(), b.len(), "dropped on the same frame");
    let frames = b.len();
    for (index, ((looped, _), (plain, owed))) in a.iter().zip(&b).enumerate() {
        assert_eq!(looped, plain, "drawn the same on frame {index}");
        assert_eq!(*owed, index + 1 < frames, "owed on frame {index}");
    }
}

/// A later `Set` of an exited property is refused by name (`Leaving`): the
/// batch check reads which boxes leave from the exits' owner, the same
/// owner that holds the pose. Nothing it would set is drawn, while the
/// exit plays or after it ended and holds its pose.
#[test]
fn a_set_on_an_exited_property_is_refused_and_draws_nothing() {
    let tried = nested_with_a_loop(false);
    let plain = nested_with_a_loop(false);
    let set_opacity = |live: &Live, at: f32| {
        if !(0.2..0.3).contains(&at) && !(0.7..0.8).contains(&at) {
            return;
        }
        let error = live
            .apply(&[Command::Set {
                object: ObjectRef::Id(300),
                property: OPACITY,
                value: CommandValue::Number(1.0),
            }])
            .expect_err("the leaving child is not named");
        assert_eq!(error.problem, BatchProblem::Leaving(ObjectRef::Id(300)));
    };
    let a = inner_exit_ending_first(&tried, set_opacity);
    let b = inner_exit_ending_first(&plain, |_, _| {});
    assert_eq!(a, b);
}

/// An outermost exit under a state machine bound since it began: a loop on
/// the box's opacity does not bring it back while the exit plays, and the
/// engine's drop at its end applies (stage 2, UNIV-7709). Drawn as with no
/// loop on every frame, the one it is dropped in included.
#[test]
fn an_exit_under_a_machine_bound_since_holds_its_pose_under_a_looping_motion() {
    let run = |looping: bool| {
        let live = Live::load(&fixtures::flex_row_with_a_state_machine()).expect("flex row");
        let mut commands = fade(1000, 0, &[0]);
        commands.extend(fade(2000, 1, &[0]));
        live.apply(&commands).expect("the fades");
        if looping {
            live.apply(&[play(5001, 2000, &[Some(ObjectRef::Loaded(11))])])
                .expect("the loop");
        }
        live.frame(0.0);
        live.apply(&[exit(
            ObjectRef::Loaded(11),
            1000,
            &[Some(ObjectRef::Loaded(11))],
        )])
        .expect("the box leaves");
        let machine = live
            .instance
            .state_machine_at(0)
            .expect("a state machine instance");
        let mut frames = Vec::new();
        for _ in 0..4 {
            frames.push(live.frame(0.15));
        }
        assert!(any_leaving(&live), "leaving while bound");
        frames.push(live.frame(1.0));
        assert!(!any_leaving(&live), "dropped at its end while bound");
        drop(machine);
        frames
    };
    let (a, b) = (run(true), run(false));
    for (index, (a, b)) in a.iter().zip(&b).enumerate() {
        assert_eq!(a, b, "drawn the same on frame {index}");
    }
}

// ---- One fact: whether a box is leaving ----

/// The boxes whose flag says they are leaving, read from every object of
/// the table, and the leaving roots the exit owner indexes.
fn flagged_and_indexed(live: &Live) -> (HashSet<CoreHandle>, HashSet<CoreHandle>) {
    live.root
        .with_downcast::<Artboard, _>(|artboard| {
            let flagged = artboard
                .objects
                .iter()
                .flatten()
                .filter(|object| !object.is_type_of(ArtboardBase::TYPE_KEY))
                .filter(|object| LayoutComponent::is_leaving_box(object))
                .cloned()
                .collect();
            let indexed = artboard
                .command_tree
                .as_ref()
                .map(|tree| tree.leaving_roots().into_iter().collect())
                .unwrap_or_default();
            (flagged, indexed)
        })
        .expect("live artboard")
}

/// The flag on a box and the exit owner's index change together, in one
/// owner, so they name the same boxes after every step: a box starting to
/// leave, one starting around it, a refused batch that would start a third
/// (refused at its check, before either changes), the inner exit ending
/// (held, both still leaving) and the outer one's drop.
#[test]
fn the_leaving_flags_and_the_exit_index_name_the_same_boxes() {
    let live = nested_with_a_loop(false);
    let agree = |live: &Live, ids: &[CommandId], step: &str| {
        let (flagged, indexed) = flagged_and_indexed(live);
        let wanted: HashSet<CoreHandle> = ids.iter().map(|id| live.object(*id)).collect();
        assert_eq!(flagged, indexed, "{step}: the flags and the index agree");
        assert_eq!(flagged, wanted, "{step}: the boxes leaving");
    };
    agree(&live, &[], "before");
    live.apply(&[fade_out(300, 3000)])
        .expect("the child leaves");
    agree(&live, &[300], "start");
    live.apply(&[fade_out(100, 2000)])
        .expect("its parent leaves");
    agree(&live, &[100, 300], "nested start");
    let error = live
        .apply(&[fade_out(200, 1000), plain_drop(ObjectRef::Id(300))])
        .expect_err("the leaving child is named");
    assert_eq!(error.problem, BatchProblem::Leaving(ObjectRef::Id(300)));
    agree(&live, &[100, 300], "refused batch");
    live.frame(0.6);
    assert!(
        live.instance.command_object(300).is_some(),
        "the child's end drops nothing"
    );
    agree(&live, &[100, 300], "end of the inner exit");
    live.frame(0.5);
    assert!(live.instance.command_object(100).is_none(), "dropped");
    agree(&live, &[], "drop of the outer box");
    assert!(!any_leaving(&live));
}

// ---- Mid-transition ----

/// Each of `boxes`, read after the batch that starts the exit, holds its
/// frame and place on every frame until the exit's end.
fn holds(live: &Live, boxes: &[CoreHandle], what: &str) {
    let read = || {
        boxes
            .iter()
            .map(|object| (frame_of(object), world(object)))
            .collect::<Vec<_>>()
    };
    let held = read();
    live.frame(0.0);
    for step in 0..8 {
        live.frame(0.1);
        assert_eq!(read(), held, "{what}: frame {step} after the exit starts");
    }
}

/// Whether `object` glides on the next frame of a tenth.
fn glides(live: &Live, object: &CoreHandle) -> bool {
    let before = frame_of(object);
    live.frame(0.1);
    frame_of(object) != before
}

/// A box that starts leaving mid-way through a layout transition holds the
/// frame it has at that batch, and so does every box in it: the transition
/// ends where it stands, smoothing included, as it does for a box moved to
/// another parent. For the box itself, gliding and after a retarget, and
/// for a box in it, in a translated row (no CSS record) and a CSS one.
#[test]
fn a_box_leaving_mid_transition_holds_its_frame() {
    let loaded = |slot: usize| ObjectRef::Loaded(slot as u32);
    let settle = |live: &Live| {
        live.frame(0.0);
        live.frame(2.0);
        live.frame(2.0);
    };
    // The row, a, b and c of each file, a in the row.
    let rows = [
        ("translated", fixtures::translated_row(false), [2, 4, 8, 12]),
        ("css", fixtures::animated_row(), [3, 6, 11, 16]),
    ];
    for (what, bytes, [row, a, b, c]) in rows {
        for retarget in [false, true] {
            let what = format!("{what}, retarget {retarget}");
            let live = Live::load(&bytes).expect("a row");
            live.apply(&fade(1000, 0, &[0])).expect("the fade");
            settle(&live);
            let to = |after: usize| move_to(loaded(a), loaded(row), Some(loaded(after)));
            live.apply(&[to(c)]).expect("a after c");
            live.frame(0.0);
            for _ in 0..3 {
                live.frame(0.1);
            }
            if retarget {
                live.apply(&[to(b)]).expect("a after b");
                live.frame(0.0);
                live.frame(0.1);
            }
            assert!(glides(&live, &live.loaded(a)), "{what}: a glides");
            live.apply(&[exit(loaded(a), 1000, &[Some(loaded(a))])])
                .expect("a leaves");
            holds(&live, &[live.loaded(a)], &what);
        }
    }
    // a in c, gliding over in c when b moves in before it, while c glides
    // over in the row; then c leaves. The row, b, c and a of each file.
    let nested = [
        ("translated", fixtures::translated_row(true), [2, 4, 8, 12]),
        ("css", fixtures::animated_row(), [3, 11, 16, 6]),
    ];
    for (what, bytes, [_, b, c, a]) in nested {
        let live = Live::load(&bytes).expect("a row");
        live.apply(&fade(1000, 0, &[0])).expect("the fade");
        settle(&live);
        if what == "css" {
            live.apply(&[move_to(loaded(a), loaded(c), None)])
                .expect("a into c");
            settle(&live);
        }
        live.apply(&[move_to(loaded(b), loaded(c), None)])
            .expect("b into c, before a");
        live.frame(0.0);
        for _ in 0..3 {
            live.frame(0.1);
        }
        assert!(glides(&live, &live.loaded(a)), "{what}: a glides in c");
        live.apply(&[exit(loaded(c), 1000, &[Some(loaded(c))])])
            .expect("c leaves");
        holds(&live, &[live.loaded(c), live.loaded(a)], what);
    }
}

/// A box mid-transition in what a leaving box mounts holds its frame too:
/// what the box mounts is among its boxes. In a nested artboard.
#[test]
fn a_box_mid_transition_in_a_nested_artboard_holds_its_frame() {
    a_mounted_box_mid_transition_holds_its_frame("a nested artboard", 6, 9);
}

/// The same in a list's row.
#[test]
fn a_box_mid_transition_in_a_list_row_holds_its_frame() {
    a_mounted_box_mid_transition_holds_its_frame("a list row", 10, 13);
}

/// In `gliding_hosts`, q glides in what the host at slot `host` mounts when
/// the box at slot `holder`, holding that host, starts leaving; p and q hold
/// their frames.
fn a_mounted_box_mid_transition_holds_its_frame(what: &str, holder: u32, host: usize) {
    let live = gliding();
    let [p, q] = boxes_of(&mounted(&live, host));
    // p narrows, so q glides over.
    assert!(CoreRegistry::set_double_handle(
        &p,
        key("LayoutComponent", "width").into(),
        20.0
    ));
    live.frame(0.0);
    for _ in 0..3 {
        live.frame(0.1);
    }
    assert!(glides(&live, &q), "{what}: q glides");
    let holder = ObjectRef::Loaded(holder);
    live.apply(&[exit(holder, 1000, &[Some(holder)])])
        .expect("the host's box leaves");
    holds(&live, &[p, q], what);
}

/// A box in what a leaving box mounts holds its frame for as long as the
/// box leaves, not only at the batch: a nested artboard that lays itself
/// out solves nothing while it is in a leaving box, though its own motion
/// narrowing p goes on playing.
#[test]
fn a_nested_artboard_in_a_leaving_box_holds_its_frames_while_its_motion_plays() {
    let live = gliding();
    let nested = mounted(&live, 9);
    let [p, q] = boxes_of(&nested);
    let mut commands = narrow(2000);
    commands.push(play(5001, 2000, &[Some(ObjectRef::Loaded(2))]));
    nested.apply_commands(&commands).expect("p narrows");
    let holder = ObjectRef::Loaded(6);
    live.apply(&[exit(holder, 1000, &[Some(holder)])])
        .expect("the host's box leaves");
    let width = || CoreRegistry::get_double_handle(&p, key("LayoutComponent", "width").into());
    let before = width();
    holds(&live, &[p.clone(), q], "a nested artboard");
    assert_ne!(width(), before, "p's own motion plays on");
}

/// `gliding_hosts` with a fade at 1000 and one row in its list, settled.
fn gliding() -> Live {
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    let live = Live::load(&fixtures::gliding_hosts()).expect("gliding hosts");
    live.apply(&fade(1000, 0, &[0])).expect("the fade");
    let list = live.loaded(13);
    ArtboardComponentList::mount_keyed_row_occurrence(&list, b"row", 1).expect("a row");
    ArtboardComponentList::commit_keyed_rows_occurrence(&list);
    live.frame(0.0);
    live.frame(2.0);
    live.frame(2.0);
    live
}

/// The first instance the host at slot `host` mounts.
fn mounted(live: &Live, host: usize) -> RuntimeArtboardInstanceHandle {
    live.loaded(host)
        .with(|host| {
            host.as_artboard_host()
                .and_then(|host| host.artboard_instance(0))
        })
        .flatten()
        .expect("a mounted artboard")
}

/// Boxes p and q of a mounted "glide" (its slots 2 and 4).
fn boxes_of(instance: &RuntimeArtboardInstanceHandle) -> [CoreHandle; 2] {
    ["p", "q"].map(|name| {
        instance
            .with_artboard(|artboard| artboard.find_handle::<LayoutComponent>(name))
            .expect("a box of the mounted artboard")
    })
}

/// A definition `id` of one second at 60 fps keying the width of slot 0
/// from 40 to 10. Its parts take the ids after `id`.
fn narrow(id: CommandId) -> Vec<Command> {
    keyed_double(id, key("LayoutComponent", "width"), 40.0, 10.0)
}

/// A definition `id` of one second at 60 fps sliding slot 0 right by 60:
/// its x from 0 to 60. Its parts take the ids after `id`.
fn slide(id: CommandId) -> Vec<Command> {
    keyed_double(id, key("Node", "x"), 0.0, 60.0)
}

/// A definition `id` of one second at 60 fps keying `property` of slot 0
/// linearly from `from` to `to`. Its parts take the ids after `id`.
fn keyed_double(id: CommandId, property: u16, from: f32, to: f32) -> Vec<Command> {
    let mut commands = vec![
        part(id, "LinearAnimation"),
        set(id, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            id,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(60),
        ),
        part(id + 1, "KeyedObject"),
        set(id + 1, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(id + 2, "KeyedProperty"),
        set(
            id + 2,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(property.into()),
        ),
    ];
    for (at, frame, value) in [(id + 3, 0, from), (id + 4, 60, to)] {
        commands.extend([
            part(at, "KeyFrameDouble"),
            set(at, "KeyFrameDouble", "frame", CommandValue::Unsigned(frame)),
            set(
                at,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            set(at, "KeyFrameDouble", "value", CommandValue::Number(value)),
        ]);
    }
    commands
}

/// An exit's targets ask what every writer in a batch asks
/// (`MotionPlan::is_definition_part`): a part of a definition made by
/// command, in the same batch or an earlier one, is no target.
#[test]
fn an_exit_naming_a_definition_part_as_a_target_is_refused() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let part = ObjectRef::Id(1001);
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(ObjectRef::Loaded(6), 1000, &[Some(part)]));
    let error = live.apply(&commands).expect_err("a part made in the batch");
    assert_eq!(error.problem, BatchProblem::DefinitionIsFixed(part));
    assert_eq!(error.command, commands.len() - 1);
    live.apply(&fade(1000, 0, &[0])).expect("the fade");
    let error = live
        .apply(&[exit(ObjectRef::Loaded(6), 1000, &[Some(part)])])
        .expect_err("a part made by an earlier batch");
    assert_eq!(error.problem, BatchProblem::DefinitionIsFixed(part));
    assert!(!any_leaving(&live), "nothing leaves");
}

/// A bound list's row drops a box with an exit under its bound machine,
/// finishes the exit, and carries no leaving state when a new item reuses it
/// from the pool. What other command state it carries (a created box, a motion
/// played to its end) is printed; it is UNIV-7876's.
#[test]
fn a_pooled_row_reused_for_a_new_item_carries_no_leaving_state() {
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
    use crate::mechanical_port::source::viewmodel::{
        viewmodel_instance::ViewModelInstance,
        viewmodel_instance_list_item::ViewModelInstanceListItem,
    };
    let live = Live::load(&fixtures::pooled_rows()).expect("pooled rows");
    let list = live.loaded(9);
    let item = || {
        let arena = list.retain_arena().expect("list arena");
        let model = arena.insert(ViewModelInstance::default());
        model.with_downcast_mut::<ViewModelInstance, _>(|model| {
            model.base.set_view_model_id_value(7)
        });
        let item = arena.insert(ViewModelInstanceListItem::default());
        item.with_downcast_mut::<ViewModelInstanceListItem, _>(|item| {
            item.set_view_model_instance(Some(model))
        });
        item
    };
    let row_of = || {
        list.with_downcast::<ArtboardComponentList, _>(|list| list.artboard_instance(0))
            .flatten()
            .expect("a row")
    };
    ArtboardComponentList::update_list_occurrence(&list, &[item()]);
    live.frame(0.0);
    let row = row_of();
    let p_slot = Some(ObjectRef::Loaded(2));
    let q_slot = Some(ObjectRef::Loaded(4));
    let mut leave = fade(1000, 0, &[0]);
    leave.push(exit(ObjectRef::Loaded(2), 1000, &[p_slot]));
    row.apply_commands(&leave)
        .expect("a row's drop with exit applies under its bound machine");
    let mut other = box_commands(2000, ObjectRef::Loaded(0), None, fixtures::BLUE);
    other.extend(fade(3000, 0, &[0]));
    other.push(play(5001, 3000, &[q_slot]));
    row.apply_commands(&other).expect("a box and a motion");
    for elapsed in TO_THE_END {
        live.frame(elapsed);
    }
    assert!(
        row.with_artboard(|row| row.playing_motions().is_empty()),
        "the motion ends"
    );
    ArtboardComponentList::update_list_occurrence(&list, &[item()]);
    live.frame(0.0);
    let reused = row_of();
    let same = reused.core_handle() == row.core_handle();
    let (leaving, created) = reused.with_artboard(|row| {
        (
            row.command_tree
                .as_ref()
                .map_or(0, |tree| tree.leaving_roots().len()),
            row.command_tree.is_some(),
        )
    });
    let owes = Artboard::has_playing_motions(&reused.core_handle());
    let q = reused
        .with_artboard(|artboard| artboard.find_handle::<LayoutComponent>("q"))
        .expect("q box of the mounted artboard");
    eprintln!(
        "pooled row: reused the same instance {same}; leaving boxes {leaving}; owes time {owes}; \
         a batch's tree {created}; the created box {}; q's opacity {}",
        reused.command_object(2000).is_some(),
        opacity(&q)
    );
    assert_eq!(leaving, 0, "no box of the reused row is leaving");
    assert!(!owes, "the reused row owes no time");
}

// ---- References across removals ----

/// flex_row with boxes 100, 200 and 300, each holding a 20 by 20 square
/// (its shape `id + 20`, rectangle `id + 21`), a one-second fade at 1000 and
/// a half-second one at 3000. With each `(holder, target)` of `follows`, box
/// `holder` holds a node `holder + 400` with a follow-path constraint
/// `holder + 401` on the square of box `target`, made after the boxes, in
/// the order of `follows`, since ids rise.
fn linked(follows: &[(CommandId, CommandId)]) -> Live {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = Vec::new();
    let mut after = ObjectRef::Loaded(6);
    for id in [100, 200, 300] {
        commands.extend(box_commands(
            id,
            ObjectRef::Loaded(3),
            Some(after),
            fixtures::BLUE,
        ));
        commands.extend([
            Command::Create {
                id: id + 20,
                kind: kind("Shape"),
                parent: Some(ObjectRef::Id(id)),
                after: Some(ObjectRef::Id(id + 3)),
            },
            Command::Create {
                id: id + 21,
                kind: kind("Rectangle"),
                parent: Some(ObjectRef::Id(id + 20)),
                after: None,
            },
            set(id + 21, "Rectangle", "width", CommandValue::Number(20.0)),
            set(id + 21, "Rectangle", "height", CommandValue::Number(20.0)),
        ]);
        after = ObjectRef::Id(id);
    }
    for &(holder, target) in follows {
        commands.extend([
            Command::Create {
                id: holder + 400,
                kind: kind("Node"),
                parent: Some(ObjectRef::Id(holder)),
                after: Some(ObjectRef::Id(holder + 20)),
            },
            Command::Create {
                id: holder + 401,
                kind: kind("FollowPathConstraint"),
                parent: Some(ObjectRef::Id(holder + 400)),
                after: None,
            },
            set(
                holder + 401,
                "FollowPathConstraint",
                "targetId",
                CommandValue::Id(ObjectRef::Id(target + 20)),
            ),
        ]);
    }
    commands.extend(fade(1000, 0, &[0]));
    let mut short = fade(3000, 0, &[0]);
    short.insert(
        4,
        set(
            3000,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(30),
        ),
    );
    commands.extend(short);
    live.apply(&commands).expect("linked boxes");
    live.frame(0.0);
    live
}

/// The refusal of a batch that would remove the constraint of box `holder`
/// and the square of box `target` it follows at different times.
fn split(holder: CommandId, target: CommandId) -> BatchProblem {
    BatchProblem::ExitSplitsReference {
        holder: ObjectRef::Id(holder + 401),
        holder_kind: kind("FollowPathConstraint"),
        property: key("FollowPathConstraint", "targetId"),
        named: ObjectRef::Id(target + 20),
        instead: INSTEAD_OF_AN_EXIT_SPLITTING_A_REFERENCE,
    }
}

/// The instance `exit_split_cases` starts from: box 200 follows box 100.
pub(in super::super) fn exit_split_start() -> Live {
    linked(&[(200, 100)])
}

/// An exit that splits a reference, on `exit_split_start`.
pub(in super::super) fn exit_split_cases() -> Vec<super::RefusalCase> {
    vec![(
        Vec::new(),
        vec![plain_drop(ObjectRef::Id(100)), fade_out(200, 1000)],
        split(200, 100),
    )]
}

/// The batch `commands` on `linked(follows)` is refused at its second
/// command with `problem`, and changes nothing.
fn refused_between_removals(
    follows: &[(CommandId, CommandId)],
    commands: &[Command],
    problem: BatchProblem,
) {
    let live = linked(follows);
    let before = kept(&live, &[100, 200, 300]);
    let error = live.apply(commands).expect_err("refused");
    assert_eq!((error.command, error.problem), (1, problem));
    assert_eq!(kept(&live, &[100, 200, 300]), before);
    assert!(!any_leaving(&live));
}

/// A batch removes in units, each at its own time: its plain drops
/// together, now; each box it starts leaving, when that exit ends; each box
/// already leaving, when its exit ends or a drop of a box above it takes
/// it. A reference from one unit into another is refused whichever would go
/// first, since that is not known at the batch. Here an exit's box follows
/// a box the same batch drops now.
#[test]
fn an_exit_whose_box_follows_a_box_dropped_now_is_refused() {
    refused_between_removals(
        &[(200, 100)],
        &[plain_drop(ObjectRef::Id(100)), fade_out(200, 1000)],
        split(200, 100),
    );
}

/// The mirror: a box dropped now follows an exit's box.
#[test]
fn a_drop_now_of_a_box_following_an_exits_box_is_refused() {
    refused_between_removals(
        &[(100, 200)],
        &[plain_drop(ObjectRef::Id(100)), fade_out(200, 1000)],
        split(100, 200),
    );
}

/// Two exits of different lengths, one box following the other's.
#[test]
fn two_exits_one_following_the_other_are_refused() {
    refused_between_removals(
        &[(200, 100)],
        &[fade_out(100, 1000), fade_out(200, 3000)],
        split(200, 100),
    );
}

/// A box already leaving follows a box that stays: taken, as a drop takes
/// a reference to what stays. Removing what it follows, now or by an exit,
/// is refused. A reference within one removal is taken, and so are the two
/// ways around: a drop of both at once, or one exit on a box holding both.
#[test]
fn a_removal_of_what_a_leaving_box_follows_is_refused() {
    let live = linked(&[(200, 100)]);
    live.apply(&[fade_out(200, 1000)])
        .expect("the follower leaves");
    for command in [plain_drop(ObjectRef::Id(100)), fade_out(100, 3000)] {
        let error = live.apply(&[command]).expect_err("refused");
        assert_eq!((error.command, error.problem), (0, split(200, 100)));
        assert!(is_leaving(&live, 200) && !is_leaving(&live, 100));
    }
    for elapsed in TO_THE_END {
        live.frame(elapsed);
    }
    assert!(live.instance.command_object(200).is_none());
    assert!(live.instance.command_object(100).is_some());
    // Both at once, or one exit on the row that holds both.
    let live = linked(&[(200, 100)]);
    live.apply(&[
        plain_drop(ObjectRef::Id(100)),
        plain_drop(ObjectRef::Id(200)),
    ])
    .expect("both drop at once");
    live.frame(0.0);
    let live = linked(&[(200, 100)]);
    live.apply(&[exit(
        ObjectRef::Loaded(3),
        1000,
        &[Some(ObjectRef::Loaded(3))],
    )])
    .expect("the row leaves with both");
    for elapsed in TO_THE_END {
        live.frame(elapsed);
    }
    assert!(live.instance.command_object(100).is_none());
    assert!(!any_leaving(&live));
}

/// The engine's own batch at an exit's end is never refused for a
/// reference: every reference touching a leaving box was checked when the
/// later of its two sides began to go, nothing names a leaving box after,
/// and the end only joins units. Two exits, one of a box following what
/// stays and one of a box following its own square, end in different
/// frames and then in the same frame, each with its one batch.
#[test]
fn an_exit_end_is_never_refused_for_a_reference() {
    for same_frame in [false, true] {
        let live = linked(&[(100, 300), (200, 200)]);
        let second = if same_frame { 1000 } else { 3000 };
        live.apply(&[fade_out(100, 1000), fade_out(200, second)])
            .expect("both leave");
        let start = Artboard::rebuilds();
        for elapsed in TO_THE_END {
            live.frame(elapsed);
        }
        for id in [100, 200] {
            assert!(
                live.instance.command_object(id).is_none(),
                "same frame {same_frame}: {id} dropped"
            );
        }
        assert!(!any_leaving(&live));
        let batches = if same_frame { 1 } else { 2 };
        assert_eq!(
            Artboard::rebuilds(),
            start + batches,
            "same frame {same_frame}"
        );
    }
}

// ---- Refusals and rebuilds ----

/// The instance every case of `exit_refusal_cases` starts from: `nested`,
/// with a looping fade at 2100, above the ids its cases give.
pub(in super::super) fn exit_refusal_start() -> Live {
    let live = nested();
    live.apply(&fade(2100, 1, &[0])).expect("a looping fade");
    live
}

/// A batch refused for any exit rule changes nothing: the table, ids,
/// order, dependents, registrations and frame (`kept`), the leaving state
/// and the motions.
#[test]
fn each_exit_refusal_restores_exactly() {
    for (setup, commands, wanted) in exit_refusal_cases() {
        let live = exit_refusal_start();
        if !setup.is_empty() {
            live.apply(&setup).expect("the setup applies");
        }
        let state = |live: &Live| {
            (
                [100, 200, 300].map(|id| is_leaving(live, id)),
                any_leaving(live),
                live.root
                    .with_downcast::<Artboard, _>(Artboard::playing_motions)
                    .expect("live artboard"),
            )
        };
        let before = (kept(&live, &[6001, 100, 200, 300]), state(&live));
        let error = live.apply(&commands).expect_err("refused");
        assert_eq!(error.problem, wanted, "{commands:?}");
        assert_eq!(
            (kept(&live, &[6001, 100, 200, 300]), state(&live)),
            before,
            "a refused batch changes nothing: {wanted:?}"
        );
    }
    // A target that starts leaving with the same drop is taken.
    let live = nested();
    live.apply(&[exit(ObjectRef::Id(100), 2000, &[Some(ObjectRef::Id(300))])])
        .expect("an exit played on a box it takes");
    assert!(is_leaving(&live, 100));
    exit_applies_under_a_bound_machine();
}

/// Each exit rule's refusal, on `exit_refusal_start`.
pub(in super::super) fn exit_refusal_cases() -> Vec<super::RefusalCase> {
    let leave = || vec![fade_out(100, 1000)];
    let opacity_number = || CommandValue::Number(0.5);
    vec![
        (
            Vec::new(),
            vec![fade_out(100, 2100)],
            BatchProblem::ExitLoops,
        ),
        (
            Vec::new(),
            vec![exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(200))])],
            BatchProblem::ExitTargetOutside { slot: 0 },
        ),
        (
            Vec::new(),
            vec![exit(ObjectRef::Id(100), 1000, &[None])],
            BatchProblem::SlotEmpty { slot: 0 },
        ),
        (
            Vec::new(),
            vec![exit(ObjectRef::Id(100), 1000, &[])],
            BatchProblem::SlotOutOfRange { slot: 0 },
        ),
        (
            Vec::new(),
            vec![exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(101))])],
            BatchProblem::TargetLacksProperty {
                slot: 0,
                property: OPACITY.into(),
            },
        ),
        (
            Vec::new(),
            vec![exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(5))])],
            BatchProblem::NoSuchObject(ObjectRef::Id(5)),
        ),
        (
            Vec::new(),
            vec![fade_out(100, 1001)],
            BatchProblem::NotAMotionDefinition(ObjectRef::Id(1001)),
        ),
        (
            Vec::new(),
            vec![fade_out(100, 1000), fade_out(300, 1000)],
            BatchProblem::DropInsideDrop {
                outer: ObjectRef::Id(100),
            },
        ),
        // Named in the batch that starts the exit.
        (
            Vec::new(),
            vec![
                fade_out(100, 1000),
                set(100, "LayoutComponent", "opacity", opacity_number()),
            ],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            Vec::new(),
            vec![
                fade_out(100, 1000),
                set(300, "LayoutComponent", "opacity", opacity_number()),
            ],
            BatchProblem::Leaving(ObjectRef::Id(300)),
        ),
        (
            Vec::new(),
            vec![
                fade_out(100, 1000),
                play(5001, 1000, &[Some(ObjectRef::Id(300))]),
            ],
            BatchProblem::Leaving(ObjectRef::Id(300)),
        ),
        // Against a box an earlier batch started leaving.
        (
            leave(),
            vec![fade_out(100, 1000)],
            BatchProblem::ExitWhileLeaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![fade_out(300, 1000)],
            BatchProblem::ExitWhileLeaving(ObjectRef::Id(300)),
        ),
        (
            leave(),
            vec![plain_drop(ObjectRef::Id(100))],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![plain_drop(ObjectRef::Id(300))],
            BatchProblem::Leaving(ObjectRef::Id(300)),
        ),
        (
            leave(),
            vec![set(100, "LayoutComponent", "opacity", opacity_number())],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![set(303, "Fill", "isVisible", CommandValue::Bool(false))],
            BatchProblem::Leaving(ObjectRef::Id(303)),
        ),
        (
            leave(),
            vec![move_to(ObjectRef::Id(100), ObjectRef::Loaded(3), None)],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![move_to(
                ObjectRef::Id(200),
                ObjectRef::Loaded(3),
                Some(ObjectRef::Id(100)),
            )],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![move_to(ObjectRef::Id(200), ObjectRef::Id(100), None)],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![create(6001, LAYOUT_COMPONENT, ObjectRef::Id(100))],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![play(5001, 1000, &[Some(ObjectRef::Id(100))])],
            BatchProblem::Leaving(ObjectRef::Id(100)),
        ),
        (
            leave(),
            vec![
                fade_out(200, 1000),
                play(5001, 1000, &[Some(ObjectRef::Id(200))]),
            ],
            BatchProblem::Leaving(ObjectRef::Id(200)),
        ),
        // An exit's target an earlier batch started leaving.
        (
            vec![fade_out(300, 1000)],
            vec![exit(ObjectRef::Id(100), 2000, &[Some(ObjectRef::Id(300))])],
            BatchProblem::Leaving(ObjectRef::Id(300)),
        ),
    ]
}

/// A bound machine follows the drop an exit begins with and drops the box
/// when its exit ends (UNIV-8172).
fn exit_applies_under_a_bound_machine() {
    let live = Live::load(&fixtures::flex_row_with_a_state_machine()).expect("flex row");
    let machine = live
        .instance
        .state_machine_at(0)
        .expect("a state machine instance");
    let box_b = live.loaded(11);
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(11),
        1000,
        &[Some(ObjectRef::Loaded(11))],
    ));
    live.apply(&commands)
        .expect("drop with exit applies under a bound machine");
    assert!(any_leaving(&live));
    assert!(is_leaving_loaded(&live, 11));
    for elapsed in TO_THE_END {
        machine.with_instance_mut(|machine| machine.advance_seconds(elapsed));
        live.frame(elapsed);
    }
    assert!(!box_b.is_alive(), "box b is dropped when its exit ends");
    assert!(!any_leaving(&live));
}

/// A rebuild of the derived lists mid-exit changes nothing: the lists, the
/// leaving state, the frames and the drawing; and the exit still ends and
/// drops its box. (The order list is not seeded again here: a seed lists
/// the table in slot order, which is not the tree order of objects made by
/// command.)
#[test]
fn a_rebuild_mid_exit_changes_nothing() {
    use super::super::super::artboard_rebuild_tests::Lists;
    for twice in [false, true] {
        let live = nested();
        live.apply(&[fade_out(300, 1000)])
            .expect("the child leaves");
        live.frame(0.25);
        live.apply(&[fade_out(100, 2000)])
            .expect("its parent leaves");
        live.frame(0.25);
        // Read after a frame of no time: the exits stand still.
        let read = |live: &Live| {
            let stream = live.frame(0.0);
            (
                Lists::of(&live.root),
                placed_boxes(live, &[100, 200, 300]),
                Snapshot::of(&live.root, stream),
            )
        };
        let before = read(&live);
        for _ in 0..if twice { 2 } else { 1 } {
            assert_eq!(Artboard::rebuild_derived_lists(&live.root), StatusCode::Ok);
        }
        let after = read(&live);
        assert_eq!(after.0, before.0, "twice {twice}: the lists");
        assert_eq!(after.1, before.1, "twice {twice}: the frames");
        assert_eq!(
            after.2.difference(&before.2),
            None,
            "twice {twice}: the snapshot"
        );
        assert!(is_leaving(&live, 100) && is_leaving(&live, 300));
        live.frame(1.0);
        assert!(live.instance.command_object(100).is_none());
        assert!(!any_leaving(&live));
    }
}

// ---- A leaving box takes no press ----

/// Our layer (UNIV-7709): a pressable box that is leaving takes no press,
/// as the artboard's hit walk skips it (`Artboard::hit_test`): under a
/// machine bound since its exit began, a tap where it stands reports
/// nothing, where the same tap on the box at rest reports its tap.
#[test]
fn a_leaving_pressable_box_takes_no_press() {
    use super::super::machine_tests::{bind, presses, run_frames, tap};
    let at_rest = Live::load(&fixtures::pressable_row(false)).expect("the row");
    let machine = bind(&at_rest);
    run_frames(&at_rest, &machine);
    assert!(tap(&machine, 60.0, 20.0).is_empty());
    assert_eq!(presses(&machine), ["Loaded(11) Tap None"]);

    let live = Live::load(&fixtures::pressable_row(false)).expect("the row");
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(11),
        1000,
        &[Some(ObjectRef::Loaded(11))],
    ));
    live.apply(&commands).expect("b leaves");
    let machine = bind(&live);
    run_frames(&live, &machine);
    assert!(
        is_leaving_loaded(&live, 11),
        "b leaves while the machine is bound"
    );
    assert!(tap(&machine, 60.0, 20.0).is_empty());
    assert_eq!(presses(&machine), Vec::<String>::new());
}

/// Whether the loaded box at `slot` is leaving.
fn is_leaving_loaded(live: &Live, slot: usize) -> bool {
    live.loaded(slot)
        .with_downcast::<LayoutComponent, _>(LayoutComponent::is_leaving)
        .expect("a box")
}

// ---- Exits that key size and layout (UNIV-7799) ----

/// A CSS box like `box_commands` with explicit width and height (`None` for
/// auto on that axis).
fn sized_box_commands(
    id: CommandId,
    parent: ObjectRef,
    after: Option<ObjectRef>,
    width: Option<f32>,
    height: Option<f32>,
    color: u32,
) -> Vec<Command> {
    let mut commands = box_commands(id, parent, after, color);
    let set_axis =
        |commands: &mut Vec<Command>, kind_name: &str, value_name: &str, size: Option<f32>| {
            match size {
                Some(value) => {
                    commands.push(set(
                        id + 2,
                        "LayoutCssStyle",
                        kind_name,
                        CommandValue::Unsigned(1),
                    ));
                    commands.push(set(
                        id + 2,
                        "LayoutCssStyle",
                        value_name,
                        CommandValue::Number(value),
                    ));
                }
                None => {
                    commands.push(set(
                        id + 2,
                        "LayoutCssStyle",
                        kind_name,
                        CommandValue::Unsigned(0),
                    ));
                }
            }
        };
    set_axis(&mut commands, "widthKind", "width", width);
    set_axis(&mut commands, "heightKind", "height", height);
    commands
}

/// A 1-second 60 fps linear animation definition at `id` keying `property` on
/// slot 0 through `keys` (sorted `(frame, value)` pairs).
fn keyed_double_frames(id: CommandId, property: u16, keys: &[(u32, f32)]) -> Vec<Command> {
    let mut commands = vec![
        part(id, "LinearAnimation"),
        set(id, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            id,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(60),
        ),
        part(id + 1, "KeyedObject"),
        set(id + 1, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(id + 2, "KeyedProperty"),
        set(
            id + 2,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(property.into()),
        ),
    ];
    for (index, &(frame, value)) in keys.iter().enumerate() {
        let at = id + 3 + index as CommandId;
        commands.extend([
            part(at, "KeyFrameDouble"),
            set(at, "KeyFrameDouble", "frame", CommandValue::Unsigned(frame)),
            set(
                at,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            set(at, "KeyFrameDouble", "value", CommandValue::Number(value)),
        ]);
    }
    commands
}

/// Test 1 (UNIV-7799): an exit that keys the leaving box's width from 100 to 0
/// draws the leaving box at the keyed width at start, middle and end while its
/// origin stays unchanged and its siblings' frames equal the same tree built
/// without the box. When the exit ends the engine drops the box as before.
#[test]
fn an_exit_keying_width_draws_at_the_keyed_width_while_siblings_reflow() {
    let width_key = key("LayoutCssStyle", "width");
    // Hold 0.0 from frame 48 to 60 so the end width 0.0 is also observed drawn
    // before the drop at 1.0 s.
    let samples: [(&str, &[(u32, f32)], &[(f32, f32)]); 2] = [
        (
            "linear",
            &[(0, 100.0), (60, 0.0)],
            &[(0.0, 100.0), (0.5, 50.0), (0.4, 10.0)],
        ),
        (
            "end-held",
            &[(0, 100.0), (48, 0.0), (60, 0.0)],
            &[(0.0, 100.0), (0.4, 50.0), (0.45, 0.0)],
        ),
    ];
    for (label, keys, steps) in samples {
        // Middle of row: check siblings against a separately built tree without 100.
        let leaving = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut setup = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(6)),
            Some(100.0),
            Some(40.0),
            fixtures::YELLOW,
        );
        setup.extend(box_commands(
            200,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Id(100)),
            fixtures::RED,
        ));
        setup.extend(keyed_double_frames(1000, width_key, keys));
        leaving.apply(&setup).expect("setup leaving");
        leaving.frame(0.0);

        let absent = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut absent_setup = box_commands(
            200,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(6)),
            fixtures::RED,
        );
        absent_setup.extend(keyed_double_frames(1000, width_key, keys));
        absent.apply(&absent_setup).expect("setup absent");
        absent.frame(0.0);

        let origin = (
            frame_of(&leaving.object(100)).0,
            frame_of(&leaving.object(100)).1,
        );
        let at = world(&leaving.object(100));
        leaving
            .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");

        let mut streams = Vec::new();
        for &(dt, expected_width) in steps {
            let stream = leaving.frame(dt);
            absent.frame(dt);
            let frame = frame_of(&leaving.object(100));
            assert!(
                (frame.2 - expected_width).abs() < 1e-3,
                "{label}: width at dt={dt}: got {}, expected {expected_width}",
                frame.2
            );
            assert_eq!((frame.0, frame.1), origin, "{label}: origin unchanged");
            assert_eq!(world(&leaving.object(100)), at, "{label}: world unchanged");
            assert_eq!(
                placed_boxes(&leaving, &[200]),
                placed_boxes(&absent, &[200]),
                "{label}: siblings equal tree without box"
            );
            streams.push(stream);
        }
        assert_ne!(
            streams[0], streams[1],
            "{label}: drawn stream reflects keyed width change"
        );
        assert_ne!(
            streams[1], streams[2],
            "{label}: drawn stream reflects keyed width at end"
        );

        // Advance past 1.0 s: the leaving box drops and the frame matches absent.
        let end_leaving = leaving.frame(0.5);
        let end_absent = absent.frame(0.5);
        assert!(leaving.instance.command_object(100).is_none());
        assert!(!any_leaving(&leaving));
        assert_eq!(
            Snapshot::of(&leaving.root, end_leaving)
                .difference(&Snapshot::of(&absent.root, end_absent)),
            None,
            "{label}: after exit ends"
        );

        // Last in row: drawn stream matches the same width animation played on
        // a box that stays.
        let last_leaving = Live::load(&fixtures::flex_row()).expect("flex row");
        let last_staying = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut last_setup = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
            Some(100.0),
            Some(40.0),
            fixtures::YELLOW,
        );
        last_setup.extend(keyed_double_frames(1000, width_key, keys));
        for live in [&last_leaving, &last_staying] {
            live.apply(&last_setup).expect("last setup");
            live.frame(0.0);
        }
        last_leaving
            .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("last leaves");
        last_staying
            .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(102))])])
            .expect("last plays");
        for &(dt, expected_width) in steps {
            let a = last_leaving.frame(dt);
            let b = last_staying.frame(dt);
            assert!(
                (frame_of(&last_leaving.object(100)).2 - expected_width).abs() < 1e-3,
                "{label} last: width {expected_width}"
            );
            assert_eq!(
                a, b,
                "{label} last: drawn stream matches staying at {expected_width}"
            );
        }
    }
}

/// Test 2 (UNIV-7799): an exit keying height on the leaving box, an exit
/// keying width on a box inside the leaving box (whose sibling inside the
/// leaving box lays out around it), and a percentage width resolving against
/// the parent's content box from the last frame in layout.
#[test]
fn an_exit_keying_height_and_inner_box_width_lays_out_the_leaving_subtree() {
    // Part A: height from 100 to 0 on the leaving box.
    {
        let height_key = key("LayoutCssStyle", "height");
        let keys = [(0, 100.0), (48, 0.0), (60, 0.0)];
        let leaving = Live::load(&fixtures::flex_row()).expect("flex row");
        let absent = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut setup = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(6)),
            Some(60.0),
            Some(100.0),
            fixtures::YELLOW,
        );
        setup.extend(box_commands(
            200,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Id(100)),
            fixtures::RED,
        ));
        setup.extend(keyed_double_frames(1000, height_key, &keys));
        leaving.apply(&setup).expect("height setup");
        leaving.frame(0.0);

        let mut absent_setup = box_commands(
            200,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(6)),
            fixtures::RED,
        );
        absent_setup.extend(keyed_double_frames(1000, height_key, &keys));
        absent.apply(&absent_setup).expect("absent setup");
        absent.frame(0.0);

        let origin = (
            frame_of(&leaving.object(100)).0,
            frame_of(&leaving.object(100)).1,
        );
        leaving
            .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");
        for (dt, expected_height) in [(0.0, 100.0), (0.4, 50.0), (0.45, 0.0)] {
            leaving.frame(dt);
            absent.frame(dt);
            let frame = frame_of(&leaving.object(100));
            assert!(
                (frame.3 - expected_height).abs() < 1e-3,
                "height at dt={dt}: got {}, expected {expected_height}",
                frame.3
            );
            assert_eq!((frame.0, frame.1), origin, "height: origin unchanged");
            assert_eq!(
                placed_boxes(&leaving, &[200]),
                placed_boxes(&absent, &[200]),
                "height: siblings equal tree without box"
            );
        }
        leaving.frame(0.5);
        assert!(leaving.instance.command_object(100).is_none());
    }

    // Part B: inner box width keyed from 60 to 10; inner sibling lays out around it.
    {
        let width_key = key("LayoutCssStyle", "width");
        let keys = [(0, 60.0), (60, 10.0)];
        let make_tree = |after: ObjectRef, with_outer_sibling: bool| {
            let live = Live::load(&fixtures::flex_row()).expect("flex row");
            let mut commands = sized_box_commands(
                100,
                ObjectRef::Loaded(3),
                Some(after),
                Some(120.0),
                Some(40.0),
                fixtures::YELLOW,
            );
            // Make 100 a flex row so 300 and 400 sit side by side.
            commands.push(set(
                102,
                "LayoutCssStyle",
                "display",
                CommandValue::Unsigned(1),
            ));
            commands.extend(sized_box_commands(
                300,
                ObjectRef::Id(100),
                Some(ObjectRef::Id(103)),
                Some(60.0),
                Some(40.0),
                fixtures::BLUE,
            ));
            commands.extend(sized_box_commands(
                400,
                ObjectRef::Id(100),
                Some(ObjectRef::Id(300)),
                Some(40.0),
                Some(40.0),
                fixtures::GREEN,
            ));
            if with_outer_sibling {
                commands.extend(box_commands(
                    500,
                    ObjectRef::Loaded(3),
                    Some(ObjectRef::Id(100)),
                    fixtures::RED,
                ));
            }
            commands.extend(keyed_double_frames(1000, width_key, &keys));
            live.apply(&commands).expect("inner setup");
            live.frame(0.0);
            live
        };

        let leaving = make_tree(ObjectRef::Loaded(6), true);
        let absent = Live::load(&fixtures::flex_row()).expect("flex row");
        absent
            .apply(&box_commands(
                500,
                ObjectRef::Loaded(3),
                Some(ObjectRef::Loaded(6)),
                fixtures::RED,
            ))
            .expect("absent");
        absent.frame(0.0);

        let outer_origin = (
            frame_of(&leaving.object(100)).0,
            frame_of(&leaving.object(100)).1,
        );
        leaving
            .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(302))])])
            .expect("100 leaves with inner width exit");
        for (dt, expected) in [(0.0, 60.0), (0.5, 35.0), (0.4, 15.0)] {
            leaving.frame(dt);
            absent.frame(dt);
            let outer = frame_of(&leaving.object(100));
            let inner = frame_of(&leaving.object(300));
            let sibling = frame_of(&leaving.object(400));
            assert_eq!((outer.0, outer.1), outer_origin, "outer origin unchanged");
            assert!(
                (inner.2 - expected).abs() < 1e-3,
                "inner width got {}, expected {expected}",
                inner.2
            );
            assert!(
                (sibling.0 - expected).abs() < 1e-3,
                "inner sibling x got {}, expected {expected}",
                sibling.0
            );
            assert_eq!(
                placed_boxes(&leaving, &[500]),
                placed_boxes(&absent, &[500]),
                "outer siblings match absent"
            );
        }

        // Last in row: full drawn stream equals the same inner animation on a staying box.
        let last_leaving = make_tree(ObjectRef::Loaded(16), false);
        let last_staying = make_tree(ObjectRef::Loaded(16), false);
        last_leaving
            .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(302))])])
            .expect("last inner leaves");
        last_staying
            .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(302))])])
            .expect("last inner plays");
        for dt in [0.0, 0.5, 0.4] {
            assert_eq!(
                last_leaving.frame(dt),
                last_staying.frame(dt),
                "inner width drawn stream matches staying at dt={dt}"
            );
        }
    }

    // Part C: percentage width resolves against parent's content box from the
    // last frame in layout (flex_row's row container is 300 wide).
    {
        let width_pct_key = key("LayoutCssStyle", "widthPercent");
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut commands = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
            None,
            Some(40.0),
            fixtures::YELLOW,
        );
        commands.push(set(
            102,
            "LayoutCssStyle",
            "widthKind",
            CommandValue::Unsigned(7),
        ));
        commands.push(set(
            102,
            "LayoutCssStyle",
            "widthPercent",
            CommandValue::Number(50.0),
        ));
        commands.extend(keyed_double_frames(
            1000,
            width_pct_key,
            &[(0, 50.0), (60, 10.0)],
        ));
        live.apply(&commands).expect("percent setup");
        live.frame(0.0);
        assert!((frame_of(&live.object(100)).2 - 150.0).abs() < 1e-3);
        live.apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("percent box leaves");
        live.frame(0.5);
        assert!(
            (frame_of(&live.object(100)).2 - 90.0).abs() < 1e-3,
            "30% of 300 parent content box = 90, got {}",
            frame_of(&live.object(100)).2
        );
    }
}

/// Test 3 (UNIV-7799, updated for D29 2026-12-07): a text inside a leaving box
/// whose width is keyed down wraps to the new width (line count and text bounds
/// height grow as width narrows). Because the leaving box has unwritten (auto)
/// height and is not stretched by its parent (`alignSelf: flex-start`), its
/// unkeyed auto height keeps solving as auto and grows to fit the rewrapped
/// text, matching the same staying box narrowing in flow.
#[test]
fn text_inside_a_leaving_box_wraps_to_the_keyed_width() {
    use crate::mechanical_port::source::text::text::Text;
    let width_key = key("LayoutCssStyle", "width");
    let build = |height: Option<f32>| {
        let live = Live::load(&fixtures::named_assets(false)).expect("named assets");
        let mut commands = Vec::new();
        commands.extend(sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            None,
            Some(200.0),
            height,
            fixtures::BLUE,
        ));
        // Do not let the flex row stretch height to 100 so auto height starts
        // at the initial wrapped text height and stays content-sized.
        commands.push(set(
            102,
            "LayoutCssStyle",
            "alignSelf",
            CommandValue::Unsigned(4),
        ));
        let create = |id: CommandId, name: &str, parent: CommandId, after: Option<CommandId>| {
            Command::Create {
                id,
                kind: kind(name),
                parent: Some(ObjectRef::Id(parent)),
                after: after.map(ObjectRef::Id),
            }
        };
        commands.extend([
            create(105, "Text", 100, Some(103)),
            create(106, "TextStylePaint", 105, None),
            set(
                106,
                "TextStylePaint",
                "fontAssetId",
                CommandValue::Asset("face".to_owned()),
            ),
            set(
                106,
                "TextStylePaint",
                "fontSize",
                CommandValue::Number(16.0),
            ),
            create(107, "Fill", 106, None),
            create(108, "SolidColor", 107, None),
            set(
                108,
                "SolidColor",
                "colorValue",
                CommandValue::Color(fixtures::RED),
            ),
            create(109, "TextValueRun", 105, Some(106)),
            set(
                109,
                "TextValueRun",
                "styleId",
                CommandValue::Id(ObjectRef::Id(106)),
            ),
            set(
                109,
                "TextValueRun",
                "text",
                CommandValue::Text("one two three four five six seven eight".into()),
            ),
        ]);
        commands.extend(keyed_double_frames(
            1000,
            width_key,
            &[(0, 200.0), (60, 40.0)],
        ));
        live.apply(&commands).expect("text setup");
        live.frame(0.0);
        live.frame(0.0);
        live
    };

    let leaving = build(None);
    let lines = |live: &Live| {
        live.object(105)
            .with_downcast::<Text, _>(|text| text.ordered_lines().len())
            .expect("live text")
    };
    let text_height = |live: &Live| {
        live.object(105)
            .with_downcast::<Text, _>(|text| text.local_bounds().height())
            .expect("live text")
    };
    let initial_lines = lines(&leaving);
    let initial_height = frame_of(&leaving.object(100)).3;
    let initial_text_height = text_height(&leaving);
    let staying = build(None);
    let origin = (
        frame_of(&leaving.object(100)).0,
        frame_of(&leaving.object(100)).1,
    );

    leaving
        .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
        .expect("text box leaves");
    staying
        .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(102))])])
        .expect("text box narrows");

    let mut prev_box_height = initial_height;
    let mut prev_text_height = initial_text_height;
    let mut prev_lines = initial_lines;
    for (dt, expected_width) in [(0.0, 200.0), (0.5, 120.0), (0.4, 56.0)] {
        let a = leaving.frame(dt);
        let b = staying.frame(dt);
        let frame = frame_of(&leaving.object(100));
        let staying_frame = frame_of(&staying.object(100));
        let current_lines = lines(&leaving);
        let current_text_height = text_height(&leaving);
        assert!(
            (frame.2 - expected_width).abs() < 1e-3,
            "width at dt={dt}: got {}, expected {expected_width}",
            frame.2
        );
        assert!(
            (frame.3 - staying_frame.3).abs() < 1e-3,
            "unkeyed auto height should match in-flow height {} at width {expected_width}, got {}",
            staying_frame.3,
            frame.3
        );
        assert_eq!((frame.0, frame.1), origin, "text box origin unchanged");
        assert_eq!(
            a, b,
            "wrapped text drawn stream matches staying at width {expected_width}"
        );
        if dt > 0.0 {
            assert!(
                frame.3 > prev_box_height,
                "box height should grow as width narrows to {expected_width}: {prev_box_height} -> {}",
                frame.3
            );
            assert!(
                current_lines > prev_lines,
                "lines should grow as width narrows to {expected_width}: {prev_lines} -> {current_lines}"
            );
            assert!(
                current_text_height > prev_text_height,
                "wrapped text bounds height should grow at {expected_width}: {prev_text_height} -> {current_text_height}"
            );
            prev_box_height = frame.3;
            prev_lines = current_lines;
            prev_text_height = current_text_height;
        }
    }
    leaving.frame(0.5);
    assert!(leaving.instance.command_object(100).is_none());
}

/// Test 4 (UNIV-7799): a leaving box whose exit keys only opacity draws
/// byte-identical for every frame and incurs no extra layout solve, both when
/// the rest of the tree is quiet and when a sibling changes layout mid-exit.
#[test]
fn an_opacity_only_exit_costs_no_extra_solve_and_draws_identically() {
    let leaving = row_with(&[(400, ObjectRef::Loaded(16))]);
    let staying = row_with(&[(400, ObjectRef::Loaded(16))]);
    leaving
        .apply(&[fade_out(400, 1000)])
        .expect("400 leaves with opacity");
    staying
        .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(400))])])
        .expect("400 fades");

    // First frame after Drop: leaving runs only the main solve (1) to remove
    // 400 from its parent, never a second solve for 400.
    let before = Artboard::layout_pass_count();
    let a = leaving.frame(0.0);
    let drop_solves = Artboard::layout_pass_count() - before;
    let b = staying.frame(0.0);
    assert_eq!(drop_solves, 1, "only the main solve on the drop frame");
    assert_eq!(a, b, "byte-identical on drop frame");

    // Subsequent frames while fading: 0 layout solves and byte-identical draw.
    let mut elapsed_total = 0.0;
    for elapsed in &TO_THE_END[1..] {
        elapsed_total += *elapsed;
        if elapsed_total >= 1.0 {
            break;
        }
        let before = Artboard::layout_pass_count();
        let a = leaving.frame(*elapsed);
        let leaving_solves = Artboard::layout_pass_count() - before;
        let before = Artboard::layout_pass_count();
        let b = staying.frame(*elapsed);
        let staying_solves = Artboard::layout_pass_count() - before;
        assert_eq!(
            leaving_solves, 0,
            "no solve while opacity-only box leaves at {elapsed_total}"
        );
        assert_eq!(leaving_solves, staying_solves);
        assert_eq!(a, b, "byte-identical at {elapsed_total}");
    }

    // Sibling layout change while an opacity-only box is leaving: still only
    // 1 solve (the main solve), no extra solve for the opacity-only leaving box.
    let mid = row_with(&[(100, ObjectRef::Loaded(6)), (200, ObjectRef::Id(100))]);
    let kept_frame = frame_of(&mid.object(100));
    mid.apply(&[fade_out(100, 1000)]).expect("100 leaves");
    mid.frame(0.25);
    mid.apply(&[set(
        202,
        "LayoutCssStyle",
        "width",
        CommandValue::Number(70.0),
    )])
    .expect("sibling 200 resizes");
    let before = Artboard::layout_pass_count();
    mid.frame(0.25);
    assert_eq!(
        Artboard::layout_pass_count() - before,
        1,
        "sibling resize costs only the main solve, no extra solve for opacity-only leaving box"
    );
    assert_eq!(frame_of(&mid.object(100)), kept_frame);
}

/// Test 5 (UNIV-7799): a leaving box whose exit keys size moves with its
/// parent when the parent scrolls during the exit, at the keyed size, while
/// scroll metrics and siblings match the tree without it.
#[test]
fn a_leaving_box_with_keyed_size_scrolls_with_its_parent() {
    use crate::mechanical_port::source::constraints::scrolling::scroll_constraint::ScrollConstraint;
    let offset = key("ScrollConstraint", "scrollOffsetY");
    let width_key = key("LayoutCssStyle", "width");

    let leaving = Live::load(&fixtures::scroller()).expect("scroller");
    let absent = Live::load(&fixtures::scroller()).expect("scroller");
    let mut setup = sized_box_commands(
        100,
        ObjectRef::Loaded(6),
        Some(ObjectRef::Loaded(10)),
        Some(100.0),
        Some(40.0),
        fixtures::YELLOW,
    );
    setup.extend(keyed_double_frames(
        1000,
        width_key,
        &[(0, 100.0), (60, 20.0)],
    ));
    leaving.apply(&setup).expect("box in scroller");
    leaving.frame(0.0);
    absent.frame(0.0);

    let read_scroll = |live: &Live| {
        let items = live
            .loaded(9)
            .with_downcast::<ScrollConstraint, _>(|scroll| {
                format!(
                    "items {} max {} min {} offset {} index {}",
                    scroll.scroll_item_count(),
                    scroll.max_offset_y(),
                    scroll.min_offset_y(),
                    scroll.clamped_offset_y(),
                    scroll.scroll_index()
                )
            })
            .expect("the scroll");
        let others: Vec<String> = [10, 15, 20, 25]
            .map(|index| format!("{:?}", world(&live.loaded(index))))
            .into();
        (items, others)
    };

    let local_origin = (
        frame_of(&leaving.object(100)).0,
        frame_of(&leaving.object(100)).1,
    );
    let gap = |live: &Live| world(&live.object(100)).ty() - world(&live.loaded(10)).ty();
    let kept_gap = gap(&leaving);
    let start_y = world(&leaving.loaded(10)).ty();

    leaving
        .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
        .expect("100 leaves with keyed width");

    for (dt, scroll_y, expected_width) in [
        (0.0, -10.0, 100.0),
        (0.25, -15.0, 80.0),
        (0.25, -20.0, 60.0),
        (0.25, -25.0, 40.0),
    ] {
        for live in [&leaving, &absent] {
            assert!(CoreRegistry::set_double_handle(
                &live.loaded(9),
                offset.into(),
                scroll_y
            ));
        }
        leaving.frame(dt);
        absent.frame(dt);
        let frame = frame_of(&leaving.object(100));
        assert!(
            (frame.2 - expected_width).abs() < 1e-3,
            "width at scroll {scroll_y}: got {}, expected {expected_width}",
            frame.2
        );
        assert_eq!((frame.0, frame.1), local_origin, "local origin unchanged");
        assert!(
            (gap(&leaving) - kept_gap).abs() < 1e-4,
            "moves with scrolled parent: gap {} vs {kept_gap}",
            gap(&leaving)
        );
        assert_eq!(read_scroll(&leaving), read_scroll(&absent));
    }
    assert_ne!(world(&leaving.loaded(10)).ty(), start_y, "parent scrolled");
    leaving.frame(0.5);
    assert!(leaving.instance.command_object(100).is_none());
}

/// Test 6 (UNIV-7799): a leaving box whose exit keys margin or flex-grow does
/// not move its siblings (siblings equal the tree built without the box).
/// What is drawn for the leaving box: parent-placement keys (margin, insets,
/// out-of-flow positioning, flex-grow, flex-shrink, flex-basis, align-self,
/// justify-self, grid placement) are stripped on a leaving root's standalone
/// solve and its origin stays frozen, so the leaving box continues to draw at
/// its frozen origin and authored 40 by 40 size.
#[test]
fn a_leaving_box_with_keyed_margin_or_flex_grow_does_not_move_siblings() {
    let cases = [
        ("marginLeft", key("LayoutCssStyle", "marginLeft"), 0.0, 50.0),
        ("flexGrow", key("LayoutCssStyle", "flexGrow"), 0.0, 3.0),
    ];
    for (name, property, from, to) in cases {
        let leaving = two_boxes();
        let absent = row_with(&[(200, ObjectRef::Loaded(6))]);
        leaving
            .apply(&keyed_double_frames(1000, property, &[(0, from), (60, to)]))
            .expect("exit definition");
        let before_frame = frame_of(&leaving.object(100));
        let before_world = world(&leaving.object(100));
        leaving
            .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");
        for dt in [0.0, 0.25, 0.5] {
            leaving.frame(dt);
            absent.frame(dt);
            assert_eq!(
                placed_boxes(&leaving, &[200]),
                placed_boxes(&absent, &[200]),
                "{name}: siblings do not move at dt={dt}"
            );
            assert_eq!(
                frame_of(&leaving.object(100)),
                before_frame,
                "{name}: leaving box stays at frozen origin and authored 40x40 size"
            );
            assert_eq!(
                world(&leaving.object(100)),
                before_world,
                "{name}: leaving box world unchanged"
            );
        }
        let a = leaving.frame(0.5);
        let b = absent.frame(0.5);
        assert!(leaving.instance.command_object(100).is_none());
        assert_eq!(
            Snapshot::of(&leaving.root, a).difference(&Snapshot::of(&absent.root, b)),
            None,
            "{name}: drops cleanly at exit end"
        );
    }
}

/// Nested leaving boxes (UNIV-7799): a leaving box inside a leaving box goes
/// as part of the outer one (one layout solve for the outer root, none for the
/// inner leaving box).
#[test]
fn a_leaving_box_inside_a_leaving_box_uses_one_solve_for_the_outer_root() {
    let width_key = key("LayoutCssStyle", "width");
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = sized_box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(6)),
        Some(120.0),
        Some(40.0),
        fixtures::YELLOW,
    );
    commands.push(set(
        102,
        "LayoutCssStyle",
        "display",
        CommandValue::Unsigned(1),
    ));
    commands.extend(sized_box_commands(
        300,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(103)),
        Some(40.0),
        Some(40.0),
        fixtures::BLUE,
    ));
    commands.extend(sized_box_commands(
        400,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(300)),
        Some(30.0),
        Some(40.0),
        fixtures::GREEN,
    ));
    // Inner exit: 1 s, width 40 -> 10.
    commands.extend(keyed_double_frames(
        1000,
        width_key,
        &[(0, 40.0), (60, 10.0)],
    ));
    // Outer exit: 0.5 s, width 120 -> 60.
    let mut outer_def = keyed_double_frames(2000, width_key, &[(0, 120.0), (30, 60.0)]);
    outer_def.push(set(
        2000,
        "LinearAnimation",
        "duration",
        CommandValue::Unsigned(30),
    ));
    commands.extend(outer_def);
    live.apply(&commands).expect("nested setup");
    live.frame(0.0);

    // Child 300 starts leaving first and narrows to 32.5 at 0.25 s.
    live.apply(&[exit(ObjectRef::Id(300), 1000, &[Some(ObjectRef::Id(302))])])
        .expect("300 leaves");
    live.frame(0.25);
    let inner_before_outer = frame_of(&live.object(300));
    assert!(
        (inner_before_outer.2 - 32.5).abs() < 1e-3,
        "300 narrowed to 32.5 before 100 left, got {}",
        inner_before_outer.2
    );

    // Outer 100 starts leaving: 300 now goes as part of 100.
    live.apply(&[exit(ObjectRef::Id(100), 2000, &[Some(ObjectRef::Id(102))])])
        .expect("100 leaves");
    live.frame(0.0);

    let before = Artboard::layout_pass_count();
    live.frame(0.25);
    let solves = Artboard::layout_pass_count() - before;
    assert_eq!(
        solves, 1,
        "one layout solve for the outer leaving root only"
    );
    assert!(
        (frame_of(&live.object(100)).2 - 90.0).abs() < 1e-3,
        "outer 100 narrowed to 90.0, got {}",
        frame_of(&live.object(100)).2
    );
    assert_eq!(
        frame_of(&live.object(300)),
        inner_before_outer,
        "inner leaving box holds its frame as part of the outer leaving box"
    );

    // Outer ends at 0.5 s: both drop together.
    live.frame(0.25);
    assert!(live.instance.command_object(100).is_none());
    assert!(live.instance.command_object(300).is_none());
    assert!(!any_leaving(&live));
}

/// Follow-up test 1 (UNIV-7799): a box with auto width stretched across a
/// column parent keeps its last width on every frame when its exit keys only
/// height.
#[test]
fn a_column_stretched_auto_width_box_keeps_its_width_when_exit_keys_height() {
    let height_key = key("LayoutCssStyle", "height");
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = sized_box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        Some(180.0),
        Some(200.0),
        fixtures::BLUE,
    );
    // Column parent (display: flex, flexDirection: column); default align-items
    // stretches auto-width children to 180.
    commands.push(set(
        102,
        "LayoutCssStyle",
        "display",
        CommandValue::Unsigned(1),
    ));
    commands.push(set(
        102,
        "LayoutCssStyle",
        "flexDirection",
        CommandValue::Unsigned(2),
    ));
    commands.extend(sized_box_commands(
        200,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(103)),
        None,
        Some(80.0),
        fixtures::YELLOW,
    ));
    commands.push(set(
        202,
        "LayoutCssStyle",
        "display",
        CommandValue::Unsigned(1),
    ));
    commands.extend(sized_box_commands(
        250,
        ObjectRef::Id(200),
        Some(ObjectRef::Id(203)),
        Some(30.0),
        Some(20.0),
        fixtures::GREEN,
    ));
    commands.extend(sized_box_commands(
        300,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(200)),
        None,
        Some(40.0),
        fixtures::RED,
    ));
    commands.extend(keyed_double_frames(
        1000,
        height_key,
        &[(0, 80.0), (48, 0.0), (60, 0.0)],
    ));
    live.apply(&commands).expect("column setup");
    live.frame(0.0);

    let before = frame_of(&live.object(200));
    assert!(
        (before.2 - 180.0).abs() < 1e-3 && (before.3 - 80.0).abs() < 1e-3,
        "200 stretched to 180x80 before leaving, got {before:?}"
    );
    let origin = (before.0, before.1);

    live.apply(&[exit(ObjectRef::Id(200), 1000, &[Some(ObjectRef::Id(202))])])
        .expect("200 leaves");

    for (dt, expected_height) in [(0.0, 80.0), (0.4, 40.0), (0.45, 0.0)] {
        live.frame(dt);
        let frame = frame_of(&live.object(200));
        assert!(
            (frame.2 - 180.0).abs() < 1e-3,
            "width at dt={dt}: got {}, expected 180",
            frame.2
        );
        assert!(
            (frame.3 - expected_height).abs() < 1e-3,
            "height at dt={dt}: got {}, expected {expected_height}",
            frame.3
        );
        assert_eq!((frame.0, frame.1), origin, "origin unchanged");
        assert!(
            frame_of(&live.object(300)).1.abs() < 1e-3,
            "sibling 300 moved up to y=0 immediately"
        );
    }

    live.frame(0.5);
    assert!(live.instance.command_object(200).is_none());
}

/// Follow-up test 2 (UNIV-7799): a box with flex-grow 1 in a row (grown wider
/// than its content) keeps its grown width when its exit keys only height.
#[test]
fn a_flex_grow_box_keeps_its_grown_width_when_exit_keys_height() {
    let height_key = key("LayoutCssStyle", "height");
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    // flex_row is 300 wide with three 40px loaded boxes (120px), leaving 180px
    // for box 100 with flex-grow: 1.
    let mut commands = sized_box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        None,
        Some(80.0),
        fixtures::YELLOW,
    );
    commands.push(set(
        102,
        "LayoutCssStyle",
        "display",
        CommandValue::Unsigned(1),
    ));
    commands.push(set(
        102,
        "LayoutCssStyle",
        "flexGrow",
        CommandValue::Number(1.0),
    ));
    commands.extend(sized_box_commands(
        150,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(103)),
        Some(40.0),
        Some(20.0),
        fixtures::BLUE,
    ));
    commands.extend(keyed_double_frames(
        1000,
        height_key,
        &[(0, 80.0), (48, 0.0), (60, 0.0)],
    ));
    live.apply(&commands).expect("flex-grow setup");
    live.frame(0.0);

    let before = frame_of(&live.object(100));
    assert!(
        (before.2 - 180.0).abs() < 1e-3 && (before.3 - 80.0).abs() < 1e-3,
        "100 grew to 180x80 before leaving, got {before:?}"
    );
    let origin = (before.0, before.1);

    live.apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
        .expect("100 leaves");

    for (dt, expected_height) in [(0.0, 80.0), (0.4, 40.0), (0.45, 0.0)] {
        live.frame(dt);
        let frame = frame_of(&live.object(100));
        assert!(
            (frame.2 - 180.0).abs() < 1e-3,
            "grown width at dt={dt}: got {}, expected 180",
            frame.2
        );
        assert!(
            (frame.3 - expected_height).abs() < 1e-3,
            "height at dt={dt}: got {}, expected {expected_height}",
            frame.3
        );
        assert_eq!((frame.0, frame.1), origin, "origin unchanged");
    }

    live.frame(0.5);
    assert!(live.instance.command_object(100).is_none());
}

/// Follow-up test 3 (UNIV-7799): a box with width 50% whose exit keys only
/// opacity and its child's width keeps its last width in layout (both unshrunk
/// at 150px and shrunk by row siblings below 150px); the child's key changes
/// only the child and its inner sibling.
#[test]
fn a_percent_width_box_keeps_its_last_width_when_exit_keys_opacity_and_child_width() {
    let width_key = key("LayoutCssStyle", "width");
    for (label, tight_row) in [("unshrunk", false), ("shrunk-by-siblings", true)] {
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut commands = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
            None,
            Some(40.0),
            fixtures::YELLOW,
        );
        commands.push(set(
            102,
            "LayoutCssStyle",
            "display",
            CommandValue::Unsigned(1),
        ));
        commands.push(set(
            102,
            "LayoutCssStyle",
            "widthKind",
            CommandValue::Unsigned(7),
        ));
        commands.push(set(
            102,
            "LayoutCssStyle",
            "widthPercent",
            CommandValue::Number(50.0),
        ));
        commands.extend(sized_box_commands(
            300,
            ObjectRef::Id(100),
            Some(ObjectRef::Id(103)),
            Some(60.0),
            Some(20.0),
            fixtures::BLUE,
        ));
        commands.extend(sized_box_commands(
            400,
            ObjectRef::Id(100),
            Some(ObjectRef::Id(300)),
            Some(30.0),
            Some(20.0),
            fixtures::GREEN,
        ));
        if tight_row {
            // Loaded boxes (120px) + 50% box (150px) + 500 (120px) = 390px in a
            // 300px row, so flex-shrink shrinks 100 below 150px.
            commands.extend(sized_box_commands(
                500,
                ObjectRef::Loaded(3),
                Some(ObjectRef::Id(100)),
                Some(120.0),
                Some(40.0),
                fixtures::RED,
            ));
        }
        // Two-slot exit: slot 0 fades opacity 1 -> 0, slot 1 narrows child
        // 300's width 60 -> 20.
        commands.extend([
            part(1000, "LinearAnimation"),
            set(1000, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
            set(
                1000,
                "LinearAnimation",
                "duration",
                CommandValue::Unsigned(60),
            ),
            part(1001, "KeyedObject"),
            set(1001, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
            part(1002, "KeyedProperty"),
            set(
                1002,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(OPACITY.into()),
            ),
            part(1003, "KeyFrameDouble"),
            set(1003, "KeyFrameDouble", "frame", CommandValue::Unsigned(0)),
            set(
                1003,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            set(1003, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
            part(1004, "KeyFrameDouble"),
            set(1004, "KeyFrameDouble", "frame", CommandValue::Unsigned(60)),
            set(
                1004,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            set(1004, "KeyFrameDouble", "value", CommandValue::Number(0.0)),
            part(1005, "KeyedObject"),
            set(1005, "KeyedObject", "objectId", CommandValue::Unsigned(1)),
            part(1006, "KeyedProperty"),
            set(
                1006,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(width_key.into()),
            ),
            part(1007, "KeyFrameDouble"),
            set(1007, "KeyFrameDouble", "frame", CommandValue::Unsigned(0)),
            set(
                1007,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            set(1007, "KeyFrameDouble", "value", CommandValue::Number(60.0)),
            part(1008, "KeyFrameDouble"),
            set(1008, "KeyFrameDouble", "frame", CommandValue::Unsigned(60)),
            set(
                1008,
                "KeyFrameDouble",
                "interpolationType",
                CommandValue::Unsigned(1),
            ),
            set(1008, "KeyFrameDouble", "value", CommandValue::Number(20.0)),
        ]);
        live.apply(&commands).expect("percent setup");
        live.frame(0.0);

        let before = frame_of(&live.object(100));
        if tight_row {
            assert!(
                before.2 < 149.0 && before.2 > 0.0,
                "{label}: expected shrunk width < 150, got {}",
                before.2
            );
        } else {
            assert!(
                (before.2 - 150.0).abs() < 1e-3,
                "{label}: expected 150, got {}",
                before.2
            );
        }

        live.apply(&[exit(
            ObjectRef::Id(100),
            1000,
            &[Some(ObjectRef::Id(100)), Some(ObjectRef::Id(302))],
        )])
        .expect("100 leaves");

        for (dt, expected_opacity, expected_child_width) in
            [(0.0, 1.0, 60.0), (0.5, 0.5, 40.0), (0.4, 0.1, 24.0)]
        {
            live.frame(dt);
            let outer = frame_of(&live.object(100));
            let inner = frame_of(&live.object(300));
            let inner_sibling = frame_of(&live.object(400));
            assert!(
                (outer.2 - before.2).abs() < 1e-3 && (outer.3 - before.3).abs() < 1e-3,
                "{label} at dt={dt}: outer kept last size {:?}, got {:?}",
                (before.2, before.3),
                (outer.2, outer.3)
            );
            assert_eq!(
                (outer.0, outer.1),
                (before.0, before.1),
                "{label}: origin unchanged"
            );
            assert!(
                (opacity(&live.object(100)) - expected_opacity).abs() < 1e-3,
                "{label}: opacity"
            );
            assert!(
                (inner.2 - expected_child_width).abs() < 1e-3,
                "{label}: inner width got {}, expected {expected_child_width}",
                inner.2
            );
            assert!(
                (inner_sibling.0 - expected_child_width).abs() < 1e-3,
                "{label}: inner sibling x got {}, expected {expected_child_width}",
                inner_sibling.0
            );
        }

        live.frame(0.5);
        assert!(live.instance.command_object(100).is_none());
    }
}

/// UNIV-8157 Finding 1: a leaving box inside a hosted artboard that shares
/// its host's layout (`NestedArtboardLayout` or a keyed list row) solves on
/// its own when its exit keys width from 100 to 0, while siblings inside the
/// hosted artboard and outside in the host take the freed space at once.
fn shared_layout_hosted_exit_draws_keyed_width(mount_list_row: bool, label: &str) {
    use crate::css_layout::keys;
    use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;

    let setup = |with_leaving_box: bool| {
        let live = Live::load(&fixtures::shared_layout_hosts()).expect("shared layout hosts");
        let list = live.loaded(7);
        if mount_list_row {
            ArtboardComponentList::mount_keyed_row_occurrence(&list, b"row", 1).expect("a row");
            ArtboardComponentList::commit_keyed_rows_occurrence(&list);
        }
        let hosted = if mount_list_row {
            mounted(&live, 7)
        } else {
            mounted(&live, 6)
        };
        if with_leaving_box {
            let commands = css_box_commands(
                100,
                ObjectRef::Loaded(0),
                None,
                &fixtures::sized(100.0, 40.0),
                Some(fixtures::RED),
            );
            hosted.apply_commands(&commands).expect("box 100 in hosted");
        }
        live.frame(0.0);
        (live, hosted)
    };

    let (live, hosted) = setup(true);
    assert!(
        !hosted.with_artboard(|ab| ab.base.updates_own_layout()),
        "{label}: hosted artboard must share its host's layout"
    );
    let box_100 = hosted.command_object(100).expect("box 100");
    let sib = hosted
        .with_artboard(|ab| ab.find_handle::<LayoutComponent>("sib"))
        .expect("sib");
    let outer_sib = live.loaded(8);

    assert_eq!(
        frame_of(&box_100),
        (0.0, 0.0, 100.0, 40.0),
        "{label}: before"
    );
    assert_eq!(frame_of(&sib).0, 100.0, "{label}: sib before");

    // Host itself has no exits; only the hosted artboard runs the width exit.
    // Keyframes 0 -> 48 linearly from 100 to 0, then held at 0 to frame 60 so
    // we observe start (100), middle (50), and end (0) before drop at 1.0s.
    assert!(!any_leaving(&live), "{label}: host has no exits");
    let mut leave = keyed_double_frames(
        1000,
        keys::WIDTH_KIND + 1,
        &[(0, 100.0), (48, 0.0), (60, 0.0)],
    );
    leave.push(exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))]));
    hosted.apply_commands(&leave).expect("box 100 leaves");

    let (without, without_hosted) = setup(false);
    let without_sib = without_hosted
        .with_artboard(|ab| ab.find_handle::<LayoutComponent>("sib"))
        .expect("without sib");
    let without_outer_sib = without.loaded(8);

    for (dt, expected_w, points) in [
        (0.0, 100.0, "points=[(0,0),(100,0),(100,40),(0,40),(0,0)]"),
        (0.4, 50.0, "points=[(0,0),(50,0),(50,40),(0,40),(0,0)]"),
        (0.4, 0.0, "points=[(0,0),(0,40),(0,0)]"),
    ] {
        let drawn = live.frame(dt);
        let got = frame_of(&box_100);
        assert!(
            (got.0 - 0.0).abs() < 1e-3
                && (got.1 - 0.0).abs() < 1e-3
                && (got.2 - expected_w).abs() < 1e-3
                && (got.3 - 40.0).abs() < 1e-3,
            "{label} at dt={dt}: expected (0, 0, {expected_w}, 40), got {got:?}"
        );
        assert_eq!(
            frame_of(&sib),
            frame_of(&without_sib),
            "{label} at dt={dt}: hosted sibling took freed space"
        );
        assert_eq!(
            frame_of(&outer_sib),
            frame_of(&without_outer_sib),
            "{label} at dt={dt}: outer host sibling took freed space"
        );
        let red_line = drawn
            .lines()
            .find(|line| line.contains("color=0xffff0000"))
            .unwrap_or("");
        assert!(
            red_line.contains(points),
            "{label} at dt={dt}: expected red box path {points}, got `{red_line}`"
        );
    }

    live.frame(0.3);
    assert!(
        hosted.command_object(100).is_none(),
        "{label}: dropped after exit ends"
    );
}

#[test]
fn a_leaving_box_in_a_nested_artboard_layout_draws_at_keyed_width() {
    shared_layout_hosted_exit_draws_keyed_width(false, "NestedArtboardLayout");
}

#[test]
fn a_leaving_box_in_a_keyed_list_row_draws_at_keyed_width() {
    shared_layout_hosted_exit_draws_keyed_width(true, "keyed list row");
}

/// UNIV-8157 Finding 2: an exit keying only a paint-only CSS record key
/// (`radiusTopLeftPercent`) causes no leaving layout solve, draws
/// byte-identical to a staying box playing the same radius animation (and
/// runs only 1 solve beside a resizing sibling), and does not snap a
/// descendant held mid-transition.
#[test]
fn an_exit_keying_only_a_paint_css_key_runs_no_leaving_solve_and_draws_identically() {
    use crate::css_layout::keys;

    // Part A: radiusTopLeftPercent exit vs staying box playing the same
    // animation (box 400 is last in flex_row so removing it does not shift
    // earlier boxes, allowing byte-identical draw comparison).
    let build = || {
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut commands = sized_box_commands(
            400,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
            Some(60.0),
            Some(40.0),
            fixtures::RED,
        );
        commands.extend(keyed_double(1000, keys::RADIUS_TOP_LEFT_PERCENT, 0.0, 50.0));
        live.apply(&commands).expect("box 400 and radius animation");
        live.frame(0.0);
        live
    };
    let leaving = build();
    let staying = build();

    leaving
        .apply(&[exit(ObjectRef::Id(400), 1000, &[Some(ObjectRef::Id(402))])])
        .expect("400 leaves with radius");
    staying
        .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(402))])])
        .expect("400 animates radius");

    let before = Artboard::layout_pass_count();
    let a0 = leaving.frame(0.0);
    let drop_solves = Artboard::layout_pass_count() - before;
    let b0 = staying.frame(0.0);
    assert_eq!(drop_solves, 1, "only the main solve on the drop frame");
    assert_eq!(a0, b0, "byte-identical on drop frame");

    for elapsed in [0.25, 0.25, 0.25] {
        let before = Artboard::layout_pass_count();
        let a = leaving.frame(elapsed);
        let leaving_solves = Artboard::layout_pass_count() - before;
        let before = Artboard::layout_pass_count();
        let b = staying.frame(elapsed);
        let staying_solves = Artboard::layout_pass_count() - before;
        assert_eq!(
            leaving_solves, 0,
            "no leaving solve when exit keys only radiusTopLeftPercent"
        );
        assert_eq!(
            staying_solves, 0,
            "no layout solve when staying box animates only radiusTopLeftPercent"
        );
        assert_eq!(
            a, b,
            "byte-identical draw while radiusTopLeftPercent animates"
        );
    }
    assert_ne!(
        a0,
        leaving.frame(0.1),
        "radius animation visibly updates drawing"
    );

    // Part B: beside a resizing sibling, each frame runs only 1 solve (the
    // main solve for the sibling), never a second solve for the leaving box.
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = sized_box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        Some(60.0),
        Some(40.0),
        fixtures::RED,
    );
    commands.extend(sized_box_commands(
        200,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Id(100)),
        Some(60.0),
        Some(40.0),
        fixtures::BLUE,
    ));
    commands.extend(keyed_double(1000, keys::RADIUS_TOP_LEFT_PERCENT, 0.0, 50.0));
    commands.extend(keyed_double(2000, keys::WIDTH_KIND + 1, 60.0, 20.0));
    live.apply(&commands).expect("leaving + resizing sibling");
    live.frame(0.0);
    live.apply(&[
        exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))]),
        play(5002, 2000, &[Some(ObjectRef::Id(202))]),
    ])
    .expect("100 leaves with radius while 200 resizes");
    live.frame(0.0);
    for elapsed in [0.25, 0.25] {
        let before = Artboard::layout_pass_count();
        live.frame(elapsed);
        assert_eq!(
            Artboard::layout_pass_count() - before,
            1,
            "only the main solve for resizing sibling, no extra leaving solve"
        );
    }

    // Part C: a descendant held mid-transition inside a leaving box whose exit
    // keys only radiusTopLeftPercent keeps holding its frame (not snapped).
    let animated = Live::load(&fixtures::animated_row()).expect("animated row");
    animated
        .apply(&keyed_double(
            1000,
            keys::RADIUS_TOP_LEFT_PERCENT,
            0.0,
            50.0,
        ))
        .expect("radius exit def");
    settle(&animated);
    // Move box a (6) into box c (16), settle, then move b (11) before a so a
    // glides mid-transition inside c.
    animated
        .apply(&[move_to(ObjectRef::Loaded(6), ObjectRef::Loaded(16), None)])
        .expect("a into c");
    settle(&animated);
    animated
        .apply(&[move_to(ObjectRef::Loaded(11), ObjectRef::Loaded(16), None)])
        .expect("b into c before a");
    animated.frame(0.0);
    for _ in 0..3 {
        animated.frame(0.1);
    }
    assert!(
        glides(&animated, &animated.loaded(6)),
        "a is mid-transition inside c"
    );
    // Loaded 18 is c's LayoutCssStyle (c=16, style=17, css=18).
    let c_css = ObjectRef::Loaded(18);
    assert!(animated.loaded(18).is_type_of(keys::LAYOUT_CSS_STYLE));
    animated
        .apply(&[exit(ObjectRef::Loaded(16), 1000, &[Some(c_css)])])
        .expect("c leaves with radius exit");
    let held_c = frame_of(&animated.loaded(16));
    let held_a = frame_of(&animated.loaded(6));
    animated.frame(0.0);
    for elapsed in [0.2, 0.2, 0.2] {
        let before = Artboard::layout_pass_count();
        animated.frame(elapsed);
        assert_eq!(
            Artboard::layout_pass_count() - before,
            0,
            "no leaving solve on radius exit"
        );
        assert_eq!(frame_of(&animated.loaded(16)), held_c, "c keeps frame");
        assert_eq!(
            frame_of(&animated.loaded(6)),
            held_a,
            "mid-transition descendant a is not snapped"
        );
    }
}

/// UNIV-8157 Finding 2: changing a paint-only or draw-order-only CSS record
/// key (`radiusTopLeftPercent`, `zIndex`) on a staying box by `Set` does not
/// re-solve layout, while still repainting the box to match a fresh build.
#[test]
fn setting_a_paint_only_css_key_on_a_staying_box_does_not_solve_layout() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let commands = sized_box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        Some(60.0),
        Some(40.0),
        fixtures::RED,
    );
    live.apply(&commands).expect("box 100");
    let before_draw = live.frame(0.0);

    // Changing radiusTopLeftPercent via Set must not trigger a layout solve,
    // and must still repaint the rounded corner.
    live.apply(&[set(
        102,
        "LayoutCssStyle",
        "radiusTopLeftPercent",
        CommandValue::Number(50.0),
    )])
    .expect("set radiusTopLeftPercent");
    let before = Artboard::layout_pass_count();
    let after_draw = live.frame(0.0);
    assert_eq!(
        Artboard::layout_pass_count() - before,
        0,
        "setting radiusTopLeftPercent on a staying box must not solve layout"
    );
    assert_ne!(
        before_draw, after_draw,
        "radiusTopLeftPercent change visibly updates drawn path"
    );

    // Compare against a freshly built tree with radiusTopLeftPercent = 50.
    let fresh = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut fresh_commands = sized_box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        Some(60.0),
        Some(40.0),
        fixtures::RED,
    );
    fresh_commands.push(set(
        102,
        "LayoutCssStyle",
        "radiusTopLeftPercent",
        CommandValue::Number(50.0),
    ));
    fresh.apply(&fresh_commands).expect("fresh box 100");
    assert_eq!(
        after_draw,
        fresh.frame(0.0),
        "staying box draws identical to a fresh build without re-solving layout"
    );

    // Changing zIndex via Set also does not re-solve layout.
    live.apply(&[
        set(
            102,
            "LayoutCssStyle",
            "zIndexKind",
            CommandValue::Unsigned(1),
        ),
        set(102, "LayoutCssStyle", "zIndex", CommandValue::Number(5.0)),
    ])
    .expect("set zIndex");
    let before = Artboard::layout_pass_count();
    live.frame(0.0);
    assert_eq!(
        Artboard::layout_pass_count() - before,
        0,
        "setting zIndex on a staying box must not solve layout"
    );
}

/// UNIV-8157 Finding 3: "keyed" on a leaving root axis is decided from the
/// exit's definition when the exit starts, not by comparing values against the
/// authored size. A flex-grown box authored width 100 and drawn 200 wide whose
/// exit keys width from 100 to 0 (or 100 -> 50 -> 100) must draw 100 on the
/// first frame (and on the return to 100), never 200.
#[test]
fn a_flex_grown_box_whose_exit_keys_its_authored_width_draws_the_keyed_width_from_frame_zero() {
    use crate::css_layout::keys;

    for (label, frames, samples) in [
        (
            "100 to 0",
            &[(0u32, 100.0f32), (48, 0.0), (60, 0.0)][..],
            &[
                (
                    0.0f32,
                    100.0f32,
                    "points=[(0,0),(100,0),(100,40),(0,40),(0,0)]",
                ),
                (0.4, 50.0, "points=[(0,0),(50,0),(50,40),(0,40),(0,0)]"),
                (0.4, 0.0, "points=[(0,0),(0,40),(0,0)]"),
            ][..],
        ),
        (
            "100 to 50 to 100",
            &[(0, 100.0), (24, 50.0), (48, 100.0), (60, 100.0)][..],
            &[
                (0.0, 100.0, "points=[(0,0),(100,0),(100,40),(0,40),(0,0)]"),
                (0.4, 50.0, "points=[(0,0),(50,0),(50,40),(0,40),(0,0)]"),
                (0.4, 100.0, "points=[(0,0),(100,0),(100,40),(0,40),(0,0)]"),
            ][..],
        ),
    ] {
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        // Drop flex_row's loaded boxes so container 10 sits cleanly at (0, 0).
        let mut commands = vec![
            plain_drop(ObjectRef::Loaded(6)),
            plain_drop(ObjectRef::Loaded(11)),
            plain_drop(ObjectRef::Loaded(16)),
        ];
        // Container 10: 200 by 40 flex row.
        commands.extend(sized_box_commands(
            10,
            ObjectRef::Loaded(3),
            None,
            Some(200.0),
            Some(40.0),
            fixtures::GREEN,
        ));
        commands.push(set(
            12,
            "LayoutCssStyle",
            "display",
            CommandValue::Unsigned(1),
        ));
        // Box 100: authored width 100, flex-grow 1, height 40 -> grows to 200.
        commands.extend(sized_box_commands(
            100,
            ObjectRef::Id(10),
            None,
            Some(100.0),
            Some(40.0),
            fixtures::RED,
        ));
        commands.push(set(
            102,
            "LayoutCssStyle",
            "flexGrow",
            CommandValue::Number(1.0),
        ));
        commands.extend(keyed_double_frames(1000, keys::WIDTH_KIND + 1, frames));
        live.apply(&commands).expect("setup");
        live.frame(0.0);

        let before = frame_of(&live.object(100));
        assert!(
            (before.2 - 200.0).abs() < 1e-3 && (before.3 - 40.0).abs() < 1e-3,
            "{label}: expected flex-grown size (200, 40) before leaving, got {before:?}"
        );

        live.apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");

        for &(dt, expected_w, points) in samples {
            let drawn = live.frame(dt);
            let got = frame_of(&live.object(100));
            assert!(
                (got.0 - before.0).abs() < 1e-3
                    && (got.1 - before.1).abs() < 1e-3
                    && (got.2 - expected_w).abs() < 1e-3
                    && (got.3 - 40.0).abs() < 1e-3,
                "{label} at dt={dt}: expected width {expected_w} (height 40), got {got:?}"
            );
            let red_line = drawn
                .lines()
                .find(|line| line.contains("color=0xffff0000"))
                .unwrap_or("");
            assert!(
                red_line.contains(points),
                "{label} at dt={dt}: expected red path {points}, got `{red_line}`"
            );
        }

        live.frame(0.3);
        assert!(
            live.instance.command_object(100).is_none(),
            "{label}: dropped after exit ends"
        );
    }
}

// ---- Drops with exits under a bound state machine (UNIV-8172) ----

/// A CSS artboard 100 by 100 with three stacked opaque boxes and click
/// listeners:
/// - `back` (id 3) at (0, 0), 80 by 80, firing event "back" (id 12)
/// - `front` (id 6) at (0, 0), 80 by 80, drawn above `back`, firing event
///   "front" (id 13)
/// - `child` (id 9) inside `front` at (0, 0), 40 by 40, firing event "child"
///   (id 14)
fn overlapping_listening_boxes() -> Vec<u8> {
    use crate::live_move_fixture::{V, obj, paint_header};
    use crate::mechanical_port::source::{
        drawable_flag::DrawableFlag, listener_type::ListenerType,
    };
    use V::*;

    let opaque = DrawableFlag::OPAQUE.0 as u64;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("main")),
            ("width", F(100.0)),
            ("height", F(100.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    let mut box_at = |b: &mut Vec<u8>, id: u64, parent: u64, name: &str, size: f32| {
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
                ("width", F(size)),
                ("height", F(size)),
                ("drawableFlags", U(opaque)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        obj(
            b,
            "LayoutCssStyle",
            &[
                ("parentId", U(id)),
                ("position", U(2)),
                ("insetLeft", F(0.0)),
                ("insetLeftKind", U(1)),
                ("insetTop", F(0.0)),
                ("insetTopKind", U(1)),
                ("width", F(size)),
                ("widthKind", U(1)),
                ("height", F(size)),
                ("heightKind", U(1)),
            ],
        );
    };
    box_at(&mut b, 3, 0, "back", 80.0); // 3, 4, 5
    box_at(&mut b, 6, 0, "front", 80.0); // 6, 7, 8
    box_at(&mut b, 9, 6, "child", 40.0); // 9, 10, 11

    for name in ["back", "front", "child"] {
        obj(&mut b, "Event", &[("name", S(name)), ("parentId", U(0))]);
    } // 12, 13, 14

    obj(&mut b, "StateMachine", &[("name", S("sm"))]);
    for (target, event) in [(3, 12), (6, 13), (9, 14)] {
        obj(&mut b, "StateMachineListener", &[("targetId", U(target))]);
        obj(
            &mut b,
            "ListenerInputType",
            &[("listenerTypeValue", U(ListenerType::Click as u64))],
        );
        obj(&mut b, "ListenerFireEvent", &[("eventId", U(event))]);
    }
    obj(&mut b, "StateMachineLayer", &[]);
    for state in ["EntryState", "AnyState", "ExitState"] {
        obj(&mut b, state, &[]);
    }
    b
}

/// The authored handle behind a hit component (for a layout proxy, its owner).
fn hit_owner(
    hit: &crate::mechanical_port::source::drawable::RuntimeDrawableOccurrence,
) -> Option<CoreHandle> {
    use crate::mechanical_port::source::drawable::RuntimeDrawableOccurrence;
    match hit {
        RuntimeDrawableOccurrence::Authored(handle) => Some(handle.clone()),
        RuntimeDrawableOccurrence::RuntimeProxy(proxy) => proxy.borrow().hittable_component(),
    }
}

/// Every owner handle currently held in `machine`'s hit components.
fn machine_hit_owners(
    machine: &crate::mechanical_port::source::animation::state_machine_instance::RuntimeStateMachineInstanceHandle,
) -> Vec<CoreHandle> {
    machine.with_instance(|machine| {
        (0..machine.hit_components_count())
            .filter_map(|index| {
                let hit = machine.hit_component(index)?;
                hit_owner(&hit.component())
            })
            .collect()
    })
}

/// 1. A component with a bound machine drops a box with an exit: the batch
/// applies and the box plays its exit.
#[test]
fn bound_machine_drops_box_with_exit_and_plays_it() {
    use super::super::machine_tests::{bind, run_frames};
    let live = Live::load(&overlapping_listening_boxes()).expect("overlapping boxes");
    let machine = bind(&live);
    run_frames(&live, &machine);

    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(6),
        1000,
        &[Some(ObjectRef::Loaded(6))],
    ));
    live.apply(&commands)
        .expect("drop with exit applies while state machine is bound");
    assert!(is_leaving_loaded(&live, 6), "front starts leaving");
    assert!(any_leaving(&live), "artboard tracks active exit");

    machine.with_instance_mut(|machine| machine.advance_seconds(0.5));
    live.frame(0.5);
    assert!(
        is_leaving_loaded(&live, 6),
        "front is still leaving mid-exit"
    );
    let mid_opacity = opacity(&live.loaded(6));
    assert!(
        (0.1..0.9).contains(&mid_opacity),
        "front fades during its exit, got opacity {mid_opacity}"
    );

    for elapsed in TO_THE_END {
        machine.with_instance_mut(|machine| machine.advance_seconds(elapsed));
        live.frame(elapsed);
    }
    assert!(!any_leaving(&live), "exit finishes and drops front");
}

/// 2. During the exit, a press where the box was does not reach the box's
/// listeners, and reaches what is behind it.
#[test]
fn press_during_exit_skips_leaving_box_and_reaches_behind() {
    use super::super::machine_tests::{bind, run_frames, tap};
    let live = Live::load(&overlapping_listening_boxes()).expect("overlapping boxes");
    let machine = bind(&live);
    run_frames(&live, &machine);

    // At rest, opaque front at (60, 40) takes the tap and blocks back.
    assert_eq!(tap(&machine, 60.0, 40.0), ["front"]);

    let front = live.loaded(6);
    let child = live.loaded(9);
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(6),
        1000,
        &[Some(ObjectRef::Loaded(6))],
    ));
    live.apply(&commands)
        .expect("drop with exit applies while state machine is bound");

    machine.with_instance_mut(|machine| machine.advance_seconds(0.25));
    live.frame(0.25);
    assert!(front.is_alive() && is_leaving_loaded(&live, 6));

    // Mid-exit: front is left out of hit lists, so the press reaches back.
    let owners = machine_hit_owners(&machine);
    assert!(
        !owners.contains(&front) && !owners.contains(&child),
        "leaving box and descendant are absent from hit_components"
    );
    assert_eq!(
        tap(&machine, 60.0, 40.0),
        ["back"],
        "press skips leaving front and reaches back behind it"
    );

    // A machine bound after the exit started agrees with the one bound before.
    let fresh = bind(&live);
    run_frames(&live, &fresh);
    let fresh_owners = machine_hit_owners(&fresh);
    assert!(
        !fresh_owners.contains(&front) && !fresh_owners.contains(&child),
        "freshly bound machine also leaves out leaving box and descendant"
    );
    assert_eq!(tap(&fresh, 60.0, 40.0), ["back"]);
}

/// 3. A listener on the leaving box's descendant also gets nothing.
#[test]
fn listener_on_leaving_descendant_gets_nothing() {
    use super::super::machine_tests::{bind, run_frames, tap};
    let live = Live::load(&overlapping_listening_boxes()).expect("overlapping boxes");
    let machine = bind(&live);
    run_frames(&live, &machine);

    // At rest, tapping (20, 20) hits child (and bubbles to front), not back.
    let before = tap(&machine, 20.0, 20.0);
    assert!(
        before.iter().any(|event| event == "child") && !before.iter().any(|event| event == "back"),
        "expected child hit before exit, got {before:?}"
    );

    let child = live.loaded(9);
    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(6),
        1000,
        &[Some(ObjectRef::Loaded(6))],
    ));
    live.apply(&commands)
        .expect("drop with exit applies while state machine is bound");

    machine.with_instance_mut(|machine| machine.advance_seconds(0.25));
    live.frame(0.25);
    assert!(
        child.is_alive(),
        "descendant stays alive during parent exit"
    );

    assert_eq!(
        tap(&machine, 20.0, 20.0),
        ["back"],
        "descendant listener gets nothing and press reaches back"
    );
}

/// 4. At the exit's end the box is gone and nothing in the bound instance
/// still refers to it (a press there and a later batch both behave).
#[test]
fn after_exit_ends_box_is_gone_and_machine_holds_no_reference() {
    use super::super::machine_tests::{bind, run_frames, tap};
    let live = Live::load(&overlapping_listening_boxes()).expect("overlapping boxes");
    let machine = bind(&live);
    run_frames(&live, &machine);

    let back = live.loaded(3);
    let front = live.loaded(6);
    let child = live.loaded(9);

    let mut commands = fade(1000, 0, &[0]);
    commands.push(exit(
        ObjectRef::Loaded(6),
        1000,
        &[Some(ObjectRef::Loaded(6))],
    ));
    live.apply(&commands)
        .expect("drop with exit applies while state machine is bound");

    for elapsed in TO_THE_END {
        machine.with_instance_mut(|machine| machine.advance_seconds(elapsed));
        live.frame(elapsed);
    }
    assert!(!front.is_alive(), "front is dropped at exit end");
    assert!(!child.is_alive(), "child is dropped with front at exit end");
    assert!(!any_leaving(&live), "no active exits remain");

    let owners = machine_hit_owners(&machine);
    assert!(
        !owners.contains(&front) && !owners.contains(&child),
        "hit_components holds no reference to dropped leaving box or child"
    );
    assert!(
        owners.iter().all(CoreHandle::is_alive),
        "every remaining hit component is alive"
    );
    assert!(
        owners.contains(&back),
        "surviving back box remains hittable"
    );

    assert_eq!(tap(&machine, 60.0, 40.0), ["back"]);
    assert_eq!(tap(&machine, 20.0, 20.0), ["back"]);

    // A later batch adding a box and writing to back behaves cleanly.
    let mut later = box_commands(2000, ObjectRef::Loaded(0), None, fixtures::BLUE);
    later.push(Command::Set {
        object: ObjectRef::Loaded(3),
        property: key("Node", "opacity"),
        value: CommandValue::Number(0.8),
    });
    live.apply(&later)
        .expect("later batch after exit end applies cleanly");
    run_frames(&live, &machine);
    assert!((opacity(&back) - 0.8).abs() < 1e-4);
    assert_eq!(tap(&machine, 60.0, 40.0), ["back"]);
}

/// 5. A drop with no exit under a bound machine is unchanged.
#[test]
fn drop_without_exit_under_bound_machine_is_unchanged() {
    use super::super::machine_tests::{bind, run_frames, tap};
    let live = Live::load(&overlapping_listening_boxes()).expect("overlapping boxes");
    let machine = bind(&live);
    run_frames(&live, &machine);

    assert_eq!(tap(&machine, 60.0, 40.0), ["front"]);

    let front = live.loaded(6);
    let child = live.loaded(9);
    live.apply(&[plain_drop(ObjectRef::Loaded(6))])
        .expect("drop without exit applies under bound machine");

    assert!(!front.is_alive(), "front is dropped at once");
    assert!(!child.is_alive(), "child is dropped with front");
    assert!(!any_leaving(&live), "no exit started");

    run_frames(&live, &machine);
    assert_eq!(tap(&machine, 60.0, 40.0), ["back"]);
    assert_eq!(tap(&machine, 20.0, 20.0), ["back"]);
}

// ---- Leaving auto-axis sizing (UNIV-7604, D29) ----

/// Build a wrapping `Text` subtree (`base_id..=base_id + 4`) inside `parent`
/// after `after` using the `"face"` font asset from `fixtures::named_assets`.
fn wrapping_text_commands(
    base_id: CommandId,
    parent: CommandId,
    after: CommandId,
    content: &str,
) -> Vec<Command> {
    let create = |id: CommandId, name: &str, parent_id: CommandId, after_id: Option<CommandId>| {
        Command::Create {
            id,
            kind: kind(name),
            parent: Some(ObjectRef::Id(parent_id)),
            after: after_id.map(ObjectRef::Id),
        }
    };
    vec![
        create(base_id, "Text", parent, Some(after)),
        create(base_id + 1, "TextStylePaint", base_id, None),
        set(
            base_id + 1,
            "TextStylePaint",
            "fontAssetId",
            CommandValue::Asset("face".to_owned()),
        ),
        set(
            base_id + 1,
            "TextStylePaint",
            "fontSize",
            CommandValue::Number(16.0),
        ),
        create(base_id + 2, "Fill", base_id + 1, None),
        create(base_id + 3, "SolidColor", base_id + 2, None),
        set(
            base_id + 3,
            "SolidColor",
            "colorValue",
            CommandValue::Color(fixtures::RED),
        ),
        create(base_id + 4, "TextValueRun", base_id, Some(base_id + 1)),
        set(
            base_id + 4,
            "TextValueRun",
            "styleId",
            CommandValue::Id(ObjectRef::Id(base_id + 1)),
        ),
        set(
            base_id + 4,
            "TextValueRun",
            "text",
            CommandValue::Text(content.into()),
        ),
    ]
}

/// D29 test 1: a box with wrapping text, written width (200), and no written
/// height whose exit keys width from 200 to a quarter of it (50) grows taller
/// during the exit to fit the rewrapped text, matching the same box solved at
/// that width in flow. Covers an unstretched child in a flex row as well as
/// block and flex-row boxes on the main axis of a flex column.
#[test]
fn leaving_auto_height_text_box_grows_as_exit_narrows_width() {
    use crate::mechanical_port::source::text::text::Text;

    let width_key = key("LayoutCssStyle", "width");
    let text_content = "one two three four five six seven eight";
    let cases = [
        ("row-unstretched-block", false, 0u32),
        ("column-main-block", true, 0u32),
        ("column-main-flex-row", true, 1u32),
    ];

    for (label, in_column, box_display) in cases {
        let build = || {
            let live = Live::load(&fixtures::named_assets(false)).expect("named assets");
            let mut commands = Vec::new();
            let parent_ref = if in_column {
                commands.extend(sized_box_commands(
                    50,
                    ObjectRef::Loaded(3),
                    None,
                    Some(300.0),
                    Some(100.0),
                    fixtures::GREEN,
                ));
                commands.push(set(
                    52,
                    "LayoutCssStyle",
                    "display",
                    CommandValue::Unsigned(1),
                ));
                commands.push(set(
                    52,
                    "LayoutCssStyle",
                    "flexDirection",
                    CommandValue::Unsigned(2),
                ));
                ObjectRef::Id(50)
            } else {
                ObjectRef::Loaded(3)
            };
            let after_ref = if in_column {
                Some(ObjectRef::Id(53))
            } else {
                None
            };
            commands.extend(sized_box_commands(
                100,
                parent_ref,
                after_ref,
                Some(200.0),
                None,
                fixtures::BLUE,
            ));
            if box_display != 0 {
                commands.push(set(
                    102,
                    "LayoutCssStyle",
                    "display",
                    CommandValue::Unsigned(box_display),
                ));
            }
            if !in_column {
                // Flex-start keeps auto height content-sized instead of stretched.
                commands.push(set(
                    102,
                    "LayoutCssStyle",
                    "alignSelf",
                    CommandValue::Unsigned(4),
                ));
            }
            commands.extend(wrapping_text_commands(105, 100, 103, text_content));
            // Hold 50.0 from frame 48 to 60 so quarter width is observed before drop.
            commands.extend(keyed_double_frames(
                1000,
                width_key,
                &[(0, 200.0), (48, 50.0), (60, 50.0)],
            ));
            live.apply(&commands).expect("text setup");
            live.frame(0.0);
            live.frame(0.0);
            live
        };

        let leaving = build();
        let staying = build();
        let lines = |live: &Live| {
            live.object(105)
                .with_downcast::<Text, _>(|text| text.ordered_lines().len())
                .expect("live text")
        };
        let initial = frame_of(&leaving.object(100));
        let origin = (initial.0, initial.1);
        let initial_lines = lines(&leaving);

        leaving
            .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");
        staying
            .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 narrows in flow");

        let mut prev_height = initial.3;
        let mut prev_lines = initial_lines;
        for (dt, expected_width) in [(0.0, 200.0), (0.4, 125.0), (0.45, 50.0)] {
            leaving.frame(dt);
            staying.frame(dt);
            let got = frame_of(&leaving.object(100));
            let expected = frame_of(&staying.object(100));
            let got_lines = lines(&leaving);
            assert!(
                (got.2 - expected_width).abs() < 1e-3,
                "{label} at dt={dt}: width got {}, expected {expected_width}",
                got.2
            );
            assert!(
                (got.3 - expected.3).abs() < 1e-3,
                "{label} at dt={dt}: auto height got {}, expected in-flow height {}",
                got.3,
                expected.3
            );
            assert_eq!((got.0, got.1), origin, "{label}: origin unchanged");
            if dt > 0.0 {
                assert!(
                    got.3 > prev_height,
                    "{label} at width {expected_width}: height should grow ({prev_height} -> {})",
                    got.3
                );
                assert!(
                    got_lines > prev_lines,
                    "{label} at width {expected_width}: lines should grow ({prev_lines} -> {got_lines})"
                );
                prev_height = got.3;
                prev_lines = got_lines;
            }
        }
        assert!(
            prev_height > initial.3,
            "{label}: final quarter-width height {prev_height} must exceed initial {}",
            initial.3
        );
        leaving.frame(0.5);
        assert!(leaving.instance.command_object(100).is_none());
    }
}

/// D29 test 2: the same wrapping-text box with a written height holds that
/// height while its exit narrows width from 200 to 50.
#[test]
fn leaving_written_height_text_box_holds_height_as_exit_narrows_width() {
    use crate::mechanical_port::source::text::text::Text;

    let width_key = key("LayoutCssStyle", "width");
    let build = || {
        let live = Live::load(&fixtures::named_assets(false)).expect("named assets");
        let mut commands = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            None,
            Some(200.0),
            Some(40.0),
            fixtures::BLUE,
        );
        commands.push(set(
            102,
            "LayoutCssStyle",
            "alignSelf",
            CommandValue::Unsigned(4),
        ));
        commands.extend(wrapping_text_commands(
            105,
            100,
            103,
            "one two three four five six seven eight",
        ));
        commands.extend(keyed_double_frames(
            1000,
            width_key,
            &[(0, 200.0), (48, 50.0), (60, 50.0)],
        ));
        live.apply(&commands).expect("written height setup");
        live.frame(0.0);
        live.frame(0.0);
        live
    };

    let leaving = build();
    let staying = build();
    let initial = frame_of(&leaving.object(100));
    assert!((initial.3 - 40.0).abs() < 1e-3);

    leaving
        .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
        .expect("100 leaves");
    staying
        .apply(&[play(5001, 1000, &[Some(ObjectRef::Id(102))])])
        .expect("100 narrows");

    let mut last_lines = 0;
    for (dt, expected_width) in [(0.0, 200.0), (0.4, 125.0), (0.45, 50.0)] {
        let a = leaving.frame(dt);
        let b = staying.frame(dt);
        let got = frame_of(&leaving.object(100));
        assert!(
            (got.2 - expected_width).abs() < 1e-3,
            "width got {}, expected {expected_width}",
            got.2
        );
        assert!(
            (got.3 - 40.0).abs() < 1e-3,
            "written height must hold at 40, got {}",
            got.3
        );
        assert_eq!(
            a, b,
            "drawn stream matches staying at width {expected_width}"
        );
        last_lines = leaving
            .object(105)
            .with_downcast::<Text, _>(|text| text.ordered_lines().len())
            .expect("live text");
    }
    assert!(last_lines > 2, "text rewrapped inside held height");
    leaving.frame(0.5);
    assert!(leaving.instance.command_object(100).is_none());
}

/// D29 test 3: a box with no written height that is stretched by its parent on
/// the cross axis (height 100 in `named_assets`'s flex row) holds its last
/// stretched height even as its exit narrows width and its text wraps past 100.
#[test]
fn leaving_cross_stretched_auto_height_box_holds_height_as_exit_narrows_width() {
    use crate::mechanical_port::source::text::text::Text;

    let width_key = key("LayoutCssStyle", "width");
    let live = Live::load(&fixtures::named_assets(false)).expect("named assets");
    let mut commands = sized_box_commands(
        100,
        ObjectRef::Loaded(3),
        None,
        Some(200.0),
        None,
        fixtures::BLUE,
    );
    // Default alignSelf inherits the flex row's normal (stretch) cross alignment.
    commands.extend(wrapping_text_commands(
        105,
        100,
        103,
        "one two three four five six seven eight nine ten eleven twelve thirteen fourteen",
    ));
    commands.extend(keyed_double_frames(
        1000,
        width_key,
        &[(0, 200.0), (48, 50.0), (60, 50.0)],
    ));
    live.apply(&commands).expect("stretched setup");
    live.frame(0.0);
    live.frame(0.0);

    let text_height = |live: &Live| {
        live.object(105)
            .with_downcast::<Text, _>(|text| text.local_bounds().height())
            .expect("live text")
    };
    let initial = frame_of(&live.object(100));
    assert!(
        (initial.3 - 100.0).abs() < 1e-3,
        "stretched height should be 100 before exit, got {}",
        initial.3
    );
    assert!(
        text_height(&live) < 100.0,
        "initial text should be shorter than stretched height 100, got {}",
        text_height(&live)
    );

    live.apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
        .expect("100 leaves");

    for (dt, expected_width) in [(0.0, 200.0), (0.4, 125.0), (0.45, 50.0)] {
        live.frame(dt);
        let got = frame_of(&live.object(100));
        assert!(
            (got.2 - expected_width).abs() < 1e-3,
            "width got {}, expected {expected_width}",
            got.2
        );
        assert!(
            (got.3 - 100.0).abs() < 1e-3,
            "cross-stretched height must hold at 100 at width {expected_width}, got {}",
            got.3
        );
    }
    assert!(
        text_height(&live) > 100.0,
        "rewrapped text grew taller than 100 while stretched box height held, got {}",
        text_height(&live)
    );
    live.frame(0.5);
    assert!(live.instance.command_object(100).is_none());
}

/// D29 test 4: a box with flex-grow on the main axis whose exit keys height
/// holds its last grown width on every frame (both display: block and display: flex).
#[test]
fn leaving_flex_grow_box_holds_width_when_exit_keys_height() {
    let height_key = key("LayoutCssStyle", "height");
    for (label, display) in [("block", 0u32), ("flex", 1u32)] {
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        // Three 40px loaded boxes (120px) in 300px row leave 180px for flex-grow: 1.
        let mut commands = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
            None,
            Some(80.0),
            fixtures::YELLOW,
        );
        commands.push(set(
            102,
            "LayoutCssStyle",
            "display",
            CommandValue::Unsigned(display),
        ));
        commands.push(set(
            102,
            "LayoutCssStyle",
            "flexGrow",
            CommandValue::Number(1.0),
        ));
        commands.extend(sized_box_commands(
            150,
            ObjectRef::Id(100),
            Some(ObjectRef::Id(103)),
            Some(40.0),
            Some(20.0),
            fixtures::BLUE,
        ));
        commands.extend(keyed_double_frames(
            1000,
            height_key,
            &[(0, 80.0), (48, 0.0), (60, 0.0)],
        ));
        live.apply(&commands).expect("flex-grow setup");
        live.frame(0.0);

        let before = frame_of(&live.object(100));
        assert!(
            (before.2 - 180.0).abs() < 1e-3 && (before.3 - 80.0).abs() < 1e-3,
            "{label}: expected 180x80 before exit, got {before:?}"
        );

        live.apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");

        for (dt, expected_height) in [(0.0, 80.0), (0.4, 40.0), (0.45, 0.0)] {
            live.frame(dt);
            let got = frame_of(&live.object(100));
            assert!(
                (got.2 - 180.0).abs() < 1e-3,
                "{label} at dt={dt}: flex-grow width must hold at 180, got {}",
                got.2
            );
            assert!(
                (got.3 - expected_height).abs() < 1e-3,
                "{label} at dt={dt}: height got {}, expected {expected_height}",
                got.3
            );
        }
        live.frame(0.5);
        assert!(live.instance.command_object(100).is_none());
    }
}

/// D29 test 5: a percentage-width box whose exit keys height holds its last
/// border-box width on every frame (both unshrunk at 150px and shrunk by
/// row siblings below 150px).
#[test]
fn leaving_percentage_width_box_holds_width_when_exit_keys_height() {
    let height_key = key("LayoutCssStyle", "height");
    for (label, tight_row) in [("unshrunk", false), ("shrunk-by-siblings", true)] {
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut commands = sized_box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
            None,
            Some(80.0),
            fixtures::YELLOW,
        );
        commands.push(set(
            102,
            "LayoutCssStyle",
            "widthKind",
            CommandValue::Unsigned(7),
        ));
        commands.push(set(
            102,
            "LayoutCssStyle",
            "widthPercent",
            CommandValue::Number(50.0),
        ));
        if tight_row {
            commands.extend(sized_box_commands(
                200,
                ObjectRef::Loaded(3),
                Some(ObjectRef::Id(100)),
                Some(120.0),
                Some(40.0),
                fixtures::RED,
            ));
        }
        commands.extend(keyed_double_frames(
            1000,
            height_key,
            &[(0, 80.0), (48, 0.0), (60, 0.0)],
        ));
        live.apply(&commands).expect("percent setup");
        live.frame(0.0);

        let before = frame_of(&live.object(100));
        if tight_row {
            assert!(
                before.2 < 149.0 && before.2 > 0.0,
                "{label}: expected shrunk width < 150, got {}",
                before.2
            );
        } else {
            assert!(
                (before.2 - 150.0).abs() < 1e-3,
                "{label}: expected 150, got {}",
                before.2
            );
        }

        live.apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");

        for (dt, expected_height) in [(0.0, 80.0), (0.4, 40.0), (0.45, 0.0)] {
            live.frame(dt);
            let got = frame_of(&live.object(100));
            assert!(
                (got.2 - before.2).abs() < 1e-3,
                "{label} at dt={dt}: percentage width must hold at {}, got {}",
                before.2,
                got.2
            );
            assert!(
                (got.3 - expected_height).abs() < 1e-3,
                "{label} at dt={dt}: height got {}, expected {expected_height}",
                got.3
            );
        }
        live.frame(0.5);
        assert!(live.instance.command_object(100).is_none());
    }
}

/// D29 test 6: while a leaving auto-height box grows taller as its exit narrows
/// width, its old siblings never move (they already took its space on the drop
/// frame and stay identical to a tree built without the leaving box).
#[test]
fn leaving_growing_auto_height_box_does_not_move_old_siblings() {
    let width_key = key("LayoutCssStyle", "width");
    let build = |with_leaving_box: bool| {
        let live = Live::load(&fixtures::named_assets(false)).expect("named assets");
        let mut commands = sized_box_commands(
            50,
            ObjectRef::Loaded(3),
            None,
            Some(300.0),
            Some(300.0),
            fixtures::GREEN,
        );
        commands.push(set(
            52,
            "LayoutCssStyle",
            "display",
            CommandValue::Unsigned(1),
        ));
        commands.push(set(
            52,
            "LayoutCssStyle",
            "flexDirection",
            CommandValue::Unsigned(2),
        ));
        let mut after = ObjectRef::Id(53);
        if with_leaving_box {
            commands.extend(sized_box_commands(
                100,
                ObjectRef::Id(50),
                Some(after),
                Some(200.0),
                None,
                fixtures::BLUE,
            ));
            commands.extend(wrapping_text_commands(
                105,
                100,
                103,
                "one two three four five six seven eight",
            ));
            after = ObjectRef::Id(100);
        }
        commands.extend(sized_box_commands(
            200,
            ObjectRef::Id(50),
            Some(after),
            Some(120.0),
            Some(30.0),
            fixtures::YELLOW,
        ));
        commands.extend(sized_box_commands(
            300,
            ObjectRef::Id(50),
            Some(ObjectRef::Id(200)),
            Some(120.0),
            Some(30.0),
            fixtures::RED,
        ));
        commands.extend(keyed_double_frames(
            1000,
            width_key,
            &[(0, 200.0), (48, 50.0), (60, 50.0)],
        ));
        live.apply(&commands).expect("siblings setup");
        live.frame(0.0);
        live.frame(0.0);
        live
    };

    let leaving = build(true);
    let absent = build(false);
    let initial = frame_of(&leaving.object(100));
    let origin = (initial.0, initial.1);
    let sibling_state = |live: &Live| {
        [200, 300].map(|id| {
            let obj = live.object(id);
            (frame_of(&obj), world(&obj))
        })
    };
    let before_siblings = sibling_state(&leaving);
    let absent_siblings = sibling_state(&absent);
    assert_ne!(
        before_siblings, absent_siblings,
        "siblings start below box 100 before it leaves"
    );

    leaving
        .apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
        .expect("100 leaves");

    let mut max_height = initial.3;
    for (dt, expected_width) in [(0.0, 200.0), (0.4, 125.0), (0.45, 50.0)] {
        leaving.frame(dt);
        absent.frame(dt);
        let got = frame_of(&leaving.object(100));
        assert!(
            (got.2 - expected_width).abs() < 1e-3,
            "width got {}, expected {expected_width}",
            got.2
        );
        assert_eq!((got.0, got.1), origin, "origin unchanged while growing");
        assert_eq!(
            sibling_state(&leaving),
            absent_siblings,
            "old siblings do not move at width {expected_width} (box height {})",
            got.3
        );
        max_height = max_height.max(got.3);
    }
    assert!(
        max_height > initial.3,
        "leaving box must grow taller ({} -> {max_height}) while siblings stay put",
        initial.3
    );

    let end_leaving = leaving.frame(0.5);
    let end_absent = absent.frame(0.5);
    assert!(leaving.instance.command_object(100).is_none());
    assert_eq!(
        Snapshot::of(&leaving.root, end_leaving)
            .difference(&Snapshot::of(&absent.root, end_absent)),
        None,
        "matches absent after exit ends"
    );
}

/// Helper to build a 60 fps one-shot `LinearAnimation` definition at `id` with
/// `duration` frames, optional `speed`, and one or more keyed double tracks on
/// slot 0.
fn delayed_double_tracks(
    id: CommandId,
    duration: u32,
    speed: Option<f32>,
    tracks: &[(u16, &[(u32, f32)])],
) -> Vec<Command> {
    let mut commands = vec![
        part(id, "LinearAnimation"),
        set(id, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            id,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(duration),
        ),
        set(
            id,
            "LinearAnimation",
            "loopValue",
            CommandValue::Unsigned(0),
        ),
    ];
    if let Some(speed) = speed {
        commands.push(set(
            id,
            "LinearAnimation",
            "speed",
            CommandValue::Number(speed),
        ));
    }
    let mut next = id + 1;
    commands.extend([
        part(next, "KeyedObject"),
        set(next, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
    ]);
    next += 1;
    for &(property, keys) in tracks {
        commands.extend([
            part(next, "KeyedProperty"),
            set(
                next,
                "KeyedProperty",
                "propertyKey",
                CommandValue::Unsigned(property.into()),
            ),
        ]);
        next += 1;
        for &(frame, value) in keys {
            commands.extend([
                part(next, "KeyFrameDouble"),
                set(
                    next,
                    "KeyFrameDouble",
                    "frame",
                    CommandValue::Unsigned(frame),
                ),
                set(
                    next,
                    "KeyFrameDouble",
                    "interpolationType",
                    CommandValue::Unsigned(1),
                ),
                set(next, "KeyFrameDouble", "value", CommandValue::Number(value)),
            ]);
            next += 1;
        }
    }
    commands
}

/// UNIV-8247: a delayed exit holds a leaving box's live property value until
/// that property's first keyframe is reached, then interpolates normally and
/// drops the box at the end.
#[test]
fn delayed_exit_holds_live_property_value_until_first_keyframe() {
    let live = two_boxes();
    let mut setup = vec![set(
        100,
        "WorldTransformComponent",
        "opacity",
        CommandValue::Number(0.4),
    )];
    // 0.3s at 60 fps; opacity keyframes start at 0.1s (frame 6) from 1.0 -> 0.0 at 0.3s (frame 18).
    setup.extend(delayed_double_tracks(
        1000,
        18,
        None,
        &[(OPACITY, &[(6, 1.0), (18, 0.0)])],
    ));
    live.apply(&setup).expect("setup live opacity and exit def");
    live.frame(0.0);
    assert!(
        (opacity(&live.object(100)) - 0.4).abs() < 1e-4,
        "live opacity starts at 0.4"
    );

    live.apply(&[fade_out(100, 1000)])
        .expect("start delayed exit");

    // During [0.0, 0.1s), live opacity 0.4 is held instead of clamping to 1.0.
    live.frame(0.0);
    assert!(
        (opacity(&live.object(100)) - 0.4).abs() < 1e-4,
        "at t=0.0 opacity should hold 0.4, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.05);
    assert!(
        (opacity(&live.object(100)) - 0.4).abs() < 1e-4,
        "at t=0.05 opacity should hold 0.4, got {}",
        opacity(&live.object(100))
    );

    // At t=0.1s, the first keyframe applies.
    live.frame(0.05);
    assert!(
        (opacity(&live.object(100)) - 1.0).abs() < 1e-4,
        "at t=0.1 opacity should reach 1.0, got {}",
        opacity(&live.object(100))
    );

    // At t=0.2s, opacity interpolates halfway to 0.5.
    live.frame(0.1);
    assert!(
        (opacity(&live.object(100)) - 0.5).abs() < 1e-4,
        "at t=0.2 opacity should interpolate to 0.5, got {}",
        opacity(&live.object(100))
    );

    // At t=0.3s, exit finishes and box 100 is dropped.
    live.frame(0.1);
    assert!(
        live.instance.command_object(100).is_none(),
        "box 100 should be dropped at t=0.3"
    );
}

/// UNIV-8247: in an exit with one immediate property (first key at t=0) and
/// one delayed property (first key at t=0.1s), the immediate property applies
/// from t=0 while the delayed property holds its live value until t=0.1s.
#[test]
fn mixed_delayed_and_immediate_exit_properties_apply_independently() {
    let scale_x_key = key("TransformComponent", "scaleX");
    let scale_x = |object: &CoreHandle| {
        CoreRegistry::get_double_handle(object, scale_x_key.into()).expect("scaleX")
    };

    let live = two_boxes();
    let mut setup = vec![
        set(
            100,
            "WorldTransformComponent",
            "opacity",
            CommandValue::Number(0.4),
        ),
        set(
            100,
            "TransformComponent",
            "scaleX",
            CommandValue::Number(2.0),
        ),
    ];
    setup.extend(delayed_double_tracks(
        1000,
        18,
        None,
        &[
            (scale_x_key, &[(0, 1.0), (18, 0.4)]),
            (OPACITY, &[(6, 1.0), (18, 0.0)]),
        ],
    ));
    live.apply(&setup).expect("setup mixed exit");
    live.frame(0.0);

    live.apply(&[fade_out(100, 1000)])
        .expect("start mixed exit");

    // t = 0.0s: scaleX applies immediately (1.0), opacity holds live value (0.4).
    live.frame(0.0);
    let obj = live.object(100);
    assert!(
        (scale_x(&obj) - 1.0).abs() < 1e-4,
        "at t=0.0 scaleX should apply 1.0, got {}",
        scale_x(&obj)
    );
    assert!(
        (opacity(&obj) - 0.4).abs() < 1e-4,
        "at t=0.0 opacity should hold 0.4, got {}",
        opacity(&obj)
    );

    // t = 0.05s: scaleX interpolates (0.9), opacity still holds live value (0.4).
    live.frame(0.05);
    assert!(
        (scale_x(&obj) - 0.9).abs() < 1e-4,
        "at t=0.05 scaleX should interpolate to 0.9, got {}",
        scale_x(&obj)
    );
    assert!(
        (opacity(&obj) - 0.4).abs() < 1e-4,
        "at t=0.05 opacity should hold 0.4, got {}",
        opacity(&obj)
    );

    // t = 0.1s: scaleX is 0.8, opacity enters its first keyframe (1.0).
    live.frame(0.05);
    assert!(
        (scale_x(&obj) - 0.8).abs() < 1e-4,
        "at t=0.1 scaleX should be 0.8, got {}",
        scale_x(&obj)
    );
    assert!(
        (opacity(&obj) - 1.0).abs() < 1e-4,
        "at t=0.1 opacity should reach 1.0, got {}",
        opacity(&obj)
    );

    // t = 0.2s: both interpolate.
    live.frame(0.1);
    assert!(
        (scale_x(&obj) - 0.6).abs() < 1e-4,
        "at t=0.2 scaleX should be 0.6, got {}",
        scale_x(&obj)
    );
    assert!(
        (opacity(&obj) - 0.5).abs() < 1e-4,
        "at t=0.2 opacity should be 0.5, got {}",
        opacity(&obj)
    );

    // t = 0.3s: exit finishes and box drops.
    live.frame(0.1);
    assert!(live.instance.command_object(100).is_none());
}

/// UNIV-8247: normal non-exit `LinearAnimation::apply` (played via
/// `Command::Play`) preserves upstream Rive behavior and clamps times before
/// `frames[0]` to `frames[0]`.
#[test]
fn normal_non_exit_animation_still_clamps_before_first_keyframe() {
    let live = two_boxes();
    let mut setup = vec![set(
        100,
        "WorldTransformComponent",
        "opacity",
        CommandValue::Number(0.4),
    )];
    setup.extend(delayed_double_tracks(
        1000,
        18,
        None,
        &[(OPACITY, &[(6, 1.0), (18, 0.0)])],
    ));
    live.apply(&setup).expect("setup live opacity and anim def");
    live.frame(0.0);

    live.apply(&[play(2000, 1000, &[Some(ObjectRef::Id(100))])])
        .expect("play normal motion");

    // Normal playback clamps t < frames[0].seconds() to frames[0] (1.0).
    live.frame(0.0);
    assert!(
        (opacity(&live.object(100)) - 1.0).abs() < 1e-4,
        "at t=0.0 normal play should clamp to 1.0, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.05);
    assert!(
        (opacity(&live.object(100)) - 1.0).abs() < 1e-4,
        "at t=0.05 normal play should clamp to 1.0, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.15);
    assert!(
        (opacity(&live.object(100)) - 0.5).abs() < 1e-4,
        "at t=0.2 normal play should interpolate to 0.5, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.1);
    assert!(
        opacity(&live.object(100)).abs() < 1e-4,
        "at t=0.3 normal play should reach 0.0, got {}",
        opacity(&live.object(100))
    );
    assert!(live.instance.command_object(100).is_some());
}

/// UNIV-8247: a reversed delayed exit (`speed < 0`) holds the live property
/// value while `seconds > frames[last].seconds()` and still holds its end pose
/// once it passes `frames[0]` (does not release it at the end).
#[test]
fn reversed_delayed_exit_holds_live_value_and_end_pose() {
    let live = two_boxes();
    let mut setup = vec![set(
        100,
        "WorldTransformComponent",
        "opacity",
        CommandValue::Number(0.4),
    )];
    // Duration 0.3s, speed -1.0: starts at t=0.3s, keys at 0.0s (0.0) and 0.2s (1.0).
    // Delay window is t in (0.2s, 0.3s], i.e. elapsed in [0.0, 0.1s).
    setup.extend(delayed_double_tracks(
        1000,
        18,
        Some(-1.0),
        &[(OPACITY, &[(0, 0.0), (12, 1.0)])],
    ));
    live.apply(&setup).expect("setup reversed exit");
    live.frame(0.0);

    live.apply(&[fade_out(100, 1000)])
        .expect("start reversed delayed exit");

    live.frame(0.0);
    assert!(
        (opacity(&live.object(100)) - 0.4).abs() < 1e-4,
        "at elapsed=0.0 reversed exit should hold 0.4, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.05);
    assert!(
        (opacity(&live.object(100)) - 0.4).abs() < 1e-4,
        "at elapsed=0.05 reversed exit should hold 0.4, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.05);
    assert!(
        (opacity(&live.object(100)) - 1.0).abs() < 1e-4,
        "at elapsed=0.1 reversed exit should reach 1.0, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.1);
    assert!(
        (opacity(&live.object(100)) - 0.5).abs() < 1e-4,
        "at elapsed=0.2 reversed exit should interpolate to 0.5, got {}",
        opacity(&live.object(100))
    );
    live.frame(0.1);
    assert!(
        live.instance.command_object(100).is_none(),
        "box 100 should be dropped at elapsed=0.3"
    );
}

/// UNIV-8247 round 2 (finding 1): a flex-grown box authored width 100 and
/// drawn 200 wide whose exit keys CSS width starting after a delay (0.5s) must
/// hold its grown width 200 through the delay window, then switch to keyed
/// sizing at 0.5s (even when the first keyframe equals authored 100).
#[test]
fn delayed_width_exit_on_flex_grown_box_holds_grown_width_through_delay_then_solves_keyed_width() {
    use crate::css_layout::keys;

    for (label, frames, samples) in [
        (
            "delayed 200 to 0",
            &[(30u32, 200.0f32), (60, 0.0)][..],
            &[
                (0.0f32, 200.0f32),
                (0.25, 200.0),
                (0.25, 200.0),
                (0.25, 100.0),
            ][..],
        ),
        (
            "delayed authored 100 to 0",
            &[(30u32, 100.0f32), (60, 0.0)][..],
            &[
                (0.0f32, 200.0f32),
                (0.25, 200.0),
                (0.25, 100.0),
                (0.25, 50.0),
            ][..],
        ),
    ] {
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        let mut commands = vec![
            plain_drop(ObjectRef::Loaded(6)),
            plain_drop(ObjectRef::Loaded(11)),
            plain_drop(ObjectRef::Loaded(16)),
        ];
        commands.extend(sized_box_commands(
            10,
            ObjectRef::Loaded(3),
            None,
            Some(200.0),
            Some(40.0),
            fixtures::GREEN,
        ));
        commands.push(set(
            12,
            "LayoutCssStyle",
            "display",
            CommandValue::Unsigned(1),
        ));
        commands.extend(sized_box_commands(
            100,
            ObjectRef::Id(10),
            None,
            Some(100.0),
            Some(40.0),
            fixtures::RED,
        ));
        commands.push(set(
            102,
            "LayoutCssStyle",
            "flexGrow",
            CommandValue::Number(1.0),
        ));
        commands.extend(keyed_double_frames(1000, keys::WIDTH_KIND + 1, frames));
        live.apply(&commands).expect("setup");
        live.frame(0.0);

        let before = frame_of(&live.object(100));
        assert!(
            (before.2 - 200.0).abs() < 1e-3 && (before.3 - 40.0).abs() < 1e-3,
            "{label}: expected flex-grown size (200, 40) before leaving, got {before:?}"
        );

        live.apply(&[exit(ObjectRef::Id(100), 1000, &[Some(ObjectRef::Id(102))])])
            .expect("100 leaves");

        let mut total = 0.0;
        for &(dt, expected_w) in samples {
            total += dt;
            live.frame(dt);
            let got = frame_of(&live.object(100));
            assert!(
                (got.2 - expected_w).abs() < 1e-3 && (got.3 - 40.0).abs() < 1e-3,
                "{label} at t={total}: expected width {expected_w} (height 40), got {got:?}"
            );
        }
        live.frame(0.3);
        assert!(
            live.instance.command_object(100).is_none(),
            "{label}: box 100 should drop after 1.0s"
        );
    }
}

/// UNIV-8247 round 2 (finding 2): already-playing `Command::Play` linear
/// motions and `Animator` state machines skip properties owned by an active
/// exit during its delay window (matching `apply_follow`), while continuing to
/// drive properties the exit does not key.
#[test]
fn playing_linear_and_animator_motions_skip_exit_owned_properties_during_delay() {
    let scale_x_key = key("TransformComponent", "scaleX");
    let scale_x = |object: &CoreHandle| {
        CoreRegistry::get_double_handle(object, scale_x_key.into()).expect("scaleX")
    };

    for use_animator in [false, true] {
        let label = if use_animator { "animator" } else { "linear" };
        let live = two_boxes();
        let mut setup = Vec::new();
        // Motion definition 1000: opacity 0.4 -> 1.0 and scaleX 1.0 -> 2.0 over 1.0s.
        setup.extend(delayed_double_tracks(
            1000,
            60,
            None,
            &[
                (OPACITY, &[(0, 0.4), (60, 1.0)]),
                (scale_x_key, &[(0, 1.0), (60, 2.0)]),
            ],
        ));
        let play_def = if use_animator {
            // Animator 1500: one layer, Entry -> AnimationState(1000).
            setup.extend([
                part(1500, "StateMachine"),
                part(1501, "StateMachineLayer"),
                part(1502, "EntryState"),
                part(1503, "StateTransition"),
                set(
                    1503,
                    "StateTransition",
                    "stateToId",
                    CommandValue::Unsigned(1),
                ),
                part(1504, "AnimationState"),
                set(
                    1504,
                    "AnimationState",
                    "animationId",
                    CommandValue::Id(ObjectRef::Id(1000)),
                ),
            ]);
            1500
        } else {
            1000
        };
        // Delayed exit 2000: opacity starts at 0.5s (frame 30: 1.0 -> frame 60: 0.0).
        setup.extend(delayed_double_tracks(
            2000,
            60,
            None,
            &[(OPACITY, &[(30, 1.0), (60, 0.0)])],
        ));
        live.apply(&setup).expect("setup defs");

        // Start playing the motion/animator on box 100 so opacity = 0.4, scaleX = 1.0.
        live.apply(&[play(3000, play_def, &[Some(ObjectRef::Id(100))])])
            .expect("play motion");
        live.frame(0.0);
        let obj = live.object(100);
        assert!(
            (opacity(&obj) - 0.4).abs() < 1e-4 && (scale_x(&obj) - 1.0).abs() < 1e-4,
            "{label}: initial pose should be opacity=0.4, scaleX=1.0"
        );

        // Start delayed exit on box 100 (owns opacity from 0.5s..1.0s).
        live.apply(&[fade_out(100, 2000)])
            .expect("start delayed exit");

        // At t = 0.0s and t = 0.25s: opacity stays 0.4 (held), scaleX animates to 1.25.
        live.frame(0.0);
        assert!(
            (opacity(&obj) - 0.4).abs() < 1e-4,
            "{label} at t=0.0: opacity should hold 0.4, got {}",
            opacity(&obj)
        );
        live.frame(0.25);
        assert!(
            (opacity(&obj) - 0.4).abs() < 1e-4,
            "{label} at t=0.25: opacity should still hold 0.4 during exit delay, got {}",
            opacity(&obj)
        );
        assert!(
            (scale_x(&obj) - 1.25).abs() < 1e-3,
            "{label} at t=0.25: unowned scaleX should keep animating to 1.25, got {}",
            scale_x(&obj)
        );

        // At t = 0.5s: exit enters its first keyframe (opacity = 1.0).
        live.frame(0.25);
        assert!(
            (opacity(&obj) - 1.0).abs() < 1e-4,
            "{label} at t=0.5: opacity should reach 1.0, got {}",
            opacity(&obj)
        );

        // At t = 0.75s: exit interpolates opacity to 0.5.
        live.frame(0.25);
        assert!(
            (opacity(&obj) - 0.5).abs() < 1e-4,
            "{label} at t=0.75: opacity should interpolate to 0.5, got {}",
            opacity(&obj)
        );

        // At t = 1.0s: exit ends and drops box 100.
        live.frame(0.25);
        assert!(
            live.instance.command_object(100).is_none(),
            "{label}: box 100 should be dropped at t=1.0"
        );
    }
}

/// UNIV-8247 round 2 (finding 3): a quantized exit whose sole/first keyframe
/// sits at an f32-underflow terminal frame (e.g. frame 63 at 60 fps, where
/// `(63.0_f32 / 60.0_f32 * 60.0_f32).floor() == 62.0`) must still apply that
/// keyframe when the exit reaches frame 63.
#[test]
fn quantized_delayed_exit_applies_terminal_key_at_f32_underflow_frame() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = Vec::new();
    // Outer box 100 and inner box 200 under 100.
    commands.extend(box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        fixtures::BLUE,
    ));
    commands.extend(box_commands(
        200,
        ObjectRef::Id(100),
        Some(ObjectRef::Id(103)),
        fixtures::RED,
    ));
    commands.push(set(
        200,
        "WorldTransformComponent",
        "opacity",
        CommandValue::Number(0.4),
    ));
    // Outer exit 1000: 2.0s (120 frames at 60 fps) so inner box 200 remains
    // observable after its own 63-frame exit ends.
    commands.extend(delayed_double_tracks(
        1000,
        120,
        None,
        &[(OPACITY, &[(0, 1.0), (120, 0.0)])],
    ));
    // Inner exit 2000: quantized, 60 fps, duration 63, sole key at frame 63 -> 0.0.
    commands.extend(delayed_double_tracks(
        2000,
        63,
        None,
        &[(OPACITY, &[(63, 0.0)])],
    ));
    commands.push(set(
        2000,
        "LinearAnimation",
        "quantize",
        CommandValue::Bool(true),
    ));
    live.apply(&commands).expect("setup nested quantized exit");
    live.frame(0.0);

    // Start inner exit first, then outer exit (so inner holds its end pose
    // until outer ends at 2.0s).
    live.apply(&[fade_out(200, 2000)]).expect("inner leaves");
    live.apply(&[fade_out(100, 1000)]).expect("outer leaves");

    let inner = live.object(200);
    live.frame(0.0);
    assert!(
        (opacity(&inner) - 0.4).abs() < 1e-4,
        "at t=0.0 inner opacity should hold 0.4, got {}",
        opacity(&inner)
    );
    live.frame(1.0);
    assert!(
        (opacity(&inner) - 0.4).abs() < 1e-4,
        "at t=1.0 (frame 60 < 63) inner opacity should hold 0.4, got {}",
        opacity(&inner)
    );
    // Advance past 63/60 = 1.05s: inner exit ends at exact frame 63 and must
    // apply its terminal key (0.0) instead of underflowing to frame 62.
    live.frame(0.1);
    assert!(
        opacity(&inner).abs() < 1e-4,
        "at t=1.1 (past frame 63) inner opacity must apply terminal key 0.0, got {}",
        opacity(&inner)
    );
}

/// UNIV-8247 round 3 (finding 2): a scene-file `LinearAnimation` (`targets:
/// None`) playing on a loaded box that starts a delayed exit must skip
/// exit-owned properties during the delay window while continuing to animate
/// unowned properties.
#[test]
fn scene_file_animation_skips_exit_owned_properties_during_delay() {
    use crate::live_move_fixture::{V, obj, paint_header};
    use crate::mechanical_port::source::animation::linear_animation_instance::LinearAnimationInstance;
    use V::{F, S, U};

    let scale_x_key = key("TransformComponent", "scaleX");
    let scale_x = |object: &CoreHandle| {
        CoreRegistry::get_double_handle(object, scale_x_key.into()).expect("scaleX")
    };

    // Build a minimal scene file with loaded box 3 under artboard 0, plus a
    // scene-file LinearAnimation keying box 3's opacity (0.4 -> 1.0) and
    // scaleX (1.0 -> 2.0) over 1.0s.
    let mut bytes = paint_header();
    obj(&mut bytes, "Backboard", &[]);
    obj(
        &mut bytes,
        "Artboard",
        &[
            ("name", S("board")),
            ("width", F(200.0)),
            ("height", F(200.0)),
        ],
    );
    obj(&mut bytes, "LayoutComponentStyle", &[("parentId", U(0))]);
    obj(&mut bytes, "LayoutCssStyle", &[("parentId", U(0))]);
    // id 3: loaded target box
    obj(
        &mut bytes,
        "LayoutComponent",
        &[("parentId", U(0)), ("styleId", U(4))],
    );
    obj(&mut bytes, "LayoutComponentStyle", &[("parentId", U(3))]);
    obj(
        &mut bytes,
        "LayoutCssStyle",
        &[("parentId", U(3)), ("width", F(40.0)), ("height", F(40.0))],
    );
    obj(
        &mut bytes,
        "LinearAnimation",
        &[
            ("name", S("file_anim")),
            ("fps", U(60)),
            ("duration", U(60)),
            ("loopValue", U(0)),
        ],
    );
    obj(&mut bytes, "KeyedObject", &[("objectId", U(3))]);
    obj(
        &mut bytes,
        "KeyedProperty",
        &[("propertyKey", U(u64::from(OPACITY)))],
    );
    obj(
        &mut bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("interpolationType", U(1)),
            ("value", F(0.4)),
        ],
    );
    obj(
        &mut bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("interpolationType", U(1)),
            ("value", F(1.0)),
        ],
    );
    obj(
        &mut bytes,
        "KeyedProperty",
        &[("propertyKey", U(u64::from(scale_x_key)))],
    );
    obj(
        &mut bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(0)),
            ("interpolationType", U(1)),
            ("value", F(1.0)),
        ],
    );
    obj(
        &mut bytes,
        "KeyFrameDouble",
        &[
            ("frame", U(60)),
            ("interpolationType", U(1)),
            ("value", F(2.0)),
        ],
    );

    let live = Live::load(&bytes).expect("scene loads");
    let file_anim_handle = live
        .root
        .with_artboard(|artboard| artboard.animation_handle_at(0))
        .flatten()
        .expect("scene-file animation");
    let mut file_anim =
        LinearAnimationInstance::new(file_anim_handle, live.instance.downgrade(), 1.0);
    // Initial frame: file_anim sets opacity=0.4, scaleX=1.0 on loaded box 3.
    file_anim.advance(0.0, None);
    file_anim.apply(1.0);
    live.frame(0.0);

    let target = live.loaded(3);
    assert!((opacity(&target) - 0.4).abs() < 1e-4);
    assert!((scale_x(&target) - 1.0).abs() < 1e-4);

    // Drop loaded box 3 with a delayed exit keying opacity from 0.5s (1.0 -> 0.0).
    let mut exit_cmds =
        delayed_double_tracks(1000, 60, None, &[(OPACITY, &[(30, 1.0), (60, 0.0)])]);
    exit_cmds.push(exit(
        ObjectRef::Loaded(3),
        1000,
        &[Some(ObjectRef::Loaded(3))],
    ));
    live.apply(&exit_cmds)
        .expect("start delayed exit on loaded box");

    // Step scene-file animation + artboard at t=0.0 and t=0.25 (during delay).
    for &(dt, expected_scale) in &[(0.0f32, 1.0f32), (0.25, 1.25)] {
        file_anim.advance(dt, None);
        file_anim.apply(1.0);
        live.frame(dt);
        assert!(
            (opacity(&target) - 0.4).abs() < 1e-4,
            "at dt={dt} scene-file anim must not overwrite exit-owned opacity 0.4, got {}",
            opacity(&target)
        );
        assert!(
            (scale_x(&target) - expected_scale).abs() < 1e-3,
            "at dt={dt} unowned scaleX should reach {expected_scale}, got {}",
            scale_x(&target)
        );
    }

    // At t=0.5s: exit enters first keyframe (1.0); at t=0.75s: 0.5; at t=1.0s: drops.
    file_anim.advance(0.25, None);
    file_anim.apply(1.0);
    live.frame(0.25);
    assert!(
        (opacity(&target) - 1.0).abs() < 1e-4,
        "at t=0.5 opacity should reach 1.0, got {}",
        opacity(&target)
    );
    file_anim.advance(0.25, None);
    file_anim.apply(1.0);
    live.frame(0.25);
    assert!(
        (opacity(&target) - 0.5).abs() < 1e-4,
        "at t=0.75 opacity should interpolate to 0.5, got {}",
        opacity(&target)
    );
    file_anim.advance(0.25, None);
    file_anim.apply(1.0);
    live.frame(0.25);
    assert!(!target.is_alive(), "loaded box 3 should drop at t=1.0");
}

/// UNIV-8247 round 3 (finding 3): a command `Animator` using a 1D blend state
/// with `LayerStateFlags::RESET` (`flags = 2`) must not overwrite a leaving
/// box's exit-owned property via `AnimationReset::seed` -> `BlendAccumulator`
/// during an exit delay window.
#[test]
fn blend_state_1d_reset_seeding_skips_exit_owned_properties_during_delay() {
    let scale_x_key = key("TransformComponent", "scaleX");
    let scale_x = |object: &CoreHandle| {
        CoreRegistry::get_double_handle(object, scale_x_key.into()).expect("scaleX")
    };

    let live = two_boxes();
    // Box 100 authored baseline opacity is 1.0 (captured by AnimationReset).
    assert!((opacity(&live.object(100)) - 1.0).abs() < 1e-4);

    let mut setup = Vec::new();
    // Anim A (1000, index 0): keys only scaleX 1.0 (baseline).
    setup.extend(delayed_double_tracks(
        1000,
        60,
        None,
        &[(scale_x_key, &[(0, 1.0), (60, 1.0)])],
    ));
    // Anim B (1100, index 1): keys opacity 0.6 and scaleX 2.0, so
    // BlendState1D RESET (use_first_as_baseline = true) captures box 100's
    // authored opacity 1.0 and seeds BlendAccumulator with 1.0 on every apply.
    setup.extend(delayed_double_tracks(
        1100,
        60,
        None,
        &[
            (OPACITY, &[(0, 0.6), (60, 0.6)]),
            (scale_x_key, &[(0, 2.0), (60, 2.0)]),
        ],
    ));
    // Animator 1500: number input `mix` (index 0, starts at 100.0), layer with
    // Entry -> BlendState1DInput (flags=2 RESET).
    setup.extend([
        part(1500, "StateMachine"),
        part(1501, "StateMachineNumber"),
        set(
            1501,
            "StateMachineComponent",
            "name",
            CommandValue::Text("mix".to_owned()),
        ),
        set(
            1501,
            "StateMachineNumber",
            "value",
            CommandValue::Number(100.0),
        ),
        part(1502, "StateMachineLayer"),
        part(1503, "EntryState"),
        part(1504, "StateTransition"),
        set(
            1504,
            "StateTransition",
            "stateToId",
            CommandValue::Unsigned(1),
        ),
        part(1505, "BlendState1DInput"),
        set(
            1505,
            "BlendState1DInput",
            "inputId",
            CommandValue::Unsigned(0),
        ),
        set(1505, "LayerState", "flags", CommandValue::Unsigned(2)),
        part(1506, "BlendAnimation1D"),
        set(
            1506,
            "BlendAnimation",
            "animationId",
            CommandValue::Id(ObjectRef::Id(1000)),
        ),
        set(1506, "BlendAnimation1D", "value", CommandValue::Number(0.0)),
        part(1507, "BlendAnimation1D"),
        set(
            1507,
            "BlendAnimation",
            "animationId",
            CommandValue::Id(ObjectRef::Id(1100)),
        ),
        set(
            1507,
            "BlendAnimation1D",
            "value",
            CommandValue::Number(100.0),
        ),
    ]);
    // Delayed exit 2000: opacity starts at 0.5s (frame 30: 1.0 -> frame 60: 0.0).
    setup.extend(delayed_double_tracks(
        2000,
        60,
        None,
        &[(OPACITY, &[(30, 1.0), (60, 0.0)])],
    ));
    live.apply(&setup).expect("setup 1D blend animator + exit");

    live.apply(&[play(3000, 1500, &[Some(ObjectRef::Id(100))])])
        .expect("play 1D blend animator");
    live.frame(0.0);
    let obj = live.object(100);
    assert!(
        (opacity(&obj) - 0.6).abs() < 1e-4 && (scale_x(&obj) - 2.0).abs() < 1e-4,
        "at mix=100 expected opacity=0.6, scaleX=2.0, got opacity={} scaleX={}",
        opacity(&obj),
        scale_x(&obj)
    );

    // Start delayed exit on box 100 and move blend input to 50.0.
    live.apply(&[
        fade_out(100, 2000),
        Command::Input {
            motion: 3000,
            input: 1501,
            value: CommandValue::Number(50.0),
        },
    ])
    .expect("start delayed exit and change blend input");

    // During [0, 0.5s): opacity must stay 0.6 (neither reset to 1.0 by
    // AnimationReset::seed nor blended to 0.4), while unowned scaleX moves to 1.5.
    live.frame(0.0);
    assert!(
        (opacity(&obj) - 0.6).abs() < 1e-4,
        "at t=0.0 opacity must stay 0.6 (not reset to 1.0), got {}",
        opacity(&obj)
    );
    assert!(
        (scale_x(&obj) - 1.5).abs() < 1e-3,
        "at t=0.0 unowned scaleX should blend to 1.5, got {}",
        scale_x(&obj)
    );
    live.frame(0.25);
    assert!(
        (opacity(&obj) - 0.6).abs() < 1e-4,
        "at t=0.25 opacity must stay 0.6, got {}",
        opacity(&obj)
    );

    // At t=0.5s: exit applies first keyframe (1.0); at t=0.75s: 0.5; at t=1.0s: drops.
    live.frame(0.25);
    assert!(
        (opacity(&obj) - 1.0).abs() < 1e-4,
        "at t=0.5 opacity should reach 1.0, got {}",
        opacity(&obj)
    );
    live.frame(0.25);
    assert!(
        (opacity(&obj) - 0.5).abs() < 1e-4,
        "at t=0.75 opacity should interpolate to 0.5, got {}",
        opacity(&obj)
    );
    live.frame(0.25);
    assert!(live.instance.command_object(100).is_none());
}

/// UNIV-8247 round 3 (finding 1): overlapping nested exits keying the same
/// descendant property keep ownership refcounted cleanly, and a wide exit
/// targeting many descendants alongside a playing motion holds all delayed
/// properties cleanly in O(1) per lookup.
#[test]
fn overlapping_exits_and_wide_descendant_exit_ownership() {
    let scale_x_key = key("TransformComponent", "scaleX");
    let scale_x = |object: &CoreHandle| {
        CoreRegistry::get_double_handle(object, scale_x_key.into()).expect("scaleX")
    };

    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let mut commands = Vec::new();
    // Outer box 100 holding 40 child boxes (200, 210, ..., 590).
    commands.extend(box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        fixtures::BLUE,
    ));
    let count = 40usize;
    let mut prev_anchor = ObjectRef::Id(103);
    for i in 0..count {
        let id = 200 + (i as CommandId) * 10;
        commands.extend(box_commands(
            id,
            ObjectRef::Id(100),
            Some(prev_anchor),
            fixtures::RED,
        ));
        commands.push(set(
            id,
            "WorldTransformComponent",
            "opacity",
            CommandValue::Number(0.4),
        ));
        prev_anchor = ObjectRef::Id(id);
    }

    // Build a wide playing motion (5000) keying opacity (0.4 -> 1.0) and
    // scaleX (1.0 -> 2.0) on all 40 children, plus a wide delayed exit (6000)
    // keying opacity (0.5s: 1.0 -> 1.0s: 0.0) on children 1..40 (leaving child 0
    // for its own nested inner exit so outer exit does not name an already
    // leaving target).
    let build_wide = |def_id: CommandId,
                      slot_count: usize,
                      opacity_keys: &[(u32, f32)],
                      scale_keys: Option<&[(u32, f32)]>| {
        let mut cmds = vec![
            part(def_id, "LinearAnimation"),
            set(def_id, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
            set(
                def_id,
                "LinearAnimation",
                "duration",
                CommandValue::Unsigned(60),
            ),
            set(
                def_id,
                "LinearAnimation",
                "loopValue",
                CommandValue::Unsigned(0),
            ),
        ];
        let mut next = def_id + 1;
        for slot in 0..slot_count as u32 {
            cmds.extend([
                part(next, "KeyedObject"),
                set(
                    next,
                    "KeyedObject",
                    "objectId",
                    CommandValue::Unsigned(slot),
                ),
            ]);
            next += 1;
            cmds.extend([
                part(next, "KeyedProperty"),
                set(
                    next,
                    "KeyedProperty",
                    "propertyKey",
                    CommandValue::Unsigned(OPACITY.into()),
                ),
            ]);
            next += 1;
            for &(frame, val) in opacity_keys {
                cmds.extend([
                    part(next, "KeyFrameDouble"),
                    set(
                        next,
                        "KeyFrameDouble",
                        "frame",
                        CommandValue::Unsigned(frame),
                    ),
                    set(
                        next,
                        "KeyFrameDouble",
                        "interpolationType",
                        CommandValue::Unsigned(1),
                    ),
                    set(next, "KeyFrameDouble", "value", CommandValue::Number(val)),
                ]);
                next += 1;
            }
            if let Some(scale_keys) = scale_keys {
                cmds.extend([
                    part(next, "KeyedProperty"),
                    set(
                        next,
                        "KeyedProperty",
                        "propertyKey",
                        CommandValue::Unsigned(scale_x_key.into()),
                    ),
                ]);
                next += 1;
                for &(frame, val) in scale_keys {
                    cmds.extend([
                        part(next, "KeyFrameDouble"),
                        set(
                            next,
                            "KeyFrameDouble",
                            "frame",
                            CommandValue::Unsigned(frame),
                        ),
                        set(
                            next,
                            "KeyFrameDouble",
                            "interpolationType",
                            CommandValue::Unsigned(1),
                        ),
                        set(next, "KeyFrameDouble", "value", CommandValue::Number(val)),
                    ]);
                    next += 1;
                }
            }
        }
        cmds
    };

    commands.extend(build_wide(
        5000,
        count,
        &[(0, 0.4), (60, 1.0)],
        Some(&[(0, 1.0), (60, 2.0)]),
    ));
    commands.extend(build_wide(6000, count - 1, &[(30, 1.0), (60, 0.0)], None));
    // Short inner delayed exit (7000) on child 0 (id 200) inside outer box 100.
    commands.extend(delayed_double_tracks(
        7000,
        24,
        None,
        &[(OPACITY, &[(12, 0.8), (24, 0.2)])],
    ));
    live.apply(&commands).expect("setup wide + nested");

    let all_targets: Vec<Option<ObjectRef>> = (0..count)
        .map(|i| Some(ObjectRef::Id(200 + (i as CommandId) * 10)))
        .collect();
    let outer_targets: Vec<Option<ObjectRef>> = (1..count)
        .map(|i| Some(ObjectRef::Id(200 + (i as CommandId) * 10)))
        .collect();
    live.apply(&[play(8000, 5000, &all_targets)])
        .expect("play wide motion");
    live.frame(0.0);

    // Start inner exit on box 200 (0.2s..0.4s) and wide outer exit on box 100 (0.5s..1.0s).
    live.apply(&[fade_out(200, 7000)]).expect("inner leaves");
    live.apply(&[exit(ObjectRef::Id(100), 6000, &outer_targets)])
        .expect("outer leaves");

    // At t=0.1s: both exits are in delay -> all 40 children hold opacity 0.4, scaleX moves to 1.1.
    live.frame(0.1);
    for i in 0..count {
        let child = live.object(200 + (i as CommandId) * 10);
        assert!(
            (opacity(&child) - 0.4).abs() < 1e-4,
            "child {i} at t=0.1 must hold 0.4, got {}",
            opacity(&child)
        );
        assert!(
            (scale_x(&child) - 1.1).abs() < 1e-3,
            "child {i} at t=0.1 scaleX should reach 1.1, got {}",
            scale_x(&child)
        );
    }

    // At t=0.45s: inner exit (200) ended at 0.2 (holds 0.2), other 39 still hold 0.4.
    live.frame(0.35);
    assert!(
        (opacity(&live.object(200)) - 0.2).abs() < 1e-4,
        "child 0 at t=0.45 should hold inner end pose 0.2, got {}",
        opacity(&live.object(200))
    );
    assert!(
        (opacity(&live.object(210)) - 0.4).abs() < 1e-4,
        "child 1 at t=0.45 should still hold 0.4, got {}",
        opacity(&live.object(210))
    );

    // At t=1.05s: outer exit ends and drops outer + all 40 children; owned map drains cleanly.
    live.frame(0.6);
    assert!(!any_leaving(&live));
    assert!(live.instance.command_object(100).is_none());
    assert!(live.instance.command_object(200).is_none());
}
