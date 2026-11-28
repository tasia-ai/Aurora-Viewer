//! The public TasiaFeed snapshot gallery.

use super::widgets::{self, ActionKind, Floater};
use crate::{app::tasia_gallery as state, theme::Palette};
use egui::{RichText, Vec2};

pub const WINDOW: &str = "tasia_feed_gallery";

pub enum Action {
    Refresh,
    Page(u32),
    /// Open the original image inside the viewer.
    Preview(crate::tasia_gallery::Post),
    Open(String),
}

pub fn show(ctx: &egui::Context, palette: &Palette, gallery: &mut state::Gallery) -> Option<Action> {
    if !gallery.open {
        return None;
    }
    let mut action = None;
    let mut window = Floater::new(
        WINDOW,
        aurora_i18n::tr!("tasia-feed-gallery-title"),
        egui::pos2(280.0, 100.0),
        Vec2::new(760.0, 600.0),
    );
    window.min_size = Vec2::new(440.0, 320.0);
    let mut open = gallery.open;
    window.show(ctx, palette, &mut open, |ui| {
        ui.horizontal(|ui| {
            let page = state::pagination(gallery);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let current = page.map_or(1, |p| p.page);
                let previous = widgets::action_button_if(
                    ui,
                    palette,
                    "chevron-left",
                    aurora_i18n::tr!("tasia-feed-gallery-previous"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                    current > 1,
                );
                if previous.clicked() {
                    action = Some(Action::Page(current - 1));
                }
                let page_count = page.map_or(0, |p| p.max_page);
                ui.label(
                    RichText::new(aurora_i18n::tr!(
                        "tasia-feed-gallery-page",
                        current = current.to_string(),
                        total = page_count.to_string()
                    ))
                    .color(palette.muted),
                );
                let next = widgets::action_button_if(
                    ui,
                    palette,
                    "chevron-right",
                    aurora_i18n::tr!("tasia-feed-gallery-next"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                    page.is_some_and(|p| p.has_more),
                );
                if next.clicked() {
                    action = Some(Action::Page(current + 1));
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::action_button(
                    ui,
                    palette,
                    "refresh",
                    aurora_i18n::tr!("grid-status-refresh"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                )
                .clicked()
                {
                    action = Some(Action::Refresh);
                }
            });
        });
        widgets::divider(ui, palette);

        let tiles = state::tiles(gallery);
        if tiles.is_empty() {
            let text = match state::load(gallery) {
                "loading" => aurora_i18n::tr!("common-loading-2"),
                "failed" => aurora_i18n::tr!("tasia-feed-gallery-failed"),
                _ => aurora_i18n::tr!("tasia-feed-gallery-empty"),
            };
            ui.add_space(12.0);
            ui.label(RichText::new(text).color(palette.muted));
            return;
        }

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("tasia_feed_gallery_grid")
                .num_columns(3)
                .spacing(Vec2::new(10.0, 10.0))
                .show(ui, |ui| {
                    for (index, tile) in tiles.iter().enumerate() {
                        let (post, texture, post_url) = state::tile_fields(tile);
                        widgets::surface(ui, palette, |ui| {
                            ui.set_width((ui.available_width()).min(220.0));
                            if let Some(texture) = texture {
                                let image = egui::Image::new((texture, Vec2::new(200.0, 130.0)))
                                    .maintain_aspect_ratio(true)
                                    .sense(egui::Sense::click());
                                if ui.add(image).clicked() {
                                    action = Some(Action::Preview(post.clone()));
                                }
                            } else {
                                ui.allocate_exact_size(Vec2::new(200.0, 90.0), egui::Sense::hover());
                            }
                            let title = if post.title.trim().is_empty() {
                                aurora_i18n::tr!("tasia-feed-gallery-untitled")
                            } else {
                                post.title.as_str()
                            };
                            ui.add(egui::Label::new(RichText::new(title).strong().color(palette.ink)).truncate());
                            ui.label(RichText::new(&post.avatar_name).size(11.5).color(palette.muted));
                            if !post.region_name.is_empty() || !post.grid_name.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{} · {}", post.region_name, post.grid_name))
                                            .size(11.0)
                                            .color(palette.muted_dim),
                                    )
                                    .truncate(),
                                );
                            }
                            if widgets::action_button(
                                ui,
                                palette,
                                "zoom-in",
                                aurora_i18n::tr!("tasia-feed-gallery-view-image"),
                                ActionKind::Flat,
                                Vec2::new(0.0, 24.0),
                            )
                            .clicked()
                            {
                                action = Some(Action::Preview(post.clone()));
                            }
                            if widgets::action_button(
                                ui,
                                palette,
                                "external-link-filled",
                                aurora_i18n::tr!("tasia-feed-gallery-open-post"),
                                ActionKind::Flat,
                                Vec2::new(0.0, 24.0),
                            )
                            .clicked()
                            {
                                action = Some(Action::Open(post_url.to_owned()));
                            }
                        });
                        if index % 3 == 2 {
                            ui.end_row();
                        }
                    }
                });
        });
    });
    gallery.open = open;
    action
}

/// An original-resolution viewer: the gallery keeps its thumbnail page loaded,
/// while this separate floater displays a lazily fetched source image.
/// Fit and 1:1 are independent of the post link (which still opens externally).
pub fn show_preview(ctx: &egui::Context, palette: &Palette, preview: &mut state::Preview) -> Option<Action> {
    if !preview.open {
        return None;
    }
    let Some(post) = &preview.post else {
        return None;
    };
    let title = if post.title.trim().is_empty() {
        aurora_i18n::tr!("tasia-feed-gallery-untitled").to_string()
    } else {
        post.title.clone()
    };
    let post_url = post.urls.post.clone();
    let mut action = None;
    let mut open = preview.open;
    let mut window = Floater::new(
        "tasia_feed_full_image",
        aurora_i18n::tr!("tasia-feed-gallery-preview-title"),
        egui::pos2(160.0, 60.0),
        Vec2::new(980.0, 700.0),
    );
    window.min_size = Vec2::new(440.0, 300.0);
    window.show(ctx, palette, &mut open, |ui| {
        let fit_scale = preview.texture.as_ref().map_or(1.0, |image| {
            let available = ui.available_size();
            let size = image.size_vec2();
            ((available.x - 20.0).max(1.0) / size.x)
                .min((available.y - 60.0).max(1.0) / size.y)
                .min(1.0)
                .max(0.01)
        });
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width().min(250.0), 26.0],
                egui::Label::new(RichText::new(&title).strong().color(palette.ink)).truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::action_button(
                    ui,
                    palette,
                    "external-link-filled",
                    aurora_i18n::tr!("tasia-feed-gallery-open-post"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                )
                .clicked()
                {
                    action = Some(Action::Open(post_url.clone()));
                }
                if widgets::action_button(
                    ui,
                    palette,
                    "zoom-scan",
                    aurora_i18n::tr!("tasia-feed-gallery-actual-size"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                )
                .clicked()
                {
                    preview.zoom = Some(1.0);
                }
                if widgets::action_button(
                    ui,
                    palette,
                    "arrows-minimize",
                    aurora_i18n::tr!("tasia-feed-gallery-fit"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                )
                .clicked()
                {
                    preview.zoom = None;
                }
                if widgets::action_button(
                    ui,
                    palette,
                    "zoom-in",
                    aurora_i18n::tr!("tasia-feed-gallery-zoom-in"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                )
                .clicked()
                {
                    preview.zoom = Some((preview.zoom.unwrap_or(fit_scale) * 1.25).clamp(0.05, 4.0));
                }
                if widgets::action_button(
                    ui,
                    palette,
                    "zoom-out",
                    aurora_i18n::tr!("tasia-feed-gallery-zoom-out"),
                    ActionKind::Flat,
                    Vec2::new(0.0, 26.0),
                )
                .clicked()
                {
                    preview.zoom = Some((preview.zoom.unwrap_or(fit_scale) / 1.25).clamp(0.05, 4.0));
                }
            });
        });
        widgets::divider(ui, palette);
        if preview.loading {
            ui.label(RichText::new(aurora_i18n::tr!("common-loading-2")).color(palette.muted));
        } else if preview.failed {
            ui.label(RichText::new(aurora_i18n::tr!("tasia-feed-gallery-image-failed")).color(palette.muted));
        } else if let Some(texture) = &preview.texture {
            let pixels = texture.size_vec2();
            let scale = preview.zoom.unwrap_or(fit_scale);
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                ui.add(egui::Image::new((texture.id(), pixels * scale)));
            });
        }
    });
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        open = false;
    }
    preview.open = open;
    action
}
