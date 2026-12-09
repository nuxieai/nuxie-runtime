//! Observe the live occurrence tree without consuming native listener queues.
use super::{StateMachineEventContext, StateMachineReportedEvent};
use crate::host_semantics::{retained_occurrence_identity, source_artboard_global_id};
use crate::mechanical_port::source::{
    animation::{
        nested_state_machine::NestedStateMachine,
        state_machine_instance::RuntimeStateMachineInstanceHandle,
    },
    artboard::RuntimeArtboardInstanceHandle,
    artboard_component_list::ArtboardComponentList,
};
use crate::{RuntimeGeometryHitOccurrence, RuntimeGeometryHitPathSegment, RuntimeListRowKey};
use std::collections::HashSet;

type Child = (
    RuntimeArtboardInstanceHandle,
    Vec<RuntimeStateMachineInstanceHandle>,
    Vec<RuntimeGeometryHitPathSegment>,
    Vec<RuntimeGeometryHitOccurrence>,
    Vec<RuntimeListRowKey>,
);

pub(super) fn collect(
    root: &RuntimeArtboardInstanceHandle,
    after: u64,
) -> Vec<StateMachineReportedEvent> {
    let mut events = Vec::new();
    let mut pending: Vec<Child> =
        vec![(root.clone(), Vec::new(), Vec::new(), Vec::new(), Vec::new())];
    let mut visited = HashSet::new();
    while let Some((artboard, machines, path, occurrence, rows)) = pending.pop() {
        if !visited.insert(artboard.core_handle().identity_key()) {
            continue;
        }
        #[cfg(feature = "test-support")]
        crate::hosted_scene::record_walk(crate::hosted_scene::Walk::EventDrain);
        for machine in machines {
            let reports = machine.with_instance(|machine| {
                (0..machine.reported_event_count())
                    .map(|index| machine.reported_event_at(index))
                    .collect::<Vec<_>>()
            });
            for report in reports {
                if report.host_sequence <= after {
                    continue;
                }
                let view_model_instance_id = report.host_view_model_instance_id;
                if let Some(event) = StateMachineReportedEvent::from_native(
                    report,
                    &artboard,
                    Some(StateMachineEventContext {
                        path: path.clone(),
                        occurrence: occurrence.clone(),
                        rows: rows.clone(),
                        view_model_instance_id,
                    }),
                ) {
                    events.push(event);
                }
            }
        }
        let Some(artboard_global_id) = source_artboard_global_id(&artboard) else {
            continue;
        };
        let objects = artboard.with_artboard(|artboard| artboard.base.objects().to_vec());
        for (local_id, object) in objects.into_iter().enumerate() {
            let Some(object) = object else {
                continue;
            };
            let mut child_path = path.clone();
            child_path.push(RuntimeGeometryHitPathSegment {
                artboard_global_id,
                local_id,
            });
            if let Some((child, machines)) = object
                .with(|object| {
                    let nested = object.as_nested_artboard()?;
                    let child = nested.artboard_instance_default()?;
                    let machines = nested
                        .nested_animations()
                        .iter()
                        .filter_map(|animation| {
                            animation
                                .with_downcast::<NestedStateMachine, _>(
                                    NestedStateMachine::state_machine_instance,
                                )
                                .flatten()
                        })
                        .collect();
                    Some((child, machines))
                })
                .flatten()
            {
                pending.push((
                    child,
                    machines,
                    child_path,
                    occurrence.clone(),
                    rows.clone(),
                ));
                continue;
            }
            object.with_downcast::<ArtboardComponentList, _>(|list| {
                // Event drains share the same row projection as the frame.
                // Sleeping rows retain their native queues until they wake.
                for &item_index in list.live_move_frame_indices() {
                    let Ok(index) = usize::try_from(item_index) else {
                        continue;
                    };
                    let (Some(child), Some(item)) = (
                        list.artboard_instance(item_index),
                        list.list_item(item_index),
                    ) else {
                        continue;
                    };
                    let mut child_occurrence = occurrence.clone();
                    child_occurrence.push(RuntimeGeometryHitOccurrence {
                        artboard_global_id,
                        host_local_id: local_id,
                        item_index: index,
                        occurrence_identity: retained_occurrence_identity(&item),
                    });
                    // A keyed row's reports carry the key it was mounted by.
                    let mut child_rows = rows.clone();
                    if let Some(key) = list.key_of_row(&item) {
                        child_rows.push(RuntimeListRowKey {
                            artboard_global_id,
                            host_local_id: local_id,
                            key: key.into(),
                        });
                    }
                    pending.push((
                        child,
                        list.state_machine_instance(item_index)
                            .into_iter()
                            .collect(),
                        child_path.clone(),
                        child_occurrence,
                        child_rows,
                    ));
                }
            });
        }
    }
    events
}

/// Walk every state machine instance played under `root` — `root_machine` on
/// `root`, every `NestedArtboard`'s nested state machines, and every active
/// `ArtboardComponentList` row's machine — draining sequenced reports via
/// `drain`, tagging each report with the `path` and keyed `rows` leading from
/// `root` to its artboard, and returning them in monotonic commit order.
///
/// Shared shape for step-level reports gathered from hosted machines (swipes
/// here, and presses alongside them), using the same path and keyed-row naming
/// as `collect` and `SceneObject`.
pub(crate) fn gather_page_reports<T>(
    root: &RuntimeArtboardInstanceHandle,
    root_machine: Option<&RuntimeStateMachineInstanceHandle>,
    mut drain: impl FnMut(
        &mut crate::mechanical_port::source::animation::state_machine_instance::StateMachineInstance,
    ) -> Vec<(u64, T)>,
    mut attach_location: impl FnMut(&mut T, &[RuntimeGeometryHitPathSegment], &[RuntimeListRowKey]),
) -> Vec<T> {
    type Node = (
        RuntimeArtboardInstanceHandle,
        Vec<RuntimeStateMachineInstanceHandle>,
        Vec<RuntimeGeometryHitPathSegment>,
        Vec<RuntimeListRowKey>,
    );
    let mut collected: Vec<(u64, T)> = Vec::new();
    let mut pending: Vec<Node> = vec![(
        root.clone(),
        root_machine.into_iter().cloned().collect(),
        Vec::new(),
        Vec::new(),
    )];
    let mut visited = HashSet::new();
    while let Some((artboard, machines, path, rows)) = pending.pop() {
        if !visited.insert(artboard.core_handle().identity_key()) {
            continue;
        }
        for machine in machines {
            let drained = machine.with_instance_mut(&mut drain);
            for (sequence, mut report) in drained {
                attach_location(&mut report, &path, &rows);
                collected.push((sequence, report));
            }
        }
        let Some(artboard_global_id) = source_artboard_global_id(&artboard) else {
            continue;
        };
        let objects = artboard.with_artboard(|artboard| artboard.base.objects().to_vec());
        for (local_id, object) in objects.into_iter().enumerate() {
            let Some(object) = object else {
                continue;
            };
            if let Some((child, machines)) = object
                .with(|object| {
                    let nested = object.as_nested_artboard()?;
                    let child = nested.artboard_instance_default()?;
                    let machines = nested
                        .nested_animations()
                        .iter()
                        .filter_map(|animation| {
                            animation
                                .with_downcast::<NestedStateMachine, _>(
                                    NestedStateMachine::state_machine_instance,
                                )
                                .flatten()
                        })
                        .collect();
                    Some((child, machines))
                })
                .flatten()
            {
                let mut child_path = path.clone();
                child_path.push(RuntimeGeometryHitPathSegment {
                    artboard_global_id,
                    local_id,
                });
                pending.push((child, machines, child_path, rows.clone()));
                continue;
            }
            object.with_downcast::<ArtboardComponentList, _>(|list| {
                let mut child_path = path.clone();
                child_path.push(RuntimeGeometryHitPathSegment {
                    artboard_global_id,
                    local_id,
                });
                for &item_index in list.live_move_frame_indices() {
                    let (Some(child), Some(item)) = (
                        list.artboard_instance(item_index),
                        list.list_item(item_index),
                    ) else {
                        continue;
                    };
                    let mut child_rows = rows.clone();
                    if let Some(key) = list.key_of_row(&item) {
                        child_rows.push(RuntimeListRowKey {
                            artboard_global_id,
                            host_local_id: local_id,
                            key: key.into(),
                        });
                    }
                    pending.push((
                        child,
                        list.state_machine_instance(item_index)
                            .into_iter()
                            .collect(),
                        child_path.clone(),
                        child_rows,
                    ));
                }
            });
        }
    }
    if collected.len() > 1 {
        collected.sort_by_key(|(sequence, _)| *sequence);
    }
    collected.into_iter().map(|(_, report)| report).collect()
}

/// Gather committed swipes from the root machine, every hosted artboard's
/// state machine, and every active component-list row's state machine, in
/// lift order, each naming its element with its path and keyed list rows.
pub(super) fn collect_swipes(
    root: &RuntimeArtboardInstanceHandle,
    root_machine: &RuntimeStateMachineInstanceHandle,
) -> Vec<crate::drag_source::SwipeReport> {
    gather_page_reports(
        root,
        Some(root_machine),
        |machine| machine.take_sequenced_swipes(),
        |swipe, path, rows| {
            swipe.path = path.to_vec();
            swipe.rows = rows.to_vec();
        },
    )
}

/// Gather presses from the root machine, every hosted artboard's state
/// machine, and every active component-list row's state machine, in commit
/// order, each naming its element with its path and keyed list rows.
pub(super) fn collect_presses(
    root: &RuntimeArtboardInstanceHandle,
    root_machine: &RuntimeStateMachineInstanceHandle,
) -> Vec<crate::source::animation::press_group::PressReport> {
    gather_page_reports(
        root,
        Some(root_machine),
        |machine| machine.take_sequenced_presses(),
        |press, path, rows| {
            press.path = path.to_vec();
            press.rows = rows.to_vec();
        },
    )
}

/// Walk `root` and every live hosted `NestedArtboard` and non-sleeping
/// `ArtboardComponentList` row beneath it in O(N), yielding each artboard with
/// its path, occurrence list, and keyed row list. Returning `false` from
/// `visit` stops the walk early. Leaf artboards with no nested hosts skip
/// scanning `artboard.base.objects()`.
pub(crate) fn visit_live_artboards(
    root: &RuntimeArtboardInstanceHandle,
    mut visit: impl FnMut(
        &RuntimeArtboardInstanceHandle,
        &[RuntimeGeometryHitPathSegment],
        &[RuntimeGeometryHitOccurrence],
        &[RuntimeListRowKey],
    ) -> bool,
) {
    type Node = (
        RuntimeArtboardInstanceHandle,
        Vec<RuntimeGeometryHitPathSegment>,
        Vec<RuntimeGeometryHitOccurrence>,
        Vec<RuntimeListRowKey>,
    );
    let mut pending: Vec<Node> = vec![(root.clone(), Vec::new(), Vec::new(), Vec::new())];
    let mut visited = HashSet::new();
    while let Some((artboard, path, occurrence, rows)) = pending.pop() {
        if !visited.insert(artboard.core_handle().identity_key()) {
            continue;
        }
        if !visit(&artboard, &path, &occurrence, &rows) {
            return;
        }
        let has_hosts = artboard.with_artboard(|artboard| {
            !artboard.nested_artboards().is_empty()
                || !artboard.artboard_component_lists().is_empty()
        });
        if !has_hosts {
            continue;
        }
        let Some(artboard_global_id) = source_artboard_global_id(&artboard) else {
            continue;
        };
        let objects = artboard.with_artboard(|artboard| artboard.base.objects().to_vec());
        let mut children: Vec<Node> = Vec::new();
        for (local_id, object) in objects.into_iter().enumerate() {
            let Some(object) = object else {
                continue;
            };
            if let Some(child) = object
                .with(|object| {
                    object
                        .as_nested_artboard()
                        .and_then(|nested| nested.artboard_instance_default())
                })
                .flatten()
            {
                let mut child_path = path.clone();
                child_path.push(RuntimeGeometryHitPathSegment {
                    artboard_global_id,
                    local_id,
                });
                children.push((child, child_path, occurrence.clone(), rows.clone()));
                continue;
            }
            object.with_downcast::<ArtboardComponentList, _>(|list| {
                let mut child_path = path.clone();
                child_path.push(RuntimeGeometryHitPathSegment {
                    artboard_global_id,
                    local_id,
                });
                for &item_index in list.live_move_frame_indices() {
                    let Ok(index) = usize::try_from(item_index) else {
                        continue;
                    };
                    let (Some(child), Some(item)) = (
                        list.artboard_instance(item_index),
                        list.list_item(item_index),
                    ) else {
                        continue;
                    };
                    let mut child_occurrence = occurrence.clone();
                    child_occurrence.push(RuntimeGeometryHitOccurrence {
                        artboard_global_id,
                        host_local_id: local_id,
                        item_index: index,
                        occurrence_identity: retained_occurrence_identity(&item),
                    });
                    let mut child_rows = rows.clone();
                    if let Some(key) = list.key_of_row(&item) {
                        child_rows.push(RuntimeListRowKey {
                            artboard_global_id,
                            host_local_id: local_id,
                            key: key.into(),
                        });
                    }
                    children.push((child, child_path.clone(), child_occurrence, child_rows));
                }
            });
        }
        // Push in reverse so tree walk visits hosts and rows in natural order.
        for child in children.into_iter().rev() {
            pending.push(child);
        }
    }
}

/// Drain authored events fired by command-played motions (`KeyFrameCallback`
/// on `Event` and `StateMachineFireEvent`) from `root` and every live hosted
/// nested artboard or component-list row beneath it.
pub(crate) fn collect_command_motion_events(
    root: &RuntimeArtboardInstanceHandle,
) -> Vec<StateMachineReportedEvent> {
    if !crate::Artboard::has_command_motion_events_in_tree(&root.core_handle()) {
        return Vec::new();
    }
    let mut events = Vec::new();
    visit_live_artboards(root, |artboard, path, occurrence, rows| {
        let reports = crate::Artboard::take_command_motion_events(&artboard.core_handle());
        if reports.is_empty() {
            return true;
        }
        let context = if path.is_empty() && occurrence.is_empty() && rows.is_empty() {
            None
        } else {
            Some(StateMachineEventContext {
                path: path.to_vec(),
                occurrence: occurrence.to_vec(),
                rows: rows.to_vec(),
                view_model_instance_id: None,
            })
        };
        for report in reports {
            if let Some(event) =
                StateMachineReportedEvent::from_native(report, artboard, context.clone())
            {
                events.push(event);
            }
        }
        true
    });
    events
}
