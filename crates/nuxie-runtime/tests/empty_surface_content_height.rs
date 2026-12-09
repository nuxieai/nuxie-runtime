//! Stage 8: `PagePlayer::content_height` on an empty command-built surface
//! (`File::new_empty_surface`), where root layout trees are created directly
//! on artboard 0 without a `.riv` page artboard or `ArtboardComponentList`.

use std::cell::RefCell;
use std::rc::Rc;

use nuxie_render_api::{PersistentFactory, RecordingFactory};
use nuxie_runtime::keyed_rows_fixture::{Cards, keyed_plans_fixture};
use nuxie_runtime::page_player::{
    DriverFault, DriverRound, ErrorKind, HostDriver, PagePlayer, Playback, SceneObject,
    SceneWriter, Step,
};
use nuxie_runtime::source::artboard::{Command, CommandValue, ObjectRef};
use nuxie_runtime::source::file::File;
use nuxie_runtime::{ArtboardInstance, RuntimeFactoryHandle};
use nuxie_schema::definition_by_name;

const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/roboto-input.ttf");

fn kind(name: &str) -> u16 {
    definition_by_name(name)
        .unwrap_or_else(|| panic!("unknown schema type {name}"))
        .type_key
        .int
}

fn prop(type_name: &str, prop_name: &str) -> u16 {
    let definition =
        definition_by_name(type_name).unwrap_or_else(|| panic!("unknown schema type {type_name}"));
    definition
        .properties
        .iter()
        .chain(definition.ancestors.iter().flat_map(|ancestor| {
            definition_by_name(ancestor)
                .expect("ancestor exists")
                .properties
                .iter()
        }))
        .find(|property| property.name == prop_name)
        .unwrap_or_else(|| panic!("unknown schema property {type_name}.{prop_name}"))
        .key
        .int
}

fn column_commands(
    base: u64,
    parent: ObjectRef,
    after: Option<ObjectRef>,
    padding: f32,
    gap: f32,
    item_heights: &[f32],
) -> Vec<Command> {
    let col = base;
    let style = base + 1;
    let css = base + 2;
    let mut cmds = vec![
        Command::Create {
            id: col,
            kind: kind("LayoutComponent"),
            parent: Some(parent),
            after,
        },
        Command::Create {
            id: style,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(col)),
            after: None,
        },
        Command::Create {
            id: css,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(col)),
            after: Some(ObjectRef::Id(style)),
        },
        Command::Set {
            object: ObjectRef::Id(col),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(style)),
        },
        Command::Set {
            object: ObjectRef::Id(css),
            property: prop("LayoutCssStyle", "display"),
            value: CommandValue::Unsigned(1), // flex
        },
        Command::Set {
            object: ObjectRef::Id(css),
            property: prop("LayoutCssStyle", "flexDirection"),
            value: CommandValue::Unsigned(2), // column
        },
        Command::Set {
            object: ObjectRef::Id(css),
            property: prop("LayoutCssStyle", "paddingTop"),
            value: CommandValue::Number(padding),
        },
        Command::Set {
            object: ObjectRef::Id(css),
            property: prop("LayoutCssStyle", "paddingBottom"),
            value: CommandValue::Number(padding),
        },
        Command::Set {
            object: ObjectRef::Id(css),
            property: prop("LayoutCssStyle", "rowGap"),
            value: CommandValue::Number(gap),
        },
    ];
    let mut prev = ObjectRef::Id(css);
    for (i, &h) in item_heights.iter().enumerate() {
        let item = base + 10 + (i as u64) * 3;
        let item_style = item + 1;
        let item_css = item + 2;
        cmds.extend([
            Command::Create {
                id: item,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Id(col)),
                after: Some(prev),
            },
            Command::Create {
                id: item_style,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(item)),
                after: None,
            },
            Command::Create {
                id: item_css,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(item)),
                after: Some(ObjectRef::Id(item_style)),
            },
            Command::Set {
                object: ObjectRef::Id(item),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(item_style)),
            },
            Command::Set {
                object: ObjectRef::Id(item_css),
                property: prop("LayoutCssStyle", "heightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(item_css),
                property: prop("LayoutCssStyle", "height"),
                value: CommandValue::Number(h),
            },
        ]);
        prev = ObjectRef::Id(item);
    }
    cmds
}

struct BatchDriver {
    pending: Rc<RefCell<Vec<Vec<Command>>>>,
}

impl HostDriver for BatchDriver {
    fn drive(
        &mut self,
        _round: DriverRound<'_>,
        writer: &mut SceneWriter<'_>,
    ) -> Result<(), DriverFault> {
        let batches: Vec<Vec<Command>> = self.pending.borrow_mut().drain(..).collect();
        for commands in batches {
            writer
                .apply_commands(&SceneObject::root(0), &commands)
                .expect("command batch applies");
        }
        Ok(())
    }
}

#[test]
fn empty_surface_content_height_tracks_awake_roots_scroll_sleep_and_resize() {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::new_empty_surface(
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        390.0,
        400.0,
        None,
    );
    file.with_file_mut(|f| {
        assert_eq!(f.register_font("body-font", FONT), Ok((0, true)));
    });
    let mut board = ArtboardInstance::from_native(file, 0).expect("empty surface artboard");
    let root = board.native_handle();
    let machine = board
        .default_state_machine_instance()
        .expect("empty surface includes default state machine");
    let mut playback = Playback::StateMachine(Box::new(machine));

    let pending: Rc<RefCell<Vec<Vec<Command>>>> = Rc::new(RefCell::new(Vec::new()));
    let player = PagePlayer::default();
    player
        .set_driver(Some(Box::new(BatchDriver {
            pending: pending.clone(),
        })))
        .expect("set driver");

    // 1. Empty surface with no layout children: NotFound both before and after stepping.
    assert_eq!(
        player
            .content_height(&board)
            .expect_err("no root layout child yet")
            .kind,
        ErrorKind::NotFound
    );
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("empty step");
    assert_eq!(
        player
            .content_height(&board)
            .expect_err("still no root layout child")
            .kind,
        ErrorKind::NotFound
    );

    // 2. Short sheet column (24 + 40 + 12 + 60 + 24 = 160 < viewport 400).
    let short_cmds = column_commands(100, ObjectRef::Loaded(0), None, 24.0, 12.0, &[40.0, 60.0]);
    pending.borrow_mut().push(short_cmds);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle short column");

    factory.borrow_mut().clear();
    let mut renderer = factory.borrow().make_renderer();
    board.draw(&mut renderer);
    let drawn_before = factory.borrow().canonical_recording().stream().to_owned();
    let serial = root.with_artboard(|b| b.change_serial());

    let short_height = player.content_height(&board).expect("short height");
    assert!((short_height - 160.0).abs() < 0.05, "{short_height}");
    assert_eq!(root.with_artboard(|b| b.change_serial()), serial);
    assert_eq!(
        player.content_height(&board).expect("cached short height"),
        short_height
    );
    factory.borrow_mut().clear();
    let mut renderer = factory.borrow().make_renderer();
    board.draw(&mut renderer);
    assert_eq!(
        factory.borrow().canonical_recording().stream(),
        drawn_before
    );

    // 3. Push a taller column (24 + 8*90 + 7*12 + 24 = 852 > viewport 400) and sleep row 1.
    let mut tall_cmds = column_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        24.0,
        12.0,
        &[90.0; 8],
    );
    tall_cmds.push(Command::Sleep {
        ids: vec![ObjectRef::Id(100)],
        asleep: true,
    });
    pending.borrow_mut().push(tall_cmds);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle tall column");
    let tall_height = player.content_height(&board).expect("tall height");
    assert!((tall_height - 852.0).abs() < 0.05, "{tall_height}");

    // 4. Push a scroll container (height="100%", overflowY=scroll) wrapping the same tall column
    //    and sleep row 2: content_height must return the full 852 content height.
    let mut scroll_cmds = vec![
        Command::Create {
            id: 300,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(200)),
        },
        Command::Create {
            id: 301,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(300)),
            after: None,
        },
        Command::Create {
            id: 302,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(300)),
            after: Some(ObjectRef::Id(301)),
        },
        Command::Set {
            object: ObjectRef::Id(300),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(301)),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "heightPercent"),
            value: CommandValue::Number(100.0),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "overflowY"),
            value: CommandValue::Unsigned(2), // scroll
        },
        Command::Create {
            id: 303,
            kind: kind("ScrollConstraint"),
            parent: Some(ObjectRef::Id(300)),
            after: Some(ObjectRef::Id(302)),
        },
        Command::Set {
            object: ObjectRef::Id(303),
            property: prop("ScrollConstraint", "directionValue"),
            value: CommandValue::Unsigned(1), // vertical
        },
    ];
    scroll_cmds.extend(column_commands(
        310,
        ObjectRef::Id(300),
        Some(ObjectRef::Id(303)),
        24.0,
        12.0,
        &[90.0; 8],
    ));
    scroll_cmds.push(Command::Sleep {
        ids: vec![ObjectRef::Id(200)],
        asleep: true,
    });
    pending.borrow_mut().push(scroll_cmds);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle scroll");
    let scroll_height = player.content_height(&board).expect("scroll height");
    assert!(
        (scroll_height - tall_height).abs() < 0.05,
        "scroll height=\"100%\" must measure full content height: {scroll_height} vs {tall_height}"
    );

    // 5. Sleep the only remaining awake root: NotFound.
    pending.borrow_mut().push(vec![Command::Sleep {
        ids: vec![ObjectRef::Id(300)],
        asleep: true,
    }]);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("step all asleep");
    assert_eq!(
        player
            .content_height(&board)
            .expect_err("all roots asleep")
            .kind,
        ErrorKind::NotFound
    );

    // 6. Wake row 1 (short column): returns 160 again after stepping.
    pending.borrow_mut().push(vec![Command::Sleep {
        ids: vec![ObjectRef::Id(100)],
        asleep: false,
    }]);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle woke short");
    let woke_height = player.content_height(&board).expect("woke height");
    assert!((woke_height - 160.0).abs() < 0.05, "{woke_height}");

    // 7. Wrapping text responds to artboard width changes without mutating drawn state.
    let text_cmds = vec![
        Command::Create {
            id: 400,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(300)),
        },
        Command::Create {
            id: 401,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(400)),
            after: None,
        },
        Command::Create {
            id: 402,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(400)),
            after: Some(ObjectRef::Id(401)),
        },
        Command::Set {
            object: ObjectRef::Id(400),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(401)),
        },
        Command::Create {
            id: 403,
            kind: kind("Text"),
            parent: Some(ObjectRef::Id(400)),
            after: Some(ObjectRef::Id(402)),
        },
        Command::Set {
            object: ObjectRef::Id(403),
            property: prop("Text", "sizingValue"),
            value: CommandValue::Unsigned(1), // autoHeight (wrap to available width)
        },
        Command::Create {
            id: 404,
            kind: kind("TextStylePaint"),
            parent: Some(ObjectRef::Id(403)),
            after: None,
        },
        Command::Set {
            object: ObjectRef::Id(404),
            property: prop("TextStyle", "fontSize"),
            value: CommandValue::Number(18.0),
        },
        Command::Set {
            object: ObjectRef::Id(404),
            property: prop("TextStyle", "fontAssetId"),
            value: CommandValue::Asset("body-font".to_owned()),
        },
        Command::Create {
            id: 405,
            kind: kind("TextValueRun"),
            parent: Some(ObjectRef::Id(403)),
            after: Some(ObjectRef::Id(404)),
        },
        Command::Set {
            object: ObjectRef::Id(405),
            property: prop("TextValueRun", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(404)),
        },
        Command::Set {
            object: ObjectRef::Id(405),
            property: prop("TextValueRun", "text"),
            value: CommandValue::Text(
                "One two three four five six seven eight nine ten eleven twelve.".to_owned(),
            ),
        },
        Command::Sleep {
            ids: vec![ObjectRef::Id(100)],
            asleep: true,
        },
    ];
    pending.borrow_mut().push(text_cmds);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle text");
    let wide_text_height = player.content_height(&board).expect("wide text height");
    board.set_artboard_dimensions(140.0, 400.0);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle resized width");
    let narrow_text_height = player.content_height(&board).expect("narrow text height");
    assert!(
        narrow_text_height > wide_text_height + 10.0,
        "narrower page width must wrap text taller: wide={wide_text_height}, narrow={narrow_text_height}"
    );

    // 8. Non-empty-surface .riv artboard without a page list is still rejected with InvalidArgument.
    let mut riv_factory = PersistentFactory::new(RecordingFactory::new());
    let riv_file = File::import(
        &keyed_plans_fixture(Cards::WithBanner),
        RuntimeFactoryHandle::from_factory(&mut riv_factory).expect("riv factory"),
        None,
        None,
        None,
    )
    .expect("import non-page riv fixture");
    let riv_board = ArtboardInstance::from_native(riv_file, 0).expect("riv artboard");
    assert_eq!(
        player
            .content_height(&riv_board)
            .expect_err("non-page .riv root must still fail")
            .kind,
        ErrorKind::InvalidArgument
    );
}

#[test]
fn empty_surface_content_height_handles_multi_root_absolute_overlays_display_none_and_margins() {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::new_empty_surface(
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        390.0,
        400.0,
        None,
    );
    file.with_file_mut(|f| {
        assert_eq!(f.register_font("body-font", FONT), Ok((0, true)));
    });
    let mut board = ArtboardInstance::from_native(file, 0).expect("empty surface artboard");
    let root = board.native_handle();
    let machine = board
        .default_state_machine_instance()
        .expect("empty surface includes default state machine");
    let mut playback = Playback::StateMachine(Box::new(machine));

    let pending: Rc<RefCell<Vec<Vec<Command>>>> = Rc::new(RefCell::new(Vec::new()));
    let player = PagePlayer::default();
    player
        .set_driver(Some(Box::new(BatchDriver {
            pending: pending.clone(),
        })))
        .expect("set driver");

    // 1. Multi-root in-flow sheet (80pt header + 160pt body under artboard 0):
    //    both in-flow sibling roots contribute to the sheet's height (80 + 160 = 240).
    let mut multi_root = column_commands(100, ObjectRef::Loaded(0), None, 0.0, 0.0, &[80.0]);
    multi_root.extend(column_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        24.0,
        12.0,
        &[40.0, 60.0],
    ));
    pending.borrow_mut().push(multi_root);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle multi-root sheet");

    let serial = root.with_artboard(|b| b.change_serial());
    let multi_height = player.content_height(&board).expect("multi-root height");
    assert!(
        (multi_height - 240.0).abs() < 0.05,
        "multi-root in-flow sheet must measure 80 + 160 = 240, not 160: got {multi_height}"
    );
    assert_eq!(root.with_artboard(|b| b.change_serial()), serial);

    // 2. Trailing display: none root after visible in-flow content:
    //    must skip display: none and still measure 240 (not 0).
    let mut hidden_trailing = column_commands(
        250,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(200)),
        0.0,
        0.0,
        &[50.0],
    );
    hidden_trailing.push(Command::Set {
        object: ObjectRef::Id(252),
        property: prop("LayoutCssStyle", "display"),
        value: CommandValue::Unsigned(3), // Display::None
    });
    pending.borrow_mut().push(hidden_trailing);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle trailing display: none");
    let with_hidden = player
        .content_height(&board)
        .expect("height ignoring trailing display: none");
    assert!(
        (with_hidden - 240.0).abs() < 0.05,
        "trailing display: none root must be ignored (expected 240): got {with_hidden}"
    );

    // 3. Multi-root sheet (80pt header + 160pt body = 240pt) WITH a trailing
    //    position: absolute badge/overlay (24pt): because awake in-flow roots exist,
    //    content_height measures the sheet's flow height (240pt, NOT the 24pt badge).
    let mut abs_badge = column_commands(
        300,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(250)),
        0.0,
        0.0,
        &[24.0],
    );
    abs_badge.extend([
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "position"),
            value: CommandValue::Unsigned(2), // absolute
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetTopKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetTop"),
            value: CommandValue::Number(8.0),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetRightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetRight"),
            value: CommandValue::Number(8.0),
        },
    ]);
    pending.borrow_mut().push(abs_badge);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle multi-root sheet with trailing absolute badge");
    let sheet_with_badge = player
        .content_height(&board)
        .expect("multi-root sheet with trailing absolute badge height");
    assert!(
        (sheet_with_badge - 240.0).abs() < 0.05,
        "multi-root sheet with trailing absolute badge must measure 240, not badge height 24: got {sheet_with_badge}"
    );

    // 4. Sleep in-flow roots so only position: absolute roots remain awake:
    //    push a 160pt inset:0 absolute sheet and a 600pt absolute sheet, verifying
    //    the topmost awake absolute root is measured (not 0 and not their sum).
    let mut abs_sheet = column_commands(
        320,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(300)),
        24.0,
        12.0,
        &[40.0, 60.0],
    );
    abs_sheet.extend([
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "position"),
            value: CommandValue::Unsigned(2), // absolute
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetTopKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetTop"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetBottomKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetBottom"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetLeftKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetLeft"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetRightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(322),
            property: prop("LayoutCssStyle", "insetRight"),
            value: CommandValue::Number(0.0),
        },
        Command::Sleep {
            ids: vec![ObjectRef::Id(100), ObjectRef::Id(200), ObjectRef::Id(250)],
            asleep: true,
        },
    ]);
    pending.borrow_mut().push(abs_sheet);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle lone-style absolute sheet");
    let abs_sheet_height = player
        .content_height(&board)
        .expect("topmost absolute sheet height");
    assert!(
        (abs_sheet_height - 160.0).abs() < 0.05,
        "position: absolute; inset: 0 sheet must measure 160, not 0: got {abs_sheet_height}"
    );

    // Push a second awake position: absolute sheet (600pt) on top: measures 600.
    let mut abs_tall = column_commands(
        350,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(320)),
        0.0,
        0.0,
        &[600.0],
    );
    abs_tall.push(Command::Set {
        object: ObjectRef::Id(352),
        property: prop("LayoutCssStyle", "position"),
        value: CommandValue::Unsigned(2), // absolute
    });
    pending.borrow_mut().push(abs_tall);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle second absolute sheet on top");
    let abs_tall_height = player
        .content_height(&board)
        .expect("topmost absolute sheet height");
    assert!(
        (abs_tall_height - 600.0).abs() < 0.05,
        "topmost absolute sheet must measure 600: got {abs_tall_height}"
    );

    // Moving the 160pt absolute sheet back to top makes it the measured row again.
    pending.borrow_mut().push(vec![Command::Move {
        id: ObjectRef::Id(320),
        parent: ObjectRef::Loaded(0),
        after: Some(ObjectRef::Id(350)),
    }]);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("move 160pt absolute sheet to top");
    let moved_abs = player
        .content_height(&board)
        .expect("moved absolute height");
    assert!((moved_abs - 160.0).abs() < 0.05, "{moved_abs}");

    // Sleep lower absolute roots so the 160pt absolute sheet is the lone awake root: still 160.
    pending.borrow_mut().push(vec![Command::Sleep {
        ids: vec![ObjectRef::Id(300), ObjectRef::Id(350)],
        asleep: true,
    }]);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("sleep lower absolute roots");
    let lone_abs = player.content_height(&board).expect("lone absolute height");
    assert!(
        (lone_abs - 160.0).abs() < 0.05,
        "lone position: absolute sheet must measure 160, not 0: got {lone_abs}"
    );

    // 5. Top sheet root with vertical margins (12 top + 132 content + 16 bottom = 160).
    let mut margin_cmds = column_commands(
        400,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(320)),
        0.0,
        0.0,
        &[132.0],
    );
    margin_cmds.extend([
        Command::Set {
            object: ObjectRef::Id(402),
            property: prop("LayoutCssStyle", "marginTopKind"),
            value: CommandValue::Unsigned(0), // length/percent (not auto)
        },
        Command::Set {
            object: ObjectRef::Id(402),
            property: prop("LayoutCssStyle", "marginTop"),
            value: CommandValue::Number(12.0),
        },
        Command::Set {
            object: ObjectRef::Id(402),
            property: prop("LayoutCssStyle", "marginBottomKind"),
            value: CommandValue::Unsigned(0), // length/percent (not auto)
        },
        Command::Set {
            object: ObjectRef::Id(402),
            property: prop("LayoutCssStyle", "marginBottom"),
            value: CommandValue::Number(16.0),
        },
    ]);
    pending.borrow_mut().push(margin_cmds);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle margined sheet");
    let margin_height = player
        .content_height(&board)
        .expect("margined sheet height");
    assert!(
        (margin_height - 160.0).abs() < 0.05,
        "top sheet vertical margins must be included (12 + 132 + 16 = 160): got {margin_height}"
    );

    // 6. Awake root that is only display: none (no visible awake siblings) returns 0.0.
    pending.borrow_mut().push(vec![
        Command::Sleep {
            ids: vec![ObjectRef::Id(320), ObjectRef::Id(400)],
            asleep: true,
        },
        Command::Sleep {
            ids: vec![ObjectRef::Id(250)],
            asleep: false,
        },
    ]);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle only display: none root");
    let only_hidden = player
        .content_height(&board)
        .expect("only display: none root returns 0");
    assert!(only_hidden.abs() < 0.05, "{only_hidden}");

    // 6. position: absolute sheet with horizontal insets (left: 48px, right: 48px, width: auto)
    //    on a 390pt surface must wrap text at 294pt (NOT 390pt).
    let sample_text =
        "One two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen.";
    let make_text_box = |base: u64, after: ObjectRef, extra: Vec<Command>| {
        let mut cmds = vec![
            Command::Create {
                id: base,
                kind: kind("LayoutComponent"),
                parent: Some(ObjectRef::Loaded(0)),
                after: Some(after),
            },
            Command::Create {
                id: base + 1,
                kind: kind("LayoutComponentStyle"),
                parent: Some(ObjectRef::Id(base)),
                after: None,
            },
            Command::Create {
                id: base + 2,
                kind: kind("LayoutCssStyle"),
                parent: Some(ObjectRef::Id(base)),
                after: Some(ObjectRef::Id(base + 1)),
            },
            Command::Set {
                object: ObjectRef::Id(base),
                property: prop("LayoutComponent", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(base + 1)),
            },
            Command::Create {
                id: base + 3,
                kind: kind("Text"),
                parent: Some(ObjectRef::Id(base)),
                after: Some(ObjectRef::Id(base + 2)),
            },
            Command::Set {
                object: ObjectRef::Id(base + 3),
                property: prop("Text", "sizingValue"),
                value: CommandValue::Unsigned(1), // autoHeight
            },
            Command::Create {
                id: base + 4,
                kind: kind("TextStylePaint"),
                parent: Some(ObjectRef::Id(base + 3)),
                after: None,
            },
            Command::Set {
                object: ObjectRef::Id(base + 4),
                property: prop("TextStyle", "fontSize"),
                value: CommandValue::Number(18.0),
            },
            Command::Set {
                object: ObjectRef::Id(base + 4),
                property: prop("TextStyle", "fontAssetId"),
                value: CommandValue::Asset("body-font".to_owned()),
            },
            Command::Create {
                id: base + 5,
                kind: kind("TextValueRun"),
                parent: Some(ObjectRef::Id(base + 3)),
                after: Some(ObjectRef::Id(base + 4)),
            },
            Command::Set {
                object: ObjectRef::Id(base + 5),
                property: prop("TextValueRun", "styleId"),
                value: CommandValue::Id(ObjectRef::Id(base + 4)),
            },
            Command::Set {
                object: ObjectRef::Id(base + 5),
                property: prop("TextValueRun", "text"),
                value: CommandValue::Text(sample_text.to_owned()),
            },
        ];
        cmds.extend(extra);
        cmds
    };

    // Baseline A: full 390pt width.
    let full_text = make_text_box(600, ObjectRef::Id(400), vec![]);
    pending.borrow_mut().push(full_text);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle full-width text baseline");
    let full_390_height = player.content_height(&board).expect("390pt text height");

    // Baseline B: explicit 294pt width (390 - 48 - 48).
    let ref_294 = make_text_box(
        620,
        ObjectRef::Id(600),
        vec![
            Command::Set {
                object: ObjectRef::Id(622),
                property: prop("LayoutCssStyle", "widthKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(622),
                property: prop("LayoutCssStyle", "width"),
                value: CommandValue::Number(294.0),
            },
            Command::Sleep {
                ids: vec![ObjectRef::Id(600)],
                asleep: true,
            },
        ],
    );
    pending.borrow_mut().push(ref_294);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle 294pt text reference");
    let ref_294_height = player.content_height(&board).expect("294pt text height");
    assert!(
        ref_294_height > full_390_height + 10.0,
        "fixture text must wrap taller at 294pt than 390pt: 390={full_390_height}, 294={ref_294_height}"
    );

    // Subject: position: absolute; width: auto; left: 48px; right: 48px; top: 0; bottom: 0.
    let inset_abs = make_text_box(
        640,
        ObjectRef::Id(620),
        vec![
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "position"),
                value: CommandValue::Unsigned(2), // absolute
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetLeftKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetLeft"),
                value: CommandValue::Number(48.0),
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetRightKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetRight"),
                value: CommandValue::Number(48.0),
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetTopKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetTop"),
                value: CommandValue::Number(0.0),
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetBottomKind"),
                value: CommandValue::Unsigned(1),
            },
            Command::Set {
                object: ObjectRef::Id(642),
                property: prop("LayoutCssStyle", "insetBottom"),
                value: CommandValue::Number(0.0),
            },
            Command::Sleep {
                ids: vec![ObjectRef::Id(620)],
                asleep: true,
            },
        ],
    );
    pending.borrow_mut().push(inset_abs);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle inset absolute sheet");
    let inset_abs_height = player
        .content_height(&board)
        .expect("inset absolute sheet height");
    assert!(
        (inset_abs_height - ref_294_height).abs() < 0.05,
        "position: absolute; left: 48; right: 48 on 390pt surface must wrap at 294pt ({ref_294_height}), not 390pt ({full_390_height}): got {inset_abs_height}"
    );

    // 8. Single-inset position: absolute (width: auto, left: 48px, right: auto,
    //    aspect-ratio: 1) containing a 390pt-wide child must use Taffy's native
    //    fit-content sizing (390pt, NOT clamped to 390 - 48 = 342pt).
    let single_inset = vec![
        Command::Create {
            id: 700,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(640)),
        },
        Command::Create {
            id: 701,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(700)),
            after: None,
        },
        Command::Create {
            id: 702,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(700)),
            after: Some(ObjectRef::Id(701)),
        },
        Command::Set {
            object: ObjectRef::Id(700),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(701)),
        },
        Command::Set {
            object: ObjectRef::Id(702),
            property: prop("LayoutCssStyle", "position"),
            value: CommandValue::Unsigned(2), // absolute
        },
        Command::Set {
            object: ObjectRef::Id(702),
            property: prop("LayoutCssStyle", "insetLeftKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(702),
            property: prop("LayoutCssStyle", "insetLeft"),
            value: CommandValue::Number(48.0),
        },
        Command::Set {
            object: ObjectRef::Id(702),
            property: prop("LayoutCssStyle", "aspectRatio"),
            value: CommandValue::Number(1.0),
        },
        Command::Create {
            id: 703,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Id(700)),
            after: Some(ObjectRef::Id(702)),
        },
        Command::Create {
            id: 704,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(703)),
            after: None,
        },
        Command::Create {
            id: 705,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(703)),
            after: Some(ObjectRef::Id(704)),
        },
        Command::Set {
            object: ObjectRef::Id(703),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(704)),
        },
        Command::Set {
            object: ObjectRef::Id(705),
            property: prop("LayoutCssStyle", "widthKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(705),
            property: prop("LayoutCssStyle", "width"),
            value: CommandValue::Number(390.0),
        },
        Command::Set {
            object: ObjectRef::Id(705),
            property: prop("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(705),
            property: prop("LayoutCssStyle", "height"),
            value: CommandValue::Number(10.0),
        },
        Command::Sleep {
            ids: vec![ObjectRef::Id(640)],
            asleep: true,
        },
    ];
    pending.borrow_mut().push(single_inset);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle single-inset absolute sheet");
    let single_inset_height = player
        .content_height(&board)
        .expect("single-inset absolute sheet height");
    assert!(
        (single_inset_height - 390.0).abs() < 0.05,
        "single-inset left:48 right:auto aspect-ratio:1 with 390pt child must measure 390 (not 342): got {single_inset_height}"
    );

    // 9. Padded 390pt artboard (padding: 20px each side) with position: absolute;
    //    width: auto; left: 20px; right: 20px; aspect-ratio: 1 must resolve against
    //    artboard 0's padding box (390 - 20 - 20 = 350, NOT double-subtracted 310).
    let padded_abs = vec![
        Command::Set {
            object: ObjectRef::Loaded(1), // artboard 0's LayoutCssStyle
            property: prop("LayoutCssStyle", "paddingLeft"),
            value: CommandValue::Number(20.0),
        },
        Command::Set {
            object: ObjectRef::Loaded(1),
            property: prop("LayoutCssStyle", "paddingRight"),
            value: CommandValue::Number(20.0),
        },
        Command::Set {
            object: ObjectRef::Loaded(1),
            property: prop("LayoutCssStyle", "paddingTop"),
            value: CommandValue::Number(20.0),
        },
        Command::Set {
            object: ObjectRef::Loaded(1),
            property: prop("LayoutCssStyle", "paddingBottom"),
            value: CommandValue::Number(20.0),
        },
        Command::Create {
            id: 720,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Loaded(0)),
            after: Some(ObjectRef::Id(700)),
        },
        Command::Create {
            id: 721,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(720)),
            after: None,
        },
        Command::Create {
            id: 722,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(720)),
            after: Some(ObjectRef::Id(721)),
        },
        Command::Set {
            object: ObjectRef::Id(720),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(721)),
        },
        Command::Set {
            object: ObjectRef::Id(722),
            property: prop("LayoutCssStyle", "position"),
            value: CommandValue::Unsigned(2), // absolute
        },
        Command::Set {
            object: ObjectRef::Id(722),
            property: prop("LayoutCssStyle", "insetLeftKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(722),
            property: prop("LayoutCssStyle", "insetLeft"),
            value: CommandValue::Number(20.0),
        },
        Command::Set {
            object: ObjectRef::Id(722),
            property: prop("LayoutCssStyle", "insetRightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(722),
            property: prop("LayoutCssStyle", "insetRight"),
            value: CommandValue::Number(20.0),
        },
        Command::Set {
            object: ObjectRef::Id(722),
            property: prop("LayoutCssStyle", "aspectRatio"),
            value: CommandValue::Number(1.0),
        },
        Command::Sleep {
            ids: vec![ObjectRef::Id(700)],
            asleep: true,
        },
    ];
    pending.borrow_mut().push(padded_abs);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle padded artboard absolute sheet");
    let padded_abs_height = player
        .content_height(&board)
        .expect("padded artboard absolute sheet height");
    assert!(
        (padded_abs_height - 350.0).abs() < 0.05,
        "padded 390pt artboard with absolute left:20 right:20 aspect-ratio:1 must measure 350 (not 310): got {padded_abs_height}"
    );
}

#[test]
fn empty_surface_content_height_measures_direct_anonymous_text_under_artboard_zero() {
    use nuxie_runtime::source::generated::core_registry::CoreRegistry;
    use nuxie_runtime::source::text::text::Text;
    use nuxie_runtime::source::text::text_style::TextStyle;
    use nuxie_runtime::source::text::text_style_paint::TextStylePaint;
    use nuxie_runtime::source::text::text_value_run::TextValueRun;

    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::new_empty_surface(
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        390.0,
        400.0,
        None,
    );
    let font_asset = file.with_file_mut(|f| {
        assert_eq!(f.register_font("body-font", FONT), Ok((0, true)));
        f.assets()[0].clone()
    });

    // Attach a Text directly as a child of source artboard 0 (no LayoutComponent
    // wrapper), exercising anonymous CSS content-item measurement via has_css_content_item.
    file.with_file_mut(|f| {
        let arena = f.core_arena().clone();
        let source_board = f.artboard_handle(0).expect("source artboard 0");
        let text = arena.insert(Text::default());
        let style = arena.insert(TextStylePaint::default());
        let run = arena.insert(TextValueRun::default());
        let text_id = source_board
            .with_downcast_mut::<nuxie_runtime::source::artboard::Artboard, _>(|a| {
                let text_id = a.objects().len() as u32;
                a.add_object(Some(text.clone()));
                let style_id = a.objects().len() as u32;
                a.add_object(Some(style.clone()));
                a.add_object(Some(run.clone()));
                (text_id, style_id)
            })
            .expect("source artboard");
        assert!(CoreRegistry::set_uint_handle(
            &text,
            prop("Component", "parentId").into(),
            0
        ));
        assert!(CoreRegistry::set_uint_handle(
            &text,
            prop("Text", "sizingValue").into(),
            1
        ));
        assert!(CoreRegistry::set_uint_handle(
            &style,
            prop("Component", "parentId").into(),
            text_id.0
        ));
        assert!(CoreRegistry::set_double_handle(
            &style,
            prop("TextStyle", "fontSize").into(),
            18.0
        ));
        assert!(CoreRegistry::set_uint_handle(
            &style,
            prop("TextStyle", "fontAssetId").into(),
            0
        ));
        TextStyle::set_asset_occurrence(&style, Some(font_asset.clone()));
        assert!(CoreRegistry::set_uint_handle(
            &run,
            prop("Component", "parentId").into(),
            text_id.0
        ));
        assert!(CoreRegistry::set_uint_handle(
            &run,
            prop("TextValueRun", "styleId").into(),
            text_id.1
        ));
        assert!(CoreRegistry::set_string_handle(
            &run,
            prop("TextValueRun", "text").into(),
            "One two three four five six seven eight nine ten eleven twelve.".to_owned(),
        ));
    });

    let mut board = ArtboardInstance::from_native(file, 0).expect("empty surface artboard");
    let machine = board
        .default_state_machine_instance()
        .expect("empty surface includes default state machine");
    let mut playback = Playback::StateMachine(Box::new(machine));
    let player = PagePlayer::default();

    // Before the first step settles the anonymous content item, reports RuntimeError (not NotFound).
    assert_eq!(
        player
            .content_height(&board)
            .expect_err("direct text not settled before first step")
            .kind,
        ErrorKind::RuntimeError
    );

    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle direct text");

    let wide = player
        .content_height(&board)
        .expect("direct anonymous text height");
    assert!(
        wide > 10.0 && wide < 120.0,
        "unexpected wide text height: {wide}"
    );

    board.set_artboard_dimensions(140.0, 400.0);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle resized width");
    let narrow = player
        .content_height(&board)
        .expect("narrow direct anonymous text height");
    assert!(
        narrow > wide + 10.0,
        "direct anonymous text must wrap taller at narrower width: wide={wide}, narrow={narrow}"
    );
}

#[test]
fn empty_surface_content_height_absolute_column_wrap_respects_max_height() {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::new_empty_surface(
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        390.0,
        400.0,
        None,
    );
    let mut board = ArtboardInstance::from_native(file, 0).expect("empty surface artboard");
    let machine = board
        .default_state_machine_instance()
        .expect("empty surface includes default state machine");
    let mut playback = Playback::StateMachine(Box::new(machine));

    let pending: Rc<RefCell<Vec<Vec<Command>>>> = Rc::new(RefCell::new(Vec::new()));
    let player = PagePlayer::default();
    player
        .set_driver(Some(Box::new(BatchDriver {
            pending: pending.clone(),
        })))
        .expect("set driver");

    // Absolute-only sheet: display: flex; flex-flow: column wrap; max-height: 300px;
    // left: 0; right: 0 containing 80pt + 160pt children. Must NOT receive Definite(0)
    // from a zero-height scratch root (which would wrap into two columns and return 160pt);
    // instead wraps against max-height: 300px and returns 80 + 160 = 240pt.
    let mut cmds = column_commands(100, ObjectRef::Loaded(0), None, 0.0, 0.0, &[80.0, 160.0]);
    cmds.extend([
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "position"),
            value: CommandValue::Unsigned(2), // Position::Absolute
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "flexWrap"),
            value: CommandValue::Unsigned(1), // FlexWrap::Wrap
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "maxHeightKind"),
            value: CommandValue::Unsigned(1), // length
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "maxHeight"),
            value: CommandValue::Number(300.0),
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "insetLeftKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "insetLeft"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "insetRightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(102),
            property: prop("LayoutCssStyle", "insetRight"),
            value: CommandValue::Number(0.0),
        },
    ]);
    pending.borrow_mut().push(cmds);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle column-wrap absolute sheet");

    let height = player
        .content_height(&board)
        .expect("column-wrap absolute sheet height");
    assert!(
        (height - 240.0).abs() < 0.05,
        "absolute column-wrap sheet with max-height 300 and 80+160 children must return 240, not 160: got {height}"
    );

    // Adding a 3rd 100pt child (80 + 160 + 100 = 340 > 300) must genuinely wrap at
    // max-height: 300px into columns [80+160=240, 100] and stay 240pt (not 340pt).
    let third_child = vec![
        Command::Create {
            id: 200,
            kind: kind("LayoutComponent"),
            parent: Some(ObjectRef::Id(100)),
            after: Some(ObjectRef::Id(113)),
        },
        Command::Create {
            id: 201,
            kind: kind("LayoutComponentStyle"),
            parent: Some(ObjectRef::Id(200)),
            after: None,
        },
        Command::Create {
            id: 202,
            kind: kind("LayoutCssStyle"),
            parent: Some(ObjectRef::Id(200)),
            after: Some(ObjectRef::Id(201)),
        },
        Command::Set {
            object: ObjectRef::Id(200),
            property: prop("LayoutComponent", "styleId"),
            value: CommandValue::Id(ObjectRef::Id(201)),
        },
        Command::Set {
            object: ObjectRef::Id(202),
            property: prop("LayoutCssStyle", "heightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(202),
            property: prop("LayoutCssStyle", "height"),
            value: CommandValue::Number(100.0),
        },
    ];
    pending.borrow_mut().push(third_child);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle third child");

    let wrapped_height = player
        .content_height(&board)
        .expect("wrapped column-wrap height");
    assert!(
        (wrapped_height - 240.0).abs() < 0.05,
        "3rd 100pt child must wrap at max-height 300 (expected 240, not 340): got {wrapped_height}"
    );
}
