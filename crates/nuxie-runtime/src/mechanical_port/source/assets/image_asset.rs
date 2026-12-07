use std::rc::Rc;

use crate::mechanical_port::source::{
    core::CoreHandle, factory::RuntimeFactoryHandle,
    generated::assets::image_asset_base::ImageAssetBase, renderer::RenderImageRef,
};

pub struct ImageAsset {
    pub base: ImageAssetBase,
    render_image: Option<RenderImageRef>,
    #[cfg(any(test, feature = "tools"))]
    pub decoded_byte_size: usize,
}

impl Default for ImageAsset {
    fn default() -> Self {
        Self {
            base: ImageAssetBase::default(),
            render_image: None,
            #[cfg(any(test, feature = "tools"))]
            decoded_byte_size: 0,
        }
    }
}

impl ImageAsset {
    pub(crate) fn restore_host_image(&mut self, image: Option<RenderImageRef>) {
        self.render_image = image;
    }
    /// Store the picture, then notify every referencer once the asset's
    /// borrow has ended, so a referencer may read the asset back.
    pub fn set_render_image_occurrence(owner: &CoreHandle, image: Option<RenderImageRef>) {
        owner
            .with_downcast_mut::<Self, _>(|owner| owner.render_image = image)
            .expect("retained ImageAsset");
        Self::notify_referencers(owner);
    }

    /// A browser decode of this asset's picture has completed. Runs with no
    /// borrow of the asset held, so referencers may read the asset back.
    pub fn decoded_async(owner: &CoreHandle) {
        Self::notify_referencers(owner);
    }

    /// Notify each referencer in registration order. The referencer list is
    /// copied under a shared borrow that ends before the first notification.
    fn notify_referencers(owner: &CoreHandle) {
        let referencers = owner
            .with_downcast::<Self, _>(|owner| {
                owner.base.file_asset().file_asset_referencers().to_vec()
            })
            .expect("retained ImageAsset");
        for referencer in referencers {
            referencer
                .with_mut(|referencer| referencer.file_asset_referencer_asset_updated())
                .filter(|updated| *updated)
                .expect("a retained FileAssetReferencer must remain live");
        }
    }

    /// Decode `data` into this asset's picture. Decoding runs while the
    /// importer or loader holds the asset mutably, before any referencer is
    /// attached, so it stores the picture without notifying. A picture that
    /// arrives later reaches referencers through `set_render_image_occurrence`,
    /// or through `decoded_async` when a browser decode completes later.
    pub fn decode(&mut self, data: &[u8], factory: &RuntimeFactoryHandle) -> bool {
        #[cfg(any(test, feature = "tools"))]
        {
            self.decoded_byte_size = data.len();
        }
        let mut render_image = factory.with_factory_mut(|factory| factory.decode_image(data).ok());
        #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
        if let (Some(render_image), Some(this)) = (
            render_image.as_mut(),
            self.base.file_asset().base.base.base.base.handle(),
        ) {
            render_image.set_decoded_async_callback(Some(Rc::new(move || {
                ImageAsset::decoded_async(&this);
            })));
        }
        self.render_image = render_image.map(Rc::from);
        self.render_image.is_some()
    }

    pub fn render_image(&self) -> Option<&RenderImageRef> {
        self.render_image.as_ref()
    }

    pub fn file_extension(&self) -> &'static str {
        "png"
    }
}
