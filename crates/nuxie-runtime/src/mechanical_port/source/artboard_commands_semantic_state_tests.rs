//! Our layer (UNIV-8201): `Set` of `SemanticData`'s `isDisabled`,
//! `isChecked`, and `isHidden` passthrough properties on the command route,
//! both when creating a `SemanticData` and on an existing or file-loaded one.
use super::*;
use crate::mechanical_port::source::{
    generated::semantic::semantic_data_base::SemanticDataBase,
    semantic::{
        semantic_data::SemanticData,
        semantic_manager::{RuntimeSemanticManagerHandle, SemanticManager},
        semantic_state::{SemanticCheckState, SemanticState, check_state_of, has_semantic_state},
        semantic_trait::SemanticTrait,
    },
};

fn semantic_data_state_flags(handle: &CoreHandle) -> u32 {
    handle
        .with_downcast::<SemanticData, _>(|data| data.base.state_flags())
        .expect("a SemanticData handle")
}

fn semantic_data_is_excluded(handle: &CoreHandle) -> bool {
    handle
        .with_downcast::<SemanticData, _>(SemanticData::is_excluded_from_semantic_tree)
        .expect("a SemanticData handle")
}

fn semantic_node_from_handle(handle: &CoreHandle) -> SemanticNodeRef {
    handle
        .with_downcast::<SemanticData, _>(SemanticData::existing_semantic_node)
        .flatten()
        .expect("a SemanticData with a semantic node")
}

/// A CSS artboard holding one flex row (`3`), one 40x40 box (`6`), and one
/// `SemanticData` child (`11`) authored with `state_flags`.
fn semantic_box_file(state_flags: u32) -> Vec<u8> {
    use crate::live_move_fixture::{V::*, obj};
    let mut b = fixtures::header(300.0, 100.0);
    // 3: row LayoutComponent, 4: style, 5: css
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("row")), ("parentId", U(0)), ("styleId", U(4))],
    );
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(3))]);
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(3)),
            ("width", F(300.0)),
            ("widthKind", U(1)),
            ("height", F(100.0)),
            ("heightKind", U(1)),
            ("display", U(1)),
        ],
    );
    // 6: box LayoutComponent, 7: style, 8: css, 9: fill, 10: solid color
    obj(
        &mut b,
        "LayoutComponent",
        &[("name", S("item")), ("parentId", U(3)), ("styleId", U(7))],
    );
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(6))]);
    obj(
        &mut b,
        "LayoutCssStyle",
        &[
            ("parentId", U(6)),
            ("width", F(40.0)),
            ("widthKind", U(1)),
            ("height", F(40.0)),
            ("heightKind", U(1)),
        ],
    );
    obj(&mut b, "Fill", &[("parentId", U(6))]);
    obj(
        &mut b,
        "SolidColor",
        &[("parentId", U(9)), ("colorValue", Color(fixtures::BLUE))],
    );
    // 11: SemanticData
    obj(
        &mut b,
        "SemanticData",
        &[
            ("parentId", U(6)),
            ("role", U(1)),
            ("label", S("Toggle")),
            (
                "traitFlags",
                U(u64::from(
                    (SemanticTrait::CHECKABLE | SemanticTrait::ENABLABLE).0,
                )),
            ),
            ("stateFlags", U(u64::from(state_flags))),
        ],
    );
    b
}

/// (1) Creating a `SemanticData` by command with `isDisabled: true` sets bit 6
/// of `stateFlags`, updates the semantic node, and shows disabled in the
/// semantic snapshot on the same frame.
#[test]
fn create_semantic_data_with_is_disabled_sets_bit_6_and_node_state() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let manager = RuntimeSemanticManagerHandle::new(SemanticManager::new());
    live.instance
        .build_semantic_tree(Some(manager.clone()), None);
    live.frame(0.0);

    let mut batch = box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(6)),
        fixtures::BLUE,
    );
    batch.extend([
        Command::Create {
            id: 105,
            kind: kind("SemanticData"),
            parent: Some(ObjectRef::Id(100)),
            after: Some(ObjectRef::Id(103)),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "role"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "label"),
            value: CommandValue::Text("Submit".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "traitFlags"),
            value: CommandValue::Unsigned(SemanticTrait::ENABLABLE.0),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "stateFlags"),
            value: CommandValue::Unsigned(SemanticState::LIVE_REGION.0),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "isDisabled"),
            value: CommandValue::Bool(true),
        },
    ]);
    live.apply(&batch)
        .expect("create batch with isDisabled applies");

    let handle = live.object(105);
    let flags = semantic_data_state_flags(&handle);
    assert_eq!(
        flags,
        SemanticState::LIVE_REGION.0 | SemanticState::DISABLED.0,
        "isDisabled sets bit 6 without disturbing other stateFlags bits"
    );
    assert_eq!(flags & (1 << 6), 1 << 6);
    assert_eq!(
        CoreRegistry::get_bool_handle(
            &handle,
            i32::from(SemanticDataBase::IS_DISABLED_PROPERTY_KEY)
        ),
        Some(true)
    );

    let node = semantic_node_of(&live, 105);
    assert!(has_semantic_state(
        node.borrow().state_flags,
        SemanticState::DISABLED
    ));

    let snapshot = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    let entry = snapshot
        .iter()
        .find(|item| item.id == node.borrow().id())
        .expect("created semantic node is in snapshot");
    assert_eq!(entry.label, "Submit");
    assert!(has_semantic_state(
        entry.state_flags,
        SemanticState::DISABLED
    ));
    assert!(has_semantic_state(
        entry.state_flags,
        SemanticState::LIVE_REGION
    ));
}

/// (2) A later `Set` toggles `isChecked` on and off without a rebuild: bit 2
/// (and mixed bit 3) in `stateFlags` and the node's checked state follow in
/// the same frame while neighboring bits stay intact.
#[test]
fn later_set_toggles_is_checked_without_rebuild() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let manager = RuntimeSemanticManagerHandle::new(SemanticManager::new());
    live.instance
        .build_semantic_tree(Some(manager.clone()), None);
    live.frame(0.0);

    let mut create = box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(6)),
        fixtures::BLUE,
    );
    create.extend([
        Command::Create {
            id: 105,
            kind: kind("SemanticData"),
            parent: Some(ObjectRef::Id(100)),
            after: Some(ObjectRef::Id(103)),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "role"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "label"),
            value: CommandValue::Text("Agree".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "traitFlags"),
            value: CommandValue::Unsigned(SemanticTrait::CHECKABLE.0),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "stateFlags"),
            value: CommandValue::Unsigned(SemanticState::SELECTED.0),
        },
    ]);
    live.apply(&create).expect("create batch applies");
    live.frame(0.0);
    let node = semantic_node_of(&live, 105);
    let node_id = node.borrow().id();
    let initial = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    assert!(initial.iter().any(|item| item.id == node_id
        && check_state_of(item.state_flags) == SemanticCheckState::Unchecked));

    let handle = live.object(105);
    let revision = live.instance.tree_revision();
    let rebuilds = Artboard::rebuilds();

    // Toggle checked on (1 -> bit 2 set).
    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "isChecked"),
            value: CommandValue::Unsigned(1),
        }])
        .expect("isChecked = 1 applies");
    assert!(!applied.rebuilt, "isChecked is SetClass::Value");
    assert_eq!(applied.written, 1);
    assert_eq!(applied.revision, revision);
    assert_eq!(
        Artboard::rebuilds(),
        rebuilds,
        "no rebuild on isChecked set"
    );
    assert_eq!(
        semantic_data_state_flags(&handle),
        SemanticState::SELECTED.0 | (1 << 2)
    );
    assert_eq!(
        check_state_of(node.borrow().state_flags),
        SemanticCheckState::Checked
    );
    let snapshot = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    let entry = snapshot
        .iter()
        .find(|item| item.id == node_id)
        .expect("node stays in snapshot");
    assert_eq!(entry.state_flags & (1 << 2), 1 << 2);
    assert_eq!(
        check_state_of(entry.state_flags),
        SemanticCheckState::Checked
    );
    assert!(has_semantic_state(
        entry.state_flags,
        SemanticState::SELECTED
    ));

    // Toggle to mixed (2 -> bit 3 set, bit 2 clear).
    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "isChecked"),
            value: CommandValue::Unsigned(2),
        }])
        .expect("isChecked = 2 applies");
    assert!(!applied.rebuilt);
    assert_eq!(applied.written, 1);
    assert_eq!(Artboard::rebuilds(), rebuilds);
    assert_eq!(
        semantic_data_state_flags(&handle),
        SemanticState::SELECTED.0 | (1 << 3)
    );
    let snapshot = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    let entry = snapshot
        .iter()
        .find(|item| item.id == node_id)
        .expect("node stays in snapshot");
    assert_eq!(check_state_of(entry.state_flags), SemanticCheckState::Mixed);

    // Toggle checked off (0 -> bits 2..3 clear).
    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "isChecked"),
            value: CommandValue::Unsigned(0),
        }])
        .expect("isChecked = 0 applies");
    assert!(!applied.rebuilt);
    assert_eq!(applied.written, 1);
    assert_eq!(applied.revision, revision);
    assert_eq!(Artboard::rebuilds(), rebuilds);
    assert_eq!(
        semantic_data_state_flags(&handle),
        SemanticState::SELECTED.0
    );
    assert_eq!(
        check_state_of(node.borrow().state_flags),
        SemanticCheckState::Unchecked
    );
    let snapshot = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    let entry = snapshot
        .iter()
        .find(|item| item.id == node_id)
        .expect("node stays in snapshot");
    assert_eq!(entry.state_flags & (1 << 2), 0);
    assert_eq!(
        check_state_of(entry.state_flags),
        SemanticCheckState::Unchecked
    );
    assert!(has_semantic_state(
        entry.state_flags,
        SemanticState::SELECTED
    ));

    // Repeating the same value writes nothing and rebuilds nothing.
    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "isChecked"),
            value: CommandValue::Unsigned(0),
        }])
        .expect("no-op isChecked = 0 applies");
    assert!(!applied.rebuilt);
    assert_eq!(applied.written, 0);
    assert_eq!(Artboard::rebuilds(), rebuilds);
}

/// (3) `isHidden: true` removes the semantic node from the semantic tree and
/// `isHidden: false` restores it in the same frame, without a rebuild; creating
/// a `SemanticData` with `isHidden: true` starts excluded and unhiding restores
/// it in the same frame.
#[test]
fn is_hidden_removes_and_restores_semantic_node_in_same_frame() {
    let live = Live::load(&fixtures::flex_row()).expect("flex row");
    let manager = RuntimeSemanticManagerHandle::new(SemanticManager::new());
    live.instance
        .build_semantic_tree(Some(manager.clone()), None);
    live.frame(0.0);

    let mut create = box_commands(
        100,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Loaded(6)),
        fixtures::BLUE,
    );
    create.extend([
        Command::Create {
            id: 105,
            kind: kind("SemanticData"),
            parent: Some(ObjectRef::Id(100)),
            after: Some(ObjectRef::Id(103)),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "role"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "label"),
            value: CommandValue::Text("Banner".to_owned()),
        },
    ]);
    live.apply(&create).expect("create applies");
    live.frame(0.0);

    let handle = live.object(105);
    let node = semantic_node_of(&live, 105);
    let node_id = node.borrow().id();
    let initial = manager.with_semantic_manager_mut(|manager| {
        manager.drain_diff();
        manager.snapshot().to_vec()
    });
    assert!(initial.iter().any(|item| item.id == node_id));

    let rebuilds = Artboard::rebuilds();
    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "isHidden"),
            value: CommandValue::Bool(true),
        }])
        .expect("isHidden = true applies");
    assert!(!applied.rebuilt, "isHidden is SetClass::Value");
    assert_eq!(applied.written, 1);
    assert_eq!(Artboard::rebuilds(), rebuilds);
    assert!(has_semantic_state(
        semantic_data_state_flags(&handle),
        SemanticState::HIDDEN
    ));
    assert!(semantic_data_is_excluded(&handle));
    let (diff, after_hide) = manager.with_semantic_manager_mut(|manager| {
        let diff = manager.drain_diff();
        let snapshot = manager.snapshot().to_vec();
        (diff, snapshot)
    });
    assert!(
        diff.removed.contains(&node_id),
        "same-frame diff removes hidden node"
    );
    assert!(
        !after_hide.iter().any(|item| item.id == node_id),
        "hidden node is excluded from snapshot in the same frame"
    );

    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(105),
            property: key("SemanticData", "isHidden"),
            value: CommandValue::Bool(false),
        }])
        .expect("isHidden = false applies");
    assert!(!applied.rebuilt);
    assert_eq!(applied.written, 1);
    assert_eq!(Artboard::rebuilds(), rebuilds);
    assert!(!has_semantic_state(
        semantic_data_state_flags(&handle),
        SemanticState::HIDDEN
    ));
    assert!(!semantic_data_is_excluded(&handle));
    let (diff, after_show) = manager.with_semantic_manager_mut(|manager| {
        let diff = manager.drain_diff();
        let snapshot = manager.snapshot().to_vec();
        (diff, snapshot)
    });
    assert!(
        diff.added.iter().any(|item| item.id == node_id),
        "same-frame diff restores unhidden node"
    );
    assert!(
        after_show
            .iter()
            .any(|item| item.id == node_id && item.label == "Banner"),
        "restored node is back in snapshot in the same frame"
    );

    // Creating a SemanticData with isHidden = true excludes it immediately,
    // and a later Set(isHidden = false) brings it in without a rebuild.
    let mut create_hidden = box_commands(
        200,
        ObjectRef::Loaded(3),
        Some(ObjectRef::Id(100)),
        fixtures::GREEN,
    );
    create_hidden.extend([
        Command::Create {
            id: 205,
            kind: kind("SemanticData"),
            parent: Some(ObjectRef::Id(200)),
            after: Some(ObjectRef::Id(203)),
        },
        Command::Set {
            object: ObjectRef::Id(205),
            property: key("SemanticData", "role"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(205),
            property: key("SemanticData", "label"),
            value: CommandValue::Text("Initially hidden".to_owned()),
        },
        Command::Set {
            object: ObjectRef::Id(205),
            property: key("SemanticData", "isHidden"),
            value: CommandValue::Bool(true),
        },
    ]);
    live.apply(&create_hidden)
        .expect("create with isHidden = true applies");
    let hidden_id = semantic_node_of(&live, 205).borrow().id();
    let snapshot = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    assert!(!snapshot.iter().any(|item| item.id == hidden_id));

    let rebuilds = Artboard::rebuilds();
    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Id(205),
            property: key("SemanticData", "isHidden"),
            value: CommandValue::Bool(false),
        }])
        .expect("unhide created-hidden node applies");
    assert!(!applied.rebuilt);
    assert_eq!(Artboard::rebuilds(), rebuilds);
    let snapshot = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    assert!(
        snapshot
            .iter()
            .any(|item| item.id == hidden_id && item.label == "Initially hidden")
    );
}

/// (4) Setting `isDisabled`, `isChecked`, and `isHidden` on a file-loaded
/// `SemanticData` through the command route yields the same `stateFlags` and
/// semantic node state as loading a file authored with those values.
#[test]
fn file_loaded_semantic_data_matches_authored_file_state() {
    let loaded_sd_slot = 11u32;
    let load_with_tree = |state_flags: u32| {
        let live = Live::load(&semantic_box_file(state_flags)).expect("semantic box file");
        let manager = RuntimeSemanticManagerHandle::new(SemanticManager::new());
        live.instance
            .build_semantic_tree(Some(manager.clone()), None);
        live.frame(0.0);
        (live, manager)
    };

    // Start from default (0) and set isDisabled + isChecked by command.
    let (live, manager) = load_with_tree(0);
    let sd_handle = live.loaded(loaded_sd_slot as usize);
    let rebuilds = Artboard::rebuilds();
    let applied = live
        .apply(&[
            Command::Set {
                object: ObjectRef::Loaded(loaded_sd_slot),
                property: key("SemanticData", "isDisabled"),
                value: CommandValue::Bool(true),
            },
            Command::Set {
                object: ObjectRef::Loaded(loaded_sd_slot),
                property: key("SemanticData", "isChecked"),
                value: CommandValue::Unsigned(1),
            },
        ])
        .expect("command sets on file-loaded SemanticData apply");
    assert!(!applied.rebuilt);
    assert_eq!(applied.written, 2);
    assert_eq!(Artboard::rebuilds(), rebuilds);

    let expected_flags = SemanticState::DISABLED.0 | (1 << SemanticDataBase::IS_CHECKED_BIT_OFFSET);
    let (authored, authored_manager) = load_with_tree(expected_flags);
    let authored_sd = authored.loaded(loaded_sd_slot as usize);

    assert_eq!(
        semantic_data_state_flags(&sd_handle),
        semantic_data_state_flags(&authored_sd)
    );
    assert_eq!(
        semantic_node_from_handle(&sd_handle).borrow().state_flags,
        semantic_node_from_handle(&authored_sd).borrow().state_flags
    );
    let cmd_snap = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    let file_snap =
        authored_manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    assert_eq!(cmd_snap.len(), 1);
    assert_eq!(cmd_snap.len(), file_snap.len());
    assert_eq!(cmd_snap[0].state_flags, file_snap[0].state_flags);
    assert_eq!(cmd_snap[0].trait_flags, file_snap[0].trait_flags);
    assert_eq!(cmd_snap[0].label, file_snap[0].label);

    // Hide by command and compare with a file authored with HIDDEN set.
    let applied = live
        .apply(&[Command::Set {
            object: ObjectRef::Loaded(loaded_sd_slot),
            property: key("SemanticData", "isHidden"),
            value: CommandValue::Bool(true),
        }])
        .expect("isHidden = true on file-loaded SemanticData applies");
    assert!(!applied.rebuilt);
    assert_eq!(applied.written, 1);
    assert_eq!(Artboard::rebuilds(), rebuilds);

    let (authored_hidden, authored_hidden_manager) =
        load_with_tree(expected_flags | SemanticState::HIDDEN.0);
    let authored_hidden_sd = authored_hidden.loaded(loaded_sd_slot as usize);
    assert_eq!(
        semantic_data_state_flags(&sd_handle),
        semantic_data_state_flags(&authored_hidden_sd)
    );
    assert_eq!(
        semantic_data_is_excluded(&sd_handle),
        semantic_data_is_excluded(&authored_hidden_sd)
    );
    let cmd_hidden_snap = manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    let file_hidden_snap =
        authored_hidden_manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    assert!(cmd_hidden_snap.is_empty());
    assert_eq!(cmd_hidden_snap, file_hidden_snap);

    // Unhide and clear isChecked by command and compare with a file authored
    // with only DISABLED set.
    let applied = live
        .apply(&[
            Command::Set {
                object: ObjectRef::Loaded(loaded_sd_slot),
                property: key("SemanticData", "isHidden"),
                value: CommandValue::Bool(false),
            },
            Command::Set {
                object: ObjectRef::Loaded(loaded_sd_slot),
                property: key("SemanticData", "isChecked"),
                value: CommandValue::Unsigned(0),
            },
        ])
        .expect("unhide and uncheck on file-loaded SemanticData apply");
    assert!(!applied.rebuilt);
    assert_eq!(applied.written, 2);
    assert_eq!(Artboard::rebuilds(), rebuilds);

    let (authored_disabled, authored_disabled_manager) = load_with_tree(SemanticState::DISABLED.0);
    let authored_disabled_sd = authored_disabled.loaded(loaded_sd_slot as usize);
    assert_eq!(
        semantic_data_state_flags(&sd_handle),
        semantic_data_state_flags(&authored_disabled_sd)
    );
    let cmd_restored_snap =
        manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    let file_restored_snap =
        authored_disabled_manager.with_semantic_manager_mut(|manager| manager.snapshot().to_vec());
    assert_eq!(cmd_restored_snap.len(), 1);
    assert_eq!(cmd_restored_snap.len(), file_restored_snap.len());
    assert_eq!(
        cmd_restored_snap[0].state_flags,
        file_restored_snap[0].state_flags
    );
}

/// Only `isDisabled`, `isChecked`, and `isHidden` are accepted on
/// `SemanticData`: other passthrough properties stay refused as
/// `NotAFileProperty`, a wrong value kind for `isChecked` stays refused as
/// `ValueDoesNotFit`, and setting any of the three on a non-`SemanticData`
/// keeps `PropertyNotOnKind`.
#[test]
fn other_passthroughs_and_non_semantic_targets_remain_refused() {
    let live = Live::load(&semantic_box_file(0)).expect("semantic box file");
    live.frame(0.0);

    // Other SemanticData bitmask passthroughs stay refused on existing and new.
    for other in [
        "isExpandable",
        "isCheckable",
        "isEnablable",
        "isExpanded",
        "isSelected",
        "isToggled",
        "isRequired",
        "isFocused",
        "isLiveRegion",
        "isReadOnly",
        "isModal",
        "isObscured",
        "isMultiline",
    ] {
        let prop = key("SemanticData", other);
        let err = live
            .apply(&[Command::Set {
                object: ObjectRef::Loaded(11),
                property: prop,
                value: CommandValue::Bool(true),
            }])
            .expect_err("other passthrough stays refused on existing");
        assert_eq!(
            err.problem,
            BatchProblem::NotAFileProperty { property: prop },
            "existing SemanticData.{other}"
        );

        let mut create = box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(6)),
            fixtures::RED,
        );
        create.extend([
            Command::Create {
                id: 105,
                kind: kind("SemanticData"),
                parent: Some(ObjectRef::Id(100)),
                after: Some(ObjectRef::Id(103)),
            },
            Command::Set {
                object: ObjectRef::Id(105),
                property: prop,
                value: CommandValue::Bool(true),
            },
        ]);
        let err = live
            .apply(&create)
            .expect_err("other passthrough stays refused on new");
        assert_eq!(
            err.problem,
            BatchProblem::NotAFileProperty { property: prop },
            "new SemanticData.{other}"
        );
    }

    // isChecked is a 2-bit uint8 passthrough, not a bool.
    let checked_key = key("SemanticData", "isChecked");
    let err = live
        .apply(&[Command::Set {
            object: ObjectRef::Loaded(11),
            property: checked_key,
            value: CommandValue::Bool(true),
        }])
        .expect_err("bool value does not fit uint8 isChecked");
    assert_eq!(
        err.problem,
        BatchProblem::ValueDoesNotFit {
            property: checked_key
        }
    );

    // Non-SemanticData objects keep PropertyNotOnKind for all three.
    for (name, value) in [
        ("isDisabled", CommandValue::Bool(true)),
        ("isChecked", CommandValue::Unsigned(1)),
        ("isHidden", CommandValue::Bool(true)),
    ] {
        let prop = key("SemanticData", name);
        let err = live
            .apply(&[Command::Set {
                object: ObjectRef::Loaded(6),
                property: prop,
                value: value.clone(),
            }])
            .expect_err("non-SemanticData existing target is refused");
        assert_eq!(
            err.problem,
            BatchProblem::PropertyNotOnKind {
                kind: LAYOUT_COMPONENT,
                property: prop,
            },
            "existing LayoutComponent.{name}"
        );

        let mut create = box_commands(
            100,
            ObjectRef::Loaded(3),
            Some(ObjectRef::Loaded(6)),
            fixtures::RED,
        );
        create.push(Command::Set {
            object: ObjectRef::Id(100),
            property: prop,
            value,
        });
        let err = live
            .apply(&create)
            .expect_err("non-SemanticData new target is refused");
        assert_eq!(
            err.problem,
            BatchProblem::PropertyNotOnKind {
                kind: LAYOUT_COMPONENT,
                property: prop,
            },
            "new LayoutComponent.{name}"
        );
    }
}
