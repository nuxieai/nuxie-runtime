pub use nux_kernels::text::font_hb::*;

#[cfg(test)]
mod runtime_fixture_tests {
    use super::*;
    use crate::mechanical_port::source::text_engine::{Feature, FontRef, GlyphRun, TextRun};

    const KERN_TAG: u32 = u32::from_be_bytes(*b"kern");

    fn shape(font: &FontRef, text: &str) -> GlyphRun {
        let unichars: Vec<u32> = text.chars().map(u32::from).collect();
        let run = TextRun {
            font: Some(font.clone()),
            size: 1000.0,
            line_height: -1.0,
            letter_spacing: 0.0,
            unichar_count: unichars.len() as u32,
            script: 0,
            style_id: 0,
            level: 0,
            shape_at_size: false,
        };
        let paragraphs = font.shape(&unichars, &[run], 0);
        paragraphs[0].runs[0].clone()
    }

    #[test]
    fn gpos_kern_remains_enabled_when_legacy_kern_is_suppressed() {
        let runtime = nuxie_binary::read_runtime_file(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/semantic/semantic_list_scroll_focus_fixed.riv"
        )))
        .expect("semantic fixture decodes");
        let font = runtime
            .imported_file_assets_with_contents()
            .into_iter()
            .filter_map(|asset| asset.bytes())
            .find_map(HbFont::decode)
            .expect("semantic fixture embeds a font");

        let kerned = shape(&font, "AV");
        let unkerned_font = font.with_options(
            &[],
            &[Feature {
                tag: KERN_TAG,
                value: 0,
            }],
        );
        let unkerned = shape(&unkerned_font, "AV");

        assert_eq!(kerned.advances[0], 1273.0);
        assert_eq!(unkerned.advances[0], 1413.0);
        assert!(kerned.advances[0] < unkerned.advances[0]);
    }
}
