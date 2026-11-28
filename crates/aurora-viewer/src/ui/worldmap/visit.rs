//! Optional Visit View of the World Map. Photos enter one at a time through
//! a file dialog chosen by the resident; there is no folder scan, screenshot,
//! upload or network request. A photo is anchored to a saved visit coordinate
//! and drawn as a flat viewpoint unless two nearby, explicitly anchored
//! viewpoints justify an *approximate* reconstruction. Everything here is
//! per-session: source links are removed only when the resident removes them,
//! decoded textures live only while Visit View is open and the cache setting
//! allows it.

mod street;

use crate::settings::MapSettings;
use crate::theme::Palette;
use crate::ui::widgets::{self, ActionKind};
use crate::world::World;
use aurora_i18n::tr;
use crossbeam_channel::{Receiver, Sender, unbounded};
use glam::DVec3;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Two viewpoints inside this radius may show the same place from different
/// sides; further apart, the overlap cannot be assumed. This is a permissive
/// heuristic, never an exact photogrammetry claim.
const OVERLAP_METRES: f64 = 18.0;
/// A pair at the same spot does not add a second viewpoint.
const MIN_SEPARATION_METRES: f64 = 1.0;
/// Keep decoded images small enough for a map overlay.
const MAX_IMAGE_SIDE: u32 = 1024;
/// Reject unreasonable files before the decoder is allowed to allocate.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const VISITS_SHOWN: usize = 5;

struct Loaded {
    id: u64,
    result: Result<(u32, u32, Vec<u8>), String>,
}

/// One photo the resident selected, with the visit coordinate it belongs to.
pub struct Photo {
    pub id: u64,
    pub name: String,
    /// The chosen file, kept for provenance. Removing a photo removes this
    /// link only; the file on disk is never touched.
    pub path: PathBuf,
    pub at: DVec3,
    pub texture: Option<egui::TextureHandle>,
    pub size: (u32, u32),
    pub error: Option<String>,
}

/// What the anchored photos can honestly support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reconstruction {
    None,
    /// One view: a flat photograph, not a 3D scene.
    Flat,
    /// Two nearby views: an approximate, clearly labelled reconstruction.
    Approximate {
        pair: (usize, usize),
    },
}

/// The heuristic behind Visit View, kept pure so it can be tested. Far apart
/// photos and two photos of the same spot stay flat.
pub fn overlap<P: std::borrow::Borrow<Photo>>(photos: &[P]) -> Reconstruction {
    if photos.is_empty() {
        return Reconstruction::None;
    }
    for i in 0..photos.len() {
        for j in (i + 1)..photos.len() {
            let a = photos[i].borrow().at;
            let b = photos[j].borrow().at;
            let flat = DVec3::new(a.x - b.x, a.y - b.y, 0.0).length();
            if (MIN_SEPARATION_METRES..=OVERLAP_METRES).contains(&flat) {
                return Reconstruction::Approximate { pair: (i, j) };
            }
        }
    }
    Reconstruction::Flat
}

pub struct State {
    photos: Vec<Photo>,
    next_id: u64,
    /// `None` is the resident's current position; `Some` a saved visit.
    anchor: Option<DVec3>,
    open: bool,
    tx: Option<Sender<Loaded>>,
    rx: Option<Receiver<Loaded>>,
    /// Files whose decoder is running, so a reopen does not start a second
    /// read of the same picture.
    loading: HashSet<u64>,
    street_open: bool,
    street_index: usize,
    street_heading: f32,
    street_fov: f32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            photos: Vec::new(),
            next_id: 0,
            anchor: None,
            open: false,
            tx: None,
            rx: None,
            loading: HashSet::new(),
            street_open: false,
            street_index: 0,
            street_heading: 0.0,
            street_fov: 90.0,
        }
    }
}

impl State {
    fn sender(&mut self) -> Sender<Loaded> {
        if let Some(tx) = &self.tx {
            return tx.clone();
        }
        let (tx, rx) = unbounded();
        self.tx = Some(tx.clone());
        self.rx = Some(rx);
        tx
    }

    /// Decode results on the frame that receives them. No texture is made
    /// without the consent, the cache setting and the panel being open.
    pub fn poll(&mut self, ctx: &egui::Context, opts: &MapSettings, allowed: bool) {
        let keep = allowed
            && opts.world_history_photo_reconstruction
            && (self.open || self.street_open || opts.world_history_reconstruction_cache);
        if !keep {
            self.clear_artifacts();
        } else {
            // Clearing decoded images on close is reversible: opening again
            // re-reads only these explicit files, one thread per picture.
            let missing: Vec<(u64, PathBuf)> = self
                .photos
                .iter()
                .filter(|p| p.texture.is_none() && p.error.is_none() && !self.loading.contains(&p.id))
                .map(|p| (p.id, p.path.clone()))
                .collect();
            for (id, path) in missing {
                self.load(id, path);
            }
        }
        let Some(rx) = self.rx.as_ref() else {
            return;
        };
        while let Ok(loaded) = rx.try_recv() {
            self.loading.remove(&loaded.id);
            if !keep {
                continue;
            }
            let Some(photo) = self.photos.iter_mut().find(|p| p.id == loaded.id) else {
                continue;
            };
            match loaded.result {
                Ok((w, h, rgba)) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    photo.texture = Some(ctx.load_texture(format!("worldmap-visit-{}", photo.id), image, egui::TextureOptions::LINEAR));
                    photo.size = (w, h);
                    photo.error = None;
                }
                Err(e) => {
                    log::warn!("Visit View: {} could not be read: {e}", photo.path.display());
                    photo.error = Some(e);
                }
            }
        }
    }

    fn load(&mut self, id: u64, path: PathBuf) {
        if !self.loading.insert(id) {
            return;
        }
        let tx = self.sender();
        let spawned = std::thread::Builder::new().name("aurora-worldmap-visit".into()).spawn(move || {
            let result = read_image(&path);
            let _ = tx.send(Loaded { id, result });
        });
        if let Err(e) = spawned {
            self.loading.remove(&id);
            if let Some(photo) = self.photos.iter_mut().find(|p| p.id == id) {
                photo.error = Some(e.to_string());
            }
        }
    }

    /// Explicit selection only: the dialog is opened by a button click and
    /// gives whole files, never a directory walk.
    pub fn add_files(&mut self, anchor: DVec3) {
        let picked = rfd::FileDialog::new()
            .set_title(tr!("ui-worldmap-visit-add-photos"))
            .add_filter(tr!("ui-worldmap-visit-image-filter"), &["png", "jpg", "jpeg", "webp", "bmp"])
            .pick_files();
        let Some(paths) = picked else {
            return;
        };
        for path in paths {
            let id = self.next_id;
            self.next_id += 1;
            let name = path
                .file_name()
                .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            self.photos.push(Photo {
                id,
                name,
                path: path.clone(),
                at: anchor,
                texture: None,
                size: (0, 0),
                error: None,
            });
            if let Some(photo) = self.photos.last() {
                self.load(photo.id, photo.path.clone());
            }
        }
    }

    /// Drop decoded images and derived overlays, but keep the list of files
    /// the resident selected. They are read again only if Visit View reopens.
    pub fn clear_artifacts(&mut self) {
        for photo in &mut self.photos {
            photo.texture = None;
        }
    }

    pub fn clear_all(&mut self) {
        self.photos.clear();
        self.loading.clear();
        self.clear_artifacts();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.street_open = false;
            self.clear_artifacts();
        }
    }

    /// Open the ground-level preview for one of the resident's own photos.
    pub fn open_street(&mut self, index: usize) {
        self.street_open = true;
        self.street_index = index;
        self.street_heading = 0.0;
        self.street_fov = 90.0;
    }

    /// The Street Explorer window, when one is open. It never chooses a file.
    pub fn street_ui(&mut self, ctx: &egui::Context, p: &Palette, world: &World, opts: &MapSettings) -> Option<DVec3> {
        street::ui(self, ctx, p, world, opts)
    }

    /// Captures only: open the panel without touching a saved setting. The
    /// window is still useless under `@showloc` and without a chosen photo.
    pub fn demo_open(&mut self) {
        self.open = true;
    }

    /// The panel's source of one coordinate: a saved visit, or the resident.
    pub fn anchor(&self, world: &World) -> DVec3 {
        self.anchor.or_else(|| world.agent_global()).unwrap_or(DVec3::ZERO)
    }

    /// The floating panel of either World Map layout. The returned point is
    /// a view request, never a teleport command.
    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Palette, world: &World, opts: &MapSettings) -> Option<DVec3> {
        if world.rlva.has("showloc") {
            ui.label(egui::RichText::new(tr!("ui-worldmap-visit-hidden")).size(12.0).color(p.muted));
            return None;
        }
        if !opts.world_history_photo_reconstruction {
            ui.label(
                egui::RichText::new(tr!("ui-worldmap-visit-needs-consent"))
                    .size(12.0)
                    .color(p.muted),
            );
            return None;
        }
        ui.label(egui::RichText::new(tr!("ui-worldmap-visit-help")).size(11.0).color(p.muted));
        ui.add_space(3.0);

        ui.label(egui::RichText::new(tr!("ui-worldmap-visit-place")).size(11.0).color(p.muted));
        if widgets::radio(ui, p, self.anchor.is_none(), tr!("ui-worldmap-visit-current")).clicked() {
            self.anchor = None;
        }
        for item in world.tp_storage.items.iter().rev().take(VISITS_SHOWN) {
            let chosen = self.anchor == Some(item.global);
            if widgets::radio(ui, p, chosen, &item.title).clicked() {
                self.anchor = Some(item.global);
            }
        }
        if world.tp_storage.items.is_empty() {
            ui.label(egui::RichText::new(tr!("ui-worldmap-visit-no-history")).size(11.0).color(p.muted));
        }
        ui.add_space(3.0);

        ui.label(egui::RichText::new(tr!("ui-worldmap-visit-photos")).size(11.0).color(p.muted));
        let loaded: Vec<(usize, &Photo)> = self
            .photos
            .iter()
            .enumerate()
            .filter(|(_, photo)| photo.texture.is_some())
            .collect();
        let loaded_refs: Vec<&Photo> = loaded.iter().map(|(_, photo)| *photo).collect();
        match overlap(&loaded_refs) {
            Reconstruction::None => ui.label(egui::RichText::new(tr!("ui-worldmap-visit-no-photos")).size(11.0).color(p.muted)),
            Reconstruction::Flat => ui.label(egui::RichText::new(tr!("ui-worldmap-visit-flat")).size(11.0).color(p.muted)),
            Reconstruction::Approximate { .. } => {
                ui.label(egui::RichText::new(tr!("ui-worldmap-visit-approximate")).size(11.0).color(p.muted))
            }
        };
        let mut view = None;
        let mut street = None;
        let mut remove = None;
        for (index, photo) in &loaded {
            ui.horizontal(|ui| {
                if let Some(texture) = &photo.texture {
                    ui.add(egui::Image::new(texture).fit_to_exact_size(egui::Vec2::splat(22.0)));
                }
                let label = photo.error.as_deref().unwrap_or(&photo.name);
                ui.label(egui::RichText::new(label).size(11.0).color(p.ink));
                if widgets::action_button(ui, p, "eye-filled", "", ActionKind::Flat, egui::Vec2::splat(20.0))
                    .on_hover_text(tr!("ui-worldmap-visit-view"))
                    .clicked()
                {
                    view = Some(photo.at);
                }
                if widgets::action_button(ui, p, "world-filled", "", ActionKind::Flat, egui::Vec2::splat(20.0))
                    .on_hover_text(tr!("ui-worldmap-street-open"))
                    .clicked()
                {
                    street = Some(*index);
                }
                if widgets::action_button(ui, p, "trash-filled", "", ActionKind::FlatDanger, egui::Vec2::splat(20.0))
                    .on_hover_text(tr!("ui-worldmap-visit-remove"))
                    .clicked()
                {
                    remove = Some(photo.id);
                }
            });
        }
        // Failed files stay listed with their error, so nothing disappears
        // silently and the resident can remove them explicitly.
        for photo in self.photos.iter().filter(|photo| photo.texture.is_none()) {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(photo.error.as_deref().unwrap_or(&photo.name))
                        .size(11.0)
                        .color(p.muted),
                );
                if widgets::action_button(ui, p, "trash-filled", "", ActionKind::FlatDanger, egui::Vec2::splat(20.0))
                    .on_hover_text(tr!("ui-worldmap-visit-remove"))
                    .clicked()
                {
                    remove = Some(photo.id);
                }
            });
        }
        if let Some(index) = street {
            self.open_street(index);
        }
        if let Some(id) = remove {
            self.photos.retain(|photo| photo.id != id);
        }
        ui.add_space(3.0);
        if widgets::action_button(
            ui,
            p,
            "photo-filled",
            tr!("ui-worldmap-visit-add-photos"),
            ActionKind::Flat,
            egui::Vec2::ZERO,
        )
        .clicked()
        {
            let at = self.anchor(world);
            self.add_files(at);
        }
        ui.horizontal(|ui| {
            if widgets::flat_button(ui, p, tr!("ui-worldmap-visit-clear-artifacts")).clicked() {
                self.clear_artifacts();
            }
            if widgets::action_button(
                ui,
                p,
                "trash-filled",
                tr!("ui-worldmap-visit-clear"),
                ActionKind::FlatDanger,
                egui::Vec2::ZERO,
            )
            .clicked()
            {
                self.clear_all();
            }
        });
        if !opts.world_history_reconstruction_cache {
            ui.label(egui::RichText::new(tr!("ui-worldmap-visit-cache-off")).size(10.0).color(p.muted));
        }
        view
    }
}

fn read_image(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE_BYTES {
        return Err(tr!("ui-worldmap-visit-too-large").to_owned());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut reader = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.limits(limits);
    let image = reader.decode().map_err(|e| e.to_string())?.to_rgba8();
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return Err(tr!("ui-worldmap-visit-empty").to_owned());
    }
    if w <= MAX_IMAGE_SIDE && h <= MAX_IMAGE_SIDE {
        return Ok((w, h, image.into_raw()));
    }
    let scale = (MAX_IMAGE_SIDE as f32 / w.max(h) as f32).min(1.0);
    let nw = (w as f32 * scale).round().max(1.0) as u32;
    let nh = (h as f32 * scale).round().max(1.0) as u32;
    let small = image::imageops::resize(&image, nw, nh, image::imageops::FilterType::CatmullRom);
    Ok((nw, nh, small.into_raw()))
}

/// Draw the selected viewpoints only while the terrain is visible. Labels
/// say what the evidence supports; a single photo is never called a scene.
pub fn paint(
    painter: &egui::Painter,
    p: &Palette,
    cam: &super::terrain3d::Camera,
    state: &State,
    rect: egui::Rect,
    alpha: f32,
    allowed: bool,
) {
    if !allowed || alpha <= 0.0 || rect.width() < 120.0 || rect.height() < 100.0 {
        return;
    }
    let loaded: Vec<&Photo> = state.photos.iter().filter(|photo| photo.texture.is_some()).collect();
    let mode = overlap(&loaded);
    let label = match mode {
        Reconstruction::Flat => tr!("ui-worldmap-visit-flat"),
        Reconstruction::Approximate { .. } => tr!("ui-worldmap-visit-approximate"),
        Reconstruction::None => return,
    };
    if let Reconstruction::Approximate { pair } = mode {
        let Some(a) = loaded.get(pair.0) else { return };
        let Some(b) = loaded.get(pair.1) else { return };
        let a_at = cam.project(a.at.x, a.at.y, a.at.z as f32 + 2.0, rect);
        let b_at = cam.project(b.at.x, b.at.y, b.at.z as f32 + 2.0, rect);
        if let (Some(a_at), Some(b_at)) = (a_at, b_at) {
            painter.line_segment([a_at, b_at], egui::Stroke::new(1.5, p.violet_light.gamma_multiply(alpha)));
        }
    }
    for photo in loaded {
        paint_marker(painter, p, cam, rect, photo, alpha, label);
    }
}

fn paint_marker(
    painter: &egui::Painter,
    p: &Palette,
    cam: &super::terrain3d::Camera,
    rect: egui::Rect,
    photo: &Photo,
    alpha: f32,
    label: &str,
) {
    let Some(at) = cam.project(photo.at.x, photo.at.y, photo.at.z as f32 + 2.0, rect) else {
        return;
    };
    if !rect.contains(at) {
        return;
    }
    let Some(texture) = photo.texture.as_ref() else {
        return;
    };
    let w = 92.0f32.min(rect.width() * 0.22).max(48.0);
    let ratio = photo.size.1.max(1) as f32 / photo.size.0.max(1) as f32;
    let h = (w * ratio).clamp(42.0, 78.0);
    let center = egui::pos2(at.x, at.y - 12.0 - h * 0.5);
    let card = egui::Rect::from_center_size(center, egui::Vec2::new(w, h));
    if !rect.expand(12.0).contains_rect(card) {
        return;
    }
    painter.rect_filled(card.expand(2.0), 0.0, p.bar.gamma_multiply(alpha));
    painter.image(
        texture.id(),
        card,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        widgets::PICTURE_TINT.gamma_multiply(alpha),
    );
    painter.line_segment(
        [egui::pos2(card.center().x, card.bottom()), at],
        egui::Stroke::new(1.0, p.violet_light.gamma_multiply(alpha)),
    );
    painter.circle_filled(at, 3.0, p.violet_light.gamma_multiply(alpha));
    if rect.contains(egui::pos2(card.center().x, card.bottom() + 12.0)) {
        painter.text(
            egui::pos2(card.center().x, card.bottom() + 10.0),
            egui::Align2::CENTER_TOP,
            label,
            egui::FontId::proportional(10.0),
            p.ink.gamma_multiply(alpha),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(x: f64, y: f64) -> Photo {
        Photo {
            id: 0,
            name: String::new(),
            path: PathBuf::new(),
            at: DVec3::new(x, y, 0.0),
            texture: None,
            size: (1, 1),
            error: None,
        }
    }

    #[test]
    fn no_photos_support_no_reconstruction() {
        assert_eq!(overlap::<Photo>(&[]), Reconstruction::None);
    }

    #[test]
    fn two_nearby_viewpoints_support_an_approximate_reconstruction() {
        assert_eq!(
            overlap(&[photo(100.0, 100.0), photo(110.0, 104.0)]),
            Reconstruction::Approximate { pair: (0, 1) }
        );
    }

    #[test]
    fn far_apart_or_coincident_viewpoints_stay_flat() {
        assert_eq!(overlap(&[photo(0.0, 0.0), photo(100.0, 0.0)]), Reconstruction::Flat);
        assert_eq!(overlap(&[photo(10.0, 10.0), photo(10.0, 10.0)]), Reconstruction::Flat);
    }
}
