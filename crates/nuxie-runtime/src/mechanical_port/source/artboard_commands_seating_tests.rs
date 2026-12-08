//! Correctness tests for batch seating on the create and move paths (UNIV-7604).
//!
//! Each test compares one multi-row batch against applying the same rows or
//! moves one per batch (and, where a file fixture exists, against loading the
//! same final tree from a file). Comparisons check `object_order`, every typed
//! child list (`children`, `component_children`, `layout_children`, paints,
//! paths), and the full two-frame `Snapshot` including the canonical draw
//! stream.
use super::*;
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::generated::component_base::ComponentBase;

/// Label each object in `order_list` by its tree path, kind and component name,
/// so two separate live instances can compare their exact `object_order`.
fn ordered_labels(live: &Live) -> Vec<String> {
    let (_, order) = tree_paths(&live.root);
    let paths: HashMap<CoreHandle, String> = order.into_iter().collect();
    order_list(live)
        .iter()
        .map(|handle| {
            let path = paths
                .get(handle)
                .map_or_else(|| "outside".to_owned(), Clone::clone);
            let name = handle
                .with(|object| {
                    object
                        .as_component()
                        .map(|component| component.name().to_owned())
                })
                .flatten()
                .unwrap_or_default();
            if name.is_empty() {
                format!("{path} {}", kind_name(handle))
            } else {
                format!("{path} {} ({name})", kind_name(handle))
            }
        })
        .collect()
}

/// Every typed child list on every object of the tree, by tree path:
/// `ContainerComponent::children`, `ContainerComponent::component_children`,
/// `LayoutComponent::layout_children`, `ShapePaintContainer::shape_paints`,
/// and `Shape::paths`.
fn typed_child_lists(live: &Live) -> Vec<String> {
    let (_, order) = tree_paths(&live.root);
    let paths: HashMap<CoreHandle, String> = order.iter().cloned().collect();
    let label = |handle: &CoreHandle| {
        let path = paths
            .get(handle)
            .map_or_else(|| "outside".to_owned(), Clone::clone);
        let name = handle
            .with(|object| {
                object
                    .as_component()
                    .map(|component| component.name().to_owned())
            })
            .flatten()
            .unwrap_or_default();
        if name.is_empty() {
            format!("{path} {}", kind_name(handle))
        } else {
            format!("{path} {} ({name})", kind_name(handle))
        }
    };
    let mut lines = Vec::new();
    for (handle, path) in &order {
        if let Some((children, component_children)) = handle
            .with(|object| {
                object.as_container_component().map(|container| {
                    let children: Vec<String> = container.children().iter().map(&label).collect();
                    let component_children: Vec<String> = container
                        .component_children()
                        .iter()
                        .map(|entry| match entry {
                            ComponentOccurrenceHandle::Authored(child) => label(child),
                            ComponentOccurrenceHandle::PathComposer(_) => "composer".to_owned(),
                            ComponentOccurrenceHandle::TextVariationHelper(_) => {
                                "text-helper".to_owned()
                            }
                        })
                        .collect();
                    (children, component_children)
                })
            })
            .flatten()
        {
            lines.push(format!("{path} children: {}", children.join(", ")));
            lines.push(format!(
                "{path} component_children: {}",
                component_children.join(", ")
            ));
        }
        if let Some(layout_children) =
            handle.with_downcast::<LayoutComponent, _>(LayoutComponent::layout_child_providers)
        {
            let names: Vec<String> = layout_children.iter().map(&label).collect();
            lines.push(format!("{path} layout_children: {}", names.join(", ")));
        }
        if let Some(paints) = handle
            .with(|object| {
                object.as_shape_paint_container().map(|container| {
                    container
                        .shape_paints()
                        .iter()
                        .map(&label)
                        .collect::<Vec<_>>()
                })
            })
            .flatten()
        {
            lines.push(format!("{path} paints: {}", paints.join(", ")));
        }
        if let Some(paths_list) = handle
            .with(|object| {
                object
                    .as_shape()
                    .map(|shape| shape.paths().iter().map(&label).collect::<Vec<_>>())
            })
            .flatten()
        {
            lines.push(format!("{path} paths: {}", paths_list.join(", ")));
        }
    }
    lines
}

/// Every layout component's `layout_node_key(0).owner`, by tree path, so a
/// lost or stale layout owner after a batch is caught directly.
fn layout_ownership(live: &Live) -> Vec<String> {
    let (_, order) = tree_paths(&live.root);
    let paths: HashMap<CoreHandle, String> = order.iter().cloned().collect();
    let label = |handle: &CoreHandle| {
        let path = paths
            .get(handle)
            .map_or_else(|| "outside".to_owned(), Clone::clone);
        let name = handle
            .with(|object| {
                object
                    .as_component()
                    .map(|component| component.name().to_owned())
            })
            .flatten()
            .unwrap_or_default();
        if name.is_empty() {
            format!("{path} {}", kind_name(handle))
        } else {
            format!("{path} {} ({name})", kind_name(handle))
        }
    };
    let mut lines = Vec::new();
    for (handle, path) in &order {
        if let Some(owner) = handle.with_downcast::<LayoutComponent, _>(|layout| {
            layout
                .layout_node_key(0)
                .and_then(|node| node.owner.borrow().clone())
        }) {
            let owner_label = owner.as_ref().map_or_else(|| "none".to_owned(), label);
            lines.push(format!("{path} layout_owner: {owner_label}"));
        }
    }
    lines
}

fn assert_equivalent(actual: &Live, expected: &Live, context: &str) {
    assert_eq!(
        ordered_labels(actual),
        ordered_labels(expected),
        "{context}: object_order differs"
    );
    assert_eq!(
        typed_child_lists(actual),
        typed_child_lists(expected),
        "{context}: typed child lists differ"
    );
    assert_eq!(
        layout_ownership(actual),
        layout_ownership(expected),
        "{context}: layout ownership differs"
    );
    assert_eq!(
        first_difference(&actual.snapshots(), &expected.snapshots()),
        None,
        "{context}: snapshots (tree, draw list, frames, draw stream) differ"
    );
}

/// Build a named 40x20 CSS box with style, CSS record, fill, solid color,
/// and an optional shape+rectangle child so each created row has a multi-object
/// subtree (9 objects when `with_shape`, 5 otherwise).
fn named_box_commands(
    id: CommandId,
    parent: ObjectRef,
    after: Option<ObjectRef>,
    name: &str,
    color: u32,
    with_shape: bool,
) -> Vec<Command> {
    let mut commands = box_commands(id, parent, after, color);
    commands.push(Command::Set {
        object: ObjectRef::Id(id),
        property: ComponentBase::NAME_PROPERTY_KEY,
        value: CommandValue::Text(name.to_owned()),
    });
    if with_shape {
        commands.extend([
            Command::Create {
                id: id + 5,
                kind: kind("Shape"),
                parent: Some(ObjectRef::Id(id)),
                after: Some(ObjectRef::Id(id + 3)),
            },
            Command::Create {
                id: id + 6,
                kind: kind("Rectangle"),
                parent: Some(ObjectRef::Id(id + 5)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(id + 6),
                property: key("Rectangle", "width"),
                value: CommandValue::Number(16.0),
            },
            Command::Set {
                object: ObjectRef::Id(id + 6),
                property: key("Rectangle", "height"),
                value: CommandValue::Number(16.0),
            },
            Command::Create {
                id: id + 7,
                kind: kind("Fill"),
                parent: Some(ObjectRef::Id(id + 5)),
                after: Some(ObjectRef::Id(id + 6)),
            },
            Command::Create {
                id: id + 8,
                kind: kind("SolidColor"),
                parent: Some(ObjectRef::Id(id + 7)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(id + 8),
                property: key("SolidColor", "colorValue"),
                value: CommandValue::Color(color ^ 0x0011_2233),
            },
        ]);
    }
    commands
}

/// Build a CSS artboard fixture with three existing flex containers (`parent_a`,
/// `parent_b`, `parent_c`), a long existing subtree (`existing_long`) under
/// `parent_a`, later existing children (`existing_tail`, `b_first`, `b_second`),
/// and trailing CSS records for `parent_a` and `parent_b` written AT THE END of
/// the file (after `parent_c`), so `object_order` is non-monotone relative to
/// tree preorder.
struct TrailingCssFixture {
    bytes: Vec<u8>,
    parent_a: u32,
    existing_long: u32,
    existing_long_inner: u32,
    existing_tail: u32,
    parent_b: u32,
    b_first: u32,
    b_second: u32,
    parent_c: u32,
    trailing_css_a: u32,
    trailing_css_b: u32,
}

fn trailing_css_fixture() -> TrailingCssFixture {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("seating")),
            ("width", F(400.0)),
            ("height", F(800.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    let mut next = 3u64;
    let push_box = |b: &mut Vec<u8>,
                    next: &mut u64,
                    parent: u64,
                    name: &str,
                    w: f32,
                    h: f32,
                    color: Option<u32>,
                    defer_css: bool|
     -> u64 {
        let id = *next;
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        *next += 2;
        if !defer_css {
            obj(
                b,
                "LayoutCssStyle",
                &[
                    ("parentId", U(id)),
                    ("display", U(1)),
                    ("flexDirection", U(2)),
                    ("widthKind", U(1)),
                    ("width", F(w)),
                    ("heightKind", U(1)),
                    ("height", F(h)),
                ],
            );
            *next += 1;
        }
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };

    // parent_a: its LayoutCssStyle is written at the end of the file.
    let parent_a = push_box(&mut b, &mut next, 0, "parent_a", 360.0, 200.0, None, true);

    // existing_long under parent_a: a long contiguous run (box + 4 nested boxes
    // with fills = 25 objects).
    let existing_long = push_box(
        &mut b,
        &mut next,
        parent_a,
        "existing_long",
        300.0,
        40.0,
        Some(fixtures::RED),
        false,
    );
    let mut existing_long_inner = 0;
    for i in 0..4 {
        let inner = push_box(
            &mut b,
            &mut next,
            existing_long,
            &format!("long_inner_{i}"),
            40.0,
            10.0,
            Some(0xff20_4060 + (i as u32) * 0x0010_1010),
            false,
        );
        if i == 1 {
            existing_long_inner = inner;
        }
    }

    // existing_tail: a later sibling of existing_long under parent_a.
    let existing_tail = push_box(
        &mut b,
        &mut next,
        parent_a,
        "existing_tail",
        300.0,
        24.0,
        Some(fixtures::BLUE),
        false,
    );

    // parent_b: its LayoutCssStyle is also written at the end of the file.
    let parent_b = push_box(&mut b, &mut next, 0, "parent_b", 360.0, 200.0, None, true);
    let b_first = push_box(
        &mut b,
        &mut next,
        parent_b,
        "b_first",
        100.0,
        24.0,
        Some(fixtures::GREEN),
        false,
    );
    let b_second = push_box(
        &mut b,
        &mut next,
        parent_b,
        "b_second",
        100.0,
        24.0,
        Some(fixtures::YELLOW),
        false,
    );

    // parent_c: comes after parent_b in file order, BEFORE the trailing CSS
    // records of parent_a and parent_b.
    let parent_c = push_box(&mut b, &mut next, 0, "parent_c", 360.0, 200.0, None, false);

    // Trailing CSS records written at the very end of the file.
    let trailing_css_a = next;
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(parent_a)),
            ("display", U(1)),
            ("flexDirection", U(2)),
            ("widthKind", U(1)),
            ("width", F(360.0)),
        ],
    );
    next += 1;

    let trailing_css_b = next;
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(parent_b)),
            ("display", U(1)),
            ("flexDirection", U(2)),
            ("widthKind", U(1)),
            ("width", F(360.0)),
        ],
    );

    TrailingCssFixture {
        bytes: b,
        parent_a: parent_a as u32,
        existing_long: existing_long as u32,
        existing_long_inner: existing_long_inner as u32,
        existing_tail: existing_tail as u32,
        parent_b: parent_b as u32,
        b_first: b_first as u32,
        b_second: b_second as u32,
        parent_c: parent_c as u32,
        trailing_css_a: trailing_css_a as u32,
        trailing_css_b: trailing_css_b as u32,
    }
}

/// Build a nested-new-parent row whose own children are inserted out of batch
/// order (`after: None` before an earlier new child, `after: Some(earlier)`
/// between earlier new children, plus grandchildren under a reordered child).
fn nested_reordered_row_commands(
    base: CommandId,
    parent: ObjectRef,
    after: Option<ObjectRef>,
    prefix: &str,
) -> Vec<Command> {
    let mut cmds = named_box_commands(base, parent, after, prefix, 0xffaa_5533, false);
    // Child "last" first (base + 10).
    cmds.extend(named_box_commands(
        base + 10,
        ObjectRef::Id(base),
        Some(ObjectRef::Id(base + 3)),
        &format!("{prefix}_last"),
        0xff11_2233,
        false,
    ));
    // Child "first" with `after: None` so it lands before `last` (after style).
    cmds.extend(named_box_commands(
        base + 20,
        ObjectRef::Id(base),
        None,
        &format!("{prefix}_first"),
        0xff44_5566,
        false,
    ));
    // Child "mid" seated after `first` (between `first` and `last`).
    cmds.extend(named_box_commands(
        base + 30,
        ObjectRef::Id(base),
        Some(ObjectRef::Id(base + 20)),
        &format!("{prefix}_mid"),
        0xff77_8899,
        false,
    ));
    // Grandchild under `mid` (descendant of a reordered new child).
    cmds.extend(named_box_commands(
        base + 40,
        ObjectRef::Id(base + 30),
        None,
        &format!("{prefix}_mid_grandchild"),
        0xff99_aa11,
        true,
    ));
    cmds
}

#[test]
fn batch_create_all_placement_cases_matches_one_per_batch() {
    let f = trailing_css_fixture();
    let mut next_id: CommandId = 1_000;
    let mut alloc = |stride: CommandId| {
        let id = next_id;
        next_id += stride;
        id
    };

    // Collect each top-level created subtree as its own command slice so we
    // can apply them all in one batch OR one subtree per batch.
    let mut groups: Vec<Vec<Command>> = Vec::new();

    // 1. Multiple `after: None` creates under parent_a (prepend in reverse).
    let a_head_1 = alloc(16);
    groups.push(named_box_commands(
        a_head_1,
        ObjectRef::Loaded(f.parent_a),
        None,
        "a_head_1",
        0xffc0_1010,
        true,
    ));
    let a_head_2 = alloc(16);
    groups.push(named_box_commands(
        a_head_2,
        ObjectRef::Loaded(f.parent_a),
        None,
        "a_head_2",
        0xffc0_2020,
        false,
    ));

    // 2. Chain of 8 rows with `after: Some(created_sibling)` under parent_a,
    //    plus two rows both citing the same created sibling `chain_ids[2]`.
    let mut chain_ids = Vec::new();
    let mut prev = a_head_1;
    for i in 0..8 {
        let id = alloc(16);
        groups.push(named_box_commands(
            id,
            ObjectRef::Loaded(f.parent_a),
            Some(ObjectRef::Id(prev)),
            &format!("a_chain_{i}"),
            0xff10_3000 + (i as u32) * 0x0010_0020,
            i % 2 == 0,
        ));
        chain_ids.push(id);
        prev = id;
    }
    let a_between_1 = alloc(16);
    groups.push(named_box_commands(
        a_between_1,
        ObjectRef::Loaded(f.parent_a),
        Some(ObjectRef::Id(chain_ids[2])),
        "a_between_1",
        0xff90_1090,
        false,
    ));
    let a_between_2 = alloc(16);
    groups.push(named_box_commands(
        a_between_2,
        ObjectRef::Loaded(f.parent_a),
        Some(ObjectRef::Id(chain_ids[2])),
        "a_between_2",
        0xff90_2090,
        true,
    ));

    // 3. Create after `existing_long` (long existing run) AND create children
    //    inside `existing_long` in both orders (after-sibling before child,
    //    then child before second after-sibling).
    let after_long_1 = alloc(16);
    groups.push(named_box_commands(
        after_long_1,
        ObjectRef::Loaded(f.parent_a),
        Some(ObjectRef::Loaded(f.existing_long)),
        "after_long_1",
        0xff33_aa11,
        true,
    ));
    let inside_long_head = alloc(16);
    groups.push(named_box_commands(
        inside_long_head,
        ObjectRef::Loaded(f.existing_long),
        None,
        "inside_long_head",
        0xff33_aa22,
        false,
    ));
    let inside_long_mid = alloc(16);
    groups.push(named_box_commands(
        inside_long_mid,
        ObjectRef::Loaded(f.existing_long),
        Some(ObjectRef::Loaded(f.existing_long_inner)),
        "inside_long_mid",
        0xff33_aa33,
        false,
    ));
    let after_long_2 = alloc(16);
    groups.push(named_box_commands(
        after_long_2,
        ObjectRef::Loaded(f.parent_a),
        Some(ObjectRef::Loaded(f.existing_long)),
        "after_long_2",
        0xff33_aa44,
        false,
    ));

    // 4. Create under `parent_a` with `after: Some(trailing_css_a)` (must clamp
    //    by `following` before `existing_tail` / `parent_b`), then another row
    //    chained after that new box.
    let after_trailing_a_1 = alloc(16);
    groups.push(named_box_commands(
        after_trailing_a_1,
        ObjectRef::Loaded(f.parent_a),
        Some(ObjectRef::Loaded(f.trailing_css_a)),
        "after_trailing_a_1",
        0xff55_1188,
        true,
    ));
    let after_trailing_a_2 = alloc(16);
    groups.push(named_box_commands(
        after_trailing_a_2,
        ObjectRef::Loaded(f.parent_a),
        Some(ObjectRef::Id(after_trailing_a_1)),
        "after_trailing_a_2",
        0xff55_2288,
        false,
    ));

    // 5. A placeless `KeyFrameInterpolator` in the middle of the batch still
    //    lands at the end of `object_order` (its id rises in command order).
    let interp_id = alloc(4);
    groups.push(vec![Command::Create {
        id: interp_id,
        kind: kind("CubicEaseInterpolator"),
        parent: None,
        after: None,
    }]);

    // 6. Create after `existing_tail` (last box child of parent_a), with nested
    //    new parents whose own children are reordered.
    let nested_a = alloc(64);
    groups.push(nested_reordered_row_commands(
        nested_a,
        ObjectRef::Loaded(f.parent_a),
        Some(ObjectRef::Loaded(f.existing_tail)),
        "nested_a",
    ));

    // 7. Create under `parent_b`: after None, after `b_first`, after created
    //    sibling, after `b_second`, and after `trailing_css_b`.
    let b_head = alloc(16);
    groups.push(named_box_commands(
        b_head,
        ObjectRef::Loaded(f.parent_b),
        None,
        "b_head",
        0xff22_77aa,
        false,
    ));
    let b_mid_1 = alloc(16);
    groups.push(named_box_commands(
        b_mid_1,
        ObjectRef::Loaded(f.parent_b),
        Some(ObjectRef::Loaded(f.b_first)),
        "b_mid_1",
        0xff22_88aa,
        true,
    ));
    let b_mid_2 = alloc(16);
    groups.push(named_box_commands(
        b_mid_2,
        ObjectRef::Loaded(f.parent_b),
        Some(ObjectRef::Id(b_mid_1)),
        "b_mid_2",
        0xff22_99aa,
        false,
    ));
    let b_end = alloc(64);
    groups.push(nested_reordered_row_commands(
        b_end,
        ObjectRef::Loaded(f.parent_b),
        Some(ObjectRef::Loaded(f.b_second)),
        "b_end",
    ));
    let b_after_trailing = alloc(16);
    groups.push(named_box_commands(
        b_after_trailing,
        ObjectRef::Loaded(f.parent_b),
        Some(ObjectRef::Loaded(f.trailing_css_b)),
        "b_after_trailing",
        0xff22_aaaa,
        false,
    ));

    // 8. Create under `parent_c` (which sits BEFORE `trailing_css_a` and
    //    `trailing_css_b` in `object_order`, while both trailing records have
    //    smaller tree positions than `parent_c`): all created rows and chains
    //    must stay before `trailing_css_a`.
    let c_0 = alloc(16);
    groups.push(named_box_commands(
        c_0,
        ObjectRef::Loaded(f.parent_c),
        None,
        "c_0",
        0xff77_3311,
        true,
    ));
    let c_1 = alloc(16);
    groups.push(named_box_commands(
        c_1,
        ObjectRef::Loaded(f.parent_c),
        Some(ObjectRef::Id(c_0)),
        "c_1",
        0xff77_4411,
        false,
    ));
    let c_2 = alloc(16);
    groups.push(named_box_commands(
        c_2,
        ObjectRef::Loaded(f.parent_c),
        Some(ObjectRef::Id(c_1)),
        "c_2",
        0xff77_5511,
        true,
    ));
    let c_head = alloc(16);
    groups.push(named_box_commands(
        c_head,
        ObjectRef::Loaded(f.parent_c),
        None,
        "c_head",
        0xff77_6611,
        false,
    ));

    let single_batch: Vec<Command> = groups.iter().flatten().cloned().collect();

    let batched = Live::load(&f.bytes).expect("batched fixture");
    batched.frame(0.0);
    batched.apply(&single_batch).expect("single batch applies");

    let one_by_one = Live::load(&f.bytes).expect("one-by-one fixture");
    one_by_one.frame(0.0);
    for (i, group) in groups.iter().enumerate() {
        one_by_one
            .apply(group)
            .unwrap_or_else(|err| panic!("group {i} applies: {err:?}"));
    }

    assert_equivalent(&batched, &one_by_one, "batch create all placement cases");
}

/// Build a `.riv` file containing Header, ContainerA (with `rows_a` boxes),
/// ContainerB (with `rows_b` boxes), and Footer. Each row is a 40x20 box with
/// style, CSS record, fill, solid color, and one nested child box.
fn multi_container_rows_riv(rows_a: &[(String, u32)], rows_b: &[(String, u32)]) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("rows_file")),
            ("width", F(320.0)),
            ("height", F(960.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    let mut next = 3u64;
    let push_box = |b: &mut Vec<u8>,
                    next: &mut u64,
                    parent: u64,
                    name: &str,
                    w: f32,
                    h: f32,
                    color: Option<u32>|
     -> u64 {
        let id = *next;
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        obj(
            b,
            "LayoutCssStyle",
            &[
                ("parentId", U(id)),
                ("widthKind", U(1)),
                ("width", F(w)),
                ("heightKind", U(1)),
                ("height", F(h)),
            ],
        );
        *next += 3;
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };

    // Header (slot 3..8).
    let header = push_box(
        &mut b,
        &mut next,
        0,
        "header",
        300.0,
        20.0,
        Some(fixtures::RED),
    );
    assert_eq!(header, 3);

    // ContainerA (slot 8..11).
    let container_a = push_box(&mut b, &mut next, 0, "container_a", 300.0, 400.0, None);
    assert_eq!(container_a, 8);
    for (name, color) in rows_a {
        let row = push_box(
            &mut b,
            &mut next,
            container_a,
            name,
            40.0,
            40.0,
            Some(*color),
        );
        push_box(
            &mut b,
            &mut next,
            row,
            &format!("{name}_child"),
            40.0,
            40.0,
            Some(*color ^ 0x000f_0f0f),
        );
    }

    // ContainerB (slot 11 when rows_a is empty).
    let container_b = push_box(&mut b, &mut next, 0, "container_b", 300.0, 400.0, None);
    for (name, color) in rows_b {
        let row = push_box(
            &mut b,
            &mut next,
            container_b,
            name,
            40.0,
            40.0,
            Some(*color),
        );
        push_box(
            &mut b,
            &mut next,
            row,
            &format!("{name}_child"),
            40.0,
            40.0,
            Some(*color ^ 0x000f_0f0f),
        );
    }

    // Footer.
    push_box(
        &mut b,
        &mut next,
        0,
        "footer",
        300.0,
        20.0,
        Some(fixtures::BLUE),
    );
    b
}

#[test]
fn batch_create_many_rows_matches_one_per_batch_and_loaded_file() {
    let rows_a: Vec<(String, u32)> = (0..20)
        .map(|i| {
            (
                format!("row_a_{i:02}"),
                0xff20_3040 + (i as u32) * 0x0008_0503,
            )
        })
        .collect();
    let rows_b: Vec<(String, u32)> = (0..12)
        .map(|i| {
            (
                format!("row_b_{i:02}"),
                0xff40_2060 + (i as u32) * 0x0005_0902,
            )
        })
        .collect();

    let prelude_bytes = multi_container_rows_riv(&[], &[]);
    let full_file_bytes = multi_container_rows_riv(&rows_a, &rows_b);

    // In prelude: container_a = slot 8 (leading style at slot 9, css at slot 10),
    // container_b = slot 11 (leading style at slot 12, css at slot 13).
    let container_a_ref = ObjectRef::Loaded(8);
    let container_a_css = ObjectRef::Loaded(10);
    let container_b_ref = ObjectRef::Loaded(11);
    let container_b_css = ObjectRef::Loaded(13);

    let mut groups: Vec<Vec<Command>> = Vec::new();
    let mut next_id: CommandId = 500;
    let mut prev_a = container_a_css;
    for (name, color) in &rows_a {
        let id = next_id;
        next_id += 16;
        let mut cmds = named_box_commands(id, container_a_ref, Some(prev_a), name, *color, false);
        cmds.extend(named_box_commands(
            id + 8,
            ObjectRef::Id(id),
            Some(ObjectRef::Id(id + 3)),
            &format!("{name}_child"),
            *color ^ 0x000f_0f0f,
            false,
        ));
        groups.push(cmds);
        prev_a = ObjectRef::Id(id);
    }
    let mut prev_b = container_b_css;
    for (name, color) in &rows_b {
        let id = next_id;
        next_id += 16;
        let mut cmds = named_box_commands(id, container_b_ref, Some(prev_b), name, *color, false);
        cmds.extend(named_box_commands(
            id + 8,
            ObjectRef::Id(id),
            Some(ObjectRef::Id(id + 3)),
            &format!("{name}_child"),
            *color ^ 0x000f_0f0f,
            false,
        ));
        groups.push(cmds);
        prev_b = ObjectRef::Id(id);
    }

    let full_batch: Vec<Command> = groups.iter().flatten().cloned().collect();
    let batched = Live::load(&prelude_bytes).expect("prelude");
    batched.frame(0.0);
    batched.apply(&full_batch).expect("full batch applies");

    let one_by_one = Live::load(&prelude_bytes).expect("prelude");
    one_by_one.frame(0.0);
    for (i, group) in groups.iter().enumerate() {
        one_by_one
            .apply(group)
            .unwrap_or_else(|err| panic!("row {i} applies: {err:?}"));
    }

    let from_file = Live::load(&full_file_bytes).expect("full file");
    from_file.frame(0.0);

    assert_equivalent(&batched, &one_by_one, "batch create vs one per batch");
    assert_equivalent(&batched, &from_file, "batch create vs loaded file");
}

#[test]
fn batch_move_disjoint_many_rows_matches_one_per_batch_and_loaded_file() {
    // 14 rows in container_a, 4 rows in container_b. Each row occupies 10 slots
    // (row + style + css + fill + color + child + style + css + fill + color).
    let rows_a: Vec<(String, u32)> = (0..14)
        .map(|i| (format!("a_{i:02}"), 0xff10_2030 + (i as u32) * 0x000a_0705))
        .collect();
    let rows_b: Vec<(String, u32)> = (0..4)
        .map(|i| (format!("b_{i:02}"), 0xff60_1080 + (i as u32) * 0x0007_0b03))
        .collect();
    let initial_bytes = multi_container_rows_riv(&rows_a, &rows_b);

    let slot_of_a = |i: usize| -> u32 { 11 + (i as u32) * 10 };
    let container_b_slot: u32 = 11 + (rows_a.len() as u32) * 10;
    let slot_of_b = |i: usize| -> u32 { container_b_slot + 3 + (i as u32) * 10 };

    // Reorder a_00..a_09 into reversed order at the end of container_a (after
    // staying rows a_10..a_13? Better: keep a_05 and a_12 staying, move
    // a_09..a_06 to front of a, move a_00..a_03 to container_b around b_01,
    // move a_04 after staying a_05, move a_10 and a_11 after staying a_12).
    let container_a_ref = ObjectRef::Loaded(8);
    let container_a_css = ObjectRef::Loaded(10);
    let container_b_ref = ObjectRef::Loaded(container_b_slot);
    let container_b_css = ObjectRef::Loaded(container_b_slot + 2);

    let moves = vec![
        // Move a_09, a_08, a_07, a_06 to front of container_a (after css).
        move_to(
            ObjectRef::Loaded(slot_of_a(9)),
            container_a_ref,
            Some(container_a_css),
        ),
        move_to(
            ObjectRef::Loaded(slot_of_a(8)),
            container_a_ref,
            Some(ObjectRef::Loaded(slot_of_a(9))),
        ),
        move_to(
            ObjectRef::Loaded(slot_of_a(7)),
            container_a_ref,
            Some(ObjectRef::Loaded(slot_of_a(8))),
        ),
        move_to(
            ObjectRef::Loaded(slot_of_a(6)),
            container_a_ref,
            Some(ObjectRef::Loaded(slot_of_a(7))),
        ),
        // Move a_04 after staying a_05 (long run of 10 objects).
        move_to(
            ObjectRef::Loaded(slot_of_a(4)),
            container_a_ref,
            Some(ObjectRef::Loaded(slot_of_a(5))),
        ),
        // Move a_11 and a_10 after staying a_12.
        move_to(
            ObjectRef::Loaded(slot_of_a(11)),
            container_a_ref,
            Some(ObjectRef::Loaded(slot_of_a(12))),
        ),
        move_to(
            ObjectRef::Loaded(slot_of_a(10)),
            container_a_ref,
            Some(ObjectRef::Loaded(slot_of_a(11))),
        ),
        // Reparent a_00..a_03 into container_b: a_00 at front (after css),
        // a_01 and a_02 after staying b_01, a_03 after staying b_03.
        move_to(
            ObjectRef::Loaded(slot_of_a(0)),
            container_b_ref,
            Some(container_b_css),
        ),
        move_to(
            ObjectRef::Loaded(slot_of_a(1)),
            container_b_ref,
            Some(ObjectRef::Loaded(slot_of_b(1))),
        ),
        move_to(
            ObjectRef::Loaded(slot_of_a(2)),
            container_b_ref,
            Some(ObjectRef::Loaded(slot_of_a(1))),
        ),
        move_to(
            ObjectRef::Loaded(slot_of_a(3)),
            container_b_ref,
            Some(ObjectRef::Loaded(slot_of_b(3))),
        ),
    ];

    // Expected final row lists for the file-loaded reference:
    // container_a: a_09, a_08, a_07, a_06, a_05, a_04, a_12, a_11, a_10, a_13
    // container_b: a_00, b_00, b_01, a_01, a_02, b_02, b_03, a_03
    let final_a: Vec<(String, u32)> = [9, 8, 7, 6, 5, 4, 12, 11, 10, 13]
        .into_iter()
        .map(|i| rows_a[i].clone())
        .collect();
    let final_b: Vec<(String, u32)> = vec![
        rows_a[0].clone(),
        rows_b[0].clone(),
        rows_b[1].clone(),
        rows_a[1].clone(),
        rows_a[2].clone(),
        rows_b[2].clone(),
        rows_b[3].clone(),
        rows_a[3].clone(),
    ];
    let expected_file_bytes = multi_container_rows_riv(&final_a, &final_b);

    let batched = Live::load(&initial_bytes).expect("initial");
    batched.frame(0.0);
    batched.apply(&moves).expect("batch moves apply");

    let one_by_one = Live::load(&initial_bytes).expect("initial");
    one_by_one.frame(0.0);
    for (i, mv) in moves.iter().enumerate() {
        one_by_one
            .apply(std::slice::from_ref(mv))
            .unwrap_or_else(|err| panic!("move {i} applies: {err:?}"));
    }

    let from_file = Live::load(&expected_file_bytes).expect("expected file");
    from_file.frame(0.0);

    assert_equivalent(
        &batched,
        &one_by_one,
        "batch disjoint moves vs one per batch",
    );
    assert_equivalent(&batched, &from_file, "batch disjoint moves vs loaded file");
}

#[test]
fn batch_move_interacting_and_trailing_css_cases_matches_one_per_batch() {
    let f = trailing_css_fixture();

    // Case A: trailing CSS clamping with a later move removing the clamping
    // sibling, plus moving a box after a trailing CSS record, plus moving into
    // `parent_c` (which sits before trailing CSS records).
    let case_a = vec![
        // Move `b_first` under `parent_a` after `trailing_css_a`: `existing_long`
        // / `existing_tail` clamp it before the trailing CSS records.
        move_to(
            ObjectRef::Loaded(f.b_first),
            ObjectRef::Loaded(f.parent_a),
            Some(ObjectRef::Loaded(f.trailing_css_a)),
        ),
        // Then move `existing_tail` away to `parent_c` (after None).
        move_to(
            ObjectRef::Loaded(f.existing_tail),
            ObjectRef::Loaded(f.parent_c),
            None,
        ),
        // Then move `b_second` under `parent_c` after `existing_tail`.
        move_to(
            ObjectRef::Loaded(f.b_second),
            ObjectRef::Loaded(f.parent_c),
            Some(ObjectRef::Loaded(f.existing_tail)),
        ),
    ];

    let batched_a = Live::load(&f.bytes).expect("fixture");
    batched_a.frame(0.0);
    batched_a.apply(&case_a).expect("case A batch");

    let one_a = Live::load(&f.bytes).expect("fixture");
    one_a.frame(0.0);
    for mv in &case_a {
        one_a.apply(std::slice::from_ref(mv)).expect("case A step");
    }
    assert_equivalent(&batched_a, &one_a, "move case A (trailing CSS + clamping)");

    // Case B: nested moves in one batch (parent moved first, then its child
    // moved out to another parent; plus moving a box under a moved parent).
    let case_b = vec![
        move_to(
            ObjectRef::Loaded(f.existing_long),
            ObjectRef::Loaded(f.parent_b),
            Some(ObjectRef::Loaded(f.b_first)),
        ),
        move_to(
            ObjectRef::Loaded(f.existing_long_inner),
            ObjectRef::Loaded(f.parent_c),
            None,
        ),
        move_to(
            ObjectRef::Loaded(f.b_second),
            ObjectRef::Loaded(f.existing_long),
            None,
        ),
    ];
    let batched_b = Live::load(&f.bytes).expect("fixture");
    batched_b.frame(0.0);
    batched_b.apply(&case_b).expect("case B batch");

    let one_b = Live::load(&f.bytes).expect("fixture");
    one_b.frame(0.0);
    for mv in &case_b {
        one_b.apply(std::slice::from_ref(mv)).expect("case B step");
    }
    assert_equivalent(&batched_b, &one_b, "move case B (nested parent-then-child)");

    // Case C: nested moves child-first, plus `after` naming a sibling that
    // moves away later in the same batch.
    let case_c = vec![
        move_to(
            ObjectRef::Loaded(f.existing_long_inner),
            ObjectRef::Loaded(f.parent_b),
            Some(ObjectRef::Loaded(f.b_first)),
        ),
        move_to(
            ObjectRef::Loaded(f.b_first),
            ObjectRef::Loaded(f.parent_c),
            None,
        ),
        move_to(
            ObjectRef::Loaded(f.existing_long),
            ObjectRef::Loaded(f.parent_c),
            Some(ObjectRef::Loaded(f.b_first)),
        ),
    ];
    let batched_c = Live::load(&f.bytes).expect("fixture");
    batched_c.frame(0.0);
    batched_c.apply(&case_c).expect("case C batch");

    let one_c = Live::load(&f.bytes).expect("fixture");
    one_c.frame(0.0);
    for mv in &case_c {
        one_c.apply(std::slice::from_ref(mv)).expect("case C step");
    }
    assert_equivalent(
        &batched_c,
        &one_c,
        "move case C (child-first + after moved away)",
    );
}

/// Finding 1 (P1, UNIV-8209): P=[A], Q=[C, B] with one batch
/// `[Move(A, Q, None), Move(B, P, None)]`. Resyncing P then Q clears B's
/// layout owner after P already took ownership of B, so a child later created
/// under B loses its layout owner chain to the root and is not laid out or
/// drawn.
#[test]
fn p1_cross_parent_swap_preserves_layout_ownership_and_later_child_draw() {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("swap_owner")),
            ("width", F(320.0)),
            ("height", F(320.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    let mut next = 3u64;
    let push_box = |b: &mut Vec<u8>,
                    next: &mut u64,
                    parent: u64,
                    name: &str,
                    w: f32,
                    h: f32,
                    color: Option<u32>|
     -> u64 {
        let id = *next;
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        obj(
            b,
            "LayoutCssStyle",
            &[
                ("parentId", U(id)),
                ("display", U(1)),
                ("flexDirection", U(2)),
                ("widthKind", U(1)),
                ("width", F(w)),
                ("heightKind", U(1)),
                ("height", F(h)),
            ],
        );
        *next += 3;
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };

    let p = push_box(&mut b, &mut next, 0, "P", 280.0, 120.0, None) as u32;
    let a = push_box(
        &mut b,
        &mut next,
        p as u64,
        "A",
        80.0,
        40.0,
        Some(fixtures::RED),
    ) as u32;
    let q = push_box(&mut b, &mut next, 0, "Q", 280.0, 120.0, None) as u32;
    let _c = push_box(
        &mut b,
        &mut next,
        q as u64,
        "C",
        80.0,
        40.0,
        Some(fixtures::GREEN),
    ) as u32;
    let b_box = push_box(
        &mut b,
        &mut next,
        q as u64,
        "B",
        80.0,
        40.0,
        Some(fixtures::BLUE),
    ) as u32;

    let moves = vec![
        move_to(ObjectRef::Loaded(a), ObjectRef::Loaded(q), None),
        move_to(ObjectRef::Loaded(b_box), ObjectRef::Loaded(p), None),
    ];

    let batched = Live::load(&b).expect("batched");
    batched.frame(0.0);
    batched.apply(&moves).expect("batched swap");

    let one_by_one = Live::load(&b).expect("one_by_one");
    one_by_one.frame(0.0);
    for mv in &moves {
        one_by_one
            .apply(std::slice::from_ref(mv))
            .expect("one move");
    }

    assert_equivalent(&batched, &one_by_one, "after cross-parent swap batch");

    // Create a visible child box under B after the swap and verify it lays out
    // and draws identically.
    let child_d = named_box_commands(
        500,
        ObjectRef::Loaded(b_box),
        None,
        "D_under_B",
        fixtures::YELLOW,
        false,
    );
    batched.apply(&child_d).expect("batched create under B");
    one_by_one
        .apply(&child_d)
        .expect("one_by_one create under B");

    assert_equivalent(
        &batched,
        &one_by_one,
        "after creating child D under swapped box B",
    );
}

/// Finding 2 (P2, UNIV-8209): object order `[..., Q, A, P, S, T, CSS(S)]` with
/// `[Move(A, P, Some(S)), Move(T, Q, None)]`. Removing T before computing S's
/// contiguous run glues S to its trailing CSS(S), putting A after CSS(S) in
/// one pass instead of before CSS(S) as one move at a time does.
#[test]
fn p2_move_after_sibling_with_trailing_css_matches_one_per_batch() {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("trailing_run")),
            ("width", F(320.0)),
            ("height", F(320.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    let mut next = 3u64;
    let push_box = |b: &mut Vec<u8>,
                    next: &mut u64,
                    parent: u64,
                    name: &str,
                    w: f32,
                    h: f32,
                    color: Option<u32>,
                    defer_css: bool|
     -> u64 {
        let id = *next;
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        *next += 2;
        if !defer_css {
            obj(
                b,
                "LayoutCssStyle",
                &[
                    ("parentId", U(id)),
                    ("display", U(1)),
                    ("flexDirection", U(2)),
                    ("widthKind", U(1)),
                    ("width", F(w)),
                    ("heightKind", U(1)),
                    ("height", F(h)),
                ],
            );
            *next += 1;
        }
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(*next)), ("colorValue", Color(color))],
            );
            *next += 2;
        }
        id
    };

    // Order in file: Q, A, P, S, T, CSS(S).
    let q = push_box(&mut b, &mut next, 0, "Q", 280.0, 120.0, None, false) as u32;
    let a = push_box(
        &mut b,
        &mut next,
        q as u64,
        "A",
        40.0,
        40.0,
        Some(fixtures::RED),
        false,
    ) as u32;
    let p = push_box(&mut b, &mut next, 0, "P", 280.0, 120.0, None, false) as u32;
    let s = push_box(
        &mut b,
        &mut next,
        p as u64,
        "S",
        40.0,
        40.0,
        Some(fixtures::GREEN),
        true,
    ) as u32;
    let t = push_box(
        &mut b,
        &mut next,
        p as u64,
        "T",
        40.0,
        40.0,
        Some(fixtures::BLUE),
        false,
    ) as u32;
    // Trailing CSS record for S written after T.
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(s as u64)),
            ("widthKind", U(1)),
            ("width", F(40.0)),
            ("heightKind", U(1)),
            ("height", F(40.0)),
        ],
    );

    let moves = vec![
        move_to(
            ObjectRef::Loaded(a),
            ObjectRef::Loaded(p),
            Some(ObjectRef::Loaded(s)),
        ),
        move_to(ObjectRef::Loaded(t), ObjectRef::Loaded(q), None),
    ];

    let batched = Live::load(&b).expect("batched");
    batched.frame(0.0);
    batched.apply(&moves).expect("batched moves");

    let one_by_one = Live::load(&b).expect("one_by_one");
    one_by_one.frame(0.0);
    for mv in &moves {
        one_by_one
            .apply(std::slice::from_ref(mv))
            .expect("one move");
    }

    assert_equivalent(
        &batched,
        &one_by_one,
        "move after sibling S whose trailing CSS sits past moved T",
    );
}

/// Finding 3 (P2, UNIV-8209): a layout parent's `LayoutComponentStyle` appears
/// twice in `children` and `component_children` (once from `styleId` resolution
/// and once from `parentId`). Batched creates targeting both `after: None`
/// (after the first style occurrence) and `after: Some(style)` (after the
/// second style occurrence) must keep `component_children` in the exact same
/// order as `children` and match one-per-batch creation.
#[test]
fn p2_batched_creates_around_repeated_style_anchor_match_one_per_batch() {
    let f = trailing_css_fixture();
    // In `trailing_css_fixture`, `parent_c` has style at `parent_c + 1` which
    // appears twice in `parent_c.children` and `parent_c.component_children`.
    let parent_c = ObjectRef::Loaded(f.parent_c);
    let style_c = ObjectRef::Loaded(f.parent_c + 1);

    let g1 = named_box_commands(1_000, parent_c, None, "first_none", fixtures::RED, false);
    let g2 = named_box_commands(
        1_010,
        parent_c,
        Some(style_c),
        "after_style_1",
        fixtures::GREEN,
        false,
    );
    let g3 = named_box_commands(
        1_020,
        parent_c,
        Some(style_c),
        "after_style_2",
        fixtures::BLUE,
        false,
    );
    let g4 = named_box_commands(
        1_030,
        parent_c,
        Some(ObjectRef::Id(1_000)),
        "after_first_none",
        fixtures::YELLOW,
        false,
    );
    let groups = [g1, g2, g3, g4];
    let single_batch: Vec<Command> = groups.iter().flatten().cloned().collect();

    let batched = Live::load(&f.bytes).expect("batched");
    batched.frame(0.0);
    batched.apply(&single_batch).expect("single batch");

    let one_by_one = Live::load(&f.bytes).expect("one_by_one");
    one_by_one.frame(0.0);
    for group in &groups {
        one_by_one.apply(group).expect("one group");
    }

    // Both `children` and `component_children` authored entries must match in
    // order on both instances.
    for (label, live) in [("batched", &batched), ("one_by_one", &one_by_one)] {
        let parent = live.loaded(f.parent_c as usize);
        let (children, authored_cc) = parent
            .with(|object| {
                object.as_container_component().map(|container| {
                    let children = container.children().to_vec();
                    let authored_cc: Vec<CoreHandle> = container
                        .component_children()
                        .iter()
                        .filter_map(|entry| match entry {
                            ComponentOccurrenceHandle::Authored(h) => Some(h.clone()),
                            _ => None,
                        })
                        .collect();
                    (children, authored_cc)
                })
            })
            .flatten()
            .expect("container");
        assert_eq!(
            authored_cc, children,
            "{label}: component_children authored order must match children"
        );
    }

    assert_equivalent(
        &batched,
        &one_by_one,
        "batched creates around repeated style anchor",
    );
}

/// Deterministic PRNG for seeded property-style batch tests.
struct SplitRng(u64);

impl SplitRng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn chance(&mut self, num: usize, den: usize) -> bool {
        self.usize(den) < num
    }
}

/// Small randomized tree with layout containers, child boxes, and optional
/// trailing `LayoutCssStyle` records written at the end of the file.
struct RandomTreeFixture {
    bytes: Vec<u8>,
    /// All existing layout boxes (excluding artboard root 0) that can be moved
    /// or serve as parents.
    boxes: Vec<ObjectRef>,
    /// Parent of each node in the model.
    parents: HashMap<ObjectRef, ObjectRef>,
    /// Current direct children of each box (style, css, child boxes) eligible
    /// as `after` anchors.
    children: HashMap<ObjectRef, Vec<ObjectRef>>,
}

fn build_random_tree_fixture(rng: &mut SplitRng) -> RandomTreeFixture {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("rand")),
            ("width", F(360.0)),
            ("height", F(360.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    let mut next = 3u64;
    let mut boxes: Vec<ObjectRef> = Vec::new();
    let mut parents: HashMap<ObjectRef, ObjectRef> = HashMap::new();
    let mut children: HashMap<ObjectRef, Vec<ObjectRef>> = HashMap::new();
    let mut deferred_css: Vec<(u64, f32, f32)> = Vec::new();

    let mut add_box = |b: &mut Vec<u8>,
                       parent: u64,
                       name: &str,
                       w: f32,
                       h: f32,
                       color: Option<u32>,
                       defer_css: bool|
     -> u64 {
        let id = next;
        let box_ref = ObjectRef::Loaded(id as u32);
        let style_ref = ObjectRef::Loaded((id + 1) as u32);
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        next += 2;
        boxes.push(box_ref);
        let parent_ref = ObjectRef::Loaded(parent as u32);
        parents.insert(box_ref, parent_ref);
        children.entry(parent_ref).or_default().push(box_ref);
        children.entry(box_ref).or_default().push(style_ref);
        if defer_css {
            deferred_css.push((id, w, h));
        } else {
            let css_ref = ObjectRef::Loaded(next as u32);
            obj(
                b,
                "LayoutCssStyle",
                &[
                    ("parentId", U(id)),
                    ("display", U(1)),
                    ("flexDirection", U(2)),
                    ("widthKind", U(1)),
                    ("width", F(w)),
                    ("heightKind", U(1)),
                    ("height", F(h)),
                ],
            );
            next += 1;
            children.entry(box_ref).or_default().push(css_ref);
        }
        if let Some(color) = color {
            obj(b, "Fill", &[("parentId", U(id))]);
            obj(
                b,
                "SolidColor",
                &[("parentId", U(next)), ("colorValue", Color(color))],
            );
            next += 2;
        }
        id
    };

    // Create 3 top-level containers under the artboard, each with 1..=3 boxes
    // (some with a nested child box and some with trailing CSS records).
    let palette = [
        fixtures::RED,
        fixtures::GREEN,
        fixtures::BLUE,
        fixtures::YELLOW,
    ];
    for c_idx in 0..3 {
        let defer_container = rng.chance(1, 2);
        let container = add_box(
            &mut b,
            0,
            &format!("C{c_idx}"),
            280.0,
            100.0,
            None,
            defer_container,
        );
        let child_count = 1 + rng.usize(3);
        for b_idx in 0..child_count {
            let defer_child = rng.chance(1, 2);
            let color = palette[(c_idx * 3 + b_idx) % palette.len()];
            let child = add_box(
                &mut b,
                container,
                &format!("B{c_idx}_{b_idx}"),
                40.0,
                20.0,
                Some(color),
                defer_child,
            );
            if rng.chance(1, 3) {
                let defer_leaf = rng.chance(1, 2);
                add_box(
                    &mut b,
                    child,
                    &format!("L{c_idx}_{b_idx}"),
                    16.0,
                    12.0,
                    Some(color ^ 0x0022_1133),
                    defer_leaf,
                );
            }
        }
    }

    // Emit all deferred CSS records at the end of the file in shuffled order.
    for i in (1..deferred_css.len()).rev() {
        let j = rng.usize(i + 1);
        deferred_css.swap(i, j);
    }
    for (owner, w, h) in deferred_css {
        let css_ref = ObjectRef::Loaded(next as u32);
        obj(
            &mut b,
            "LayoutCssStyle",
            &[
                ("parentId", U(owner)),
                ("display", U(1)),
                ("flexDirection", U(2)),
                ("widthKind", U(1)),
                ("width", F(w)),
                ("heightKind", U(1)),
                ("height", F(h)),
            ],
        );
        next += 1;
        children
            .entry(ObjectRef::Loaded(owner as u32))
            .or_default()
            .push(css_ref);
    }

    RandomTreeFixture {
        bytes: b,
        boxes,
        parents,
        children,
    }
}

/// Property-style test (UNIV-8209): apply 250 seeded random batches of creates
/// and moves to small trees with layout parents, trailing CSS records, and
/// varied `after` anchors (none, style, CSS, existing sibling, new sibling),
/// comparing single-batch application against one operation per batch on
/// `object_order`, typed child lists, layout ownership, solved layout, and the
/// canonical draw stream.
#[test]
fn random_create_and_move_batches_match_one_per_batch() {
    let mut rng = SplitRng(0x5eed_8209_cafe_babe);
    let mut made_in_a_new_box_with_a_later_new_sibling = 0usize;
    for case in 0..250usize {
        let mut model = build_random_tree_fixture(&mut rng);
        let existing_boxes = model.boxes.clone();
        let mut all_boxes = model.boxes.clone();
        let mut next_id: CommandId = 1_000;
        let mut ops: Vec<Vec<Command>> = Vec::new();
        let mut moved_boxes: Vec<ObjectRef> = Vec::new();
        let mut moved_set: HashSet<ObjectRef> = HashSet::new();

        let mode = case % 3; // 0: create-only, 1: move-only, 2: create then move
        let create_count = match mode {
            0 => 3 + rng.usize(6),
            1 => 0,
            _ => 2 + rng.usize(4),
        };
        let move_count = match mode {
            0 => 0,
            1 => 2 + rng.usize(6),
            _ => 2 + rng.usize(4),
        };

        // Creates first (matching batch execution order where creates run before
        // moves, so single-batch and one-op-per-batch run in the same order).
        // Each top-level create attaches under an existing layout parent or,
        // half the time once there is one, under a box an earlier create of
        // this case made (and may include nested children under the new box
        // in the same op). In one batch such a parent and its later siblings
        // are new together, so a box made under it must still be seated
        // before those siblings (UNIV-8199).
        for c in 0..create_count {
            let created: Vec<ObjectRef> = all_boxes[existing_boxes.len()..].to_vec();
            let under_created = !created.is_empty() && rng.chance(1, 2);
            let parent = if under_created {
                created[rng.usize(created.len())]
            } else {
                existing_boxes[rng.usize(existing_boxes.len())]
            };
            // Whether the new box goes in a box made in this case that is,
            // or sits in, a made box with a later sibling made in this case.
            let mut held = parent;
            while let Some(&up) = model.parents.get(&held).filter(|_| created.contains(&held)) {
                let siblings = &model.children[&up];
                let at = siblings
                    .iter()
                    .position(|sibling| *sibling == held)
                    .expect("listed in its parent");
                if created.contains(&up)
                    && siblings[at + 1..]
                        .iter()
                        .any(|sibling| created.contains(sibling))
                {
                    made_in_a_new_box_with_a_later_new_sibling += 1;
                    break;
                }
                held = up;
            }
            let anchors = model.children.get(&parent).cloned().unwrap_or_default();
            // In a box made in this case the new box always takes an
            // `after` (with none, a batch seats it after the parent's style
            // and one create per batch seats it before, which no reader of
            // the order list tells apart), and half the time goes last.
            let after = if anchors.is_empty() || (!under_created && rng.chance(1, 3)) {
                None
            } else if under_created && rng.chance(1, 2) {
                anchors.last().copied()
            } else {
                Some(anchors[rng.usize(anchors.len())])
            };
            let id = next_id;
            next_id += 16;
            let color = 0xff00_0000
                | (0x0010_2030u32
                    .wrapping_add(((case * 17 + c * 31) as u32).wrapping_mul(0x0003_0507))
                    & 0x00ff_ffff);
            let with_shape = rng.chance(1, 3);
            let mut cmds = named_box_commands(
                id,
                parent,
                after,
                &format!("new_{case}_{c}"),
                color,
                with_shape,
            );
            let new_ref = ObjectRef::Id(id);
            let new_style = ObjectRef::Id(id + 1);
            let new_css = ObjectRef::Id(id + 2);
            model.parents.insert(new_ref, parent);
            seat_in_model(model.children.entry(parent).or_default(), new_ref, after);
            // Its children in tree order, the fill (and shape) included, so
            // a later create can go last in it.
            let mut new_children = vec![new_style, new_css, ObjectRef::Id(id + 3)];
            if with_shape {
                new_children.push(ObjectRef::Id(id + 5));
            }
            model.children.insert(new_ref, new_children);
            all_boxes.push(new_ref);

            // Sometimes attach a nested child box inside the newly created box.
            if rng.chance(1, 3) {
                let sub_id = id + 10;
                let sub_after = if rng.chance(1, 2) {
                    None
                } else {
                    Some(new_css)
                };
                cmds.extend(named_box_commands(
                    sub_id,
                    new_ref,
                    sub_after,
                    &format!("sub_{case}_{c}"),
                    color ^ 0x0011_3355,
                    false,
                ));
                let sub_ref = ObjectRef::Id(sub_id);
                model.parents.insert(sub_ref, new_ref);
                seat_in_model(
                    model.children.entry(new_ref).or_default(),
                    sub_ref,
                    sub_after,
                );
                model.children.insert(
                    sub_ref,
                    vec![ObjectRef::Id(sub_id + 1), ObjectRef::Id(sub_id + 2)],
                );
                all_boxes.push(sub_ref);
            }
            ops.push(cmds);
        }

        // Moves of distinct existing boxes to valid layout parents.
        let is_within_model = |parents: &HashMap<ObjectRef, ObjectRef>,
                               mut node: ObjectRef,
                               ancestor: ObjectRef|
         -> bool {
            loop {
                if node == ancestor {
                    return true;
                }
                let Some(&p) = parents.get(&node) else {
                    return false;
                };
                node = p;
            }
        };
        for _ in 0..move_count {
            let candidates: Vec<ObjectRef> = existing_boxes
                .iter()
                .copied()
                .filter(|b| !moved_set.contains(b))
                .collect();
            if candidates.is_empty() {
                break;
            }
            let element = candidates[rng.usize(candidates.len())];
            let valid_parents: Vec<ObjectRef> = all_boxes
                .iter()
                .copied()
                .filter(|&p| !is_within_model(&model.parents, p, element))
                .collect();
            if valid_parents.is_empty() {
                continue;
            }
            let target_parent = valid_parents[rng.usize(valid_parents.len())];
            let anchors: Vec<ObjectRef> = model
                .children
                .get(&target_parent)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|&child| child != element)
                .collect();
            let after = if anchors.is_empty() || rng.chance(1, 3) {
                None
            } else {
                Some(anchors[rng.usize(anchors.len())])
            };
            // Update model parent/children to match the move.
            if let Some(old_parent) = model.parents.insert(element, target_parent)
                && let Some(old_children) = model.children.get_mut(&old_parent)
            {
                old_children.retain(|&c| c != element);
            }
            model
                .children
                .entry(target_parent)
                .or_default()
                .push(element);
            moved_set.insert(element);
            moved_boxes.push(element);
            ops.push(vec![move_to(element, target_parent, after)]);
        }

        let single_batch: Vec<Command> = ops.iter().flatten().cloned().collect();
        let batched = Live::load(&model.bytes).expect("batched");
        batched.frame(0.0);
        batched
            .apply(&single_batch)
            .unwrap_or_else(|err| panic!("case {case}: single batch failed: {err:?}"));

        let one_by_one = Live::load(&model.bytes).expect("one_by_one");
        one_by_one.frame(0.0);
        for (step, op) in ops.iter().enumerate() {
            one_by_one
                .apply(op)
                .unwrap_or_else(|err| panic!("case {case} step {step}: failed: {err:?}"));
        }

        assert_equivalent(
            &batched,
            &one_by_one,
            &format!("random case {case} (mode={mode}, ops={})", ops.len()),
        );

        // On cases with moves, follow up by creating a child under a moved box
        // to verify layout ownership propagates to the root.
        if !moved_boxes.is_empty() && case % 4 == 1 {
            let host = moved_boxes[rng.usize(moved_boxes.len())];
            let follow_up = named_box_commands(
                next_id,
                host,
                None,
                &format!("after_move_{case}"),
                fixtures::YELLOW,
                false,
            );
            batched.apply(&follow_up).expect("batched follow-up");
            one_by_one.apply(&follow_up).expect("one_by_one follow-up");
            assert_equivalent(
                &batched,
                &one_by_one,
                &format!("random case {case} follow-up child under moved box"),
            );
        }
    }
    assert!(
        made_in_a_new_box_with_a_later_new_sibling > 0,
        "no case made a box in a new box with a later new sibling (UNIV-8199)"
    );
}

/// Put `child` among `children` (in tree order) where a create with `after`
/// puts it: right after `after`, or after the leading style with none.
fn seat_in_model(children: &mut Vec<ObjectRef>, child: ObjectRef, after: Option<ObjectRef>) {
    let at = match after {
        Some(after) => {
            children
                .iter()
                .position(|sibling| *sibling == after)
                .expect("an anchor among the children")
                + 1
        }
        None => children.len().min(1),
    };
    children.insert(at, child);
}

// ---- Reading order of a child created under a box with later siblings (UNIV-8199) ----

/// One box of a reading-order scene: its name, the box it sits in (none for
/// the artboard), whether it holds a semantic record labelled with its name,
/// and whether it goes first among its parent's children (a create with no
/// `after`) rather than after its earlier siblings.
#[derive(Clone, Copy)]
struct ReadBox {
    name: &'static str,
    parent: Option<usize>,
    reads: bool,
    first: bool,
}

const fn read_box(name: &'static str, parent: Option<usize>, reads: bool) -> ReadBox {
    ReadBox {
        name,
        parent,
        reads,
        first: false,
    }
}

fn read_box_color(index: usize) -> u32 {
    [
        fixtures::RED,
        fixtures::GREEN,
        fixtures::BLUE,
        fixtures::YELLOW,
    ][index % 4]
}

/// A CSS artboard file holding the boxes of `boxes` that `kept` keeps, each
/// written in tree order: the box and its style, then the boxes that go
/// first in it, then its CSS record, fill, color and semantic record (when
/// it reads), then its other boxes. Answers the file and each kept box's
/// slot.
fn read_scene_file(boxes: &[ReadBox], kept: &[bool]) -> (Vec<u8>, Vec<Option<u32>>) {
    use V::*;
    fn write(
        b: &mut Vec<u8>,
        boxes: &[ReadBox],
        kept: &[bool],
        index: usize,
        parent_slot: u64,
        next: &mut u64,
        slots: &mut [Option<u32>],
    ) {
        let read = &boxes[index];
        let slot = *next;
        slots[index] = Some(slot as u32);
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(read.name)),
                ("parentId", U(parent_slot)),
                ("styleId", U(slot + 1)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(slot))]);
        *next += 2;
        let children: Vec<usize> = (0..boxes.len())
            .filter(|&child| kept[child] && boxes[child].parent == Some(index))
            .collect();
        for &child in children.iter().filter(|&&child| boxes[child].first) {
            write(b, boxes, kept, child, slot, next, slots);
        }
        obj(
            b,
            "LayoutCssStyle",
            &[
                ("parentId", U(slot)),
                ("widthKind", U(1)),
                ("width", F(40.0)),
                ("heightKind", U(1)),
                ("height", F(40.0)),
            ],
        );
        obj(b, "Fill", &[("parentId", U(slot))]);
        obj(
            b,
            "SolidColor",
            &[
                ("parentId", U(*next + 1)),
                ("colorValue", Color(read_box_color(index))),
            ],
        );
        *next += 3;
        if read.reads {
            obj(
                b,
                "SemanticData",
                &[("parentId", U(slot)), ("label", S(read.name))],
            );
            *next += 1;
        }
        for &child in children.iter().filter(|&&child| !boxes[child].first) {
            write(b, boxes, kept, child, slot, next, slots);
        }
    }
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("reading")),
            ("width", F(360.0)),
            ("height", F(360.0)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(2)),
        ],
    ); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2
    let mut next = 3u64;
    let mut slots = vec![None; boxes.len()];
    for index in 0..boxes.len() {
        if kept[index] && boxes[index].parent.is_none() {
            write(&mut b, boxes, kept, index, 0, &mut next, &mut slots);
        }
    }
    (b, slots)
}

/// The labels of the semantic nodes a host reads, in the order it reads
/// them, from a semantic tree built on `live` as it stands.
fn read_aloud(live: &Live) -> Vec<String> {
    let trees = with_trees(live, SemanticTree::Root);
    let manager = trees.semantic.expect("a semantic tree");
    manager.with_semantic_manager_mut(|manager| {
        manager
            .snapshot()
            .iter()
            .map(|node| node.label.clone())
            .collect()
    })
}

/// What reads and draws alike: the order list as far as anything reads it,
/// by tree place, the tree, the draw list, the solved frames and the draw
/// stream. Records nothing reads by order (a box's style) are left out,
/// since where the list puts them depends on how they were made.
fn assert_reads_alike(actual: &Live, expected: &Live, context: &str) {
    assert_eq!(
        order_lists(actual).0,
        order_lists(expected).0,
        "{context}: the order list as read differs"
    );
    let (actual_snapshots, expected_snapshots) = (actual.snapshots(), expected.snapshots());
    for (actual, expected) in actual_snapshots.iter().zip(&expected_snapshots) {
        assert_eq!(actual.tree, expected.tree, "{context}: tree differs");
        assert_eq!(
            actual.draw_list, expected.draw_list,
            "{context}: draw list differs"
        );
        assert_eq!(actual.frames, expected.frames, "{context}: frames differ");
        assert_eq!(
            actual.stream, expected.stream,
            "{context}: draw stream differs"
        );
    }
}

/// What `check_reading_scene` compares a batch with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Compare {
    /// Everything: what reads and draws (`assert_reads_alike`), every
    /// record's place in the order list, the typed child lists, layout
    /// ownership and the whole snapshot, against the file and against one
    /// box per batch.
    Everything,
    /// Only what is read aloud. A box lists its style twice among its
    /// children (from `styleId` and from `parentId`), and with no `after` a
    /// box made in it goes between the two when its parent was there before
    /// the batch, and after both when the batch made the parent, where a
    /// file that writes the box right after the style puts it after both:
    /// its place among its parent's children depends on how it was made.
    ReadAloud,
}

/// Build the reading-order scene `boxes` three ways and compare them: the
/// boxes `made` names are created by command, in that order, on a file
/// holding the others, once in one batch and once one box per batch; and
/// the whole scene is loaded from a file. Each created box goes after its
/// previous sibling box, or after its parent's last record when it has
/// none, or first when it says so. Every one of them must read aloud in
/// tree order, and the batch must compare with the file and with the
/// batches one box each as `compare` says.
fn check_reading_scene(context: &str, boxes: &[ReadBox], made: &[usize], compare: Compare) {
    let kept: Vec<bool> = (0..boxes.len())
        .map(|index| !made.contains(&index))
        .collect();
    let (start, slots) = read_scene_file(boxes, &kept);
    let (whole, _) = read_scene_file(boxes, &vec![true; boxes.len()]);
    // Ids rise in the order the boxes are made, as a batch requires.
    let id_of = |index: usize| {
        let made_at = made
            .iter()
            .position(|&made| made == index)
            .expect("a made box");
        1_000 + 16 * made_at as CommandId
    };
    let reference = |index: usize| match slots[index] {
        Some(slot) => ObjectRef::Loaded(slot),
        None => ObjectRef::Id(id_of(index)),
    };
    // A box's last record before the boxes it holds: its semantic record
    // (written fifth after it), or its fill (third).
    let last_record = |index: usize| {
        let offset: u32 = if boxes[index].reads { 5 } else { 3 };
        match slots[index] {
            Some(slot) => ObjectRef::Loaded(slot + offset),
            None => ObjectRef::Id(id_of(index) + CommandId::from(offset)),
        }
    };
    let after = |index: usize| -> Option<ObjectRef> {
        let read = &boxes[index];
        if read.first {
            return None;
        }
        let earlier = (0..index)
            .rev()
            .find(|&sibling| boxes[sibling].parent == read.parent && !boxes[sibling].first);
        match (earlier, read.parent) {
            (Some(sibling), _) => Some(reference(sibling)),
            (None, Some(parent)) => Some(last_record(parent)),
            // The artboard's last record, its style.
            (None, None) => Some(ObjectRef::Loaded(2)),
        }
    };
    let ops: Vec<Vec<Command>> = made
        .iter()
        .map(|&index| {
            let read = &boxes[index];
            let id = id_of(index);
            let parent = read.parent.map_or(ObjectRef::Loaded(0), reference);
            let mut commands = named_box_commands(
                id,
                parent,
                after(index),
                read.name,
                read_box_color(index),
                false,
            );
            if read.reads {
                commands.extend([
                    Command::Create {
                        id: id + 5,
                        kind: kind("SemanticData"),
                        parent: Some(ObjectRef::Id(id)),
                        after: Some(ObjectRef::Id(id + 3)),
                    },
                    Command::Set {
                        object: ObjectRef::Id(id + 5),
                        property: key("SemanticData", "label"),
                        value: CommandValue::Text(read.name.to_owned()),
                    },
                ]);
            }
            commands
        })
        .collect();

    let batched = Live::load(&start).expect("start file");
    batched.frame(0.0);
    batched
        .apply(&ops.concat())
        .unwrap_or_else(|err| panic!("{context}: the batch fails: {err:?}"));
    let one_by_one = Live::load(&start).expect("start file");
    one_by_one.frame(0.0);
    for (step, op) in ops.iter().enumerate() {
        one_by_one
            .apply(op)
            .unwrap_or_else(|err| panic!("{context}: box {step} fails: {err:?}"));
    }
    let from_file = Live::load(&whole).expect("whole file");
    from_file.frame(0.0);

    // The names of the boxes that read, in tree order.
    let mut in_tree_order = Vec::new();
    let mut stack: Vec<usize> = (0..boxes.len())
        .filter(|&index| boxes[index].parent.is_none())
        .rev()
        .collect();
    while let Some(index) = stack.pop() {
        if boxes[index].reads {
            in_tree_order.push(boxes[index].name.to_owned());
        }
        let (first, rest): (Vec<usize>, Vec<usize>) = (0..boxes.len())
            .filter(|&child| boxes[child].parent == Some(index))
            .partition(|&child| boxes[child].first);
        stack.extend(first.into_iter().chain(rest).rev());
    }
    assert_eq!(
        read_aloud(&from_file),
        in_tree_order,
        "{context}: the file reads aloud in tree order"
    );

    if compare == Compare::Everything {
        assert_reads_alike(&batched, &from_file, &format!("{context}: batch vs file"));
        assert_reads_alike(
            &batched,
            &one_by_one,
            &format!("{context}: batch vs one box per batch"),
        );
        assert_equivalent(&batched, &from_file, &format!("{context}: batch vs file"));
        assert_equivalent(
            &batched,
            &one_by_one,
            &format!("{context}: batch vs one box per batch"),
        );
    }
    assert_eq!(
        read_aloud(&batched),
        in_tree_order,
        "{context}: the batch reads aloud in tree order"
    );
    assert_eq!(
        read_aloud(&one_by_one),
        in_tree_order,
        "{context}: one box per batch reads aloud in tree order"
    );
}

/// UNIV-8199: a box `x` created under a box `s` after `s`'s box `c`, where
/// `s` (which reads nothing, as a stack does) has a later sibling `b` in
/// its parent `p`, is seated in `s`'s run of the order list, before `b`:
/// the same as the file and as one box per batch, and read aloud before
/// `b`. Whether `s`, `c` and `b` were loaded or made earlier in the same
/// batch as `x`.
#[test]
fn a_box_created_in_a_box_with_a_later_sibling_is_seated_before_that_sibling() {
    let boxes = [
        read_box("p", None, true),
        read_box("s", Some(0), false),
        read_box("c", Some(1), true),
        read_box("x", Some(1), true),
        read_box("b", Some(0), true),
    ];
    for (context, made) in [
        ("x made in loaded s", &[3][..]),
        ("all made, x last", &[0, 1, 2, 4, 3]),
        ("s, c and b made, x last", &[1, 2, 4, 3]),
    ] {
        check_reading_scene(context, &boxes, made, Compare::Everything);
    }
}

/// UNIV-8199: the same when `x` is a whole subtree (a placed use of a
/// component with several boxes), made in the same batch after `b`.
#[test]
fn a_subtree_created_in_a_box_with_a_later_sibling_is_seated_before_that_sibling() {
    let boxes = [
        read_box("p", None, true),
        read_box("s", Some(0), false),
        read_box("c", Some(1), true),
        read_box("x", Some(1), true),
        read_box("x1", Some(3), true),
        read_box("x1a", Some(4), true),
        read_box("x2", Some(3), false),
        read_box("x2a", Some(6), true),
        read_box("b", Some(0), true),
    ];
    for (context, made) in [
        ("x made in loaded s", &[3, 4, 5, 6, 7][..]),
        ("all made, x last", &[0, 1, 2, 8, 3, 4, 5, 6, 7]),
        // The subtree's own boxes made after a later sibling of theirs too.
        (
            "all made, x's boxes after b and after x2",
            &[0, 1, 2, 3, 8, 4, 6, 5, 7],
        ),
    ] {
        check_reading_scene(context, &boxes, made, Compare::Everything);
    }
}

/// UNIV-8199: `x` created at the end of `s` (`s` holds no other box), and
/// with no `after`, where `s` is two levels deep with a later sibling at
/// each level: `n1` after `s` in `q`, and `n2` after `q` in `p`.
#[test]
fn a_box_created_at_the_end_of_a_nested_box_is_seated_before_each_later_sibling() {
    let at_end = [
        read_box("p", None, true),
        read_box("q", Some(0), false),
        read_box("s", Some(1), false),
        read_box("x", Some(2), true),
        read_box("n1", Some(1), true),
        read_box("n2", Some(0), true),
    ];
    // No `after`: the box goes first in `s`, right after its style.
    let mut first = at_end;
    first[3].first = true;
    for (context, boxes, made, compare) in [
        ("x made in loaded s", &at_end, &[3][..], Compare::Everything),
        (
            "all made, x last",
            &at_end,
            &[0, 1, 2, 4, 5, 3],
            Compare::Everything,
        ),
        (
            "q, s, n1 and n2 made, x last",
            &at_end,
            &[1, 2, 4, 5, 3],
            Compare::Everything,
        ),
        (
            "no after, x made in loaded s",
            &first,
            &[3],
            Compare::ReadAloud,
        ),
        (
            "no after, all made, x last",
            &first,
            &[0, 1, 2, 4, 5, 3],
            Compare::ReadAloud,
        ),
    ] {
        check_reading_scene(context, boxes, made, compare);
    }
}

/// Helper: position of `handle` in `list`, panicking if missing.
fn pos_in(list: &[CoreHandle], handle: &CoreHandle, label: &str) -> usize {
    list.iter()
        .position(|each| each == handle)
        .unwrap_or_else(|| panic!("{label} missing from list"))
}

/// UNIV-8250 case 1: creating a non-layout `Shape` `H` under new box `A` after
/// `A`'s later sibling `B`, then creating layout box `X` under `A` with
/// `after: H`, must keep `H` before `X` in `A`'s children and `object_order`
/// while still placing `X` (and `H`) before `B`.
#[test]
fn univ_8250_layout_box_after_non_layout_sibling_preserves_after_order_and_precedes_ancestor_sibling()
 {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    live.frame(0.0);

    let mut commands = Vec::new();
    // P under Loaded(3)
    commands.extend(named_box_commands(
        1000,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        "P",
        fixtures::BLUE,
        false,
    ));
    // A under P (after P's fill 1003)
    commands.extend(named_box_commands(
        1100,
        ObjectRef::Id(1000),
        Some(ObjectRef::Id(1003)),
        "A",
        fixtures::RED,
        false,
    ));
    // B under P (after A)
    commands.extend(named_box_commands(
        1200,
        ObjectRef::Id(1000),
        Some(ObjectRef::Id(1100)),
        "B",
        fixtures::YELLOW,
        false,
    ));
    // Non-layout Shape H under A (created after B, after A's fill 1103)
    commands.push(Command::Create {
        id: 1300,
        kind: kind("Shape"),
        parent: Some(ObjectRef::Id(1100)),
        after: Some(ObjectRef::Id(1103)),
    });
    // Layout box X under A with explicit `after: H`
    commands.extend(named_box_commands(
        1400,
        ObjectRef::Id(1100),
        Some(ObjectRef::Id(1300)),
        "X",
        fixtures::RED,
        false,
    ));

    live.apply(&commands).expect("batch succeeds");
    live.frame(0.0);

    let p = live.object(1000);
    let a = live.object(1100);
    let b = live.object(1200);
    let h = live.object(1300);
    let x = live.object(1400);

    let a_children = children_of_handle(&a);
    let p_children = children_of_handle(&p);
    let order = order_list(&live);

    assert!(
        pos_in(&p_children, &a, "A in P") < pos_in(&p_children, &b, "B in P"),
        "A must precede B in P's children"
    );
    assert!(
        pos_in(&a_children, &h, "H in A") < pos_in(&a_children, &x, "X in A"),
        "explicit after: H must keep H before X in A's children"
    );
    assert!(
        pos_in(&order, &p, "P") < pos_in(&order, &a, "A")
            && pos_in(&order, &a, "A") < pos_in(&order, &h, "H")
            && pos_in(&order, &h, "H") < pos_in(&order, &x, "X")
            && pos_in(&order, &x, "X") < pos_in(&order, &b, "B"),
        "object_order must satisfy P < A < H < X < B; got positions P={} A={} H={} X={} B={}",
        pos_in(&order, &p, "P"),
        pos_in(&order, &a, "A"),
        pos_in(&order, &h, "H"),
        pos_in(&order, &x, "X"),
        pos_in(&order, &b, "B"),
    );
}

/// UNIV-8250 end-to-end check for a non-layout `Node` `H` under `A` with a
/// child `Shape` `C` under `H` and a later sibling layout box `X` under `A`
/// with `after: H`: `H` precedes `C` and `X`, `X` precedes `B`, and `A`'s
/// children keep `H` before `X`.
#[test]
fn univ_8250_non_layout_node_with_child_before_layout_sibling_preserves_parent_and_sibling_order() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    live.frame(0.0);

    let mut commands = Vec::new();
    commands.extend(named_box_commands(
        1000,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(16)),
        "P",
        fixtures::BLUE,
        false,
    ));
    commands.extend(named_box_commands(
        1100,
        ObjectRef::Id(1000),
        Some(ObjectRef::Id(1003)),
        "A",
        fixtures::RED,
        false,
    ));
    commands.extend(named_box_commands(
        1200,
        ObjectRef::Id(1000),
        Some(ObjectRef::Id(1100)),
        "B",
        fixtures::YELLOW,
        false,
    ));
    commands.push(Command::Create {
        id: 1300,
        kind: kind("Node"),
        parent: Some(ObjectRef::Id(1100)),
        after: Some(ObjectRef::Id(1103)),
    });
    commands.extend(named_box_commands(
        1400,
        ObjectRef::Id(1100),
        Some(ObjectRef::Id(1300)),
        "X",
        fixtures::RED,
        false,
    ));
    commands.push(Command::Create {
        id: 1500,
        kind: kind("Shape"),
        parent: Some(ObjectRef::Id(1300)),
        after: None,
    });

    live.apply(&commands).expect("batch succeeds");
    live.frame(0.0);

    let a = live.object(1100);
    let b = live.object(1200);
    let h = live.object(1300);
    let x = live.object(1400);
    let c = live.object(1500);
    let a_children = children_of_handle(&a);
    let h_children = children_of_handle(&h);
    let order = order_list(&live);

    assert!(
        pos_in(&a_children, &h, "H in A") < pos_in(&a_children, &x, "X in A"),
        "H must precede X in A's children"
    );
    assert!(h_children.contains(&c), "C must be attached to H");
    assert!(
        pos_in(&order, &a, "A") < pos_in(&order, &h, "H")
            && pos_in(&order, &h, "H") < pos_in(&order, &c, "C")
            && pos_in(&order, &h, "H") < pos_in(&order, &x, "X")
            && pos_in(&order, &x, "X") < pos_in(&order, &b, "B"),
        "object_order must satisfy A < H < X < B and H < C; got A={} H={} C={} X={} B={}",
        pos_in(&order, &a, "A"),
        pos_in(&order, &h, "H"),
        pos_in(&order, &c, "C"),
        pos_in(&order, &x, "X"),
        pos_in(&order, &b, "B"),
    );
}

/// UNIV-8250 case 3: when non-layout `H` sits under `A` after `B` in batch
/// order, inserting layout box `X` under `A` with `after: None` must place `X`
/// before BOTH `H` (in `A`'s children and `object_order`) and `B` (in
/// `object_order`). Tests both when `A`'s style is already `first_child[A]`
/// and when `H` itself is `first_child[A]` (with `A`'s style created later).
#[test]
fn univ_8250_layout_box_with_no_after_before_non_layout_first_child_precedes_ancestor_sibling() {
    for style_first in [true, false] {
        let live = Live::load(&fixtures::flex_row()).expect("flex row");
        live.frame(0.0);

        let mut commands = Vec::new();
        commands.extend(named_box_commands(
            1000,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(16)),
            "P",
            fixtures::BLUE,
            false,
        ));
        // Create A (1100); if style_first, attach A's LayoutComponentStyle (1101) now.
        commands.push(Command::Create {
            id: 1100,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Id(1000)),
            after: Some(ObjectRef::Id(1003)),
        });
        if style_first {
            commands.push(Command::Create {
                id: 1101,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(1100)),
                after: None,
            });
            commands.push(Command::Set {
                object: ObjectRef::Id(1100),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(1101)),
            });
        }
        // B (1200) under P after A.
        commands.extend(named_box_commands(
            1200,
            ObjectRef::Id(1000),
            Some(ObjectRef::Id(1100)),
            "B",
            fixtures::YELLOW,
            false,
        ));
        // Non-layout Shape H (1300) under A, created after B.
        commands.push(Command::Create {
            id: 1300,
            kind: kind("Shape"),
            parent: Some(ObjectRef::Id(1100)),
            after: if style_first {
                Some(ObjectRef::Id(1101))
            } else {
                None
            },
        });
        // Layout box X (1400) under A with `after: None` (goes before H in sib[A]).
        commands.extend(named_box_commands(
            1400,
            ObjectRef::Id(1100),
            None,
            "X",
            fixtures::RED,
            false,
        ));
        if !style_first {
            commands.push(Command::Create {
                id: 1500,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(1100)),
                after: None,
            });
            commands.push(Command::Set {
                object: ObjectRef::Id(1100),
                property: key("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(1500)),
            });
        }

        live.apply(&commands)
            .unwrap_or_else(|err| panic!("style_first={style_first}: batch failed: {err:?}"));
        live.frame(0.0);

        let a = live.object(1100);
        let b = live.object(1200);
        let h = live.object(1300);
        let x = live.object(1400);

        let a_children = children_of_handle(&a);
        let order = order_list(&live);

        assert!(
            pos_in(&a_children, &x, "X in A") < pos_in(&a_children, &h, "H in A"),
            "style_first={style_first}: after: None must place X before H in A's children"
        );
        assert!(
            pos_in(&order, &a, "A") < pos_in(&order, &x, "X")
                && pos_in(&order, &x, "X") < pos_in(&order, &b, "B")
                && pos_in(&order, &x, "X") < pos_in(&order, &h, "H"),
            "style_first={style_first}: object_order must satisfy A < X < B and X < H; got A={} X={} B={} H={}",
            pos_in(&order, &a, "A"),
            pos_in(&order, &x, "X"),
            pos_in(&order, &b, "B"),
            pos_in(&order, &h, "H"),
        );
    }
}
