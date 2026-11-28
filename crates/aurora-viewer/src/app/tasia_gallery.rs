//! Toolbar-opened TasiaFeed gallery; all API and thumbnail work stays off-frame.

use super::*;
use crate::tasia_gallery::{Error, Page, Pagination, Post, PostUrls};

#[derive(Clone, Copy)]
enum Load {
    Idle,
    Loading,
    Loaded,
    Failed,
}

pub(crate) struct Tile {
    pub(crate) post: Post,
    pub(crate) texture: Option<egui::TextureHandle>,
}

/// An original-size photo is fetched only after its gallery tile is clicked.
#[derive(Default)]
pub(crate) struct Preview {
    pub(crate) open: bool,
    pub(crate) post: Option<Post>,
    pub(crate) texture: Option<egui::TextureHandle>,
    pub(crate) loading: bool,
    pub(crate) failed: bool,
    /// None = fit to available window, Some(1.0) = original pixels.
    pub(crate) zoom: Option<f32>,
    pending: bool,
}

pub(crate) struct Gallery {
    pub(crate) open: bool,
    page: u32,
    pagination: Option<Pagination>,
    tiles: Vec<Tile>,
    pub(crate) preview: Preview,
    preview_sequence: u64,
    preview_tx: crossbeam_channel::Sender<(u64, Result<egui::ColorImage, Error>)>,
    preview_rx: crossbeam_channel::Receiver<(u64, Result<egui::ColorImage, Error>)>,
    load: Load,
    pending: bool,
    sequence: u64,
    tx: crossbeam_channel::Sender<(u64, u32, Result<Page, Error>)>,
    rx: crossbeam_channel::Receiver<(u64, u32, Result<Page, Error>)>,
}

impl Default for Gallery {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (preview_tx, preview_rx) = crossbeam_channel::unbounded();
        Self {
            open: false,
            page: 1,
            pagination: None,
            tiles: Vec::new(),
            preview: Preview::default(),
            preview_sequence: 0,
            preview_tx,
            preview_rx,
            load: Load::Idle,
            pending: false,
            sequence: 0,
            tx,
            rx,
        }
    }
}

impl Gallery {
    pub fn refresh(&mut self) {
        self.load = Load::Loading;
        self.sequence = self.sequence.wrapping_add(1);
    }

    pub(crate) fn open_preview(&mut self, post: Post) {
        self.preview_sequence = self.preview_sequence.wrapping_add(1);
        self.preview = Preview {
            open: true,
            post: Some(post),
            loading: true,
            ..Preview::default()
        };
    }

    fn poll(&mut self, ctx: &egui::Context, runtime: &tokio::runtime::Handle) {
        // Stale results must not replace a newer photo (or a closed preview).
        while let Ok((sequence, result)) = self.preview_rx.try_recv() {
            if sequence != self.preview_sequence || !self.preview.open {
                continue;
            }
            self.preview.pending = false;
            self.preview.loading = false;
            match result {
                Ok(image) => {
                    self.preview.texture =
                        Some(ctx.load_texture(format!("tasia-feed-full-{sequence}"), image, egui::TextureOptions::LINEAR));
                }
                Err(error) => {
                    self.preview.failed = true;
                    log::warn!("TasiaFeed full image failed: {error:?}");
                }
            }
        }
        if self.preview.open
            && self.preview.loading
            && !self.preview.pending
            && let Some(post) = &self.preview.post
        {
            self.preview.pending = true;
            let sequence = self.preview_sequence;
            let url = post.urls.image.clone();
            let tx = self.preview_tx.clone();
            let repaint = ctx.clone();
            runtime.spawn(async move {
                let result = crate::tasia_gallery::fetch_full_image(&url).await;
                let _ = tx.send((sequence, result));
                repaint.request_repaint();
            });
        }
        if !self.preview.open {
            self.preview.texture = None;
            self.preview.post = None;
        }
        while let Ok((sequence, page, result)) = self.rx.try_recv() {
            self.pending = false;
            if sequence != self.sequence || page != self.page {
                continue;
            }
            match result {
                Ok(Page { posts, pagination }) => {
                    self.pagination = Some(pagination);
                    self.tiles = posts
                        .into_iter()
                        .map(|post| {
                            let texture = post.thumbnail.map(|image| {
                                ctx.load_texture(format!("tasia-feed-{}", post.post.token), image, egui::TextureOptions::LINEAR)
                            });
                            Tile { post: post.post, texture }
                        })
                        .collect();
                    self.load = Load::Loaded;
                }
                Err(error) => {
                    log::warn!("TasiaFeed gallery request failed: {error:?}");
                    self.load = Load::Failed;
                }
            }
        }
        if self.open && !self.pending && matches!(self.load, Load::Loading | Load::Idle) {
            self.pending = true;
            let page = self.page;
            let sequence = self.sequence;
            let tx = self.tx.clone();
            let repaint = ctx.clone();
            runtime.spawn(async move {
                let result = crate::tasia_gallery::fetch_page(page).await;
                let _ = tx.send((sequence, page, result));
                repaint.request_repaint();
            });
        }
    }
}

impl App {
    pub(super) fn tasia_gallery_window(&mut self, ctx: &egui::Context, palette: &crate::theme::Palette) {
        self.tasia_gallery.poll(ctx, self.net.runtime());
        match ui::tasia_gallery::show(ctx, palette, &mut self.tasia_gallery) {
            Some(ui::tasia_gallery::Action::Refresh) => self.tasia_gallery.refresh(),
            Some(ui::tasia_gallery::Action::Page(page)) => {
                self.tasia_gallery.page = page;
                self.tasia_gallery.tiles.clear();
                self.tasia_gallery.refresh();
            }
            Some(ui::tasia_gallery::Action::Open(url)) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            Some(ui::tasia_gallery::Action::Preview(post)) => self.tasia_gallery.open_preview(post),
            None => {}
        }
        if let Some(ui::tasia_gallery::Action::Open(url)) = ui::tasia_gallery::show_preview(ctx, palette, &mut self.tasia_gallery.preview) {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
    }
}

impl Tile {
    fn urls(&self) -> &PostUrls {
        &self.post.urls
    }
}

pub(crate) fn tiles(gallery: &Gallery) -> &[Tile] {
    &gallery.tiles
}

pub(crate) fn pagination(gallery: &Gallery) -> Option<&Pagination> {
    gallery.pagination.as_ref()
}

pub(crate) fn load(gallery: &Gallery) -> &'static str {
    match gallery.load {
        Load::Idle | Load::Loading => "loading",
        Load::Loaded => "loaded",
        Load::Failed => "failed",
    }
}

pub(crate) fn tile_fields(tile: &Tile) -> (&Post, Option<egui::TextureId>, &str) {
    (&tile.post, tile.texture.as_ref().map(egui::TextureHandle::id), &tile.urls().post)
}
