//! GPUI full-body stage figure rendering and bounded multi-frame WebP texture cache.

use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use gpui_kit::{
    AnyImageCache, App, AppContext as _, Div, Entity, Hsla, ImageCache, ImageCacheError,
    ImageCacheItem, ImageCacheProvider, InteractiveElement as _, ObjectFit, ParentElement as _,
    RenderImage, Resource, Styled as _, StyledImage as _, Window, canvas, div, hash, image_cache,
    img,
};

use super::fx::{self, StageFx};
use crate::{
    glass,
    theme::{Palette, u},
};

/// Keep at most four clips in GPU memory (one full outfit's active reactions
/// such as `idle`, `lean`, `poke`, and `think`) so pose switches are instant
/// while outfit swaps promptly release old multi-frame atlases.
const STAGE_CACHE_CAPACITY: usize = 4;

/// Renders a full-body transparent animated stage figure with an explicit GPUI
/// element ID (`stage-clip`) so multi-frame `.webp` animations play natively at
/// their embedded frame rate and reset cleanly to frame 0 on every clip change.
pub fn stage_figure(
    clip_path: PathBuf,
    clip_nonce: usize,
    accent: Hsla,
    width: f32,
    height: f32,
    fx: StageFx,
    palette: Palette,
) -> Div {
    let dark = glass::is_dark(palette);
    div()
        .relative()
        .w(u(width))
        .h(u(height))
        .flex_none()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| fx::paint_stage_fx(bounds, accent, fx, dark, window),
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
        .child(
            image_cache(StageImageCacheProvider)
                .size_full()
                .flex()
                .items_end()
                .justify_center()
                .child(
                    img(clip_path)
                        .id(("stage-clip", clip_nonce))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
        )
}

struct BoundedStageImageCache {
    entries: VecDeque<(u64, ImageCacheItem)>,
    /// Most recently decoded clip held only while a new clip decodes on a
    /// background thread, eliminating any transparent blank flash between poses.
    last_ready: Option<Arc<RenderImage>>,
}

impl BoundedStageImageCache {
    fn new(cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|_| Self {
            entries: VecDeque::with_capacity(STAGE_CACHE_CAPACITY),
            last_ready: None,
        });
        cx.observe_release(&entity, |cache, cx| {
            cache.last_ready = None;
            for (_, item) in cache.entries.drain(..) {
                if let Some(Ok(image)) = item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        entity
    }
}

impl ImageCache for BoundedStageImageCache {
    fn load(
        &mut self,
        source: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let key = hash(source);
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            if let Some(entry) = self.entries.remove(pos) {
                self.entries.push_back(entry);
            }
            let res = self.entries.back()?.1.use_image(window);
            if let Some(Ok(ref img)) = res {
                self.last_ready = Some(Arc::clone(img));
            }
            return res.or_else(|| self.last_ready.clone().map(Ok));
        }
        if self.entries.len() >= STAGE_CACHE_CAPACITY
            && let Some((_, evicted)) = self.entries.pop_front()
            && let Some(Ok(image)) = evicted.get()
        {
            if self
                .last_ready
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &image))
            {
                self.last_ready = None;
            }
            cx.drop_image(image, Some(window));
        }
        let item = ImageCacheItem::new(source, cx);
        let res = item.use_image(window);
        if let Some(Ok(ref img)) = res {
            self.last_ready = Some(Arc::clone(img));
        }
        self.entries.push_back((key, item));
        res.or_else(|| self.last_ready.clone().map(Ok))
    }
}

struct StageImageCacheProvider;

impl ImageCacheProvider for StageImageCacheProvider {
    fn provide(&mut self, window: &mut Window, cx: &mut App) -> AnyImageCache {
        window
            .use_keyed_state("renoa-stage-image-cache", cx, |_, cx| {
                BoundedStageImageCache::new(cx)
            })
            .read(cx)
            .clone()
            .into()
    }
}
