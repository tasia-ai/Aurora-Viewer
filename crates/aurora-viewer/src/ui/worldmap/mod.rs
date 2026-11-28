//! World map floater (LLFloaterWorldMap + LLWorldMapView): map server tiles
//! by mip level with coarser levels shown while the current one loads,
//! region names and access, people, hubs, land for sale and events,
//! home, our position and camera cone, the tracked location; wheel zoom
//! around the pointer, drag pan, click to track, double-click to teleport.
//! Two layouts (Preferences › Aurora › World map): the map filling the
//! window with its controls floating over it (`overlay.rs`, the default),
//! or Firestorm's right panel with the legend, landmarks, region search,
//! the coordinates and the teleport / SLurl buttons.
//!
//! Ported from Firestorm's llworldmapview.cpp / llfloaterworldmap.cpp
//! (originally LGPL 2.1, Linden Research, Inc.).

mod live_mask;
mod overlay;
mod planet;
mod terrain3d;
mod visit;

use super::map_tiles::{MAP_LEVELS, MapTiles, scale_to_level, tile_origin};
use super::minimap::{MapCamera, TRACK_COLOR, View, draw_directions, draw_self, draw_tracking, text_shadow, to_global};
use super::widgets::{self, ActionKind, Floater};
use crate::settings::{MapSettings, WorldMapProjection, WorldMapStyle};
use crate::theme::Palette;
use crate::ui::environment::compass_point;
use crate::world::World;
use crate::world::place_details::Source;
use crate::world::worldmap::{Track, access_label, location_label, teleport_command};
use aurora_net::{NetCommand, map_item};
use egui::{Color32, Id, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};
use glam::DVec2;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Ocean under the tiles (#1D475F).
const OCEAN: Color32 = Color32::from_rgb(0x1D, 0x47, 0x5F);
const DOWN_FILL: Color32 = Color32::from_rgba_premultiplied(20, 0, 0, 102);
/// Labels from this zoom (DRAW_TEXT_THRESHOLD, px per region).
const DRAW_TEXT_THRESHOLD: f32 = 96.0;
/// Region info, people and items up to this mip level (DRAW_SIMINFO_THRESHOLD).
const DRAW_SIMINFO_THRESHOLD: u32 = 3;
/// Zoom slider: log2(scale / 256), up to 4096 px per region.
const ZOOM_MAX: f32 = 4.0;
const ZOOM_MIN: f32 = -8.0;
/// Zoom animation (MAP_ZOOM_ACCELERATION_TIME / MAP_ZOOM_MAX_INTERP).
const ZOOM_TIME: f32 = 0.3;
const ZOOM_MAX_INTERP: f32 = 0.5;
/// Pan smoothing time constants (MAP_ITERP_TIME_CONSTANT, centering).
const PAN_TAU: f32 = 0.75;
/// The side panel layout's column, and the least room its map keeps beside it.
const SIDE_W: f32 = 236.0;
const SIDE_MAP_MIN: (f32, f32) = (120.0, 160.0);
const PAN_TAU_CENTER: f32 = 0.1;
/// Items clickable within this many points.
const ITEM_PICK: f32 = 6.0;

/// Kinds of map items drawn as icons.
#[derive(Clone, Copy, PartialEq)]
enum ItemKind {
    Infohub,
    Telehub,
    ForSale,
    ForSaleAdult,
    EventPg,
    EventMature,
    EventAdult,
}

pub struct WorldMapUi {
    /// Pan in points (y down) and its smoothed target.
    pan: Vec2,
    target_pan: Vec2,
    pan_tau: f32,
    /// log2(pixels per region / 256), animated towards `target_zoom`.
    zoom: f32,
    target_zoom: f32,
    /// Pointer the zoom keeps fixed, relative to the view center.
    zoom_pivot: Option<Vec2>,
    was_open: bool,
    focus_search: bool,
    tiles_complete: bool,
    search: String,
    selected: Option<(u32, u32)>,
    /// Inventory landmark picked in the list (item id, asset id, name).
    landmark: Option<(Uuid, Uuid, String)>,
    last_scale: f32,
    /// Spherical planet camera: owns the orbit, altitude and fly-to.
    planet: planet::Camera,
    planet_was_on: bool,
    /// Live grid-derived land/water mask, rebuilt only when visible grid data
    /// or the resident's footprint changes. It is never a saved projection.
    live_mask: live_mask::Cache,
    /// Internal local reconstruction for Visit View / Street Explorer. It
    /// takes precedence over the saved projection but is never persisted.
    terrain_view: bool,
    /// Cinematic local terrain camera, used by the opt-in Visit View.
    terrain: terrain3d::Camera,
    terrain_was_on: bool,
    /// Height snapshots of the visible regions, copied only when their
    /// simulator patches change (`Heightmap::generation`).
    height_cache: terrain3d::HeightCache,
    /// Explicit, local photos of saved visits (optional Visit View).
    visit: visit::State,
    /// The floating panels of the full-frame layout.
    ov: overlay::Overlay,
    /// Inventory thumbnails, avatar pictures and landmark folders to load
    /// (drained by the app).
    pub wanted_images: HashSet<Uuid>,
    pub wanted_pics: HashSet<Uuid>,
    pub want_folders: HashSet<Uuid>,
    /// AURORA_DEMO_MAP=legacy: the side panel without touching the setting.
    pub demo_style: Option<WorldMapStyle>,
    /// AURORA_DEMO_MAP=planet/visit: view overrides for captures only; the saved
    /// Preferences stay as the resident left them.
    demo_projection: Option<WorldMapProjection>,
    demo_visit: bool,
    /// The teleport history's days in the drawer: the zone of Places
    /// (`tp_history_zone`), set by the app before each frame.
    pub history_zone: crate::settings::HistoryZone,
}

impl Default for WorldMapUi {
    fn default() -> Self {
        WorldMapUi {
            pan: Vec2::ZERO,
            target_pan: Vec2::ZERO,
            pan_tau: PAN_TAU,
            zoom: -1.0,
            target_zoom: -1.0,
            zoom_pivot: None,
            was_open: false,
            focus_search: false,
            tiles_complete: false,
            search: String::new(),
            selected: None,
            landmark: None,
            last_scale: 0.0,
            planet: planet::Camera::default(),
            planet_was_on: false,
            live_mask: live_mask::Cache::default(),
            terrain_view: false,
            terrain: terrain3d::Camera::default(),
            terrain_was_on: false,
            height_cache: HashMap::new(),
            visit: Default::default(),
            ov: Default::default(),
            wanted_images: HashSet::new(),
            wanted_pics: HashSet::new(),
            want_folders: HashSet::new(),
            demo_style: None,
            demo_projection: None,
            demo_visit: false,
            history_zone: crate::settings::HistoryZone::default(),
        }
    }
}

pub enum WorldMapAction {
    TrackRegion(String),
    TeleportHome,
    TeleportLandmark(Uuid),
    /// A place of the history, by its global position: on another OpenSim
    /// grid the app goes through its gatekeeper.
    TeleportHistory(glam::DVec3),
    /// The place card's "Info": the profile of the place.
    OpenPlace(Source),
}

/// Pictures the full-frame map shows, by id: inventory thumbnails
/// (`wanted_images`) and avatar pictures (`wanted_pics`).
pub struct MapPictures<'a> {
    pub images: &'a HashMap<Uuid, egui::TextureHandle>,
    pub avatars: &'a HashMap<Uuid, egui::TextureHandle>,
}

/// What the resident did on the map itself this frame.
#[derive(Default)]
struct MapInput {
    /// A click, a drag or the wheel: the search lets go of its suggestions.
    touched: bool,
    dragging: bool,
    /// A landmark pin clicked (its index in the pins), double-clicked.
    pin: Option<(usize, bool)>,
}

/// One coordinate system for every mark of the map. During a 2D/3D
/// transition the flat projection gives place to the terrain camera, so
/// labels, people, tracking and clicks stay attached to the same places.
struct MapProjection {
    mix: f32,
    view: View,
    terrain: terrain3d::Camera,
    heights: terrain3d::HeightField,
    rect: Rect,
    /// Some only while the spherical planet is shown: no flat fallback is
    /// allowed there, or a mark on the far side would float over the globe.
    planet: Option<planet::Frame>,
}

impl MapProjection {
    fn at(&self, x: f64, y: f64) -> Pos2 {
        if let Some(frame) = &self.planet {
            // Outside the viewport: every caller's rect.contains() drops it.
            return frame.project(x, y).unwrap_or(pos2(f32::MAX, f32::MAX));
        }
        let flat = self.view.to_screen(x, y);
        if self.mix <= 0.0 {
            return flat;
        }
        let Some(terrain) = self.terrain.project(x, y, self.heights.height(x, y), self.rect) else {
            return flat;
        };
        if self.mix >= 1.0 { terrain } else { flat.lerp(terrain, self.mix) }
    }

    fn global(&self, p: Pos2) -> (f64, f64) {
        if let Some(frame) = &self.planet {
            return frame.pick(p).unwrap_or((f64::MAX, f64::MAX));
        }
        let flat = self.view.to_global(p);
        if self.mix <= 0.0 {
            return flat;
        }
        let Some(at) = self.terrain.pick(p, self.rect, self.heights.water, &self.heights) else {
            return flat;
        };
        if self.mix >= 1.0 {
            (at.x, at.y)
        } else {
            let k = self.mix as f64;
            (flat.0 + (at.x - flat.0) * k, flat.1 + (at.y - flat.1) * k)
        }
    }
}

impl WorldMapUi {
    /// How the map open last frame is shown again, read once per frame
    /// drawn: true when a script without BEACON_FOCUS_MAP showed it last
    /// (`widgets::show_floater_quietly`) and no show of the user's came
    /// since the last frame (`widgets::take_floater_keyboard`).
    /// A show by a button or a link (`widgets::show_floater`) puts the
    /// keyboard in its search again, LLFloater::openFloater running
    /// LLFloaterWorldMap::onOpen on every showInstance; so does an expand of
    /// the minimized map by its toolbar button or Ctrl+M
    /// (LLFloaterReg::toggleInstance opens a floater that is not shown).
    /// Its title button only unminimizes (LLFloater::setMinimized) and takes
    /// nothing. A minimized map hidden with the interface expands when the
    /// interface comes back: a script's show waits with it, until a show by
    /// the user replaces it. A script's show after the user's leaves the
    /// keyboard that show gave the search (LLFloaterWorldMap::onOpen has
    /// focused it already; setVisibleAndFrontmost(false) takes nothing back),
    /// also while it waits for the map to draw.
    fn take_show(&mut self, ctx: &egui::Context) -> bool {
        let shown = widgets::take_floater_shown(ctx, "worldmap");
        let users = widgets::take_floater_keyboard(ctx, "worldmap");
        let expanding = widgets::floater_expand_asked(ctx, "worldmap") && widgets::floater_minimized(ctx, "worldmap");
        let quiet = if expanding {
            widgets::floater_shown_quietly(ctx, "worldmap")
        } else {
            widgets::take_floater_quiet(ctx, "worldmap")
        };
        let by_script = quiet && !users;
        if self.was_open && (shown || expanding) {
            self.focus_search |= !by_script;
        }
        by_script
    }

    /// AURORA_DEMO_MAP=search:<text>: the region search, as if typed.
    pub fn demo_search(&mut self, world: &mut World, text: &str) {
        self.search = text.to_owned();
        self.selected = None;
        world.map.search_region(text);
        self.ov.demo_search(text);
    }

    /// AURORA_DEMO_MAP=drawer:<landmarks|history|friends>: the drawer open
    /// on that tab.
    pub fn demo_drawer(&mut self, tab: &str) {
        self.ov.demo_drawer(tab);
    }

    /// AURORA_DEMO_MAP=planet / visit: capture the globe or its local
    /// reconstruction without changing the resident's shared Preferences.
    pub fn demo_view(&mut self, projection: WorldMapProjection, visit: bool) {
        self.demo_projection = Some(projection);
        self.demo_visit = visit;
        self.terrain_view = visit;
        if visit {
            self.visit.demo_open();
        }
    }

    /// Center the map on a global position (centerOnTarget).
    fn center_on(&mut self, world: &World, cam: &MapCamera, x: f64, y: f64) {
        let (cx, cy) = to_global(world, cam.pos);
        let s = 256.0 * self.zoom.exp2() / 256.0;
        self.target_pan = vec2(-((x - cx) as f32 * s).floor(), ((y - cy) as f32 * s).floor());
        self.pan_tau = PAN_TAU_CENTER;
        if self.terrain_view {
            // Visit View's local reconstruction owns the camera while it is
            // active; no teleport is sent by the map.
            self.terrain.fly_to(x, y, self.terrain.focus_z);
        } else if self.planet_was_on {
            // A landmark, a friend and a scripted beacon all fly to the same
            // grid coordinate; no teleport is sent by the map.
            self.planet.fly_to(x, y);
        }
    }

    /// Show on map, llMapDestination's BEACON_FOCUS_MAP, a followed friend:
    /// centre on the place as soon as its region is known
    /// (LLFloaterWorldMap autofocus, centerOnTarget).
    fn focus(&mut self, world: &mut World, cam: &MapCamera) {
        if let Some((x, y)) = world.map.focus_target() {
            world.map.focus_track = false;
            self.center_on(world, cam, x, y);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        world: &mut World,
        tiles: &mut MapTiles,
        cam: &MapCamera,
        opts: &mut MapSettings,
        style: WorldMapStyle,
        pictures: &MapPictures,
        open: &mut bool,
    ) -> Vec<WorldMapAction> {
        let mut actions = Vec::new();
        // Capture overrides live for this frame only: the demo never writes
        // the resident's shared world-map settings.
        let mut demo_opts = self.demo_projection.map(|projection| {
            let mut copy = opts.clone();
            copy.world_projection = projection;
            if self.demo_visit {
                copy.world_history_photo_reconstruction = true;
            }
            copy
        });
        let opts = demo_opts.as_mut().unwrap_or(opts);
        // RlvUIEnabler::onToggleShowWorldMap (rlvui.cpp) closes the floater
        // and its generic floater filter (filterFloaterGeneric) refuses to
        // show it while @showworldmap holds, whatever asked for it: no frame
        // is drawn and no map item is asked for.
        *open &= !world.rlva.has("showworldmap");
        // Visit View never decodes or keeps an image when the resident's
        // location is hidden, consent is off, or the cache is not to be kept.
        self.visit.poll(ctx, opts, !world.rlva.has("showloc"));
        if !*open {
            self.was_open = false;
            self.focus_search = false;
            widgets::take_floater_quiet(ctx, "worldmap");
            widgets::take_floater_shown(ctx, "worldmap");
            widgets::take_floater_keyboard(ctx, "worldmap");
            return actions;
        }
        let by_script = self.take_show(ctx);
        if !self.was_open {
            // LLFloaterWorldMap::onOpen: back on our position, items reloaded,
            // and the location editor takes the keyboard when the floater
            // opens focused: always for the user (toolbar, menus, Ctrl+M, "show
            // on map"), with BEACON_FOCUS_MAP for a script
            self.was_open = true;
            self.focus_search = !by_script;
            // A session can outlive a region circuit: its handle may be
            // reused with fresh heights, so start the map's snapshots over.
            self.height_cache.clear();
            self.pan = Vec2::ZERO;
            self.target_pan = Vec2::ZERO;
            self.zoom = (opts.world_scale.max(1.0) / 256.0).log2().clamp(ZOOM_MIN, ZOOM_MAX);
            self.target_zoom = self.zoom;
            let (gx, gy) = to_global(world, cam.pos);
            self.terrain.at_agent(gx, gy, world.agent.position.z, cam.dir.y.atan2(cam.dir.x));
            // The globe always opens whole, even offline: no tile, height or
            // region data is needed to see the planet itself.
            self.planet.enter_at(gx, gy, grid_extent(world));
            self.planet_was_on = opts.world_projection == WorldMapProjection::Planet;
            world.map.reload_items(false);
        }
        self.focus(world, cam);
        let screen = ctx.content_rect();
        if self.demo_style.unwrap_or(style) == WorldMapStyle::Aurora {
            // the mockup's window: a map twice the side panel layout's
            let size = vec2(1040.0, 640.0);
            let default_pos = pos2((screen.width() - size.x).max(0.0) * 0.5, 60.0);
            Floater::new("worldmap", aurora_i18n::tr!("common-world-map"), default_pos, size)
                .help(aurora_i18n::tr!(
                    "ui-worldmap-click-place-marker-double-click-teleport-wheel-zoom-drag"
                ))
                .show(ctx, p, open, |ui| {
                    self.full_frame(ui, p, world, tiles, cam, opts, pictures, &mut actions);
                });
            if let Some(at) = self.visit.street_ui(ctx, p, world, opts) {
                self.terrain_view = true;
                self.center_on(world, cam, at.x, at.y);
                self.terrain.fly_to(at.x, at.y, at.z as f32);
            }
            return actions;
        }
        let default_pos = pos2((screen.width() - 700.0).max(0.0) * 0.5, 60.0);
        let mut floater = Floater::new("worldmap", aurora_i18n::tr!("common-world-map"), default_pos, vec2(700.0, 600.0));
        floater.min_size = side_panel_min_size(ctx);
        floater
            .help(aurora_i18n::tr!(
                "ui-worldmap-click-place-marker-double-click-teleport-wheel-zoom-drag"
            ))
            // The side column's rows (X / Y / Z, the buttons) can measure
            // wider than `side` with a wide font or a larger text, and the
            // map takes all the rest: egui's frame followed the body, so the
            // window grew by that excess at every frame up to the screen's
            // width, and snapped back after each drag of an edge (#2669).
            // The body is laid out in the window's rect instead.
            .steady_size()
            .show(ctx, p, open, |ui| {
                let avail = ui.available_size();
                let gap = ui.spacing().item_spacing.x;
                ui.horizontal_top(|ui| {
                    let map_size = vec2(
                        (avail.x - SIDE_W - gap).max(SIDE_MAP_MIN.0).floor(),
                        avail.y.max(SIDE_MAP_MIN.1).floor(),
                    );
                    self.map(ui, p, world, tiles, cam, opts, map_size, None);
                    ui.vertical(|ui| {
                        ui.set_width(SIDE_W);
                        ui.set_max_width(SIDE_W);
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        let footer_height = side_footer_height(ui.ctx());
                        let scroll_height = (avail.y - footer_height - ui.spacing().item_spacing.y).max(0.0);
                        egui::ScrollArea::vertical()
                            .id_salt("worldmap-side")
                            .auto_shrink([false, false])
                            .max_height(scroll_height)
                            .show(ui, |ui| {
                                self.side_panel(ui, p, world, cam, opts, &mut actions);
                            });
                        let footer = ui.vertical(|ui| self.position_panel(ui, p, world, cam, &mut actions));
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(side_footer_id(), footer.response.rect.height()));
                    });
                });
            });
        if let Some(at) = self.visit.street_ui(ctx, p, world, opts) {
            self.terrain_view = true;
            self.center_on(world, cam, at.x, at.y);
            self.terrain.fly_to(at.x, at.y, at.z as f32);
        }
        actions
    }

    #[allow(clippy::too_many_arguments)]
    fn map(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        world: &mut World,
        tiles: &mut MapTiles,
        cam: &MapCamera,
        opts: &mut MapSettings,
        size: Vec2,
        full_frame: Option<&[overlay::Pin<'_>]>,
    ) -> MapInput {
        // the full-frame layout: its labels, and the landmarks as pins
        let aurora = full_frame.is_some();
        let pins = full_frame.unwrap_or(&[]);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let dt = ui.input(|i| i.stable_dt).min(0.1);

        // --- projection: one authority for the globe, the terrain and the flat map ---
        // Visit View's local reconstruction is internal: it borrows this map
        // without ever changing the saved Flat / Planet choice.
        let wants_terrain = self.terrain_view;
        let wants_planet = opts.world_projection == WorldMapProjection::Planet && !wants_terrain;
        if wants_planet != self.planet_was_on {
            if wants_planet {
                let base = to_global(world, cam.pos);
                self.planet.enter_at(base.0, base.1, grid_extent(world));
            }
            self.planet_was_on = wants_planet;
        }
        if wants_terrain != self.terrain_was_on {
            if wants_terrain {
                let base = to_global(world, cam.pos);
                let ppr = 256.0 * self.zoom.exp2() / 256.0;
                let center = DVec2::new(base.0 - self.pan.x as f64 / ppr as f64, base.1 + self.pan.y as f64 / ppr as f64);
                self.terrain.enter_terrain(center, 256.0 * self.zoom.exp2());
            } else {
                self.terrain.leave_terrain();
            }
            self.terrain_was_on = wants_terrain;
        }
        if wants_planet {
            // Held drags suppress orbit momentum; the last frame's motion is
            // released only when the button goes up.
            self.planet.set_dragging(resp.dragged());
            self.planet.update(dt as f64);
            if self.planet.is_moving() {
                ui.ctx().request_repaint();
            }
        }
        self.terrain.update(dt, wants_terrain);
        let mix = if wants_planet { 0.0 } else { self.terrain.blend };
        if mix > 0.0 && self.terrain.animating(wants_terrain) {
            ui.ctx().request_repaint();
        }

        // --- zoom (wheel around the pointer, animated) and pan / orbit ---
        let zoom_min = {
            // adjustZoomSliderBounds: at most 512 regions across
            let ppr = ((rect.width().min(rect.height()) / 512.0 / 0.2).floor() * 0.2).clamp(1.0, 128.0);
            (ppr / 256.0).log2().max(ZOOM_MIN)
        };
        let mut input = MapInput {
            touched: resp.drag_started() || resp.clicked(),
            dragging: resp.dragged(),
            pin: None,
        };
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                input.touched = true;
                if wants_planet {
                    let pointer = resp.hover_pos().unwrap_or(rect.center());
                    self.planet.zoom_at(scroll, pointer, rect);
                } else if wants_terrain && mix > 0.0 {
                    self.terrain.zoom(scroll);
                } else {
                    self.target_zoom = (self.target_zoom + scroll / 50.0 / 3.0).clamp(zoom_min, ZOOM_MAX);
                    self.zoom_pivot = resp.hover_pos().map(|m| m - rect.center());
                }
            }
        }
        self.target_zoom = self.target_zoom.clamp(zoom_min, ZOOM_MAX);
        let old_scale = 256.0 * self.zoom.exp2();
        if (self.zoom - self.target_zoom).abs() > 0.005 {
            let k = (dt / ZOOM_TIME).min(ZOOM_MAX_INTERP);
            self.zoom += (self.target_zoom - self.zoom) * k;
        } else {
            self.zoom = self.target_zoom;
            self.zoom_pivot = None;
        }
        let mut scale = 256.0 * self.zoom.exp2();
        if mix > 0.0 {
            // The flat zoom slider and the terrain distance are one control:
            // leaving 3D returns to the zoom the resident chose there.
            scale = self
                .terrain
                .equivalent_scale()
                .clamp(256.0 * 2f32.powf(zoom_min), 256.0 * 2f32.powf(ZOOM_MAX));
            self.zoom = (scale / 256.0).log2().clamp(zoom_min, ZOOM_MAX);
            self.target_zoom = self.zoom;
            self.zoom_pivot = None;
        }
        if scale != old_scale && mix == 0.0 {
            // LLWorldMapView::setScale: the point under the pivot stays put
            let kk = scale / old_scale;
            let rel = self.zoom_pivot.unwrap_or(Vec2::ZERO);
            self.pan = self.pan * kk + rel * (1.0 - kk);
            self.target_pan = self.target_pan * kk + rel * (1.0 - kk);
        }
        opts.world_scale = scale;
        if resp.dragged() {
            let delta = resp.drag_delta();
            if wants_planet {
                // Left drag rotates the sphere; the mouse wheel is its zoom.
                self.planet.orbit(delta, rect);
                input.touched = true;
            } else if wants_terrain && mix > 0.0 {
                // Left drag orbits; Shift-drag pans, keeping the focus at
                // the pointer's height instead of sliding over the ground.
                if ui.input(|i| i.modifiers.shift || i.pointer.middle_down()) {
                    self.terrain.pan(delta, rect);
                } else {
                    self.terrain.orbit(delta, dt);
                }
            } else {
                self.pan += delta;
                self.target_pan = self.pan;
                self.pan_tau = PAN_TAU;
            }
        } else if mix == 0.0 && !wants_planet {
            let k = 1.0 - (-dt / self.pan_tau).exp2();
            self.pan += (self.target_pan - self.pan) * k;
        }
        if wants_planet {
            let (secondary, delta) = ui.input(|i| (i.pointer.secondary_down(), i.pointer.delta()));
            if secondary && resp.hovered() && delta != Vec2::ZERO {
                // Right drag changes the view's roll, never the globe focus.
                self.planet.orient(delta);
                input.touched = true;
            }
        }
        if scale != self.last_scale {
            self.tiles_complete = false;
            self.last_scale = scale;
        }

        let ppm = scale / 256.0;
        let view = View::new(rect.center() + self.pan, to_global(world, cam.pos), ppm, 0.0);
        let level = scale_to_level(scale);
        let info = level <= DRAW_SIMINFO_THRESHOLD;
        let heights = if mix > 0.0 {
            terrain3d::HeightField::new(world, self.terrain.focus, self.terrain.distance, &mut self.height_cache)
        } else {
            terrain3d::HeightField::empty()
        };

        // --- ocean + tiles (coarser levels under the loading one) ---
        // The planet draws its own opaque sky and surface: the flat picture
        // would be an invisible second map underneath it.
        if mix < 1.0 && !wants_planet {
            let mut flat = painter.clone();
            flat.multiply_opacity(1.0 - mix);
            flat.rect_filled(rect, 0.0, OCEAN);
            let gmin = view.to_global(rect.left_bottom());
            let gmax = view.to_global(rect.right_top());
            if !self.tiles_complete {
                for l in (level + 1..=MAP_LEVELS).rev() {
                    draw_level(&flat, tiles, &view, gmin, gmax, l, false);
                }
                if level > 1 {
                    draw_level(&flat, tiles, &view, gmin, gmax, level - 1, false);
                }
            }
            self.tiles_complete = draw_level(&flat, tiles, &view, gmin, gmax, level, true);
        }
        let planet_frame = wants_planet.then(|| self.planet.frame(rect));
        if let Some(frame) = &planet_frame {
            let (texture, center, half, version) = planet_surface(tiles, frame);
            // The live neighbourhood follows the resident, not the orbit: an
            // island appears or disappears as their grid position changes.
            let (gx, gy) = to_global(world, world.agent.position);
            let live = live_mask::surface(world, [gx, gy], &mut self.live_mask);
            let quality = match opts.world_3d_quality {
                crate::settings::WorldMap3dQuality::Low => 0,
                crate::settings::WorldMap3dQuality::Balanced => 1,
                crate::settings::WorldMap3dQuality::High => 2,
            };
            let time = ui.input(|i| i.time) as f32;
            let surface = planet::Surface {
                image: texture,
                center,
                half_extent: half,
                version,
            };
            aurora_render::planet::paint(
                &painter,
                rect,
                Id::unique("worldmap-planet"),
                frame.renderer_view(surface, live, quality, time),
            );
        } else if mix > 0.0 {
            terrain3d::paint(&painter, p, tiles, opts, &self.terrain, &heights, rect);
            visit::paint(
                &painter,
                p,
                &self.terrain,
                &self.visit,
                rect,
                mix,
                opts.world_history_photo_reconstruction && !world.rlva.has("showloc"),
            );
        }
        let planet_detail = planet_frame.as_ref().map_or(1.0, planet::Frame::detail);
        let projection = MapProjection {
            mix,
            view,
            terrain: self.terrain.clone(),
            heights,
            rect,
            planet: planet_frame,
        };

        // --- regions: down ones, labels, people counts ---
        let mut label_rects: Vec<Rect> = Vec::new();
        let my_sim = {
            let g = to_global(world, world.agent.position);
            world.map.sim_at_global(g.0, g.1).map(|(k, _)| k)
        };
        let mut visible = Vec::new();
        for (key, s) in &world.map.sims {
            let x0 = key.0 as f64 * 256.0;
            let y0 = key.1 as f64 * 256.0;
            let r = Rect::from_two_pos(projection.at(x0, y0), projection.at(x0 + s.size_x as f64, y0 + s.size_y as f64));
            if !r.intersects(rect) {
                continue;
            }
            visible.push(*key);
            if s.is_down() {
                painter.rect_filled(r, 0.0, DOWN_FILL);
            }
            if scale >= DRAW_TEXT_THRESHOLD && !world.rlva.has("showloc") {
                let alpha = if wants_planet {
                    planet::fade(planet_detail, 0.42, 0.72)
                } else {
                    1.0
                };
                let label_box = r.intersect(rect).shrink(2.0);
                let room = !wants_planet || !label_rects.iter().any(|placed| placed.intersects(label_box));
                if alpha > 0.01 && room {
                    if wants_planet {
                        label_rects.push(label_box);
                    }
                    if aurora {
                        let n: i32 =
                            world.map.agents.get(key).map(|v| v.iter().map(|a| a.2).sum()).unwrap_or(0) + i32::from(my_sim == Some(*key));
                        let coords = opts.world_grid_coords.then_some(*key);
                        let mut lp = painter.with_clip_rect(label_box);
                        lp.multiply_opacity(alpha);
                        region_label(&lp, p, r, s, n, coords);
                    } else {
                        let mut lp = painter.with_clip_rect(label_box);
                        lp.multiply_opacity(alpha);
                        let mut y = r.bottom() - 2.0;
                        if opts.world_grid_coords {
                            text_shadow(
                                &lp,
                                pos2(r.left() + 3.0, y - 28.0),
                                egui::Align2::LEFT_BOTTOM,
                                &format!("({}, {})", key.0, key.1),
                                11.0,
                                Color32::WHITE,
                            );
                        }
                        let n: i32 =
                            world.map.agents.get(key).map(|v| v.iter().map(|a| a.2).sum()).unwrap_or(0) + i32::from(my_sim == Some(*key));
                        let second = if s.is_down() || n == 0 {
                            format!("({})", s.access_label())
                        } else {
                            format!("({n} - {})", s.access_label())
                        };
                        text_shadow(
                            &lp,
                            pos2(r.left() + 3.0, y),
                            egui::Align2::LEFT_BOTTOM,
                            &second,
                            11.0,
                            Color32::WHITE,
                        );
                        y -= 14.0;
                        lp.text(
                            pos2(r.left() + 4.0, y + 1.0),
                            egui::Align2::LEFT_BOTTOM,
                            &s.name,
                            egui::FontId::proportional(12.5),
                            Color32::from_black_alpha(200),
                        );
                        lp.text(
                            pos2(r.left() + 3.0, y),
                            egui::Align2::LEFT_BOTTOM,
                            &s.name,
                            egui::FontId::proportional(12.5),
                            Color32::WHITE,
                        );
                    }
                }
            }
        }
        if info && opts.world_people {
            for key in &visible {
                if !world.map.sims.get(key).is_some_and(|s| s.is_down()) {
                    world.map.want_agents(*key);
                }
            }
        }

        // --- items: hubs, land for sale, events ---
        // On the globe every layer fades in with distance, shares one density
        // budget and draws its most important marks last (over a cluster).
        let icon_alpha = if wants_planet {
            planet::fade(planet_detail, 0.02, 0.22)
        } else {
            1.0
        };
        let mut item_draw: Vec<(Pos2, &'static str, Color32, ItemKind, usize, u8)> = Vec::new();
        if info && icon_alpha > 0.01 {
            for (kind, ty, on) in [
                (ItemKind::ForSale, map_item::LAND_FOR_SALE, opts.world_land_for_sale),
                (ItemKind::ForSaleAdult, map_item::LAND_FOR_SALE_ADULT, opts.world_land_for_sale),
                (ItemKind::EventPg, map_item::PG_EVENT, opts.world_events),
                (
                    ItemKind::EventMature,
                    map_item::MATURE_EVENT,
                    opts.world_events && opts.world_mature_events,
                ),
                (
                    ItemKind::EventAdult,
                    map_item::ADULT_EVENT,
                    opts.world_events && opts.world_adult_events,
                ),
                (ItemKind::Telehub, map_item::TELEHUB, true),
            ] {
                if !on {
                    continue;
                }
                let Some(list) = world.map.items.get(&ty) else {
                    continue;
                };
                for (i, it) in list.iter().enumerate() {
                    let kind = if ty == map_item::TELEHUB {
                        if it.extra2 != 0 { ItemKind::Infohub } else { ItemKind::Telehub }
                    } else {
                        kind
                    };
                    if (kind == ItemKind::Infohub && !opts.world_infohubs) || (kind == ItemKind::Telehub && !opts.world_telehubs) {
                        continue;
                    }
                    let sp = projection.at(it.x as f64, it.y as f64);
                    if !rect.contains(sp) {
                        continue;
                    }
                    let (icon, col) = item_icon(kind, p);
                    item_draw.push((sp, icon, col, kind, i, mark_priority(kind)));
                }
            }
        }
        let item_clusters = wants_planet.then(|| {
            let positions: Vec<Pos2> = item_draw.iter().map(|m| m.0).collect();
            let priorities: Vec<u8> = item_draw.iter().map(|m| m.5).collect();
            globe_clusters(&positions, &priorities, planet_detail, 8.0, 72.0)
        });
        let item_order: Vec<usize> = item_clusters
            .as_ref()
            .map_or((0..item_draw.len()).collect(), |cs| cs.iter().map(|c| c.index).collect());
        let mut hits: Vec<(Pos2, ItemKind, usize)> = Vec::new();
        for index in item_order {
            let (sp, icon, col, kind, i, _) = item_draw[index];
            let mut ip = painter.clone();
            ip.multiply_opacity(icon_alpha);
            draw_icon(&ip, icon, sp, 16.0, col);
            hits.push((sp, kind, i));
            if let Some(count) = item_clusters
                .as_ref()
                .and_then(|cs| cs.iter().find(|c| c.index == index))
                .map(|c| c.count)
                && count > 1
            {
                draw_cluster_badge(ui, &painter, p, sp, count);
            }
        }

        // --- landmarks of the inventory (the full-frame layout's layer) ---
        let mut pin_draw: Vec<(Pos2, usize)> = Vec::new();
        if icon_alpha > 0.01 {
            for (i, pin) in pins.iter().enumerate() {
                let sp = projection.at(pin.x, pin.y);
                if rect.expand(8.0).contains(sp) {
                    pin_draw.push((sp, i));
                }
            }
        }
        let pin_clusters = wants_planet.then(|| {
            let positions: Vec<Pos2> = pin_draw.iter().map(|m| m.0).collect();
            let priorities = vec![80u8; pin_draw.len()];
            globe_clusters(&positions, &priorities, planet_detail, 4.0, 28.0)
        });
        let pin_order: Vec<usize> = pin_clusters
            .as_ref()
            .map_or((0..pin_draw.len()).collect(), |cs| cs.iter().map(|c| c.index).collect());
        let mut pin_hits: Vec<(Pos2, usize)> = Vec::new();
        for index in pin_order {
            let (sp, i) = pin_draw[index];
            let mut pp = painter.clone();
            pp.multiply_opacity(icon_alpha);
            pin_hits.push((draw_pin(&pp, p, sp), i));
            if let Some(count) = pin_clusters
                .as_ref()
                .and_then(|cs| cs.iter().find(|c| c.index == index))
                .map(|c| c.count)
                && count > 1
            {
                draw_cluster_badge(ui, &painter, p, sp, count);
            }
        }

        // --- home ---
        if let Some((hx, hy, _)) = world.map.home {
            let sp = projection.at(hx, hy);
            let home_alpha = if wants_planet {
                planet::fade(planet_detail, 0.05, 0.25)
            } else {
                1.0
            };
            if rect.contains(sp) && home_alpha > 0.01 {
                let mut hp = painter.clone();
                hp.multiply_opacity(home_alpha);
                draw_icon(&hp, "home-filled", sp, 16.0, Color32::from_rgb(255, 214, 102));
            }
        }

        // --- camera cone: white, fading out ---
        let dir = cam.dir.truncate();
        let dir = if dir.length() < 1e-3 { glam::Vec2::X } else { dir.normalize() };
        let apex = projection.at(projection.view.cam.0, projection.view.cam.1);
        let tip = projection.at(
            projection.view.cam.0 + dir.x as f64 * cam.far as f64,
            projection.view.cam.1 + dir.y as f64 * cam.far as f64,
        );
        let len = (tip - apex).length();
        let half = len * (cam.hfov * 0.5).tan();
        let fwd = if len > 1.0 { (tip - apex) / len } else { vec2(dir.x, -dir.y) };
        let left = vec2(-fwd.y, fwd.x);
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(apex, Color32::from_white_alpha(64));
        mesh.colored_vertex(apex + fwd * len + left * half, Color32::from_white_alpha(5));
        mesh.colored_vertex(apex + fwd * len - left * half, Color32::from_white_alpha(5));
        mesh.add_triangle(0, 1, 2);
        painter.add(egui::Shape::mesh(mesh));

        // --- people (MAP_ITEM_AGENT_LOCATIONS, stacked dots) ---
        if info && opts.world_people {
            let people_alpha = if wants_planet {
                planet::fade(planet_detail, 0.25, 0.55)
            } else {
                1.0
            };
            let mut people_draw: Vec<(Pos2, i32)> = Vec::new();
            if people_alpha > 0.01 {
                for key in &visible {
                    for (x, y, n) in world.map.agents.get(key).map(|v| v.as_slice()).unwrap_or(&[]) {
                        let sp = projection.at(*x as f64, *y as f64);
                        if rect.contains(sp) {
                            people_draw.push((sp, *n));
                        }
                    }
                }
            }
            let people_clusters = wants_planet.then(|| {
                let positions: Vec<Pos2> = people_draw.iter().map(|m| m.0).collect();
                let priorities = vec![20u8; people_draw.len()];
                globe_clusters(&positions, &priorities, planet_detail, 6.0, 40.0)
            });
            let people_order: Vec<usize> = people_clusters
                .as_ref()
                .map_or((0..people_draw.len()).collect(), |cs| cs.iter().map(|c| c.index).collect());
            let k = super::colors::get();
            let col = super::colors::c(k.map_other);
            for index in people_order {
                let (sp, n) = people_draw[index];
                let mut ap = painter.clone();
                ap.multiply_opacity(people_alpha);
                for i in 0..n.clamp(1, 20) as usize {
                    ap.circle(
                        sp - vec2(0.0, 3.0 * i as f32),
                        3.0,
                        col,
                        Stroke::new(1.0, Color32::from_black_alpha(160)),
                    );
                }
                if let Some(count) = people_clusters
                    .as_ref()
                    .and_then(|cs| cs.iter().find(|c| c.index == index))
                    .map(|c| c.count)
                    && count > 1
                {
                    draw_cluster_badge(ui, &painter, p, sp, count);
                }
            }
        }

        // --- ourselves ---
        let me = to_global(world, world.agent.position);
        let sp = projection.at(me.0, me.1);
        let me_col = super::colors::c(super::colors::get().map_me);
        if aurora && rect.shrink(2.0).contains(sp) {
            draw_heading(&painter, p, sp, dir);
        } else if rect.shrink(2.0).contains(sp) {
            draw_self(&painter, sp, 4.5, me_col);
        } else {
            draw_tracking(
                &painter,
                rect,
                sp,
                Color32::from_rgb(255, 204, 0),
                0.0,
                Some(aurora_i18n::tr!("ui-worldmap-you-are-here")),
            );
        }

        // --- tracking ---
        if let Some(t) = &world.map.track {
            let sp = projection.at(t.x, t.y);
            if aurora && rect.shrink(2.0).contains(sp) {
                // the full-frame layout's pin: its card says the rest
                let color = if t.pending {
                    ui.ctx().request_repaint();
                    let v = 0.5 + 0.5 * (std::f32::consts::PI * (ui.input(|i| i.time) as f32 % 2.0)).cos();
                    p.danger.gamma_multiply(0.4 + 0.6 * v)
                } else if t.invalid {
                    p.muted
                } else {
                    p.danger
                };
                draw_destination(&painter, sp, color);
            } else if t.pending {
                let v = 0.5 + 0.5 * (std::f32::consts::PI * (ui.input(|i| i.time) as f32 % 2.0)).cos();
                let col = Color32::from_rgb(0, (v * 127.0) as u8, (v * 255.0) as u8);
                draw_tracking(&painter, rect, sp, col, 0.0, Some(aurora_i18n::tr!("common-loading-2")));
                ui.ctx().request_repaint();
            } else if t.invalid {
                draw_tracking(
                    &painter,
                    rect,
                    sp,
                    Color32::from_rgb(0, 128, 255),
                    0.0,
                    Some(aurora_i18n::tr!("ui-worldmap-invalid-location")),
                );
            } else {
                draw_tracking(&painter, rect, sp, TRACK_COLOR, 0.0, Some(&t.label));
                // the rating of the region there (a llMapDestination, a
                // place link), left of its label as in the navigation bar
                if rect.shrink(2.0).contains(sp)
                    && let Some((_, sim)) = world.map.sim_at_global(t.x, t.y)
                {
                    let font = egui::FontId::proportional(11.0);
                    let label = painter.layout_no_wrap(t.label.clone(), font.clone(), Color32::WHITE);
                    let row = ui.fonts_mut(|f| f.row_height(&font));
                    let side = 12.0;
                    let at = pos2(sp.x - label.size().x * 0.5 - side - 4.0, sp.y + 9.0 + (row - side) * 0.5);
                    let badge = Rect::from_min_size(at, Vec2::splat(side));
                    widgets::paint_maturity_badge(&painter, p, super::bars::maturity_name(sim.access), badge, 2);
                }
            }
        }

        draw_directions(&painter, rect, 0.0);
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0, p.raised), egui::StrokeKind::Inside);

        // --- ask the regions on screen (updateVisibleBlocks, level <= 3) ---
        if info {
            let c = projection.global(rect.center());
            let (cx, cy) = (c.0 / 256.0, c.1 / 256.0);
            let hw = (rect.width() * 0.5 / scale) as f64;
            let hh = (rect.height() * 0.5 / scale) as f64;
            world.map.want_regions(
                (cx - hw - 1.0) as i64,
                (cy - hh - 1.0) as i64,
                (cx + hw + 1.0) as i64,
                (cy + hh + 1.0) as i64,
            );
        }

        // --- tooltip ---
        let pointer = resp.hover_pos();
        let pin_at = |m: Pos2| pin_hits.iter().rev().find(|h| h.0.distance(m) < ITEM_PICK + 2.0).map(|h| h.1);
        if let Some(m) = pointer.filter(|_| !resp.dragged()) {
            let item = hits.iter().find(|h| h.0.distance(m) < ITEM_PICK).copied();
            let text = if let Some(i) = pin_at(m) {
                Some(pins[i].name.to_owned())
            } else if let Some((_, kind, i)) = item {
                world_ref_items(&world.map.items, item_type(kind), i).map(|it| item_tooltip_of(it, kind))
            } else {
                let g = projection.global(m);
                world.map.sim_at_global(g.0, g.1).map(|(key, s)| {
                    let name = if world.rlva.has("showloc") {
                        aurora_i18n::tr!("rlva-hidden-region")
                    } else {
                        &s.name
                    };
                    let mut t = format!("{} ({})", name, s.access_label());
                    if !s.is_down() {
                        let n: i32 =
                            world.map.agents.get(&key).map(|v| v.iter().map(|a| a.2).sum()).unwrap_or(0) + i32::from(my_sim == Some(key));
                        if n > 0 {
                            t.push('\n');
                            t.push_str(&aurora_i18n::tr!("person-count", count = n));
                        }
                    }
                    for f in s.flag_labels() {
                        t.push('\n');
                        t.push_str(f);
                    }
                    t
                })
            };
            if let Some(t) = text {
                resp.clone().on_hover_text_at_pointer(t);
            }
        }

        // --- click: track an item or the spot; double-click: teleport ---
        let picked = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.double_clicked());
        if let Some(i) = picked.and_then(pin_at) {
            input.pin = Some((i, resp.double_clicked()));
        } else if let Some(m) = picked {
            self.landmark = None;
            let item = if info {
                hits.iter().find(|h| h.0.distance(m) < ITEM_PICK).copied()
            } else {
                None
            };
            let teleport = resp.double_clicked() && opts.world_double_click_tp;
            // a god arrives at 200 m (GODLY_TELEPORT_HEIGHT, LLWorldMapView)
            let z = if world.god_level > 0 { 200.0 } else { world.agent.position.z };
            match item.filter(|h| !matches!(h.1, ItemKind::Infohub | ItemKind::Telehub)) {
                Some((_, kind, i)) => {
                    let ty = item_type(kind);
                    if let Some(it) = world.map.items.get(&ty).and_then(|l| l.get(i)).cloned() {
                        let z = if matches!(kind, ItemKind::EventPg | ItemKind::EventMature | ItemKind::EventAdult) {
                            it.extra2 as f32
                        } else {
                            z
                        };
                        world.map.track_location(it.x as f64, it.y as f64, z, teleport);
                        if let Some(t) = world.map.track.as_mut() {
                            t.label = it.name.clone();
                            t.tooltip = item_tooltip_of(&it, kind);
                        }
                    }
                }
                None => {
                    let (x, y) = projection.global(m);
                    world.map.track_location(x, y, z, teleport);
                }
            }
        }
        input
    }

    fn clear_button(&mut self, ui: &mut egui::Ui, world: &mut World) -> egui::Response {
        let response = ui
            .add_enabled(
                world.map.track.is_some() || self.landmark.is_some(),
                egui::Button::new(aurora_i18n::tr!("ui-waypoint-remove")),
            )
            .on_hover_text(aurora_i18n::tr!("ui-waypoint-remove-help"));
        if response.clicked() {
            world.map.clear_track();
            // Cancel the old search too: clearing its selection alone lets
            // the exact-match result create the beacon again next frame.
            world.map.search = None;
            self.search.clear();
            self.landmark = None;
            self.selected = None;
            self.target_pan = Vec2::ZERO;
            self.pan_tau = PAN_TAU_CENTER;
        }
        response
    }

    /// LLFloaterWorldMap::onCoordinatesCommit: editing a position creates
    /// a destination. Without tracking, use our current region / position
    /// (onClearBtn's mSetToUserPosition), with editable fields throughout.
    fn coordinates(&mut self, ui: &mut egui::Ui, p: &Palette, world: &mut World) -> Option<[egui::Response; 3]> {
        if world.rlva.has("showloc") {
            return None;
        }
        let tracked = world.map.track.clone();
        let (x, y, z) = if let Some(t) = &tracked {
            (t.x, t.y, t.z)
        } else {
            let (ox, oy) = world.main_origin()?;
            let pos = world.agent.position;
            (ox as f64 + pos.x as f64, oy as f64 + pos.y as f64, pos.z)
        };
        let ((ox, oy), name) = if let Some(((sx, sy), sim)) = world.map.sim_at_global(x, y) {
            ((sx as f64 * 256.0, sy as f64 * 256.0), sim.name.clone())
        } else {
            match &tracked {
                Some(t) => (
                    ((x / 256.0).floor() * 256.0, (y / 256.0).floor() * 256.0),
                    if t.pending {
                        aurora_i18n::tr!("common-loading-2")
                    } else {
                        aurora_i18n::tr!("ui-worldmap-invalid-location")
                    }
                    .to_owned(),
                ),
                None => {
                    let (ox, oy) = world.main_origin()?;
                    ((ox as f64, oy as f64), world.region_name())
                }
            }
        };
        ui.label(RichText::new(&name).size(12.5).color(p.ink));
        let (mut lx, mut ly, mut lz) = ((x - ox) as f32, (y - oy) as f32, z);
        let before = (lx, ly, lz);
        // each axis keeps its letter beside its field when the row wraps
        let width = SIDE_W.min(ui.available_width());
        let responses = column_row(ui, width, |ui| {
            [("X", &mut lx, 8191.0), ("Y", &mut ly, 8191.0), ("Z", &mut lz, 10000.0)].map(|(label, value, max)| {
                column_item(ui, egui::Id::unique(("worldmap-axis", label)), |ui| {
                    let pair = ui.horizontal(|ui| {
                        ui.label(RichText::new(label).size(12.0).color(p.muted));
                        ui.add(
                            egui::DragValue::new(value)
                                .custom_parser(aurora_i18n::parse_number)
                                .range(0.0..=max)
                                .speed(1.0)
                                .max_decimals(0)
                                .update_while_editing(false),
                        )
                    });
                    let width = pair.response.rect.width();
                    (pair.inner, width)
                })
            })
        });
        // TextEdit reports a change while a DragValue is still typing.
        // Track only a committed numeric change (or a drag of the value).
        if (lx, ly, lz) != before {
            self.landmark = None;
            world.map.track_location(ox + lx as f64, oy + ly as f64, lz, false);
            // Named events keep their title; a coordinate destination gets
            // the freshly formatted region / coordinates from track_location.
            if let Some(old) = tracked.filter(|t| !t.label.is_empty() && !t.label.starts_with(&name))
                && let Some(t) = &mut world.map.track
            {
                t.label = old.label;
            }
        }
        Some(responses)
    }

    fn friend_altitude_hint(ui: &mut egui::Ui, p: &Palette, world: &World) {
        if !world.rlva.has("showloc") && world.map.avatar.as_ref().is_some_and(|a| a.found && !a.altitude_known) {
            ui.label(
                RichText::new(aurora_i18n::tr!("ui-worldmap-friend-altitude-unknown"))
                    .size(12.0)
                    .color(p.muted),
            );
        }
    }

    fn side_panel(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        world: &mut World,
        cam: &MapCamera,
        opts: &mut MapSettings,
        actions: &mut Vec<WorldMapAction>,
    ) {
        let heading = |ui: &mut egui::Ui, t: &str| {
            ui.add_space(4.0);
            ui.label(RichText::new(t).size(12.0).strong().color(p.violet_light));
            widgets::divider(ui, p);
        };
        let level = scale_to_level(256.0 * self.zoom.exp2());
        heading(ui, aurora_i18n::tr!("ui-worldmap-legend"));
        ui.horizontal(|ui| {
            if widgets::flat_button(ui, p, aurora_i18n::tr!("common-me"))
                .on_hover_text(aurora_i18n::tr!("ui-worldmap-center-map-on-my-position"))
                .clicked()
            {
                self.target_pan = Vec2::ZERO;
                self.pan_tau = PAN_TAU_CENTER;
                if opts.world_projection == WorldMapProjection::Planet {
                    let (x, y) = to_global(world, world.agent.position);
                    self.planet.fly_to(x, y);
                } else if self.terrain.blend > 0.0 {
                    let (x, y) = to_global(world, world.agent.position);
                    self.terrain.fly_to(x, y, world.agent.position.z);
                }
            }
            // LLFloaterWorldMap's Go Home button: greyed under RLVa @tplm + @tploc
            let home = ui
                .add_enabled_ui(world.rlva_home_button_enabled(), |ui| {
                    widgets::flat_button(ui, p, aurora_i18n::tr!("common-home"))
                        .on_hover_text(aurora_i18n::tr!("common-go-home"))
                        .clicked()
                })
                .inner;
            if home {
                actions.push(WorldMapAction::TeleportHome);
            }
        });
        ui.add_enabled_ui(level <= DRAW_SIMINFO_THRESHOLD, |ui| {
            legend_check(
                ui,
                p,
                &mut opts.world_people,
                aurora_i18n::tr!("common-people"),
                None,
                super::colors::c(super::colors::get().map_other),
            );
            legend_check(
                ui,
                p,
                &mut opts.world_infohubs,
                aurora_i18n::tr!("ui-worldmap-infohubs"),
                Some("info-circle-filled"),
                item_icon(ItemKind::Infohub, p).1,
            );
            legend_check(
                ui,
                p,
                &mut opts.world_telehubs,
                aurora_i18n::tr!("ui-worldmap-telehubs"),
                Some("building-broadcast-tower-filled"),
                item_icon(ItemKind::Telehub, p).1,
            );
            legend_check(
                ui,
                p,
                &mut opts.world_land_for_sale,
                aurora_i18n::tr!("common-land-for-sale"),
                Some("tag-filled"),
                item_icon(ItemKind::ForSale, p).1,
            );
            legend_check(
                ui,
                p,
                &mut opts.world_events,
                aurora_i18n::tr!("ui-worldmap-events"),
                Some("calendar-event-filled"),
                item_icon(ItemKind::EventPg, p).1,
            );
            ui.add_enabled_ui(opts.world_events, |ui| {
                ui.indent("wm-ev", |ui| {
                    legend_check(
                        ui,
                        p,
                        &mut opts.world_mature_events,
                        aurora_i18n::tr!("ui-worldmap-moderate"),
                        None,
                        item_icon(ItemKind::EventMature, p).1,
                    );
                    legend_check(
                        ui,
                        p,
                        &mut opts.world_adult_events,
                        aurora_i18n::tr!("ui-worldmap-adult"),
                        None,
                        item_icon(ItemKind::EventAdult, p).1,
                    );
                });
            });
        });
        if level > DRAW_SIMINFO_THRESHOLD {
            ui.label(
                RichText::new(aurora_i18n::tr!("ui-worldmap-zoom-in-to-see-details"))
                    .size(11.0)
                    .color(p.muted),
            );
        }

        // Below the legend so the smallest panel still shows its Me / Home
        // row; the rest of these controls stay reachable by scrolling.
        heading(ui, aurora_i18n::tr!("ui-worldmap-view"));
        ui.horizontal(|ui| {
            if widgets::radio_value(
                ui,
                p,
                &mut opts.world_projection,
                WorldMapProjection::Flat,
                aurora_i18n::tr!("ui-worldmap-projection-2d"),
            )
            .clicked()
            {
                self.terrain_view = false;
            }
            if widgets::radio_value(
                ui,
                p,
                &mut opts.world_projection,
                WorldMapProjection::Planet,
                aurora_i18n::tr!("ui-worldmap-projection-planet"),
            )
            .clicked()
            {
                self.terrain_view = false;
            }
        });
        let planet_view = opts.world_projection == WorldMapProjection::Planet && !self.terrain_view;
        if planet_view {
            ui.add_space(2.0);
            ui.label(RichText::new(aurora_i18n::tr!("ui-worldmap-altitude")).size(11.0).color(p.muted));
            ui.add(
                egui::Slider::new(self.planet.target_altitude_mut(), planet::Camera::altitude_range())
                    .logarithmic(true)
                    .show_value(false),
            );
            ui.label(RichText::new(aurora_i18n::tr!("ui-worldmap-orientation")).size(11.0).color(p.muted));
            ui.add(egui::Slider::new(self.planet.orientation_mut(), planet::Camera::orientation_range()).show_value(false));
            ui.horizontal(|ui| {
                if widgets::action_button(
                    ui,
                    p,
                    "world-filled",
                    aurora_i18n::tr!("ui-worldmap-show-globe"),
                    ActionKind::Flat,
                    Vec2::ZERO,
                )
                .clicked()
                {
                    self.planet.show_globe();
                }
                if widgets::action_button(
                    ui,
                    p,
                    "compass-filled",
                    aurora_i18n::tr!("ui-worldmap-reset-north"),
                    ActionKind::Flat,
                    Vec2::ZERO,
                )
                .clicked()
                {
                    self.planet.reset_orientation();
                }
            });
            let heading = self.planet.heading(ui.available_rect_before_wrap());
            ui.label(
                RichText::new(aurora_i18n::tr!(
                    "ui-worldmap-3d-heading",
                    point = compass_point(heading as f32),
                    degrees = heading.round() as u32
                ))
                .size(10.0)
                .color(p.muted),
            );
            ui.label(
                RichText::new(aurora_i18n::tr!("ui-worldmap-planet-drag-help"))
                    .size(10.0)
                    .color(p.muted),
            );
        } else if self.terrain_view {
            ui.add_space(2.0);
            ui.label(RichText::new(aurora_i18n::tr!("ui-worldmap-altitude")).size(11.0).color(p.muted));
            ui.add(
                egui::Slider::new(&mut self.terrain.target_distance, terrain3d::Camera::distance_range())
                    .logarithmic(true)
                    .show_value(false),
            );
            ui.label(RichText::new(aurora_i18n::tr!("ui-worldmap-tilt")).size(11.0).color(p.muted));
            ui.add(egui::Slider::new(&mut self.terrain.target_pitch, terrain3d::Camera::pitch_range()).show_value(false));
            ui.horizontal(|ui| {
                if widgets::action_button(
                    ui,
                    p,
                    "world-filled",
                    aurora_i18n::tr!("ui-worldmap-show-globe"),
                    ActionKind::Flat,
                    Vec2::ZERO,
                )
                .clicked()
                {
                    opts.world_projection = WorldMapProjection::Planet;
                    self.terrain_view = false;
                    self.planet.show_globe();
                    ui.ctx().request_repaint();
                }
                if widgets::action_button(
                    ui,
                    p,
                    "compass-filled",
                    aurora_i18n::tr!("ui-worldmap-reset-north"),
                    ActionKind::Flat,
                    Vec2::ZERO,
                )
                .clicked()
                {
                    self.terrain.reset_orientation();
                }
                let heading = terrain3d::Camera::heading_degrees(self.terrain.target_yaw);
                ui.label(
                    RichText::new(aurora_i18n::tr!(
                        "ui-worldmap-3d-heading",
                        point = compass_point(heading),
                        degrees = heading.round() as u32
                    ))
                    .size(10.0)
                    .color(p.muted),
                );
            });
            ui.label(
                RichText::new(aurora_i18n::tr!("ui-worldmap-3d-drag-help"))
                    .size(10.0)
                    .color(p.muted),
            );
        }
        ui.add_space(2.0);
        if widgets::flat_button(ui, p, aurora_i18n::tr!("ui-worldmap-visit")).clicked() {
            self.visit.toggle();
            if !self.visit.is_open() {
                self.terrain_view = false;
            }
        }
        if self.visit.is_open() {
            widgets::divider(ui, p);
            if let Some(at) = self.visit.ui(ui, p, world, opts) {
                self.terrain_view = true;
                self.center_on(world, cam, at.x, at.y);
                self.terrain.fly_to(at.x, at.y, at.z as f32);
            }
        }

        heading(ui, aurora_i18n::tr!("ui-worldmap-find-on-map"));
        // landmarks of the inventory, sorted
        let mut lms: Vec<(Uuid, Uuid, String)> = world
            .inventory
            .items
            .values()
            .filter(|i| i.asset_type == 3 && !i.asset_id.is_nil())
            .map(|i| (i.id, i.asset_id, i.name.clone()))
            .collect();
        lms.sort_by_key(|l| crate::natural_order::key(&l.2));
        let current = self
            .landmark
            .as_ref()
            .map(|l| l.2.clone())
            .unwrap_or_else(|| aurora_i18n::tr!("ui-worldmap-my-landmarks").into());
        egui::ComboBox::from_id_salt("worldmap-landmarks")
            .selected_text(current)
            .width(ui.available_width() - 4.0)
            .show_ui(ui, |ui| {
                if lms.is_empty() {
                    ui.label(RichText::new(aurora_i18n::tr!("ui-worldmap-no-landmarks-in-inventory")).color(p.muted));
                }
                for l in lms {
                    let sel = self.landmark.as_ref().is_some_and(|c| c.0 == l.0);
                    if ui.selectable_label(sel, &l.2).clicked() {
                        world.map.clear_track();
                        self.landmark = Some(l);
                    }
                }
            });
        ui.add_space(4.0);
        let mut go = false;
        ui.horizontal(|ui| {
            // asked by id before the field is drawn, so that it has the
            // keyboard in the very frame it takes it; not in the window's
            // sizing pass (its first frame), whose widgets cannot keep it
            if self.focus_search && !ui.is_sizing_pass() {
                self.focus_search = false;
                ui.memory_mut(|m| m.request_focus(side_search_id()));
            }
            let width = ui.available_width() - 84.0;
            let r = widgets::search_text_edit(ui, p, &mut self.search, |edit| {
                edit.id(side_search_id())
                    .hint_text(aurora_i18n::tr!("ui-worldmap-regions-by-name"))
                    .desired_width(width)
            });
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = true;
            }
            if widgets::flat_button(ui, p, aurora_i18n::tr!("ui-worldmap-search")).clicked() {
                go = true;
            }
        });
        if go && !self.search.trim().is_empty() {
            self.selected = None;
            world.map.search_region(&self.search);
        }
        if let Some((s, sent)) = world.map.search.clone() {
            let results: Vec<((u32, u32), String, u8)> = world
                .map
                .search_results()
                .into_iter()
                .map(|(k, i)| (k, i.name.clone(), i.access))
                .collect();
            if results.is_empty() {
                if sent.elapsed().as_secs_f32() > 3.0 {
                    ui.label(RichText::new(aurora_i18n::tr!("common-no-results")).size(12.0).color(p.muted));
                } else {
                    ui.label(RichText::new(aurora_i18n::tr!("ui-worldmap-searching")).size(12.0).color(p.muted));
                }
            }
            // an exact name match is selected at once (updateSims)
            if self.selected.is_none()
                && let Some(r) = results.iter().find(|r| r.1.to_lowercase() == s).or(results.first())
            {
                let exact = r.1.to_lowercase() == s;
                self.selected = Some(r.0);
                if exact {
                    self.select_region(world, cam, r.0);
                }
            }
            egui::ScrollArea::vertical()
                .id_salt("worldmap-results")
                .max_height(120.0)
                .show(ui, |ui| {
                    for (key, name, access) in &results {
                        let sel = self.selected == Some(*key);
                        // the navigation bar's badge, else the state in text
                        // (offline, unknown)
                        let clicked = ui
                            .horizontal(|ui| {
                                let badge = super::widgets::maturity_badge_of(ui, p, *access, 14.0).is_some();
                                let text = if badge {
                                    name.to_string()
                                } else {
                                    format!("{name}  ·  {}", access_label(*access))
                                };
                                widgets::search_list_item(ui, sel, RichText::new(text).size(12.5).color(p.ink)).clicked()
                            })
                            .inner;
                        if clicked {
                            self.selected = Some(*key);
                            self.select_region(world, cam, *key);
                        }
                    }
                });
        }

        heading(ui, aurora_i18n::tr!("common-zoom"));
        let mut z = self.target_zoom;
        if ui
            .add(
                egui::Slider::new(&mut z, ZOOM_MIN..=ZOOM_MAX)
                    .custom_parser(aurora_i18n::parse_number)
                    .step_by(0.2)
                    .show_value(false),
            )
            .changed()
        {
            self.target_zoom = z;
            self.zoom_pivot = None;
        }
    }

    fn position_panel(&mut self, ui: &mut egui::Ui, p: &Palette, world: &mut World, cam: &MapCamera, actions: &mut Vec<WorldMapAction>) {
        // the column's own width: the rows above (the list's, the X / Y / Z
        // fields) can have widened the layout past it
        let width = SIDE_W.min(ui.available_width());
        ui.add_space(4.0);
        ui.label(
            RichText::new(aurora_i18n::tr!("ui-worldmap-position"))
                .size(12.0)
                .strong()
                .color(p.violet_light),
        );
        widgets::divider(ui, p);
        if let Some((_, _, name)) = &self.landmark {
            ui.label(
                RichText::new(aurora_i18n::tr!("ui-worldmap-landmark", name = name.to_string()))
                    .size(12.0)
                    .color(p.ink),
            );
        }
        if self.coordinates(ui, p, world).is_none() {
            ui.label(
                RichText::new(aurora_i18n::tr!("ui-worldmap-click-on-the-map-to-choose-a-location"))
                    .size(12.0)
                    .color(p.muted),
            );
        }
        Self::friend_altitude_hint(ui, p, world);
        let tp_target = if let Some((_, asset, _)) = &self.landmark {
            Some(NetCommand::TeleportLandmark(*asset))
        } else {
            world
                .map
                .track
                .as_ref()
                .filter(|t| !t.pending && !t.invalid)
                .map(|t| teleport_command(t.x, t.y, t.z))
        };
        // greyed when RLVa would refuse it (the same check as the send)
        let tp_allowed = tp_target.as_ref().is_some_and(|c| world.rlva_allows_command(c, Uuid::nil()));
        ui.add_space(4.0);
        let id = |button: &str| egui::Id::unique(("worldmap-footer", button));
        column_row(ui, width, |ui| {
            if column_widget(ui, id("teleport"), |ui| {
                ui.add_enabled(tp_allowed, egui::Button::new(aurora_i18n::tr!("common-teleport-3")))
            })
            .clicked()
                && let Some(c) = tp_target.clone()
            {
                match c {
                    NetCommand::TeleportLandmark(a) => actions.push(WorldMapAction::TeleportLandmark(a)),
                    c => world.map.push(c),
                }
            }
            let slurl = world.map.track.as_ref().and_then(|t| {
                let ((sx, sy), s) = world.map.sim_at_global(t.x, t.y)?;
                Some(crate::slurl::make(
                    &s.name,
                    glam::Vec3::new((t.x - sx as f64 * 256.0) as f32, (t.y - sy as f64 * 256.0) as f32, t.z),
                ))
            });
            if column_widget(ui, id("slurl"), |ui| {
                ui.add_enabled(
                    slurl.is_some() && !world.rlva.has("showloc"),
                    egui::Button::new(aurora_i18n::tr!("common-copy-slurl")),
                )
            })
            .clicked()
                && !world.rlva.has("showloc")
                && let Some(u) = slurl
            {
                ui.ctx().copy_text(u);
            }
            let tracked = world.map.track.as_ref().map(|t| (t.x, t.y));
            if column_widget(ui, id("show"), |ui| {
                ui.add_enabled(tracked.is_some(), egui::Button::new(aurora_i18n::tr!("ui-worldmap-show-selection")))
            })
            .clicked()
                && let Some((x, y)) = tracked
            {
                self.center_on(world, cam, x, y);
            }
            // LLFloaterWorldMap::onTrackRegion; the name stays hidden under
            // RLVa @showloc
            let track_name = world
                .map
                .track
                .as_ref()
                .filter(|_| !world.rlva.has("showloc"))
                .and_then(|t| world.map.sim_at_global(t.x, t.y).map(|(_, s)| s.name.clone()));
            if column_widget(ui, id("track"), |ui| {
                ui.add_enabled(
                    track_name.is_some(),
                    egui::Button::new(aurora_i18n::tr!("region-tracker-track-region")),
                )
            })
            .clicked()
                && let Some(name) = track_name
            {
                actions.push(WorldMapAction::TrackRegion(name));
            }
            column_widget(ui, id("clear"), |ui| self.clear_button(ui, world));
        });
    }

    /// A search result: track its middle and center the map on it.
    fn select_region(&mut self, world: &mut World, cam: &MapCamera, key: (u32, u32)) {
        let Some(s) = world.map.sims.get(&key).cloned() else {
            return;
        };
        self.landmark = None;
        let x = key.0 as f64 * 256.0 + s.size_x as f64 * 0.5;
        let y = key.1 as f64 * 256.0 + s.size_y as f64 * 0.5;
        world.map.set_track(Track {
            x,
            y,
            z: 0.0,
            label: location_label(&s.name, s.size_x as f64 * 0.5, s.size_y as f64 * 0.5, 0.0),
            tooltip: String::new(),
            pending: false,
            teleport: false,
            invalid: s.is_down(),
        });
        if self.target_zoom < -1.0 {
            self.target_zoom = -1.0;
        }
        self.center_on(world, cam, x, y);
    }
}

/// A region's label in the full-frame layout, at its bottom left: the
/// rating's badge before its name, then its people or its state, the grid
/// position above when asked.
fn region_label(
    painter: &egui::Painter,
    p: &Palette,
    r: Rect,
    s: &crate::world::worldmap::SimInfo,
    people: i32,
    coords: Option<(u32, u32)>,
) {
    let mid = r.bottom() - 12.0;
    let mut x = r.left() + 5.0;
    let badge = Rect::from_center_size(pos2(x + 6.5, mid), Vec2::splat(13.0));
    if !s.is_down() && widgets::paint_maturity_badge(painter, p, super::bars::maturity_name(s.access), badge, 2) {
        x = badge.right() + 4.0;
    }
    let font = egui::FontId::new(11.5, super::fonts::semibold(painter.ctx()));
    let name = painter.layout_no_wrap(s.name.clone(), font, Color32::WHITE);
    let top = mid - name.size().y / 2.0;
    painter.galley_with_override_text_color(pos2(x, top + 1.0), name.clone(), Color32::from_black_alpha(200));
    let end = x + name.size().x;
    painter.galley(pos2(x, top), name, Color32::WHITE);
    let state = if s.is_down() {
        format!(" · {}", s.access_label())
    } else if people > 0 {
        format!(" · {people}")
    } else {
        String::new()
    };
    if !state.is_empty() {
        text_shadow(
            painter,
            pos2(end, mid),
            egui::Align2::LEFT_CENTER,
            &state,
            10.5,
            Color32::from_white_alpha(190),
        );
    }
    if let Some((gx, gy)) = coords {
        text_shadow(
            painter,
            pos2(r.left() + 5.0, mid - 16.0),
            egui::Align2::LEFT_CENTER,
            &format!("({gx}, {gy})"),
            10.5,
            Color32::from_white_alpha(190),
        );
    }
}

/// Ourselves on the full-frame map: an arrow pointing where we look (the
/// camera cone's direction), in the navigation icon's shape.
fn draw_heading(painter: &egui::Painter, p: &Palette, at: Pos2, dir: glam::Vec2) {
    // screen axes: forward as the cone's, and its right
    let fwd = vec2(dir.x, -dir.y);
    let right = vec2(-fwd.y, fwd.x);
    let arrow = |scale: f32, color: Color32| {
        let pt = |f: f32, r: f32| at + fwd * f * scale + right * r * scale;
        // tip, right wing, notch, left wing
        let pts = [pt(9.0, 0.0), pt(-7.0, 6.5), pt(-3.5, 0.0), pt(-7.0, -6.5)];
        let mut mesh = egui::Mesh::default();
        for q in pts {
            mesh.colored_vertex(q, color);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        egui::Shape::mesh(mesh)
    };
    painter.add(arrow(1.25, Color32::from_black_alpha(150)));
    painter.add(arrow(1.0, p.teal));
}

/// The tracked spot on the full-frame map: a red pin whose tip is on it.
fn draw_destination(painter: &egui::Painter, at: Pos2, color: Color32) {
    let size = 24.0;
    let center = at - vec2(0.0, size * 0.42);
    if let Some(t) = super::icons::global("map-pin-filled") {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(
            t.id(),
            Rect::from_center_size(center + vec2(0.0, 1.5), Vec2::splat(size + 2.0)),
            uv,
            Color32::from_black_alpha(130),
        );
        painter.image(t.id(), Rect::from_center_size(center, Vec2::splat(size)), uv, color);
    }
}

/// A landmark of the inventory on the full-frame map: a pin whose tip is
/// on the spot. Returns the middle of the pin (where it is picked).
fn draw_pin(painter: &egui::Painter, p: &Palette, at: Pos2) -> Pos2 {
    let size = 14.0;
    let center = at - vec2(0.0, size * 0.45);
    if let Some(t) = super::icons::global("map-pin-filled") {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        // a dark edge, so that it reads over any tile
        painter.image(
            t.id(),
            Rect::from_center_size(center, Vec2::splat(size + 3.0)),
            uv,
            Color32::from_black_alpha(150),
        );
        painter.image(t.id(), Rect::from_center_size(center, Vec2::splat(size)), uv, p.rose);
    }
    center
}

/// Longest side of the grid the map knows, in metres. The globe uses it once
/// when it opens so a small or sparse grid is not flattened to one point; no
/// region coordinate or simulator position is changed.
fn grid_extent(world: &World) -> Option<f64> {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    for (&(rx, ry), sim) in &world.map.sims {
        let x = rx as f64 * 256.0;
        let y = ry as f64 * 256.0;
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x + sim.size_x.max(1) as f64);
        max_y = max_y.max(y + sim.size_y.max(1) as f64);
    }
    for items in world.map.items.values() {
        for item in items {
            let x = item.x as f64;
            let y = item.y as f64;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if min_x > max_x || min_y > max_y {
        return None;
    }
    Some((max_x - min_x).max(max_y - min_y))
}

/// Existing map tiles for the globe's surface. Far away the coarsest mip is
/// enough; as the camera closes on a region the composed picture follows it
/// with finer tiles. The GPU pass receives the pixels and their grid footprint
/// so its inverse projection samples exactly the same map the 2D view uses.
fn planet_surface(tiles: &mut MapTiles, frame: &planet::Frame) -> (Option<Arc<egui::ColorImage>>, [f32; 2], f32, u64) {
    let (gx, gy) = frame.centre_grid();
    let detail = frame.detail();
    let level = (MAP_LEVELS as f64 - detail * (MAP_LEVELS - 1) as f64)
        .round()
        .clamp(1.0, MAP_LEVELS as f64) as u32;
    let cells = 4u32;
    let (rx, ry) = tile_origin((gx / 256.0).max(0.0) as u32, (gy / 256.0).max(0.0) as u32, level);
    let metres = 256.0 * (1u32 << (level - 1)) as f64;
    let center = [(rx as f64 + cells as f64 * 0.5) * metres, (ry as f64 + cells as f64 * 0.5) * metres];
    let half = (cells as f64 * metres * 0.5) as f32;
    match tiles.surface_picture(level, rx, ry, cells) {
        Some((image, composed_center, composed_half, version)) => (
            Some(image),
            [composed_center[0] as f32, composed_center[1] as f32],
            composed_half as f32,
            version,
        ),
        None => (None, [center[0] as f32, center[1] as f32], half, 0),
    }
}

/// Draw the tiles of one mip level over the view; true when every one is
/// loaded or known missing (LLWorldMapView::drawMipmapLevel).
fn draw_level(
    painter: &egui::Painter,
    tiles: &mut MapTiles,
    view: &View,
    gmin: (f64, f64),
    gmax: (f64, f64),
    level: u32,
    load: bool,
) -> bool {
    let tile_m = 256.0 * (1u32 << (level - 1)) as f64;
    let mut complete = true;
    let x0 = (gmin.0.max(0.0) / tile_m).floor() * tile_m;
    let y0 = (gmin.1.max(0.0) / tile_m).floor() * tile_m;
    let mut y = y0;
    while y < gmax.1 {
        let mut x = x0;
        while x < gmax.0 {
            let (gx, gy) = tile_origin((x / 256.0) as u32, (y / 256.0) as u32, level);
            match tiles.get(level, gx, gy, load) {
                Ok(t) => {
                    let r = Rect::from_two_pos(view.to_screen(x, y + tile_m), view.to_screen(x + tile_m, y));
                    painter.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                Err(missing) => complete &= missing,
            }
            x += tile_m;
        }
        y += tile_m;
    }
    complete
}

fn item_type(kind: ItemKind) -> u32 {
    match kind {
        ItemKind::Infohub | ItemKind::Telehub => map_item::TELEHUB,
        ItemKind::ForSale => map_item::LAND_FOR_SALE,
        ItemKind::ForSaleAdult => map_item::LAND_FOR_SALE_ADULT,
        ItemKind::EventPg => map_item::PG_EVENT,
        ItemKind::EventMature => map_item::MATURE_EVENT,
        ItemKind::EventAdult => map_item::ADULT_EVENT,
    }
}

fn item_icon(kind: ItemKind, p: &Palette) -> (&'static str, Color32) {
    match kind {
        ItemKind::Infohub => ("info-circle-filled", Color32::from_rgb(120, 200, 255)),
        ItemKind::Telehub => ("building-broadcast-tower-filled", Color32::from_rgb(200, 200, 255)),
        ItemKind::ForSale => ("tag-filled", Color32::from_rgb(255, 230, 0)),
        ItemKind::ForSaleAdult => ("tag-filled", Color32::from_rgb(255, 140, 0)),
        ItemKind::EventPg => ("calendar-event-filled", p.success),
        ItemKind::EventMature => ("calendar-event-filled", p.amber),
        ItemKind::EventAdult => ("calendar-event-filled", p.rose),
    }
}

/// Importance of a map mark when the globe has too little room for all of
/// them. Hubs survive events, events survive for-sale tags and avatars come
/// last: their dense stacks are the first thing to collapse into clusters.
fn mark_priority(kind: ItemKind) -> u8 {
    match kind {
        ItemKind::Infohub | ItemKind::Telehub => 70,
        ItemKind::EventPg | ItemKind::EventMature | ItemKind::EventAdult => 60,
        ItemKind::ForSale | ItemKind::ForSaleAdult => 50,
    }
}

/// Group the marks of one layer into the room the globe has at this altitude.
/// The cell is in points, so the density limit follows the viewport, not the
/// number of regions the grid happens to contain.
fn globe_clusters(positions: &[Pos2], priorities: &[u8], detail: f64, low: f32, high: f32) -> Vec<planet::Cluster> {
    let marks: Vec<planet::Marker> = positions
        .iter()
        .zip(priorities.iter().copied())
        .map(|(pos, priority)| planet::Marker { pos: *pos, priority })
        .collect();
    let max = (low + high * detail as f32).round().max(1.0) as usize;
    planet::cluster_marks(&marks, max, 24.0)
}

/// The number hidden under a clustered mark. It sits on the mark rather than
/// adding another floating label to a crowded part of the globe.
fn draw_cluster_badge(ui: &egui::Ui, painter: &egui::Painter, p: &Palette, at: Pos2, count: usize) {
    let font = egui::FontId::proportional(10.0);
    let text = count.to_string();
    let galley = painter.layout_no_wrap(text, font, p.on_accent);
    let badge = Rect::from_center_size(at + vec2(11.0, -11.0), galley.size() + vec2(8.0, 4.0));
    painter.rect_filled(badge, ui.visuals().window_corner_radius, p.violet);
    painter.galley(badge.center() - galley.size() * 0.5, galley, p.on_accent);
}

fn draw_icon(painter: &egui::Painter, name: &str, at: Pos2, size: f32, tint: Color32) {
    let r = Rect::from_center_size(at, Vec2::splat(size));
    painter.circle_filled(at, size * 0.62, Color32::from_black_alpha(150));
    match super::icons::global(name) {
        Some(t) => {
            painter.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
        }
        None => {
            painter.circle_filled(at, size * 0.35, tint);
        }
    }
}

fn world_ref_items(items: &std::collections::HashMap<u32, Vec<aurora_net::MapItem>>, ty: u32, i: usize) -> Option<&aurora_net::MapItem> {
    items.get(&ty).and_then(|l| l.get(i))
}

/// Item tooltips (LLWorldMapView::handleToolTip).
fn item_tooltip_of(it: &aurora_net::MapItem, kind: ItemKind) -> String {
    match kind {
        ItemKind::ForSale | ItemKind::ForSaleAdult => {
            let area = it.extra;
            let price = it.extra2;
            if area > 0 {
                aurora_i18n::tr!(
                    "status-area-m-l-price-l-m",
                    value0 = it.name.to_string(),
                    area = format!("{}", area),
                    price = format!("{}", price),
                    value1 = aurora_i18n::number_text(&format!("{:.1}", price as f32 / area as f32))
                )
            } else {
                aurora_i18n::tr!(
                    "ui-worldmap-l-unknown-area",
                    value0 = it.name.to_string(),
                    price = format!("{}", price)
                )
            }
        }
        ItemKind::EventPg | ItemKind::EventMature | ItemKind::EventAdult => {
            // Extra = start time (Unix, UTC), shown in local 24 h time
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(it.extra.max(0) as u64);
            let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let (h, m) = ((secs / 3600) % 24, (secs / 60) % 60);
            aurora_i18n::tr!(
                "ui-worldmap-at-utc",
                value0 = it.name.to_string(),
                h = format!("{:02}", h),
                m = format!("{:02}", m)
            )
        }
        ItemKind::Infohub => aurora_i18n::tr!("ui-worldmap-infohub", value0 = it.name.to_string()),
        ItemKind::Telehub => aurora_i18n::tr!("ui-worldmap-telehub", value0 = it.name.to_string()),
    }
}

fn legend_check(ui: &mut egui::Ui, p: &Palette, on: &mut bool, label: &str, icon: Option<&str>, col: Color32) {
    ui.horizontal(|ui| {
        super::widgets::checkbox(ui, p, on, "");
        let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
        match icon {
            Some(name) => draw_icon(ui.painter(), name, r.center(), 14.0, col),
            None => {
                ui.painter()
                    .circle(r.center(), 4.0, col, Stroke::new(1.0, Color32::from_black_alpha(160)));
            }
        }
        ui.label(RichText::new(label).size(12.5).color(p.ink));
    });
}

#[cfg(test)]
mod coordinate_tests {
    use super::*;
    use crate::scene::avatar::AvatarLibrary;
    use std::sync::Arc;

    struct Bench {
        ctx: egui::Context,
        map: WorldMapUi,
        world: World,
        fields: [Rect; 3],
        enabled: [bool; 3],
        remove: Rect,
        time: f64,
    }

    impl Bench {
        fn new() -> Self {
            let mut world = World::new(Arc::new(AvatarLibrary::load()));
            world.main_region = Some(aurora_net::origin_to_handle(256000, 256000));
            world.agent.position = glam::Vec3::new(32.0, 48.0, 70.0);
            world.map.apply_blocks(vec![aurora_net::MapBlock {
                x: 1000,
                y: 1000,
                name: "Coordinate Region".into(),
                access: 13,
                region_flags: 0,
                water_height: 20,
                agents: 0,
                map_image_id: Uuid::nil(),
                size_x: 256,
                size_y: 256,
            }]);
            let mut bench = Self {
                ctx: egui::Context::default(),
                map: WorldMapUi::default(),
                world,
                fields: [Rect::NOTHING; 3],
                enabled: [false; 3],
                remove: Rect::NOTHING,
                time: 0.0,
            };
            bench.frame(vec![]);
            bench
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.time += 0.1;
            let p = crate::theme::Theme::default().palette();
            let ctx = self.ctx.clone();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))),
                    time: Some(self.time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let fields = self.map.coordinates(ui, &p, &mut self.world).expect("in-world coordinates");
                    self.fields = std::array::from_fn(|i| fields[i].rect);
                    self.enabled = std::array::from_fn(|i| fields[i].enabled());
                    self.remove = self.map.clear_button(ui, &mut self.world).rect;
                },
            );
            // This headless bench intentionally has no GPU texture consumer.
            output.textures_delta.clear();
        }

        fn type_value(&mut self, field: usize, value: &str) {
            let pos = self.fields[field].center();
            for pressed in [true, false] {
                self.frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
            self.frame(vec![]);
            self.frame(vec![egui::Event::Text(value.into())]);
        }

        fn commit(&mut self) {
            self.frame(vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }]);
            self.frame(vec![]);
        }

        fn clear(&mut self) {
            let pos = self.remove.center();
            for pressed in [true, false] {
                self.frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
            self.frame(vec![]);
        }
    }

    #[test]
    fn coordinates_are_editable_without_a_beacon_and_commit_without_teleporting() {
        let mut b = Bench::new();
        assert!(b.enabled.into_iter().all(|enabled| enabled));
        assert!(b.world.map.track.is_none());
        b.type_value(2, "120");
        assert!(b.world.map.track.is_none(), "typing does not track partial input");
        b.commit();
        let t = b.world.map.track.as_ref().expect("typed destination");
        assert_eq!((t.x, t.y, t.z), (256032.0, 256048.0, 120.0));
        assert!(!t.pending && !t.invalid);
        assert!(b.world.map.take_commands().is_empty(), "coordinate entry does not teleport");
    }

    #[test]
    fn removing_the_beacon_cancels_search_and_allows_coordinate_entry_again() {
        let mut b = Bench::new();
        b.world.map.track_location(256100.0, 256110.0, 90.0, false);
        b.map.search = "Coordinate Region".into();
        b.map.selected = Some((1000, 1000));
        b.world.map.search = Some(("coordinate region".into(), std::time::Instant::now()));
        b.frame(vec![]);
        b.clear();
        assert!(b.world.map.track.is_none());
        assert!(b.world.map.search.is_none() && b.map.search.is_empty());
        assert!(b.enabled.into_iter().all(|enabled| enabled));
        b.type_value(0, "64");
        b.commit();
        let t = b.world.map.track.as_ref().expect("new typed destination");
        assert_eq!((t.x, t.y, t.z), (256064.0, 256048.0, 70.0));
        assert!(b.world.map.take_commands().is_empty());
    }

    fn camera() -> MapCamera {
        MapCamera {
            pos: glam::Vec3::new(32.0, 48.0, 70.0),
            dir: glam::Vec3::X,
            hfov: 1.0,
            far: 64.0,
        }
    }

    /// The pan `center_on` aims at for a place `dx`, `dy` metres from the
    /// camera, at the map's zoom.
    fn pan_to(map: &WorldMapUi, dx: f32, dy: f32) -> Vec2 {
        let s = map.zoom.exp2();
        vec2(-(dx * s).floor(), (dy * s).floor())
    }

    #[test]
    fn show_on_map_centres_on_the_place_and_a_beacon_alone_does_not() {
        let mut b = Bench::new();
        let cam = camera();
        b.world.map.track_location(256_132.0, 256_148.0, 70.0, false);
        b.map.focus(&mut b.world, &cam);
        assert_eq!(b.map.target_pan, Vec2::ZERO, "the minimap's beacon leaves the map on the agent");
        b.world.map.show_location(256_132.0, 256_148.0, 70.0);
        b.map.focus(&mut b.world, &cam);
        assert_eq!(b.map.target_pan, pan_to(&b.map, 100.0, 100.0));
        assert!(!b.world.map.focus_track, "centred once, then the map is the resident's");
    }

    #[test]
    fn a_place_link_centres_on_the_new_place_not_the_previous_track() {
        let mut b = Bench::new();
        let cam = camera();
        b.world.map.show_location(256_132.0, 256_148.0, 70.0);
        b.map.focus(&mut b.world, &cam);
        let first = b.map.target_pan;
        // a link to a region not known yet: the previous place stays tracked
        // until the MapNameRequest answer, and the map must not go back to it
        b.world.map.show_region("Far Region", glam::Vec3::new(10.0, 20.0, 30.0));
        assert!(b.world.map.track.as_ref().is_some_and(|t| (t.x, t.y) == (256_132.0, 256_148.0)));
        b.map.target_pan = Vec2::ZERO;
        b.map.focus(&mut b.world, &cam);
        assert_eq!(b.map.target_pan, Vec2::ZERO, "waits for the region named in the link");
        b.world.map.apply_blocks(vec![aurora_net::MapBlock {
            x: 1001,
            y: 1000,
            name: "Far Region".into(),
            access: 13,
            region_flags: 0,
            water_height: 20,
            agents: 0,
            map_image_id: Uuid::nil(),
            size_x: 256,
            size_y: 256,
        }]);
        b.map.focus(&mut b.world, &cam);
        assert_eq!(b.map.target_pan, pan_to(&b.map, 256.0 + 10.0 - 32.0, 20.0 - 48.0));
        assert_ne!(b.map.target_pan, first);
    }

    #[test]
    fn coordinates_keep_the_main_region_origin_before_map_metadata_arrives() {
        let mut b = Bench::new();
        b.world.map.sims.clear();
        b.world.agent.position = glam::Vec3::new(500.0, 700.0, 30.0);
        b.frame(vec![]);
        b.type_value(0, "600");
        b.commit();
        let t = b.world.map.track.as_ref().expect("typed destination awaiting metadata");
        assert_eq!((t.x, t.y, t.z), (256600.0, 256700.0, 30.0));
        assert!(t.pending && !t.teleport);
    }
}

/// The side panel layout's region search.
fn side_search_id() -> egui::Id {
    egui::Id::unique("worldmap-side-search")
}

/// Where the side column's position footer keeps its measured height.
fn side_footer_id() -> egui::Id {
    egui::Id::unique("worldmap-position-height")
}

/// The position footer's height until it has been measured once.
const SIDE_FOOTER_GUESS: f32 = 180.0;

/// A row of the side column that wraps within `width`, as
/// `horizontal_wrapped` would within the column. egui widens a layout's
/// rect to whatever it holds: with the text twice as large, the scrolled
/// list (its widest rows) and the X / Y / Z fields measured wider than the
/// column and gave the rows under them that extra room, so they no longer
/// wrapped and the column cut them. A button wider than `width` wraps its
/// label on two lines. Its items sit at the top of their line: centred,
/// a group taller than the line's first height (an axis and its field at
/// a large text) came out lower than the one before it.
fn column_row<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let layout = egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true);
    ui.allocate_ui_with_layout(vec2(width, ui.spacing().interact_size.y), layout, add)
        .inner
}

/// One item of a `column_row`: it starts a new line when its width on one
/// line, as `add` measured it last frame (a float kept under `id`, stored
/// again only when it changes), does not fit what is left of the current
/// one. egui's own wrap makes a new line as tall as the tallest line above
/// it (a label on two lines spread the buttons under it apart), and moves
/// an axis' letter without its field; a line started here
/// (`Ui::end_row`) is as tall as its own items.
fn column_item<R>(ui: &mut egui::Ui, id: egui::Id, add: impl FnOnce(&mut egui::Ui) -> (R, f32)) -> R {
    let width = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
    if ui.cursor().min.x > ui.max_rect().min.x && ui.available_size_before_wrap().x < width {
        ui.end_row();
    }
    let (inner, measured) = add(ui);
    if measured != width {
        ui.data_mut(|d| d.insert_temp(id, measured));
    }
    inner
}

/// A widget as a `column_item`, measured by its unwrapped width (a button
/// whose label wraps on two lines reports its label on one).
fn column_widget(ui: &mut egui::Ui, id: egui::Id, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    column_item(ui, id, |ui| {
        let response = add(ui);
        let width = response.intrinsic_size().map_or(response.rect.width(), |s| s.x);
        (response, width)
    })
}

/// The position footer's height as last measured.
fn side_footer_height(ctx: &egui::Context) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(side_footer_id())).unwrap_or(SIDE_FOOTER_GUESS)
}

/// The side panel layout's smallest window: the map's floor beside the
/// whole column, and the position footer whole under the title, at the
/// interface's text size. Before `steady_size` (#2669), egui's frame
/// followed the body and kept that room by accident; without a minimum the
/// column and its buttons could be dragged out of the window. The Legacy
/// Viewer's floater keeps 263 x 386 (floater_world_map.xml); its column
/// is narrower, so ours needs more width.
fn side_panel_min_size(ctx: &egui::Context) -> Vec2 {
    let style = ctx.global_style();
    let spacing = &style.spacing;
    let footer = side_footer_height(ctx);
    let chrome = widgets::floater_chrome(ctx);
    // a few rows of the column's scrolled list (search, landmarks, layers)
    // stay reachable above the footer
    let list = 3.0 * (spacing.interact_size.y + spacing.item_spacing.y);
    vec2(
        SIDE_MAP_MIN.0 + spacing.item_spacing.x + SIDE_W + chrome.x,
        (list + spacing.item_spacing.y + footer + chrome.y)
            .max(SIDE_MAP_MIN.1 + chrome.y)
            .max(386.0),
    )
}

#[cfg(test)]
mod size_tests {
    use super::*;
    use crate::scene::avatar::AvatarLibrary;
    use crate::ui::widgets::elide_tests::{Frames, Text};
    use std::sync::Arc;

    struct Map {
        ui: WorldMapUi,
        world: World,
        tiles: MapTiles,
        opts: MapSettings,
    }

    impl Map {
        /// The map with a tracked place, so that the position panel shows
        /// its every button.
        fn new(library: &Arc<AvatarLibrary>) -> Self {
            let mut world = World::new(library.clone());
            world.main_region = Some(aurora_net::origin_to_handle(256000, 256000));
            world.map.track_location(256200.0, 256150.0, 25.0, false);
            Map {
                ui: WorldMapUi::default(),
                world,
                tiles: MapTiles::new(),
                opts: MapSettings::default(),
            }
        }

        fn show(&mut self, ctx: &egui::Context, p: &Palette, style: WorldMapStyle) {
            let cam = MapCamera {
                pos: glam::Vec3::new(128.0, 128.0, 30.0),
                dir: glam::Vec3::X,
                hfov: 1.2,
                far: 128.0,
            };
            let images = HashMap::new();
            let pictures = MapPictures {
                images: &images,
                avatars: &images,
            };
            let mut open = true;
            self.ui.show(
                ctx,
                p,
                &mut self.world,
                &mut self.tiles,
                &cam,
                &mut self.opts,
                style,
                &pictures,
                &mut open,
            );
        }
    }

    /// Both layouts at the default size, at the full-frame layout's (the
    /// size the side panel inherits when the setting changes with the map
    /// open, #2669) and at a small one: the window never grows by itself,
    /// whatever the interface scale and text size.
    fn assert_steady(style: WorldMapStyle, bottom: &str) {
        let library = Arc::new(AvatarLibrary::load());
        crate::ui::widgets::steady_tests::assert_window_steady(
            "worldmap",
            &[vec2(700.0, 600.0), vec2(1040.0, 640.0), vec2(420.0, 420.0)],
            bottom,
            || Map::new(&library),
            |m, ctx, p| m.show(ctx, p, style),
        );
    }

    #[test]
    fn the_side_panel_layout_keeps_its_size() {
        assert_steady(WorldMapStyle::Legacy, aurora_i18n::tr!("ui-waypoint-remove"));
    }

    #[test]
    fn the_full_frame_layout_keeps_its_size() {
        assert_steady(WorldMapStyle::Aurora, aurora_i18n::tr!("common-copy-slurl"));
    }

    /// The side panel layout in a window placed at (40, 40) with `size`,
    /// the interface at `zoom` and `text` size, shown frame after frame.
    struct SidePanel {
        frames: Frames,
        map: Map,
        p: Palette,
    }

    impl SidePanel {
        fn new(library: &Arc<AvatarLibrary>, zoom: f32, text: f32, size: Vec2) -> Self {
            let frames = Frames::new();
            let theme = crate::theme::Theme::default();
            theme.apply(&frames.ctx, text);
            crate::ui::fonts::apply(&frames.ctx, crate::ui::fonts::DEFAULT);
            frames.ctx.set_zoom_factor(zoom);
            crate::ui::widgets::place_floater(&frames.ctx, "worldmap", pos2(40.0, 40.0), size);
            SidePanel {
                frames,
                map: Map::new(library),
                p: theme.palette(),
            }
        }

        /// One frame with `events`: the window's rect and the texts drawn.
        fn frame(&mut self, events: Vec<egui::Event>) -> (Rect, Vec<Text>) {
            let (map, p) = (&mut self.map, &self.p);
            let texts = self.frames.run(events, |ui| map.show(ui.ctx(), p, WorldMapStyle::Legacy));
            let rect = self
                .frames
                .ctx
                .memory(|m| m.area_rect(egui::Id::unique("worldmap")))
                .expect("the window is shown");
            (rect, texts)
        }

        /// Ten frames without input: the window's settled rect.
        fn settle(&mut self) -> Rect {
            (0..10).map(|_| self.frame(vec![]).0).last().expect("ten frames")
        }

        /// `grip` dragged to `target` in ten steps and let go, as a user
        /// resizing the window by an edge or a corner, then 30 frames
        /// without input: the window's rect at each, the texts of the last.
        fn drag(&mut self, grip: Pos2, target: Pos2) -> (Vec<Rect>, Vec<Text>) {
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![egui::Event::PointerMoved(grip)]);
            self.frame(vec![button(grip, true)]);
            for i in 1..=10 {
                self.frame(vec![egui::Event::PointerMoved(grip.lerp(target, i as f32 / 10.0))]);
            }
            self.frame(vec![button(target, false)]);
            let mut texts = Vec::new();
            let rects = (0..30)
                .map(|_| {
                    let (rect, shown) = self.frame(vec![]);
                    texts = shown;
                    rect
                })
                .collect();
            (rects, texts)
        }
    }

    /// The side panel layout made as small as it goes: the position footer's
    /// buttons and coordinates stay whole inside the window, across and
    /// down, at every interface scale and text size. Without a minimum,
    /// `steady_size` let the column slide out of the window's right edge;
    /// with the text twice as large, the list's widest rows and the X / Y / Z
    /// row widened the column's layout and the buttons ran past the column.
    #[test]
    fn the_side_panel_layout_at_its_smallest_keeps_its_buttons_whole() {
        let library = Arc::new(AvatarLibrary::load());
        let labels = [
            aurora_i18n::tr!("common-copy-slurl"),
            aurora_i18n::tr!("common-teleport-3"),
            aurora_i18n::tr!("ui-worldmap-show-selection"),
        ];
        for (zoom, text) in [(1.0f32, 1.0f32), (1.25, 1.0), (1.5, 1.0), (1.0, 1.4), (1.0, 2.0)] {
            let mut side = SidePanel::new(&library, zoom, text, vec2(700.0, 600.0));
            let rect = side.settle();
            // the bottom-right corner dragged far up and to the left, as a
            // user shrinking the window as far as it goes
            let (rects, texts) = side.drag(rect.right_bottom() - vec2(1.0, 1.0), rect.left_top() + vec2(20.0, 20.0));
            let window = rects[rects.len() - 1];
            assert!(
                window.width() < rect.width() - 100.0,
                "the drag made the window smaller: {rect:?} then {window:?}"
            );
            let case = format!("zoom {zoom}, text {text}, window {window:?}");
            // inside the body (the frame's margin and outline), with room for
            // the button's own padding around its text
            let ctx = &side.frames.ctx;
            let across = crate::ui::widgets::floater_chrome(ctx).x / 2.0;
            let padding = ctx.global_style().spacing.button_padding;
            let room = window.shrink(across).shrink2(padding).expand(0.5);
            // a label wider than the column (French at text × 2) wraps on
            // two lines inside it; the X / Y / Z fields of the tracked place
            // (200, 150, 25) wrap with their letter instead of running out of
            // the column, at that size in every language
            for label in labels.into_iter().chain(["X", "Y", "Z", "200", "150", "25"]) {
                let found: Vec<_> = texts.iter().filter(|t| t.source == label).collect();
                assert!(!found.is_empty(), "{case}: {label:?} is drawn");
                for t in found {
                    assert!(room.contains_rect(t.rect), "{case}: {label:?} at {:?} out of {room:?}", t.rect);
                }
            }
            // the column's list keeps a few rows above the footer
            let me = aurora_i18n::tr!("common-me");
            assert!(
                texts.iter().any(|t| t.source == me && room.contains_rect(t.rect)),
                "{case}: the side list's first row {me:?} is shown"
            );
        }
    }

    /// #2669: with a side column wider than its room (the text twice as
    /// large), the right edge dragged in stays where it was let go.
    #[test]
    fn the_side_panel_layout_narrows_by_its_edge() {
        let library = Arc::new(AvatarLibrary::load());
        let mut side = SidePanel::new(&library, 1.0, 2.0, vec2(1040.0, 640.0));
        let rect = side.settle();
        let grip = pos2(rect.right() - 1.0, rect.center().y);
        let (rects, _) = side.drag(grip, grip - vec2(400.0, 0.0));
        let last = rects[rects.len() - 1];
        assert!(
            rects.iter().all(|r| *r == last),
            "the window moved or grew after the drag: {rects:?}"
        );
        assert!(
            (last.width() - (rect.width() - 400.0)).abs() <= 2.0,
            "narrowed by the drag: {rect:?} then {last:?}"
        );
        assert_eq!(last.left(), rect.left(), "the left edge stays");
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    use crate::scene::avatar::AvatarLibrary;
    use std::sync::Arc;

    struct Bench {
        ctx: egui::Context,
        map: WorldMapUi,
        world: World,
        tiles: MapTiles,
        camera: MapCamera,
        settings: MapSettings,
        images: HashMap<Uuid, egui::TextureHandle>,
        avatars: HashMap<Uuid, egui::TextureHandle>,
        style: WorldMapStyle,
        time: f64,
    }

    impl Bench {
        fn new(style: WorldMapStyle) -> Self {
            let mut world = World::new(Arc::new(AvatarLibrary::load()));
            world.main_region = Some(aurora_net::origin_to_handle(256000, 256000));
            let mut bench = Self {
                ctx: egui::Context::default(),
                map: WorldMapUi::default(),
                world,
                tiles: MapTiles::new(),
                camera: MapCamera {
                    pos: glam::Vec3::new(128.0, 128.0, 70.0),
                    dir: glam::Vec3::X,
                    hfov: 1.0,
                    far: 128.0,
                },
                settings: MapSettings::default(),
                images: HashMap::new(),
                avatars: HashMap::new(),
                style,
                time: 0.0,
            };
            bench.frame(false, vec![]);
            bench
        }

        fn frame(&mut self, open: bool, events: Vec<egui::Event>) {
            self.time += 0.1;
            let ctx = self.ctx.clone();
            let p = crate::theme::Theme::default().palette();
            let pictures = MapPictures {
                images: &self.images,
                avatars: &self.avatars,
            };
            let mut open = open;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 1000.0))),
                    time: Some(self.time),
                    events,
                    ..Default::default()
                },
                |_| {
                    self.map.show(
                        &ctx,
                        &p,
                        &mut self.world,
                        &mut self.tiles,
                        &self.camera,
                        &mut self.settings,
                        self.style,
                        &pictures,
                        &mut open,
                    );
                },
            );
            output.textures_delta.clear();
        }

        /// The search of the map's layout.
        fn query(&self) -> &str {
            match self.style {
                WorldMapStyle::Legacy => &self.map.search,
                WorldMapStyle::Aurora => &self.map.ov.query,
            }
        }
    }

    #[test]
    fn opening_the_map_focuses_search_and_types_in_both_layouts() {
        for style in [WorldMapStyle::Legacy, WorldMapStyle::Aurora] {
            let mut bench = Bench::new(style);
            // opened by the user (toolbar, menu, Ctrl+M); the side panel
            // window's first frame is a sizing pass
            bench.frame(true, vec![]);
            bench.frame(true, vec![]);
            let search = match style {
                WorldMapStyle::Legacy => side_search_id(),
                WorldMapStyle::Aurora => overlay::search_id(),
            };
            assert!(
                bench.ctx.memory(|memory| memory.has_focus(search)),
                "map search should receive focus for {style:?}"
            );
            bench.frame(true, vec![egui::Event::Text("ab".into())]);
            assert_eq!(bench.query(), "ab", "typed text should reach {style:?} map search");
        }
    }

    #[test]
    fn programmatic_map_open_does_not_take_keyboard_focus() {
        for style in [WorldMapStyle::Legacy, WorldMapStyle::Aurora] {
            let mut bench = Bench::new(style);
            // llMapDestination without BEACON_FOCUS_MAP
            widgets::show_floater_quietly(&bench.ctx, "worldmap", &mut false);
            bench.frame(true, vec![]);
            assert!(
                bench.ctx.memory(|memory| memory.focused().is_none()),
                "a programmatic {style:?} map open must not take focus"
            );
            bench.frame(true, vec![egui::Event::Text("ab".into())]);
            assert_eq!(bench.query(), "", "typed text must not reach {style:?} map search");
        }
    }

    #[test]
    fn a_later_user_opening_takes_the_keyboard_again() {
        let mut bench = Bench::new(WorldMapStyle::Aurora);
        widgets::show_floater_quietly(&bench.ctx, "worldmap", &mut false);
        bench.frame(true, vec![]);
        bench.frame(false, vec![]);
        bench.frame(true, vec![]);
        assert!(bench.ctx.memory(|memory| memory.has_focus(overlay::search_id())));
    }
}

#[cfg(test)]
mod privacy_tests {
    use super::*;
    use crate::scene::avatar::AvatarLibrary;
    use crate::ui::widgets::elide_tests::Frames;
    use std::sync::Arc;

    #[test]
    fn the_world_map_is_neither_drawn_nor_asks_items_under_showworldmap() {
        let mut world = World::new(Arc::new(AvatarLibrary::load()));
        world.rlva.configure(true);
        restrict(&mut world, "@showworldmap=n");
        assert!(world.rlva.has("showworldmap"));
        let (mut map, mut tiles, mut opts) = (WorldMapUi::default(), MapTiles::new(), MapSettings::default());
        let cam = MapCamera {
            pos: glam::Vec3::new(128.0, 128.0, 30.0),
            dir: glam::Vec3::X,
            hfov: 1.2,
            far: 128.0,
        };
        let images = HashMap::new();
        let pictures = MapPictures {
            images: &images,
            avatars: &images,
        };
        let theme = crate::theme::Theme::default();
        let p = theme.palette();
        let mut frames = Frames::new();
        let mut open = true;
        let texts = frames.run(vec![], |ui| {
            map.show(
                ui.ctx(),
                &p,
                &mut world,
                &mut tiles,
                &cam,
                &mut opts,
                WorldMapStyle::Legacy,
                &pictures,
                &mut open,
            );
        });
        assert!(!open, "the window closes whoever opened it");
        assert!(texts.is_empty(), "nothing of the map is drawn");
        assert!(
            !world
                .map
                .take_commands()
                .iter()
                .any(|c| matches!(c, aurora_net::NetCommand::MapItemRequest { .. })),
            "no map item is asked for"
        );
        restrict(&mut world, "@showworldmap=y");
        let mut open = true;
        frames.run(vec![], |ui| {
            map.show(
                ui.ctx(),
                &p,
                &mut world,
                &mut tiles,
                &cam,
                &mut opts,
                WorldMapStyle::Legacy,
                &pictures,
                &mut open,
            );
        });
        assert!(open, "the released map opens again");
        assert!(
            world
                .map
                .take_commands()
                .iter()
                .any(|c| matches!(c, aurora_net::NetCommand::MapItemRequest { .. })),
            "the opened map asks its items"
        );
    }
    fn restrict(world: &mut World, command: &str) {
        assert!(world.rlva.receive(&aurora_net::ChatMessage {
            from_name: "Privacy fixture".into(),
            source_id: Uuid::from_u128(4),
            owner_id: world.agent_id,
            source_type: aurora_net::ChatSourceType::Object,
            chat_type: aurora_net::ChatType::OwnerSay,
            region: None,
            position: glam::Vec3::ZERO,
            message: command.into(),
        }));
    }
}

#[cfg(test)]
mod reshow_tests {
    use super::*;

    /// A show of the map already open, by a button or a link, puts the
    /// keyboard in its search again (LLFloaterWorldMap::onOpen on every
    /// show), once; a closed map leaves it to its opening.
    #[test]
    fn a_show_of_the_open_map_takes_the_keyboard_again() {
        let ctx = egui::Context::default();
        let mut map = WorldMapUi::default();
        let mut open = false;
        widgets::show_floater(&ctx, "worldmap", &mut open);
        assert!(open);
        assert!(!map.take_show(&ctx));
        assert!(!map.focus_search, "a closed map takes it when it opens");
        map.was_open = true;
        widgets::show_floater(&ctx, "worldmap", &mut open);
        assert!(!map.take_show(&ctx));
        assert!(map.focus_search);
        map.focus_search = false;
        map.take_show(&ctx);
        assert!(!map.focus_search, "one show, one focus");
    }

    /// A script without BEACON_FOCUS_MAP shows the open map without moving
    /// the keyboard.
    #[test]
    fn a_script_show_of_the_open_map_leaves_the_keyboard() {
        let ctx = egui::Context::default();
        let mut map = WorldMapUi {
            was_open: true,
            ..WorldMapUi::default()
        };
        let mut open = true;
        widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
        assert!(map.take_show(&ctx));
        assert!(!map.focus_search);
        assert!(!map.take_show(&ctx), "nothing waits: the map was not minimized");
    }

    /// A minimized map expanded by its toolbar button takes the keyboard;
    /// not by its title button, which asks no expand.
    #[test]
    fn a_minimized_map_expanded_by_its_button_takes_the_keyboard() {
        let ctx = egui::Context::default();
        let mut map = WorldMapUi {
            was_open: true,
            ..WorldMapUi::default()
        };
        widgets::minimize_floater(&ctx, "worldmap");
        map.take_show(&ctx);
        assert!(!map.focus_search, "no expand asked: the title button");
        let mut open = true;
        widgets::toggle_floater(&ctx, "worldmap", &mut open);
        assert!(open);
        map.take_show(&ctx);
        assert!(map.focus_search);
    }

    /// A script without BEACON_FOCUS_MAP shows the minimized map while the
    /// interface is hidden: the expand waits for the interface, and the
    /// keyboard stays out of the search on every frame until it is drawn.
    #[test]
    fn a_script_expand_waiting_for_the_interface_leaves_the_keyboard() {
        let ctx = egui::Context::default();
        let mut map = WorldMapUi {
            was_open: true,
            ..WorldMapUi::default()
        };
        widgets::minimize_floater(&ctx, "worldmap");
        let mut open = true;
        widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
        assert!(map.take_show(&ctx));
        assert!(map.take_show(&ctx), "the expand still waits");
        assert!(!map.focus_search);
        // the floater, drawn again, applies the expand
        widgets::cancel_expand(&ctx, "worldmap");
        map.take_show(&ctx);
        assert!(!map.take_show(&ctx), "nothing waits any more");
        assert!(!map.focus_search);
    }

    /// A show that may take the keyboard after a script's quiet one, while
    /// the minimized map waits for the hidden interface: the newer one wins
    /// (Ctrl+M, Show on map, llMapDestination with BEACON_FOCUS_MAP).
    #[test]
    fn a_later_show_replaces_a_waiting_script_show() {
        type Show = fn(&egui::Context, &str, &mut bool);
        let shows: [(&str, Show); 2] = [("toggle", widgets::toggle_floater), ("show", widgets::show_floater)];
        for (name, show) in shows {
            let ctx = egui::Context::default();
            let mut map = WorldMapUi {
                was_open: true,
                ..WorldMapUi::default()
            };
            widgets::minimize_floater(&ctx, "worldmap");
            let mut open = true;
            widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
            show(&ctx, "worldmap", &mut open);
            assert!(open, "{name}");
            assert!(!map.take_show(&ctx), "{name}");
            assert!(map.focus_search, "{name}: its search takes the keyboard");
        }
    }

    /// A script's quiet show of the open map leaves nothing behind for the
    /// next show by the user, the map minimized or not.
    #[test]
    fn a_show_after_a_script_expand_takes_the_keyboard() {
        let ctx = egui::Context::default();
        let mut map = WorldMapUi {
            was_open: true,
            ..WorldMapUi::default()
        };
        widgets::minimize_floater(&ctx, "worldmap");
        let mut open = true;
        widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
        assert!(map.take_show(&ctx));
        // the floater, drawn, applies the expand
        widgets::cancel_expand(&ctx, "worldmap");
        widgets::show_floater(&ctx, "worldmap", &mut open);
        assert!(!map.take_show(&ctx));
        assert!(map.focus_search);
    }

    /// The user's show of the minimized map waiting for a hidden interface
    /// keeps the keyboard it gave the search when a script without
    /// BEACON_FOCUS_MAP shows the map after it: onOpen focused the search
    /// at once, and the script's show takes nothing back.
    #[test]
    fn a_script_show_after_the_users_leaves_the_search_its_keyboard() {
        let ctx = egui::Context::default();
        let mut map = WorldMapUi {
            was_open: true,
            ..WorldMapUi::default()
        };
        widgets::minimize_floater(&ctx, "worldmap");
        let mut open = true;
        widgets::show_floater(&ctx, "worldmap", &mut open);
        assert!(!map.take_show(&ctx));
        assert!(map.focus_search);
        // a later frame, the map still minimized (its expand not yet drawn)
        widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
        assert!(map.take_show(&ctx));
        assert!(map.focus_search, "the user's show keeps its keyboard");
    }

    /// The user's show and a script's quiet show before the map draws (a
    /// button drawn after the map, the script's message read before it):
    /// the search has the keyboard the user's show gave it, the map open
    /// or not.
    #[test]
    fn a_script_show_in_the_same_frame_leaves_the_users_keyboard() {
        // (open, minimized: the map waits for a hidden interface)
        for (was_open, minimized) in [(true, false), (true, true), (false, false)] {
            let ctx = egui::Context::default();
            let mut map = WorldMapUi {
                was_open,
                ..WorldMapUi::default()
            };
            if minimized {
                widgets::minimize_floater(&ctx, "worldmap");
            }
            let mut open = was_open;
            widgets::show_floater(&ctx, "worldmap", &mut open);
            widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
            assert!(!map.take_show(&ctx), "open: {was_open}, minimized: {minimized}");
            if was_open {
                assert!(map.focus_search, "minimized: {minimized}: the user's show keeps its keyboard");
            }
        }
        // closed by its toggle, then shown by a script before it draws: quiet
        let ctx = egui::Context::default();
        let mut map = WorldMapUi::default();
        let mut open = true;
        widgets::toggle_floater(&ctx, "worldmap", &mut open);
        assert!(!open);
        widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
        assert!(map.take_show(&ctx), "the close gave no keyboard");
        // the script's show alone still takes nothing
        let ctx = egui::Context::default();
        let mut map = WorldMapUi {
            was_open: true,
            ..WorldMapUi::default()
        };
        let mut open = true;
        widgets::show_floater_quietly(&ctx, "worldmap", &mut open);
        assert!(map.take_show(&ctx));
        assert!(!map.focus_search);
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn the_visit_capture_opens_the_panel_and_grants_consent_for_that_frame() {
        let mut map = WorldMapUi::default();
        map.demo_view(WorldMapProjection::Planet, true);
        assert_eq!(map.demo_projection, Some(WorldMapProjection::Planet));
        assert!(map.demo_visit, "the capture override needs consent without touching Preferences");
        assert!(map.terrain_view, "Visit View uses the local reconstruction internally");
        assert!(map.visit.is_open());
    }

    #[test]
    fn a_planet_capture_does_not_activate_the_internal_terrain_camera() {
        let mut map = WorldMapUi::default();
        map.demo_view(WorldMapProjection::Planet, false);
        assert_eq!(map.demo_projection, Some(WorldMapProjection::Planet));
        assert!(!map.demo_visit);
        assert!(!map.terrain_view, "the globe owns the view, not Visit View");
        assert!(!map.visit.is_open());
    }
}
