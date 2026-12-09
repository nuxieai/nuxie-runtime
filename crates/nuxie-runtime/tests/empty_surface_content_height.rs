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
fn empty_surface_content_height_measures_top_awake_row_not_sum_and_handles_absolute_and_margins() {
    let mut factory = PersistentFactory::new(RecordingFactory::new());
    let file = File::new_empty_surface(
        RuntimeFactoryHandle::from_factory(&mut factory).expect("factory"),
        390.0,
        400.0,
        None,
    );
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

    // 1. Two awake stacked rows simultaneously (bottom = 600, top = 160):
    //    content_height must return the topmost awake row (160), NOT their sum (760).
    let mut stacked = column_commands(100, ObjectRef::Loaded(0), None, 0.0, 0.0, &[600.0]);
    stacked.extend(column_commands(
        200,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        24.0,
        12.0,
        &[40.0, 60.0],
    ));
    pending.borrow_mut().push(stacked);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle two awake rows");

    let serial = root.with_artboard(|b| b.change_serial());
    let top_height = player.content_height(&board).expect("top awake height");
    assert!(
        (top_height - 160.0).abs() < 0.05,
        "must measure only the topmost awake row (160), not sum (760): got {top_height}"
    );
    assert_eq!(root.with_artboard(|b| b.change_serial()), serial);

    // Moving the 600pt row to the top makes it the measured row.
    pending.borrow_mut().push(vec![Command::Move {
        id: ObjectRef::Id(100),
        parent: ObjectRef::Loaded(0),
        after: Some(ObjectRef::Id(200)),
    }]);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("move 600pt row to top");
    let moved_height = player.content_height(&board).expect("moved top height");
    assert!(
        (moved_height - 600.0).abs() < 0.05,
        "after moving 600pt row to top, expected 600: got {moved_height}"
    );

    // Sleeping the top 600pt row reveals the 160pt row beneath it.
    pending.borrow_mut().push(vec![Command::Sleep {
        ids: vec![ObjectRef::Id(100)],
        asleep: true,
    }]);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("sleep 600pt row");
    let revealed = player.content_height(&board).expect("revealed height");
    assert!((revealed - 160.0).abs() < 0.05, "{revealed}");

    // 2. Lone position: absolute sheet root (inset: 0) with 160pt of content:
    //    must return 160, NOT 0.
    let mut abs_cmds = column_commands(
        300,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(100)),
        24.0,
        12.0,
        &[40.0, 60.0],
    );
    abs_cmds.extend([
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
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetBottomKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetBottom"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetLeftKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetLeft"),
            value: CommandValue::Number(0.0),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetRightKind"),
            value: CommandValue::Unsigned(1),
        },
        Command::Set {
            object: ObjectRef::Id(302),
            property: prop("LayoutCssStyle", "insetRight"),
            value: CommandValue::Number(0.0),
        },
        Command::Sleep {
            ids: vec![ObjectRef::Id(200)],
            asleep: true,
        },
    ]);
    pending.borrow_mut().push(abs_cmds);
    player
        .step(&mut board, &mut playback, Step::default(), &[], None)
        .expect("settle lone absolute sheet");
    let abs_height = player
        .content_height(&board)
        .expect("absolute sheet height");
    assert!(
        (abs_height - 160.0).abs() < 0.05,
        "lone position: absolute sheet must measure 160, not 0: got {abs_height}"
    );

    // 3. Top sheet root with vertical margins (12 top + 132 content + 16 bottom = 160).
    let mut margin_cmds = column_commands(
        400,
        ObjectRef::Loaded(0),
        Some(ObjectRef::Id(300)),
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
