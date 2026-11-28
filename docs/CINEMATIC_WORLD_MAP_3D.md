# Cinematic 3D World Map

## Goal

Keep the classic 2D World Map and add one 3D presentation of the same grid:

- **Planet** (`3d` in the map's View control): a genuine interactive sphere,
  centred whole on entering, with continuous ocean, sun light, atmospheric
  glow, a visible horizon and a star field. Its land is not invented: the
  islands are the sims the grid actually reported around the resident and the
  slots it explicitly reported empty; received `Heightmap` patches add relief
  only where they exist. Moving to another region changes the islands. It is a
  viewer-side presentation of the grid: no simulator coordinate, region
  handle, teleport or server message is changed.
- The former **Terrain3d** mode is no longer selectable. Its local height
  reconstruction survives only inside the opt-in Visit View / Street
  Explorer, as an internal camera that never writes the saved projection.

Both the flat map and the globe use the existing World Map state, permissions
and RLVa checks. There is no second renderer, no copied map server and no
parallel inventory route.

## Integration

- `crates/aurora-viewer/src/ui/worldmap/mod.rs`: mode switching, input,
  projection for every mark, tooltips, teleports and both interface styles.
- `crates/aurora-viewer/src/ui/worldmap/planet.rs`: deterministic stereographic
  grid ↔ sphere normal mapping, orbital camera, standard-depth matrices,
  ray-sphere picking, horizon rejection, animated fly-to and marker clustering.
- `crates/aurora-viewer/src/ui/worldmap/live_mask.rs`: the resident-centred
  256×256 RGBA mask built from `MapBlock` sims, null sims and received height
  patches, cached until its footprint or the grid data changes. It is a
  viewer-local texture: nothing is sent back or written into an asset.
- `crates/aurora-render/src/planet.rs` and `shaders/planet.wgsl`: an off-screen
  wgpu pass with cached MSAA colour/depth targets, reusable sphere meshes and
  imagery, sky, surface, atmosphere, stars and live-mask sampling. Its native
  texture is presented in the egui viewport; the main world renderer is
  untouched.
- `crates/aurora-viewer/src/ui/worldmap/terrain3d.rs`: the internal local
  terrain camera, height snapshots and Visit View reconstruction.
- `crates/aurora-viewer/src/ui/worldmap/visit.rs` and `visit/street.rs`: the
  optional, local-only Visit View and Street Explorer.
- `crates/aurora-viewer/src/ui/map_tiles.rs`: composed raw pixels for the GPU
  surface texture, in addition to the egui tiles used by the 2D map.

The planet shader receives standard-depth view matrices; the scene camera's
reverse-Z matrices stay separate. `grid = normal.xy / (1 + normal.z) * scale`
is the Rust projection and its WGSL inverse must stay identical.

## Interaction contract

1. `Flat` is the default. The whole 2D map, including the Legacy side panel,
   keeps its search, landmarks, tracking, teleport actions and permissions.
2. Entering `Planet` always shows the full globe, offline or with an empty
   grid. The known grid's extent sets the projection scale once, without
   moving a region.
3. Left drag rotates, the wheel zooms smoothly around the point under the
   pointer, right drag rolls the view. "Show globe" zooms back out around the
   current focus; compass / Reset north removes the roll. "Me", a search
   result, a landmark, a tracked avatar and the place card fly the same camera
   to a grid coordinate.
4. The live mask is centred on the resident's grid position, not on the orbit.
   A reported sim is land, an explicitly empty slot is water, and only real
   received heights lift the mesh. Unknown space stays ocean; `MapItem`s,
   parcel overlays, ratings and landmark positions never classify land.
5. Marks use one projection authority. A mark beyond the horizon is not
   drawn. Region labels avoid collisions, dense layers cluster into bounded
   counts with priority ordering, and detail fades in smoothly as the camera
   closes in.
6. Visit View and Street Explorer are opt-in, local-only and never send,
   upload or infer anything. They activate the internal local camera without
   changing the saved Flat / Planet choice; "Show globe" returns to Planet.
   Shared reconstructions are out of scope.

## Settings

- `world_projection`: `Flat` (default) or `Planet`, in Preferences and in both
  map layouts' View control. Saved `Terrain3d` values migrate to `Planet`.
- `world_3d_quality`: `Low`, `Balanced` (default) or `High`.
- `world_history_photo_reconstruction`: off by default; no photo is read or
  decoded until it is explicitly switched on and files are chosen.
- `world_history_reconstruction_cache`: off by default; only controls whether
  decoded images stay in memory while Visit View is closed. Nothing is ever
  written to disk.
- `AURORA_DEMO_MAP=3d` / `planet` show the globe; `live-islands` adds a local
  move into newly reported sims; `visit` activates the internal reconstruction
  with Visit View. They are per-frame overrides and never write the shared
  Preferences.

The photo settings are independent of the globe.

## Optional Visit View

- A button in either map layout opens Visit View. While RLVa `@showloc` holds,
  the panel explains that it is unavailable and no coordinate is shown.
- New photos are added one dialog at a time by the resident. There is no
  folder walk, no screenshot, no EXIF / GPS inference, no upload, no network
  call and no automatic indexing. The file's path is kept in memory only as
  provenance and is never written to a shared grid asset.
- Photos anchor to the current position or one of the last saved visits.
  "View" flies the camera to the anchor; it never sends a teleport.
- A single viewpoint is drawn as a flat photograph. Two viewpoints 1–18 m
  apart are drawn with a clearly labelled *approximate reconstruction*; two
  photos at the same spot or far apart do not claim an overlap. This is a
  heuristic, not photogrammetry.
- "Clear decoded images", "Remove" and "Clear Visit View" give explicit
  deletion of artifacts and source links. Closing Visit View discards decoded
  images unless the in-session cache setting is on; reopening re-reads only
  the files the resident chose.
- An in-world camera at a visited coordinate is available as a fallback; no
  image is needed for it. Shared reconstructions and contributions to the
  grid are not part of this feature.

## Street Explorer

- Each decoded photo in Visit View has a Street Explorer button. It opens a
  separate local window over the map: drag the photo to look around, use the
  left / right arrows to step between connected viewpoints, and adjust the
  field of view. The compass line and the mini-map show the chosen heading and
  the anchors of the resident's own photos.
- Arrows appear only for another photo 1–18 m away horizontally; photos at the
  same spot do not become a second viewpoint. "Show on map" centres the map on
  the current photo's chosen anchor. It never sends a teleport.
- This is a *local panorama preview*, not a captured 360° image and not a
  perspective-correct reconstruction. The panel says so on screen. Nothing is
  picked, scanned, inferred, uploaded, shared or sent to the grid here: the
  only images are those already chosen in Visit View, and closing both panels
  discards them unless the in-memory cache setting is on.
- RLVa `@showloc` closes the useful content in the same way as Visit View; no
  coordinate, photo or mini-map anchor is shown while it holds.

## Delivery status

- Stage 0 (done): persisted schema, secure defaults, backward-compatible
  deserialization.
- Stages 1–4 (implemented before the globe rewrite): local terrain camera,
  real-height meshes, quality presets, marker parity, Visit View, entrance turn
  / compass and local Street Explorer. The 2D / terrain selector is gone:
  only `Flat` and `Planet` are selectable; the terrain camera is internal to
  Visit View.
- Globe rewrite (implemented): wgpu planet pass, reversible projection,
  whole-globe entry, orbit / roll / pointer-anchored zoom / fly-to controls,
  far-side marker rejection, label collision avoidance, distance fading and
  priority clustering, composed tile imagery in both layouts, and a live
  grid-derived land / water / height mask centred on the resident.
- Stage 5 (not done): validated photogrammetry, a time slider and revisits.
  Cross-platform validation is still pending. The flat / approximate rule is
  deliberately conservative and is not photogrammetry.

## Validation

- Unit tests: reversible stereographic mapping, neighbours and precision,
  whole-globe entry, ray picking, far-side rejection, pointer-anchored zoom,
  smooth fly-to / zoom-out, clustering priority and fade bounds, camera bounds,
  height data coverage, live-mask land / water / unknown classification and
  cached footprint, quality LOD, entrance turn cancellation, compass reset,
  Street Explorer neighbours and UV windows, Visit View overlap heuristic,
  settings defaults / migration and catalogue parity. After the final edits:
  `cargo test --workspace worldmap` 92 passed,
  `cargo test --workspace catalogue` 34 passed,
  `cargo test --workspace theme_guard` 5 passed and
  `cargo test --workspace planet_shader_is_valid` 1 passed, all with zero
  failures.
- `cargo fmt --all -- --check` and
  `cargo clippy --workspace --all-targets --locked -- -D warnings` are clean;
  the dev build of `aurora-viewer` succeeds.
- Demo captures re-recorded at frame 620 in `.scratch/worldmap/` after the
  Terrain3d removal and live-island rewrite: `planet-full.png` (`planet`),
  `planet-overview.png` (`planet,landmarks`), `planet-local.png`
  (`planet,show-on-map`), `live-islands.png` (`live-islands`), `classic-2d.png`
  (`1`), `planet-legacy.png` (`legacy,planet`) and `visit-local.png` (`visit`).
  All seven runs exit 0; the PNGs are 958×1000 with distinct hashes, the logs
  contain the frame-420 change of sim islands and no ERROR/WARN or GPU panic.
  The agent cannot see pixels, so these are recorded for human visual
  acceptance, not claimed as visually verified.
- Full-workspace `./scripts/check.ps1` after the final edits: 10,624 passed,
  28 failed, 22 ignored. Every failure is outside the World Map and consistent
  with this PC's `pl-PL` locale (Polish labels, dates and number groups where
  the tests expect English), for example
  `dates_like_the_french_skin` (`So 18 cze 2022` instead of `Sat 18 Jun 2022`)
  and `money_groups_thousands` (`88 000` instead of `88,000`). They are
  reported, not changed by this task.

**Status:** implemented on this branch with automated checks recorded. Still
required before upstream work: human comparison with the Legacy Viewer, grid
height patches on real regions, tile loading during a mode switch, and manual
Windows / Linux / macOS smoke. No pull request has been opened.
