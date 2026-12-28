//! Decode visible deck and library covers off the UI thread, sharing each path
//! across views. Bound pending files, results, textures and uploads per pass.
use crate::app::App;
use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions, ViewportId};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

const QUEUE: usize = 16;
const RESIDENT: usize = 256;
const DETAIL_RESIDENT: usize = 8;

// Detail artwork can consume ~900 KiB per decoded result, so it follows the
// same queue/upload limits and has a small cache separate from the covers
// visible in the deck and list.
#[derive(Clone, Copy)]
enum Size {
    Thumbnail,
    Detail,
}

impl Size {
    fn pixels(self) -> u32 {
        match self {
            Self::Thumbnail => 96,
            Self::Detail => 480,
        }
    }

    fn resident(self) -> usize {
        match self {
            Self::Thumbnail => RESIDENT,
            Self::Detail => DETAIL_RESIDENT,
        }
    }
}

pub(crate) enum Cover {
    Pending,
    Unavailable,
    Ready(TextureHandle),
}
const UPLOADS_PER_PASS: usize = 4;

struct Request {
    path: String,
    size: Size,
    generation: Arc<()>,
    viewport: ViewportId,
}

struct Worker {
    jobs: Sender<Request>,
    results: Receiver<(Request, Option<ColorImage>)>,
}

fn decode(path: &str, size: Size) -> Option<ColorImage> {
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let small = reader
        .decode()
        .ok()?
        .thumbnail(size.pixels(), size.pixels())
        .to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [small.width() as usize, small.height() as usize],
        &small,
    ))
}

impl Worker {
    fn start(ctx: Context) -> Option<Self> {
        let (jobs, requests) = bounded::<Request>(QUEUE);
        let (completed, results) = bounded(QUEUE);
        std::thread::Builder::new()
            .name("recordbox-cover".into())
            .spawn(move || {
                for request in requests {
                    let image = decode(&request.path, request.size);
                    let viewport = request.viewport;
                    if completed.send((request, image)).is_err() {
                        break;
                    }
                    ctx.request_repaint_of(viewport);
                    if viewport != ViewportId::ROOT {
                        ctx.request_repaint_of(ViewportId::ROOT);
                    }
                }
            })
            .ok()?;
        Some(Self { jobs, results })
    }
}

#[derive(Default)]
struct Variant {
    pending: HashMap<String, Arc<()>>,
    textures: HashMap<String, (Option<TextureHandle>, u64)>,
}

#[derive(Default)]
pub(crate) struct Cache {
    worker: OnceLock<Option<Worker>>,
    small: Variant,
    detail: Variant,
    clock: u64,
    last_pass: Option<(ViewportId, u64)>,
}

impl Cache {
    pub(crate) fn forget(&mut self, path: &str) {
        for variant in [&mut self.small, &mut self.detail] {
            variant.pending.remove(path);
            variant.textures.remove(path);
        }
    }

    fn finish(&mut self, ctx: &Context) {
        let pass = (ctx.viewport_id(), ctx.cumulative_pass_nr());
        if self.last_pass == Some(pass) {
            return;
        }
        self.last_pass = Some(pass);
        let Some(Some(worker)) = self.worker.get() else {
            return;
        };
        for (request, image) in worker.results.try_iter().take(UPLOADS_PER_PASS) {
            let variant = match request.size {
                Size::Thumbnail => &mut self.small,
                Size::Detail => &mut self.detail,
            };
            if !variant
                .pending
                .get(&request.path)
                .is_some_and(|p| Arc::ptr_eq(p, &request.generation))
            {
                continue; // The user replaced the artwork while this file was being read.
            }
            variant.pending.remove(&request.path);
            let texture = image.map(|image| {
                if matches!(request.size, Size::Thumbnail) {
                    crate::ui_feel::art_ready(&request.path);
                }
                ctx.load_texture(&request.path, image, TextureOptions::LINEAR)
            });
            if variant.textures.len() >= request.size.resident() {
                let oldest = variant
                    .textures
                    .iter()
                    .min_by_key(|(_, (_, touched))| *touched)
                    .map(|(p, _)| p.clone());
                if let Some(path) = oldest {
                    variant.textures.remove(&path);
                }
            }
            variant.textures.insert(request.path, (texture, self.clock));
        }
        if !worker.results.is_empty() {
            ctx.request_repaint();
        }
    }

    fn lookup(&mut self, ctx: &Context, path: &str, size: Size) -> Cover {
        if path.is_empty() {
            return Cover::Unavailable;
        }
        self.finish(ctx);
        self.clock = self.clock.wrapping_add(1);
        let variant = match size {
            Size::Thumbnail => &mut self.small,
            Size::Detail => &mut self.detail,
        };
        if let Some((texture, touched)) = variant.textures.get_mut(path) {
            *touched = self.clock;
            return texture.clone().map_or(Cover::Unavailable, Cover::Ready);
        }
        if variant.pending.contains_key(path) {
            return Cover::Pending;
        }
        let Some(worker) = self
            .worker
            .get_or_init(|| Worker::start(ctx.clone()))
            .as_ref()
        else {
            return Cover::Unavailable;
        };
        let generation = Arc::new(());
        let request = Request {
            path: path.into(),
            size,
            generation: generation.clone(),
            viewport: ctx.viewport_id(),
        };
        match worker.jobs.try_send(request) {
            Ok(()) => {
                variant.pending.insert(path.into(), generation);
            }
            Err(crossbeam_channel::TrySendError::Full(_)) => {}
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => return Cover::Unavailable,
        }
        Cover::Pending
    }
}

pub(crate) fn get(app: &mut App, path: &str) -> Option<TextureHandle> {
    if path.is_empty() {
        return None;
    }
    if let Some(texture) = app.textures.get(path) {
        return texture.clone();
    }
    match app.list_artwork.lookup(&app.ctx, path, Size::Thumbnail) {
        Cover::Ready(texture) => Some(texture),
        _ => None,
    }
}

pub(crate) fn detail(app: &mut App, path: &str) -> Cover {
    app.list_artwork.lookup(&app.ctx, path, Size::Detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_never_blocks_on_a_full_queue_and_old_art_cannot_replace_an_edit() {
        let ctx = Context::default();
        let (tx, requests) = bounded(2);
        let (done, rx) = bounded(8);
        let mut cache = Cache::default();
        assert!(cache
            .worker
            .set(Some(Worker {
                jobs: tx,
                results: rx
            }))
            .is_ok());
        let _ = ctx.run(Default::default(), |ctx| {
            for path in ["edited", "visible", "overflow", "visible"] {
                cache.lookup(ctx, path, Size::Thumbnail);
            }
        });
        assert_eq!(cache.small.pending.len(), 2);
        assert!(!cache.small.pending.contains_key("overflow"));
        let old = requests.try_recv().unwrap();
        cache.forget("edited");
        let _ = ctx.run(Default::default(), |ctx| {
            cache.lookup(ctx, "edited", Size::Thumbnail);
        });
        let other = requests.try_recv().unwrap();
        let replacement = requests.try_recv().unwrap();
        assert!(done.try_send((old, None)).is_ok());
        let _ = ctx.run(Default::default(), |ctx| cache.finish(ctx));
        assert!(Arc::ptr_eq(
            &cache.small.pending["edited"],
            &replacement.generation
        ));
        assert!(!cache.small.textures.contains_key("edited"));
        assert!(done.try_send((other, None)).is_ok());
        assert!(done.try_send((replacement, None)).is_ok());
        let _ = ctx.run(Default::default(), |ctx| cache.finish(ctx));
        assert!(cache.small.pending.is_empty());
        assert!(cache.small.textures.contains_key("edited"));
    }

    #[test]
    fn full_queue_retries_on_completion_and_views_share_the_resident_cover() {
        let ctx = Context::default();
        let (tx, requests) = bounded(1);
        let (done, rx) = bounded(1);
        let mut cache = Cache::default();
        assert!(cache
            .worker
            .set(Some(Worker {
                jobs: tx,
                results: rx
            }))
            .is_ok());

        let _ = ctx.run(Default::default(), |ctx| {
            // Track list has filled the queue; a newly loaded deck must not wait for it.
            assert!(!matches!(
                cache.lookup(ctx, "library", Size::Thumbnail),
                Cover::Ready(_)
            ));
            assert!(!matches!(
                cache.lookup(ctx, "deck", Size::Thumbnail),
                Cover::Ready(_)
            ));
        });
        assert!(!cache.small.pending.contains_key("deck"));
        let library = requests.try_recv().unwrap();
        assert!(done.try_send((library, None)).is_ok());

        let _ = ctx.run(Default::default(), |ctx| {
            assert!(!matches!(
                cache.lookup(ctx, "deck", Size::Thumbnail),
                Cover::Ready(_)
            ));
            assert!(
                !matches!(cache.lookup(ctx, "deck", Size::Thumbnail), Cover::Ready(_)),
                "the same cover can appear in two views"
            );
        });
        let deck = requests.try_recv().unwrap();
        assert_eq!(deck.path, "deck");
        assert!(
            requests.is_empty(),
            "only one worker job for the shared path"
        );
        let pixels = ColorImage::from_rgba_unmultiplied([1, 1], &[255, 128, 0, 255]);
        assert!(done.try_send((deck, Some(pixels))).is_ok());

        let _ = ctx.run(Default::default(), |ctx| {
            let Cover::Ready(deck) = cache.lookup(ctx, "deck", Size::Thumbnail) else {
                panic!("completed cover")
            };
            let Cover::Ready(row) = cache.lookup(ctx, "deck", Size::Thumbnail) else {
                panic!("cached cover")
            };
            assert_eq!(deck.id(), row.id());
            assert!(
                matches!(
                    cache.lookup(ctx, "library", Size::Thumbnail),
                    Cover::Unavailable
                ),
                "missing image is cached"
            );
        });
        assert!(requests.is_empty());
        assert!(cache.small.pending.is_empty());
    }

    #[test]
    fn uploads_are_bounded_per_pass_and_resident_entries_are_evicted() {
        let ctx = Context::default();
        let (tx, _requests) = bounded(1);
        let (done, rx) = bounded(8);
        let mut cache = Cache::default();
        assert!(cache
            .worker
            .set(Some(Worker {
                jobs: tx,
                results: rx
            }))
            .is_ok());
        for n in 0..RESIDENT {
            cache.small.textures.insert(n.to_string(), (None, n as u64));
        }
        cache.clock = RESIDENT as u64;
        for n in 0..UPLOADS_PER_PASS + 1 {
            let path = format!("new-{n}");
            let generation = Arc::new(());
            cache.small.pending.insert(path.clone(), generation.clone());
            assert!(done
                .try_send((
                    Request {
                        path,
                        size: Size::Thumbnail,
                        generation,
                        viewport: ViewportId::ROOT
                    },
                    None
                ))
                .is_ok());
        }
        let _ = ctx.run(Default::default(), |ctx| {
            cache.finish(ctx);
            cache.finish(ctx);
        });
        assert_eq!(cache.small.pending.len(), 1);
        assert_eq!(cache.small.textures.len(), RESIDENT);
        assert!(!cache.small.textures.contains_key("0"));
        let _ = ctx.run(Default::default(), |ctx| cache.finish(ctx));
        assert!(cache.small.pending.is_empty());
        assert_eq!(cache.small.textures.len(), RESIDENT);
    }

    #[test]
    fn details_do_not_evict_thumbnails_and_edits_invalidate_both_sizes() {
        let ctx = Context::default();
        let (tx, requests) = bounded(2);
        let (done, rx) = bounded(2);
        let mut cache = Cache::default();
        assert!(cache
            .worker
            .set(Some(Worker {
                jobs: tx,
                results: rx
            }))
            .is_ok());
        cache.small.textures.insert("keep".into(), (None, 0));
        for n in 0..DETAIL_RESIDENT {
            cache
                .detail
                .textures
                .insert(format!("old-{n}"), (None, n as u64));
        }
        cache.clock = DETAIL_RESIDENT as u64;
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(matches!(
                cache.lookup(ctx, "cover", Size::Detail),
                Cover::Pending
            ));
            assert!(matches!(
                cache.lookup(ctx, "cover", Size::Detail),
                Cover::Pending
            ));
            assert!(matches!(
                cache.lookup(ctx, "cover", Size::Thumbnail),
                Cover::Pending
            ));
        });
        let detail = requests.try_recv().unwrap();
        assert!(matches!(detail.size, Size::Detail));
        let small = requests.try_recv().unwrap();
        assert!(matches!(small.size, Size::Thumbnail));
        assert!(requests.is_empty());
        let pixels = ColorImage::from_rgba_unmultiplied([1, 1], &[255, 128, 0, 255]);
        assert!(done.try_send((detail, Some(pixels))).is_ok());
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(matches!(
                cache.lookup(ctx, "cover", Size::Detail),
                Cover::Ready(_)
            ));
        });
        assert!(!cache.detail.textures.contains_key("old-0"));
        assert_eq!(cache.detail.textures.len(), DETAIL_RESIDENT);
        assert!(cache.small.textures.contains_key("keep"));
        cache.forget("cover");
        assert!(!cache.detail.textures.contains_key("cover"));
        assert!(done.try_send((small, None)).is_ok());
        let _ = ctx.run(Default::default(), |ctx| cache.finish(ctx));
        assert!(
            !cache.small.textures.contains_key("cover"),
            "late result must not undo an edit"
        );
    }

    #[test]
    fn decoder_preserves_aspect_ratio_and_drops_unreadable_covers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover.png");
        let path = path.to_str().unwrap();
        assert!(decode(path, Size::Thumbnail).is_none());
        image::RgbImage::new(320, 160).save(path).unwrap();
        assert_eq!(decode(path, Size::Thumbnail).unwrap().size, [96, 48]);
        image::RgbImage::new(600, 300).save(path).unwrap();
        assert_eq!(decode(path, Size::Detail).unwrap().size, [480, 240]);
        std::fs::write(path, b"broken cover").unwrap();
        assert!(decode(path, Size::Thumbnail).is_none());
    }
}
