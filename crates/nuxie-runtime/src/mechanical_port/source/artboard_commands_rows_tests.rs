//! Stage 7 readiness oracle (UNIV-7604): keyed list rows against command-built
//! subtrees under one CSS container.
//!
//! Each test builds the same container and rows two ways:
//! - (A) Keyed list: a CSS-mode page whose `ListContainer` holds an
//!   `ArtboardComponentList` mounting instances of one row artboard by key.
//! - (B) Command-built: the same CSS-mode page with no list object; each row
//!   is a subtree of boxes created by `Command::Create` under `ListContainer`,
//!   with each row key mapped to its command id block.
//!
//! Both sides advance through the same `PagePlayer` frame steps and compare:
//! normalized canonical draw streams, solved world bounds of every row box,
//! hit test and press look, focus traversal order, semantic snapshot order,
//! reorder (instant and with inherited layout transition), insert in the
//! middle, and row exit sampled across its frames.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::super::artboard_commands::BatchPhaseTimings;
use super::key;
use super::kind;
use super::motions::set;
use crate::css_layout::keys::{
    ALIGN_ITEMS, BOX_SIZING, COLUMN_GAP, DISPLAY, FLEX_DIRECTION, HEIGHT_KIND, PADDING_TOP,
    PRESS_BACKGROUND_COLOR, PRESS_OPACITY, PRESS_SCALE, PRESSABLE, WIDTH_KIND,
};
use crate::live_move_fixture::{V, obj, paint_header};
use crate::mechanical_port::source::animation::press_group::PressKind;
use crate::mechanical_port::source::artboard::{Command, CommandId, CommandValue, ObjectRef};
use crate::mechanical_port::source::artboard_component_list::ArtboardComponentList;
use crate::mechanical_port::source::core::CoreHandle;
use crate::mechanical_port::source::focus_data::FocusData;
use crate::mechanical_port::source::generated::{
    event_base::EventBase, layout_component_base::LayoutComponentBase,
    text::text_value_run_base::TextValueRunBase,
    world_transform_component_base::WorldTransformComponentBase,
};
use crate::mechanical_port::source::input::focus_node::FocusNodeRef;
use crate::mechanical_port::source::math::{mat2d::Mat2D, vec2d::Vec2D};
use crate::mechanical_port::source::semantic::semantic_manager::{
    RuntimeSemanticManagerHandle, SemanticManager,
};
use crate::page_player::{
    DriverFault, DriverRound, HostDriver, Output, PagePlayer, Playback, Pointer, PointerKind,
    SceneObject, SceneWriter, Step,
};
use crate::{
    ArtboardInstance, File, RuntimeArtboardInstanceHandle, RuntimeFactoryHandle,
    RuntimeGeometryHitPathSegment, RuntimeListRowKey, host_semantics::source_artboard_global_id,
};
use nuxie_render_api::{PersistentFactory, RecordingFactory};

const FRAME: f32 = 1.0 / 60.0;
const EPS: f32 = 1e-3;

const PAGE_W: f32 = 320.0;
const PAGE_H: f32 = 640.0;
const CONTAINER_W: f32 = 280.0;
const HEADER_H: f32 = 32.0;
const FOOTER_H: f32 = 24.0;
const ROW_H: f32 = 64.0;

const HEADER_COLOR: u32 = 0xff22_3344;
const FOOTER_COLOR: u32 = 0xff55_4433;
const ROW_BG_COLOR: u32 = 0xfff0_f4f8;
const TEXT_COLOR: u32 = 0xff11_2233;
const DEFAULT_BADGE_COLOR: u32 = 0xff88_44aa;
const ACTION_COLOR: u32 = 0xff22_66cc;
const PRESS_BG_COLOR: u32 = 0xffcc_3333;
const FOCUS_COLOR: u32 = 0xff44_8844;

const PHASE_EXITING: f32 = 2.0;
const EXIT_FRAMES: u32 = 30;
const ROW_COMMAND_STRIDE: CommandId = 64;
const FIRST_ROW_ID: CommandId = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayoutTransitionMode {
    None,
    /// `ListContainer` declares a 1.0 s linear transition and each row sets
    /// `LayoutAnimationStyle::Inherit`, matching how `ArtboardComponentList`
    /// cascades its container's transition into every row artboard today.
    InheritedFromContainer,
    /// Each row declares a 1.0 s linear transition directly on its own
    /// `LayoutComponentStyle` (`LayoutAnimationStyle::Custom`).
    OwnOnRow,
}

const ROBOTO: &[u8] = include_bytes!("../../../../../fixtures/fonts/roboto-input.ttf");

/// Page object slots shared by both fixtures (Footer shifts by 1 when the list
/// object is absent).
mod page {
    pub const HEADER: usize = 3;
    pub const CONTAINER: usize = 8;
    pub const LIST: usize = 11;
    pub const KEYED_FOOTER: usize = 12;
    pub const COMMAND_FOOTER: usize = 11;
}

/// Local ids inside the keyed row artboard, mirrored as offsets from `id_base`
/// on the command-built side.
mod row_slot {
    pub const ROOT: usize = 0;
    pub const STYLE: usize = 1;
    pub const CSS: usize = 2;
    pub const FILL: usize = 3;
    pub const BG_COLOR: usize = 4;
    pub const LABEL: usize = 5;
    pub const LABEL_STYLE: usize = 6;
    pub const LABEL_CSS: usize = 7;
    pub const WORDS: usize = 8;
    pub const TEXT_STYLE: usize = 9;
    pub const TEXT_FILL: usize = 10;
    pub const TEXT_COLOR: usize = 11;
    pub const TEXT_RUN: usize = 12;
    pub const TEXT_SEMANTICS: usize = 13;
    pub const ACTION: usize = 14;
    pub const ACTION_STYLE: usize = 15;
    pub const ACTION_CSS: usize = 16;
    pub const ACTION_FILL: usize = 17;
    pub const ACTION_COLOR: usize = 18;
    pub const ACTION_SEMANTICS: usize = 19;
    pub const BADGE: usize = 20;
    pub const BADGE_STYLE: usize = 21;
    pub const BADGE_CSS: usize = 22;
    pub const BADGE_SHAPE: usize = 23;
    pub const BADGE_RECT: usize = 24;
    pub const BADGE_FILL: usize = 25;
    pub const BADGE_COLOR: usize = 26;
    pub const FOCUS: usize = 27;
    pub const FOCUS_STYLE: usize = 28;
    pub const FOCUS_CSS: usize = 29;
    pub const FOCUS_FILL: usize = 30;
    pub const FOCUS_COLOR: usize = 31;
    pub const FOCUS_DATA: usize = 32;
    pub const FOCUS_SEMANTICS: usize = 33;
    pub const EXITED_EVENT: usize = 34;
}

#[derive(Clone, Debug)]
struct RowSpec {
    key: String,
    label: String,
    badge_color: u32,
    action_label: String,
    focus_label: String,
}

impl RowSpec {
    fn for_key(key: &str, badge_color: u32) -> Self {
        Self {
            key: key.to_owned(),
            label: format!("Row {key}"),
            badge_color,
            action_label: format!("Action {key}"),
            focus_label: format!("Focus {key}"),
        }
    }
}

fn default_rows() -> Vec<RowSpec> {
    vec![
        RowSpec::for_key("r0", 0xffcc_3344),
        RowSpec::for_key("r1", 0xff33_aa55),
        RowSpec::for_key("r2", 0xff33_66dd),
    ]
}

// ---- Fixture builders ----

fn empty_state_machine(b: &mut Vec<u8>, name: &str) {
    use V::*;
    obj(b, "StateMachine", &[("name", S(name))]);
    obj(b, "StateMachineLayer", &[("name", S("layer"))]);
    obj(b, "EntryState", &[]);
    obj(b, "AnyState", &[]);
    obj(b, "ExitState", &[]);
}

fn filled_box(
    b: &mut Vec<u8>,
    next: &mut u64,
    parent: u64,
    name: &str,
    style_props: &[(&str, V<'_>)],
    css_props: &[(&str, V<'_>)],
    fill_color: Option<u32>,
) -> u64 {
    use V::*;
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
    let mut style = vec![("parentId", U(id))];
    style.extend_from_slice(style_props);
    obj(b, "LayoutComponentStyle", &style);
    let mut css = vec![("parentId", U(id))];
    css.extend_from_slice(css_props);
    obj(b, "LayoutCssStyle", &css);
    *next += 3;
    if let Some(color) = fill_color {
        obj(b, "Fill", &[("parentId", U(id))]);
        obj(
            b,
            "SolidColor",
            &[("parentId", U(*next)), ("colorValue", Color(color))],
        );
        *next += 2;
    }
    id
}

fn build_page_bytes(keyed_list: bool, transition: LayoutTransitionMode) -> Vec<u8> {
    use V::*;
    let mut b = paint_header();
    obj(&mut b, "Backboard", &[]);
    obj(
        &mut b,
        "FontAsset",
        &[("assetId", U(0)), ("name", S("Roboto"))],
    );
    obj(&mut b, "FileAssetContents", &[("bytes", Bytes(ROBOTO))]);

    // Artboard 0: Page.
    obj(
        &mut b,
        "Artboard",
        &[
            ("name", S("Page")),
            ("width", F(PAGE_W)),
            ("height", F(PAGE_H)),
            ("styleId", U(2)),
        ],
    ); // 0
    obj(&mut b, "LayoutCssStyle", &[("parentId", U(0))]); // 1
    obj(&mut b, "LayoutComponentStyle", &[("parentId", U(0))]); // 2

    let mut next = 3u64;
    let header = filled_box(
        &mut b,
        &mut next,
        0,
        "Header",
        &[],
        &[
            ("widthKind", U(1)),
            ("width", F(CONTAINER_W)),
            ("heightKind", U(1)),
            ("height", F(HEADER_H)),
        ],
        Some(HEADER_COLOR),
    );
    assert_eq!(header, page::HEADER as u64);

    let container_style: &[(&str, V<'_>)] = match transition {
        LayoutTransitionMode::InheritedFromContainer => &[
            ("animationStyleType", U(2)),
            ("interpolationType", U(1)),
            ("interpolationTime", F(1.0)),
        ],
        LayoutTransitionMode::None | LayoutTransitionMode::OwnOnRow => &[],
    };
    let container = filled_box(
        &mut b,
        &mut next,
        0,
        "ListContainer",
        container_style,
        &[
            ("display", U(1)),
            ("flexDirection", U(2)),
            ("widthKind", U(1)),
            ("width", F(CONTAINER_W)),
        ],
        None,
    );
    assert_eq!(container, page::CONTAINER as u64);

    if keyed_list {
        assert_eq!(next, page::LIST as u64);
        obj(
            &mut b,
            "ArtboardComponentList",
            &[
                ("name", S("Rows")),
                ("parentId", U(container)),
                ("rowArtboardId", U(1)),
            ],
        );
        next += 1;
    }

    let footer = filled_box(
        &mut b,
        &mut next,
        0,
        "Footer",
        &[],
        &[
            ("widthKind", U(1)),
            ("width", F(CONTAINER_W)),
            ("heightKind", U(1)),
            ("height", F(FOOTER_H)),
        ],
        Some(FOOTER_COLOR),
    );
    assert_eq!(
        footer,
        if keyed_list {
            page::KEYED_FOOTER as u64
        } else {
            page::COMMAND_FOOTER as u64
        }
    );

    empty_state_machine(&mut b, "page");

    if keyed_list {
        append_row_artboard(&mut b, transition);
    }
    b
}

fn append_row_artboard(b: &mut Vec<u8>, transition: LayoutTransitionMode) {
    use V::*;
    obj(
        b,
        "Artboard",
        &[
            ("name", S("Row")),
            ("width", F(CONTAINER_W)),
            ("height", F(ROW_H)),
            ("styleId", U(row_slot::STYLE as u64)),
        ],
    ); // 0
    match transition {
        LayoutTransitionMode::None => {
            obj(b, "LayoutComponentStyle", &[("parentId", U(0))]); // 1
        }
        LayoutTransitionMode::InheritedFromContainer => {
            obj(
                b,
                "LayoutComponentStyle",
                &[("parentId", U(0)), ("animationStyleType", U(1))],
            ); // 1
        }
        LayoutTransitionMode::OwnOnRow => {
            obj(
                b,
                "LayoutComponentStyle",
                &[
                    ("parentId", U(0)),
                    ("animationStyleType", U(2)),
                    ("interpolationType", U(1)),
                    ("interpolationTime", F(1.0)),
                ],
            ); // 1
        }
    }
    obj(
        b,
        "LayoutCssStyle",
        &[
            ("parentId", U(0)),
            ("display", U(1)),
            ("flexDirection", U(0)),
            ("alignItems", U(2)),
            ("boxSizing", U(1)),
            ("widthKind", U(1)),
            ("width", F(CONTAINER_W)),
            ("heightKind", U(1)),
            ("height", F(ROW_H)),
            ("paddingTop", F(8.0)),
            ("paddingRight", F(12.0)),
            ("paddingBottom", F(8.0)),
            ("paddingLeft", F(12.0)),
            ("columnGap", F(8.0)),
        ],
    ); // 2
    obj(b, "Fill", &[("parentId", U(0))]); // 3
    obj(
        b,
        "SolidColor",
        &[
            ("parentId", U(row_slot::FILL as u64)),
            ("colorValue", Color(ROW_BG_COLOR)),
        ],
    ); // 4

    // Label box with Text + SemanticData.
    let mut next = 5u64;
    let label = filled_box(
        b,
        &mut next,
        0,
        "Label",
        &[],
        &[("widthKind", U(1)), ("width", F(90.0))],
        None,
    );
    assert_eq!(label, row_slot::LABEL as u64);
    assert_eq!(next, row_slot::WORDS as u64);
    obj(b, "Text", &[("name", S("Words")), ("parentId", U(label))]); // 8
    obj(
        b,
        "TextStylePaint",
        &[
            ("parentId", U(row_slot::WORDS as u64)),
            ("fontAssetId", U(0)),
            ("fontSize", F(16.0)),
        ],
    ); // 9
    obj(b, "Fill", &[("parentId", U(row_slot::TEXT_STYLE as u64))]); // 10
    obj(
        b,
        "SolidColor",
        &[
            ("parentId", U(row_slot::TEXT_FILL as u64)),
            ("colorValue", Color(TEXT_COLOR)),
        ],
    ); // 11
    obj(
        b,
        "TextValueRun",
        &[
            ("parentId", U(row_slot::WORDS as u64)),
            ("styleId", U(row_slot::TEXT_STYLE as u64)),
            ("text", S("Row")),
        ],
    ); // 12
    obj(
        b,
        "SemanticData",
        &[("parentId", U(row_slot::WORDS as u64))],
    ); // 13
    next = 14;

    // Pressable Action box placed across the row center (x = 110..174, center 142).
    let action = filled_box(
        b,
        &mut next,
        0,
        "Action",
        &[],
        &[
            ("widthKind", U(1)),
            ("width", F(64.0)),
            ("heightKind", U(1)),
            ("height", F(32.0)),
            ("pressable", U(1)),
            ("pressBackgroundColor", Color(PRESS_BG_COLOR)),
            ("pressOpacity", F(0.7)),
            ("pressScale", F(0.95)),
        ],
        Some(ACTION_COLOR),
    );
    assert_eq!(action, row_slot::ACTION as u64);
    assert_eq!(next, row_slot::ACTION_SEMANTICS as u64);
    obj(
        b,
        "SemanticData",
        &[
            ("parentId", U(action)),
            ("role", U(1)),
            ("label", S("Action")),
        ],
    ); // 19
    next = 20;

    // Badge box with Shape + Rectangle + Fill + SolidColor.
    let badge = filled_box(
        b,
        &mut next,
        0,
        "Badge",
        &[],
        &[
            ("widthKind", U(1)),
            ("width", F(24.0)),
            ("heightKind", U(1)),
            ("height", F(24.0)),
        ],
        None,
    );
    assert_eq!(badge, row_slot::BADGE as u64);
    assert_eq!(next, row_slot::BADGE_SHAPE as u64);
    obj(
        b,
        "Shape",
        &[
            ("name", S("BadgeShape")),
            ("parentId", U(badge)),
            ("x", F(12.0)),
            ("y", F(12.0)),
        ],
    ); // 23
    obj(
        b,
        "Rectangle",
        &[
            ("parentId", U(row_slot::BADGE_SHAPE as u64)),
            ("width", F(24.0)),
            ("height", F(24.0)),
        ],
    ); // 24
    obj(b, "Fill", &[("parentId", U(row_slot::BADGE_SHAPE as u64))]); // 25
    obj(
        b,
        "SolidColor",
        &[
            ("parentId", U(row_slot::BADGE_FILL as u64)),
            ("colorValue", Color(DEFAULT_BADGE_COLOR)),
        ],
    ); // 26
    next = 27;

    // Focusable FocusTarget box with FocusData and SemanticData.
    let focus = filled_box(
        b,
        &mut next,
        0,
        "FocusTarget",
        &[],
        &[
            ("widthKind", U(1)),
            ("width", F(32.0)),
            ("heightKind", U(1)),
            ("height", F(32.0)),
        ],
        Some(FOCUS_COLOR),
    );
    assert_eq!(focus, row_slot::FOCUS as u64);
    assert_eq!(next, row_slot::FOCUS_DATA as u64);
    obj(b, "FocusData", &[("parentId", U(focus))]); // 32
    obj(
        b,
        "SemanticData",
        &[
            ("parentId", U(focus)),
            ("role", U(1)),
            ("label", S("Focus")),
        ],
    ); // 33
    obj(b, "Event", &[("name", S("exited")), ("parentId", U(0))]); // 34

    // Row exit animation: 0.5 s opacity fade 1 -> 0 on the row root, firing "exited".
    obj(
        b,
        "LinearAnimation",
        &[
            ("name", S("exit")),
            ("fps", U(60)),
            ("duration", U(u64::from(EXIT_FRAMES))),
            ("loopValue", U(0)),
        ],
    );
    obj(b, "KeyedObject", &[("objectId", U(0))]);
    obj(
        b,
        "KeyedProperty",
        &[(
            "propertyKey",
            U(u64::from(WorldTransformComponentBase::OPACITY_PROPERTY_KEY)),
        )],
    );
    for (frame, value) in [(0, 1.0), (u64::from(EXIT_FRAMES), 0.0)] {
        obj(
            b,
            "KeyFrameDouble",
            &[
                ("frame", U(frame)),
                ("value", F(value)),
                ("interpolationType", U(1)),
            ],
        );
    }
    obj(
        b,
        "KeyedObject",
        &[("objectId", U(row_slot::EXITED_EVENT as u64))],
    );
    obj(
        b,
        "KeyedProperty",
        &[("propertyKey", U(u64::from(EventBase::TRIGGER_PROPERTY_KEY)))],
    );
    obj(
        b,
        "KeyFrameCallback",
        &[("frame", U(u64::from(EXIT_FRAMES)))],
    );

    // State machine on the row artboard for phase-driven exit.
    obj(b, "StateMachine", &[("name", S("row"))]);
    obj(
        b,
        "StateMachineNumber",
        &[("name", S("phase")), ("value", F(0.0))],
    );
    obj(b, "StateMachineLayer", &[("name", S("exit"))]);
    obj(b, "EntryState", &[]); // 0
    obj(b, "StateTransition", &[("stateToId", U(1))]);
    obj(
        b,
        "TransitionNumberCondition",
        &[
            ("inputId", U(0)),
            ("opValue", U(0)),
            ("value", F(PHASE_EXITING)),
        ],
    );
    obj(b, "AnimationState", &[("animationId", U(0))]); // 1
}

/// Commands that create one row subtree under `ListContainer` (`ObjectRef::Loaded(8)`),
/// matching every object and property of `append_row_artboard`.
fn create_row_commands(
    base: CommandId,
    after: Option<ObjectRef>,
    spec: &RowSpec,
    transition: LayoutTransitionMode,
) -> Vec<Command> {
    let id = |slot: usize| base + slot as CommandId;
    let create =
        |slot: usize, name: &str, parent: ObjectRef, after: Option<ObjectRef>| Command::Create {
            id: id(slot),
            kind: kind(name),
            parent: Some(parent),
            after,
        };
    let set_css = |slot: usize, property: u16, value: CommandValue| Command::Set {
        object: ObjectRef::Id(id(slot)),
        property,
        value,
    };

    let mut commands = Vec::with_capacity(96);

    // Row root box (slots 0..=4).
    commands.push(create(
        row_slot::ROOT,
        "LayoutComponent",
        ObjectRef::Loaded(page::CONTAINER as u32),
        after,
    ));
    commands.push(set(
        id(row_slot::ROOT),
        "Component",
        "name",
        CommandValue::Text("Row".to_owned()),
    ));
    commands.push(create(
        row_slot::STYLE,
        "LayoutComponentStyle",
        ObjectRef::Id(id(row_slot::ROOT)),
        None,
    ));
    commands.push(Command::Set {
        object: ObjectRef::Id(id(row_slot::ROOT)),
        property: LayoutComponentBase::STYLE_ID_PROPERTY_KEY,
        value: CommandValue::Id(ObjectRef::Id(id(row_slot::STYLE))),
    });
    match transition {
        LayoutTransitionMode::None => {}
        LayoutTransitionMode::InheritedFromContainer => {
            commands.push(set(
                id(row_slot::STYLE),
                "LayoutComponentStyle",
                "animationStyleType",
                CommandValue::Unsigned(1),
            ));
        }
        LayoutTransitionMode::OwnOnRow => {
            commands.extend([
                set(
                    id(row_slot::STYLE),
                    "LayoutComponentStyle",
                    "animationStyleType",
                    CommandValue::Unsigned(2),
                ),
                set(
                    id(row_slot::STYLE),
                    "LayoutComponentStyle",
                    "interpolationType",
                    CommandValue::Unsigned(1),
                ),
                set(
                    id(row_slot::STYLE),
                    "LayoutComponentStyle",
                    "interpolationTime",
                    CommandValue::Number(1.0),
                ),
            ]);
        }
    }
    commands.push(create(
        row_slot::CSS,
        "LayoutCssStyle",
        ObjectRef::Id(id(row_slot::ROOT)),
        Some(ObjectRef::Id(id(row_slot::STYLE))),
    ));
    commands.extend([
        set_css(row_slot::CSS, DISPLAY, CommandValue::Unsigned(1)),
        set_css(row_slot::CSS, FLEX_DIRECTION, CommandValue::Unsigned(0)),
        set_css(row_slot::CSS, ALIGN_ITEMS, CommandValue::Unsigned(2)),
        set_css(row_slot::CSS, BOX_SIZING, CommandValue::Unsigned(1)),
        set_css(row_slot::CSS, WIDTH_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::CSS,
            WIDTH_KIND + 1,
            CommandValue::Number(CONTAINER_W),
        ),
        set_css(row_slot::CSS, HEIGHT_KIND, CommandValue::Unsigned(1)),
        set_css(row_slot::CSS, HEIGHT_KIND + 1, CommandValue::Number(ROW_H)),
        set_css(row_slot::CSS, PADDING_TOP, CommandValue::Number(8.0)),
        set_css(row_slot::CSS, PADDING_TOP + 2, CommandValue::Number(12.0)),
        set_css(row_slot::CSS, PADDING_TOP + 4, CommandValue::Number(8.0)),
        set_css(row_slot::CSS, PADDING_TOP + 6, CommandValue::Number(12.0)),
        set_css(row_slot::CSS, COLUMN_GAP, CommandValue::Number(8.0)),
    ]);
    commands.push(create(
        row_slot::FILL,
        "Fill",
        ObjectRef::Id(id(row_slot::ROOT)),
        Some(ObjectRef::Id(id(row_slot::CSS))),
    ));
    commands.push(create(
        row_slot::BG_COLOR,
        "SolidColor",
        ObjectRef::Id(id(row_slot::FILL)),
        None,
    ));
    commands.push(set(
        id(row_slot::BG_COLOR),
        "SolidColor",
        "colorValue",
        CommandValue::Color(ROW_BG_COLOR),
    ));

    // Label box with Text + SemanticData (slots 5..=13).
    commands.push(create(
        row_slot::LABEL,
        "LayoutComponent",
        ObjectRef::Id(id(row_slot::ROOT)),
        Some(ObjectRef::Id(id(row_slot::FILL))),
    ));
    commands.push(set(
        id(row_slot::LABEL),
        "Component",
        "name",
        CommandValue::Text("Label".to_owned()),
    ));
    commands.push(create(
        row_slot::LABEL_STYLE,
        "LayoutComponentStyle",
        ObjectRef::Id(id(row_slot::LABEL)),
        None,
    ));
    commands.push(Command::Set {
        object: ObjectRef::Id(id(row_slot::LABEL)),
        property: LayoutComponentBase::STYLE_ID_PROPERTY_KEY,
        value: CommandValue::Id(ObjectRef::Id(id(row_slot::LABEL_STYLE))),
    });
    commands.push(create(
        row_slot::LABEL_CSS,
        "LayoutCssStyle",
        ObjectRef::Id(id(row_slot::LABEL)),
        Some(ObjectRef::Id(id(row_slot::LABEL_STYLE))),
    ));
    commands.extend([
        set_css(row_slot::LABEL_CSS, WIDTH_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::LABEL_CSS,
            WIDTH_KIND + 1,
            CommandValue::Number(90.0),
        ),
    ]);
    commands.push(create(
        row_slot::WORDS,
        "Text",
        ObjectRef::Id(id(row_slot::LABEL)),
        Some(ObjectRef::Id(id(row_slot::LABEL_CSS))),
    ));
    commands.push(set(
        id(row_slot::WORDS),
        "Component",
        "name",
        CommandValue::Text("Words".to_owned()),
    ));
    commands.push(create(
        row_slot::TEXT_STYLE,
        "TextStylePaint",
        ObjectRef::Id(id(row_slot::WORDS)),
        None,
    ));
    commands.push(set(
        id(row_slot::TEXT_STYLE),
        "TextStylePaint",
        "fontAssetId",
        CommandValue::Asset("Roboto".to_owned()),
    ));
    commands.push(set(
        id(row_slot::TEXT_STYLE),
        "TextStylePaint",
        "fontSize",
        CommandValue::Number(16.0),
    ));
    commands.push(create(
        row_slot::TEXT_FILL,
        "Fill",
        ObjectRef::Id(id(row_slot::TEXT_STYLE)),
        None,
    ));
    commands.push(create(
        row_slot::TEXT_COLOR,
        "SolidColor",
        ObjectRef::Id(id(row_slot::TEXT_FILL)),
        None,
    ));
    commands.push(set(
        id(row_slot::TEXT_COLOR),
        "SolidColor",
        "colorValue",
        CommandValue::Color(TEXT_COLOR),
    ));
    commands.push(create(
        row_slot::TEXT_RUN,
        "TextValueRun",
        ObjectRef::Id(id(row_slot::WORDS)),
        Some(ObjectRef::Id(id(row_slot::TEXT_STYLE))),
    ));
    commands.push(set(
        id(row_slot::TEXT_RUN),
        "TextValueRun",
        "styleId",
        CommandValue::Id(ObjectRef::Id(id(row_slot::TEXT_STYLE))),
    ));
    commands.push(set(
        id(row_slot::TEXT_RUN),
        "TextValueRun",
        "text",
        CommandValue::Text(spec.label.clone()),
    ));
    commands.push(create(
        row_slot::TEXT_SEMANTICS,
        "SemanticData",
        ObjectRef::Id(id(row_slot::WORDS)),
        Some(ObjectRef::Id(id(row_slot::TEXT_RUN))),
    ));

    // Pressable Action box placed across the row center (slots 14..=19).
    commands.push(create(
        row_slot::ACTION,
        "LayoutComponent",
        ObjectRef::Id(id(row_slot::ROOT)),
        Some(ObjectRef::Id(id(row_slot::LABEL))),
    ));
    commands.push(set(
        id(row_slot::ACTION),
        "Component",
        "name",
        CommandValue::Text("Action".to_owned()),
    ));
    commands.push(create(
        row_slot::ACTION_STYLE,
        "LayoutComponentStyle",
        ObjectRef::Id(id(row_slot::ACTION)),
        None,
    ));
    commands.push(Command::Set {
        object: ObjectRef::Id(id(row_slot::ACTION)),
        property: LayoutComponentBase::STYLE_ID_PROPERTY_KEY,
        value: CommandValue::Id(ObjectRef::Id(id(row_slot::ACTION_STYLE))),
    });
    commands.push(create(
        row_slot::ACTION_CSS,
        "LayoutCssStyle",
        ObjectRef::Id(id(row_slot::ACTION)),
        Some(ObjectRef::Id(id(row_slot::ACTION_STYLE))),
    ));
    commands.extend([
        set_css(row_slot::ACTION_CSS, WIDTH_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::ACTION_CSS,
            WIDTH_KIND + 1,
            CommandValue::Number(64.0),
        ),
        set_css(row_slot::ACTION_CSS, HEIGHT_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::ACTION_CSS,
            HEIGHT_KIND + 1,
            CommandValue::Number(32.0),
        ),
        set_css(row_slot::ACTION_CSS, PRESSABLE, CommandValue::Unsigned(1)),
        set_css(
            row_slot::ACTION_CSS,
            PRESS_BACKGROUND_COLOR,
            CommandValue::Color(PRESS_BG_COLOR),
        ),
        set_css(
            row_slot::ACTION_CSS,
            PRESS_OPACITY,
            CommandValue::Number(0.7),
        ),
        set_css(
            row_slot::ACTION_CSS,
            PRESS_SCALE,
            CommandValue::Number(0.95),
        ),
    ]);
    commands.push(create(
        row_slot::ACTION_FILL,
        "Fill",
        ObjectRef::Id(id(row_slot::ACTION)),
        Some(ObjectRef::Id(id(row_slot::ACTION_CSS))),
    ));
    commands.push(create(
        row_slot::ACTION_COLOR,
        "SolidColor",
        ObjectRef::Id(id(row_slot::ACTION_FILL)),
        None,
    ));
    commands.push(set(
        id(row_slot::ACTION_COLOR),
        "SolidColor",
        "colorValue",
        CommandValue::Color(ACTION_COLOR),
    ));
    commands.push(create(
        row_slot::ACTION_SEMANTICS,
        "SemanticData",
        ObjectRef::Id(id(row_slot::ACTION)),
        Some(ObjectRef::Id(id(row_slot::ACTION_FILL))),
    ));
    commands.push(set(
        id(row_slot::ACTION_SEMANTICS),
        "SemanticData",
        "role",
        CommandValue::Unsigned(1),
    ));
    commands.push(set(
        id(row_slot::ACTION_SEMANTICS),
        "SemanticData",
        "label",
        CommandValue::Text(spec.action_label.clone()),
    ));

    // Badge box with Shape + Rectangle + Fill + SolidColor (slots 20..=26).
    commands.push(create(
        row_slot::BADGE,
        "LayoutComponent",
        ObjectRef::Id(id(row_slot::ROOT)),
        Some(ObjectRef::Id(id(row_slot::ACTION))),
    ));
    commands.push(set(
        id(row_slot::BADGE),
        "Component",
        "name",
        CommandValue::Text("Badge".to_owned()),
    ));
    commands.push(create(
        row_slot::BADGE_STYLE,
        "LayoutComponentStyle",
        ObjectRef::Id(id(row_slot::BADGE)),
        None,
    ));
    commands.push(Command::Set {
        object: ObjectRef::Id(id(row_slot::BADGE)),
        property: LayoutComponentBase::STYLE_ID_PROPERTY_KEY,
        value: CommandValue::Id(ObjectRef::Id(id(row_slot::BADGE_STYLE))),
    });
    commands.push(create(
        row_slot::BADGE_CSS,
        "LayoutCssStyle",
        ObjectRef::Id(id(row_slot::BADGE)),
        Some(ObjectRef::Id(id(row_slot::BADGE_STYLE))),
    ));
    commands.extend([
        set_css(row_slot::BADGE_CSS, WIDTH_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::BADGE_CSS,
            WIDTH_KIND + 1,
            CommandValue::Number(24.0),
        ),
        set_css(row_slot::BADGE_CSS, HEIGHT_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::BADGE_CSS,
            HEIGHT_KIND + 1,
            CommandValue::Number(24.0),
        ),
    ]);
    commands.push(create(
        row_slot::BADGE_SHAPE,
        "Shape",
        ObjectRef::Id(id(row_slot::BADGE)),
        Some(ObjectRef::Id(id(row_slot::BADGE_CSS))),
    ));
    commands.push(set(
        id(row_slot::BADGE_SHAPE),
        "Component",
        "name",
        CommandValue::Text("BadgeShape".to_owned()),
    ));
    commands.push(set(
        id(row_slot::BADGE_SHAPE),
        "Node",
        "x",
        CommandValue::Number(12.0),
    ));
    commands.push(set(
        id(row_slot::BADGE_SHAPE),
        "Node",
        "y",
        CommandValue::Number(12.0),
    ));
    commands.push(create(
        row_slot::BADGE_RECT,
        "Rectangle",
        ObjectRef::Id(id(row_slot::BADGE_SHAPE)),
        None,
    ));
    commands.push(set(
        id(row_slot::BADGE_RECT),
        "Rectangle",
        "width",
        CommandValue::Number(24.0),
    ));
    commands.push(set(
        id(row_slot::BADGE_RECT),
        "Rectangle",
        "height",
        CommandValue::Number(24.0),
    ));
    commands.push(create(
        row_slot::BADGE_FILL,
        "Fill",
        ObjectRef::Id(id(row_slot::BADGE_SHAPE)),
        Some(ObjectRef::Id(id(row_slot::BADGE_RECT))),
    ));
    commands.push(create(
        row_slot::BADGE_COLOR,
        "SolidColor",
        ObjectRef::Id(id(row_slot::BADGE_FILL)),
        None,
    ));
    commands.push(set(
        id(row_slot::BADGE_COLOR),
        "SolidColor",
        "colorValue",
        CommandValue::Color(spec.badge_color),
    ));

    // Focusable FocusTarget box with FocusData and SemanticData (slots 27..=33).
    commands.push(create(
        row_slot::FOCUS,
        "LayoutComponent",
        ObjectRef::Id(id(row_slot::ROOT)),
        Some(ObjectRef::Id(id(row_slot::BADGE))),
    ));
    commands.push(set(
        id(row_slot::FOCUS),
        "Component",
        "name",
        CommandValue::Text("FocusTarget".to_owned()),
    ));
    commands.push(create(
        row_slot::FOCUS_STYLE,
        "LayoutComponentStyle",
        ObjectRef::Id(id(row_slot::FOCUS)),
        None,
    ));
    commands.push(Command::Set {
        object: ObjectRef::Id(id(row_slot::FOCUS)),
        property: LayoutComponentBase::STYLE_ID_PROPERTY_KEY,
        value: CommandValue::Id(ObjectRef::Id(id(row_slot::FOCUS_STYLE))),
    });
    commands.push(create(
        row_slot::FOCUS_CSS,
        "LayoutCssStyle",
        ObjectRef::Id(id(row_slot::FOCUS)),
        Some(ObjectRef::Id(id(row_slot::FOCUS_STYLE))),
    ));
    commands.extend([
        set_css(row_slot::FOCUS_CSS, WIDTH_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::FOCUS_CSS,
            WIDTH_KIND + 1,
            CommandValue::Number(32.0),
        ),
        set_css(row_slot::FOCUS_CSS, HEIGHT_KIND, CommandValue::Unsigned(1)),
        set_css(
            row_slot::FOCUS_CSS,
            HEIGHT_KIND + 1,
            CommandValue::Number(32.0),
        ),
    ]);
    commands.push(create(
        row_slot::FOCUS_FILL,
        "Fill",
        ObjectRef::Id(id(row_slot::FOCUS)),
        Some(ObjectRef::Id(id(row_slot::FOCUS_CSS))),
    ));
    commands.push(create(
        row_slot::FOCUS_COLOR,
        "SolidColor",
        ObjectRef::Id(id(row_slot::FOCUS_FILL)),
        None,
    ));
    commands.push(set(
        id(row_slot::FOCUS_COLOR),
        "SolidColor",
        "colorValue",
        CommandValue::Color(FOCUS_COLOR),
    ));
    commands.push(create(
        row_slot::FOCUS_DATA,
        "FocusData",
        ObjectRef::Id(id(row_slot::FOCUS)),
        Some(ObjectRef::Id(id(row_slot::FOCUS_FILL))),
    ));
    commands.push(create(
        row_slot::FOCUS_SEMANTICS,
        "SemanticData",
        ObjectRef::Id(id(row_slot::FOCUS)),
        Some(ObjectRef::Id(id(row_slot::FOCUS_DATA))),
    ));
    commands.push(set(
        id(row_slot::FOCUS_SEMANTICS),
        "SemanticData",
        "role",
        CommandValue::Unsigned(1),
    ));
    commands.push(set(
        id(row_slot::FOCUS_SEMANTICS),
        "SemanticData",
        "label",
        CommandValue::Text(spec.focus_label.clone()),
    ));

    commands
}

/// 0.5 s opacity fade (1 -> 0) definition matching the row artboard's `"exit"`.
fn exit_fade_definition(id: CommandId) -> Vec<Command> {
    let part = |pid: CommandId, name: &str| Command::Create {
        id: pid,
        kind: kind(name),
        parent: None,
        after: None,
    };
    vec![
        part(id, "LinearAnimation"),
        set(id, "LinearAnimation", "fps", CommandValue::Unsigned(60)),
        set(
            id,
            "LinearAnimation",
            "duration",
            CommandValue::Unsigned(EXIT_FRAMES),
        ),
        set(
            id,
            "LinearAnimation",
            "loopValue",
            CommandValue::Unsigned(0),
        ),
        part(id + 1, "KeyedObject"),
        set(id + 1, "KeyedObject", "objectId", CommandValue::Unsigned(0)),
        part(id + 2, "KeyedProperty"),
        set(
            id + 2,
            "KeyedProperty",
            "propertyKey",
            CommandValue::Unsigned(u32::from(WorldTransformComponentBase::OPACITY_PROPERTY_KEY)),
        ),
        part(id + 3, "KeyFrameDouble"),
        set(id + 3, "KeyFrameDouble", "frame", CommandValue::Unsigned(0)),
        set(id + 3, "KeyFrameDouble", "value", CommandValue::Number(1.0)),
        set(
            id + 3,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
        part(id + 4, "KeyFrameDouble"),
        set(
            id + 4,
            "KeyFrameDouble",
            "frame",
            CommandValue::Unsigned(EXIT_FRAMES),
        ),
        set(id + 4, "KeyFrameDouble", "value", CommandValue::Number(0.0)),
        set(
            id + 4,
            "KeyFrameDouble",
            "interpolationType",
            CommandValue::Unsigned(1),
        ),
    ]
}

// ---- Harness ----

struct FnDriver<F>(F);

impl<F> HostDriver for FnDriver<F>
where
    F: FnMut(DriverRound<'_>, &mut SceneWriter<'_>),
{
    fn drive(
        &mut self,
        round: DriverRound<'_>,
        scene: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        (self.0)(round, scene);
        Ok(())
    }
}

struct Side {
    keyed: bool,
    transition: LayoutTransitionMode,
    factory: PersistentFactory<RecordingFactory>,
    artboard: ArtboardInstance,
    playback: Playback,
    player: PagePlayer,
    semantics: RuntimeSemanticManagerHandle,
    /// Ordered live row keys on the command side, and their command id bases.
    command_order: Vec<String>,
    command_bases: HashMap<String, CommandId>,
    next_row_id: CommandId,
    exit_def_id: Option<CommandId>,
}

impl Side {
    fn new(keyed: bool, transition: LayoutTransitionMode) -> Self {
        let bytes = build_page_bytes(keyed, transition);
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("fixture imports");
        let native = file
            .with_file(File::artboard_default)
            .expect("default artboard");
        let semantics = RuntimeSemanticManagerHandle::new(SemanticManager::new());
        native.build_semantic_tree(Some(semantics.clone()), None);
        let mut artboard = ArtboardInstance::from_native_handle(file, 0, native);
        let machine = artboard.state_machine_instance(0).expect("page machine");
        Self {
            keyed,
            transition,
            factory,
            artboard,
            playback: Playback::StateMachine(Box::new(machine)),
            player: PagePlayer::default(),
            semantics,
            command_order: Vec::new(),
            command_bases: HashMap::new(),
            next_row_id: FIRST_ROW_ID,
            exit_def_id: None,
        }
    }

    fn step_with(&mut self, elapsed_seconds: f32, pointers: &[Pointer]) -> Output {
        let mut pending = self
            .player
            .operation(
                &mut self.artboard,
                &mut self.playback,
                Step {
                    elapsed_seconds,
                    pointers: pointers.to_vec(),
                    ..Step::default()
                },
                None,
                &[],
                None,
                None,
                false,
                None,
                |_| (),
            )
            .expect("step succeeds");
        let output = pending.output.take().expect("step output");
        pending.commit();
        output
    }

    fn step(&mut self, elapsed_seconds: f32) -> Output {
        self.step_with(elapsed_seconds, &[])
    }

    fn run_once(
        &mut self,
        elapsed_seconds: f32,
        write: impl FnOnce(&mut SceneWriter<'_>) + 'static,
    ) -> Output {
        let write = RefCell::new(Some(write));
        self.player
            .set_driver(Some(Box::new(FnDriver(
                move |round: DriverRound<'_>, scene: &mut SceneWriter<'_>| {
                    if round.index == 0
                        && let Some(f) = write.borrow_mut().take()
                    {
                        f(scene);
                    }
                },
            ))))
            .expect("set driver");
        let out = self.step(elapsed_seconds);
        self.player.set_driver(None).expect("clear driver");
        out
    }

    fn page_global_id(&self) -> u32 {
        source_artboard_global_id(&self.artboard.native_handle()).expect("page global id")
    }

    fn list_handle(&self) -> CoreHandle {
        self.artboard.native_handle().with_artboard(|ab| {
            ab.base
                .objects()
                .get(page::LIST)
                .cloned()
                .flatten()
                .expect("list handle")
        })
    }

    fn root_object(&self, local_id: usize) -> CoreHandle {
        self.artboard.native_handle().with_artboard(|ab| {
            ab.base
                .objects()
                .get(local_id)
                .cloned()
                .flatten()
                .expect("root object")
        })
    }

    fn row_artboard(&self, key: &str) -> RuntimeArtboardInstanceHandle {
        self.list_handle()
            .with_downcast::<ArtboardComponentList, _>(|list| list.keyed_row(key.as_bytes()))
            .flatten()
            .expect("mounted keyed row")
            .1
    }

    fn row_keys(&self) -> Vec<String> {
        if self.keyed {
            self.list_handle()
                .with_downcast::<ArtboardComponentList, _>(|list| {
                    list.row_keys()
                        .into_iter()
                        .map(|k| String::from_utf8_lossy(k).into_owned())
                        .collect()
                })
                .expect("list")
        } else {
            self.command_order.clone()
        }
    }

    fn populate(&mut self, rows: &[RowSpec]) {
        if self.keyed {
            let page_id = self.page_global_id();
            let list_path = vec![RuntimeGeometryHitPathSegment {
                artboard_global_id: page_id,
                local_id: page::LIST,
            }];
            let specs = rows.to_vec();
            self.run_once(0.0, move |scene| {
                let list = SceneObject::root(page::LIST);
                for spec in &specs {
                    scene
                        .mount_row(&list, spec.key.as_bytes())
                        .expect("mount row");
                    let row_key = vec![RuntimeListRowKey {
                        artboard_global_id: page_id,
                        host_local_id: page::LIST,
                        key: spec.key.as_bytes().into(),
                    }];
                    let row_root = SceneObject::in_rows(list_path.clone(), row_key, 0);
                    scene
                        .apply_commands(&row_root, &per_row_patch_commands(spec))
                        .expect("patch row");
                }
            });
        } else {
            let mut batch = Vec::new();
            let mut after: Option<ObjectRef> = None;
            for spec in rows {
                let base = self.next_row_id;
                self.next_row_id += ROW_COMMAND_STRIDE;
                batch.extend(create_row_commands(base, after, spec, self.transition));
                after = Some(ObjectRef::Id(base));
                self.command_order.push(spec.key.clone());
                self.command_bases.insert(spec.key.clone(), base);
            }
            self.run_once(0.0, move |scene| {
                scene
                    .apply_commands(&SceneObject::root(0), &batch)
                    .expect("create rows");
            });
        }
    }

    fn settle(&mut self) {
        self.step(0.0);
        self.step(FRAME);
        self.step(FRAME);
    }

    fn swap_first_and_third(&mut self, elapsed: f32) {
        let keys = self.row_keys();
        assert!(keys.len() >= 3, "need at least 3 rows to swap 0 and 2");
        let k0 = keys[0].clone();
        let k1 = keys[1].clone();
        let k2 = keys[2].clone();
        if self.keyed {
            self.run_once(elapsed, move |scene| {
                let list = SceneObject::root(page::LIST);
                scene
                    .move_row(&list, k2.as_bytes(), 0)
                    .expect("move row 2 to 0");
                scene
                    .move_row(&list, k0.as_bytes(), 2)
                    .expect("move row 0 to 2");
            });
        } else {
            let id0 = self.command_bases[&k0];
            let id1 = self.command_bases[&k1];
            let id2 = self.command_bases[&k2];
            let container = ObjectRef::Loaded(page::CONTAINER as u32);
            let batch = vec![
                Command::Move {
                    id: ObjectRef::Id(id2),
                    parent: container,
                    after: None,
                },
                Command::Move {
                    id: ObjectRef::Id(id0),
                    parent: container,
                    after: Some(ObjectRef::Id(id1)),
                },
            ];
            self.command_order.swap(0, 2);
            self.run_once(elapsed, move |scene| {
                scene
                    .apply_commands(&SceneObject::root(0), &batch)
                    .expect("swap rows by Move");
            });
        }
    }

    fn insert_at_index_1(&mut self, spec: &RowSpec, elapsed: f32) {
        if self.keyed {
            let page_id = self.page_global_id();
            let list_path = vec![RuntimeGeometryHitPathSegment {
                artboard_global_id: page_id,
                local_id: page::LIST,
            }];
            let spec = spec.clone();
            self.run_once(elapsed, move |scene| {
                let list = SceneObject::root(page::LIST);
                scene
                    .mount_row(&list, spec.key.as_bytes())
                    .expect("mount middle row");
                scene
                    .move_row(&list, spec.key.as_bytes(), 1)
                    .expect("move middle row to index 1");
                let row_key = vec![RuntimeListRowKey {
                    artboard_global_id: page_id,
                    host_local_id: page::LIST,
                    key: spec.key.as_bytes().into(),
                }];
                let row_root = SceneObject::in_rows(list_path, row_key, 0);
                scene
                    .apply_commands(&row_root, &per_row_patch_commands(&spec))
                    .expect("patch middle row");
            });
        } else {
            let after_key = self.command_order[0].clone();
            let after_id = self.command_bases[&after_key];
            let base = self.next_row_id;
            self.next_row_id += ROW_COMMAND_STRIDE;
            let batch =
                create_row_commands(base, Some(ObjectRef::Id(after_id)), spec, self.transition);
            self.command_order.insert(1, spec.key.clone());
            self.command_bases.insert(spec.key.clone(), base);
            self.run_once(elapsed, move |scene| {
                scene
                    .apply_commands(&SceneObject::root(0), &batch)
                    .expect("insert row at index 1");
            });
        }
    }

    fn start_row_exit(&mut self, key: &str) {
        if self.keyed {
            let key_bytes = key.as_bytes().to_vec();
            let started = RefCell::new(false);
            let remove_key = key_bytes.clone();
            // Persistent driver: starts the exit phase in round 0 of the first
            // step, then removes the row as soon as the row reports "exited".
            self.player
                .set_driver(Some(Box::new(FnDriver(
                    move |round: DriverRound<'_>, scene: &mut SceneWriter<'_>| {
                        if round.index == 0 && !*started.borrow() {
                            *started.borrow_mut() = true;
                            let list = SceneObject::root(page::LIST);
                            scene
                                .set_row_input_number(&list, &key_bytes, "phase", PHASE_EXITING)
                                .expect("set phase exiting");
                        }
                        for report in round.reports {
                            let is_exited =
                                report.name.as_deref().is_some_and(|name| name == b"exited");
                            let matches_row = report.context.as_ref().is_some_and(|ctx| {
                                ctx.rows()
                                    .iter()
                                    .any(|row| &*row.key == remove_key.as_slice())
                            });
                            if is_exited && matches_row {
                                let list = SceneObject::root(page::LIST);
                                scene
                                    .remove_row(&list, &remove_key)
                                    .expect("remove exited row");
                            }
                        }
                    },
                ))))
                .expect("set exit driver");
        } else {
            let base = self.command_bases[key];
            let mut batch = Vec::new();
            let def_id = match self.exit_def_id {
                Some(id) => id,
                None => {
                    let id = self.next_row_id;
                    self.next_row_id += ROW_COMMAND_STRIDE;
                    batch.extend(exit_fade_definition(id));
                    self.exit_def_id = Some(id);
                    id
                }
            };
            batch.push(Command::Drop {
                element: ObjectRef::Id(base),
                exit: Some((ObjectRef::Id(def_id), vec![Some(ObjectRef::Id(base))])),
            });
            self.command_order.retain(|k| k != key);
            self.run_once(0.0, move |scene| {
                scene
                    .apply_commands(&SceneObject::root(0), &batch)
                    .expect("drop row with exit");
            });
        }
    }

    fn clear_driver(&mut self) {
        self.player.set_driver(None).expect("clear driver");
    }

    fn canonical_stream(&self) -> String {
        self.factory.borrow_mut().clear();
        let mut renderer = self.factory.borrow().make_renderer();
        self.artboard.native_handle().draw(&mut renderer);
        self.factory
            .borrow()
            .canonical_recording()
            .stream()
            .to_owned()
    }

    fn box_world_bounds(&self, key: Option<&str>, slot: usize) -> [f32; 4] {
        let Some(key) = key else {
            let handle = self.root_object(slot);
            return layout_world_bounds(&handle, Mat2D::identity());
        };
        if self.keyed {
            let list = self.list_handle();
            let (row_index, row_ab) = list
                .with_downcast::<ArtboardComponentList, _>(|list| {
                    let index = list.keyed_row_index(key.as_bytes()).expect("row index");
                    let ab = list.artboard_instance(index).expect("row artboard");
                    (index, ab)
                })
                .expect("list");
            let row_wt = list
                .with_downcast::<ArtboardComponentList, _>(|list| {
                    list.draw_transform_for_index(row_index)
                        .expect("row draw transform")
                })
                .expect("list");
            if slot == row_slot::ROOT {
                let bounds = row_ab.with_artboard(|ab| ab.base.layout_bounds());
                let p0 = row_wt * Vec2D::new(0.0, 0.0);
                let p1 = row_wt * Vec2D::new(bounds.width(), bounds.height());
                return [p0.x, p0.y, p1.x - p0.x, p1.y - p0.y];
            }
            let child = row_ab.with_artboard(|ab| {
                ab.base
                    .objects()
                    .get(slot)
                    .cloned()
                    .flatten()
                    .expect("row child")
            });
            layout_world_bounds(&child, row_wt)
        } else {
            let base = self.command_bases[key];
            let handle = self
                .artboard
                .native_handle()
                .command_object(base + slot as CommandId)
                .expect("command box");
            layout_world_bounds(&handle, Mat2D::identity())
        }
    }

    fn all_world_bounds(&self) -> Vec<(String, [f32; 4])> {
        let mut out = Vec::new();
        out.push((
            "Header".to_owned(),
            self.box_world_bounds(None, page::HEADER),
        ));
        out.push((
            "ListContainer".to_owned(),
            self.box_world_bounds(None, page::CONTAINER),
        ));
        for key in self.row_keys() {
            for (name, slot) in [
                ("Row", row_slot::ROOT),
                ("Label", row_slot::LABEL),
                ("Action", row_slot::ACTION),
                ("Badge", row_slot::BADGE),
                ("FocusTarget", row_slot::FOCUS),
            ] {
                out.push((
                    format!("{key}.{name}"),
                    self.box_world_bounds(Some(&key), slot),
                ));
            }
        }
        let footer_slot = if self.keyed {
            page::KEYED_FOOTER
        } else {
            page::COMMAND_FOOTER
        };
        out.push((
            "Footer".to_owned(),
            self.box_world_bounds(None, footer_slot),
        ));
        out
    }

    fn box_center(&self, key: &str, slot: usize) -> (f32, f32) {
        let [l, t, w, h] = self.box_world_bounds(Some(key), slot);
        (l + w * 0.5, t + h * 0.5)
    }

    fn action_pressed_amount(&self, key: &str) -> f32 {
        let handle = if self.keyed {
            self.row_artboard(key).with_artboard(|ab| {
                ab.base
                    .objects()
                    .get(row_slot::ACTION)
                    .cloned()
                    .flatten()
                    .expect("action box")
            })
        } else {
            let base = self.command_bases[key];
            self.artboard
                .native_handle()
                .command_object(base + row_slot::ACTION as CommandId)
                .expect("action box")
        };
        handle
            .with(|o| o.as_layout_component().expect("box").pressed_amount())
            .expect("live action")
    }

    /// Map a `PressReport` to `(row_key, element_name)` so both sides compare
    /// logical identity.
    fn describe_presses(&self, out: &Output) -> Vec<(String, String, PressKind)> {
        out.presses
            .iter()
            .map(|report| {
                if self.keyed {
                    let row_key = report
                        .rows
                        .first()
                        .map(|r| String::from_utf8_lossy(&r.key).into_owned())
                        .unwrap_or_else(|| "<root>".to_owned());
                    let elem = match report.object {
                        ObjectRef::Loaded(slot) if slot as usize == row_slot::ACTION => {
                            "Action".to_owned()
                        }
                        other => format!("{other:?}"),
                    };
                    (row_key, elem, report.kind)
                } else {
                    match report.object {
                        ObjectRef::Id(id) => {
                            let found = self.command_bases.iter().find_map(|(k, &base)| {
                                if id >= base && id < base + ROW_COMMAND_STRIDE {
                                    let slot = (id - base) as usize;
                                    let elem = match slot {
                                        row_slot::ACTION => "Action".to_owned(),
                                        row_slot::ROOT => "Row".to_owned(),
                                        row_slot::FOCUS => "FocusTarget".to_owned(),
                                        other => format!("slot({other})"),
                                    };
                                    Some((k.clone(), elem))
                                } else {
                                    None
                                }
                            });
                            let (row_key, elem) = found
                                .unwrap_or_else(|| ("<unknown>".to_owned(), format!("id({id})")));
                            (row_key, elem, report.kind)
                        }
                        other => ("<root>".to_owned(), format!("{other:?}"), report.kind),
                    }
                }
            })
            .collect()
    }

    /// Focus traversal order via `focus_next()`, mapped to `(row_key, "FocusTarget")`.
    fn focus_order(&self) -> Vec<String> {
        let mut node_names: Vec<(FocusNodeRef, String)> = Vec::new();
        for key in self.row_keys() {
            let focus_data = if self.keyed {
                self.row_artboard(&key).with_artboard(|ab| {
                    ab.base
                        .objects()
                        .get(row_slot::FOCUS_DATA)
                        .cloned()
                        .flatten()
                        .expect("focus data")
                })
            } else {
                let base = self.command_bases[&key];
                self.artboard
                    .native_handle()
                    .command_object(base + row_slot::FOCUS_DATA as CommandId)
                    .expect("focus data")
            };
            if let Some(node) = focus_data
                .with_downcast::<FocusData, _>(FocusData::existing_focus_node)
                .flatten()
            {
                node_names.push((node, format!("{key}.FocusTarget")));
            }
        }
        let manager = self
            .artboard
            .native_handle()
            .with_artboard(|ab| ab.base.focus_manager())
            .expect("focus manager");
        let mut visited: Vec<FocusNodeRef> = Vec::new();
        manager.with_focus_manager_mut(|m| {
            m.clear_focus();
            for _ in 0..32 {
                if !m.focus_next() {
                    break;
                }
                let Some(node) = m.primary_focus() else {
                    break;
                };
                if visited.iter().any(|seen| Rc::ptr_eq(seen, &node)) {
                    break;
                }
                visited.push(node);
            }
            m.clear_focus();
        });
        visited
            .iter()
            .map(|node| {
                node_names
                    .iter()
                    .find(|(other, _)| Rc::ptr_eq(other, node))
                    .map_or_else(
                        || format!("<other:{}>", node.borrow().name),
                        |(_, name)| name.clone(),
                    )
            })
            .collect()
    }

    /// Semantic snapshot entries in snapshot order: `(role, label, [min_x, min_y, max_x, max_y])`.
    fn semantic_order(&self) -> Vec<(u32, String, [f32; 4])> {
        self.semantics.with_semantic_manager_mut(|manager| {
            manager
                .snapshot()
                .iter()
                .map(|node| {
                    (
                        node.role,
                        node.label.clone(),
                        [node.min_x, node.min_y, node.max_x, node.max_y],
                    )
                })
                .collect()
        })
    }
}

fn per_row_patch_commands(spec: &RowSpec) -> Vec<Command> {
    vec![
        Command::Set {
            object: ObjectRef::Loaded(row_slot::TEXT_RUN as u32),
            property: TextValueRunBase::TEXT_PROPERTY_KEY,
            value: CommandValue::Text(spec.label.clone()),
        },
        Command::Set {
            object: ObjectRef::Loaded(row_slot::BADGE_COLOR as u32),
            property: key("SolidColor", "colorValue"),
            value: CommandValue::Color(spec.badge_color),
        },
        Command::Set {
            object: ObjectRef::Loaded(row_slot::ACTION_SEMANTICS as u32),
            property: key("SemanticData", "label"),
            value: CommandValue::Text(spec.action_label.clone()),
        },
        Command::Set {
            object: ObjectRef::Loaded(row_slot::FOCUS_SEMANTICS as u32),
            property: key("SemanticData", "label"),
            value: CommandValue::Text(spec.focus_label.clone()),
        },
    ]
}

fn layout_world_bounds(handle: &CoreHandle, parent_artboard_wt: Mat2D) -> [f32; 4] {
    let (wt, w, h) = handle
        .with(|o| {
            let layout = o.as_layout_component().expect("LayoutComponent");
            let b = layout.layout_bounds();
            (layout.world_transform(), b.width(), b.height())
        })
        .expect("live LayoutComponent");
    let composed = parent_artboard_wt * wt;
    let p0 = composed * Vec2D::new(0.0, 0.0);
    let p1 = composed * Vec2D::new(w, h);
    [p0.x, p0.y, p1.x - p0.x, p1.y - p0.y]
}

fn ptr(kind: PointerKind, x: f32, y: f32, pointer_id: i32) -> Pointer {
    Pointer {
        kind,
        x,
        y,
        pointer_id,
        timestamp_seconds: 0.0,
    }
}

// ---- Draw stream normalization ----

/// Normalize a `RecordingFactory` canonical stream so only nesting-induced
/// wrapper state disappears:
/// 1. Flatten the renderer's `save` / `restore` / `transform` stack and
///    attach the resolved world transform matrix to every `drawPath`,
///    `drawImage`, and `clipPath`.
/// 2. Track `modulateOpacity` across the same `save` / `restore` stack and
///    attach the effective opacity to every draw command when below 1.0.
/// 3. Strip `clipPath` records that match an empty/full artboard frame clip
///    emitted by a hosted row artboard (only when `strip_artboard_clips` is
///    true and the clip is an axis-aligned rectangle of size `CONTAINER_W x ROW_H`).
/// 4. Strip allocator-dependent `id=<n>,` tokens inside `path={...}` and
///    `paint={...}` while keeping every geometry verb, point, fill rule,
///    color, style, thickness, blend mode, and shader verbatim.
fn normalize_draw_stream(stream: &str, strip_row_artboard_clips: bool) -> Vec<String> {
    let mut matrix_stack = vec![Mat2D::identity()];
    let mut opacity_stack = vec![1.0_f32];
    let mut out = Vec::new();

    for line in stream.lines() {
        if line == "nuxie-canonical-recording-v1" || line.is_empty() {
            continue;
        }
        if line == "save" {
            let m = *matrix_stack.last().expect("matrix stack");
            let o = *opacity_stack.last().expect("opacity stack");
            matrix_stack.push(m);
            opacity_stack.push(o);
            continue;
        }
        if line == "restore" {
            if matrix_stack.len() > 1 {
                matrix_stack.pop();
            }
            if opacity_stack.len() > 1 {
                opacity_stack.pop();
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("transform matrix=[")
            && let Some(inner) = rest.strip_suffix(']')
        {
            let nums: Vec<f32> = inner
                .split(',')
                .map(|part| part.trim().parse::<f32>().expect("matrix float"))
                .collect();
            assert_eq!(nums.len(), 6, "matrix line: {line}");
            let m = Mat2D::new(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]);
            let top = matrix_stack.last_mut().expect("matrix stack");
            *top = *top * m;
            continue;
        }
        if let Some(rest) = line.strip_prefix("modulateOpacity opacity=") {
            let value = rest.trim().parse::<f32>().expect("opacity float");
            let top = opacity_stack.last_mut().expect("opacity stack");
            *top *= value;
            continue;
        }

        let wt = *matrix_stack.last().expect("matrix stack");
        let opacity = *opacity_stack.last().expect("opacity stack");
        let cleaned = normalize_closed_rect_path(&strip_resource_ids(line));

        if strip_row_artboard_clips && is_row_artboard_clip(&cleaned) {
            continue;
        }

        let mat_str = format_mat2d(wt);
        if (opacity - 1.0).abs() > 1e-5 {
            out.push(format!("wt={mat_str} op={:.4} {cleaned}", opacity));
        } else {
            out.push(format!("wt={mat_str} {cleaned}"));
        }
    }
    out
}

/// `Artboard::update_render_path` closes its background rectangle with an
/// implicit closing edge (`verbs=[move,line,line,line,close]`, 4 points),
/// whereas `LayoutComponent::update_css_render_path` emits a redundant final
/// `line` back to `(0,0)` before `close` (`verbs=[move,line,line,line,line,close]`,
/// 5 points ending with `(0,0)`). Canonicalize that redundant closing edge so
/// identical rectangles match.
fn normalize_closed_rect_path(line: &str) -> String {
    const REDUNDANT: &str = "verbs=[move,line,line,line,line,close],points=[(0,0),";
    const IMPLICIT: &str = "verbs=[move,line,line,line,close],points=[(0,0),";
    let Some(start) = line.find(REDUNDANT) else {
        return line.to_owned();
    };
    let rest = &line[start + REDUNDANT.len()..];
    let Some(end_pts) = rest.find("]}") else {
        return line.to_owned();
    };
    let pts = &rest[..end_pts];
    let Some(trimmed) = pts.strip_suffix(",(0,0)") else {
        return line.to_owned();
    };
    format!("{}{IMPLICIT}{trimmed}{}", &line[..start], &rest[end_pts..])
}

fn is_row_artboard_clip(cleaned_line: &str) -> bool {
    let Some(rest) = cleaned_line.strip_prefix("clipPath path={") else {
        return false;
    };
    rest.ends_with(
        "path={verbs=[move,line,line,line,close],points=[(0,0),(280,0),(280,64),(0,64)]}}",
    ) || rest.ends_with(
        "path={verbs=[move,line,line,line,line,close],points=[(0,0),(280,0),(280,64),(0,64),(0,0)]}}",
    )
}

fn strip_resource_ids(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(pos) = rest.find("id=") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 3..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        let after_digits = &after[digits..];
        rest = after_digits.strip_prefix(',').unwrap_or(after_digits);
    }
    out.push_str(rest);
    out
}

fn format_mat2d(m: Mat2D) -> String {
    let v = m.values();
    let fmt = |x: f32| {
        let x = if x.abs() < 1e-5 { 0.0 } else { x };
        format!("{x:.3}")
    };
    format!(
        "[{},{},{},{},{},{}]",
        fmt(v[0]),
        fmt(v[1]),
        fmt(v[2]),
        fmt(v[3]),
        fmt(v[4]),
        fmt(v[5])
    )
}

fn assert_streams_match(keyed: &Side, cmd: &Side, context: &str) {
    let a = normalize_draw_stream(&keyed.canonical_stream(), true);
    let b = normalize_draw_stream(&cmd.canonical_stream(), false);
    if a != b {
        let first = a
            .iter()
            .zip(b.iter())
            .position(|(x, y)| x != y)
            .unwrap_or_else(|| a.len().min(b.len()));
        panic!(
            "{context}: draw stream differs at record {first} (keyed len={}, cmd len={}):\n  keyed: {:?}\n  cmd:   {:?}",
            a.len(),
            b.len(),
            a.get(first),
            b.get(first)
        );
    }
}

fn assert_bounds_match(keyed: &Side, cmd: &Side, context: &str) {
    let a = keyed.all_world_bounds();
    let b = cmd.all_world_bounds();
    assert_eq!(
        a.len(),
        b.len(),
        "{context}: box count differs: keyed={a:?}\ncmd={b:?}"
    );
    for ((name_a, rect_a), (name_b, rect_b)) in a.iter().zip(b.iter()) {
        assert_eq!(name_a, name_b, "{context}: box name order differs");
        for i in 0..4 {
            assert!(
                (rect_a[i] - rect_b[i]).abs() < EPS,
                "{context}: {name_a} world bounds differ: keyed={rect_a:?}, cmd={rect_b:?}"
            );
        }
    }
}

fn assert_semantics_match(keyed: &Side, cmd: &Side, context: &str) {
    let a = keyed.semantic_order();
    let b = cmd.semantic_order();
    assert_eq!(
        a.len(),
        b.len(),
        "{context}: semantic count differs (keyed={}, cmd={}):\n  keyed: {a:?}\n  cmd:   {b:?}",
        a.len(),
        b.len()
    );
    for (idx, ((ra, la, ba), (rb, lb, bb))) in a.iter().zip(b.iter()).enumerate() {
        assert_eq!(
            (ra, la),
            (rb, lb),
            "{context}: semantic node {idx} differs: keyed=({ra}, {la:?}, {ba:?}), cmd=({rb}, {lb:?}, {bb:?})"
        );
        for i in 0..4 {
            assert!(
                (ba[i] - bb[i]).abs() < EPS,
                "{context}: semantic node {idx} ({la}) bounds differ: keyed={ba:?}, cmd={bb:?}"
            );
        }
    }
}

fn assert_focus_match(keyed: &Side, cmd: &Side, context: &str) {
    let a = keyed.focus_order();
    let b = cmd.focus_order();
    assert_eq!(
        a, b,
        "{context}: focus traversal order differs:\n  keyed: {a:?}\n  cmd:   {b:?}"
    );
}

fn assert_hit_and_press_match(keyed: &mut Side, cmd: &mut Side, context: &str) {
    let keys = keyed.row_keys();
    assert_eq!(keys, cmd.row_keys(), "{context}: row keys differ");
    for (idx, key) in keys.iter().enumerate() {
        // Press at the center of each row (x = 140.0, row_y + 32.0), which
        // lands inside that row's Action box (x = 110..174, y = row_y + 16..48).
        let (ax, ay) = keyed.box_center(key, row_slot::ROOT);
        let (bx, by) = cmd.box_center(key, row_slot::ROOT);
        assert!(
            (ax - bx).abs() < EPS && (ay - by).abs() < EPS,
            "{context}: row center for {key} differs: keyed=({ax},{ay}), cmd=({bx},{by})"
        );
        let pid = (idx + 1) as i32;
        let down_a = keyed.step_with(FRAME, &[ptr(PointerKind::Down, ax, ay, pid)]);
        let down_b = cmd.step_with(FRAME, &[ptr(PointerKind::Down, ax, ay, pid)]);
        assert_eq!(
            keyed.describe_presses(&down_a),
            cmd.describe_presses(&down_b),
            "{context}: pointer down presses on {key}"
        );
        // Step through press look ease and confirm pressed amount matches.
        keyed.step(0.12);
        cmd.step(0.12);
        for check_key in &keys {
            let pa = keyed.action_pressed_amount(check_key);
            let pb = cmd.action_pressed_amount(check_key);
            assert!(
                (pa - pb).abs() < EPS,
                "{context}: pressed_amount on {check_key} while pressing {key}: keyed={pa}, cmd={pb}"
            );
            let expected = if check_key == key { 1.0 } else { 0.0 };
            assert!(
                (pa - expected).abs() < EPS,
                "{context}: expected pressed_amount={expected} on {check_key}, got {pa}"
            );
        }

        let up_a = keyed.step_with(FRAME, &[ptr(PointerKind::Up, ax, ay, pid)]);
        let up_b = cmd.step_with(FRAME, &[ptr(PointerKind::Up, ax, ay, pid)]);
        let pa = keyed.describe_presses(&up_a);
        let pb = cmd.describe_presses(&up_b);
        assert_eq!(
            pa, pb,
            "{context}: tap report on {key} differs: keyed={pa:?}, cmd={pb:?}"
        );
        assert_eq!(
            pa,
            vec![(key.clone(), "Action".to_owned(), PressKind::Tap)],
            "{context}: expected tap on {key}.Action"
        );
        keyed.step(0.12);
        cmd.step(0.12);
    }
}

fn make_pair(transition: LayoutTransitionMode) -> (Side, Side) {
    let rows = default_rows();
    let mut keyed = Side::new(true, transition);
    let mut cmd = Side::new(false, transition);
    keyed.populate(&rows);
    cmd.populate(&rows);
    keyed.settle();
    cmd.settle();
    (keyed, cmd)
}

// ---- Comparison tests ----

#[test]
fn at_rest_draw_stream_matches() {
    let (keyed, cmd) = make_pair(LayoutTransitionMode::None);
    assert_streams_match(&keyed, &cmd, "at rest");
}

#[test]
fn at_rest_layout_world_bounds_matches() {
    let (keyed, cmd) = make_pair(LayoutTransitionMode::None);
    assert_bounds_match(&keyed, &cmd, "at rest");
}

#[test]
fn at_rest_hit_test_and_press_look_matches() {
    let (mut keyed, mut cmd) = make_pair(LayoutTransitionMode::None);
    assert_hit_and_press_match(&mut keyed, &mut cmd, "at rest");
}

#[test]
fn at_rest_pressed_box_paints_after_later_rows_in_command_tree() {
    // The keyed list differs because each row artboard is its own stacking boundary.
    let (mut keyed, mut cmd) = make_pair(LayoutTransitionMode::None);
    let (x, y) = keyed.box_center("r0", row_slot::ROOT);
    keyed.step_with(FRAME, &[ptr(PointerKind::Down, x, y, 1)]);
    cmd.step_with(FRAME, &[ptr(PointerKind::Down, x, y, 1)]);
    keyed.step(0.12);
    cmd.step(0.12);

    let keyed_stream = normalize_draw_stream(&keyed.canonical_stream(), true);
    let cmd_stream = normalize_draw_stream(&cmd.canonical_stream(), false);
    assert_eq!(keyed_stream.len(), cmd_stream.len());

    let is_pressed_action =
        |line: &String| line.contains("color=0xffcc3333") && line.contains("op=0.7000");
    let keyed_pos = keyed_stream
        .iter()
        .position(is_pressed_action)
        .expect("pressed Action in keyed stream");
    let cmd_pos = cmd_stream
        .iter()
        .position(is_pressed_action)
        .expect("pressed Action in command stream");
    assert_eq!(
        cmd_pos,
        cmd_stream.len() - 1,
        "pressed Action paints after later rows and Footer in command tree"
    );
    assert!(
        keyed_pos < cmd_pos,
        "keyed row artboard keeps pressed Action before later rows"
    );

    let mut reordered = keyed_stream;
    let pressed = reordered.remove(keyed_pos);
    reordered.push(pressed);
    assert_eq!(
        reordered, cmd_stream,
        "only the pressed Action stacking order changes"
    );
}

#[test]
fn at_rest_focus_order_matches() {
    let (keyed, cmd) = make_pair(LayoutTransitionMode::None);
    assert_focus_match(&keyed, &cmd, "at rest");
}

#[test]
fn at_rest_semantics_order_matches() {
    let (keyed, cmd) = make_pair(LayoutTransitionMode::None);
    assert_semantics_match(&keyed, &cmd, "at rest");
}

#[test]
fn reorder_instant_matches() {
    let (mut keyed, mut cmd) = make_pair(LayoutTransitionMode::None);
    keyed.swap_first_and_third(FRAME);
    cmd.swap_first_and_third(FRAME);
    keyed.settle();
    cmd.settle();
    assert_bounds_match(&keyed, &cmd, "after instant reorder");
    assert_streams_match(&keyed, &cmd, "after instant reorder");
    assert_focus_match(&keyed, &cmd, "after instant reorder");
    assert_semantics_match(&keyed, &cmd, "after instant reorder");
    assert_hit_and_press_match(&mut keyed, &mut cmd, "after instant reorder");
}

fn check_animated_reorder(transition: LayoutTransitionMode, tag: &str) {
    let (mut keyed, mut cmd) = make_pair(transition);
    // Let initial layout settle past the 1.0 s transition window.
    for _ in 0..3 {
        keyed.step(0.5);
        cmd.step(0.5);
    }
    assert_bounds_match(&keyed, &cmd, &format!("{tag} before reorder"));

    keyed.swap_first_and_third(0.0);
    cmd.swap_first_and_third(0.0);

    // Sample across the 1.0 s transition with the same frame steps both ways.
    for step in 0..=12 {
        let dt = if step == 0 { 0.0 } else { 0.1 };
        keyed.step(dt);
        cmd.step(dt);
        let label = format!("{tag} step {step} (dt={dt})");
        assert_bounds_match(&keyed, &cmd, &label);
        assert_streams_match(&keyed, &cmd, &label);
    }
    assert_focus_match(&keyed, &cmd, &format!("{tag} after reorder"));
    assert_semantics_match(&keyed, &cmd, &format!("{tag} after reorder"));
    assert_hit_and_press_match(&mut keyed, &mut cmd, &format!("{tag} after reorder"));
}

#[test]
fn reorder_with_inherited_layout_transition_sampled_over_frames_matches() {
    check_animated_reorder(
        LayoutTransitionMode::InheritedFromContainer,
        "inherited layout transition",
    );
}

#[test]
fn reorder_with_own_layout_transition_sampled_over_frames_matches() {
    check_animated_reorder(LayoutTransitionMode::OwnOnRow, "own layout transition");
}

#[test]
fn insert_middle_matches() {
    let (mut keyed, mut cmd) = make_pair(LayoutTransitionMode::None);
    let mid = RowSpec::for_key("r_mid", 0xffee_8822);
    keyed.insert_at_index_1(&mid, FRAME);
    cmd.insert_at_index_1(&mid, FRAME);
    keyed.settle();
    cmd.settle();
    assert_bounds_match(&keyed, &cmd, "after middle insert");
    assert_streams_match(&keyed, &cmd, "after middle insert");
    assert_focus_match(&keyed, &cmd, "after middle insert");
    assert_semantics_match(&keyed, &cmd, "after middle insert");
    assert_hit_and_press_match(&mut keyed, &mut cmd, "after middle insert");
}

#[test]
fn row_exit_closes_siblings_and_draws_leaving_row_held_in_command_tree() {
    // The keyed list differs because it keeps a leaving row in layout, focus, and semantics until remove_row runs.
    let (mut keyed, mut cmd) = make_pair(LayoutTransitionMode::None);
    let r1_base = cmd.command_bases["r1"];
    let frozen_r1_bounds = cmd.box_world_bounds(Some("r1"), row_slot::ROOT);
    assert_eq!(frozen_r1_bounds, [0.0, 96.0, 280.0, 64.0]);

    keyed.start_row_exit("r1");
    cmd.start_row_exit("r1");

    let mut elapsed_total = 0.0_f32;
    let mut seen_opacities = Vec::new();
    for (idx, dt) in [0.0, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1].into_iter().enumerate() {
        elapsed_total += dt;
        keyed.step(dt);
        cmd.step(dt);

        // Command-built siblings close up on the first frame and stay closed.
        let container = cmd.box_world_bounds(None, page::CONTAINER);
        let r2 = cmd.box_world_bounds(Some("r2"), row_slot::ROOT);
        let footer = cmd.box_world_bounds(None, page::COMMAND_FOOTER);
        assert_eq!(
            container,
            [0.0, 32.0, 280.0, 128.0],
            "sample {idx}: container closed up"
        );
        assert_eq!(r2, [0.0, 96.0, 280.0, 64.0], "sample {idx}: r2 moved up");
        assert_eq!(
            footer,
            [0.0, 160.0, 280.0, 24.0],
            "sample {idx}: footer moved up"
        );

        // Out of focus and semantics at once on the command side.
        assert_eq!(
            cmd.focus_order(),
            vec!["r0.FocusTarget".to_owned(), "r2.FocusTarget".to_owned()],
            "sample {idx}: r1 out of focus"
        );
        assert!(
            cmd.semantic_order()
                .iter()
                .all(|(_, label, _)| !label.contains("r1")),
            "sample {idx}: r1 out of semantics"
        );

        let stream = normalize_draw_stream(&cmd.canonical_stream(), false);
        let r1_badge_line = stream.iter().find(|line| line.contains("color=0xff33aa55"));
        if elapsed_total < 0.49 {
            let r1_handle = cmd
                .artboard
                .native_handle()
                .command_object(r1_base)
                .expect("r1 stays alive while exiting");
            assert_eq!(
                layout_world_bounds(&r1_handle, Mat2D::identity()),
                frozen_r1_bounds,
                "sample {idx}: leaving r1 keeps its frozen bounds"
            );
            let badge_line = r1_badge_line.expect("leaving r1 draws while exiting");
            assert!(
                badge_line.starts_with("wt=[1.000,0.000,0.000,1.000,194.000,116.000]"),
                "sample {idx}: leaving r1 draws at its frozen place, got {badge_line}"
            );
            let opacity = r1_handle
                .with(|o| {
                    o.as_world_transform_component()
                        .expect("transform")
                        .opacity()
                })
                .expect("r1 opacity");
            let expected_opacity = (1.0 - elapsed_total / 0.5).clamp(0.0, 1.0);
            assert!(
                (opacity - expected_opacity).abs() < 1e-2,
                "sample {idx} (t={elapsed_total}): expected opacity {expected_opacity}, got {opacity}"
            );
            seen_opacities.push(opacity);
        } else if elapsed_total > 0.55 {
            assert!(
                cmd.artboard
                    .native_handle()
                    .command_object(r1_base)
                    .is_none(),
                "sample {idx}: r1 dropped after exit ends"
            );
            assert!(
                r1_badge_line.is_none(),
                "sample {idx}: r1 gone from draw stream after exit ends"
            );
        }
    }
    assert!(
        seen_opacities.len() == 5 && seen_opacities.windows(2).all(|w| w[0] > w[1]),
        "exit opacity decreases across sampled frames: {seen_opacities:?}"
    );

    keyed.clear_driver();
    keyed.settle();
    cmd.settle();
    assert_bounds_match(&keyed, &cmd, "after row exit ends");
    assert_streams_match(&keyed, &cmd, "after row exit ends");
    assert_focus_match(&keyed, &cmd, "after row exit ends");
    assert_semantics_match(&keyed, &cmd, "after row exit ends");
}

#[test]
fn row_exit_settled_after_exit_matches() {
    let (mut keyed, mut cmd) = make_pair(LayoutTransitionMode::None);
    keyed.start_row_exit("r1");
    cmd.start_row_exit("r1");

    for dt in [0.0, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1] {
        keyed.step(dt);
        cmd.step(dt);
    }
    keyed.clear_driver();
    keyed.settle();
    cmd.settle();

    assert_bounds_match(&keyed, &cmd, "after row exit settled");
    assert_streams_match(&keyed, &cmd, "after row exit settled");
    assert_focus_match(&keyed, &cmd, "after row exit settled");
    assert_semantics_match(&keyed, &cmd, "after row exit settled");
    assert_hit_and_press_match(&mut keyed, &mut cmd, "after row exit settled");
}

// ---- Timing (report only, no thresholds) ----

fn median_us(mut samples: Vec<Duration>) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2].as_micros()
}

fn time_command_rows(count: usize, runs: usize) -> (u128, u128, u128, u128) {
    let bytes = build_page_bytes(false, LayoutTransitionMode::None);
    let specs: Vec<RowSpec> = (0..count)
        .map(|i| RowSpec::for_key(&format!("k{i}"), DEFAULT_BADGE_COLOR))
        .collect();
    let extra = RowSpec::for_key("extra", DEFAULT_BADGE_COLOR);

    let mut initial_batch = Vec::new();
    let mut after: Option<ObjectRef> = None;
    for (i, spec) in specs.iter().enumerate() {
        let base = FIRST_ROW_ID + (i as CommandId) * ROW_COMMAND_STRIDE;
        initial_batch.extend(create_row_commands(
            base,
            after,
            spec,
            LayoutTransitionMode::None,
        ));
        after = Some(ObjectRef::Id(base));
    }
    let extra_base = FIRST_ROW_ID + (count as CommandId) * ROW_COMMAND_STRIDE;
    let one_more_batch = create_row_commands(extra_base, after, &extra, LayoutTransitionMode::None);

    let mut create_n = Vec::with_capacity(runs);
    let mut advance_n = Vec::with_capacity(runs);
    let mut add_one = Vec::with_capacity(runs);
    let mut advance_one = Vec::with_capacity(runs);

    for _ in 0..runs {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import");
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        artboard.advance_default(0.0);

        let t0 = Instant::now();
        artboard.apply_commands(&initial_batch).expect("create N");
        create_n.push(t0.elapsed());

        let t1 = Instant::now();
        artboard.advance_default(0.0);
        advance_n.push(t1.elapsed());

        let t2 = Instant::now();
        artboard.apply_commands(&one_more_batch).expect("add 1");
        add_one.push(t2.elapsed());

        let t3 = Instant::now();
        artboard.advance_default(0.0);
        advance_one.push(t3.elapsed());
    }

    (
        median_us(create_n),
        median_us(advance_n),
        median_us(add_one),
        median_us(advance_one),
    )
}

fn time_keyed_rows(count: usize, runs: usize) -> (u128, u128, u128, u128) {
    let bytes = build_page_bytes(true, LayoutTransitionMode::None);
    let keys: Vec<Vec<u8>> = (0..count).map(|i| format!("k{i}").into_bytes()).collect();
    let extra_key = b"extra".to_vec();

    let mut mount_n = Vec::with_capacity(runs);
    let mut advance_n = Vec::with_capacity(runs);
    let mut add_one = Vec::with_capacity(runs);
    let mut advance_one = Vec::with_capacity(runs);

    for _ in 0..runs {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import");
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        artboard.advance_default(0.0);
        let list = artboard.with_artboard(|ab| {
            ab.base
                .objects()
                .get(page::LIST)
                .cloned()
                .flatten()
                .expect("list")
        });

        let t0 = Instant::now();
        for key in &keys {
            ArtboardComponentList::mount_keyed_row_occurrence(&list, key, 1).expect("mount");
        }
        ArtboardComponentList::commit_keyed_rows_occurrence(&list);
        mount_n.push(t0.elapsed());

        let t1 = Instant::now();
        artboard.advance_default(0.0);
        advance_n.push(t1.elapsed());

        let t2 = Instant::now();
        ArtboardComponentList::mount_keyed_row_occurrence(&list, &extra_key, 1)
            .expect("mount extra");
        ArtboardComponentList::commit_keyed_rows_occurrence(&list);
        add_one.push(t2.elapsed());

        let t3 = Instant::now();
        artboard.advance_default(0.0);
        advance_one.push(t3.elapsed());
    }

    (
        median_us(mount_n),
        median_us(advance_n),
        median_us(add_one),
        median_us(advance_one),
    )
}

#[test]
#[cfg_attr(not(nuxie_oracle_tests), ignore = "timing: report only")]
fn timing_create_and_rebuild_rows() {
    const RUNS: usize = 21;
    eprintln!(
        "| Rows | Objects (cmd) | Cmd create N (us) | Cmd advance N (us) | Cmd +1 row (us) | Cmd advance +1 (us) | Keyed mount N (us) | Keyed advance N (us) | Keyed +1 row (us) | Keyed advance +1 (us) |"
    );
    eprintln!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    for count in [50usize, 200, 1000] {
        let (cn, can, c1, ca1) = time_command_rows(count, RUNS);
        let (kn, kan, k1, ka1) = time_keyed_rows(count, RUNS);
        let cmd_objects = 16 + count * 34;
        eprintln!(
            "| {count} | {cmd_objects} | {cn} | {can} | {c1} | {ca1} | {kn} | {kan} | {k1} | {ka1} |"
        );
    }
}

struct SmallBatchTimingSummary {
    total_us: u128,
    seating_or_move_us: u128,
    other_us: u128,
    rebuild_us: u128,
    advance_us: u128,
    check_us: u128,
    create_non_seating_us: u128,
    set_and_motion_us: u128,
    post_rebuild_us: u128,
    forget_us: u128,
    collect_special_us: u128,
    clips_and_masks_us: u128,
    tree_cascades_us: u128,
    wire_deps_us: u128,
    derive_drawables_us: u128,
    sort_deps_us: u128,
    draw_targets_us: u128,
    component_graph_us: u128,
    owes_build_us: u128,
}

fn summarize_timings(
    samples: &[BatchPhaseTimings],
    advances: Vec<Duration>,
) -> SmallBatchTimingSummary {
    let med = |f: fn(&BatchPhaseTimings) -> Duration| -> u128 {
        median_us(samples.iter().map(f).collect())
    };
    SmallBatchTimingSummary {
        total_us: med(|s| s.total),
        seating_or_move_us: med(|s| s.seating_or_move),
        other_us: med(|s| s.other),
        rebuild_us: med(|s| s.rebuild),
        advance_us: median_us(advances),
        check_us: med(|s| s.check),
        create_non_seating_us: med(|s| s.create_non_seating),
        set_and_motion_us: med(|s| s.set_and_motion),
        post_rebuild_us: med(|s| s.post_rebuild),
        forget_us: med(|s| s.rebuild_phases.forget),
        collect_special_us: med(|s| s.rebuild_phases.collect_special),
        clips_and_masks_us: med(|s| s.rebuild_phases.clips_and_masks),
        tree_cascades_us: med(|s| s.rebuild_phases.tree_cascades),
        wire_deps_us: med(|s| s.rebuild_phases.wire_dependencies),
        derive_drawables_us: med(|s| s.rebuild_phases.derive_drawables),
        sort_deps_us: med(|s| s.rebuild_phases.sort_dependencies),
        draw_targets_us: med(|s| s.rebuild_phases.draw_targets),
        component_graph_us: med(|s| s.rebuild_phases.component_graph),
        owes_build_us: med(|s| s.rebuild_phases.owes_build_and_clips),
    }
}

fn time_small_batch_workload(
    bytes: &[u8],
    initial_batch: &[Command],
    workload_batch: &[Command],
    runs: usize,
) -> SmallBatchTimingSummary {
    let mut samples = Vec::with_capacity(runs);
    let mut advances = Vec::with_capacity(runs);
    for _ in 0..runs {
        let mut factory = PersistentFactory::new(RecordingFactory::new());
        let file = File::import(
            bytes,
            RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import");
        let artboard = file.with_file(File::artboard_default).expect("artboard");
        artboard.advance_default(0.0);
        artboard
            .apply_commands(initial_batch)
            .expect("initial rows");
        artboard.advance_default(0.0);

        let (_, timings) = artboard
            .apply_commands_timed(workload_batch)
            .expect("workload batch");
        samples.push(timings);

        let t_adv = Instant::now();
        artboard.advance_default(0.0);
        advances.push(t_adv.elapsed());
    }
    summarize_timings(&samples, advances)
}

#[test]
#[cfg_attr(not(nuxie_oracle_tests), ignore = "timing: report only")]
fn timing_small_batch_on_large_tree() {
    const RUNS: usize = 21;
    let bytes = build_page_bytes(false, LayoutTransitionMode::None);
    let container = ObjectRef::Loaded(page::CONTAINER as u32);
    let extra = RowSpec::for_key("extra", DEFAULT_BADGE_COLOR);

    let mut rows_out: Vec<(usize, usize, &'static str, SmallBatchTimingSummary)> = Vec::new();
    for count in [50usize, 200, 1000] {
        let specs: Vec<RowSpec> = (0..count)
            .map(|i| RowSpec::for_key(&format!("k{i}"), DEFAULT_BADGE_COLOR))
            .collect();
        let mut initial_batch = Vec::new();
        let mut after: Option<ObjectRef> = None;
        for (i, spec) in specs.iter().enumerate() {
            let base = FIRST_ROW_ID + (i as CommandId) * ROW_COMMAND_STRIDE;
            initial_batch.extend(create_row_commands(
                base,
                after,
                spec,
                LayoutTransitionMode::None,
            ));
            after = Some(ObjectRef::Id(base));
        }

        let row_ref =
            |i: usize| ObjectRef::Id(FIRST_ROW_ID + (i as CommandId) * ROW_COMMAND_STRIDE);

        // 1. Two-row swap (first and last row) in one batch through apply_moves_unified.
        let swap_batch = vec![
            Command::Move {
                id: row_ref(count - 1),
                parent: container,
                after: None,
            },
            Command::Move {
                id: row_ref(0),
                parent: container,
                after: Some(row_ref(count - 2)),
            },
        ];

        // 2. Reverse all rows in one batch through apply_moves_unified.
        let mut reverse_batch = Vec::with_capacity(count);
        let mut prev_moved: Option<ObjectRef> = None;
        for i in (0..count).rev() {
            let id = row_ref(i);
            reverse_batch.push(Command::Move {
                id,
                parent: container,
                after: prev_moved,
            });
            prev_moved = Some(id);
        }

        // 3. One more row created in its own batch.
        let extra_base = FIRST_ROW_ID + (count as CommandId) * ROW_COMMAND_STRIDE;
        let create_one_batch = create_row_commands(
            extra_base,
            Some(row_ref(count - 1)),
            &extra,
            LayoutTransitionMode::None,
        );

        let objects = 16 + count * 34;
        rows_out.push((
            count,
            objects,
            "two-row swap",
            time_small_batch_workload(&bytes, &initial_batch, &swap_batch, RUNS),
        ));
        rows_out.push((
            count,
            objects,
            "reverse all rows",
            time_small_batch_workload(&bytes, &initial_batch, &reverse_batch, RUNS),
        ));
        rows_out.push((
            count,
            objects,
            "create +1 row",
            time_small_batch_workload(&bytes, &initial_batch, &create_one_batch, RUNS),
        ));
    }

    eprintln!("\n### Split timings (median of {RUNS}, us)\n");
    eprintln!(
        "| Rows | Objects | Workload | Total (us) | Seating/Move walk (us) | Other apply_batch (us) | Rebuild (us) | Next advance (us) |"
    );
    eprintln!("| --- | --- | --- | --- | --- | --- | --- | --- |");
    for (count, objects, name, s) in &rows_out {
        eprintln!(
            "| {count} | {objects} | {name} | {} | {} | {} | {} | {} |",
            s.total_us, s.seating_or_move_us, s.other_us, s.rebuild_us, s.advance_us
        );
    }

    eprintln!("\n### Other apply_batch breakdown (median of {RUNS}, us)\n");
    eprintln!(
        "| Rows | Workload | Check (us) | Create non-seating (us) | Set+motion (us) | Post-rebuild (us) |"
    );
    eprintln!("| --- | --- | --- | --- | --- | --- |");
    for (count, _, name, s) in &rows_out {
        eprintln!(
            "| {count} | {name} | {} | {} | {} | {} |",
            s.check_us, s.create_non_seating_us, s.set_and_motion_us, s.post_rebuild_us
        );
    }

    eprintln!("\n### rebuild_derived_lists breakdown (median of {RUNS}, us)\n");
    eprintln!(
        "| Rows | Workload | Forget | Collect special | Clips+masks | Tree cascades | Wire deps | Derive drawables | Sort deps | Draw targets | Component graph | Owes build+clips |"
    );
    eprintln!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    for (count, _, name, s) in &rows_out {
        eprintln!(
            "| {count} | {name} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            s.forget_us,
            s.collect_special_us,
            s.clips_and_masks_us,
            s.tree_cascades_us,
            s.wire_deps_us,
            s.derive_drawables_us,
            s.sort_deps_us,
            s.draw_targets_us,
            s.component_graph_us,
            s.owes_build_us
        );
    }
}

#[test]
fn rows_small_batch_workloads_take_incremental_path_and_match_full_rebuild() {
    let bytes = build_page_bytes(false, LayoutTransitionMode::None);
    let container = ObjectRef::Loaded(page::CONTAINER as u32);
    let count = 20usize;
    let specs: Vec<RowSpec> = (0..count)
        .map(|i| RowSpec::for_key(&format!("k{i}"), DEFAULT_BADGE_COLOR))
        .collect();
    let mut initial_batch = Vec::new();
    let mut after: Option<ObjectRef> = None;
    for (i, spec) in specs.iter().enumerate() {
        let base = FIRST_ROW_ID + (i as CommandId) * ROW_COMMAND_STRIDE;
        initial_batch.extend(create_row_commands(
            base,
            after,
            spec,
            LayoutTransitionMode::None,
        ));
        after = Some(ObjectRef::Id(base));
    }
    let row_ref = |i: usize| ObjectRef::Id(FIRST_ROW_ID + (i as CommandId) * ROW_COMMAND_STRIDE);
    let swap_batch = vec![
        Command::Move {
            id: row_ref(count - 1),
            parent: container,
            after: None,
        },
        Command::Move {
            id: row_ref(0),
            parent: container,
            after: Some(row_ref(count - 2)),
        },
    ];
    let mut reverse_batch = Vec::with_capacity(count);
    let mut prev_moved: Option<ObjectRef> = None;
    for i in (0..count).rev() {
        let id = row_ref(i);
        reverse_batch.push(Command::Move {
            id,
            parent: container,
            after: prev_moved,
        });
        prev_moved = Some(id);
    }
    let extra = RowSpec::for_key("extra", DEFAULT_BADGE_COLOR);
    let extra_base = FIRST_ROW_ID + (count as CommandId) * ROW_COMMAND_STRIDE;
    let create_one_batch = create_row_commands(
        extra_base,
        Some(row_ref(count - 1)),
        &extra,
        LayoutTransitionMode::None,
    );

    for (name, workload) in [
        ("two-row swap", swap_batch),
        ("reverse all rows", reverse_batch),
        ("create +1 row", create_one_batch),
    ] {
        let mut factory_a = PersistentFactory::new(RecordingFactory::new());
        let file_a = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory_a).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import");
        let ab_a = file_a.with_file(File::artboard_default).expect("artboard");
        ab_a.advance_default(0.0);
        ab_a.apply_commands(&initial_batch).expect("initial a");
        ab_a.advance_default(0.0);

        let mut factory_b = PersistentFactory::new(RecordingFactory::new());
        let file_b = File::import(
            &bytes,
            RuntimeFactoryHandle::from_factory(&mut factory_b).expect("factory"),
            None,
            None,
            None,
        )
        .expect("import");
        let ab_b = file_b.with_file(File::artboard_default).expect("artboard");
        ab_b.advance_default(0.0);
        ab_b.apply_commands(&initial_batch).expect("initial b");
        ab_b.advance_default(0.0);

        let inc_before = super::super::artboard_commands::incremental_rebuild_count();
        ab_a.apply_commands(&workload).expect("workload a");
        assert!(
            super::super::artboard_commands::incremental_rebuild_count() > inc_before,
            "{name} must take the incremental derived-list path"
        );
        ab_a.advance_default(0.0);

        ab_b.apply_commands(&workload).expect("workload b");
        assert_eq!(
            crate::mechanical_port::source::artboard::Artboard::rebuild_derived_lists(
                &ab_b.core_handle(),
            ),
            crate::mechanical_port::source::status_code::StatusCode::Ok
        );
        ab_b.advance_default(0.0);

        factory_a.borrow_mut().clear();
        let mut renderer_a = factory_a.borrow().make_renderer();
        ab_a.draw(&mut renderer_a);
        let stream_a = factory_a.borrow().canonical_recording().stream().to_owned();

        factory_b.borrow_mut().clear();
        let mut renderer_b = factory_b.borrow().make_renderer();
        ab_b.draw(&mut renderer_b);
        let stream_b = factory_b.borrow().canonical_recording().stream().to_owned();

        let snap_a = super::Snapshot::of(&ab_a.core_handle(), stream_a);
        let snap_b = super::Snapshot::of(&ab_b.core_handle(), stream_b);
        assert_eq!(
            snap_a, snap_b,
            "{name}: incremental must match full rebuild"
        );
    }
}
