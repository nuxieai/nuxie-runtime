use std::{cell::RefCell, rc::Weak};

use crate::mechanical_port::source::{
    core::{Core, binary_reader::BinaryReader, field_types::core_string_type::CoreStringType},
    file::FileAssetNameIndex,
};

pub trait AssetBaseCallbacks {
    fn name_changed(&mut self) {}
    fn notify_property_changed(&mut self, property_key: u16);
}

#[derive(Default)]
pub struct AssetBase {
    pub base: Core,
    name: String,
    /// Our layer (UNIV-8295): back-link to the owning `File`'s asset-name
    /// index so renaming via `Asset::set_name` or `CoreRegistry::set_string*`
    /// keeps O(1) name lookups synchronized without re-borrowing `File`.
    name_index_hook: Option<(Weak<RefCell<FileAssetNameIndex>>, u32, u16, bool)>,
}

impl AssetBase {
    pub const TYPE_KEY: u16 = 99;
    pub const NAME_PROPERTY_KEY: u16 = 203;

    pub(crate) fn set_name_index_hook(
        &mut self,
        index: Weak<RefCell<FileAssetNameIndex>>,
        slot: u32,
        core_type: u16,
        is_script_asset: bool,
    ) {
        self.name_index_hook = Some((index, slot, core_type, is_script_asset));
    }

    pub fn is_type_of(type_key: u16) -> bool {
        Self::TYPE_KEY == type_key
            || crate::mechanical_port::source::generated::core_type_tree::has_ancestor(
                Self::TYPE_KEY,
                type_key,
            )
    }

    pub fn core_type(&self) -> u16 {
        Self::TYPE_KEY
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn set_name<C: AssetBaseCallbacks>(&mut self, value: String, callbacks: &mut C) {
        if !self.set_name_value(value) {
            return;
        }
        callbacks.name_changed();
        callbacks.notify_property_changed(Self::NAME_PROPERTY_KEY);
    }

    pub(crate) fn set_name_value(&mut self, value: String) -> bool {
        if self.name == value {
            return false;
        }
        let old_name = std::mem::replace(&mut self.name, value);
        if let Some((weak_index, slot, core_type, is_script_asset)) = &self.name_index_hook
            && let Some(index) = weak_index.upgrade()
        {
            index
                .borrow_mut()
                .rename(*slot, *core_type, *is_script_asset, &old_name, &self.name);
        }
        true
    }

    pub fn copy(&mut self, object: &Self) {
        self.name.clone_from(&object.name);
    }

    pub fn deserialize(&mut self, property_key: u16, reader: &mut BinaryReader<'_>) -> bool {
        match property_key {
            Self::NAME_PROPERTY_KEY => {
                self.name = CoreStringType::deserialize(reader);
                true
            }
            _ => false,
        }
    }
}

impl std::ops::Deref for AssetBase {
    type Target = Core;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl std::ops::DerefMut for AssetBase {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
