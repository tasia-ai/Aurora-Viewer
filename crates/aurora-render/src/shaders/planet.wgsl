// Spherical planet surface, atmosphere and stars for the World Map.
// The globe is a real depth-tested mesh: the surface writes depth, the
// atmosphere is a translucent shell, and the sky is a full-screen pass.

struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    // xyz: direction to the sun, w: planet radius (m).
    sun: vec4<f32>,
    // x: map texture's half-extent (grid metres), y: stereographic scale (m),
    // z: texture enabled, w: time (s).
    params: vec4<f32>,
    // xy: grid coordinates at the texture's centre.
    texture_center: vec4<f32>,
    // xy: live mask centre (m), z: half-extent (m), w: mask enabled.
    live_mask: vec4<f32>,
    // x: elevation as a fraction of the radius, y: relief shading strength.
    terrain: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var surface_image: texture_2d<f32>;
@group(0) @binding(2) var surface_sampler: sampler;
@group(0) @binding(3) var live_image: texture_2d<f32>;
@group(0) @binding(4) var live_sampler: sampler;

struct SkyOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) index: u32) -> SkyOut {
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = corners[index];
    var out: SkyOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.ndc = p;
    return out;
}

fn hash21(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(0.1031, 0.1030));
    let r = q + dot(q, q.yx + 33.33);
    return fract((r.x + r.y) * r.x * r.y);
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    let far = globals.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let dir = normalize(far.xyz / far.w - globals.camera.xyz);
    let longitude = atan2(dir.y, dir.x);
    let latitude = asin(clamp(dir.z, -1.0, 1.0));
    // A deterministic, sparse star cell field. No texture is read and no
    // star moves with the camera: cells live in direction space.
    let cell = floor(vec2<f32>(longitude, latitude) * 190.0);
    let h = hash21(cell);
    var star = 0.0;
    if h > 0.995 {
        let local = fract(vec2<f32>(longitude, latitude) * 190.0) - vec2<f32>(hash21(cell + vec2<f32>(5.0, 9.0)), hash21(cell + vec2<f32>(11.0, 3.0)));
        let d = length(local);
        star = smoothstep(0.14, 0.0, d) * (0.45 + 0.55 * hash21(cell + vec2<f32>(17.0, 23.0)));
    }
    let sun = max(dot(dir, normalize(globals.sun.xyz)), 0.0);
    let base = mix(vec3<f32>(0.003, 0.005, 0.011), vec3<f32>(0.010, 0.014, 0.030), smoothstep(-0.6, 0.8, dir.z));
    let halo = vec3<f32>(1.0, 0.82, 0.58) * pow(sun, 48.0) * 0.12;
    return vec4<f32>(base + vec3<f32>(star) + halo, 1.0);
}

struct SurfaceIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct SurfaceOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) normal: vec3<f32>,
};

// Inverse of the viewer's stereographic grid mapping. The denominator only
// vanishes at the sphere's far pole, outside the finite grid domain.
fn grid_metres(normal: vec3<f32>) -> vec2<f32> {
    let d = 1.0 + normal.z;
    if d < 0.0001 {
        return vec2<f32>(globals.params.y * 8.0);
    }
    return normal.xy / d * globals.params.y;
}

fn live_at_grid(grid: vec2<f32>) -> vec4<f32> {
    if globals.live_mask.w < 0.5 {
        return vec4<f32>(0.0);
    }
    let half = max(globals.live_mask.z, 1.0);
    let uv = (grid - globals.live_mask.xy) / (2.0 * half) + vec2<f32>(0.5);
    if uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 {
        return vec4<f32>(0.0);
    }
    // The raster's first row is the north edge of the grid footprint.
    return textureSampleLevel(live_image, live_sampler, vec2<f32>(uv.x, 1.0 - uv.y), 0.0);
}

@vertex
fn vs_surface(input: SurfaceIn) -> SurfaceOut {
    let n = normalize(input.normal);
    let live = live_at_grid(grid_metres(n));
    // Only real received heights move the mesh. A reported region without
    // terrain patches keeps a flat footprint rather than invented mountains.
    let lift = live.r * live.g * globals.terrain.x * globals.sun.w;
    var out: SurfaceOut;
    out.pos = globals.view_proj * vec4<f32>(n * (globals.sun.w + lift), 1.0);
    out.normal = n;
    return out;
}

fn ocean_albedo(shallow: f32) -> vec3<f32> {
    let deep = vec3<f32>(0.005, 0.026, 0.072);
    let shelf = vec3<f32>(0.018, 0.15, 0.25);
    return mix(deep, shelf, shallow);
}

fn land_albedo(h: f32, moisture: f32, n: vec3<f32>) -> vec3<f32> {
    let grass = mix(vec3<f32>(0.09, 0.24, 0.10), vec3<f32>(0.30, 0.37, 0.14), moisture);
    let coast = vec3<f32>(0.62, 0.55, 0.38);
    let rock = vec3<f32>(0.42, 0.38, 0.34);
    var color = mix(coast, grass, smoothstep(0.03, 0.24, h));
    color = mix(color, rock, smoothstep(0.46, 0.83, h));
    let polar = smoothstep(0.76, 0.94, abs(n.z));
    let snow = max(polar, smoothstep(0.78, 0.95, h));
    return mix(color, vec3<f32>(0.92, 0.96, 1.0), snow);
}

// Slope of the live mask in the grid basis, so a received island reads as
// relief even between the mesh's vertices. Without data the normal is intact.
fn terrain_slope(n: vec3<f32>, grid: vec2<f32>) -> vec3<f32> {
    let texel = max(globals.live_mask.z * 2.0 / 256.0, 1.0);
    let here = live_at_grid(grid);
    let h0 = here.r * here.g;
    let east_sample = live_at_grid(grid + vec2<f32>(texel, 0.0));
    let north_sample = live_at_grid(grid + vec2<f32>(0.0, texel));
    let hx = east_sample.r * east_sample.g - h0;
    let hy = north_sample.r * north_sample.g - h0;
    let raw = vec3<f32>(-n.y, n.x, 0.0);
    let east = normalize(select(vec3<f32>(1.0, 0.0, 0.0), raw, dot(raw, raw) > 0.000001));
    let north = normalize(cross(n, east));
    let gain = globals.terrain.y * 12.0;
    return normalize(n - east * (hx * gain) - north * (hy * gain));
}

@fragment
fn fs_surface(input: SurfaceOut) -> @location(0) vec4<f32> {
    let n = normalize(input.normal);
    let grid = grid_metres(n);
    let live = live_at_grid(grid);
    let land = smoothstep(0.35, 0.65, live.r);
    let live_color = mix(ocean_albedo(live.b), land_albedo(live.g, 0.35 + live.b * 0.4, n), land);

    // The grid's own map tiles take precedence inside their finite footprint;
    // live land stays legible over them instead of being buried by the image.
    let half = max(globals.params.x, 1.0);
    let map_uv = (grid - globals.texture_center.xy) / (2.0 * half) + vec2<f32>(0.5);
    let inside = step(0.0, map_uv.x) * step(map_uv.x, 1.0) * step(0.0, map_uv.y) * step(map_uv.y, 1.0);
    let sampled = textureSampleLevel(surface_image, surface_sampler, clamp(vec2<f32>(map_uv.x, 1.0 - map_uv.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    var albedo = mix(ocean_albedo(0.0), sampled, inside * globals.params.z * 0.82);
    albedo = mix(albedo, live_color, live.a * 0.78);

    let bumped = terrain_slope(n, grid);
    let light = normalize(globals.sun.xyz);
    let lambert = max(dot(bumped, light), 0.0);
    var color = albedo * (0.09 + 0.91 * lambert);

    let to_camera = normalize(globals.camera.xyz - n * globals.sun.w);
    let highlight = normalize(light + to_camera);
    let specular = pow(max(dot(bumped, highlight), 0.0), 84.0) * 0.38 * (1.0 - land);
    color += vec3<f32>(0.62, 0.76, 1.0) * specular;

    let limb = pow(1.0 - max(dot(n, to_camera), 0.0), 3.0);
    color += vec3<f32>(0.14, 0.30, 0.58) * limb * 0.42;
    return vec4<f32>(color, 1.0);
}

@vertex
fn vs_atmosphere(input: SurfaceIn) -> SurfaceOut {
    var out: SurfaceOut;
    out.pos = globals.view_proj * vec4<f32>(input.pos * globals.sun.w * 1.055, 1.0);
    out.normal = normalize(input.normal);
    return out;
}

@fragment
fn fs_atmosphere(input: SurfaceOut) -> @location(0) vec4<f32> {
    let n = normalize(input.normal);
    let to_camera = normalize(globals.camera.xyz - n * globals.sun.w * 1.055);
    let fresnel = pow(1.0 - max(dot(n, to_camera), 0.0), 2.6);
    let sun = max(dot(n, normalize(globals.sun.xyz)), 0.0);
    let tint = mix(vec3<f32>(0.08, 0.22, 0.52), vec3<f32>(0.48, 0.72, 1.0), sun);
    return vec4<f32>(tint, fresnel * (0.18 + 0.62 * sun));
}
