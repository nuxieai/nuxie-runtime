//! Correctness oracle for incremental derived-list updates (UNIV-8216, UNIV-8207).
//!
//! Applies seeded random batches of creates, moves, drops, and Tree/Value sets
//! to two parallel instances:
//! - (A) applies each batch directly (taking the incremental path when eligible),
//! - (B) applies each batch and runs a full `Artboard::rebuild_derived_lists`.
//!
//! Both sides advance and compare every derived list `rebuild_derived_lists`
//! produces (draw list, linked draw chain, dependency order, per-component
//! dependents, advancing components, property transitions, specialty lists,
//! collapse, visibility, layout bounds, typed child lists, layout ownership),
//! focus traversal order, semantic snapshot, hit/press behavior on a bound
//! state machine, and the canonical draw stream.
use super::*;
use crate::RuntimeStateMachineInstanceHandle;
use crate::css_layout::keys::{DISPLAY, FLEX_DIRECTION, PRESSABLE, VISIBILITY, WIDTH_KIND};
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::{
    focus_data::FocusData,
    generated::{
        component_base::ComponentBase,
        layout::layout_component_style_base::LayoutComponentStyleBase,
        layout_component_base::LayoutComponentBase, semantic::semantic_data_base::SemanticDataBase,
    },
    input::focus_node::FocusNodeRef,
    math::vec2d::Vec2D,
    pointer_button::PointerButton,
    semantic::semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
};
use std::collections::{HashMap, HashSet};

/// Deterministic SplitMix64 PRNG matching `artboard_commands_seating_tests.rs`.
struct SplitRng(u64);

impl SplitRng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn usize(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % upper
    }

    fn chance(&mut self, num: usize, den: usize) -> bool {
        self.usize(den) < num
    }
}

/// Complete derived-state snapshot for one instance, indexed by tree path so
/// two separate instances can be compared by value.
#[derive(Debug, PartialEq)]
struct FullDerivedSnapshot {
    object_order: Vec<String>,
    typed_children: Vec<String>,
    layout_owners: Vec<String>,
    draw_list: Vec<String>,
    linked_draw_chain: Vec<String>,
    dependency_order: Vec<String>,
    dependents: Vec<(String, Vec<String>)>,
    advancing_components: Vec<String>,
    property_transitions: Vec<String>,
    specialty_counts: [usize; 10],
    bitmap_cache: Option<String>,
    collapsed: Vec<String>,
    hidden_in_place: Vec<String>,
    layout_bounds: Vec<String>,
    focus_order: Vec<String>,
    semantic_nodes: Vec<String>,
    hit_component_count: usize,
    stream: String,
}

fn label_of(handle: &CoreHandle, paths: &HashMap<CoreHandle, String>) -> String {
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
}

fn occurrence_label(
    entry: &ComponentOccurrenceHandle,
    paths: &HashMap<CoreHandle, String>,
) -> String {
    match entry {
        ComponentOccurrenceHandle::Authored(handle) => label_of(handle, paths),
        ComponentOccurrenceHandle::PathComposer(composer) => composer.upgrade().map_or_else(
            || "dead composer".to_owned(),
            |composer| {
                format!(
                    "composer of {}",
                    label_of(&PathComposer::shape(&composer.borrow()), paths)
                )
            },
        ),
        ComponentOccurrenceHandle::TextVariationHelper(_) => "text-helper".to_owned(),
    }
}

fn drawable_label(
    drawable: &RuntimeDrawableOccurrence,
    paths: &HashMap<CoreHandle, String>,
) -> String {
    match drawable {
        RuntimeDrawableOccurrence::Authored(handle) => label_of(handle, paths),
        RuntimeDrawableOccurrence::RuntimeProxy(proxy) => {
            let end = if drawable.is_clip_start() {
                " start"
            } else if drawable.is_clip_end() {
                " end"
            } else {
                ""
            };
            format!(
                "proxy of {}{end}",
                label_of(&proxy.borrow().owner_handle(), paths)
            )
        }
    }
}

struct Harness {
    factory: PersistentFactory<RecordingFactory>,
    _file: RuntimeFileHandle,
    instance: RuntimeArtboardInstanceHandle,
    machine: Option<RuntimeStateMachineInstanceHandle>,
    semantics: RuntimeSemanticManagerHandle,
    root: CoreHandle,
}

impl Harness {
    fn load(bytes: &[u8]) -> Self {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import");
        let instance = file.with_file(File::artboard_default).expect("artboard");
        let root = instance.core_handle();
        let machine = instance
            .default_state_machine()
            .or_else(|| instance.state_machine_at(0));
        let semantics = RuntimeSemanticManagerHandle::new(SemanticManager::new());
        instance.build_semantic_tree(Some(semantics.clone()), None);
        if let Some(m) = &machine {
            m.advance_and_apply(0.0);
        } else {
            instance.advance_default(0.0);
        }
        Self {
            factory,
            _file: file,
            instance,
            machine,
            semantics,
            root,
        }
    }

    fn apply(&self, commands: &[Command]) -> Result<BatchApplied, BatchError> {
        self.instance.apply_commands(commands)
    }

    fn force_full_rebuild(&self) {
        assert_eq!(Artboard::rebuild_derived_lists(&self.root), StatusCode::Ok);
        // If a bound state machine is attached, rederive its tree part after
        // the forced full rebuild so both sides reflect the rebuilt lists.
        if let Some(row) = self.root.artboard_dirty_handle() {
            let machines = row.live_bound_machines();
            if !machines.is_empty() {
                let mut sources = Vec::new();
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    sources = if let Some(tree) = artboard.command_tree.as_deref_mut() {
                        machines
                            .iter()
                            .map(|machine| tree.take_machine_sources(machine))
                            .collect()
                    } else {
                        (0..machines.len()).map(|_| None).collect()
                    };
                });
                StateMachineInstance::follow_batch(&machines, &mut sources);
                self.root.with_downcast_mut::<Artboard, _>(|artboard| {
                    if let Some(tree) = artboard.command_tree.as_deref_mut() {
                        for (machine, src) in machines.iter().zip(sources) {
                            tree.put_machine_sources(machine, src);
                        }
                    }
                });
            }
        }
    }

    fn advance(&self, dt: f32) {
        if let Some(m) = &self.machine {
            m.advance_and_apply(dt);
        } else {
            self.instance.advance_default(dt);
        }
    }

    fn draw_stream(&self) -> String {
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.instance.draw(&mut renderer);
        self.factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned()
    }

    fn focus_order(&self, paths: &HashMap<CoreHandle, String>) -> Vec<String> {
        let Some(manager) = self
            .root
            .with_downcast::<Artboard, _>(Artboard::focus_manager)
            .flatten()
        else {
            return Vec::new();
        };
        let mut node_labels: HashMap<
            *const RefCell<crate::mechanical_port::source::input::focus_node::FocusNode>,
            String,
        > = HashMap::new();
        let objects = self
            .root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .unwrap_or_default();
        for object in objects.iter().flatten() {
            if let Some(node) = object
                .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                .flatten()
            {
                node_labels.insert(Rc::as_ptr(&node), label_of(object, paths));
            }
        }
        fn walk(
            nodes: &[FocusNodeRef],
            labels: &HashMap<
                *const RefCell<crate::mechanical_port::source::input::focus_node::FocusNode>,
                String,
            >,
            out: &mut Vec<String>,
        ) {
            for node in nodes {
                let lbl = labels
                    .get(&Rc::as_ptr(node))
                    .cloned()
                    .unwrap_or_else(|| "scope".to_owned());
                out.push(lbl);
                let kids = node.borrow().children().to_vec();
                walk(&kids, labels, out);
            }
        }
        let roots = manager.with_focus_manager(|m| m.root_nodes().to_vec());
        let mut out = Vec::new();
        walk(&roots, &node_labels, &mut out);
        out
    }

    fn semantic_nodes(&self) -> Vec<String> {
        self.semantics.with_semantic_manager_mut(|manager| {
            manager
                .snapshot()
                .iter()
                .map(|node| {
                    format!(
                        "role={} label={:?} bounds=({:.2},{:.2},{:.2},{:.2})",
                        node.role, node.label, node.min_x, node.min_y, node.max_x, node.max_y,
                    )
                })
                .collect()
        })
    }

    fn snapshot(&self) -> FullDerivedSnapshot {
        self.advance(0.0);
        let stream = self.draw_stream();
        let (_, order) = tree_paths(&self.root);
        let paths: HashMap<CoreHandle, String> = order.iter().cloned().collect();
        let lbl = |handle: &CoreHandle| label_of(handle, &paths);

        let object_order = self
            .root
            .with_downcast::<Artboard, _>(Artboard::ordered_objects)
            .unwrap_or_default()
            .iter()
            .map(lbl)
            .collect();

        let mut typed_children = Vec::new();
        let mut layout_owners = Vec::new();
        let mut dependents = Vec::new();
        let mut collapsed = Vec::new();
        let mut hidden_in_place = Vec::new();
        let mut layout_bounds = Vec::new();

        for (handle, path) in &order {
            if let Some((children, component_children)) = handle
                .with(|object| {
                    object.as_container_component().map(|container| {
                        let children: Vec<String> = container.children().iter().map(lbl).collect();
                        let component_children: Vec<String> = container
                            .component_children()
                            .iter()
                            .map(|entry| occurrence_label(entry, &paths))
                            .collect();
                        (children, component_children)
                    })
                })
                .flatten()
            {
                typed_children.push(format!("{path} children: {}", children.join(", ")));
                typed_children.push(format!(
                    "{path} component_children: {}",
                    component_children.join(", ")
                ));
            }
            if let Some(layout_children) =
                handle.with_downcast::<LayoutComponent, _>(LayoutComponent::layout_child_providers)
            {
                let names: Vec<String> = layout_children.iter().map(lbl).collect();
                typed_children.push(format!("{path} layout_children: {}", names.join(", ")));
            }
            if let Some(owner) = handle.with_downcast::<LayoutComponent, _>(|layout| {
                layout
                    .layout_node_key(0)
                    .and_then(|node| node.owner.borrow().clone())
            }) {
                let owner_label = owner.as_ref().map_or_else(|| "none".to_owned(), lbl);
                layout_owners.push(format!("{path} layout_owner: {owner_label}"));
            }
            if handle == &self.root {
                self.root.with_downcast::<Artboard, _>(|artboard| {
                    if let Some(component) = CoreCapabilities::as_component(artboard) {
                        if component.is_collapsed() {
                            collapsed.push(path.clone());
                        }
                        dependents.push((
                            path.clone(),
                            component
                                .dependents()
                                .iter()
                                .map(|entry| occurrence_label(entry, &paths))
                                .collect(),
                        ));
                    }
                });
            } else {
                handle.with(|object| {
                    if let Some(component) = object.as_component() {
                        if component.is_collapsed() {
                            collapsed.push(path.clone());
                        }
                        dependents.push((
                            path.clone(),
                            component
                                .dependents()
                                .iter()
                                .map(|entry| occurrence_label(entry, &paths))
                                .collect(),
                        ));
                    }
                    if let Some(shape) = object.as_shape() {
                        let composer = shape
                            .path_builder()
                            .with_component(|composer| {
                                composer
                                    .dependents()
                                    .iter()
                                    .map(|entry| occurrence_label(entry, &paths))
                                    .collect()
                            })
                            .unwrap_or_default();
                        dependents.push((format!("composer of {path}"), composer));
                    }
                    if let Some(drawable) = object.as_drawable()
                        && drawable.is_hidden_in_place()
                    {
                        hidden_in_place.push(path.clone());
                    }
                    if let Some(layout) = object.as_layout_component() {
                        let b = layout.layout_bounds();
                        layout_bounds.push(format!(
                            "{path} {:.3} {:.3} {:.3} {:.3}",
                            b.min_x,
                            b.min_y,
                            b.width(),
                            b.height()
                        ));
                    }
                });
            }
        }

        let (
            draw_list,
            linked_draw_chain,
            dependency_order,
            advancing_components,
            property_transitions,
            specialty_counts,
            bitmap_cache,
        ) = self
            .root
            .with_downcast::<Artboard, _>(|artboard| {
                let draw_list = artboard
                    .drawables
                    .iter()
                    .map(|d| drawable_label(d, &paths))
                    .collect();
                let mut linked = Vec::new();
                let mut cur = artboard.first_drawable.clone();
                while let Some(d) = cur {
                    linked.push(drawable_label(&d, &paths));
                    cur = d.with(Drawable::next_drawable).flatten();
                }
                let dependency_order = artboard
                    .dependency_order
                    .iter()
                    .map(|entry| occurrence_label(entry, &paths))
                    .collect();
                let advancing_components = artboard
                    .advancing_components
                    .iter()
                    .map(|adv| lbl(adv.owner()))
                    .collect();
                let property_transitions = artboard.property_transitions.iter().map(lbl).collect();
                let specialty_counts = [
                    artboard.nested_artboards.size(),
                    artboard.component_lists.size(),
                    artboard.artboard_hosts.len(),
                    artboard.joysticks.size(),
                    artboard.advancing_components.len(),
                    artboard.host_data_context_consumers.len(),
                    artboard.draw_targets.size(),
                    artboard.clipping_shapes.size(),
                    artboard.layer_masks.size(),
                    artboard.animation_follows.len(),
                ];
                let bitmap_cache = artboard.bitmap_cache.as_ref().map(lbl);
                (
                    draw_list,
                    linked,
                    dependency_order,
                    advancing_components,
                    property_transitions,
                    specialty_counts,
                    bitmap_cache,
                )
            })
            .expect("live artboard");

        let hit_component_count = self
            .machine
            .as_ref()
            .map_or(0, |m| m.with_instance(|inst| inst.hit_components_count()));

        FullDerivedSnapshot {
            object_order,
            typed_children,
            layout_owners,
            draw_list,
            linked_draw_chain,
            dependency_order,
            dependents,
            advancing_components,
            property_transitions,
            specialty_counts,
            bitmap_cache,
            collapsed,
            hidden_in_place,
            layout_bounds,
            focus_order: self.focus_order(&paths),
            semantic_nodes: self.semantic_nodes(),
            hit_component_count,
            stream,
        }
    }
}

fn assert_full_derived_equal(actual: &Harness, expected: &Harness, context: &str) {
    let a = actual.snapshot();
    let b = expected.snapshot();
    assert_eq!(a.object_order, b.object_order, "{context}: object_order");
    assert_eq!(
        a.typed_children, b.typed_children,
        "{context}: typed_children"
    );
    assert_eq!(a.layout_owners, b.layout_owners, "{context}: layout_owners");
    assert_eq!(a.draw_list, b.draw_list, "{context}: draw_list");
    assert_eq!(
        a.linked_draw_chain, b.linked_draw_chain,
        "{context}: linked_draw_chain"
    );
    assert_eq!(
        a.dependency_order, b.dependency_order,
        "{context}: dependency_order"
    );
    assert_eq!(a.dependents, b.dependents, "{context}: dependents");
    assert_eq!(
        a.advancing_components, b.advancing_components,
        "{context}: advancing_components"
    );
    assert_eq!(
        a.property_transitions, b.property_transitions,
        "{context}: property_transitions"
    );
    assert_eq!(
        a.specialty_counts, b.specialty_counts,
        "{context}: specialty_counts"
    );
    assert_eq!(a.bitmap_cache, b.bitmap_cache, "{context}: bitmap_cache");
    assert_eq!(a.collapsed, b.collapsed, "{context}: collapsed");
    assert_eq!(
        a.hidden_in_place, b.hidden_in_place,
        "{context}: hidden_in_place"
    );
    assert_eq!(a.layout_bounds, b.layout_bounds, "{context}: layout_bounds");
    assert_eq!(a.focus_order, b.focus_order, "{context}: focus_order");
    assert_eq!(
        a.semantic_nodes, b.semantic_nodes,
        "{context}: semantic_nodes"
    );
    assert_eq!(
        a.hit_component_count, b.hit_component_count,
        "{context}: hit_component_count"
    );
    assert_eq!(a.stream, b.stream, "{context}: draw stream");
}

struct RichModel {
    bytes: Vec<u8>,
    /// All live LayoutComponent boxes (excluding root artboard).
    boxes: Vec<ObjectRef>,
    /// Boxes that must not be dropped (the 3 top-level containers).
    protected: HashSet<ObjectRef>,
    /// Parent of each live box.
    parents: HashMap<ObjectRef, ObjectRef>,
    /// Direct children of each box (for picking valid `after` anchors).
    children: HashMap<ObjectRef, Vec<ObjectRef>>,
    /// Map from box ref -> its LayoutCssStyle ref (for Tree/Value sets).
    css_of: HashMap<ObjectRef, ObjectRef>,
    /// Map from box ref -> its LayoutComponentStyle ref.
    style_of: HashMap<ObjectRef, ObjectRef>,
}

fn build_rich_preorder_fixture(rng: &mut SplitRng, trailing_css: bool) -> RichModel {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("incremental_oracle")),
            ("width", F(360.0)),
            ("height", F(720.0)),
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
    let mut boxes = Vec::new();
    let mut protected = HashSet::new();
    let mut parents = HashMap::new();
    let mut children: HashMap<ObjectRef, Vec<ObjectRef>> = HashMap::new();
    let mut css_of = HashMap::new();
    let mut style_of = HashMap::new();
    let mut deferred_css: Vec<(u64, f32, f32, bool)> = Vec::new();

    let mut add_box = |b: &mut Vec<u8>,
                       next: &mut u64,
                       parent: u64,
                       name: &str,
                       w: f32,
                       h: f32,
                       color: Option<u32>,
                       pressable: bool,
                       clip: bool,
                       defer_css: bool|
     -> u64 {
        let id = *next;
        let box_ref = ObjectRef::Loaded(id as u32);
        let style_ref = ObjectRef::Loaded((id + 1) as u32);
        obj(
            b,
            "LayoutComponent",
            &[
                ("name", S(name)),
                ("parentId", U(parent)),
                ("styleId", U(id + 1)),
                ("clip", B(clip)),
            ],
        );
        obj(b, "LayoutComponentStyle", &[("parentId", U(id))]);
        *next += 2;
        boxes.push(box_ref);
        let parent_ref = ObjectRef::Loaded(parent as u32);
        parents.insert(box_ref, parent_ref);
        style_of.insert(box_ref, style_ref);
        children.entry(parent_ref).or_default().push(box_ref);
        children.entry(box_ref).or_default().push(style_ref);
        if defer_css {
            deferred_css.push((id, w, h, pressable));
        } else {
            let css_ref = ObjectRef::Loaded(*next as u32);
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
                    ("pressable", U(u64::from(pressable))),
                ],
            );
            *next += 1;
            css_of.insert(box_ref, css_ref);
            children.entry(box_ref).or_default().push(css_ref);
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

    let palette = [
        fixtures::RED,
        fixtures::GREEN,
        fixtures::BLUE,
        fixtures::YELLOW,
    ];
    for c_idx in 0..3 {
        let defer = trailing_css && rng.chance(1, 2);
        let container = add_box(
            &mut b,
            &mut next,
            0,
            &format!("C{c_idx}"),
            320.0,
            140.0,
            None,
            false,
            rng.chance(1, 3),
            defer,
        );
        protected.insert(ObjectRef::Loaded(container as u32));
        let child_count = 2 + rng.usize(3);
        for b_idx in 0..child_count {
            let defer_child = trailing_css && rng.chance(1, 2);
            let color = palette[(c_idx * 3 + b_idx) % palette.len()];
            let child = add_box(
                &mut b,
                &mut next,
                container,
                &format!("B{c_idx}_{b_idx}"),
                48.0,
                24.0,
                Some(color),
                rng.chance(1, 2),
                rng.chance(1, 4),
                defer_child,
            );
            if rng.chance(1, 2) {
                obj(&mut b, "FocusData", &[("parentId", U(child))]);
                next += 1;
            }
            if rng.chance(1, 2) {
                obj(
                    &mut b,
                    "SemanticData",
                    &[
                        ("parentId", U(child)),
                        ("role", U(1)),
                        ("label", S(&format!("Item {c_idx}_{b_idx}"))),
                    ],
                );
                next += 1;
            }
            if rng.chance(1, 3) {
                add_box(
                    &mut b,
                    &mut next,
                    child,
                    &format!("L{c_idx}_{b_idx}"),
                    20.0,
                    12.0,
                    Some(color ^ 0x0022_1133),
                    rng.chance(1, 3),
                    false,
                    trailing_css && rng.chance(1, 2),
                );
            }
        }
    }

    for i in (1..deferred_css.len()).rev() {
        let j = rng.usize(i + 1);
        deferred_css.swap(i, j);
    }
    for (owner, w, h, pressable) in deferred_css {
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
                ("pressable", U(u64::from(pressable))),
            ],
        );
        next += 1;
        let owner_ref = ObjectRef::Loaded(owner as u32);
        css_of.insert(owner_ref, css_ref);
        children.entry(owner_ref).or_default().push(css_ref);
    }

    // Empty state machine so bound machine press/hit derivation runs on batches.
    obj(&mut b, "StateMachine", &[("name", S("sm"))]);
    obj(&mut b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(&mut b, "EntryState", &[]);
    obj(&mut b, "AnyState", &[]);
    obj(&mut b, "ExitState", &[]);

    RichModel {
        bytes: b,
        boxes,
        protected,
        parents,
        children,
        css_of,
        style_of,
    }
}

fn is_within_model(
    parents: &HashMap<ObjectRef, ObjectRef>,
    mut node: ObjectRef,
    ancestor: ObjectRef,
) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(&p) = parents.get(&node) else {
            return false;
        };
        node = p;
    }
}

fn rich_box_commands(
    id: CommandId,
    parent: ObjectRef,
    after: Option<ObjectRef>,
    name: &str,
    color: u32,
    pressable: bool,
    clip: bool,
    with_shape: bool,
    with_focus: bool,
    with_semantics: bool,
    with_transition: bool,
) -> Vec<Command> {
    let mut cmds = box_commands(id, parent, after, color);
    cmds.push(Command::Set {
        object: ObjectRef::Id(id),
        property: ComponentBase::NAME_PROPERTY_KEY,
        value: CommandValue::Text(name.to_owned()),
    });
    if clip {
        cmds.push(Command::Set {
            object: ObjectRef::Id(id),
            property: LayoutComponentBase::CLIP_PROPERTY_KEY,
            value: CommandValue::Bool(true),
        });
    }
    if pressable {
        cmds.push(Command::Set {
            object: ObjectRef::Id(id + 2),
            property: PRESSABLE,
            value: CommandValue::Unsigned(1),
        });
    }
    let mut last_child = id + 3; // Fill
    if with_shape {
        cmds.extend([
            Command::Create {
                id: id + 5,
                kind: kind("Shape"),
                parent: Some(ObjectRef::Id(id)),
                after: Some(ObjectRef::Id(last_child)),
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
                value: CommandValue::Number(14.0),
            },
            Command::Set {
                object: ObjectRef::Id(id + 6),
                property: key("Rectangle", "height"),
                value: CommandValue::Number(14.0),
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
        last_child = id + 5;
    }
    if with_focus {
        cmds.push(Command::Create {
            id: id + 9,
            kind: kind("FocusData"),
            parent: Some(ObjectRef::Id(id)),
            after: Some(ObjectRef::Id(last_child)),
        });
        last_child = id + 9;
    }
    if with_semantics {
        cmds.extend([
            Command::Create {
                id: id + 10,
                kind: kind("SemanticData"),
                parent: Some(ObjectRef::Id(id)),
                after: Some(ObjectRef::Id(last_child)),
            },
            Command::Set {
                object: ObjectRef::Id(id + 10),
                property: SemanticDataBase::ROLE_PROPERTY_KEY,
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(id + 10),
                property: SemanticDataBase::LABEL_PROPERTY_KEY,
                value: CommandValue::Text(format!("Sem {name}")),
            },
        ]);
        last_child = id + 10;
    }
    if with_transition {
        cmds.extend([
            Command::Create {
                id: id + 11,
                kind: kind("PropertyTransition"),
                parent: Some(ObjectRef::Id(id)),
                after: Some(ObjectRef::Id(last_child)),
            },
            Command::Set {
                object: ObjectRef::Id(id + 11),
                property: key("PropertyTransition", "propertyKey"),
                value: CommandValue::Unsigned(u32::from(WIDTH_KIND + 1)),
            },
            Command::Set {
                object: ObjectRef::Id(id + 11),
                property: key("PropertyTransition", "duration"),
                value: CommandValue::Number(0.25),
            },
        ]);
    }
    cmds
}

fn generate_random_batch(
    rng: &mut SplitRng,
    model: &mut RichModel,
    next_id: &mut CommandId,
    case: usize,
    round: usize,
) -> Vec<Command> {
    let mut batch = Vec::new();
    let mut dropped_this_batch: HashSet<ObjectRef> = HashSet::new();

    // 1. Optional Drops (0..=2 non-protected boxes, none inside another).
    let drop_target_count = rng.usize(3);
    for _ in 0..drop_target_count {
        let candidates: Vec<ObjectRef> = model
            .boxes
            .iter()
            .copied()
            .filter(|b| {
                !model.protected.contains(b)
                    && !dropped_this_batch.iter().any(|d| {
                        is_within_model(&model.parents, *b, *d)
                            || is_within_model(&model.parents, *d, *b)
                    })
            })
            .collect();
        if candidates.is_empty() {
            break;
        }
        let victim = candidates[rng.usize(candidates.len())];
        dropped_this_batch.insert(victim);
        batch.push(Command::Drop {
            element: victim,
            exit: None,
        });
    }
    // Remove all boxes at or under dropped roots from model.
    if !dropped_this_batch.is_empty() {
        let gone: HashSet<ObjectRef> = model
            .boxes
            .iter()
            .copied()
            .filter(|b| {
                dropped_this_batch
                    .iter()
                    .any(|d| is_within_model(&model.parents, *b, *d))
            })
            .collect();
        model.boxes.retain(|b| !gone.contains(b));
        for g in &gone {
            if let Some(p) = model.parents.remove(g)
                && let Some(kids) = model.children.get_mut(&p)
            {
                kids.retain(|c| c != g);
            }
            model.children.remove(g);
            model.css_of.remove(g);
            model.style_of.remove(g);
        }
    }

    // 2. Creates (0..=3 boxes under surviving existing boxes).
    let existing_boxes = model.boxes.clone();
    let create_count = rng.usize(4);
    for c in 0..create_count {
        if existing_boxes.is_empty() {
            break;
        }
        let parent = existing_boxes[rng.usize(existing_boxes.len())];
        let anchors = model.children.get(&parent).cloned().unwrap_or_default();
        let after = if anchors.is_empty() || rng.chance(1, 3) {
            None
        } else {
            Some(anchors[rng.usize(anchors.len())])
        };
        let id = *next_id;
        *next_id += 32;
        let color = 0xff00_0000
            | (0x0015_2535u32
                .wrapping_add(((case * 29 + round * 13 + c * 7) as u32).wrapping_mul(0x0004_0309))
                & 0x00ff_ffff);
        batch.extend(rich_box_commands(
            id,
            parent,
            after,
            &format!("n_{case}_{round}_{c}"),
            color,
            rng.chance(1, 2),
            rng.chance(1, 3),
            rng.chance(1, 2),
            rng.chance(1, 2),
            rng.chance(1, 2),
            rng.chance(1, 4),
        ));
        let new_ref = ObjectRef::Id(id);
        let style_ref = ObjectRef::Id(id + 1);
        let css_ref = ObjectRef::Id(id + 2);
        model.parents.insert(new_ref, parent);
        model.children.entry(parent).or_default().push(new_ref);
        model.children.insert(new_ref, vec![style_ref, css_ref]);
        model.style_of.insert(new_ref, style_ref);
        model.css_of.insert(new_ref, css_ref);
        model.boxes.push(new_ref);

        if rng.chance(1, 3) {
            let sub_id = id + 16;
            let sub_after = if rng.chance(1, 2) {
                None
            } else {
                Some(css_ref)
            };
            batch.extend(rich_box_commands(
                sub_id,
                new_ref,
                sub_after,
                &format!("sub_{case}_{round}_{c}"),
                color ^ 0x0020_3040,
                rng.chance(1, 3),
                false,
                false,
                rng.chance(1, 3),
                rng.chance(1, 3),
                false,
            ));
            let sub_ref = ObjectRef::Id(sub_id);
            let sub_style = ObjectRef::Id(sub_id + 1);
            let sub_css = ObjectRef::Id(sub_id + 2);
            model.parents.insert(sub_ref, new_ref);
            model.children.entry(new_ref).or_default().push(sub_ref);
            model.children.insert(sub_ref, vec![sub_style, sub_css]);
            model.style_of.insert(sub_ref, sub_style);
            model.css_of.insert(sub_ref, sub_css);
            model.boxes.push(sub_ref);
        }
    }

    // 3. Moves (0..=4 distinct surviving existing boxes).
    let mut moved_set: HashSet<ObjectRef> = HashSet::new();
    let move_count = rng.usize(5);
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
        let valid_parents: Vec<ObjectRef> = model
            .boxes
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
            .filter(|&c| c != element)
            .collect();
        let after = if anchors.is_empty() || rng.chance(1, 3) {
            None
        } else {
            Some(anchors[rng.usize(anchors.len())])
        };
        if let Some(old_parent) = model.parents.insert(element, target_parent)
            && let Some(old_kids) = model.children.get_mut(&old_parent)
        {
            old_kids.retain(|&c| c != element);
        }
        model
            .children
            .entry(target_parent)
            .or_default()
            .push(element);
        moved_set.insert(element);
        batch.push(Command::Move {
            id: element,
            parent: target_parent,
            after,
        });
    }

    // 4. Tree-class and Value-class Sets on surviving existing boxes (0..=3).
    let set_count = rng.usize(4);
    for _ in 0..set_count {
        if existing_boxes.is_empty() {
            break;
        }
        let target = existing_boxes[rng.usize(existing_boxes.len())];
        match rng.usize(6) {
            0 => {
                // Tree set: LayoutComponent::clip
                batch.push(Command::Set {
                    object: target,
                    property: LayoutComponentBase::CLIP_PROPERTY_KEY,
                    value: CommandValue::Bool(rng.chance(1, 2)),
                });
            }
            1 => {
                // Tree set: LayoutCssStyle::pressable
                if let Some(&css) = model.css_of.get(&target) {
                    batch.push(Command::Set {
                        object: css,
                        property: PRESSABLE,
                        value: CommandValue::Unsigned(u32::from(rng.chance(1, 2))),
                    });
                }
            }
            2 => {
                // Tree set: LayoutComponentStyle::animationStyleType
                if let Some(&style) = model.style_of.get(&target) {
                    batch.push(Command::Set {
                        object: style,
                        property: LayoutComponentStyleBase::ANIMATION_STYLE_TYPE_PROPERTY_KEY,
                        value: CommandValue::Unsigned(rng.usize(3) as u32),
                    });
                }
            }
            3 => {
                // Value set: visibility hidden/visible
                if let Some(&css) = model.css_of.get(&target) {
                    batch.push(Command::Set {
                        object: css,
                        property: VISIBILITY,
                        value: CommandValue::Unsigned(u32::from(rng.chance(1, 3))),
                    });
                }
            }
            4 => {
                // Value set: display flex/none
                if let Some(&css) = model.css_of.get(&target) {
                    let display = if rng.chance(1, 4) { 3 } else { 1 };
                    batch.push(Command::Set {
                        object: css,
                        property: DISPLAY,
                        value: CommandValue::Unsigned(display),
                    });
                }
            }
            _ => {
                // Value set: width / flexDirection
                if let Some(&css) = model.css_of.get(&target) {
                    batch.push(Command::Set {
                        object: css,
                        property: FLEX_DIRECTION,
                        value: CommandValue::Unsigned(if rng.chance(1, 2) { 0 } else { 2 }),
                    });
                }
            }
        }
    }

    batch
}

#[test]
fn random_batches_incremental_matches_full_rebuild_on_rich_tree() {
    super::super::artboard_commands::reset_incremental_rebuild_count();
    let mut rng = SplitRng(0x5eed_8216_c0de_f00d);
    let mut total_batches = 0u64;
    for case in 0..200usize {
        let mut model = build_rich_preorder_fixture(&mut rng, false);
        let actual = Harness::load(&model.bytes);
        let expected = Harness::load(&model.bytes);
        let mut next_id: CommandId = 1_000;

        for round in 0..3usize {
            let batch = generate_random_batch(&mut rng, &mut model, &mut next_id, case, round);
            if batch.is_empty() {
                continue;
            }
            total_batches += 1;
            actual
                .apply(&batch)
                .unwrap_or_else(|e| panic!("case {case} round {round}: actual failed: {e:?}"));
            expected
                .apply(&batch)
                .unwrap_or_else(|e| panic!("case {case} round {round}: expected failed: {e:?}"));
            expected.force_full_rebuild();

            assert_full_derived_equal(
                &actual,
                &expected,
                &format!(
                    "rich preorder case {case} round {round} ({} cmds)",
                    batch.len()
                ),
            );
        }
    }
    let inc = super::super::artboard_commands::incremental_rebuild_count();
    assert!(
        inc >= 200,
        "expected incremental path to run on preorder random batches (ran {inc} / {total_batches})"
    );
}

#[test]
fn random_batches_incremental_matches_full_rebuild_with_trailing_css() {
    let mut rng = SplitRng(0x5eed_8207_beef_cafe);
    for case in 0..100usize {
        let mut model = build_rich_preorder_fixture(&mut rng, true);
        let actual = Harness::load(&model.bytes);
        let expected = Harness::load(&model.bytes);
        let mut next_id: CommandId = 1_000;

        for round in 0..3usize {
            let batch = generate_random_batch(&mut rng, &mut model, &mut next_id, case, round);
            if batch.is_empty() {
                continue;
            }
            actual.apply(&batch).unwrap_or_else(|e| {
                panic!("trailing case {case} round {round}: actual failed: {e:?}")
            });
            expected.apply(&batch).unwrap_or_else(|e| {
                panic!("trailing case {case} round {round}: expected failed: {e:?}")
            });
            expected.force_full_rebuild();

            assert_full_derived_equal(
                &actual,
                &expected,
                &format!(
                    "trailing css case {case} round {round} ({} cmds)",
                    batch.len()
                ),
            );
        }
    }
}

#[test]
fn press_interaction_after_incremental_swap_and_create_matches_full_rebuild() {
    let mut rng = SplitRng(0x8216_0001_0002_0003);
    let model = build_rich_preorder_fixture(&mut rng, false);
    let actual = Harness::load(&model.bytes);
    let expected = Harness::load(&model.bytes);

    let container = ObjectRef::Loaded(3);
    let mut next_id: CommandId = 5_000;
    let mut row_ids = Vec::new();
    let mut prev: Option<ObjectRef> = None;
    let mut init_batch = Vec::new();
    for i in 0..5 {
        let id = next_id;
        next_id += 32;
        init_batch.extend(rich_box_commands(
            id,
            container,
            prev,
            &format!("row_{i}"),
            0xff20_4080 + (i as u32) * 0x0010_1010,
            true,
            false,
            true,
            true,
            true,
            false,
        ));
        row_ids.push(id);
        prev = Some(ObjectRef::Id(id));
    }
    actual.apply(&init_batch).expect("init actual");
    expected.apply(&init_batch).expect("init expected");
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "after initial 5 rows");

    // Swap first and last row.
    let swap_batch = vec![
        Command::Move {
            id: ObjectRef::Id(row_ids[4]),
            parent: container,
            after: None,
        },
        Command::Move {
            id: ObjectRef::Id(row_ids[0]),
            parent: container,
            after: Some(ObjectRef::Id(row_ids[3])),
        },
    ];
    actual.apply(&swap_batch).expect("swap actual");
    let before_swap = super::super::artboard_commands::incremental_rebuild_count();
    expected.apply(&swap_batch).expect("swap expected");
    assert!(
        super::super::artboard_commands::incremental_rebuild_count() > before_swap,
        "two-row swap should take the incremental path"
    );
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "after swap");

    // Create +1 row.
    let extra_id = next_id;
    let create_one = rich_box_commands(
        extra_id,
        container,
        Some(ObjectRef::Id(row_ids[0])),
        "row_extra",
        0xffaa_3366,
        true,
        true,
        true,
        true,
        true,
        true,
    );
    let before_create = super::super::artboard_commands::incremental_rebuild_count();
    actual.apply(&create_one).expect("create +1 actual");
    assert!(
        super::super::artboard_commands::incremental_rebuild_count() > before_create,
        "create +1 row should take the incremental path"
    );
    expected.apply(&create_one).expect("create +1 expected");
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "after create +1");

    // Tap the swapped-to-top row and verify both machines report the exact same press.
    let tap_at = actual
        .instance
        .command_object(row_ids[4])
        .expect("row 4")
        .with_downcast::<LayoutComponent, _>(|l| {
            let b = l.layout_bounds();
            let wt = l.base.world_transform();
            wt * Vec2D::new(b.width() * 0.5, b.height() * 0.5)
        })
        .expect("bounds");
    for h in [&actual, &expected] {
        let m = h.machine.as_ref().expect("bound machine");
        m.with_instance_mut(|inst| inst.pointer_down(tap_at, 0, PointerButton::Primary));
        m.advance_and_apply(0.016);
        m.with_instance_mut(|inst| inst.pointer_up(tap_at, 0, PointerButton::Primary));
        m.advance_and_apply(0.016);
    }
    let a_presses = actual
        .machine
        .as_ref()
        .expect("m")
        .with_instance_mut(StateMachineInstance::take_presses);
    let e_presses = expected
        .machine
        .as_ref()
        .expect("m")
        .with_instance_mut(StateMachineInstance::take_presses);
    assert!(
        !a_presses.is_empty(),
        "expected a tap report on swapped row"
    );
    assert_eq!(a_presses, e_presses, "press reports match full rebuild");
}

#[test]
fn non_local_batches_fall_back_to_full_rebuild_and_recover_incremental() {
    use crate::mechanical_port::source::generated::shapes::clipping_shape_base::ClippingShapeBase;

    let mut rng = SplitRng(0x8216_fa11_bac0_0001);
    let model = build_rich_preorder_fixture(&mut rng, false);
    let actual = Harness::load(&model.bytes);
    let expected = Harness::load(&model.bytes);
    let container = ObjectRef::Loaded(3);

    // 1. Eligible batch runs incrementally.
    let inc_before = super::super::artboard_commands::incremental_rebuild_count();
    let row0 = rich_box_commands(
        10_000,
        container,
        None,
        "row0",
        0xff33_6699,
        true,
        false,
        false,
        false,
        false,
        false,
    );
    actual.apply(&row0).expect("row0 actual");
    assert!(
        super::super::artboard_commands::incremental_rebuild_count() > inc_before,
        "eligible batch should run incrementally"
    );
    expected.apply(&row0).expect("row0 expected");
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "initial incremental");

    // 2. Adding a box containing a ClippingShape (non-local kind) falls back to full rebuild.
    let inc_before = super::super::artboard_commands::incremental_rebuild_count();
    let mut add_clip = rich_box_commands(
        10_190,
        container,
        Some(ObjectRef::Id(10_000)),
        "clip_holder",
        0xff88_4422,
        false,
        false,
        true,
        false,
        false,
        false,
    );
    // Attach a ClippingShape inside `10_190` referencing its newly created Shape (`10_195`).
    add_clip.extend([
        Command::Create {
            id: 10_202,
            kind: ClippingShapeBase::TYPE_KEY,
            parent: Some(ObjectRef::Id(10_190)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(10_202),
            property: ClippingShapeBase::SOURCE_ID_PROPERTY_KEY,
            value: CommandValue::Id(ObjectRef::Id(10_195)),
        },
    ]);
    actual.apply(&add_clip).expect("add clip actual");
    assert_eq!(
        super::super::artboard_commands::incremental_rebuild_count(),
        inc_before,
        "adding a ClippingShape must fall back to full rebuild"
    );
    expected.apply(&add_clip).expect("add clip expected");
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "after adding ClippingShape");

    // 3. Adding a new box while ClippingShape is present stays on full rebuild.
    let inc_before = super::super::artboard_commands::incremental_rebuild_count();
    let row_mid = rich_box_commands(
        10_250,
        container,
        Some(ObjectRef::Id(10_000)),
        "row_mid",
        0xff44_77aa,
        true,
        false,
        false,
        false,
        false,
        false,
    );
    actual.apply(&row_mid).expect("row_mid actual");
    assert_eq!(
        super::super::artboard_commands::incremental_rebuild_count(),
        inc_before,
        "batch while ClippingShape is live must stay on full rebuild"
    );
    expected.apply(&row_mid).expect("row_mid expected");
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "while ClippingShape is live");

    // 4. Dropping the box holding the ClippingShape runs full rebuild once,
    //    then the next eligible batch recovers the incremental path.
    let drop_non_local = vec![Command::Drop {
        element: ObjectRef::Id(10_190),
        exit: None,
    }];
    actual
        .apply(&drop_non_local)
        .expect("drop non-local actual");
    expected
        .apply(&drop_non_local)
        .expect("drop non-local expected");
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "after dropping non-local kinds");

    let inc_before = super::super::artboard_commands::incremental_rebuild_count();
    let row1 = rich_box_commands(
        10_300,
        container,
        Some(ObjectRef::Id(10_000)),
        "row1",
        0xff66_9933,
        true,
        false,
        false,
        false,
        false,
        false,
    );
    actual.apply(&row1).expect("row1 actual");
    assert!(
        super::super::artboard_commands::incremental_rebuild_count() > inc_before,
        "dropping all non-local kinds should re-enable incremental rebuilds"
    );
    expected.apply(&row1).expect("row1 expected");
    expected.force_full_rebuild();
    assert_full_derived_equal(&actual, &expected, "after recovering incremental path");
}
