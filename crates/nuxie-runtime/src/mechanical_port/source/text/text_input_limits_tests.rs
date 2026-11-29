//! Public text_input_test.cpp additions at 8ea42e0e.
//! The legacy Yoga hug-encoding case is excluded by our CSS/Taffy contract.
use super::{
    TextInput,
    cpp_probe_text_test_support::{fixture, property_key, with_input},
};
use crate::source::{
    core::{CoreArena, CoreHandle},
    generated::core_registry::CoreRegistry,
    input::focusable::{Key, KeyModifiers},
    layout::{
        layout_enums::{LayoutDirection, LayoutScaleType},
        layout_measure_mode::LayoutMeasureMode,
    },
    layout_component::{LayoutComponent, content_sizing_layout},
    math::vec2d::Vec2D,
    text::{
        cursor::{Cursor, CursorPosition},
        raw_text_input::RawTextInput,
    },
};

fn set_text(input: &CoreHandle, text: &str) {
    assert!(CoreRegistry::set_string_handle(input, 817, text.into()));
}
fn limit(input: &CoreHandle, key: i32, value: u32) {
    assert!(CoreRegistry::set_uint_handle(input, key, value));
}
fn sizing_layout(input: &CoreHandle) -> CoreHandle {
    content_sizing_layout(with_input(input, |i| i.base.parent_handle())).unwrap()
}

#[test]
fn max_limits_reach_raw_text_input() {
    let (_file, artboard, input) = fixture();
    with_input(&input, |i| {
        assert_eq!(i.base.max_characters(), 0);
        assert_eq!(i.base.max_lines(), 0);
        assert_eq!(i.raw_text_input().max_characters(), 0);
        assert_eq!(i.raw_text_input().max_lines(), 0);
    });
    set_text(&input, "");
    limit(&input, 489, 4);
    limit(&input, 490, 2);
    with_input(&input, |i| {
        assert_eq!(i.raw_text_input().max_characters(), 4);
        assert_eq!(i.raw_text_input().max_lines(), 2);
    });
    artboard.advance_default(0.0);
    with_input(&input, |i| {
        assert!(i.text_input("hello"));
        assert_eq!(i.base.text(), "hell");
        assert!(i.text_input("!"));
        assert_eq!(i.base.text(), "hell");
    });
    limit(&input, 489, 0);
    with_input(&input, |i| {
        i.raw_text_input()
            .set_cursor(Cursor::collapsed(CursorPosition::unresolved(4)));
        assert!(i.key_input(Key::ENTER, KeyModifiers::NONE, true, false));
        assert_eq!(i.base.text(), "hell\n");
        assert!(i.key_input(Key::ENTER, KeyModifiers::NONE, true, false));
        assert_eq!(i.base.text(), "hell\n");
        assert_eq!(i.raw_text_input().text(), "hell\n");
    });
    limit(&input, 489, 2);
    set_text(&input, "much longer\nthan\nthe limits");
    artboard.advance_default(0.0);
    with_input(&input, |i| {
        assert_eq!(i.raw_text_input().text(), "much longer\nthan\nthe limits")
    });
}

#[test]
fn hugs_width_only_in_hugging_layout() {
    let (_file, artboard, input) = fixture();
    artboard.advance_default(0.0);
    with_input(&input, |i| {
        assert!(!i.raw_text_input().hugs_width());
        i.control_size(
            Vec2D::new(120.0, 40.0),
            LayoutScaleType::Hug,
            LayoutScaleType::Hug,
            LayoutDirection::Ltr,
        );
        assert!(i.raw_text_input().hugs_width());
        i.control_size(
            Vec2D::new(120.0, 40.0),
            LayoutScaleType::Fill,
            LayoutScaleType::Hug,
            LayoutDirection::Ltr,
        );
        assert!(!i.raw_text_input().hugs_width());
    });
}

#[test]
fn refused_keystroke_preserves_single_line_source() {
    let (_file, artboard, input) = fixture();
    assert!(CoreRegistry::set_bool_handle(&input, 979, false));
    set_text(&input, "a\nb");
    limit(&input, 489, 3);
    artboard.advance_default(0.0);
    with_input(&input, |i| {
        assert_eq!(i.raw_text_input().text(), "a b");
        assert!(i.text_input("x"));
        assert_eq!(i.raw_text_input().text(), "a b");
        assert_eq!(i.base.text(), "a\nb");
    });
}

#[test]
fn max_lines_lets_full_field_lines_grow_wider() {
    let (_file, artboard, input) = fixture();
    with_input(&input, |i| assert!(i.base.multiline()));
    set_text(&input, "123\n123\n123");
    limit(&input, 490, 3);
    artboard.advance_default(0.0);
    artboard.advance_default(0.0);
    with_input(&input, |i| {
        assert_eq!(i.raw_text_input().shape().line_count(), 3);
        i.raw_text_input()
            .set_cursor(Cursor::collapsed(CursorPosition::unresolved(3)));
        assert!(i.text_input("4"));
        assert_eq!(i.base.text(), "1234\n123\n123");
    });
    artboard.advance_default(0.0);
    with_input(&input, |i| {
        assert_eq!(i.raw_text_input().shape().line_count(), 3)
    });
}

#[test]
fn css_owner_uses_current_width_despite_stored_rive_hug() {
    let (_file, artboard, input) = fixture();
    artboard.advance_default(0.0);
    let layout = sizing_layout(&input);
    let style = layout
        .with_downcast::<LayoutComponent, _>(LayoutComponent::style_handle)
        .unwrap()
        .unwrap();
    assert!(CoreRegistry::set_uint_handle(
        &style,
        property_key("LayoutComponentStyle", "layoutWidthScaleType"),
        LayoutScaleType::Hug as u32
    ));
    let arena = CoreArena::default();
    let css = arena.insert(crate::css_layout::record::LayoutCssStyle::default());
    layout
        .with_downcast_mut::<LayoutComponent, _>(|layout| layout.add_layout_style_applier(css))
        .unwrap();
    with_input(&input, |i| {
        i.measure_layout(
            1000.0,
            LayoutMeasureMode::AtMost,
            40.0,
            LayoutMeasureMode::AtMost,
        );
        i.control_size(
            Vec2D::new(120.0, 40.0),
            LayoutScaleType::Hug,
            LayoutScaleType::Hug,
            LayoutDirection::Ltr,
        );
        assert!(!i.raw_text_input().hugs_width());
        assert_eq!(i.raw_text_input().max_width(), 120.0);
    });
}

// Nuxie: a field in CSS content counts `maxCharacters` in UTF-16 code units,
// as the web's `maxlength` does; a field made in Rive counts code points.

/// A field that counts UTF-16 code units, holding at most `limit`.
fn utf16_field(limit: u32) -> RawTextInput {
    let mut field = RawTextInput::new();
    field.set_counts_utf16(true);
    field.set_max_characters(limit);
    field
}

/// Each row: a text, the limit, and what a field counting UTF-16 code units
/// keeps when the text is typed into it empty. A code point above U+FFFF
/// counts 2, and one that does not fit whole is left out, so the cut falls
/// between code points; it may split a skin tone or a joined sequence from
/// its emoji, as the web's `maxlength` does. Copied from nuxie-dev's
/// `nux-plan/tests/vectors/lengths.tsv`, which the compiler and the machine
/// read.
#[test]
fn a_css_field_counts_its_limit_in_utf16_code_units() {
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    let rows: [(&str, u32, &str); 19] = [
        ("a", 1, "a"),
        ("\u{e9}", 1, "\u{e9}"),
        ("e\u{301}", 1, "e"),
        ("e\u{301}", 2, "e\u{301}"),
        ("\u{65e5}\u{672c}", 1, "\u{65e5}"),
        ("\u{1F600}", 1, ""),
        ("\u{1F600}", 2, "\u{1F600}"),
        ("\u{1F44D}\u{1F3FD}", 2, "\u{1F44D}"),
        ("\u{1F44D}\u{1F3FD}", 3, "\u{1F44D}"),
        ("\u{1F44D}\u{1F3FD}", 4, "\u{1F44D}\u{1F3FD}"),
        ("a\u{1F44D}\u{1F3FD}", 2, "a"),
        ("a\u{1F44D}\u{1F3FD}", 4, "a\u{1F44D}"),
        ("\u{e9}\u{20ac}\u{1F642}\u{e9}", 3, "\u{e9}\u{20ac}"),
        (
            "\u{e9}\u{20ac}\u{1F642}\u{e9}",
            4,
            "\u{e9}\u{20ac}\u{1F642}",
        ),
        (
            "\u{e9}\u{20ac}\u{1F642}\u{e9}",
            5,
            "\u{e9}\u{20ac}\u{1F642}\u{e9}",
        ),
        (family, 4, "\u{1F468}\u{200D}"),
        (family, 5, "\u{1F468}\u{200D}\u{1F469}"),
        (family, 8, family),
        ("", 1, ""),
    ];
    for (text, limit, kept) in rows {
        let mut field = utf16_field(limit);
        // Refused only when nothing of a text fits.
        assert_eq!(
            field.insert(text),
            text.is_empty() || !kept.is_empty(),
            "{text:?} in {limit}"
        );
        assert_eq!(field.text(), kept, "{text:?} in {limit}");
    }
}

/// Forty emoji are eighty code units: a limit of forty keeps twenty.
#[test]
fn forty_emoji_in_a_limit_of_forty_keep_twenty() {
    let mut field = utf16_field(40);
    assert!(field.insert(&"\u{1F600}".repeat(40)));
    assert_eq!(field.text(), "\u{1F600}".repeat(20));
    assert_eq!(field.length(), 20);
}

/// A selection being replaced frees its code units, and a full field takes
/// no emoji and leaves its selection alone.
#[test]
fn a_replaced_selection_frees_its_code_units() {
    let mut field = utf16_field(4);
    assert!(field.insert("\u{1F600}\u{1F600}"));
    field.set_cursor(Cursor::new(
        CursorPosition::unresolved(0),
        CursorPosition::unresolved(1),
    ));
    assert!(field.insert("ab"));
    assert_eq!(field.text(), "ab\u{1F600}");
    field.set_cursor(Cursor::collapsed(CursorPosition::unresolved(1)));
    assert!(!field.insert("\u{1F600}"));
    assert_eq!(field.text(), "ab\u{1F600}");
    assert_eq!(field.cursor().start().code_point_index(), 1);
    assert_eq!(field.cursor().end().code_point_index(), 1);
}

/// A field made in Rive counts code points, as upstream does: an emoji is
/// one.
#[test]
fn a_rive_field_counts_code_points() {
    let (_file, artboard, input) = fixture();
    set_text(&input, "");
    limit(&input, 489, 3);
    artboard.advance_default(0.0);
    with_input(&input, |i| {
        assert!(!i.raw_text_input().counts_utf16());
        assert!(i.text_input("\u{e9}\u{20ac}\u{1F642}\u{e9}"));
        assert_eq!(i.base.text(), "\u{e9}\u{20ac}\u{1F642}");
    });
}
