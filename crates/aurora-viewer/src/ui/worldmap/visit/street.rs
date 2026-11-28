//! Optional ground-level preview of photos the resident chose in Visit View.
//! It is a flat-image viewer with honest labels: a photograph is not a 360°
//! capture, and nearby photos are only connected by the Visit View overlap
//! heuristic. Nothing here picks a file, infers a location or leaves the PC.

use super::{MIN_SEPARATION_METRES, OVERLAP_METRES, State};
use crate::settings::MapSettings;
use crate::theme::Palette;
use crate::ui::environment::compass_point;
use crate::ui::widgets::{self, ActionKind, Floater};
use crate::world::World;
use aurora_i18n::tr;
use egui::{Pos2, Rect, Sense, pos2, vec2};
use glam::{DVec2, DVec3};

struct View {
    texture: egui::TextureHandle,
    name: String,
    at: DVec3,
}

/// Photos anchored to a coordinate already represented by an earlier photo
/// are not a second viewpoint: Visit View says so, and Street Explorer must
/// not offer two arrows to the same spot.
fn is_viewpoint(points: &[DVec3], index: usize) -> bool {
    let Some(at) = points.get(index) else {
        return false;
    };
    !points[..index].iter().any(|other| other.x == at.x && other.y == at.y)
}

/// Which chosen viewpoints can honestly be stepped to from `index`. Only
/// horizontal distance is used: altitude does not make two photos neighbours.
pub fn neighbours_at(points: &[DVec3], index: usize) -> (Option<usize>, Option<usize>) {
    let Some(here) = points.get(index) else {
        return (None, None);
    };
    let mut previous = None;
    let mut next = None;
    let mut previous_distance = f64::MAX;
    let mut next_distance = f64::MAX;
    for (i, other) in points.iter().enumerate() {
        if i == index || !is_viewpoint(points, i) {
            continue;
        }
        let d = DVec3::new(here.x - other.x, here.y - other.y, 0.0).length();
        if !(MIN_SEPARATION_METRES..=OVERLAP_METRES).contains(&d) {
            continue;
        }
        if i < index && d < previous_distance {
            previous = Some(i);
            previous_distance = d;
        }
        if i > index && d < next_distance {
            next = Some(i);
            next_distance = d;
        }
    }
    (previous, next)
}

/// The window of a still photo shown for a heading. It is a preview crop, not
/// a perspective-correct 360° projection; the panel says so on screen.
pub fn uv_for_heading(fov_degrees: f32, heading_degrees: f32) -> Rect {
    let span = (fov_degrees / 360.0).clamp(1.0 / 16.0, 1.0);
    let offset = (heading_degrees.sin() * 0.5) * (1.0 - span);
    let center = 0.5 + offset;
    Rect::from_min_max(pos2(center - span * 0.5, 0.0), pos2(center + span * 0.5, 1.0))
}

fn mini_point(at: DVec3, center: DVec3, extent: DVec2, rect: Rect) -> Pos2 {
    let half = rect.size() * 0.5 - vec2(8.0, 8.0);
    let x = ((at.x - center.x) / extent.x.max(1.0)) as f32 * half.x;
    let y = ((at.y - center.y) / extent.y.max(1.0)) as f32 * half.y;
    rect.center() + vec2(x, -y)
}

pub fn ui(state: &mut State, ctx: &egui::Context, p: &Palette, world: &World, opts: &MapSettings) -> Option<DVec3> {
    if !state.street_open {
        return None;
    }
    let mut open = state.street_open;
    let mut close = false;
    let screen = ctx.content_rect();
    let size = vec2(
        (screen.width() * 0.82).clamp(640.0, 1100.0),
        (screen.height() * 0.78).clamp(420.0, 760.0),
    );
    let at = pos2((screen.width() - size.x) * 0.5, (screen.height() - size.y) * 0.5);
    let shown = Floater::new("worldmap-street", tr!("ui-worldmap-street"), at, size)
        .steady_size()
        .show(ctx, p, &mut open, |ui| {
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
            let views: Vec<View> = state
                .photos
                .iter()
                .filter_map(|photo| {
                    photo.texture.as_ref().map(|texture| View {
                        texture: texture.clone(),
                        name: photo.name.clone(),
                        at: photo.at,
                    })
                })
                .collect();
            if views.is_empty() {
                ui.label(egui::RichText::new(tr!("ui-worldmap-street-empty")).size(12.0).color(p.muted));
                return None;
            }
            if state.street_index >= views.len() {
                state.street_index = views.len() - 1;
            }
            let current = state.street_index;
            let view = &views[current];
            let heading = state.street_heading.rem_euclid(360.0);
            let degrees = heading.round() as u32;
            ui.label(
                egui::RichText::new(tr!(
                    "ui-worldmap-street-direction",
                    point = compass_point(heading),
                    degrees = degrees
                ))
                .size(12.0)
                .color(p.ink),
            );
            ui.label(egui::RichText::new(tr!("ui-worldmap-street-preview")).size(10.0).color(p.muted));

            let (previous, next) = neighbours_at(&views.iter().map(|v| v.at).collect::<Vec<_>>(), current);
            let available = ui.available_size();
            let nav = 38.0;
            let image_height = (available.y - 132.0).max(160.0);
            let mut stepped = None;
            ui.horizontal_top(|ui| {
                if widgets::action_button_if(
                    ui,
                    p,
                    "chevron-left",
                    "",
                    ActionKind::Flat,
                    vec2(nav, image_height.min(64.0)),
                    previous.is_some(),
                )
                .on_hover_text(tr!("ui-worldmap-street-prev"))
                .clicked()
                {
                    stepped = previous;
                }
                let image_size = vec2((available.x - nav * 2.0 - 12.0).max(200.0), image_height);
                let image = egui::Image::new(&view.texture)
                    .uv(uv_for_heading(state.street_fov, heading))
                    .fit_to_exact_size(image_size)
                    .sense(Sense::drag());
                let response = ui.add(image);
                if response.dragged() {
                    state.street_heading = (state.street_heading + response.drag_delta().x * 0.35).rem_euclid(360.0);
                }
                if widgets::action_button_if(
                    ui,
                    p,
                    "chevron-right",
                    "",
                    ActionKind::Flat,
                    vec2(nav, image_height.min(64.0)),
                    next.is_some(),
                )
                .on_hover_text(tr!("ui-worldmap-street-next"))
                .clicked()
                {
                    stepped = next;
                }
            });
            if let Some(index) = stepped {
                state.street_index = index;
                state.street_heading = 0.0;
                return None;
            }
            ui.label(egui::RichText::new(tr!("ui-worldmap-street-look")).size(10.0).color(p.muted));
            if previous.is_none() && next.is_none() {
                ui.label(
                    egui::RichText::new(tr!("ui-worldmap-street-no-neighbour"))
                        .size(10.0)
                        .color(p.muted),
                );
            }
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tr!("ui-worldmap-street-fov")).size(11.0).color(p.muted));
                ui.add(egui::Slider::new(&mut state.street_fov, 45.0..=110.0).show_value(true));
            });

            // A small schematic map: the chosen anchors and the current look
            // direction, without making a tile request or showing a coordinate
            // the resident did not choose.
            let (mini, _) = ui.allocate_exact_size(vec2(ui.available_width(), 68.0), Sense::hover());
            let painter = ui.painter_at(mini);
            painter.rect_filled(mini, ui.visuals().widgets.inactive.corner_radius, p.raised.gamma_multiply(0.18));
            let center = view.at;
            let extent = DVec2::new(
                views.iter().map(|v| (v.at.x - center.x).abs()).fold(24.0f64, f64::max),
                views.iter().map(|v| (v.at.y - center.y).abs()).fold(24.0f64, f64::max),
            );
            let here = mini_point(center, center, extent, mini);
            let direction = vec2(heading.to_radians().sin(), -heading.to_radians().cos());
            painter.line_segment([here, here + direction * 22.0], egui::Stroke::new(2.0, p.violet_light));
            for (i, other) in views.iter().enumerate() {
                let at = mini_point(other.at, center, extent, mini);
                painter.circle_filled(
                    at,
                    if i == current { 4.0 } else { 2.5 },
                    if i == current { p.violet } else { p.ink },
                );
            }
            ui.label(egui::RichText::new(tr!("ui-worldmap-street-minimap")).size(10.0).color(p.muted));

            ui.label(egui::RichText::new(&view.name).size(11.0).color(p.muted));
            let mut view_request = None;
            ui.horizontal(|ui| {
                if widgets::flat_button(ui, p, tr!("ui-worldmap-street-show-map")).clicked() {
                    view_request = Some(view.at);
                }
                if widgets::flat_button(ui, p, tr!("ui-worldmap-street-exit")).clicked() {
                    close = true;
                }
            });
            view_request
        });
    state.street_open = open && !close;
    if close || !open {
        state.street_heading = 0.0;
        state.street_fov = 90.0;
    }
    shown.flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64) -> DVec3 {
        DVec3::new(x, 0.0, 20.0)
    }

    #[test]
    fn only_nearby_distinct_viewpoints_are_connected() {
        let points = [at(0.0), at(8.0), at(40.0), at(0.0)];
        assert_eq!(neighbours_at(&points, 0), (None, Some(1)));
        assert_eq!(neighbours_at(&points, 1), (Some(0), None));
        assert_eq!(
            neighbours_at(&points, 3),
            (Some(1), None),
            "a duplicate photo reuses the earlier viewpoint, not a second one"
        );
        assert_eq!(neighbours_at(&points, 9), (None, None));
    }

    #[test]
    fn the_preview_window_stays_inside_the_photo() {
        let narrow = uv_for_heading(90.0, 0.0);
        assert!((narrow.center().x - 0.5).abs() < 0.001);
        let east = uv_for_heading(90.0, 90.0);
        assert!(east.min.x > narrow.min.x);
        assert!(east.max.x <= 1.0);
        let west = uv_for_heading(90.0, 270.0);
        assert!(west.max.x < narrow.max.x);
        assert!(west.min.x >= 0.0);
    }
}
