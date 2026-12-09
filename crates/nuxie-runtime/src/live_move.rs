//! Nuxie live instance moves. Call under the scene occurrence's between-frame guard.
pub(crate) mod collapse;
mod drawn;
pub(crate) mod frame;
pub(crate) mod in_place;
pub use frame::FrameScope;
#[cfg(test)]
pub(crate) use in_place::end_of as in_place_end;
mod follow;
pub(crate) mod plan;
pub mod records;
mod transport;
mod values;
mod wide;
pub(crate) use collapse::{
    apply_row_collapse, effectively_hidden, reconcile_row_hosts, reconcile_slot_collapse,
    sleeping_row_of,
};
pub use collapse::{set_keyed_row_collapsed, set_row_collapsed};
pub use drawn::When;
pub use follow::SizeMode;
pub use plan::{LiveMoves, screens, zoom::Ends};
#[cfg(feature = "test-support")]
pub use transport::refill_slot;
pub(crate) use transport::{SlotState, reconcile_slot, settle_leaving_rows};
pub use transport::{carry, validate_move};
pub(crate) use values::{Driven, ValueBlend, blend_color};

/// A host driver's write of a number or a color, `value`, to `target`'s
/// `key`, where `root` is the player's artboard: while a step carries the
/// instance `target` lies in, the value eases there over the flight
/// (`values::DrivenValues`), and whether where it eases to moved. None when
/// no flight carries it: the write is the driver's own, at once.
pub(crate) fn drive_carried(
    root: &crate::RuntimeArtboardInstanceHandle,
    target: &crate::CoreHandle,
    key: u16,
    value: Driven,
) -> Option<bool> {
    let scene = crate::hosted_scene::root_scene(root)?;
    let plan = scene.plan.borrow();
    if plan.lifted.is_empty() {
        return None;
    }
    let board = target
        .with(|o| {
            if o.as_artboard().is_some() {
                Some(target.clone())
            } else {
                o.as_component().and_then(|c| c.artboard_handle())
            }
        })
        .flatten()?;
    let carried = plan
        .lifted
        .iter()
        .filter_map(|flight| flight.carried.as_ref())
        .find(|carried| carried.holds(&board))?;
    Some(carried.driven.write(target, key, value))
}

/// Whether a flight carries the instance `target` lies in, where `root` is
/// the player's artboard: a driver write there eases with the flight
/// ([`drive_carried`]), so nothing else eases it.
pub(crate) fn carries(
    root: &crate::RuntimeArtboardInstanceHandle,
    target: &crate::CoreHandle,
) -> bool {
    let Some(scene) = crate::hosted_scene::root_scene(root) else {
        return false;
    };
    let plan = scene.plan.borrow();
    if plan.lifted.is_empty() {
        return false;
    }
    let Some(board) = target
        .with(|o| {
            if o.as_artboard().is_some() {
                Some(target.clone())
            } else {
                o.as_component().and_then(|c| c.artboard_handle())
            }
        })
        .flatten()
    else {
        return false;
    };
    plan.lifted
        .iter()
        .filter_map(|flight| flight.carried.as_ref())
        .any(|carried| carried.holds(&board))
}

#[cfg(feature = "test-support")]
pub mod device_fixture;
