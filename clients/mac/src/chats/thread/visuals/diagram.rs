//! Pure-Rust Pele diagram renderer backed by `bezel-mermaid` (MIT), themed to
//! Renoa's Graphite & Paper palette and cached as native GPUI SVG images.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
};

use chrono::{Local, NaiveDate};
use gpui_kit::{
    AnyElement, AnyImageCache, App, AppContext as _, Entity, Hsla, Image, ImageCache,
    ImageCacheError, ImageCacheItem, ImageCacheProvider, ImageFormat, IntoElement as _, ObjectFit,
    ParentElement as _, RenderImage, Resource, Rgba as GpuiRgba, Styled as _, StyledImage as _,
    Window, hash, image_cache, img, px,
};
use mermaid::{Colors, Metrics, Options, Rgba};

use super::metrics::{is_dark, sage};
use crate::theme::{Palette, u};

const CACHE_CAPACITY: usize = 32;
const TARGET_MAX_WIDTH: f64 = 640.0;
const MIN_HEIGHT_PX: f32 = 88.0;
const MAX_HEIGHT_PX: f32 = 420.0;

#[derive(Clone)]
pub(super) struct CachedDiagram {
    image: Arc<Image>,
    width: f32,
    height: f32,
    kind_label: &'static str,
}

#[derive(PartialEq, Eq)]
struct CacheKey {
    dark: bool,
    day: Option<NaiveDate>,
    source: String,
}

type DiagramCache = Mutex<VecDeque<(CacheKey, Option<CachedDiagram>)>>;

static DIAGRAM_CACHE: OnceLock<DiagramCache> = OnceLock::new();

fn cache() -> &'static DiagramCache {
    DIAGRAM_CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(CACHE_CAPACITY)))
}

fn cache_day(source: &str) -> Option<NaiveDate> {
    let first = source
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            (!trimmed.is_empty() && !trimmed.starts_with("%%")).then_some(trimmed)
        })?
        .to_ascii_lowercase();
    first
        .starts_with("gantt")
        .then(|| Local::now().date_naive())
}

/// Bounded GPUI image cache for rendered Pele SVGs so evicted pixel buffers are
/// explicitly dropped from GPUI's texture atlas instead of accumulating forever.
struct BoundedDiagramImageCache {
    entries: VecDeque<(u64, ImageCacheItem)>,
}

impl BoundedDiagramImageCache {
    fn new(cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|_| Self {
            entries: VecDeque::with_capacity(CACHE_CAPACITY),
        });
        cx.observe_release(&entity, |cache, cx| {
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

impl ImageCache for BoundedDiagramImageCache {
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
            return self.entries.back()?.1.use_image(window);
        }
        if self.entries.len() >= CACHE_CAPACITY
            && let Some((_, evicted)) = self.entries.pop_front()
            && let Some(Ok(image)) = evicted.get()
        {
            cx.drop_image(image, Some(window));
        }
        let item = ImageCacheItem::new(source, cx);
        let result = item.use_image(window);
        self.entries.push_back((key, item));
        result
    }
}

struct DiagramImageCacheProvider;

impl ImageCacheProvider for DiagramImageCacheProvider {
    fn provide(&mut self, window: &mut Window, cx: &mut App) -> AnyImageCache {
        window
            .use_keyed_state("renoa-diagram-image-cache", cx, |_, cx| {
                BoundedDiagramImageCache::new(cx)
            })
            .read(cx)
            .clone()
            .into()
    }
}

fn to_rgba(color: Hsla) -> Rgba {
    let rgba = GpuiRgba::from(color);
    let channel = |c: f32| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped normalized RGBA channel in [0.0, 255.0]"
        )]
        let byte = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        byte
    };
    [
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b),
        channel(rgba.a),
    ]
}

fn pele_colors(palette: Palette) -> Colors {
    let clay = to_rgba(palette.clay);
    let cobalt = to_rgba(palette.cobalt);
    let ochre = to_rgba(palette.ochre);
    let green = to_rgba(sage(palette));
    let danger = to_rgba(palette.danger);
    Colors {
        bg: to_rgba(palette.card),
        fg: to_rgba(palette.text),
        muted: to_rgba(palette.secondary),
        line: to_rgba(palette.text_soft),
        surface: to_rgba(palette.surface_raised),
        surface_alt: to_rgba(palette.chat_agent),
        border: to_rgba(palette.outline_strong),
        accent: clay,
        critical: danger,
        series: [
            clay,
            cobalt,
            ochre,
            green,
            to_rgba(palette.clay.opacity(0.75)),
            to_rgba(palette.cobalt.opacity(0.75)),
            to_rgba(palette.ochre.opacity(0.75)),
            to_rgba(sage(palette).opacity(0.75)),
        ],
    }
}

/// Renders a Mermaid/Pele diagram source into a cached theme-aware SVG image.
/// Returns `None` if `source` is not a supported or valid diagram.
pub(super) fn compile_diagram(source: &str, palette: Palette) -> Option<CachedDiagram> {
    let dark = is_dark(palette);
    let day = cache_day(source);
    if let Ok(guard) = cache().lock()
        && let Some((_, hit)) = guard
            .iter()
            .find(|(k, _)| k.dark == dark && k.day == day && k.source == source)
    {
        return hit.clone();
    }

    let options = Options {
        font_size: 13.5,
        max_width: Some(TARGET_MAX_WIDTH),
        auto_direction: true,
        direction_breakpoint: 520.0,
        padding: Some(14.0),
        links: false,
        images: false,
        colors: Some(pele_colors(palette)),
        ..Options::default()
    };
    let entry = mermaid::render(source, &options, &Metrics)
        .ok()
        .filter(|drawing| !drawing.svg.is_empty() && drawing.width > 0.0 && drawing.height > 0.0)
        .map(|drawing| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "bounded diagram pixel dimensions"
            )]
            let (width, height) = (drawing.width as f32, drawing.height as f32);
            CachedDiagram {
                image: Arc::new(Image::from_bytes(
                    ImageFormat::Svg,
                    drawing.svg.into_bytes(),
                )),
                width,
                height,
                kind_label: drawing.kind.name(),
            }
        });

    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= CACHE_CAPACITY {
            guard.pop_front();
        }
        guard.push_back((
            CacheKey {
                dark,
                day,
                source: source.to_owned(),
            },
            entry.clone(),
        ));
    }
    entry
}

/// Paints a compiled Pele diagram inside a crisp responsive frame.
pub(super) fn render_diagram(diagram: &CachedDiagram, palette: Palette) -> AnyElement {
    let max_display_w = 600.0_f32;
    let scale = if diagram.width > max_display_w {
        max_display_w / diagram.width
    } else {
        1.0
    };
    let display_h = (diagram.height * scale).clamp(MIN_HEIGHT_PX, MAX_HEIGHT_PX);

    image_cache(DiagramImageCacheProvider)
        .w_full()
        .rounded(u(12.))
        .bg(palette.card)
        .p(u(6.))
        .flex()
        .items_center()
        .justify_center()
        .child(
            img(Arc::clone(&diagram.image))
                .w_full()
                .h(px(display_h))
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

impl CachedDiagram {
    pub(super) const fn kind_label(&self) -> &'static str {
        self.kind_label
    }
}
