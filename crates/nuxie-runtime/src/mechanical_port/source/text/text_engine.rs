// Pinned implementation: src/text/text_engine.cpp;
// primary header: include/rive/text_engine.hpp.
pub use nux_kernels::text::text_engine::*;

/// Told after a Text or text field's drawn shape is made, with that object
/// and whether making it called the fallback callback: whether how the text
/// looks depends on the fonts the callback picks from.
#[cfg(feature = "legacy-runtime")]
pub type ShapeFallbackSink = fn(&crate::mechanical_port::source::core::CoreHandle, bool);

#[cfg(feature = "legacy-runtime")]
thread_local! {
    static SHAPE_FALLBACK_SINK: std::cell::Cell<Option<ShapeFallbackSink>> =
        const { std::cell::Cell::new(None) };
}

/// Nuxie addition (UNIV-5593): a host that fetches fallback fonts once text
/// needs them learns which text drew with its fallback fonts, wherever that
/// text's artboard lives. Upstream's fallback callback is asked for a font
/// mid-shaping and never learns which text asked or what the shaper drew
/// with what it returned. Applies to this thread during `work` only.
#[cfg(feature = "legacy-runtime")]
pub fn with_shape_fallback_sink<R>(sink: ShapeFallbackSink, work: impl FnOnce() -> R) -> R {
    struct Restore(Option<ShapeFallbackSink>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SHAPE_FALLBACK_SINK.with(|slot| slot.set(self.0));
        }
    }
    let _restore = Restore(SHAPE_FALLBACK_SINK.with(|slot| slot.replace(Some(sink))));
    work()
}

#[cfg(feature = "legacy-runtime")]
pub(crate) fn report_shape_fallback(
    owner: &crate::mechanical_port::source::core::CoreHandle,
    used_fallback: bool,
) {
    if let Some(sink) = SHAPE_FALLBACK_SINK.with(std::cell::Cell::get) {
        sink(owner, used_fallback);
    }
}
