//! Our layer (UNIV-7604): check a batch of commands whole before anything
//! changes (`Artboard::apply_commands`). Every check that asks about
//! ancestry (a parent, a child, what sits above or under a box, whether a
//! layout reaches it) asks the tree as the batch will leave it
//! (`TreeAfter`, in the child module `tree`), recorded in the order the
//! batch applies: drops, creates, the sets that change a solo's active
//! component, moves.
//!
//! It is a sibling of the module that applies a batch
//! (`artboard_commands`), not a child of it, so the apply side's live tree
//! helpers are out of its reach, and `TreeAfter` keeps its own live reads
//! private: the check has no way to read the live tree's ancestry but
//! through the tree the batch leaves.
use super::artboard_commands::{
    CommandTree, ExistingSet, IdMark, IdRead, MISSING_ID, NewObject, Origin, Plan, PlannedFlightOp,
    PlannedMove, PlannedPhysics, PlannedSleep, PlannedSurfaceFlight, READ_AT_LOAD, SetClass,
    Target, allows_empty_asset_clear, artboard_motions, asset_named, asset_taken_at_attach,
    batch_sets_property, id_read_again, is_file_property, is_layout_kind, is_script_input_kind,
    is_scroll_physics_kind, listed, names_an_asset, no_change_callback, physics_named,
    refused_kind, registers_on_named, resolved_only_at_attach, set_class, table_id_keys,
    value_accepted, value_fits, write_field,
};
use super::*;
use crate::mechanical_port::source::generated::{
    component_base::ComponentBase,
    constraints::scrolling::scroll_constraint_base::ScrollConstraintBase,
    nested_artboard_base::NestedArtboardBase,
    scripted::scripted_drawable_base::ScriptedDrawableBase, shapes::image_base::ImageBase,
    solo_base::SoloBase, text::text_base::TextBase,
};

#[path = "artboard_command_tree.rs"]
mod tree;
use tree::{Place, TreeAfter};

/// Our layer (UNIV-7710): a removal a batch leaves pending, each going at a
/// time of its own (`Artboard::removals`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Removal {
    /// The batch's plain drops, all at once, now.
    Now,
    /// The box the exit at this command starts leaving, when it ends.
    Exit(usize),
    /// A box already leaving before the batch (by its index among the
    /// leaving boxes), when its exit ends or a drop above it takes it.
    Leaving(usize),
}

/// What a batch is checked against (UNIV-7695): the artboard's object
/// table, how many of its slots were loaded, its command ids, its id
/// mark, and the roots of the boxes leaving, borrowed from the
/// artboard or from a copy of it.
struct CheckTables<'a> {
    objects: &'a [Option<CoreHandle>],
    loaded_len: usize,
    ids: &'a HashMap<CommandId, (CoreHandle, usize)>,
    mark: IdMark,
    leaving_roots: &'a [CoreHandle],
}

impl Artboard {
    /// Check a batch against the artboard's object table and command ids.
    /// Batches without `Drop` or motion commands only read `root` immutably,
    /// so they borrow `objects` and `ids` directly without cloning them
    /// (UNIV-7695, UNIV-8216). Batches with `Drop` or motion commands may call
    /// `CoreRegistry::get_*_handle` (which takes a mutable borrow on `root`)
    /// and check against a snapshot.
    pub(super) fn check_commands(
        root: &CoreHandle,
        commands: &[Command],
        origin: Origin,
    ) -> Result<Plan, BatchError> {
        let can_borrow = commands.iter().all(|command| {
            matches!(
                command,
                Command::Create { .. } | Command::Move { .. } | Command::Set { .. }
            )
        });
        if can_borrow {
            return root
                .with_downcast::<Artboard, _>(|artboard| {
                    let tree = artboard.command_tree.as_deref();
                    let loaded_len = tree.map_or(artboard.objects.len(), |tree| tree.loaded_len);
                    let ids = tree.map(|tree| &tree.ids);
                    let mark = tree.map(|tree| tree.mark).unwrap_or_default();
                    let leaving_roots = tree.map(CommandTree::leaving_roots).unwrap_or_default();
                    let no_ids = HashMap::new();
                    Self::check_against(
                        root,
                        commands,
                        origin,
                        CheckTables {
                            objects: &artboard.objects,
                            loaded_len,
                            ids: ids.unwrap_or(&no_ids),
                            mark,
                            leaving_roots: &leaving_roots,
                        },
                    )
                })
                .expect("a live artboard");
        }
        let (objects, loaded_len, ids, mark, leaving_roots) = root
            .with_downcast::<Artboard, _>(|artboard| {
                let tree = artboard.command_tree.as_deref();
                (
                    artboard.objects.clone(),
                    tree.map_or(artboard.objects.len(), |tree| tree.loaded_len),
                    tree.map(|tree| tree.ids.clone()).unwrap_or_default(),
                    tree.map(|tree| tree.mark).unwrap_or_default(),
                    tree.map(CommandTree::leaving_roots).unwrap_or_default(),
                )
            })
            .expect("a live artboard");
        Self::check_against(
            root,
            commands,
            origin,
            CheckTables {
                objects: &objects,
                loaded_len,
                ids: &ids,
                mark,
                leaving_roots: &leaving_roots,
            },
        )
    }

    fn check_against(
        root: &CoreHandle,
        commands: &[Command],
        origin: Origin,
        tables: CheckTables<'_>,
    ) -> Result<Plan, BatchError> {
        let CheckTables {
            objects,
            loaded_len,
            ids,
            mut mark,
            leaving_roots,
        } = tables;
        let live = |reference: ObjectRef| -> Option<(CoreHandle, usize)> {
            match reference {
                ObjectRef::Loaded(index) => {
                    let index = index as usize;
                    (index < loaded_len)
                        .then(|| objects.get(index).cloned().flatten())
                        .flatten()
                        .filter(CoreHandle::is_alive)
                        .map(|handle| (handle, index))
                }
                ObjectRef::Id(id) => ids.get(&id).cloned(),
            }
        };
        let created_ids: HashSet<CommandId> = commands
            .iter()
            .filter_map(|command| match command {
                Command::Create { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        let mut tree = TreeAfter::new();

        // Drops first: every other check needs to know what is dropped. They
        // apply first too (after the creates, which nothing dropped holds),
        // so they read the tree as found.
        let mut first_error: Option<BatchError> = None;
        let note = |error: BatchError, first: &mut Option<BatchError>| {
            if first
                .as_ref()
                .is_none_or(|first| error.command < first.command)
            {
                *first = Some(error);
            }
        };
        // Our layer (UNIV-7710): what is leaving before the batch, every
        // object at or under a leaving root, as the exit owner indexes them
        // (`CommandTree::leaving_roots`), read through the tree. A leaving
        // box stays in it where it is, as it stays in the
        // live tree until it is dropped; nothing the batch does can place
        // anything under it or move it, as nothing names it.
        let left = tree.objects_within(objects, leaving_roots);
        // What a name resolves to as the tree stands before the batch: live
        // and not leaving. `named` adds what the batch's own drops take; an
        // exit's targets are read here, since its drop starts them leaving.
        let standing = |reference: ObjectRef| -> Result<(CoreHandle, usize), BatchProblem> {
            let (handle, slot) = live(reference).ok_or(BatchProblem::NoSuchObject(reference))?;
            if left.contains(&handle) {
                return Err(BatchProblem::Leaving(reference));
            }
            Ok((handle, slot))
        };
        let mut drops: Vec<(usize, ObjectRef, CoreHandle)> = Vec::new();
        let mut exits: HashMap<usize, artboard_motions::Leaves> = HashMap::new();
        for (position, command) in commands.iter().enumerate() {
            let Command::Drop { element, exit } = command else {
                continue;
            };
            let refuse = |problem| BatchError {
                command: position,
                problem,
            };
            let Some((handle, _)) = live(*element) else {
                let problem = match element {
                    ObjectRef::Id(id) if created_ids.contains(id) && !ids.contains_key(id) => {
                        BatchProblem::DropNewObject(*element)
                    }
                    _ => BatchProblem::NoSuchObject(*element),
                };
                note(refuse(problem), &mut first_error);
                continue;
            };
            let is_droppable_live_flight = exit.is_none()
                && handle.core_type() == Some(crate::live_move::records::LiveFlight::TYPE_KEY);
            if &handle == root {
                note(refuse(BatchProblem::DropRoot), &mut first_error);
            } else if !handle.is_type_of(LayoutComponentBase::TYPE_KEY) && !is_droppable_live_flight
            {
                note(
                    refuse(BatchProblem::DropNotLayoutBox(*element)),
                    &mut first_error,
                );
            } else if !is_droppable_live_flight && tree.shape_above(&Place::Old(handle.clone())) {
                note(
                    refuse(BatchProblem::ShapeAboveBox {
                        element: *element,
                        instead: INSTEAD_OF_A_BOX_UNDER_A_SHAPE,
                    }),
                    &mut first_error,
                );
            } else if drops.iter().any(|(_, _, other)| other == &handle) {
                note(refuse(BatchProblem::DropTwice(*element)), &mut first_error);
            } else if left.contains(&handle)
                && !(origin == Origin::ExitEnds && leaving_roots.contains(&handle))
            {
                // A producer names no leaving box nor anything in it, so a
                // batch's result never hangs on whether an exit has ended.
                // Only the engine's own batch drops a box whose exit ended.
                let problem = if exit.is_some() {
                    BatchProblem::ExitWhileLeaving(*element)
                } else {
                    BatchProblem::Leaving(*element)
                };
                note(refuse(problem), &mut first_error);
            } else {
                if let Some((_, targets)) = exit {
                    exits.insert(
                        position,
                        artboard_motions::Leaves {
                            element: handle.clone(),
                            name: *element,
                            targets: Self::exit_targets(&tree, targets, &handle, &standing),
                        },
                    );
                }
                drops.push((position, *element, handle));
            }
        }
        let mut kept_positions = Vec::new();
        for (position, _, handle) in &drops {
            let outer = drops.iter().find(|(_, _, other)| {
                other != handle
                    && tree
                        .parent(&Place::Old(handle.clone()))
                        .is_some_and(|parent| tree.is_within(&parent, &Place::Old(other.clone())))
            });
            match outer {
                Some((_, outer, _)) => note(
                    BatchError {
                        command: *position,
                        problem: BatchProblem::DropInsideDrop { outer: *outer },
                    },
                    &mut first_error,
                ),
                None => kept_positions.push((*position, handle.clone())),
            }
        }
        // A box that starts leaving is dropped when its exit ends; until
        // then it stays in the tree, and only `leaving_now` keeps it from
        // being named.
        let (exit_drops, now_drops): (Vec<_>, Vec<_>) = kept_positions
            .into_iter()
            .partition(|(position, _)| exits.contains_key(position));
        let boxes = |drops: &[(usize, CoreHandle)]| -> Vec<CoreHandle> {
            drops.iter().map(|(_, element)| element.clone()).collect()
        };
        let kept_drops = boxes(&now_drops);
        let dropped = tree.objects_within(&objects, &kept_drops);
        let leaving_now = tree.objects_within(&objects, &boxes(&exit_drops));
        if !dropped.is_empty() || !leaving_now.is_empty() {
            let removals = Self::removals(&tree, &objects, &leaving_roots, &exit_drops, &dropped);
            if let Some(error) =
                Self::check_cut_references(&tree, &objects, loaded_len, &ids, &removals, &now_drops)
            {
                note(error, &mut first_error);
            }
        }
        tree.drop_objects(dropped.clone());
        // What a command names: standing, not dropped by this batch, and
        // not starting to leave with it. The one owner of those rules for
        // every name but a drop's and an exit target's, which read
        // `standing`.
        let named = |reference: ObjectRef| -> Result<(CoreHandle, usize), BatchProblem> {
            let (handle, slot) = standing(reference)?;
            if dropped.contains(&handle) {
                return Err(BatchProblem::BeingDropped(reference));
            }
            if leaving_now.contains(&handle) {
                return Err(BatchProblem::Leaving(reference));
            }
            Ok((handle, slot))
        };

        // Then every command in order.
        let mut creates: Vec<NewObject> = Vec::new();
        // Seat a child right after `after`, or first after a leading
        // `LayoutComponentStyle` when `after` is none.
        let mut new_by_id: HashMap<CommandId, usize> = HashMap::new();
        let mut sets = Vec::new();
        let mut next_slot = objects.len();
        let mut motions = artboard_motions::MotionPlan::new(root);
        let result: Result<(), BatchError> = (|| {
            for (position, command) in commands.iter().enumerate() {
                let refuse = |problem| BatchError {
                    command: position,
                    problem,
                };
                let resolve = |reference: ObjectRef,
                               new_by_id: &HashMap<CommandId, usize>|
                 -> Result<Target, BatchError> {
                    if let ObjectRef::Id(id) = reference
                        && let Some(&index) = new_by_id.get(&id)
                    {
                        return Ok(Target::New(index));
                    }
                    let (handle, slot) = named(reference).map_err(refuse)?;
                    Ok(Target::Existing(handle, slot))
                };
                let slot_of = |target: &Target, creates: &[NewObject]| match target {
                    Target::Existing(_, slot) => *slot,
                    Target::New(index) => creates[*index].slot,
                };
                match command {
                    Command::Create {
                        id,
                        kind,
                        parent,
                        after,
                    } => {
                        mark.give(*id).map_err(refuse)?;
                        let Some(mut object) = crate::make_core((*kind).into()) else {
                            return Err(refuse(BatchProblem::UnknownKind(*kind)));
                        };
                        let part = artboard_motions::definition_part(*kind);
                        if object.as_component().is_none() && part.is_none() {
                            return Err(refuse(BatchProblem::NotAComponent(*kind)));
                        }
                        if let Some(reason) = refused_kind(*kind) {
                            return Err(refuse(BatchProblem::RefusedKind {
                                kind: *kind,
                                reason,
                            }));
                        }
                        let Some(parent) = parent else {
                            // A part of a motion's definition, in no tree.
                            let Some(part) = part else {
                                return Err(refuse(BatchProblem::ParentMissing));
                            };
                            if after.is_some() {
                                return Err(refuse(BatchProblem::DefinitionHasParent));
                            }
                            if matches!(
                                part,
                                artboard_motions::Part::Interpolator
                                    | artboard_motions::Part::Event
                            ) {
                                // Takes a table slot, as at import, for key
                                // frames and fire actions to name it by.
                                let slot = next_slot;
                                next_slot += 1;
                                new_by_id.insert(*id, creates.len());
                                tree.place_placeless(*kind);
                                creates.push(NewObject {
                                    command: position,
                                    id: *id,
                                    kind: *kind,
                                    object: Some(object),
                                    handle: None,
                                    slot,
                                    parent: None,
                                    after: None,
                                    asset: None,
                                    asset_explicitly_set: false,
                                    poster: None,
                                    physics: None,
                                });
                            } else {
                                motions
                                    .create(position, *id, *kind, part, object)
                                    .map_err(refuse)?;
                            }
                            continue;
                        };
                        if part.is_some() {
                            return Err(refuse(BatchProblem::DefinitionHasParent));
                        }
                        // Nothing is made under a definition part: it is in
                        // no tree (`is_definition_part`).
                        let parent_target = resolve(*parent, &new_by_id);
                        if motions.is_definition_part(
                            *parent,
                            parent_target.as_ref().ok(),
                            &creates,
                        ) {
                            return Err(refuse(BatchProblem::ParentNotInTree(*parent)));
                        }
                        let parent_target = parent_target?;
                        if is_layout_kind(*kind) {
                            let parent_is_box = match &parent_target {
                                Target::Existing(handle, _) => {
                                    handle.is_type_of(LayoutComponentBase::TYPE_KEY)
                                }
                                Target::New(index) => is_layout_kind(creates[*index].kind),
                            };
                            if !parent_is_box {
                                return Err(refuse(BatchProblem::ParentNotLayoutBox(*parent)));
                            }
                        } else if is_script_input_kind(*kind) {
                            let parent_is_scripted_drawable = match &parent_target {
                                Target::Existing(handle, _) => {
                                    handle.core_type() == Some(ScriptedDrawableBase::TYPE_KEY)
                                }
                                Target::New(index) => {
                                    creates[*index].kind == ScriptedDrawableBase::TYPE_KEY
                                }
                            };
                            if !parent_is_scripted_drawable {
                                return Err(refuse(BatchProblem::ParentNotScriptedDrawable(
                                    *parent,
                                )));
                            }
                        } else if *kind == crate::live_move::records::LiveFlight::TYPE_KEY {
                            // `LiveFlight` (62003) lives directly under the root artboard.
                            let allowed = matches!(&parent_target, Target::Existing(handle, _) if handle == root);
                            if !allowed {
                                return Err(refuse(BatchProblem::ParentNotNew(*parent)));
                            }
                        } else if is_scroll_physics_kind(*kind) {
                            // Allow creating `ScrollPhysics` under the root
                            // `Artboard` (`Loaded(0)`) for shared file-less
                            // physics, or under a newly created object in this
                            // batch (e.g. the scroll content `LayoutComponent`
                            // or the `ScrollConstraint` itself) so dropping the
                            // scroll box drops its physics with it.
                            let allowed = match &parent_target {
                                Target::Existing(handle, _) => handle == root,
                                Target::New(_) => true,
                            };
                            if !allowed {
                                return Err(refuse(BatchProblem::ParentNotNew(*parent)));
                            }
                        } else if matches!(parent_target, Target::Existing(..)) {
                            return Err(refuse(BatchProblem::ParentNotNew(*parent)));
                        } else if *kind == crate::drag_source::DragSource::TYPE_KEY {
                            let parent_is_box = match &parent_target {
                                Target::Existing(handle, _) => {
                                    handle.is_type_of(LayoutComponentBase::TYPE_KEY)
                                }
                                Target::New(index) => is_layout_kind(creates[*index].kind),
                            };
                            if !parent_is_box {
                                return Err(refuse(BatchProblem::ParentNotLayoutBox(*parent)));
                            }
                        }
                        let after_target = match after {
                            None => None,
                            Some(after) => Some(resolve(*after, &new_by_id)?),
                        };
                        if let Some(after_target) = &after_target
                            && !tree.is_child(&Place::of(&parent_target), &Place::of(after_target))
                        {
                            return Err(refuse(BatchProblem::AfterNotChild {
                                after: after.expect("after is given"),
                                parent: *parent,
                            }));
                        }
                        let parent_slot = slot_of(&parent_target, &creates) as u32;
                        let written = write_field(
                            object.as_mut(),
                            ComponentBase::PARENT_ID_PROPERTY_KEY,
                            &CommandValue::Unsigned(parent_slot),
                            0,
                        );
                        debug_assert!(written, "every component reads parentId");
                        Self::read_current_format_version(object.as_mut());
                        // A text style reads its font by index in its file,
                        // which import gives it; a created one is given the
                        // instance's.
                        if let Some(style) = object.as_text_style_mut() {
                            style.set_file(
                                root.with_downcast::<Artboard, _>(Artboard::file)
                                    .unwrap_or_default(),
                            );
                        }
                        // A new object takes a slot past every slot the table
                        // has had: a slot a drop emptied is never given again,
                        // so a slot held from before names nothing new.
                        let slot = next_slot;
                        next_slot += 1;
                        let index = creates.len();
                        new_by_id.insert(*id, index);
                        tree.place_create(
                            *kind,
                            Place::of(&parent_target),
                            after_target.as_ref().map(Place::of),
                        );
                        creates.push(NewObject {
                            command: position,
                            id: *id,
                            kind: *kind,
                            object: Some(object),
                            handle: None,
                            slot,
                            parent: Some(parent_target),
                            after: after_target,
                            asset: None,
                            asset_explicitly_set: false,
                            poster: None,
                            physics: None,
                        });
                    }
                    Command::Set {
                        object,
                        property,
                        value,
                    } => {
                        if let ObjectRef::Id(id) = object {
                            if motions.is_new_part(*id) {
                                if let Some(problem) = motions.rejects_part_property(*id, *property)
                                {
                                    return Err(refuse(problem));
                                }
                                // A state's or a blend animation's animation
                                // is a motion definition, named by its id.
                                if motions.links_an_animation(*id, *property) {
                                    motions
                                        .link_animation(*id, *property, value)
                                        .map_err(refuse)?;
                                    continue;
                                }
                                // An id value names a tree object or an
                                // interpolator, by its table slot.
                                let named = match value {
                                    CommandValue::Id(reference) => {
                                        let named = resolve(*reference, &new_by_id)?;
                                        let kind = match &named {
                                            Target::Existing(handle, _) => {
                                                handle.core_type().unwrap_or_default()
                                            }
                                            Target::New(index) => creates[*index].kind,
                                        };
                                        Some((slot_of(&named, &creates) as u32, kind))
                                    }
                                    _ => None,
                                };
                                motions.set(*id, *property, value, named).map_err(refuse)?;
                                continue;
                            }
                        }
                        // A set on an object the batch makes is its making;
                        // any other is a write of a made object, which is
                        // never a definition part (`is_definition_part`).
                        let target = resolve(*object, &new_by_id);
                        if !matches!(target, Ok(Target::New(_)))
                            && motions.is_definition_part(*object, target.as_ref().ok(), &creates)
                        {
                            return Err(refuse(BatchProblem::DefinitionIsFixed(*object)));
                        }
                        let target = target?;
                        if *property == ComponentBase::PARENT_ID_PROPERTY_KEY {
                            return Err(refuse(BatchProblem::ParentIdNotSettable));
                        }
                        let kind = match &target {
                            Target::Existing(handle, _) => handle.core_type().unwrap_or_default(),
                            Target::New(index) => creates[*index].kind,
                        };
                        let supported = match &target {
                            Target::Existing(handle, _) => handle
                                .with(|object| batch_sets_property(object, kind, *property))
                                .unwrap_or(false),
                            Target::New(index) => batch_sets_property(
                                creates[*index].object.as_deref().expect("made at check"),
                                kind,
                                *property,
                            ),
                        };
                        if !supported {
                            return Err(refuse(BatchProblem::PropertyNotOnKind {
                                kind,
                                property: *property,
                            }));
                        }
                        if !value_fits(kind, *property, value) {
                            return Err(refuse(BatchProblem::ValueDoesNotFit {
                                property: *property,
                            }));
                        }
                        if matches!(value, CommandValue::Number(number) if !number.is_finite()) {
                            return Err(refuse(BatchProblem::NotFinite {
                                property: *property,
                            }));
                        }
                        if !value_accepted(*property, value) {
                            return Err(refuse(BatchProblem::ValueOutOfRange {
                                property: *property,
                            }));
                        }
                        if !is_file_property(kind, *property) {
                            return Err(refuse(BatchProblem::NotAFileProperty {
                                property: *property,
                            }));
                        }
                        let mut clear_asset = false;
                        let asset = match value {
                            CommandValue::Asset(name)
                                if name.is_empty() && allows_empty_asset_clear(kind, *property) =>
                            {
                                clear_asset = true;
                                None
                            }
                            CommandValue::Asset(name) => {
                                Some(asset_named(root, kind, *property, name).map_err(refuse)?)
                            }
                            _ if names_an_asset(kind, *property) => {
                                return Err(refuse(BatchProblem::NamesAnAsset {
                                    property: *property,
                                }));
                            }
                            _ => None,
                        };
                        // A scroll constraint's physics, named by its index
                        // in the file or by `CommandValue::Id` below: None
                        // when this is not `physicsId`.
                        let mut physics = physics_named(root, *property, value)
                            .transpose()
                            .map_err(refuse)?
                            .map(|found| found.map(|handle| PlannedPhysics::Handle(handle, 0)));
                        if listed(READ_AT_LOAD, kind, *property) {
                            return Err(refuse(BatchProblem::ReadOnlyAtLoad {
                                property: *property,
                            }));
                        }
                        let mut named_place = None;
                        let id_slot = match value {
                            CommandValue::Id(reference) => {
                                let named = resolve(*reference, &new_by_id)?;
                                if named == target {
                                    return Err(refuse(BatchProblem::NamesItself {
                                        property: *property,
                                    }));
                                }
                                if *property == ScrollConstraintBase::PHYSICS_ID_PROPERTY_KEY {
                                    let named_kind = match &named {
                                        Target::Existing(handle, _) => {
                                            handle.core_type().unwrap_or_default()
                                        }
                                        Target::New(index) => creates[*index].kind,
                                    };
                                    if !is_scroll_physics_kind(named_kind) {
                                        return Err(refuse(BatchProblem::WrongKind {
                                            property: *property,
                                            kind: named_kind,
                                        }));
                                    }
                                    physics = Some(Some(match &named {
                                        Target::Existing(handle, _) => {
                                            PlannedPhysics::Handle(handle.clone(), sets.len())
                                        }
                                        Target::New(index) => PlannedPhysics::New(*index),
                                    }));
                                    MISSING_ID
                                } else {
                                    if matches!(target, Target::New(_))
                                        && matches!(named, Target::Existing(..))
                                        && registers_on_named(kind, *property)
                                    {
                                        return Err(refuse(BatchProblem::RegistersOnExisting {
                                            property: *property,
                                        }));
                                    }
                                    named_place = Some(Place::of(&named));
                                    slot_of(&named, &creates) as u32
                                }
                            }
                            _ if clear_asset => MISSING_ID,
                            _ => asset.as_ref().map_or(0, |(index, _)| *index),
                        };
                        // A video or scripted kind takes its asset when
                        // attached, and a change of the property does nothing
                        // after: it would keep what it took.
                        if matches!(target, Target::Existing(..))
                            && (asset.is_some() || clear_asset)
                            && asset_taken_at_attach(kind)
                        {
                            return Err(refuse(BatchProblem::ResolvedOnlyAtAttach {
                                kind,
                                property: *property,
                            }));
                        }
                        // Checked after the value so a value that does not fit, or names
                        // nothing, is reported as that first.
                        if matches!(target, Target::Existing(..))
                            && resolved_only_at_attach(kind, *property)
                        {
                            return Err(refuse(BatchProblem::ResolvedOnlyAtAttach {
                                kind,
                                property: *property,
                            }));
                        }
                        if matches!(target, Target::Existing(..))
                            && no_change_callback(kind, *property)
                        {
                            return Err(refuse(BatchProblem::NoChangeCallback {
                                kind,
                                property: *property,
                            }));
                        }
                        // A solo shows the component a set names: the layout
                        // reaches what is under it, and no longer what is under
                        // the one it showed.
                        if *property == SoloBase::ACTIVE_COMPONENT_ID_PROPERTY_KEY
                            && let Some(named) = named_place
                        {
                            tree.show(Place::of(&target), named);
                        }
                        match target {
                            Target::New(index) => {
                                let object = creates[index].object.as_deref_mut().expect("made");
                                if !write_field(object, *property, value, id_slot) {
                                    return Err(refuse(BatchProblem::ValueNotRead {
                                        property: *property,
                                    }));
                                }
                                if clear_asset {
                                    if *property == crate::video::properties::POSTER_ASSET_ID {
                                        creates[index].poster = None;
                                    } else {
                                        creates[index].asset = None;
                                        creates[index].asset_explicitly_set = true;
                                    }
                                } else if let Some((_, asset)) = asset {
                                    if *property == crate::video::properties::POSTER_ASSET_ID {
                                        creates[index].poster = Some(asset);
                                    } else {
                                        creates[index].asset = Some(asset);
                                        creates[index].asset_explicitly_set = true;
                                    }
                                }
                                if let Some(physics) = physics {
                                    creates[index].physics = physics;
                                }
                            }
                            Target::Existing(handle, _) => {
                                if matches!(value, CommandValue::Bytes(_)) {
                                    return Err(refuse(BatchProblem::BytesOnExistingObject {
                                        property: *property,
                                    }));
                                }
                                let resolved_asset = if clear_asset {
                                    Some(None)
                                } else {
                                    asset.map(|(_, handle)| Some(handle))
                                };
                                sets.push(ExistingSet {
                                    object: handle,
                                    property: *property,
                                    value: value.clone(),
                                    id_slot,
                                    asset: resolved_asset,
                                    class: set_class(kind, *property).unwrap_or(SetClass::Tree),
                                });
                            }
                        }
                    }
                    // A motion's id is given from the same mark, in command
                    // order with the creates; the rest of a `Play` or
                    // `PlayFollow` is checked with the other steps
                    // (`check_steps`).
                    Command::Play { motion, .. } | Command::PlayFollow { motion, .. } => {
                        mark.give(*motion).map_err(refuse)?
                    }
                    Command::Drop { .. }
                    | Command::Move { .. }
                    | Command::Sleep { .. }
                    | Command::BeginFlights { .. }
                    | Command::EndFlights
                    | Command::End { .. }
                    | Command::BindSource { .. }
                    | Command::Bind { .. }
                    | Command::Input { .. }
                    | Command::Fire { .. } => {}
                }
            }
            Ok(())
        })();
        // Moves, plays and ends are checked against what the creates make,
        // so after every create is known; those after a refused command are
        // not reached, as the other commands after it are not.
        let reached = result
            .as_ref()
            .err()
            .map_or(commands.len(), |error| error.command);
        // On a batch the reader stopped at a refused command (`whole`
        // false), a check on an earlier command is skipped only when a
        // command after the refused one could change its answer; every
        // check the commands read so far decide runs, so the first problem
        // in command order is the one reported. Skipped then: an
        // animation's time, which a later set can change; a keyed property
        // or layer still open, which a later create can fill
        // (`MotionPlan::is_open`); an input id, a transition's state and a
        // hold's flags; a played definition's keys and loop, and an input id
        // a later create could still be given (`IdMark::accepts`, what that
        // create would be told; `MotionPlan::check_steps`); and where a
        // layout reaches (`check_moves`). A closed keyed property's frames, a
        // closed layer's entry state and a machine's layer bound are judged.
        let whole = result.is_ok();
        if let Err(error) = result {
            note(error, &mut first_error);
        }
        if let Some(error) = motions.check_frames(whole) {
            note(error, &mut first_error);
        }
        if whole && let Some(error) = motions.check_timing() {
            note(error, &mut first_error);
        }
        // A new `AnimationFollow` defaults to an empty range (0..0) until its
        // `Set` commands run, so check follow ranges only when every `Set` in
        // the batch was reached.
        if whole && let Some(error) = motions.check_follows() {
            note(error, &mut first_error);
        }
        // A new `ScriptedDrawable` takes its script asset from a `Set` of
        // `scriptAssetId` in the same batch, so check for a missing asset only
        // once every `Set` in the batch has been read.
        if whole
            && let Some(created) = creates.iter().find(|created| {
                created.kind == ScriptedDrawableBase::TYPE_KEY && created.asset.is_none()
            })
        {
            note(
                BatchError {
                    command: created.command,
                    problem: BatchProblem::MissingScriptAsset,
                },
                &mut first_error,
            );
        }
        // A new `Video` takes its video asset from a `Set` of `assetId` in the
        // same batch (or an explicit empty `CommandValue::Asset("")` for a
        // runtime-addressed video whose initial address is empty, UNIV-8051).
        if whole
            && let Some(created) = creates.iter().find(|created| {
                created.kind == crate::video::Video::TYPE_KEY && !created.asset_explicitly_set
            })
        {
            note(
                BatchError {
                    command: created.command,
                    problem: BatchProblem::Lifecycle {
                        kind: created.kind,
                        status:
                            crate::mechanical_port::source::status_code::StatusCode::InvalidObject,
                    },
                },
                &mut first_error,
            );
        }
        if let Some(error) = motions.check_machines(whole) {
            note(error, &mut first_error);
        }
        let target_at = |reference: ObjectRef, position: usize| -> Result<Target, BatchProblem> {
            if let ObjectRef::Id(id) = reference
                && let Some(&index) = new_by_id.get(&id)
            {
                return if creates[index].command < position {
                    Ok(Target::New(index))
                } else {
                    Err(BatchProblem::NoSuchObject(reference))
                };
            }
            let (handle, slot) = named(reference)?;
            Ok(Target::Existing(handle, slot))
        };
        let mut sleeps = Vec::new();
        if let Err(error) = motions.check_steps(
            root,
            &commands[..reached],
            &target_at,
            &creates,
            &exits,
            &mut sleeps,
            whole,
            mark,
        ) {
            note(error, &mut first_error);
        }
        let moves = match Self::check_moves(
            root,
            &commands[..reached],
            &named,
            &ids,
            &created_ids,
            &creates,
            &new_by_id,
            &mut tree,
            whole,
        ) {
            Ok(moves) => moves,
            Err(error) => {
                note(error, &mut first_error);
                Vec::new()
            }
        };
        let flight_ops = match Self::check_flights(
            root,
            &commands[..reached],
            &target_at,
            &creates,
            &motions,
            &tree,
            whole,
        ) {
            Ok(ops) => ops,
            Err(error) => {
                note(error, &mut first_error);
                Vec::new()
            }
        };
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(Plan {
            creates,
            sets,
            drops: kept_drops,
            dropped,
            leaving_now,
            moves,
            sleeps,
            flight_ops,
            motions,
            mark,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn check_flights(
        root: &CoreHandle,
        commands: &[Command],
        target_at: &dyn Fn(ObjectRef, usize) -> Result<Target, BatchProblem>,
        creates: &[NewObject],
        motions: &artboard_motions::MotionPlan,
        tree: &TreeAfter,
        whole: bool,
    ) -> Result<Vec<PlannedFlightOp>, BatchError> {
        if !commands
            .iter()
            .any(|command| matches!(command, Command::BeginFlights { .. } | Command::EndFlights))
        {
            return Ok(Vec::new());
        }
        let is_surface_root = root
            .with_downcast::<Artboard, _>(|b| b.host().is_none() && b.parent_artboard().is_none())
            .unwrap_or(false)
            && root
                .runtime_arena_owner()
                .is_some_and(|instance| crate::hosted_scene::page_list(&instance).is_none());
        let kind_of = |target: &Target| -> Option<u16> {
            match target {
                Target::Existing(handle, _) => handle.core_type(),
                Target::New(index) => Some(creates[*index].kind),
            }
        };
        let has_new_child = |parent: &Place, child_kind: u16| -> bool {
            creates.iter().any(|created| {
                (created.kind == child_kind
                    || crate::mechanical_port::source::core::Core::has_ancestor(
                        created.kind,
                        child_kind,
                    ))
                    && created
                        .parent
                        .as_ref()
                        .is_some_and(|p| Place::of(p) == *parent)
            })
        };
        let is_component = |target: &Target| -> bool {
            match target {
                Target::Existing(handle, _) => handle
                    .with(|object| object.as_component().is_some())
                    .unwrap_or(false),
                Target::New(index) => creates[*index]
                    .object
                    .as_ref()
                    .is_some_and(|object| object.as_component().is_some()),
            }
        };
        let is_flyable = |target: &Target| -> bool {
            use crate::mechanical_port::source::layout::layout_participant::LayoutParticipant;
            let place = Place::of(target);
            match target {
                Target::Existing(handle, _) => {
                    if handle == root {
                        return false;
                    }
                    if handle.is_type_of(LayoutComponentBase::TYPE_KEY) {
                        let css = handle
                            .with(|object| {
                                object
                                    .as_layout_component()
                                    .is_some_and(|l| l.is_css_mode() && !l.is_artboard())
                            })
                            .unwrap_or(false);
                        css || has_new_child(&place, crate::css_layout::keys::LAYOUT_CSS_STYLE)
                    } else if handle.is_type_of(ImageBase::TYPE_KEY)
                        || handle.is_type_of(TextBase::TYPE_KEY)
                    {
                        let has_existing = handle
                            .with(|object| {
                                object.as_container_component().is_some_and(|c| {
                                    c.children()
                                        .iter()
                                        .any(|child| child.is_type_of(LayoutParticipant::TYPE_KEY))
                                })
                            })
                            .unwrap_or(false);
                        has_existing || has_new_child(&place, LayoutParticipant::TYPE_KEY)
                    } else if handle.is_type_of(NestedArtboardBase::TYPE_KEY) {
                        crate::live_move::in_place::Flying::of(handle).is_ok()
                    } else {
                        false
                    }
                }
                Target::New(index) => {
                    let kind = creates[*index].kind;
                    if is_layout_kind(kind) {
                        has_new_child(&place, crate::css_layout::keys::LAYOUT_CSS_STYLE)
                    } else if kind == ImageBase::TYPE_KEY
                        || crate::mechanical_port::source::core::Core::has_ancestor(
                            kind,
                            ImageBase::TYPE_KEY,
                        )
                        || kind == TextBase::TYPE_KEY
                        || crate::mechanical_port::source::core::Core::has_ancestor(
                            kind,
                            TextBase::TYPE_KEY,
                        )
                    {
                        has_new_child(&place, LayoutParticipant::TYPE_KEY)
                    } else {
                        false
                    }
                }
            }
        };
        let mut ops = Vec::new();
        for (position, command) in commands.iter().enumerate() {
            let refuse = |problem| BatchError {
                command: position,
                problem,
            };
            let invalid = |msg: &'static str| refuse(BatchProblem::InvalidFlight(msg));
            match command {
                Command::EndFlights => {
                    if !is_surface_root {
                        return Err(invalid("surface flights require a page-list-less root"));
                    }
                    ops.push(PlannedFlightOp::End);
                }
                Command::BeginFlights { flights } => {
                    if !is_surface_root {
                        return Err(invalid("surface flights require a page-list-less root"));
                    }
                    let resolve_component = |reference: ObjectRef| -> Result<Target, BatchError> {
                        let target = target_at(reference, position);
                        if motions.is_definition_part(reference, target.as_ref().ok(), creates) {
                            return Err(invalid("flight cannot target a motion part"));
                        }
                        let target = target.map_err(refuse)?;
                        if matches!(&target, Target::Existing(handle, _) if handle == root) {
                            return Err(invalid("flight cannot target root artboard"));
                        }
                        if !is_component(&target) {
                            return Err(invalid("flight target must be a component"));
                        }
                        Ok(target)
                    };
                    let mut seen_records: Vec<Place> = Vec::with_capacity(flights.len());
                    let mut seen_elements: Vec<Place> = Vec::with_capacity(flights.len());
                    let mut used_places: Vec<Place> = Vec::with_capacity(flights.len() * 3);
                    let mut planned = Vec::with_capacity(flights.len());
                    for flight in flights {
                        let record = resolve_component(flight.record)?;
                        if kind_of(&record) != Some(crate::live_move::records::LiveFlight::TYPE_KEY)
                        {
                            return Err(invalid("flight record must be a LiveFlight"));
                        }
                        if let Target::Existing(handle, _) = &record
                            && !crate::live_move::in_place::InPlaceFlight::record_controls_finite(
                                handle,
                            )
                        {
                            return Err(invalid("non-finite flight controls"));
                        }
                        let record_place = Place::of(&record);
                        if seen_records.contains(&record_place) {
                            return Err(invalid("duplicate flight record"));
                        }
                        seen_records.push(record_place);
                        let element = resolve_component(flight.element)?;
                        let from = resolve_component(flight.from)?;
                        let to = resolve_component(flight.to)?;
                        let anchor = resolve_component(flight.anchor)?;
                        let from_row_root =
                            flight.from_row_root.map(&resolve_component).transpose()?;
                        let to_row_root = flight.to_row_root.map(&resolve_component).transpose()?;
                        let element_place = Place::of(&element);
                        if seen_elements.contains(&element_place) {
                            return Err(invalid("duplicate lifted element"));
                        }
                        seen_elements.push(element_place.clone());
                        if !is_flyable(&element) || !is_flyable(&from) || !is_flyable(&to) {
                            return Err(invalid("flight target is not flyable"));
                        }
                        for p in [element_place, Place::of(&from), Place::of(&to)] {
                            if whole && !tree.layout_reaches(&p) {
                                return Err(invalid("flight target is outside layout"));
                            }
                            if !used_places.contains(&p) {
                                used_places.push(p);
                            }
                        }
                        planned.push(PlannedSurfaceFlight {
                            record,
                            element,
                            from,
                            to,
                            anchor,
                            from_row_root,
                            to_row_root,
                        });
                    }
                    for a in &used_places {
                        if let Some(parent) = tree.parent(a)
                            && used_places
                                .iter()
                                .any(|b| b != a && tree.is_within(&parent, b))
                        {
                            return Err(invalid("a flight inside another flight"));
                        }
                    }
                    ops.push(PlannedFlightOp::Begin(planned));
                }
                _ => {}
            }
        }
        Ok(ops)
    }

    /// Check each `Move` in batch order against the tree as the batch will
    /// leave it (`TreeAfter`): the creates placed, the drops taken out and
    /// the earlier moves applied. A move that leaves its box where it is
    /// changes nothing and is left out of the plan. An object this batch
    /// creates is named only by a command after its `Create`. Whether a
    /// layout reaches a move's new parent is read last, from the tree the
    /// whole batch leaves (every move applied, every solo showing what the
    /// batch's sets show), as the layout pass, which runs once after the
    /// batch, lays it out. So it is read only when every command was read
    /// (`whole`) and no move was refused: over a batch cut short, a set or
    /// move after the refused command could change what a layout reaches.
    /// A batch refused for anything else reports the earliest refused
    /// command.
    #[allow(clippy::too_many_arguments)]
    fn check_moves(
        root: &CoreHandle,
        commands: &[Command],
        named: &dyn Fn(ObjectRef) -> Result<(CoreHandle, usize), BatchProblem>,
        ids: &HashMap<CommandId, (CoreHandle, usize)>,
        created_ids: &HashSet<CommandId>,
        creates: &[NewObject],
        new_by_id: &HashMap<CommandId, usize>,
        tree: &mut TreeAfter,
        whole: bool,
    ) -> Result<Vec<PlannedMove>, BatchError> {
        if !commands
            .iter()
            .any(|command| matches!(command, Command::Move { .. }))
        {
            return Ok(Vec::new());
        }
        let mut moves = Vec::new();
        // Each move's command, box and new parent, for the layout check.
        let mut new_parents: Vec<(usize, ObjectRef, Place)> = Vec::new();
        let checked = (|| -> Result<(), BatchError> {
            let mut moved: HashSet<CoreHandle> = HashSet::new();
            for (position, command) in commands.iter().enumerate() {
                let Command::Move { id, parent, after } = command else {
                    continue;
                };
                let refuse = |problem| BatchError {
                    command: position,
                    problem,
                };
                let resolve = |reference: ObjectRef| -> Result<Target, BatchError> {
                    if let ObjectRef::Id(id) = reference
                        && let Some(&index) = new_by_id.get(&id)
                    {
                        return if creates[index].command < position {
                            Ok(Target::New(index))
                        } else {
                            Err(refuse(BatchProblem::NoSuchObject(reference)))
                        };
                    }
                    let (handle, slot) = named(reference).map_err(refuse)?;
                    Ok(Target::Existing(handle, slot))
                };
                let created_here = matches!(id, ObjectRef::Id(n)
                    if created_ids.contains(n) && !ids.contains_key(n));
                if created_here {
                    return Err(refuse(BatchProblem::MoveNewObject(*id)));
                }
                let Target::Existing(element, _) = resolve(*id)? else {
                    return Err(refuse(BatchProblem::MoveNewObject(*id)));
                };
                if &element == root {
                    return Err(refuse(BatchProblem::MoveRoot));
                }
                if !element.is_type_of(LayoutComponentBase::TYPE_KEY) {
                    return Err(refuse(BatchProblem::MoveNotLayoutBox(*id)));
                }
                let element_place = Place::Old(element.clone());
                // Before the parent's kind: a box right under a shape is
                // refused with what to do instead.
                let under_shape = || BatchProblem::ShapeAboveBox {
                    element: *id,
                    instead: INSTEAD_OF_A_BOX_UNDER_A_SHAPE,
                };
                if tree.shape_above(&element_place) {
                    return Err(refuse(under_shape()));
                }
                if !tree
                    .parent(&element_place)
                    .is_some_and(|parent| tree.is_box(&parent))
                {
                    return Err(refuse(BatchProblem::MoveFromNonLayoutBox(*id)));
                }
                if !moved.insert(element.clone()) {
                    return Err(refuse(BatchProblem::MoveTwice(*id)));
                }
                if let Some(host_kind) = tree.host_within(&element_place) {
                    return Err(refuse(BatchProblem::MoveHoldsHost {
                        element: *id,
                        host_kind,
                    }));
                }
                let parent_target = resolve(*parent)?;
                let parent_is_box = match &parent_target {
                    Target::Existing(handle, _) => handle.is_type_of(LayoutComponentBase::TYPE_KEY),
                    Target::New(index) => is_layout_kind(creates[*index].kind),
                };
                if !parent_is_box {
                    return Err(refuse(BatchProblem::ParentNotLayoutBox(*parent)));
                }
                let parent_place = Place::of(&parent_target);
                if tree.shape_above(&parent_place) {
                    return Err(refuse(under_shape()));
                }
                new_parents.push((position, *id, parent_place.clone()));
                if tree.is_within(&parent_place, &element_place) {
                    return Err(refuse(BatchProblem::MoveUnderItself(*parent)));
                }
                let after_target = (*after).map(&resolve).transpose()?;
                let after_place = after_target.as_ref().map(Place::of);
                if let (Some(after), Some(after_place)) = (after, &after_place)
                    && (after_place == &element_place || !tree.is_child(&parent_place, after_place))
                {
                    return Err(refuse(BatchProblem::AfterNotChild {
                        after: *after,
                        parent: *parent,
                    }));
                }
                let new_parent = tree.parent(&element_place) != Some(parent_place.clone());
                if tree.apply_move(&element_place, &parent_place, after_place.as_ref()) {
                    moves.push(PlannedMove {
                        id: *id,
                        element,
                        parent: parent_target,
                        after: after_target,
                        new_parent,
                    });
                }
            }
            Ok(())
        })();
        // Every move whose new parent no layout reaches is refused, a move
        // that changes nothing too, once the whole batch is read.
        if whole
            && checked.is_ok()
            && let Some((position, id, _)) = new_parents
                .iter()
                .find(|(_, _, parent)| !tree.layout_reaches(parent))
        {
            return Err(BatchError {
                command: *position,
                problem: BatchProblem::MoveOutsideLayout {
                    element: *id,
                    instead: INSTEAD_OF_A_MOVE_OUTSIDE_LAYOUT,
                },
            });
        }
        checked?;
        Ok(moves)
    }

    /// Our layer (UNIV-7710): an exit's targets, each resolved as the tree
    /// stands before the batch: `standing` (live and not already leaving)
    /// and `element` or under it (`ExitTargetOutside`); what the exit's own
    /// drop starts leaving is taken. An object this batch creates is not
    /// one: nothing is created under a box that starts leaving. Each is
    /// judged with the motion steps, which first ask whether it names a
    /// definition part (`MotionPlan::check_steps`).
    fn exit_targets(
        tree: &TreeAfter,
        targets: &[Option<ObjectRef>],
        element: &CoreHandle,
        standing: &dyn Fn(ObjectRef) -> Result<(CoreHandle, usize), BatchProblem>,
    ) -> Vec<Option<Result<Target, BatchProblem>>> {
        let element = Place::Old(element.clone());
        targets
            .iter()
            .enumerate()
            .map(|(slot, target)| {
                target.map(|target| {
                    let (handle, at) = standing(target)?;
                    if !tree.is_within(&Place::Old(handle.clone()), &element) {
                        return Err(BatchProblem::ExitTargetOutside { slot: slot as u32 });
                    }
                    Ok(Target::Existing(handle, at))
                })
            })
            .collect()
    }

    /// The removal each object goes in (UNIV-7710). Each box already
    /// leaving is a removal of its own, and so is each box the batch starts
    /// leaving; the batch's plain drops are one, now, and take with them any
    /// box leaving under them. A box can start leaving around one already
    /// leaving, which may end first, so an object goes in the removal of
    /// the innermost box leaving around it: exits are read first, then the
    /// boxes already leaving from the outermost in.
    fn removals(
        tree: &TreeAfter,
        objects: &[Option<CoreHandle>],
        leaving_roots: &[CoreHandle],
        exits: &[(usize, CoreHandle)],
        dropped: &HashSet<CoreHandle>,
    ) -> HashMap<CoreHandle, Removal> {
        let mut removals = HashMap::new();
        for (position, box_) in exits {
            for object in tree.objects_within(objects, std::slice::from_ref(box_)) {
                removals.insert(object, Removal::Exit(*position));
            }
        }
        let depth = |box_: &CoreHandle| {
            leaving_roots
                .iter()
                .filter(|other| {
                    tree.is_within(&Place::Old(box_.clone()), &Place::Old((*other).clone()))
                })
                .count()
        };
        let mut outermost_first: Vec<(usize, &CoreHandle)> =
            leaving_roots.iter().enumerate().collect();
        outermost_first.sort_by_key(|(_, box_)| depth(box_));
        for (index, box_) in outermost_first {
            for object in tree.objects_within(objects, std::slice::from_ref(box_)) {
                removals.insert(object, Removal::Leaving(index));
            }
        }
        for object in dropped {
            removals.insert(object.clone(), Removal::Now);
        }
        removals
    }

    /// A batch must not cut a reference an object resolved when attached.
    /// The references are each table-id property (`table_id_keys`) of a
    /// live object naming an object of the table: a holder that stays with
    /// a named object removed is a cut unless the holder's kind reads that
    /// id at each use (`id_read_again`); a holder removed with a named
    /// object that stays is a cut if the holder registered itself on what it
    /// names (`registers_on_named`).
    ///
    /// Each removal (`Removal`) is checked on its own against everything
    /// outside it, the other removals included: a holder and a named object
    /// in different removals are a cut if either going first would be one,
    /// since which goes first is not known at the batch
    /// (`ExitSplitsReference`); one removal against what stays is
    /// `DropCutsReference`. Only references with a side in a removal the
    /// batch makes are read: one between what stays and the boxes already
    /// leaving, or between two of those, was read when the later of its two
    /// sides began to go.
    ///
    /// So the engine's own batch at an exit's end is never refused here:
    /// nothing names a leaving box or anything in it after its exit starts,
    /// so each reference touching it was read when it, or the other side,
    /// began to go; the end makes no new removal, it only drops what was
    /// already one removal, alone or with others ending in the same frame,
    /// which joins removals and never splits one.
    ///
    /// The error is for the latest command whose removal takes a side.
    fn check_cut_references(
        tree: &TreeAfter,
        objects: &[Option<CoreHandle>],
        loaded_len: usize,
        ids: &HashMap<CommandId, (CoreHandle, usize)>,
        removals: &HashMap<CoreHandle, Removal>,
        now: &[(usize, CoreHandle)],
    ) -> Option<BatchError> {
        let name = |slot: usize| {
            if slot < loaded_len {
                return ObjectRef::Loaded(slot as u32);
            }
            ids.iter()
                .find(|(_, (_, at))| *at == slot)
                .map_or(ObjectRef::Loaded(slot as u32), |(id, _)| ObjectRef::Id(*id))
        };
        // The command whose removal takes `object`, if the batch makes it.
        let command_of = |object: &CoreHandle| match removals.get(object)? {
            Removal::Now => now
                .iter()
                .find(|(_, element)| {
                    tree.is_within(&Place::Old(object.clone()), &Place::Old(element.clone()))
                })
                .map(|(position, _)| *position),
            Removal::Exit(position) => Some(*position),
            Removal::Leaving(_) => None,
        };
        let mut keys_by_kind: HashMap<u16, Vec<u16>> = HashMap::new();
        let mut first: Option<BatchError> = None;
        for (slot, holder) in objects.iter().enumerate() {
            let Some(holder) = holder.as_ref().filter(|holder| holder.is_alive()) else {
                continue;
            };
            let Some(kind) = holder.core_type() else {
                continue;
            };
            let holder_goes = removals.get(holder);
            let keys = keys_by_kind
                .entry(kind)
                .or_insert_with(|| table_id_keys(kind));
            for &key in keys.iter() {
                let Some(value) = CoreRegistry::get_uint_handle(holder, key.into()) else {
                    continue;
                };
                let Some(Some(named)) = objects.get(value as usize) else {
                    continue;
                };
                let named_goes = removals.get(named);
                if holder_goes == named_goes {
                    continue;
                }
                let Some(command) = command_of(holder).max(command_of(named)) else {
                    continue;
                };
                let cut = (holder_goes.is_some() && registers_on_named(kind, key))
                    || (named_goes.is_some()
                        && !id_read_again(kind, key).is_some_and(IdRead::may_be_cut_by_drop));
                if !cut {
                    continue;
                }
                let problem = match (holder_goes, named_goes) {
                    (Some(_), Some(_)) => BatchProblem::ExitSplitsReference {
                        holder: name(slot),
                        holder_kind: kind,
                        property: key,
                        named: name(value as usize),
                        instead: INSTEAD_OF_AN_EXIT_SPLITTING_A_REFERENCE,
                    },
                    (Some(_), None) => BatchProblem::DropCutsReference {
                        survivor: name(value as usize),
                        survivor_kind: named.core_type().unwrap_or_default(),
                        property: key,
                        dropped: name(slot),
                    },
                    (None, _) => BatchProblem::DropCutsReference {
                        survivor: name(slot),
                        survivor_kind: kind,
                        property: key,
                        dropped: name(value as usize),
                    },
                };
                let error = BatchError { command, problem };
                if first
                    .as_ref()
                    .is_none_or(|first| error.command < first.command)
                {
                    first = Some(error);
                }
            }
        }
        first
    }
}
