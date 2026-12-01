//! EXPERIMENT (UNIV-7604). Never merged, never shipped.
//!
//! Question: can a made artboard instance hold a tree that is edited by
//! command (create an object, set a property, insert or remove a child)?
//!
//! Approach under test, the middle size from
//! `TREE-research-F-engine-file-era-constraints.md`: apply a batch of edits
//! to a live instance, then rebuild the derived lists once before the next
//! frame, as upstream's editor build does in `finalizeBatch`. Nothing here
//! keeps a list correct after a single edit.
//!
//! `Artboard::initialize_handle` does two jobs in one pass. This module is
//! that pass cut in two:
//!
//! - `attach` is the "attach once" half: the lifecycle calls
//!   (`on_added_dirty`, `on_added_clean`) for objects that are new, and only
//!   for those. Running them again on an old object would add it to its
//!   parent a second time.
//! - `rebuild_derived` is the "derived lists" half: the special-object
//!   lists, clip registrations, dependency edges, the draw list with its
//!   layout proxies, the dependency order, draw targets and the dense
//!   component graph. It may run any number of times on a live instance.
//!
//! It lives as a child module of `artboard` so it reads the artboard's
//! private lists without widening them. The file-loading path does not call
//! anything here.
use super::*;
use crate::mechanical_port::source::container_component::ContainerComponent;
use std::time::{Duration, Instant};

/// Time spent in each part of one `rebuild_derived`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RebuildTimings {
    /// Nested artboards, lists, hosts, joysticks, advancing components,
    /// data context consumers.
    pub special_lists: Duration,
    /// Reading the order objects are visited in for the draw list.
    pub tree_walk: Duration,
    /// Clearing and registering clips again.
    pub clips: Duration,
    /// `build_dependencies` on each object.
    pub build_dependencies: Duration,
    /// Drawables, foreground swaps, flattened draw rules, layout proxies.
    pub draw_list: Duration,
    /// The topological sort and the graph-order stamps.
    pub dependency_sort: Duration,
    /// Draw target edges and their order.
    pub draw_targets: Duration,
    /// `ComponentGraph::build`.
    pub graph: Duration,
    pub total: Duration,
}

/// Each object in tree order: a parent, then its children in the parent's
/// own child order, depth first. Objects no walk reaches follow in table
/// order. `root_children` is passed in because the root may be borrowed by
/// the caller.
pub fn tree_order(
    root: &CoreHandle,
    root_children: &[CoreHandle],
    objects: &[Option<CoreHandle>],
) -> Vec<CoreHandle> {
    let mut seen = HashSet::with_capacity(objects.len());
    let mut order = Vec::with_capacity(objects.len());
    seen.insert(root.clone());
    order.push(root.clone());
    let mut stack: Vec<CoreHandle> = root_children.iter().rev().cloned().collect();
    while let Some(node) = stack.pop() {
        if !seen.insert(node.clone()) {
            continue;
        }
        let pushed = stack.len();
        node.with(|object| {
            if let Some(container) = object.as_container_component() {
                stack.extend(container.children().iter().rev().cloned());
            }
        });
        let _ = pushed;
        order.push(node);
    }
    for object in objects.iter().flatten() {
        if seen.insert(object.clone()) {
            order.push(object.clone());
        }
    }
    order
}

fn root_children(root: &CoreHandle) -> Vec<CoreHandle> {
    root.with_downcast::<Artboard, _>(|artboard| {
        crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_container_component(artboard)
            .map(|container| container.children().to_vec())
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

fn context_for(root: &CoreHandle) -> RuntimeArtboardObjectContext<'static> {
    let arena = root
        .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
        .expect("a live artboard");
    RuntimeArtboardObjectContext {
        arena,
        root: root.clone(),
        instance: None,
    }
}

/// Command: create. Puts `object` into the instance's arena and object
/// table with `parent` as its parent, and answers its handle and its id
/// (its table position, which never changes afterwards). The object is not
/// attached yet: set its properties, then `attach` the batch.
pub fn append(
    root: &CoreHandle,
    object: Box<dyn crate::mechanical_port::source::core::CoreObject>,
    parent_id: u32,
) -> (CoreHandle, u32) {
    let arena = root
        .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
        .expect("a live artboard");
    let handle = arena.insert_boxed(object);
    assert!(
        crate::mechanical_port::source::generated::core_registry::CoreRegistry::set_uint_handle(
            &handle,
            crate::mechanical_port::source::generated::component_base::ComponentBase::PARENT_ID_PROPERTY_KEY.into(),
            parent_id,
        ),
        "only components can be appended"
    );
    let id = root
        .with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.objects.push(Some(handle.clone()));
            if let Some(order) = artboard.experiment_order.as_mut() {
                order.push(handle.clone());
            }
            artboard.objects.len() as u32 - 1
        })
        .expect("a live artboard");
    (handle, id)
}

/// The "attach once" half of `initialize_handle`, for new objects only, in
/// the order given (parents before children, as a file would list them).
pub fn attach(root: &CoreHandle, added: &[CoreHandle]) -> StatusCode {
    let mut context = context_for(root);
    for object in added {
        let code = object
            .with_mut(|object| object.on_added_dirty(&mut context))
            .unwrap_or(StatusCode::MissingObject);
        if !can_continue(code) {
            return code;
        }
    }
    for object in added {
        crate::source::layout::picture_layout_mode::attached(object.clone());
    }
    for object in added {
        let code = if object.is_type_of(NestedArtboard::TYPE_KEY) {
            NestedArtboard::on_added_clean_occurrence(object, &mut context)
        } else if object.is_type_of(crate::source::shapes::paint::paint_image::PaintImage::TYPE_KEY)
        {
            crate::source::shapes::paint::paint_image::PaintImage::on_added_clean_occurrence(
                object,
                &mut context,
            )
        } else if object.is_type_of(
            crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::TYPE_KEY,
        ) {
            crate::mechanical_port::source::layout::layout_participant::LayoutParticipant::on_added_clean_occurrence(object, &mut context)
        } else {
            object
                .with_mut(|object| object.on_added_clean(&mut context))
                .unwrap_or(StatusCode::MissingObject)
        };
        if !can_continue(code) {
            return code;
        }
    }
    // Seat each new subtree after its previous sibling's.
    for object in added {
        let parent = object
            .with(|object| object.component_parent_handle())
            .flatten();
        if parent.is_some_and(|parent| !added.contains(&parent)) {
            seat(root, object);
        }
    }
    StatusCode::Ok
}

fn children_of(root: &CoreHandle, parent: &CoreHandle) -> Vec<CoreHandle> {
    if parent == root {
        return root_children(root);
    }
    parent
        .with(|object| {
            object
                .as_container_component()
                .map(|container| container.children().to_vec())
        })
        .flatten()
        .unwrap_or_default()
}

fn subtree_of(root: &CoreHandle, object: &CoreHandle) -> HashSet<CoreHandle> {
    let mut found = HashSet::new();
    let mut stack = vec![object.clone()];
    while let Some(node) = stack.pop() {
        if found.insert(node.clone()) {
            stack.extend(children_of(root, &node));
        }
    }
    found
}

/// The order key. An instance nobody edited has none: its order is its
/// object table, exactly as loaded. The first edit copies the table into an
/// explicit list, and from then on a subtree that is inserted or moved is
/// seated as one block right after the last object of its previous
/// sibling's subtree (or right after its parent, when it is the first
/// child). Objects of the loaded file never move relative to each other, so
/// a loaded draw order that is not a tree walk stays as it was.
fn seat(root: &CoreHandle, child: &CoreHandle) {
    let Some(parent) = child
        .with(|object| object.component_parent_handle())
        .flatten()
    else {
        return;
    };
    let moving = subtree_of(root, child);
    let siblings = children_of(root, &parent);
    let previous = siblings
        .iter()
        .position(|sibling| sibling == child)
        .and_then(|at| at.checked_sub(1))
        .map(|at| siblings[at].clone());
    let anchor_set = match &previous {
        Some(previous) => subtree_of(root, previous),
        None => HashSet::from([parent.clone()]),
    };
    root.with_downcast_mut::<Artboard, _>(|artboard| {
        let mut order = artboard
            .experiment_order
            .take()
            .unwrap_or_else(|| artboard.objects.iter().flatten().cloned().collect());
        let (block, mut rest): (Vec<CoreHandle>, Vec<CoreHandle>) =
            order.drain(..).partition(|object| moving.contains(object));
        let after = rest
            .iter()
            .rposition(|object| anchor_set.contains(object))
            .map_or(0, |at| at + 1);
        rest.splice(after..after, block);
        artboard.experiment_order = Some(rest);
    });
}

/// Command: insert at a position. Moves `child`, already attached under
/// `parent`, to `index` among the parent's children. The parent's child
/// list is the order key: nothing else stores a child's position.
pub fn place_child(root: &CoreHandle, parent: &CoreHandle, child: &CoreHandle, index: usize) -> bool {
    let placed = if parent == root {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_container_component_mut(artboard)
                .is_some_and(|container| container.experiment_place_child(child, index))
        })
        .unwrap_or(false)
    } else {
        parent
            .with_mut(|object| {
                object
                    .as_container_component_mut()
                    .is_some_and(|container| container.experiment_place_child(child, index))
            })
            .unwrap_or(false)
    };
    if placed {
        seat(root, child);
    }
    placed
}

/// Layout children are synced from a box's own `on_added_clean`, which
/// covers the box's children, not its parent. A new or removed layout child
/// needs its parent synced again.
pub fn resync_layout_parent(parent: &CoreHandle) {
    crate::mechanical_port::source::layout_component::LayoutComponent::sync_layout_children_occurrence(parent);
}

/// Command: remove. Takes `object` and everything under it out of the
/// instance: out of its parent's children, out of the object table (the
/// slots become `None`, so no other id moves) and out of the arena.
///
/// With `clean_dependents` every remaining component also forgets the
/// removed objects as dependents. Without it they are left in those lists
/// as dead handles, which is the state upstream's comments warn about.
///
/// Limit: the parent must hold `object` only in its plain child list. A
/// path or a paint taken out of a Shape that stays is not handled (the
/// Shape's typed lists would keep it).
pub fn remove_subtree(root: &CoreHandle, object: &CoreHandle, clean_dependents: bool) -> Vec<CoreHandle> {
    let mut subtree = Vec::new();
    let is_container = object
        .with(|object| object.as_container_component().is_some())
        .unwrap_or(false);
    if is_container {
        ContainerComponent::for_all(object, |component| {
            subtree.push(component);
            true
        });
    } else {
        subtree.push(object.clone());
    }
    let parent = object
        .with(|object| object.component_parent_handle())
        .flatten();
    if let Some(parent) = &parent {
        if parent == root {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_container_component_mut(artboard)
                    .map(|container| container.experiment_remove_child(object))
            });
        } else {
            parent.with_mut(|parent| {
                parent
                    .as_container_component_mut()
                    .map(|container| container.experiment_remove_child(object))
            });
        }
    }
    let gone: HashSet<CoreHandle> = subtree.iter().cloned().collect();
    let remaining: Vec<CoreHandle> = root
        .with_downcast_mut::<Artboard, _>(|artboard| {
            if let Some(order) = artboard.experiment_order.as_mut() {
                order.retain(|object| !gone.contains(object));
            }
            for slot in artboard.objects.iter_mut() {
                if slot.as_ref().is_some_and(|object| gone.contains(object)) {
                    *slot = None;
                }
            }
            artboard.objects.iter().flatten().cloned().collect()
        })
        .expect("a live artboard");
    if clean_dependents {
        for removed in &subtree {
            root.with_downcast_mut::<Artboard, _>(|artboard| {
                if let Some(component) = crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_component_mut(artboard) {
                    component.remove_dependent(removed);
                }
            });
        }
        for object in remaining.iter().filter(|object| *object != root) {
            object.with_mut(|object| {
                if let Some(component) = object.as_component_mut() {
                    for removed in &subtree {
                        component.remove_dependent(removed);
                    }
                }
            });
        }
    }
    let arena = root
        .with_downcast::<Artboard, _>(|artboard| artboard.core_arena.clone())
        .expect("a live artboard");
    for removed in &subtree {
        arena.remove(removed);
    }
    if let Some(parent) = parent.filter(|parent| {
        parent
            .with(|object| object.as_layout_component().is_some())
            .unwrap_or(false)
    }) {
        resync_layout_parent(&parent);
    }
    subtree
}

impl Artboard {
    /// `sort_dependencies` without the replay of the source's order. An
    /// edited instance no longer has its source's shape, and a move keeps
    /// the object count, so the length check there would not catch it.
    fn experiment_sort_dependencies(&mut self) {
        let Some(root) = crate::mechanical_port::source::core::CoreObject::core(self).handle()
        else {
            return;
        };
        self.dependency_order.clear();
        let dependents = crate::mechanical_port::source::generated::core_registry::CoreCapabilities::as_component(self)
            .expect("Artboard Component")
            .dependents_snapshot();
        crate::mechanical_port::source::dependency_sorter::DependencySorter::default()
            .sort_with_root_dependents(root.clone().into(), dependents, &mut self.dependency_order);
        for (graph_order, component) in self.dependency_order.clone().into_iter().enumerate() {
            if component.authored() == Some(&root) {
                crate::mechanical_port::source::generated::core_registry::CoreCapabilities::component_set_graph_order(self, graph_order as u32);
                continue;
            }
            component.with_component_mut(|component| {
                component.set_graph_order(graph_order as u32);
            });
        }
        self.dependency_order_recipe.get_mut().reset();
        self.recipe_state.set(RecipeState::Unusable);
        self.dirty_state.collapse_changed();
        self.dirty_state.mark_components_dirty();
    }
}

/// The "derived lists" half of `initialize_handle`, runnable on a live
/// instance. Call once after a batch of edits, before the next advance, with
/// the objects the batch attached. Dependency edges are made for those
/// objects only (see the note at that step).
pub fn rebuild_derived(root: &CoreHandle, added: &[CoreHandle]) -> RebuildTimings {
    rebuild(root, added, true, false)
}

/// As `rebuild_derived`, but `build_dependencies` runs again on every
/// object, as upstream's `finalizeBatch` does after wiping dependents.
/// Panics on an artboard with a Skin or a layout or list constraint.
pub fn rebuild_everything(root: &CoreHandle) -> RebuildTimings {
    rebuild(root, &[], true, true)
}

/// As `rebuild_derived`, but the special-object lists are kept and only
/// `added` is classified into them. Only right after pure appends.
pub fn rebuild_scoped(root: &CoreHandle, added: &[CoreHandle]) -> RebuildTimings {
    rebuild(root, added, false, false)
}

fn rebuild(
    root: &CoreHandle,
    added: &[CoreHandle],
    scan_lists: bool,
    build_everything: bool,
) -> RebuildTimings {
    let started = Instant::now();
    let mut timings = RebuildTimings::default();
    let mut context = context_for(root);
    let table = root
        .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
        .expect("a live artboard");
    let objects: Vec<CoreHandle> = table.iter().flatten().cloned().collect();

    // Special-object lists (initialize_handle's on_added_clean scan, without
    // the lifecycle calls).
    let mark = Instant::now();
    let classify: &[CoreHandle] = if scan_lists { &objects } else { added };
    let keep = !scan_lists;
    let mut nested = Vec::new();
    let mut lists = Vec::new();
    let mut hosts = Vec::new();
    let mut joysticks = Vec::new();
    let mut bitmap_cache = None;
    let mut advancing = Vec::new();
    let mut consumers = Vec::new();
    let mut apply_before = true;
    for object in classify {
        if object.is_type_of(crate::mechanical_port::source::generated::nested_artboard_base::NestedArtboardBase::TYPE_KEY) {
            nested.push(object.clone());
            hosts.push(object.clone());
        } else if object.is_type_of(crate::mechanical_port::source::generated::artboard_component_list_base::ArtboardComponentListBase::TYPE_KEY) {
            lists.push(object.clone());
            hosts.push(object.clone());
        } else if object.is_type_of(crate::source::generated::shapes::paint::paint_image_base::PaintImageBase::TYPE_KEY) {
            if object
                .with_downcast::<crate::source::shapes::paint::paint_image::PaintImage, _>(|paint| paint.source_artboard().is_some())
                .unwrap_or(false)
            {
                hosts.push(object.clone());
            }
        } else if object.is_type_of(crate::mechanical_port::source::generated::joystick_base::JoystickBase::TYPE_KEY) {
            let can_apply_before = object
                .with_downcast_mut::<Joystick, _>(|joystick| {
                    let can_apply = joystick.can_apply_before_update();
                    joystick.add_dependents(&context);
                    can_apply
                })
                .unwrap_or(true);
            apply_before &= can_apply_before;
            joysticks.push(object.clone());
        } else if object.is_type_of(crate::mechanical_port::source::generated::bitmap_cache_base::BitmapCacheBase::TYPE_KEY) {
            bitmap_cache = Some(object.clone());
        }
        if object
            .with(|object| object.is_advancing_component())
            .unwrap_or(false)
        {
            advancing.push(AdvancingComponentHandle::classified(object));
        }
        if let Some(consumer) =
            crate::source::data_bind::host_data_context_consumer::HostDataContextConsumer::from(object)
        {
            consumers.push(consumer);
        }
    }
    root.with_downcast_mut::<Artboard, _>(|artboard| {
        if keep {
            for object in nested {
                artboard.nested_artboards.push_back(object);
            }
            for object in lists {
                artboard.component_lists.push_back(object);
            }
            for object in joysticks {
                artboard.joysticks.push_back(object);
            }
            if !hosts.is_empty() {
                artboard.artboard_hosts = artboard.artboard_hosts.iter().cloned().chain(hosts).collect();
            }
            if !advancing.is_empty() {
                artboard.advancing_components = artboard.advancing_components.iter().cloned().chain(advancing).collect();
            }
            if !consumers.is_empty() {
                artboard.host_data_context_consumers = artboard.host_data_context_consumers.iter().cloned().chain(consumers).collect();
            }
            if bitmap_cache.is_some() {
                artboard.bitmap_cache = bitmap_cache;
            }
            artboard.joysticks_apply_before_update &= apply_before;
        } else {
            artboard.nested_artboards.clear();
            for object in nested {
                artboard.nested_artboards.push_back(object);
            }
            artboard.component_lists.clear();
            for object in lists {
                artboard.component_lists.push_back(object);
            }
            artboard.joysticks.clear();
            for object in joysticks {
                artboard.joysticks.push_back(object);
            }
            artboard.artboard_hosts = hosts.into();
            artboard.advancing_components = advancing.into();
            artboard.host_data_context_consumers = consumers.into();
            artboard.bitmap_cache = bitmap_cache;
            artboard.joysticks_apply_before_update = apply_before;
        }
    });
    timings.special_lists = mark.elapsed();

    // The order objects are visited in for the draw list.
    let mark = Instant::now();
    let ordered = root
        .with_downcast::<Artboard, _>(|artboard| artboard.experiment_order.clone())
        .flatten()
        .unwrap_or_else(|| objects.clone());
    timings.tree_walk = mark.elapsed();

    // Clips registered once, with the drawables then under their parent.
    // Clear and register again against the tree as it is now.
    let mark = Instant::now();
    let clips: Vec<CoreHandle> = objects
        .iter()
        .filter(|object| {
            object
                .with(|object| object.as_clipping_shape().is_some())
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    let had_clips = root
        .with_downcast::<Artboard, _>(|artboard| !artboard.clipping_shapes.empty())
        .unwrap_or(false);
    if had_clips || !clips.is_empty() {
        for object in &objects {
            if object == root {
                continue;
            }
            object.with_mut(|object| {
                if let Some(drawable) = object.as_drawable_mut() {
                    drawable.set_clipping_shapes(&[]);
                }
            });
        }
        for clip in &clips {
            clip.with_mut(|object| {
                if let Some(clip) = object.as_clipping_shape_mut() {
                    clip.experiment_reset_registration();
                    clip.on_added_clean(&mut context);
                }
            });
        }
    }
    timings.clips = mark.elapsed();

    // Dependency edges. This is NOT part of the derived half for every
    // type: `add_dependent` keeps one entry per dependent, but a Skin, a
    // layout constraint and a list constraint assert that their
    // `build_dependencies` runs once. So it belongs to the "attach once"
    // half: it runs for the batch's new objects, plus the one known edge an
    // old object makes for a new one. `rebuild_everything` runs it for all.
    let mark = Instant::now();
    if build_everything {
        for object in &objects {
            object.with_mut(|object| {
                object.component_build_dependencies();
            });
        }
    } else {
        for object in added {
            object.with_mut(|object| {
                object.component_build_dependencies();
            });
        }
        // A Shape's composer depends on each of the Shape's paths, and the
        // Shape makes that edge, not the path.
        let mut shapes = Vec::new();
        for object in added {
            let parent = object
                .with(|object| object.component_parent_handle())
                .flatten();
            if let Some(parent) = parent
                && !added.contains(&parent)
                && !shapes.contains(&parent)
                && parent
                    .with(|object| object.as_shape().is_some())
                    .unwrap_or(false)
            {
                shapes.push(parent);
            }
        }
        for shape in shapes {
            shape.with_mut(|object| {
                object.component_build_dependencies();
            });
        }
    }
    timings.build_dependencies = mark.elapsed();

    // The draw list.
    let mark = Instant::now();
    let mut component_draw_rules = HashMap::<CoreHandle, CoreHandle>::new();
    for object in &objects {
        if object.is_type_of(crate::mechanical_port::source::generated::draw_rules_base::DrawRulesBase::TYPE_KEY) {
            let parent_id = object
                .with_downcast::<DrawRules, _>(|rules| rules.base.parent_id())
                .unwrap_or(u32::MAX);
            if let Some(component) = context.resolve_handle(parent_id) {
                component_draw_rules.insert(component, object.clone());
            }
        }
    }
    let mut drawables = Vec::new();
    let mut clipping_shapes = Vec::new();
    let mut layer_masks = Vec::new();
    for object in ordered {
        let is_drawable = object
            .with(|object| object.as_drawable().is_some())
            .unwrap_or(false);
        if is_drawable && root != &object {
            drawables.push(RuntimeDrawableOccurrence::authored(object.clone()));
            if object.is_type_of(
                crate::mechanical_port::source::generated::foreground_layout_drawable_base::ForegroundLayoutDrawableBase::TYPE_KEY,
            ) {
                let parent = object
                    .with(|object| object.component_parent_handle())
                    .flatten();
                let mut index = drawables.len() - 1;
                while index >= 1 {
                    let swapping = drawables[index - 1].authored_handle();
                    drawables.swap(index - 1, index);
                    if parent == swapping {
                        break;
                    }
                    index -= 1;
                }
            }
            let mut current = Some(object.clone());
            let mut flattened = None;
            if !component_draw_rules.is_empty() {
                while let Some(component) = current {
                    if let Some(rules) = component_draw_rules.get(&component) {
                        flattened = Some(rules.clone());
                        break;
                    }
                    current = component
                        .with(|component| component.component_parent_handle())
                        .flatten();
                }
            }
            object.with_mut(|object| {
                if let Some(drawable) = object.as_drawable_mut() {
                    drawable.flattened_draw_rules = flattened;
                }
            });
        } else if object
            .with(|object| object.as_clipping_shape().is_some())
            .unwrap_or(false)
        {
            clipping_shapes.push(object);
        } else if object.is_type_of(crate::mechanical_port::source::layer_mask::LayerMask::TYPE_KEY)
        {
            layer_masks.push(object);
        }
    }
    let mut layouts = Vec::<CoreHandle>::new();
    let mut i = 0;
    while i < drawables.len() {
        let drawable = drawables[i].clone();
        let mut current_layout = layouts.last().cloned();
        let in_current_layout = current_layout.as_ref().is_none_or(|layout| {
            drawable
                .with(|drawable| drawable.is_child_of_layout(layout))
                .unwrap_or(false)
        });
        if current_layout.is_some() && !in_current_layout {
            loop {
                let layout = current_layout.take().unwrap();
                let proxy = layout
                    .with_mut(|layout| {
                        layout.as_layout_component_mut().and_then(|layout| {
                            if layout.needs_drawable_proxy() {
                                layout.proxy()
                            } else {
                                None
                            }
                        })
                    })
                    .flatten();
                if let Some(proxy) = proxy {
                    drawables.insert(i, proxy);
                    i += 1;
                }
                layouts.pop();
                current_layout = layouts.last().cloned();
                if current_layout.is_none()
                    || current_layout.as_ref().is_some_and(|layout| {
                        drawable
                            .with(|drawable| drawable.is_child_of_layout(layout))
                            .unwrap_or(false)
                    })
                {
                    break;
                }
            }
        }
        if let Some(layout) = drawable.authored_handle().filter(|layout| {
            layout
                .with(|layout| layout.as_layout_component().is_some())
                .unwrap_or(false)
        }) {
            layouts.push(layout);
        }
        i += 1;
    }
    while let Some(layout) = layouts.pop() {
        if let Some(proxy) = layout
            .with_mut(|layout| {
                layout.as_layout_component_mut().and_then(|layout| {
                    if layout.needs_drawable_proxy() {
                        layout.proxy()
                    } else {
                        None
                    }
                })
            })
            .flatten()
        {
            drawables.push(proxy);
        }
    }
    root.with_downcast_mut::<Artboard, _>(|artboard| {
        artboard.drawables = drawables;
        artboard.clipping_shapes.clear();
        for shape in clipping_shapes {
            artboard.clipping_shapes.push_back(shape);
        }
        artboard.layer_masks.clear();
        for mask in layer_masks {
            artboard.layer_masks.push_back(mask);
        }
    });
    timings.draw_list = mark.elapsed();

    let mark = Instant::now();
    root.with_downcast_mut::<Artboard, _>(|artboard| artboard.experiment_sort_dependencies());
    timings.dependency_sort = mark.elapsed();

    // Draw targets.
    let mark = Instant::now();
    if !component_draw_rules.is_empty() {
        let rules_list: Vec<CoreHandle> = objects
            .iter()
            .filter_map(|object| component_draw_rules.get(object).cloned())
            .collect();
        let mut draw_target_roots = Vec::new();
        for rules in rules_list {
            let children = rules
                .with(|rules| {
                    rules
                        .as_container_component()
                        .map(|rules| rules.children().to_vec())
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            for target in children {
                if !target.is_type_of(
                    crate::mechanical_port::source::generated::draw_target_base::DrawTargetBase::TYPE_KEY,
                ) {
                    continue;
                }
                if !draw_target_roots.contains(&target) {
                    draw_target_roots.push(target.clone());
                }
                let dependent_rules = target
                    .with_downcast::<DrawTarget, _>(DrawTarget::drawable)
                    .flatten()
                    .and_then(|drawable| {
                        drawable
                            .with(|drawable| {
                                drawable
                                    .as_drawable()
                                    .and_then(|drawable| drawable.flattened_draw_rules.clone())
                            })
                            .flatten()
                    });
                if let Some(dependent_rules) = dependent_rules {
                    for dependent_target in objects.iter() {
                        if dependent_target.is_type_of(
                            crate::mechanical_port::source::generated::draw_target_base::DrawTargetBase::TYPE_KEY,
                        ) && dependent_target
                            .with(|target| target.component_parent_handle())
                            .flatten()
                            .as_ref()
                            == Some(&dependent_rules)
                        {
                            dependent_target.with_mut(|dependent_target| {
                                dependent_target.component_add_dependent(target.clone())
                            });
                        }
                    }
                }
            }
        }
        let mut draw_target_order = Vec::new();
        crate::mechanical_port::source::dependency_sorter::DependencySorter::default().sort_roots(
            draw_target_roots.into_iter().map(Into::into).collect(),
            &mut draw_target_order,
        );
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.draw_targets.clear();
            for target in draw_target_order
                .into_iter()
                .filter_map(|target| target.authored().cloned())
                .filter(|target| {
                    target.is_type_of(
                        crate::mechanical_port::source::generated::draw_target_base::DrawTargetBase::TYPE_KEY,
                    )
                })
            {
                artboard.draw_targets.push_back(target);
            }
        });
    } else {
        root.with_downcast_mut::<Artboard, _>(|artboard| artboard.draw_targets.clear());
    }
    timings.draw_targets = mark.elapsed();

    // The dense graph, bound to every member's dirt again.
    let mark = Instant::now();
    if let Some((order, dirty)) = root.with_downcast::<Artboard, _>(|artboard| {
        (
            artboard.dependency_order.clone(),
            artboard.dirty_state.clone(),
        )
    }) {
        let graph = crate::mechanical_port::source::component_graph::ComponentGraph::build(
            root, &order, dirty,
        );
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.component_graph = Some(graph);
        });
    }
    timings.graph = mark.elapsed();

    // The next update sorts and relinks the draw list.
    root.with_downcast::<Artboard, _>(|artboard| artboard.dirty_state.mark_css_draw_order_dirty());
    timings.total = started.elapsed();
    timings
}

/// One keyed property of an animation built by command: the target's id in
/// the instance's object table, the property key, and (frame, value) keys
/// with linear interpolation.
pub struct Track<'a> {
    pub object_id: u32,
    pub property_key: u32,
    pub keys: &'a [(u32, f32)],
}

/// What building an animation by command reports.
pub struct BuiltAnimation {
    pub animation: Rc<RefCell<LinearAnimation>>,
    /// The status of the animation's own `on_added_dirty`.
    pub status: StatusCode,
    /// Tracks asked for and tracks the animation kept after its checks.
    pub asked: usize,
    pub kept: usize,
}

/// Command: make a linear animation. Replays what import does for one
/// (keyframe seconds, shared cells, the keyed-callbacks flag, then
/// `on_added_dirty` and `on_added_clean`), with one difference: the checks
/// resolve targets against `against`, which may be a live instance, where
/// import only ever checks against the source artboard.
pub fn build_animation(
    against: &CoreHandle,
    fps: u32,
    duration: u32,
    loop_value: u32,
    tracks: &[Track<'_>],
) -> BuiltAnimation {
    use crate::mechanical_port::source::animation::{
        keyed_property::KeyedProperty, keyframe_double::KeyFrameDouble,
    };
    use crate::mechanical_port::source::generated::animation::{
        interpolating_keyframe_base::InterpolatingKeyFrameBase, keyframe_base::KeyFrameBase,
    };
    use crate::mechanical_port::source::generated::core_registry::CoreRegistry;
    let mut context = context_for(against);
    let arena = context.arena.clone();
    let mut animation = LinearAnimation::default();
    animation.base.set_fps_value(fps);
    animation.base.set_duration_value(duration);
    animation.base.set_loop_value_value(loop_value);
    animation.set_has_keyed_callbacks(false);
    for track in tracks {
        let mut property = KeyedProperty::default();
        property.base.set_property_key_value(track.property_key);
        for (frame, value) in track.keys {
            let mut keyframe = KeyFrameDouble::default();
            keyframe.base.set_value_value(*value);
            let keyframe = arena.insert(keyframe);
            assert!(CoreRegistry::set_uint_handle(
                &keyframe,
                KeyFrameBase::FRAME_PROPERTY_KEY.into(),
                *frame
            ));
            assert!(CoreRegistry::set_uint_handle(
                &keyframe,
                InterpolatingKeyFrameBase::INTERPOLATION_TYPE_PROPERTY_KEY.into(),
                1
            ));
            keyframe.with_mut(|object| {
                object
                    .as_key_frame_mut()
                    .expect("a keyframe")
                    .compute_seconds(fps as i32)
            });
            property.add_key_frame(keyframe);
        }
        let mut keyed = KeyedObject::default();
        keyed.base.set_object_id_value(track.object_id);
        keyed.add_keyed_property(arena.insert(property));
        animation.add_keyed_object(arena.insert(keyed));
    }
    let status = animation.on_added_dirty(&mut context);
    animation.on_added_clean(&mut context);
    let kept = animation
        .keyed_objects()
        .iter()
        .map(|object| {
            object
                .with_downcast::<KeyedObject, _>(KeyedObject::num_keyed_properties)
                .unwrap_or(0)
        })
        .sum();
    BuiltAnimation {
        animation: Rc::new(RefCell::new(animation)),
        status,
        asked: tracks.len(),
        kept,
    }
}

/// An instance of an animation built by command, playing against `instance`.
pub fn play(
    built: &BuiltAnimation,
    instance: &RuntimeArtboardInstanceHandle,
) -> LinearAnimationInstance {
    LinearAnimationInstance::new_runtime(Rc::clone(&built.animation), instance.downgrade(), 1.0)
}

/// What the tests and the cost run read of an instance's derived state.
pub mod probe {
    use super::*;

    /// The authored drawables of the draw list, in list order (proxies and
    /// lift entries left out).
    pub fn drawables(root: &CoreHandle) -> Vec<CoreHandle> {
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .drawables
                .iter()
                .filter_map(|drawable| drawable.authored_handle())
                .collect()
        })
        .unwrap_or_default()
    }

    /// The whole draw list, one label per entry: an object's table id, or
    /// `proxy` for a runtime entry.
    pub fn draw_list_labels(root: &CoreHandle) -> Vec<String> {
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .drawables
                .iter()
                .map(|drawable| match drawable.authored_handle() {
                    Some(handle) => artboard.id_of(&handle).to_string(),
                    None => "proxy".to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// The dependency order as table ids (`helper` for a runtime helper,
    /// `dead` for an entry whose object is gone).
    pub fn dependency_order(root: &CoreHandle) -> Vec<String> {
        root.with_downcast::<Artboard, _>(|artboard| {
            artboard
                .dependency_order
                .iter()
                .map(|entry| match entry.authored() {
                    Some(handle) if handle.is_alive() => artboard.id_of(handle).to_string(),
                    Some(_) => "dead".to_owned(),
                    None => "helper".to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
    }

    pub fn object_count(root: &CoreHandle) -> usize {
        root.with_downcast::<Artboard, _>(|artboard| artboard.objects.iter().flatten().count())
            .unwrap_or(0)
    }

    pub fn dependency_order_len(root: &CoreHandle) -> usize {
        root.with_downcast::<Artboard, _>(|artboard| artboard.dependency_order.len())
            .unwrap_or(0)
    }

    pub fn advancing_count(root: &CoreHandle) -> usize {
        root.with_downcast::<Artboard, _>(|artboard| artboard.advancing_components.len())
            .unwrap_or(0)
    }

    /// Run `sort_draw_order` now and answer how long it took.
    pub fn time_sort_draw_order(root: &CoreHandle) -> Duration {
        let mark = Instant::now();
        root.with_downcast_mut::<Artboard, _>(|artboard| artboard.sort_draw_order());
        mark.elapsed()
    }

    /// Whether the object table is already in tree order, so a tree walk
    /// would give a file-loaded artboard the draw list it has today.
    pub fn table_is_tree_order(root: &CoreHandle) -> bool {
        let table = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .unwrap_or_default();
        let walked = tree_order(root, &root_children(root), &table);
        let flat: Vec<CoreHandle> = table.into_iter().flatten().collect();
        walked == flat
    }

    /// Force a plain tree walk as the order of an instance.
    pub fn use_tree_order(root: &CoreHandle) {
        let table = root
            .with_downcast::<Artboard, _>(|artboard| artboard.objects.clone())
            .unwrap_or_default();
        let walked = tree_order(root, &root_children(root), &table);
        root.with_downcast_mut::<Artboard, _>(|artboard| artboard.experiment_order = Some(walked));
    }

    /// Give an unedited instance its explicit order list, as a first edit
    /// would.
    pub fn use_explicit_order(root: &CoreHandle) {
        root.with_downcast_mut::<Artboard, _>(|artboard| {
            artboard.experiment_order = Some(artboard.objects.iter().flatten().cloned().collect());
        });
    }
}

#[cfg(test)]
#[path = "tree_by_command_experiment_tests.rs"]
mod tests;
