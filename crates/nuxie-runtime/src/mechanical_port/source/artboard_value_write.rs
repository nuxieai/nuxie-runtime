//! Our layer (UNIV-7695): the one way a value reaches a property of an
//! object that exists, for a batch's `Set` on an object that existed before
//! the batch (`Artboard::apply_commands`) and for a driver's write
//! (`page_player::SceneWriter::set_number` and the others). Both land the
//! same way, in this order: a live move that carries the object eases a
//! number or a color there; then, for a driver's write only, a
//! `PropertyTransition` record over the property eases a number or a color
//! as a CSS transition (`page_player::transition`; a batch never starts
//! one); then a value the property already holds
//! changes nothing; then the property's own setter writes it, so its change
//! callback marks what it marks for an animation or a bind writing the same
//! property.
//!
//! An object a batch creates never comes here: its values are written
//! before it is attached, as a file's are, so each lands at once.
use crate::RuntimeArtboardInstanceHandle;
use crate::live_move::Driven;
use crate::mechanical_port::source::{
    core::CoreHandle,
    generated::{core_registry::CoreRegistry, text::text_input_base::TextInputBase},
    text::text_input::TextInput,
};
use crate::page_player::transition::Transitions;
use std::cell::RefCell;

/// A value for a property of an object that exists, by the property's
/// field kind.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ExistingValue {
    Number(f32),
    Unsigned(u32),
    Signed(i32),
    Bool(bool),
    /// 0xAARRGGBB, as the color getter reads it.
    Color(i32),
    Text(String),
}

impl ExistingValue {
    /// The value as a live move eases it: a number or a color.
    fn driven(&self) -> Option<Driven> {
        match self {
            Self::Number(value) => Some(Driven::Number(*value)),
            Self::Color(value) => Some(Driven::Color(*value)),
            _ => None,
        }
    }
}

/// What, beside the object, decides how a written value lands.
#[derive(Clone, Copy, Default)]
pub(crate) struct WriteRoute<'a> {
    /// The page's root instance, whose live moves carry what they fly
    /// (`live_move::drive_carried`): a driver round's player artboard. None
    /// for a batch applied outside a round, which only the crate's tests
    /// do.
    pub(crate) page: Option<&'a RuntimeArtboardInstanceHandle>,
    /// The player's running transitions, which ease a number or a color a
    /// `PropertyTransition` record names (`Transitions::write`), for a
    /// driver's own value write. None for a batch's `Set`, which never
    /// starts a transition (page_player/transition.rs).
    pub(crate) transitions: Option<&'a RefCell<Transitions>>,
}

/// What a write did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Written {
    /// The write's answer: whether the value changed; for a value a live
    /// move carries or a transition eases, whether where it eases to moved.
    pub(crate) moved: bool,
    /// Whether the write counts as a change a driver round lays out: the
    /// value changed, or where a live move's flight eases it to moved. A
    /// transition that starts shows nothing new yet and does not count;
    /// one that starts part of the way in (a negative delay) shows its
    /// value at once, and counts.
    pub(crate) changed: bool,
}

impl Written {
    fn both(changed: bool) -> Self {
        Self {
            moved: changed,
            changed,
        }
    }
}

/// Write `value` to property `key` of `target`, an object that exists.
/// None when `target` has no property of this key and kind to read.
pub(crate) fn write_existing(
    route: WriteRoute<'_>,
    target: &CoreHandle,
    key: u16,
    value: ExistingValue,
) -> Option<Written> {
    let driven = value.driven();
    if let (Some(page), Some(driven)) = (route.page, driven)
        && let Some(changed) = crate::live_move::drive_carried(page, target, key, driven)
    {
        return Some(Written::both(changed));
    }
    if let (Some(transitions), Some(driven)) = (route.transitions, driven) {
        let before = driven.read(target, key);
        if let Some(moved) = transitions.borrow_mut().write(target, key, driven) {
            return Some(Written {
                moved,
                changed: driven.read(target, key) != before,
            });
        }
    }
    let field = i32::from(key);
    let changed = match value {
        ExistingValue::Number(value) => written(
            target,
            value,
            |object| CoreRegistry::get_double_handle(object, field),
            |object, value| CoreRegistry::set_double_handle(object, field, value),
        ),
        ExistingValue::Unsigned(value) => written(
            target,
            value,
            |object| CoreRegistry::get_uint_handle(object, field),
            |object, value| CoreRegistry::set_uint_handle(object, field, value),
        ),
        ExistingValue::Signed(value) => written(
            target,
            value,
            |object| CoreRegistry::get_int_handle(object, field),
            |object, value| CoreRegistry::set_int_handle(object, field, value),
        ),
        ExistingValue::Bool(value) => written(
            target,
            value,
            |object| CoreRegistry::get_bool_handle(object, field),
            |object, value| CoreRegistry::set_bool_handle(object, field, value),
        ),
        ExistingValue::Color(value) => written(
            target,
            value,
            |object| CoreRegistry::get_color_handle(object, field),
            |object, value| CoreRegistry::set_color_handle(object, field, value),
        ),
        ExistingValue::Text(value) => {
            // A text field keeps its caret the same number of characters
            // from the end; a selection collapses to its caret.
            let caret = (key == TextInputBase::TEXT_PROPERTY_KEY)
                .then(|| target.with_downcast::<TextInput, _>(TextInput::caret_from_end))
                .flatten();
            let changed = written(
                target,
                value,
                |object| CoreRegistry::get_string_handle(object, field),
                |object, value| CoreRegistry::set_string_handle(object, field, value),
            )?;
            if let Some(caret) = caret.filter(|_| changed) {
                target
                    .with_downcast_mut::<TextInput, _>(|input| input.restore_caret_from_end(caret));
            }
            Some(changed)
        }
    };
    changed.map(Written::both)
}

/// The equal-value no-op, then the setter: whether the value the getter
/// reads changed.
fn written<T: PartialEq>(
    target: &CoreHandle,
    value: T,
    get: impl Fn(&CoreHandle) -> Option<T>,
    set: impl FnOnce(&CoreHandle, T) -> bool,
) -> Option<bool> {
    let before = get(target)?;
    if before == value {
        return Some(false);
    }
    set(target, value);
    Some(get(target).is_some_and(|after| after != before))
}
